use std::collections::{HashMap, HashSet};

use crate::csv_schema::schema_for_file;
use crate::feed::{AGENCY_FILE, ROUTES_FILE, STOP_TIMES_FILE, TRANSLATIONS_FILE, TRIPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, TableStatus, ValidationNotice, Validator};
use compact_str::CompactString;
use gtfs_guru_model::{GtfsDate, GtfsTime, StopTime, StringId};

const CODE_MISSING_REQUIRED_FIELD: &str = "missing_required_field";
const CODE_TRANSLATION_UNEXPECTED_VALUE: &str = "translation_unexpected_value";
const CODE_TRANSLATION_UNKNOWN_TABLE_NAME: &str = "translation_unknown_table_name";
const CODE_TRANSLATION_UNKNOWN_FIELD_NAME: &str = "translation_unknown_field_name";
const CODE_TRANSLATION_UNKNOWN_FIELD_VALUE: &str = "translation_unknown_field_value";
const CODE_TRANSLATION_FOREIGN_KEY_VIOLATION: &str = "translation_foreign_key_violation";

/// Columns this crate's CSV schema accepts but the canonical validator's
/// schema does not define, so a translation naming them is reported as an
/// unknown field like in the canonical validator.
const NON_CANONICAL_COLUMNS: &[(&str, &str)] = &[
    ("fare_leg_join_rules", "from_area_id"),
    ("fare_leg_join_rules", "to_area_id"),
    ("location_groups", "location_group_desc"),
    ("routes", "route_branding_url"),
    ("trips", "continuous_drop_off"),
    ("trips", "continuous_pickup"),
];

#[derive(Debug, Default)]
pub struct TranslationFieldAndReferenceValidator;

impl Validator for TranslationFieldAndReferenceValidator {
    fn name(&self) -> &'static str {
        "translation_field_and_reference"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(translations) = &feed.translations else {
            return;
        };

        // The canonical validator injects the whole feed container, so it only
        // runs when every table parsed successfully. That also covers the
        // legacy Google format and rows missing table_name, field_name or
        // language, which the CSV loader already reports.
        if !feed_parsed_successfully(feed) {
            return;
        }

        // Lazy hash indexes over the referenced tables. Without them every
        // translation row linearly scanned its target table (O(rows × table)
        // with a String allocation per comparison) — a bilingual feed like
        // STM Montréal (213k translations × 203k trips) effectively hung.
        let mut existence = ExistenceIndex::new(feed);
        // Values of the String columns named by field_value translations,
        // keyed by table and column, so each column is read at most once.
        let mut field_values: FieldValuesCache = HashMap::new();

        for (index, translation) in translations.rows.iter().enumerate() {
            let row_number = translations.row_number(index);
            validate_translation(
                translation,
                feed,
                &mut existence,
                &mut field_values,
                row_number,
                notices,
            );
        }
    }
}

type FieldValuesCache = HashMap<(String, String), Option<HashSet<String>>>;

/// `GtfsFeedContainer.isParsedSuccessfully()`: no table failed to parse and no
/// table the canonical schema marks as required is missing. stops.txt is only
/// conditionally required there (flex feeds may use locations.geojson), so a
/// missing stops.txt does not count.
fn feed_parsed_successfully(feed: &GtfsFeed) -> bool {
    const REQUIRED_FILES: &[&str] = &[AGENCY_FILE, ROUTES_FILE, TRIPS_FILE, STOP_TIMES_FILE];
    feed.table_statuses
        .iter()
        .all(|(file_name, status)| match status {
            TableStatus::Ok => true,
            TableStatus::ParseError => false,
            TableStatus::MissingFile => !REQUIRED_FILES.contains(file_name),
        })
}

fn validate_translation(
    translation: &gtfs_guru_model::Translation,
    feed: &GtfsFeed,
    existence: &mut ExistenceIndex,
    field_values: &mut FieldValuesCache,
    row_number: u64,
    notices: &mut NoticeContainer,
) {
    let table_name_value = translation
        .table_name
        .map(|id| feed.pool.resolve(id))
        .unwrap_or_default();
    let table_name = table_name_value.as_str();
    // The canonical validator looks the table up by its lower-cased file name.
    let table_key = table_name.to_ascii_lowercase();
    let field_name_value = translation
        .field_name
        .map(|id| feed.pool.resolve(id))
        .unwrap_or_default();
    let field_name = field_name_value.as_str();
    let record_id = normalized_optional_id(translation.record_id).map(|id| feed.pool.resolve(id));
    let record_sub_id =
        normalized_optional_id(translation.record_sub_id).map(|id| feed.pool.resolve(id));
    let field_value = normalized_optional_str(translation.field_value.as_deref());
    let record_id_value = record_id.as_deref();
    let record_sub_id_value = record_sub_id.as_deref();

    if field_value.is_some() {
        if let Some(value) = record_id_value {
            notices.push(translation_unexpected_value_notice(
                "record_id",
                value,
                row_number,
            ));
        }
        if let Some(value) = record_sub_id_value {
            notices.push(translation_unexpected_value_notice(
                "record_sub_id",
                value,
                row_number,
            ));
        }
    }

    let Some(table_spec) = table_spec(&table_key, feed) else {
        notices.push(translation_unknown_table_notice(table_name, row_number));
        return;
    };

    if !is_known_field_name(&table_key, field_name) {
        notices.push(translation_unknown_field_name_notice(
            table_name, field_name, row_number,
        ));
        return;
    }

    if let Some(field_value) = field_value {
        let values = field_values
            .entry((table_key.clone(), field_name.to_string()))
            .or_insert_with(|| string_column_values(feed, &table_key, field_name));
        if values
            .as_ref()
            .is_some_and(|values| !values.contains(field_value))
        {
            notices.push(translation_unknown_field_value_notice(
                table_name,
                field_name,
                field_value,
                row_number,
            ));
        }
        return;
    }

    match table_spec {
        TableSpec::None => {
            // No key column: record_id is unexpected, and record_sub_id is
            // only looked at when record_id is empty.
            if let Some(value) = record_id_value {
                notices.push(translation_unexpected_value_notice(
                    "record_id",
                    value,
                    row_number,
                ));
            } else if let Some(value) = record_sub_id_value {
                notices.push(translation_unexpected_value_notice(
                    "record_sub_id",
                    value,
                    row_number,
                ));
            }
        }
        TableSpec::One { exists } => {
            let Some(record_id) = record_id_value else {
                notices.push(missing_required_field_notice("record_id", row_number));
                return;
            };
            if let Some(value) = record_sub_id_value {
                notices.push(translation_unexpected_value_notice(
                    "record_sub_id",
                    value,
                    row_number,
                ));
                return;
            }
            if !exists(existence, record_id) {
                notices.push(translation_foreign_key_violation_notice(
                    table_name, record_id, None, row_number,
                ));
            }
        }
        TableSpec::Two { exists } => {
            let Some(record_id) = record_id_value else {
                notices.push(missing_required_field_notice("record_id", row_number));
                return;
            };
            let Some(record_sub_id) = record_sub_id_value else {
                notices.push(missing_required_field_notice("record_sub_id", row_number));
                return;
            };
            if !exists(existence, record_id, record_sub_id) {
                notices.push(translation_foreign_key_violation_notice(
                    table_name,
                    record_id,
                    Some(record_sub_id),
                    row_number,
                ));
            }
        }
    }
}

