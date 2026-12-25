use std::fmt::Display;

use crate::feed::{
    AGENCY_FILE, AREAS_FILE, BOOKING_RULES_FILE, CALENDAR_FILE, FARE_ATTRIBUTES_FILE,
    FARE_MEDIA_FILE, FARE_PRODUCTS_FILE, FREQUENCIES_FILE, LEVELS_FILE, LOCATION_GROUPS_FILE,
    NETWORKS_FILE, PATHWAYS_FILE, RIDER_CATEGORIES_FILE, ROUTES_FILE, SHAPES_FILE, STOPS_FILE,
    TRANSFERS_FILE, TRANSLATIONS_FILE, TRIPS_FILE,
};
use crate::id_set::IdSet;
use crate::validation_context::thorough_mode_enabled;
use crate::{
    CsvTable, GtfsFeed, NoticeContainer, NoticeSeverity, StringPool, ValidationNotice, Validator,
};
use gtfs_guru_model::StringId;

const CODE_DUPLICATE_KEY: &str = "duplicate_key";

#[derive(Debug, Default)]
pub struct DuplicateKeyValidator;

impl Validator for DuplicateKeyValidator {
    fn name(&self) -> &'static str {
        "duplicate_key"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let pool = &feed.pool;
        if !feed.table_has_errors(AGENCY_FILE) {
            check_ids(
                notices,
                pool,
                &feed.agency,
                AGENCY_FILE,
                "agency_id",
                |row| row.agency_id.unwrap_or_default(),
            );
        }
        if feed.stops.has_repeated_ids() {
            check_ids(notices, pool, &feed.stops, STOPS_FILE, "stop_id", |row| {
                row.stop_id
            });
        }
        if feed.routes.has_repeated_ids() {
            check_ids(
                notices,
                pool,
                &feed.routes,
                ROUTES_FILE,
                "route_id",
                |row| row.route_id,
            );
        }
        if feed.trips.has_repeated_ids() {
            check_ids(notices, pool, &feed.trips, TRIPS_FILE, "trip_id", |row| {
                row.trip_id
            });
        }
        if let Some(calendar) = &feed.calendar {
            check_ids(
                notices,
                pool,
                calendar,
                CALENDAR_FILE,
                "service_id",
                |row| row.service_id,
            );
        }
        if let Some(fares) = &feed.fare_attributes {
            check_ids(
                notices,
                pool,
                fares,
                FARE_ATTRIBUTES_FILE,
                "fare_id",
                |row| row.fare_id,
            );
        }
        if let Some(media) = &feed.fare_media {
            check_ids(
                notices,
                pool,
                media,
                FARE_MEDIA_FILE,
                "fare_media_id",
                |row| row.fare_media_id,
            );
        }

        // The specification's primary key for fare_products.txt is the triple
        // of product, rider category and media, and the canonical validator
        // keys on the same triple. A product sold to several rider categories,
        // or on several media, repeats its id on purpose. Thorough mode keeps
        // the stricter reading of a globally unique fare_product_id.
        if let Some(products) = &feed.fare_products {
            let thorough = thorough_mode_enabled();
            let keys = products.rows.iter().map(|row| {
                let sold_to = [row.rider_category_id, row.fare_media_id];
                let sold_to = sold_to.map(Option::unwrap_or_default);
                (row.fare_product_id, (!thorough).then_some(sold_to))
            });
            check_keys(notices, products, FARE_PRODUCTS_FILE, keys, |row| {
                ("fare_product_id".into(), pool.resolve(row.fare_product_id))
            });
        }

