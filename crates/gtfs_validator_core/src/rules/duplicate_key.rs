use std::collections::{hash_map::Entry, HashMap};
use std::{fmt::Display, hash::Hash};

use crate::feed::{
    AGENCY_FILE, AREAS_FILE, BOOKING_RULES_FILE, CALENDAR_FILE, FARE_ATTRIBUTES_FILE,
    FARE_MEDIA_FILE, FARE_PRODUCTS_FILE, FREQUENCIES_FILE, LEVELS_FILE, LOCATION_GROUPS_FILE,
    NETWORKS_FILE, PATHWAYS_FILE, RIDER_CATEGORIES_FILE, ROUTES_FILE, SHAPES_FILE, STOPS_FILE,
    TRANSFERS_FILE, TRIPS_FILE,
};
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
        // Agency: agency_id (only when multiple agencies exist)
        if feed.agency.rows.len() > 1 {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in feed.agency.rows.iter().enumerate() {
                let row_number = feed.agency.row_number(index);
                if let Some(agency_id) = row.agency_id {
                    if agency_id.0 != 0 {
                        if let Some(prev_row) = seen.get(&agency_id) {
                            let id_value = feed.pool.resolve(agency_id);
                            notices.push(duplicate_key_notice(
                                AGENCY_FILE,
                                row_number,
                                "agency_id",
                                id_value.as_str(),
                                *prev_row,
                            ));
                        } else {
                            seen.insert(agency_id, row_number);
                        }
                    }
                }
            }
        }

        // Stops: stop_id
        {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in feed.stops.rows.iter().enumerate() {
                let row_number = feed.stops.row_number(index);
                let id = row.stop_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            STOPS_FILE,
                            row_number,
                            "stop_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Routes: route_id
        {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in feed.routes.rows.iter().enumerate() {
                let row_number = feed.routes.row_number(index);
                let id = row.route_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            ROUTES_FILE,
                            row_number,
                            "route_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Trips: trip_id
        {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in feed.trips.rows.iter().enumerate() {
                let row_number = feed.trips.row_number(index);
                let id = row.trip_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            TRIPS_FILE,
                            row_number,
                            "trip_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Calendar: service_id
        if let Some(ref calendar) = feed.calendar {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in calendar.rows.iter().enumerate() {
                let row_number = calendar.row_number(index);
                let id = row.service_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            CALENDAR_FILE,
                            row_number,
                            "service_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Fare attributes: fare_id
        if let Some(ref fare_attributes) = feed.fare_attributes {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in fare_attributes.rows.iter().enumerate() {
                let row_number = fare_attributes.row_number(index);
                let id = row.fare_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            FARE_ATTRIBUTES_FILE,
                            row_number,
                            "fare_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Fare media: fare_media_id
        if let Some(ref fare_media) = feed.fare_media {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in fare_media.rows.iter().enumerate() {
                let row_number = fare_media.row_number(index);
                let id = row.fare_media_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            FARE_MEDIA_FILE,
                            row_number,
                            "fare_media_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Fare products: (fare_product_id, rider_category_id, fare_media_id)
        //
        // The specification's primary key for fare_products.txt is the triple,
        // and the canonical validator keys on the same triple. A product sold
        // to several rider categories, or on several media, repeats its id on
        // purpose. Thorough mode keeps the stricter reading of a globally
        // unique fare_product_id.
        if let Some(ref fare_products) = feed.fare_products {
            let mut seen: HashMap<(StringId, StringId, StringId), u64> = HashMap::new();
            for (index, row) in fare_products.rows.iter().enumerate() {
                let row_number = fare_products.row_number(index);
                let id = row.fare_product_id;
                if id.0 != 0 {
                    let key = if thorough_mode_enabled() {
                        (id, StringId(0), StringId(0))
                    } else {
                        (
                            id,
                            row.rider_category_id.unwrap_or(StringId(0)),
                            row.fare_media_id.unwrap_or(StringId(0)),
                        )
                    };

                    if let Some(prev_row) = seen.get(&key) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            FARE_PRODUCTS_FILE,
                            row_number,
                            "fare_product_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(key, row_number);
                    }
                }
            }
        }

        // Areas: area_id
        if let Some(ref areas) = feed.areas {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in areas.rows.iter().enumerate() {
                let row_number = areas.row_number(index);
                let id = row.area_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            AREAS_FILE,
                            row_number,
                            "area_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Levels: level_id
        if let Some(ref levels) = feed.levels {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in levels.rows.iter().enumerate() {
                let row_number = levels.row_number(index);
                let id = row.level_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            LEVELS_FILE,
                            row_number,
                            "level_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Pathways: pathway_id
        if let Some(ref pathways) = feed.pathways {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in pathways.rows.iter().enumerate() {
                let row_number = pathways.row_number(index);
                let id = row.pathway_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            PATHWAYS_FILE,
                            row_number,
                            "pathway_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Location groups: location_group_id
        if let Some(ref location_groups) = feed.location_groups {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in location_groups.rows.iter().enumerate() {
                let row_number = location_groups.row_number(index);
                let id = row.location_group_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            LOCATION_GROUPS_FILE,
                            row_number,
                            "location_group_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Booking rules: booking_rule_id
        if let Some(ref booking_rules) = feed.booking_rules {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in booking_rules.rows.iter().enumerate() {
                let row_number = booking_rules.row_number(index);
                let id = row.booking_rule_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            BOOKING_RULES_FILE,
                            row_number,
                            "booking_rule_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Networks: network_id
        if let Some(ref networks) = feed.networks {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in networks.rows.iter().enumerate() {
                let row_number = networks.row_number(index);
                let id = row.network_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            NETWORKS_FILE,
                            row_number,
                            "network_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Rider categories: rider_category_id
        if let Some(ref rider_categories) = feed.rider_categories {
            let mut seen: HashMap<StringId, u64> = HashMap::new();
            for (index, row) in rider_categories.rows.iter().enumerate() {
                let row_number = rider_categories.row_number(index);
                let id = row.rider_category_id;
                if id.0 != 0 {
                    if let Some(prev_row) = seen.get(&id) {
                        let id_value = feed.pool.resolve(id);
                        notices.push(duplicate_key_notice(
                            RIDER_CATEGORIES_FILE,
                            row_number,
                            "rider_category_id",
                            id_value.as_str(),
                            *prev_row,
                        ));
                    } else {
                        seen.insert(id, row_number);
                    }
                }
            }
        }

        // Transfers: from_stop_id, to_stop_id, from_route_id, to_route_id, from_trip_id, to_trip_id
        if let Some(ref transfers) = feed.transfers {
            let mut seen: HashMap<
                (StringId, StringId, StringId, StringId, StringId, StringId),
                u64,
            > = HashMap::new();
            for (index, row) in transfers.rows.iter().enumerate() {
                let row_number = transfers.row_number(index);
                let from_stop_id = row.from_stop_id.unwrap_or(StringId(0));
                let to_stop_id = row.to_stop_id.unwrap_or(StringId(0));
                if from_stop_id.0 != 0 && to_stop_id.0 != 0 {
                    let key = (
                        from_stop_id,
                        to_stop_id,
                        row.from_route_id.unwrap_or(StringId(0)),
                        row.to_route_id.unwrap_or(StringId(0)),
                        row.from_trip_id.unwrap_or(StringId(0)),
                        row.to_trip_id.unwrap_or(StringId(0)),
                    );
                    if let Some(prev_row) = seen.get(&key) {
                        // The key is only as wide as the columns this row
                        // actually fills, and the reported field names must
                        // name exactly those columns.
                        let mut name = String::from("from_stop_id,to_stop_id");
                        let mut val = format!(
                            "{},{}",
                            feed.pool.resolve(from_stop_id),
                            feed.pool.resolve(to_stop_id)
                        );
                        for (column, id) in [
                            ("from_route_id", row.from_route_id),
                            ("to_route_id", row.to_route_id),
                            ("from_trip_id", row.from_trip_id),
                            ("to_trip_id", row.to_trip_id),
                        ] {
                            if let Some(id) = id {
                                name.push(',');
                                name.push_str(column);
                                val.push(',');
                                val.push_str(feed.pool.resolve(id).as_str());
                            }
                        }

                        notices.push(duplicate_key_notice(
                            TRANSFERS_FILE,
                            row_number,
                            &name,
                            &val,
                            *prev_row,
                        ));
                    } else {
                        seen.insert(key, row_number);
                    }
                }
            }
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
        if let Some(frequencies) = &feed.frequencies {
            check_duplicate_keys(
                notices,
                &feed.pool,
                frequencies,
                FREQUENCIES_FILE,
                "trip_id,start_time",
                |row| (row.trip_id, row.start_time),
            );
        }
    }
}

fn check_duplicate_keys<T, V: Eq + Hash + Display>(
    notices: &mut NoticeContainer,
    pool: &StringPool,
    table: &CsvTable<T>,
    filename: &str,
    fields: &str,
    key_of: impl Fn(&T) -> (StringId, V),
) {
    let mut first_rows = HashMap::new();
    for (index, row) in table.rows.iter().enumerate() {
        let key = key_of(row);
        if key.0 == StringId(0) {
            continue;
        }
        let row_number = table.row_number(index);
        match first_rows.entry(key) {
            Entry::Occupied(first) => {
                let (id, value) = first.key();
                notices.push(duplicate_key_notice(
                    filename,
                    row_number,
                    fields,
                    &format!("{},{}", pool.resolve(*id), value),
                    *first.get(),
                ));
            }
            Entry::Vacant(slot) => {
                slot.insert(row_number);
            }
        }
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
}