/// Whether `field_name` is a column the canonical schema defines for the table.
fn is_known_field_name(table_key: &str, field_name: &str) -> bool {
    let Some(schema) = schema_for_file(&format!("{table_key}.txt")) else {
        return false;
    };
    schema.fields.contains(&field_name)
        && !NON_CANONICAL_COLUMNS
            .iter()
            .any(|&(table, column)| table == table_key && column == field_name)
}

/// Every value of a text-like column: one the canonical entity exposes as a
/// `String` (ids, names, descriptions, urls, emails, phone numbers).
///
/// Returns `None` for any other column (enums, numbers, colors, dates, times,
/// timezones, languages, currencies): per the GTFS specification they should
/// not be translated, so `field_value` is not compared with them. A row
/// without a value contributes "", like the canonical String default.
fn string_column_values(feed: &GtfsFeed, table: &str, column: &str) -> Option<HashSet<String>> {
    let id = |value: StringId| feed.pool.resolve(value);
    let opt_id = |value: Option<StringId>| value.map(id).unwrap_or_default();
    let text = |value: &Option<CompactString>| {
        value
            .as_ref()
            .map(|value| value.to_string())
            .unwrap_or_default()
    };
    fn all<T>(rows: &[T], value: impl Fn(&T) -> String) -> Option<HashSet<String>> {
        Some(rows.iter().map(value).collect())
    }
    fn opt<T>(
        table: &Option<crate::CsvTable<T>>,
        value: impl Fn(&T) -> String,
    ) -> Option<HashSet<String>> {
        all(&table.as_ref()?.rows, value)
    }

    let agency = &feed.agency.rows;
    let stops = &feed.stops.rows;
    let routes = &feed.routes.rows;
    let trips = &feed.trips.rows;
    // Equal trips have equal values here, so the first one of them will do.
    let stop_times = |value: fn(&StopTime) -> Option<StringId>| {
        let patterns = feed.stop_times.patterns();
        let mut values = HashSet::new();
        let mut buffer = Vec::new();
        for run in patterns.first_runs() {
            values.extend(patterns.read(run, &mut buffer).rows.iter().map(value));
        }
        Some(values.into_iter().map(opt_id).collect())
    };
    match (table, column) {
        ("agency", "agency_id") => all(agency, |r| opt_id(r.agency_id)),
        ("agency", "agency_name") => all(agency, |r| r.agency_name.to_string()),
        ("agency", "agency_url") => all(agency, |r| id(r.agency_url)),
        ("agency", "agency_phone") => all(agency, |r| text(&r.agency_phone)),
        ("agency", "agency_fare_url") => all(agency, |r| opt_id(r.agency_fare_url)),
        ("agency", "agency_email") => all(agency, |r| text(&r.agency_email)),

        ("stops", "stop_id") => all(stops, |r| id(r.stop_id)),
        ("stops", "stop_code") => all(stops, |r| text(&r.stop_code)),
        ("stops", "stop_name") => all(stops, |r| text(&r.stop_name)),
        ("stops", "tts_stop_name") => all(stops, |r| text(&r.tts_stop_name)),
        ("stops", "stop_desc") => all(stops, |r| text(&r.stop_desc)),
        ("stops", "zone_id") => all(stops, |r| opt_id(r.zone_id)),
        ("stops", "stop_url") => all(stops, |r| opt_id(r.stop_url)),
        ("stops", "parent_station") => all(stops, |r| opt_id(r.parent_station)),
        ("stops", "level_id") => all(stops, |r| opt_id(r.level_id)),
        ("stops", "platform_code") => all(stops, |r| text(&r.platform_code)),

        ("routes", "route_id") => all(routes, |r| id(r.route_id)),
        ("routes", "agency_id") => all(routes, |r| opt_id(r.agency_id)),
        ("routes", "route_short_name") => all(routes, |r| text(&r.route_short_name)),
        ("routes", "route_long_name") => all(routes, |r| text(&r.route_long_name)),
        ("routes", "route_desc") => all(routes, |r| text(&r.route_desc)),
        ("routes", "route_url") => all(routes, |r| opt_id(r.route_url)),
        ("routes", "network_id") => all(routes, |r| opt_id(r.network_id)),

        ("trips", "trip_id") => all(trips, |r| id(r.trip_id)),
        ("trips", "route_id") => all(trips, |r| id(r.route_id)),
        ("trips", "service_id") => all(trips, |r| id(r.service_id)),
        ("trips", "trip_headsign") => all(trips, |r| text(&r.trip_headsign)),
        ("trips", "trip_short_name") => all(trips, |r| text(&r.trip_short_name)),
        ("trips", "block_id") => all(trips, |r| opt_id(r.block_id)),
        ("trips", "shape_id") => all(trips, |r| opt_id(r.shape_id)),

        ("stop_times", "trip_id") => all(feed.stop_times.patterns().runs(), |r| id(r.trip_id)),
        ("stop_times", "stop_id") => stop_times(|r| Some(r.stop_id)),
        ("stop_times", "location_group_id") => stop_times(|r| r.location_group_id),
        ("stop_times", "location_id") => stop_times(|r| r.location_id),
        ("stop_times", "stop_headsign") => stop_times(|r| r.stop_headsign),
        ("stop_times", "pickup_booking_rule_id") => stop_times(|r| r.pickup_booking_rule_id),
        ("stop_times", "drop_off_booking_rule_id") => stop_times(|r| r.drop_off_booking_rule_id),

        ("calendar", "service_id") => opt(&feed.calendar, |r| id(r.service_id)),
        ("calendar_dates", "service_id") => opt(&feed.calendar_dates, |r| id(r.service_id)),
        ("shapes", "shape_id") => {
            let runs = feed.shapes.as_ref()?.packed().runs();
            Some(runs.map(|run| id(run.shape_id())).collect())
        }
        ("frequencies", "trip_id") => opt(&feed.frequencies, |r| id(r.trip_id)),

        ("transfers", "from_stop_id") => opt(&feed.transfers, |r| opt_id(r.from_stop_id)),
        ("transfers", "to_stop_id") => opt(&feed.transfers, |r| opt_id(r.to_stop_id)),
        ("transfers", "from_trip_id") => opt(&feed.transfers, |r| opt_id(r.from_trip_id)),
        ("transfers", "to_trip_id") => opt(&feed.transfers, |r| opt_id(r.to_trip_id)),
        ("transfers", "from_route_id") => opt(&feed.transfers, |r| opt_id(r.from_route_id)),
        ("transfers", "to_route_id") => opt(&feed.transfers, |r| opt_id(r.to_route_id)),

        ("fare_attributes", "fare_id") => opt(&feed.fare_attributes, |r| id(r.fare_id)),
        ("fare_attributes", "agency_id") => opt(&feed.fare_attributes, |r| opt_id(r.agency_id)),

        ("levels", "level_id") => opt(&feed.levels, |r| id(r.level_id)),
        ("levels", "level_name") => opt(&feed.levels, |r| text(&r.level_name)),

        ("pathways", "pathway_id") => opt(&feed.pathways, |r| id(r.pathway_id)),
        ("pathways", "from_stop_id") => opt(&feed.pathways, |r| id(r.from_stop_id)),
        ("pathways", "to_stop_id") => opt(&feed.pathways, |r| id(r.to_stop_id)),
        ("pathways", "signposted_as") => opt(&feed.pathways, |r| text(&r.signposted_as)),
        ("pathways", "reversed_signposted_as") => {
            opt(&feed.pathways, |r| text(&r.reversed_signposted_as))
        }

        ("attributions", "attribution_id") => opt(&feed.attributions, |r| opt_id(r.attribution_id)),
        ("attributions", "agency_id") => opt(&feed.attributions, |r| opt_id(r.agency_id)),
        ("attributions", "route_id") => opt(&feed.attributions, |r| opt_id(r.route_id)),
        ("attributions", "trip_id") => opt(&feed.attributions, |r| opt_id(r.trip_id)),
        ("attributions", "organization_name") => {
            opt(&feed.attributions, |r| id(r.organization_name))
        }
        ("attributions", "attribution_url") => {
            opt(&feed.attributions, |r| opt_id(r.attribution_url))
        }
        ("attributions", "attribution_email") => {
            opt(&feed.attributions, |r| text(&r.attribution_email))
        }
        ("attributions", "attribution_phone") => {
            opt(&feed.attributions, |r| text(&r.attribution_phone))
        }

        ("areas", "area_id") => opt(&feed.areas, |r| id(r.area_id)),
        ("areas", "area_name") => opt(&feed.areas, |r| text(&r.area_name)),

        ("fare_media", "fare_media_id") => opt(&feed.fare_media, |r| id(r.fare_media_id)),
        ("fare_media", "fare_media_name") => opt(&feed.fare_media, |r| text(&r.fare_media_name)),

        ("rider_categories", "rider_category_id") => {
            opt(&feed.rider_categories, |r| id(r.rider_category_id))
        }
        ("rider_categories", "rider_category_name") => opt(&feed.rider_categories, |r| {
            r.rider_category_name.to_string()
        }),
        ("rider_categories", "eligibility_url") => {
            opt(&feed.rider_categories, |r| opt_id(r.eligibility_url))
        }

        ("location_groups", "location_group_id") => {
            opt(&feed.location_groups, |r| id(r.location_group_id))
        }
        ("location_groups", "location_group_name") => {
            opt(&feed.location_groups, |r| text(&r.location_group_name))
        }

        ("networks", "network_id") => opt(&feed.networks, |r| id(r.network_id)),
        ("networks", "network_name") => opt(&feed.networks, |r| text(&r.network_name)),

        ("route_networks", "route_id") => opt(&feed.route_networks, |r| id(r.route_id)),
        ("route_networks", "network_id") => opt(&feed.route_networks, |r| id(r.network_id)),

        ("booking_rules", "booking_rule_id") => opt(&feed.booking_rules, |r| id(r.booking_rule_id)),
        ("booking_rules", "prior_notice_service_id") => {
            opt(&feed.booking_rules, |r| opt_id(r.prior_notice_service_id))
        }
        ("booking_rules", "message") => opt(&feed.booking_rules, |r| text(&r.message)),
        ("booking_rules", "pickup_message") => {
            opt(&feed.booking_rules, |r| text(&r.pickup_message))
        }
        ("booking_rules", "drop_off_message") => {
            opt(&feed.booking_rules, |r| text(&r.drop_off_message))
        }
        ("booking_rules", "phone_number") => opt(&feed.booking_rules, |r| text(&r.phone_number)),
        ("booking_rules", "info_url") => opt(&feed.booking_rules, |r| opt_id(r.info_url)),
        ("booking_rules", "booking_url") => opt(&feed.booking_rules, |r| opt_id(r.booking_url)),

        ("fare_rules", "fare_id") => opt(&feed.fare_rules, |r| id(r.fare_id)),
        ("fare_rules", "route_id") => opt(&feed.fare_rules, |r| opt_id(r.route_id)),
        ("fare_rules", "origin_id") => opt(&feed.fare_rules, |r| opt_id(r.origin_id)),
        ("fare_rules", "destination_id") => opt(&feed.fare_rules, |r| opt_id(r.destination_id)),
        ("fare_rules", "contains_id") => opt(&feed.fare_rules, |r| opt_id(r.contains_id)),

        ("fare_products", "fare_product_id") => opt(&feed.fare_products, |r| id(r.fare_product_id)),
        ("fare_products", "fare_product_name") => {
            opt(&feed.fare_products, |r| text(&r.fare_product_name))
        }
        ("fare_products", "fare_media_id") => opt(&feed.fare_products, |r| opt_id(r.fare_media_id)),
        ("fare_products", "rider_category_id") => {
            opt(&feed.fare_products, |r| opt_id(r.rider_category_id))
        }

        ("fare_leg_rules", "leg_group_id") => opt(&feed.fare_leg_rules, |r| opt_id(r.leg_group_id)),
        ("fare_leg_rules", "network_id") => opt(&feed.fare_leg_rules, |r| opt_id(r.network_id)),
        ("fare_leg_rules", "from_area_id") => opt(&feed.fare_leg_rules, |r| opt_id(r.from_area_id)),
        ("fare_leg_rules", "to_area_id") => opt(&feed.fare_leg_rules, |r| opt_id(r.to_area_id)),
        ("fare_leg_rules", "from_timeframe_group_id") => {
            opt(&feed.fare_leg_rules, |r| opt_id(r.from_timeframe_group_id))
        }
        ("fare_leg_rules", "to_timeframe_group_id") => {
            opt(&feed.fare_leg_rules, |r| opt_id(r.to_timeframe_group_id))
        }
        ("fare_leg_rules", "fare_product_id") => {
            opt(&feed.fare_leg_rules, |r| id(r.fare_product_id))
        }

        ("fare_transfer_rules", "from_leg_group_id") => {
            opt(&feed.fare_transfer_rules, |r| opt_id(r.from_leg_group_id))
        }
        ("fare_transfer_rules", "to_leg_group_id") => {
            opt(&feed.fare_transfer_rules, |r| opt_id(r.to_leg_group_id))
        }
        ("fare_transfer_rules", "fare_product_id") => {
            opt(&feed.fare_transfer_rules, |r| opt_id(r.fare_product_id))
        }

        ("fare_leg_join_rules", "from_network_id") => {
            opt(&feed.fare_leg_join_rules, |r| id(r.from_network_id))
        }
        ("fare_leg_join_rules", "to_network_id") => {
            opt(&feed.fare_leg_join_rules, |r| id(r.to_network_id))
        }
        ("fare_leg_join_rules", "from_stop_id") => {
            opt(&feed.fare_leg_join_rules, |r| opt_id(r.from_stop_id))
        }
        ("fare_leg_join_rules", "to_stop_id") => {
            opt(&feed.fare_leg_join_rules, |r| opt_id(r.to_stop_id))
        }

        ("stop_areas", "area_id") => opt(&feed.stop_areas, |r| id(r.area_id)),
        ("stop_areas", "stop_id") => opt(&feed.stop_areas, |r| id(r.stop_id)),

        ("timeframes", "timeframe_group_id") => {
            opt(&feed.timeframes, |r| opt_id(r.timeframe_group_id))
        }
        ("timeframes", "service_id") => opt(&feed.timeframes, |r| id(r.service_id)),

        ("location_group_stops", "location_group_id") => {
            opt(&feed.location_group_stops, |r| id(r.location_group_id))
        }
        ("location_group_stops", "stop_id") => opt(&feed.location_group_stops, |r| id(r.stop_id)),

        ("translations", "table_name") => opt(&feed.translations, |r| opt_id(r.table_name)),
        ("translations", "field_name") => opt(&feed.translations, |r| opt_id(r.field_name)),
        ("translations", "translation") => opt(&feed.translations, |r| r.translation.to_string()),
        ("translations", "record_id") => opt(&feed.translations, |r| opt_id(r.record_id)),
        ("translations", "record_sub_id") => opt(&feed.translations, |r| opt_id(r.record_sub_id)),
        ("translations", "field_value") => opt(&feed.translations, |r| text(&r.field_value)),

        ("feed_info", "feed_publisher_name") => {
            opt(&feed.feed_info, |r| r.feed_publisher_name.to_string())
        }
        ("feed_info", "feed_publisher_url") => opt(&feed.feed_info, |r| id(r.feed_publisher_url)),
        ("feed_info", "feed_version") => opt(&feed.feed_info, |r| text(&r.feed_version)),
        ("feed_info", "feed_contact_email") => {
            opt(&feed.feed_info, |r| text(&r.feed_contact_email))
        }
        ("feed_info", "feed_contact_url") => opt(&feed.feed_info, |r| opt_id(r.feed_contact_url)),

        _ => None,
    }
}