        if let Some(areas) = &feed.areas {
            check_ids(notices, pool, areas, AREAS_FILE, "area_id", |row| {
                row.area_id
            });
        }
        if let Some(levels) = &feed.levels {
            check_ids(notices, pool, levels, LEVELS_FILE, "level_id", |row| {
                row.level_id
            });
        }
        if let Some(pathways) = &feed.pathways {
            check_ids(
                notices,
                pool,
                pathways,
                PATHWAYS_FILE,
                "pathway_id",
                |row| row.pathway_id,
            );
        }
        if let Some(groups) = &feed.location_groups {
            check_ids(
                notices,
                pool,
                groups,
                LOCATION_GROUPS_FILE,
                "location_group_id",
                |row| row.location_group_id,
            );
        }
        if let Some(rules) = &feed.booking_rules {
            check_ids(
                notices,
                pool,
                rules,
                BOOKING_RULES_FILE,
                "booking_rule_id",
                |row| row.booking_rule_id,
            );
        }
        if let Some(networks) = &feed.networks {
            check_ids(
                notices,
                pool,
                networks,
                NETWORKS_FILE,
                "network_id",
                |row| row.network_id,
            );
        }
        if let Some(categories) = &feed.rider_categories {
            check_ids(
                notices,
                pool,
                categories,
                RIDER_CATEGORIES_FILE,
                "rider_category_id",
                |row| row.rider_category_id,
            );
        }

        if let Some(transfers) = &feed.transfers {
            let keys = transfers.rows.iter().map(|row| {
                let to_stop_id = row.to_stop_id.unwrap_or_default();
                // Only transfers between two stops have a key.
                let from_stop_id = row.from_stop_id.filter(|_| to_stop_id.0 != 0);
                let rest = [
                    row.from_route_id,
                    row.to_route_id,
                    row.from_trip_id,
                    row.to_trip_id,
                ];
                (
                    from_stop_id.unwrap_or_default(),
                    (to_stop_id, rest.map(Option::unwrap_or_default)),
                )
            });
            check_keys(notices, transfers, TRANSFERS_FILE, keys, |row| {
                // The key is only as wide as the columns this row
                // actually fills, and the reported field names must
                // name exactly those columns.
                let columns = [
                    ("from_stop_id", row.from_stop_id),
                    ("to_stop_id", row.to_stop_id),
                    ("from_route_id", row.from_route_id),
                    ("to_route_id", row.to_route_id),
                    ("from_trip_id", row.from_trip_id),
                    ("to_trip_id", row.to_trip_id),
                ];
                let (names, values): (Vec<_>, Vec<_>) = columns
                    .into_iter()
                    .filter_map(|(name, id)| Some((name, pool.resolve(id?))))
                    .unzip();
                (names.join(","), values.join(","))
            });
        }

        if let Some(shapes) = &feed.shapes {
            // Points with the same sequence are next to each other in a line,
            // the one that is first in the file before the others.
            let mut repeated = Vec::new();
            for line in shapes.packed().lines().filter(|line| !line.grows()) {
                let mut first = 0;
                for at in 1..line.len() {
                    let sequence = line.sequence(at);
                    if sequence == line.sequence(first) {
                        let rows = (line.row_number(at), line.row_number(first));
                        repeated.push((rows, line.shape_id(), sequence));
                    } else {
                        first = at;
                    }
                }
            }
            repeated.sort_unstable();
            for ((row_number, first_row), shape_id, sequence) in repeated {
                notices.push(duplicate_key_notice(
                    SHAPES_FILE,
                    row_number,
                    "shape_id,shape_pt_sequence",
                    &format!("{},{}", feed.pool.resolve(shape_id), sequence),
                    first_row,
                ));
            }
        }
        if let Some(translations) = feed
            .translations
            .as_ref()
            .filter(|_| !feed.table_has_errors(TRANSLATIONS_FILE))
        {
            // The translated text itself is not part of the key. Java lists
            // only populated key fields in the notice, in schema order.
            check_keys(
                notices,
                translations,
                TRANSLATIONS_FILE,
                translations.rows.iter().map(|row| {
                    (
                        row.table_name.unwrap_or_default(),
                        (
                            row.field_name,
                            row.language,
                            row.record_id,
                            row.record_sub_id,
                            row.field_value.as_deref(),
                        ),
                    )
                }),
                |row| {
                    let mut names = Vec::new();
                    let mut values = Vec::new();
                    for (field, id) in [
                        ("table_name", row.table_name),
                        ("field_name", row.field_name),
                        ("language", Some(row.language)),
                        ("record_id", row.record_id),
                        ("record_sub_id", row.record_sub_id),
                    ] {
                        if let Some(id) = id.filter(|id| id.0 != 0) {
                            names.push(field);
                            values.push(feed.pool.resolve(id).as_str().to_owned());
                        }
                    }
                    if let Some(value) = row.field_value.as_deref().filter(|v| !v.is_empty()) {
                        names.push("field_value");
                        values.push(value.to_owned());
                    }
                    (names.join(","), values.join(","))
                },
            );
        }
        if let Some(frequencies) = feed
            .frequencies
            .as_ref()
            .filter(|_| !feed.table_has_errors(FREQUENCIES_FILE))
        {
            check_duplicate_keys(
                notices,
                &feed.pool,
                frequencies,
                FREQUENCIES_FILE,
                "trip_id,start_time",
                |row| (row.trip_id, row.start_time.to_string()),
            );
        }
    }
}