fn normalized_optional_str(value: Option<&str>) -> Option<&str> {
    value.map(|val| val.trim()).filter(|val| !val.is_empty())
}

fn normalized_optional_id(value: Option<StringId>) -> Option<StringId> {
    value.filter(|id| id.0 != 0)
}

fn missing_required_field_notice(field: &str, row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_REQUIRED_FIELD,
        NoticeSeverity::Error,
        "missing required field",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", field);
    notice.insert_context_field("filename", TRANSLATIONS_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "fieldName".into(), "filename".into()];
    notice
}

fn translation_unexpected_value_notice(
    field: &str,
    value: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSLATION_UNEXPECTED_VALUE,
        NoticeSeverity::Error,
        format!("field {} must be empty (value={})", field, value),
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", field);
    notice.insert_context_field("fieldValue", value);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "fieldName".into(),
        "fieldValue".into(),
    ];
    notice
}

fn translation_unknown_table_notice(table_name: &str, row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSLATION_UNKNOWN_TABLE_NAME,
        NoticeSeverity::Warning,
        "translation references unknown table",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("tableName", table_name);
    notice.field_order = vec!["csvRowNumber".into(), "tableName".into()];
    notice
}

fn translation_unknown_field_name_notice(
    table_name: &str,
    field_name: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSLATION_UNKNOWN_FIELD_NAME,
        NoticeSeverity::Warning,
        "translation references a field that is not defined for the table",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("tableName", table_name);
    notice.insert_context_field("fieldName", field_name);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "tableName".into(),
        "fieldName".into(),
    ];
    notice
}

fn translation_unknown_field_value_notice(
    table_name: &str,
    field_name: &str,
    field_value: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSLATION_UNKNOWN_FIELD_VALUE,
        NoticeSeverity::Warning,
        "translation references a field value that no row of the table has",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("tableName", table_name);
    notice.insert_context_field("fieldName", field_name);
    notice.insert_context_field("fieldValue", field_value);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "tableName".into(),
        "fieldName".into(),
        "fieldValue".into(),
    ];
    notice
}

fn translation_foreign_key_violation_notice(
    table_name: &str,
    record_id: &str,
    record_sub_id: Option<&str>,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSLATION_FOREIGN_KEY_VIOLATION,
        NoticeSeverity::Error,
        "translation references missing record",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("recordId", record_id);
    notice.insert_context_field("recordSubId", record_sub_id.unwrap_or(""));
    notice.insert_context_field("tableName", table_name);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "recordId".into(),
        "recordSubId".into(),
        "tableName".into(),
    ];
    notice
}

enum TableSpec {
    None,
    One {
        exists: fn(&mut ExistenceIndex, &str) -> bool,
    },
    Two {
        exists: fn(&mut ExistenceIndex, &str, &str) -> bool,
    },
}

/// Lazy hash indexes for translation foreign-key lookups.
///
/// Each referenced table is indexed at most once (first lookup builds the
/// set, later lookups are O(1)); tables never referenced by translations.txt
/// are never indexed, so feeds without translations pay nothing. Of
/// stop_times.txt only the trips that are asked for are read.
struct ExistenceIndex<'a> {
    feed: &'a GtfsFeed,
    /// table name -> set of trimmed record ids
    one_key: HashMap<&'static str, HashSet<String>>,
    /// table name -> record id -> set of numeric sub-ids (shapes)
    two_key_u32: HashMap<&'static str, HashMap<String, HashSet<u32>>>,
    /// pattern of a trip -> its stop_sequences, ascending
    stop_sequences: HashMap<u32, Vec<u32>>,
    calendar_dates: Option<HashMap<String, HashSet<GtfsDate>>>,
    frequencies: Option<HashMap<String, HashSet<GtfsTime>>>,
    transfers: Option<HashSet<(String, String)>>,
}