/// [`check_keys`] for a table whose key is one id.
fn check_ids<T>(
    notices: &mut NoticeContainer,
    pool: &StringPool,
    table: &CsvTable<T>,
    filename: &str,
    field: &str,
    id_of: impl Fn(&T) -> StringId,
) {
    // A list of ids has one type for all tables, which then share the search.
    let ids: Vec<_> = table.rows.iter().map(|row| (id_of(row), ())).collect();
    check_keys(notices, table, filename, ids.iter().copied(), |row| {
        (field.into(), pool.resolve(id_of(row)))
    });
}

/// [`check_keys`] for a table whose key is an id and a value.
fn check_duplicate_keys<T, V: Ord + Display>(
    notices: &mut NoticeContainer,
    pool: &StringPool,
    table: &CsvTable<T>,
    filename: &str,
    fields: &str,
    key_of: impl Fn(&T) -> (StringId, V),
) {
    let keys = table.rows.iter().map(&key_of);
    check_keys(notices, table, filename, keys, |row| {
        let (id, value) = key_of(row);
        (fields.into(), format!("{},{}", pool.resolve(id), value))
    });
}

/// Reports every row that has the key of an earlier one. `describe` gives the
/// names and the values of the columns in the key.
fn check_keys<T, V: Ord>(
    notices: &mut NoticeContainer,
    table: &CsvTable<T>,
    filename: &str,
    keys: impl Iterator<Item = (StringId, V)> + Clone,
    describe: impl Fn(&T) -> (String, String),
) {
    for (index, first) in repeated_keys(keys) {
        notices.push_with(CODE_DUPLICATE_KEY, NoticeSeverity::Error, || {
            let (names, values) = describe(&table.rows[index]);
            duplicate_key_notice(
                filename,
                table.row_number(index),
                &names,
                &values,
                table.row_number(first),
            )
        });
    }
}

/// The rows whose key an earlier row has, each with the first row of that key,
/// in the order of the table. A key is an id and what tells the rows with this
/// id apart; rows with a blank id have none.
///
/// Files keep the rows of an id together, so a row is only compared with its
/// neighbours of the same id. A map of all keys takes more memory than a table
/// like calendar_dates.txt itself.
pub(super) fn repeated_keys<V: Ord>(
    keys: impl Iterator<Item = (StringId, V)> + Clone,
) -> Vec<(usize, usize)> {
    let keys = keys.zip(0..).filter(|((id, _), _)| id.0 != 0);
    let mut repeated = Vec::new();
    let mut seen = IdSet::default();
    let mut current = StringId(0);
    let mut together = Vec::new();
    for key in keys.clone() {
        let (id, _) = key.0;
        if id != current {
            add_repeated(&mut together, &mut repeated);
            together.clear();
            current = id;
            if !seen.insert(id) {
                // The id comes back after others: take the whole table at once.
                repeated.clear();
                together.extend(keys);
                break;
            }
        }
        together.push(key);
    }
    add_repeated(&mut together, &mut repeated);
    repeated.sort_unstable();
    repeated
}

/// Adds every row of `keys` that has the key of an earlier one, together with
/// the first row of that key.
fn add_repeated<V: Ord>(keys: &mut [((StringId, V), u32)], repeated: &mut Vec<(usize, usize)>) {
    if keys.is_sorted_by(|(a, _), (b, _)| a < b) {
        return;
    }
    keys.sort_unstable();
    for same in keys.chunk_by(|(a, _), (b, _)| a == b) {
        let first = same[0].1 as usize;
        repeated.extend(same[1..].iter().map(|&(_, row)| (row as usize, first)));
    }
}