impl<'a> ExistenceIndex<'a> {
    fn new(feed: &'a GtfsFeed) -> Self {
        Self {
            feed,
            one_key: HashMap::new(),
            two_key_u32: HashMap::new(),
            stop_sequences: HashMap::new(),
            calendar_dates: None,
            frequencies: None,
            transfers: None,
        }
    }

    fn resolved(&self, id: StringId) -> String {
        self.feed.pool.resolve(id).trim().to_string()
    }

    fn one_key(&mut self, table: &'static str) -> &HashSet<String> {
        if !self.one_key.contains_key(table) {
            let set = self.build_one_key(table);
            self.one_key.insert(table, set);
        }
        &self.one_key[table]
    }

    fn build_one_key(&self, table: &'static str) -> HashSet<String> {
        let feed = self.feed;
        match table {
            "agency" => feed
                .agency
                .rows
                .iter()
                .filter_map(|agency| agency.agency_id)
                .map(|id| self.resolved(id))
                .collect(),
            "stops" => feed
                .stops
                .rows
                .iter()
                .map(|stop| self.resolved(stop.stop_id))
                .collect(),
            "routes" => feed
                .routes
                .rows
                .iter()
                .map(|route| self.resolved(route.route_id))
                .collect(),
            "trips" => feed
                .trips
                .rows
                .iter()
                .map(|trip| self.resolved(trip.trip_id))
                .collect(),
            "calendar" => feed
                .calendar
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|calendar| self.resolved(calendar.service_id))
                        .collect()
                })
                .unwrap_or_default(),
            "fare_attributes" => feed
                .fare_attributes
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|fare| self.resolved(fare.fare_id))
                        .collect()
                })
                .unwrap_or_default(),
            "levels" => feed
                .levels
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|level| self.resolved(level.level_id))
                        .collect()
                })
                .unwrap_or_default(),
            "pathways" => feed
                .pathways
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|pathway| self.resolved(pathway.pathway_id))
                        .collect()
                })
                .unwrap_or_default(),
            "attributions" => feed
                .attributions
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .filter_map(|attribution| attribution.attribution_id)
                        .filter(|id| id.0 != 0)
                        .map(|id| self.resolved(id))
                        .collect()
                })
                .unwrap_or_default(),
            "areas" => feed
                .areas
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|area| self.resolved(area.area_id))
                        .collect()
                })
                .unwrap_or_default(),
            "fare_media" => feed
                .fare_media
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|media| self.resolved(media.fare_media_id))
                        .collect()
                })
                .unwrap_or_default(),
            "rider_categories" => feed
                .rider_categories
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|category| self.resolved(category.rider_category_id))
                        .collect()
                })
                .unwrap_or_default(),
            "location_groups" => feed
                .location_groups
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|group| self.resolved(group.location_group_id))
                        .collect()
                })
                .unwrap_or_default(),
            "networks" => feed
                .networks
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|network| self.resolved(network.network_id))
                        .collect()
                })
                .unwrap_or_default(),
            "route_networks" => feed
                .route_networks
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|route_network| self.resolved(route_network.route_id))
                        .collect()
                })
                .unwrap_or_default(),
            "booking_rules" => feed
                .booking_rules
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|rule| self.resolved(rule.booking_rule_id))
                        .collect()
                })
                .unwrap_or_default(),
            _ => HashSet::new(),
        }
    }

    fn two_key_u32(&mut self, table: &'static str) -> &HashMap<String, HashSet<u32>> {
        if !self.two_key_u32.contains_key(table) {
            let feed = self.feed;
            let mut map: HashMap<String, HashSet<u32>> = HashMap::new();
            match table {
                "shapes" => {
                    if let Some(shapes) = feed.shapes.as_ref() {
                        for run in shapes.packed().runs() {
                            map.entry(self.resolved(run.shape_id()))
                                .or_default()
                                .extend((0..run.len()).map(|at| run.sequence(at)));
                        }
                    }
                }
                _ => unreachable!("only shapes.txt is looked up here"),
            }
            self.two_key_u32.insert(table, map);
        }
        &self.two_key_u32[table]
    }

    fn stop_sequences(&mut self, trip_id: &str) -> &[u32] {
        let patterns = self.feed.stop_times.patterns();
        // An id that is not in the pool is in no table.
        let trip_id = self.feed.pool.lookup(trip_id);
        let Some(trip) = trip_id.and_then(|trip_id| patterns.trip(trip_id)) else {
            return &[];
        };
        self.stop_sequences.entry(trip.pattern).or_insert_with(|| {
            let mut buffer = Vec::new();
            let rows = patterns.read(trip, &mut buffer).rows;
            rows.iter().map(|row| row.stop_sequence).collect()
        })
    }

    fn calendar_dates(&mut self) -> &HashMap<String, HashSet<GtfsDate>> {
        if self.calendar_dates.is_none() {
            let mut map: HashMap<String, HashSet<GtfsDate>> = HashMap::new();
            if let Some(table) = self.feed.calendar_dates.as_ref() {
                for calendar_date in &table.rows {
                    map.entry(self.resolved(calendar_date.service_id))
                        .or_default()
                        .insert(calendar_date.date);
                }
            }
            self.calendar_dates = Some(map);
        }
        self.calendar_dates.as_ref().expect("built above")
    }

    fn frequencies(&mut self) -> &HashMap<String, HashSet<GtfsTime>> {
        if self.frequencies.is_none() {
            let mut map: HashMap<String, HashSet<GtfsTime>> = HashMap::new();
            if let Some(table) = self.feed.frequencies.as_ref() {
                for frequency in &table.rows {
                    map.entry(self.resolved(frequency.trip_id))
                        .or_default()
                        .insert(frequency.start_time);
                }
            }
            self.frequencies = Some(map);
        }
        self.frequencies.as_ref().expect("built above")
    }

    fn transfers(&mut self) -> &HashSet<(String, String)> {
        if self.transfers.is_none() {
            let mut set = HashSet::new();
            if let Some(table) = self.feed.transfers.as_ref() {
                // The canonical lookup keys on every primary key column and
                // fills the trip and route ids it cannot take from record_id /
                // record_sub_id with their empty default, so only transfers
                // without them can be referenced.
                for transfer in table.rows.iter().filter(|transfer| {
                    [
                        transfer.from_trip_id,
                        transfer.to_trip_id,
                        transfer.from_route_id,
                        transfer.to_route_id,
                    ]
                    .iter()
                    .all(|id| id.is_none_or(|id| id.0 == 0))
                }) {
                    let from = transfer.from_stop_id.filter(|id| id.0 != 0);
                    let to = transfer.to_stop_id.filter(|id| id.0 != 0);
                    if let (Some(from), Some(to)) = (from, to) {
                        set.insert((self.resolved(from), self.resolved(to)));
                    }
                }
            }
            self.transfers = Some(set);
        }
        self.transfers.as_ref().expect("built above")
    }
}

fn table_spec(table_name: &str, feed: &GtfsFeed) -> Option<TableSpec> {
    match table_name {
        "agency" => Some(TableSpec::One {
            exists: agency_exists,
        }),
        "stops" if feed.table_status(crate::feed::STOPS_FILE) != TableStatus::MissingFile => {
            Some(TableSpec::One {
                exists: stop_exists,
            })
        }
        "routes" => Some(TableSpec::One {
            exists: route_exists,
        }),
        "trips" => Some(TableSpec::One {
            exists: trip_exists,
        }),
        "stop_times" => Some(TableSpec::Two {
            exists: stop_time_exists,
        }),
        "calendar" => feed.calendar.as_ref().map(|_| TableSpec::One {
            exists: calendar_exists,
        }),
        "calendar_dates" => feed.calendar_dates.as_ref().map(|_| TableSpec::Two {
            exists: calendar_date_exists,
        }),
        "shapes" => feed.shapes.as_ref().map(|_| TableSpec::Two {
            exists: shape_exists,
        }),
        "frequencies" => feed.frequencies.as_ref().map(|_| TableSpec::Two {
            exists: frequency_exists,
        }),
        "transfers" => feed.transfers.as_ref().map(|_| TableSpec::Two {
            exists: transfer_exists,
        }),
        "fare_attributes" => feed.fare_attributes.as_ref().map(|_| TableSpec::One {
            exists: fare_attribute_exists,
        }),
        "levels" => feed.levels.as_ref().map(|_| TableSpec::One {
            exists: level_exists,
        }),
        "pathways" => feed.pathways.as_ref().map(|_| TableSpec::One {
            exists: pathway_exists,
        }),
        "attributions" => feed.attributions.as_ref().map(|_| TableSpec::One {
            exists: attribution_exists,
        }),
        "areas" => feed.areas.as_ref().map(|_| TableSpec::One {
            exists: area_exists,
        }),
        "fare_media" => feed.fare_media.as_ref().map(|_| TableSpec::One {
            exists: fare_media_exists,
        }),
        "rider_categories" => feed.rider_categories.as_ref().map(|_| TableSpec::One {
            exists: rider_category_exists,
        }),
        "location_groups" => feed.location_groups.as_ref().map(|_| TableSpec::One {
            exists: location_group_exists,
        }),
        "networks" => feed.networks.as_ref().map(|_| TableSpec::One {
            exists: network_exists,
        }),
        "route_networks" => feed.route_networks.as_ref().map(|_| TableSpec::One {
            exists: route_network_exists,
        }),
        "booking_rules" => feed.booking_rules.as_ref().map(|_| TableSpec::One {
            exists: booking_rule_exists,
        }),
        // Tables whose primary key has several columns that record_id and
        // record_sub_id cannot address: the canonical lookup never finds a row.
        "fare_rules" => feed.fare_rules.as_ref().map(|_| UNADDRESSABLE),
        "fare_products" => feed.fare_products.as_ref().map(|_| UNADDRESSABLE),
        "fare_leg_rules" => feed.fare_leg_rules.as_ref().map(|_| UNADDRESSABLE),
        "fare_transfer_rules" => feed.fare_transfer_rules.as_ref().map(|_| UNADDRESSABLE),
        "stop_areas" => feed.stop_areas.as_ref().map(|_| UNADDRESSABLE),
        "timeframes" => feed.timeframes.as_ref().map(|_| UNADDRESSABLE),
        "translations" => feed.translations.as_ref().map(|_| UNADDRESSABLE),
        // Tables without a primary key.
        "feed_info" => feed.feed_info.as_ref().map(|_| TableSpec::None),
        "fare_leg_join_rules" => feed.fare_leg_join_rules.as_ref().map(|_| TableSpec::None),
        "location_group_stops" => feed.location_group_stops.as_ref().map(|_| TableSpec::None),
        _ => None,
    }
}