fn duplicate_key_notice(
    filename: &str,
    row_number: u64,
    field_name: &str,
    field_value: &str,
    prev_row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_DUPLICATE_KEY,
        NoticeSeverity::Error,
        "Duplicate primary key value",
    );
    // Field names follow the canonical validator's DuplicateKeyNotice.
    notice.insert_context_field("filename", filename);
    notice.insert_context_field("oldCsvRowNumber", prev_row_number);
    notice.insert_context_field("newCsvRowNumber", row_number);
    notice.insert_context_field("fieldName1", field_name);
    notice.insert_context_field("fieldValue1", field_value);
    notice.field_order = vec![
        "filename".into(),
        "oldCsvRowNumber".into(),
        "newCsvRowNumber".into(),
        "fieldName1".into(),
        "fieldValue1".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use gtfs_guru_model::{FareProduct, Frequency, GtfsTime, Route, RouteType, Shape, Stop, Trip};

    #[test]
    fn translation_key_includes_the_target_but_excludes_translated_text() {
        let mut feed = GtfsFeed::default();
        let translation = |value: &str, text: &str| gtfs_guru_model::Translation {
            table_name: Some(feed.pool.intern("stops")),
            field_name: Some(feed.pool.intern("stop_name")),
            language: feed.pool.intern("de"),
            field_value: Some(value.into()),
            translation: text.into(),
            ..Default::default()
        };
        feed.translations = Some(CsvTable {
            rows: vec![
                translation("A", "X"),
                translation("B", "X"),
                translation("A", "Y"),
            ],
            row_numbers: vec![2, 4, 7],
            ..Default::default()
        });
        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);
        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(
            notice.context["fieldName1"],
            "table_name,field_name,language,field_value"
        );
        assert_eq!(notice.context["fieldValue1"], "stops,stop_name,de,A");
        assert_eq!(notice.context["oldCsvRowNumber"], 2);
        assert_eq!(notice.context["newCsvRowNumber"], 7);
    }

    #[test]
    fn duplicate_shape_points_reference_the_first_csv_row() {
        let mut feed = GtfsFeed::default();
        let shape = feed.pool.intern("shape1");
        let point = |shape_id, shape_pt_sequence| Shape {
            shape_id,
            shape_pt_sequence,
            ..Default::default()
        };
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into(), "shape_pt_sequence".into()],
            rows: vec![
                point(shape, 4),
                point(shape, 5),
                point(shape, 4),
                point(shape, 4),
                point(StringId(0), 4),
                point(StringId(0), 4),
            ],
            row_numbers: vec![5, 6, 9, 10, 11, 12],
        }));

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 2);
        for (notice, duplicate_row) in notices.iter().zip([9, 10]) {
            assert_eq!(notice.code, CODE_DUPLICATE_KEY);
            assert_eq!(notice.context["filename"], SHAPES_FILE);
            assert_eq!(notice.context["oldCsvRowNumber"], 5);
            assert_eq!(notice.context["newCsvRowNumber"], duplicate_row);
            assert_eq!(notice.context["fieldName1"], "shape_id,shape_pt_sequence");
            assert_eq!(notice.context["fieldValue1"], "shape1,4");
        }
    }

    #[test]
    fn duplicate_points_of_several_shapes_are_in_the_order_of_the_file() {
        let mut feed = GtfsFeed::default();
        let point = |(shape_id, shape_pt_sequence)| Shape {
            shape_id: feed.pool.intern(shape_id),
            shape_pt_sequence,
            ..Default::default()
        };
        let rows = [("A", 1), ("B", 7), ("A", 2), ("B", 7), ("A", 1), ("B", 3)];
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: Vec::new(),
            rows: rows.map(point).into(),
            row_numbers: vec![2, 3, 4, 5, 6, 7],
        }));

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        let field = |name: &str| -> Vec<_> {
            let notices = notices.iter();
            notices.map(|notice| notice.context[name].clone()).collect()
        };
        assert_eq!(field("oldCsvRowNumber"), [3, 2]);
        assert_eq!(field("newCsvRowNumber"), [5, 6]);
        assert_eq!(field("fieldValue1"), ["B,7", "A,1"]);
    }

    #[test]
    fn frequencies_with_the_same_trip_and_start_time_are_duplicates() {
        let mut feed = GtfsFeed::default();
        let trip_id = feed.pool.intern("trip1");
        let other_trip = feed.pool.intern("trip2");
        let frequency = |trip_id, end| Frequency {
            trip_id,
            start_time: GtfsTime::from_seconds(8 * 3600),
            end_time: GtfsTime::from_seconds(end * 3600),
            headway_secs: 600,
            ..Default::default()
        };
        feed.frequencies = Some(CsvTable {
            headers: vec!["trip_id".into(), "start_time".into()],
            rows: vec![
                frequency(trip_id, 9),
                frequency(other_trip, 9),
                frequency(trip_id, 10),
            ],
            row_numbers: vec![2, 3, 5],
        });

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
        assert_eq!(notice.context["filename"], FREQUENCIES_FILE);
        assert_eq!(notice.context["oldCsvRowNumber"], 2);
        assert_eq!(notice.context["newCsvRowNumber"], 5);
        assert_eq!(notice.context["fieldName1"], "trip_id,start_time");
        assert_eq!(notice.context["fieldValue1"], "trip1,08:00:00");
    }

    #[test]
    fn detects_duplicate_stop_id() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
        assert_eq!(
            notice.context.get("fieldName1").unwrap().as_str().unwrap(),
            "stop_id"
        );
        assert_eq!(
            notice.context.get("fieldValue1").unwrap().as_str().unwrap(),
            "S1"
        );
        assert_eq!(
            notice
                .context
                .get("newCsvRowNumber")
                .unwrap()
                .as_u64()
                .unwrap(),
            3
        );
        assert_eq!(
            notice
                .context
                .get("oldCsvRowNumber")
                .unwrap()
                .as_u64()
                .unwrap(),
            2
        );
    }

    #[test]
    fn fare_product_repeated_per_rider_category_is_not_a_duplicate() {
        let mut feed = GtfsFeed::default();
        let product = feed.pool.intern("TBM_20314");
        let media = feed.pool.intern("TBM_carte");
        let student = feed.pool.intern("TBM_etudiant");
        let pupil = feed.pool.intern("TBM_sco16");
        feed.fare_products = Some(CsvTable {
            headers: vec![
                "fare_product_id".into(),
                "fare_media_id".into(),
                "rider_category_id".into(),
            ],
            rows: vec![
                FareProduct {
                    fare_product_id: product,
                    fare_media_id: Some(media),
                    rider_category_id: Some(student),
                    ..Default::default()
                },
                FareProduct {
                    fare_product_id: product,
                    fare_media_id: Some(media),
                    rider_category_id: Some(pupil),
                    ..Default::default()
                },
                // The same triple again: this one is a duplicate.
                FareProduct {
                    fare_product_id: product,
                    fare_media_id: Some(media),
                    rider_category_id: Some(pupil),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4],
        });

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
        assert_eq!(
            notice
                .context
                .get("oldCsvRowNumber")
                .unwrap()
                .as_u64()
                .unwrap(),
            3
        );
        assert_eq!(
            notice
                .context
                .get("newCsvRowNumber")
                .unwrap()
                .as_u64()
                .unwrap(),
            4
        );
    }

    #[test]
    fn detects_duplicate_route_id() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "route_type".into()],
            rows: vec![
                Route {
                    route_id: feed.pool.intern("R1"),
                    route_type: RouteType::Bus,
                    ..Default::default()
                },
                Route {
                    route_id: feed.pool.intern("R1"),
                    route_type: RouteType::Bus,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
        assert_eq!(
            notice.context.get("fieldName1").unwrap().as_str().unwrap(),
            "route_id"
        );
    }

    #[test]
    fn detects_duplicate_trip_id() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![
                Trip {
                    trip_id: feed.pool.intern("T1"),
                    ..Default::default()
                },
                Trip {
                    trip_id: feed.pool.intern("T1"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
        assert_eq!(
            notice.context.get("fieldName1").unwrap().as_str().unwrap(),
            "trip_id"
        );
    }

    #[test]
    fn passes_with_unique_ids() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.routes = CsvTable {
            headers: vec!["route_id".into()],
            rows: vec![
                Route {
                    route_id: feed.pool.intern("R1"),
                    route_type: RouteType::Bus,
                    ..Default::default()
                },
                Route {
                    route_id: feed.pool.intern("R2"),
                    route_type: RouteType::Bus,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn ignores_empty_ids() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![
                Stop {
                    stop_id: StringId(0),
                    ..Default::default()
                },
                Stop {
                    stop_id: StringId(0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    /// The same as [`repeated_keys`] with a map of all keys.
    fn repeated_by_map(keys: &[(StringId, u8)]) -> Vec<(usize, usize)> {
        let mut first_rows = std::collections::HashMap::new();
        let mut repeated = Vec::new();
        for (row, &key) in keys.iter().enumerate().filter(|(_, key)| key.0 .0 != 0) {
            let first = *first_rows.entry(key).or_insert(row);
            if first != row {
                repeated.push((row, first));
            }
        }
        repeated
    }

    #[test]
    fn repeated_keys_are_found_in_any_order_of_the_rows() {
        let mut random = 1_u32;
        let mut next = |below: u32| {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (random >> 16) % below
        };
        let mut found = [0, 0];
        for round in 0..2_000 {
            let mut keys: Vec<_> = (0..next(12))
                .map(|_| (StringId(next(4)), next(5) as u8))
                .collect();
            // Every other table has the rows of an id together.
            let together = round % 2;
            if together == 1 {
                keys.sort_by_key(|key| key.0);
            }
            let repeated = repeated_keys(keys.iter().copied());
            assert_eq!(repeated, repeated_by_map(&keys), "{keys:?}");
            found[together] += repeated.len();
        }
        assert!(found.iter().all(|&found| found > 100), "{found:?}");
    }

    fn found(feed: &GtfsFeed) -> Vec<(u64, u64, String, String)> {
        let mut notices = NoticeContainer::new();
        DuplicateKeyValidator.validate(feed, &mut notices);
        notices
            .iter()
            .map(|notice| {
                let row = |field: &str| notice.context[field].as_u64().unwrap();
                let value = |field: &str| notice.context[field].as_str().unwrap().to_string();
                (
                    row("oldCsvRowNumber"),
                    row("newCsvRowNumber"),
                    value("fieldName1"),
                    value("fieldValue1"),
                )
            })
            .collect()
    }

    #[test]
    fn repeated_transfers_name_the_columns_they_fill() {
        let mut feed = GtfsFeed::default();
        let id = |id: &str| (!id.is_empty()).then(|| feed.pool.intern(id));
        let rows = [
            ["A", "B", "", ""],
            ["A", "B", "R1", "T1"],
            ["B", "A", "", ""],
            ["A", "", "", ""],
            ["A", "B", "R1", "T1"],
            ["A", "B", "", ""],
            ["A", "", "", ""],
            ["A", "B", "R1", "T2"],
        ];
        let rows =
            rows.map(
                |[from_stop, to_stop, from_route, to_trip]| gtfs_guru_model::Transfer {
                    from_stop_id: id(from_stop),
                    to_stop_id: id(to_stop),
                    from_route_id: id(from_route),
                    to_trip_id: id(to_trip),
                    ..Default::default()
                },
            );
        feed.transfers = Some(CsvTable {
            rows: rows.to_vec(),
            ..Default::default()
        });

        let stops = "from_stop_id,to_stop_id";
        let all = "from_stop_id,to_stop_id,from_route_id,to_trip_id";
        assert_eq!(
            found(&feed),
            [
                (3, 6, all.into(), "A,B,R1,T1".into()),
                (2, 7, stops.into(), "A,B".into()),
            ]
        );
    }

    #[test]
    fn thorough_mode_wants_one_row_for_every_fare_product() {
        let mut feed = GtfsFeed::default();
        let rows = ["M1", "M2", "M1"].map(|media| FareProduct {
            fare_product_id: feed.pool.intern("P"),
            fare_media_id: Some(feed.pool.intern(media)),
            ..Default::default()
        });
        feed.fare_products = Some(CsvTable {
            rows: rows.to_vec(),
            ..Default::default()
        });

        let repeated = |row| (2, row, "fare_product_id".to_string(), "P".to_string());
        assert_eq!(found(&feed), [repeated(4)]);
        let _thorough = crate::set_thorough_mode_enabled(true);
        assert_eq!(found(&feed), [repeated(3), repeated(4)]);
    }
}