const UNADDRESSABLE: TableSpec = TableSpec::Two {
    exists: |_, _, _| false,
};

fn booking_rule_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("booking_rules").contains(record_id)
}

fn agency_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("agency").contains(record_id)
}

fn stop_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("stops").contains(record_id)
}

fn route_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("routes").contains(record_id)
}

fn trip_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("trips").contains(record_id)
}

fn stop_time_exists(index: &mut ExistenceIndex, record_id: &str, record_sub_id: &str) -> bool {
    let Ok(sequence) = record_sub_id.parse::<u32>() else {
        return false;
    };
    index
        .stop_sequences(record_id)
        .binary_search(&sequence)
        .is_ok()
}

fn calendar_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("calendar").contains(record_id)
}

fn calendar_date_exists(index: &mut ExistenceIndex, record_id: &str, record_sub_id: &str) -> bool {
    let Ok(date) = GtfsDate::parse(record_sub_id) else {
        return false;
    };
    index
        .calendar_dates()
        .get(record_id)
        .is_some_and(|dates| dates.contains(&date))
}

fn shape_exists(index: &mut ExistenceIndex, record_id: &str, record_sub_id: &str) -> bool {
    let Ok(sequence) = record_sub_id.parse::<u32>() else {
        return false;
    };
    index
        .two_key_u32("shapes")
        .get(record_id)
        .is_some_and(|sequences| sequences.contains(&sequence))
}

fn frequency_exists(index: &mut ExistenceIndex, record_id: &str, record_sub_id: &str) -> bool {
    let Ok(start_time) = GtfsTime::parse(record_sub_id) else {
        return false;
    };
    index
        .frequencies()
        .get(record_id)
        .is_some_and(|times| times.contains(&start_time))
}

fn transfer_exists(index: &mut ExistenceIndex, record_id: &str, record_sub_id: &str) -> bool {
    index
        .transfers()
        .contains(&(record_id.to_string(), record_sub_id.to_string()))
}

fn fare_attribute_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("fare_attributes").contains(record_id)
}

fn level_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("levels").contains(record_id)
}

fn pathway_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("pathways").contains(record_id)
}

fn attribution_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("attributions").contains(record_id)
}

fn area_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("areas").contains(record_id)
}

fn fare_media_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("fare_media").contains(record_id)
}

fn rider_category_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("rider_categories").contains(record_id)
}

fn location_group_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("location_groups").contains(record_id)
}

fn network_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("networks").contains(record_id)
}

fn route_network_exists(index: &mut ExistenceIndex, record_id: &str) -> bool {
    index.one_key("route_networks").contains(record_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Stop, StopTime, Translation};

    fn feed_with_stops_and_translations(
        rows: Vec<(&str, &str, Option<&str>, Option<&str>)>,
    ) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_name".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                stop_name: Some("Main Street".into()),
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        let translations: Vec<Translation> = rows
            .into_iter()
            .map(|(table, field, record_id, field_value)| Translation {
                table_name: Some(feed.pool.intern(table)),
                field_name: Some(feed.pool.intern(field)),
                language: feed.pool.intern("fr"),
                translation: "x".into(),
                record_id: record_id.map(|id| feed.pool.intern(id)),
                field_value: field_value.map(Into::into),
                ..Default::default()
            })
            .collect();
        feed.translations = Some(CsvTable {
            headers: vec![
                "table_name".into(),
                "field_name".into(),
                "language".into(),
                "translation".into(),
                "record_id".into(),
                "field_value".into(),
            ],
            row_numbers: (2..2 + translations.len() as u64).collect(),
            rows: translations,
        });
        feed
    }

    fn run(feed: &GtfsFeed) -> Vec<ValidationNotice> {
        let mut notices = NoticeContainer::new();
        TranslationFieldAndReferenceValidator.validate(feed, &mut notices);
        notices.iter().cloned().collect()
    }

    #[test]
    fn detects_unknown_field_name() {
        let feed = feed_with_stops_and_translations(vec![
            ("stops", "stop_nme", Some("S1"), None),
            // An unknown field name stops the row's checks: no foreign key notice.
            ("stops", "bogus", Some("S9"), None),
            // A column this crate accepts but the canonical schema does not.
            ("routes", "route_branding_url", None, Some("x")),
        ]);

        let notices = run(&feed);

        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(notices
            .iter()
            .all(|n| n.code == CODE_TRANSLATION_UNKNOWN_FIELD_NAME
                && n.severity == NoticeSeverity::Warning));
        assert_eq!(notices[0].context["csvRowNumber"], serde_json::json!(2));
        assert_eq!(notices[0].context["tableName"], serde_json::json!("stops"));
        assert_eq!(
            notices[0].context["fieldName"],
            serde_json::json!("stop_nme")
        );
    }

    #[test]
    fn detects_unknown_field_value() {
        let feed = feed_with_stops_and_translations(vec![
            ("stops", "stop_name", None, Some("Main Street")),
            ("stops", "stop_name", None, Some("Main St")),
            ("stops", "stop_id", None, Some("S1")),
        ]);

        let notices = run(&feed);

        assert_eq!(notices.len(), 1, "{notices:?}");
        let notice = &notices[0];
        assert_eq!(notice.code, CODE_TRANSLATION_UNKNOWN_FIELD_VALUE);
        assert_eq!(notice.severity, NoticeSeverity::Warning);
        assert_eq!(notice.context["csvRowNumber"], serde_json::json!(3));
        assert_eq!(notice.context["tableName"], serde_json::json!("stops"));
        assert_eq!(notice.context["fieldName"], serde_json::json!("stop_name"));
        assert_eq!(notice.context["fieldValue"], serde_json::json!("Main St"));
    }

    #[test]
    fn does_not_check_field_values_of_non_text_columns() {
        let feed = feed_with_stops_and_translations(vec![
            ("stops", "wheelchair_boarding", None, Some("7")),
            ("stops", "stop_lat", None, Some("1.5")),
            ("stops", "stop_timezone", None, Some("Mars/Base")),
        ]);

        assert!(run(&feed).is_empty());
    }

    #[test]
    fn reports_unexpected_record_id_before_unknown_field_value() {
        let feed =
            feed_with_stops_and_translations(vec![("stops", "stop_name", Some("S1"), Some("No"))]);

        let codes: Vec<_> = run(&feed).into_iter().map(|n| n.code).collect();
        assert_eq!(
            codes,
            vec![
                CODE_TRANSLATION_UNEXPECTED_VALUE.to_string(),
                CODE_TRANSLATION_UNKNOWN_FIELD_VALUE.to_string()
            ]
        );
    }

    #[test]
    fn looks_tables_up_case_insensitively() {
        let feed = feed_with_stops_and_translations(vec![("Stops", "stop_name", Some("S9"), None)]);

        let notices = run(&feed);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].code, CODE_TRANSLATION_FOREIGN_KEY_VIOLATION);
        assert_eq!(notices[0].context["tableName"], serde_json::json!("Stops"));
    }

    #[test]
    fn absent_stops_table_is_unknown_even_on_a_flex_feed() {
        let mut feed =
            feed_with_stops_and_translations(vec![("stops", "stop_name", Some("S1"), None)]);
        feed.stops = Default::default();
        feed.locations = Some(Default::default());
        feed.table_statuses
            .insert(crate::feed::STOPS_FILE, crate::TableStatus::MissingFile);

        let notices = run(&feed);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, CODE_TRANSLATION_UNKNOWN_TABLE_NAME);
    }

    #[test]
    fn skips_feeds_with_parse_errors() {
        let mut feed = feed_with_stops_and_translations(vec![("unknown", "stop_name", None, None)]);
        feed.table_statuses
            .insert(crate::feed::STOPS_FILE, crate::TableStatus::ParseError);

        assert!(run(&feed).is_empty());
    }

    /// T2 has the same rows as T1. Those of T3 are backwards, with a row
    /// between them that has no trip_id.
    fn add_stop_times(feed: &mut GtfsFeed) {
        let stop_time = |(trip_id, stop_sequence, headsign)| StopTime {
            trip_id: feed.pool.intern(trip_id),
            stop_id: feed.pool.intern("S1"),
            stop_sequence,
            stop_headsign: Some(feed.pool.intern(headsign)),
            ..Default::default()
        };
        let rows = [
            ("T1", 1, "East"),
            ("T1", 5, "West"),
            ("T2", 1, "East"),
            ("T2", 5, "West"),
            ("T3", 7, "North"),
            ("", 9, "South"),
            ("T3", 2, ""),
        ];
        feed.stop_times = CsvTable {
            rows: rows.map(stop_time).to_vec(),
            ..Default::default()
        }
        .into();
    }

    #[test]
    fn finds_stop_times_by_trip_and_stop_sequence() {
        let known = [
            ("T1", "5"),
            ("T2", "1"),
            ("T2", "05"),
            ("T3", "2"),
            ("T3", "7"),
        ];
        let unknown = [
            ("T1", "2"),
            ("T3", "9"),
            ("S1", "1"),
            ("T4", "1"),
            ("T1", "x"),
        ];
        let records = [known, unknown].concat();
        let row = |&(record_id, _)| ("stop_times", "stop_headsign", Some(record_id), None);
        let mut feed = feed_with_stops_and_translations(records.iter().map(row).collect());
        let translations = &mut feed.translations.as_mut().unwrap().rows;
        for (translation, (_, record_sub_id)) in translations.iter_mut().zip(&records) {
            translation.record_sub_id = Some(feed.pool.intern(record_sub_id));
        }
        add_stop_times(&mut feed);

        let notices = run(&feed);
        let missing: Vec<_> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_TRANSLATION_FOREIGN_KEY_VIOLATION);
                ["recordId", "recordSubId"].map(|field| notice.context[field].as_str().unwrap())
            })
            .collect();
        assert_eq!(missing, unknown.map(<[&str; 2]>::from));
    }

    #[test]
    fn compares_field_values_with_all_stop_times() {
        let rows = [
            ("stop_headsign", "West"),
            ("stop_headsign", "South"),
            ("stop_headsign", "Up"),
            ("trip_id", "T2"),
            ("trip_id", "T3"),
            ("trip_id", "S1"),
            ("stop_id", "S1"),
            ("stop_id", "T1"),
            ("location_id", "S1"),
        ];
        let row = |(field, value)| ("stop_times", field, None, Some(value));
        let mut feed = feed_with_stops_and_translations(rows.map(row).to_vec());
        add_stop_times(&mut feed);

        let notices = run(&feed);
        let unknown: Vec<_> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_TRANSLATION_UNKNOWN_FIELD_VALUE);
                notice.context["csvRowNumber"].as_u64().unwrap()
            })
            .collect();
        assert_eq!(unknown, [4, 7, 9, 10]);
    }

    #[test]
    fn detects_unknown_table_name() {
        let mut feed = GtfsFeed::default();
        feed.translations = Some(CsvTable {
            headers: vec![
                "table_name".into(),
                "field_name".into(),
                "language".into(),
                "record_id".into(),
            ],
            rows: vec![Translation {
                table_name: Some(feed.pool.intern("unknown_table")),
                field_name: Some(feed.pool.intern("field")),
                language: feed.pool.intern("en"),
                record_id: Some(feed.pool.intern("1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TranslationFieldAndReferenceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSLATION_UNKNOWN_TABLE_NAME));
    }

    #[test]
    fn detects_foreign_key_violation() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        feed.translations = Some(CsvTable {
            headers: vec![
                "table_name".into(),
                "field_name".into(),
                "language".into(),
                "record_id".into(),
            ],
            rows: vec![Translation {
                table_name: Some(feed.pool.intern("stops")),
                field_name: Some(feed.pool.intern("stop_name")),
                language: feed.pool.intern("en"),
                record_id: Some(feed.pool.intern("S2")), // Does not exist
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TranslationFieldAndReferenceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSLATION_FOREIGN_KEY_VIOLATION));
    }

    #[test]
    fn passes_valid_translation() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        feed.translations = Some(CsvTable {
            headers: vec![
                "table_name".into(),
                "field_name".into(),
                "language".into(),
                "record_id".into(),
            ],
            rows: vec![Translation {
                table_name: Some(feed.pool.intern("stops")),
                field_name: Some(feed.pool.intern("stop_name")),
                language: feed.pool.intern("en"),
                record_id: Some(feed.pool.intern("S1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TranslationFieldAndReferenceValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}
