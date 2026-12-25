use rustc_hash::FxHashSet;

use crate::{
    feed::{
        AREAS_FILE, ATTRIBUTIONS_FILE, BOOKING_RULES_FILE, FARE_LEG_JOIN_RULES_FILE,
        FARE_LEG_RULES_FILE, FARE_MEDIA_FILE, FARE_PRODUCTS_FILE, FARE_TRANSFER_RULES_FILE,
        FREQUENCIES_FILE, LEVELS_FILE, LOCATION_GROUPS_FILE, LOCATION_GROUP_STOPS_FILE,
        NETWORKS_FILE, PATHWAYS_FILE, RIDER_CATEGORIES_FILE, ROUTES_FILE, ROUTE_NETWORKS_FILE,
        SHAPES_FILE, STOPS_FILE, STOP_AREAS_FILE, STOP_TIMES_FILE, TIMEFRAMES_FILE, TRIPS_FILE,
    },
    validation_context::thorough_mode_enabled,
    GtfsFeed, NoticeContainer, NoticeSeverity, TableStatus, ValidationNotice, Validator,
};

const CODE_FOREIGN_KEY_VIOLATION: &str = "foreign_key_violation";

const TRANSFERS_FILE: &str = "transfers.txt";
const FARE_RULES_FILE: &str = "fare_rules.txt";
const FARE_ATTRIBUTES_FILE: &str = "fare_attributes.txt";
const AGENCY_FILE: &str = "agency.txt";

#[derive(Debug, Default)]
pub struct ReferentialIntegrityValidator;

impl Validator for ReferentialIntegrityValidator {
    fn name(&self) -> &'static str {
        "referential_integrity"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let agency_ok = !feed.table_has_errors(AGENCY_FILE);
        // A feed with locations.geojson needs no stops.txt. As with every file
        // that may be absent, all references to it dangle then.
        let stops_ok = !feed.table_has_errors(STOPS_FILE)
            || feed.table_status(STOPS_FILE) == TableStatus::MissingFile;
        let routes_ok = !feed.table_has_errors(ROUTES_FILE);
        let trips_ok = !feed.table_has_errors(TRIPS_FILE);
        let stop_times_ok = !feed.table_has_errors(STOP_TIMES_FILE);
        let shapes_ok = !feed.table_has_errors(SHAPES_FILE);
        let networks_ok = !feed.table_has_errors(NETWORKS_FILE);
        let areas_ok = !feed.table_has_errors(AREAS_FILE);
        let fare_media_ok = !feed.table_has_errors(FARE_MEDIA_FILE);
        let fare_products_ok = !feed.table_has_errors(FARE_PRODUCTS_FILE);
        let rider_categories_ok = !feed.table_has_errors(RIDER_CATEGORIES_FILE);
        let timeframes_ok = !feed.table_has_errors(TIMEFRAMES_FILE);
        let fare_leg_rules_missing_required = feed
            .fare_leg_rules
            .as_ref()
            .map(|table| {
                table.rows.iter().any(|rule| {
                    rule.fare_product_id.0 == 0 || rule.leg_group_id.map_or(true, |id| id.0 == 0)
                })
            })
            .unwrap_or(false);
        let fare_leg_rules_ok =
            !feed.table_has_errors(FARE_LEG_RULES_FILE) && !fare_leg_rules_missing_required;
        let fare_transfer_rules_ok = !feed.table_has_errors(FARE_TRANSFER_RULES_FILE);
        let stop_areas_ok = !feed.table_has_errors(STOP_AREAS_FILE);
        let fare_leg_join_rules_ok = !feed.table_has_errors(FARE_LEG_JOIN_RULES_FILE);
        let location_groups_ok = !feed.table_has_errors(LOCATION_GROUPS_FILE);
        let location_group_stops_ok = !feed.table_has_errors(LOCATION_GROUP_STOPS_FILE);
        let booking_rules_ok = !feed.table_has_errors(BOOKING_RULES_FILE);
        let transfers_ok = !feed.table_has_errors(TRANSFERS_FILE);
        let route_networks_ok = !feed.table_has_errors(ROUTE_NETWORKS_FILE);
        let fare_rules_ok = !feed.table_has_errors(FARE_RULES_FILE);
        let fare_attributes_ok = !feed.table_has_errors(FARE_ATTRIBUTES_FILE);
        let levels_ok = !feed.table_has_errors(LEVELS_FILE);
        let pathways_ok = !feed.table_has_errors(PATHWAYS_FILE);
        let frequencies_ok = !feed.table_has_errors(FREQUENCIES_FILE);
        let attributions_ok = !feed.table_has_errors(ATTRIBUTIONS_FILE);

        let has_shape = |shape_id| {
            let shapes = feed.shapes.as_ref();
            shapes.is_some_and(|shapes| shapes.packed().position(shape_id).is_some())
        };
        let area_ids: FxHashSet<gtfs_guru_model::StringId> = if areas_ok {
            feed.areas
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|area| area.area_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let fare_media_ids: FxHashSet<gtfs_guru_model::StringId> = if fare_media_ok {
            feed.fare_media
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|fare_media| fare_media.fare_media_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let fare_product_ids: FxHashSet<gtfs_guru_model::StringId> = if fare_products_ok {
            feed.fare_products
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|fare_product| fare_product.fare_product_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let rider_category_ids: FxHashSet<gtfs_guru_model::StringId> = if rider_categories_ok {
            feed.rider_categories
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|category| category.rider_category_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let timeframe_group_ids: FxHashSet<gtfs_guru_model::StringId> = if timeframes_ok {
            feed.timeframes
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .filter_map(|timeframe| timeframe.timeframe_group_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let fare_leg_group_ids: FxHashSet<gtfs_guru_model::StringId> = if fare_leg_rules_ok {
            feed.fare_leg_rules
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .filter_map(|rule| rule.leg_group_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let location_group_ids: FxHashSet<gtfs_guru_model::StringId> = if location_groups_ok {
            feed.location_groups
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|group| group.location_group_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };
        let booking_rule_ids: FxHashSet<gtfs_guru_model::StringId> = if booking_rules_ok {
            feed.booking_rules
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|rule| rule.booking_rule_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };

        let fare_ids: FxHashSet<gtfs_guru_model::StringId> = if fare_attributes_ok {
            feed.fare_attributes
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|fare| fare.fare_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };

        let zone_ids: FxHashSet<gtfs_guru_model::StringId> = if stops_ok {
            feed.stops
                .rows
                .iter()
                .filter_map(|stop| stop.zone_id)
                .filter(|id| id.0 != 0)
                .collect()
        } else {
            FxHashSet::default()
        };

        let agency_ids: FxHashSet<gtfs_guru_model::StringId> = if agency_ok {
            feed.agency
                .rows
                .iter()
                .filter_map(|agency| agency.agency_id)
                .filter(|id| id.0 != 0)
                .collect()
        } else {
            FxHashSet::default()
        };

        let level_ids: FxHashSet<gtfs_guru_model::StringId> = if levels_ok {
            feed.levels
                .as_ref()
                .map(|table| {
                    table
                        .rows
                        .iter()
                        .map(|level| level.level_id)
                        .filter(|id| id.0 != 0)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            FxHashSet::default()
        };

        if stop_times_ok {
            let patterns = feed.stop_times.patterns();
            // All references except trip_id are fixed by the pattern.
            // Revisit only runs with failures, preserving CSV order and counts.
            let missing = |row: &gtfs_guru_model::StopTime| {
                let stop = row.stop_id;
                let group = row.location_group_id.filter(|id| {
                    id.0 != 0 && location_groups_ok && !location_group_ids.contains(id)
                });
                // When booking_rules.txt is absent, any reference is dangling.
                let booking = |id: &gtfs_guru_model::StringId| {
                    id.0 != 0 && booking_rules_ok && !booking_rule_ids.contains(id)
                };
                [
                    (stop.0 != 0 && stops_ok && feed.stops.position(stop).is_none())
                        .then_some((stop, "stop_id", STOPS_FILE, "stop_id")),
                    group.map(|id| {
                        (
                            id,
                            "location_group_id",
                            LOCATION_GROUPS_FILE,
                            "location_group_id",
                        )
                    }),
                    row.pickup_booking_rule_id.filter(booking).map(|id| {
                        (
                            id,
                            "pickup_booking_rule_id",
                            BOOKING_RULES_FILE,
                            "booking_rule_id",
                        )
                    }),
                    row.drop_off_booking_rule_id.filter(booking).map(|id| {
                        (
                            id,
                            "drop_off_booking_rule_id",
                            BOOKING_RULES_FILE,
                            "booking_rule_id",
                        )
                    }),
                ]
            };
            let invalid = patterns.map(|trip| {
                trip.rows
                    .iter()
                    .any(|row| missing(row).iter().any(Option::is_some))
            });
            // Keep a bounded sample per field during this single pass.
            // Merging in validator order lets drop-offs take precedence
            // over pickups even when both exceed the sample limit.
            let mut columns: [NoticeContainer; 5] =
                std::array::from_fn(|_| notices.empty_with_same_limit());
            let mut buffer = Vec::new();
            for run in patterns.runs() {
                let missing_trip =
                    trips_ok && run.trip_id.0 != 0 && feed.trips.position(run.trip_id).is_none();
                if !missing_trip && !invalid[run.pattern as usize] {
                    continue;
                }
                let rows = patterns.read(run, &mut buffer);
                for (index, row) in rows.rows.iter().enumerate() {
                    let trip =
                        missing_trip.then_some((run.trip_id, "trip_id", TRIPS_FILE, "trip_id"));
                    let [stop, group, pickup, drop_off] = missing(row);
                    for (column, reference) in columns
                        .iter_mut()
                        .zip([drop_off, group, pickup, stop, trip])
                    {
                        let Some((id, field, parent, key)) = reference else {
                            continue;
                        };
                        column.push_with(CODE_FOREIGN_KEY_VIOLATION, NoticeSeverity::Error, || {
                            missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                STOP_TIMES_FILE,
                                field,
                                parent,
                                key,
                                feed.pool.resolve(id).as_str(),
                                rows.row_number(index),
                            )
                        });
                    }
                }
            }
            for column in columns {
                notices.merge(column);
            }
        }
        if trips_ok {
            for (index, trip) in feed.trips.rows.iter().enumerate() {
                let row_number = feed.trips.row_number(index);
                if routes_ok {
                    let route_id = trip.route_id;
                    if route_id.0 != 0 && feed.routes.position(route_id).is_none() {
                        let route_id_value = feed.pool.resolve(route_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            TRIPS_FILE,
                            "route_id",
                            ROUTES_FILE,
                            "route_id",
                            route_id_value.as_str(),
                            row_number,
                        ));
                    }
                }
                if shapes_ok {
                    if let Some(shape_id) = trip.shape_id.filter(|id| id.0 != 0) {
                        if !has_shape(shape_id) {
                            let shape_id_value = feed.pool.resolve(shape_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                TRIPS_FILE,
                                "shape_id",
                                SHAPES_FILE,
                                "shape_id",
                                shape_id_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                }
            }
        }

        // routes.txt → agency_id
        if routes_ok && agency_ok {
            for (index, route) in feed.routes.rows.iter().enumerate() {
                let row_number = feed.routes.row_number(index);
                if let Some(agency_id) = route.agency_id.filter(|id| id.0 != 0) {
                    if !agency_ids.contains(&agency_id) {
                        let val = feed.pool.resolve(agency_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            ROUTES_FILE,
                            "agency_id",
                            AGENCY_FILE,
                            "agency_id",
                            val.as_str(),
                            row_number,
                        ));
                    }
                }
            }
        }

        if stops_ok {
            for (index, stop) in feed.stops.rows.iter().enumerate() {
                let row_number = feed.stops.row_number(index);
                if let Some(parent_id) = stop.parent_station.filter(|id| id.0 != 0) {
                    if feed.stops.position(parent_id).is_none() {
                        let parent_id_value = feed.pool.resolve(parent_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            STOPS_FILE,
                            "parent_station",
                            STOPS_FILE,
                            "stop_id",
                            parent_id_value.as_str(),
                            row_number,
                        ));
                    }
                }
                // stops.txt → level_id
                if levels_ok {
                    if let Some(level_id) = stop.level_id.filter(|id| id.0 != 0) {
                        if !level_ids.contains(&level_id) {
                            let val = feed.pool.resolve(level_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                STOPS_FILE,
                                "level_id",
                                LEVELS_FILE,
                                "level_id",
                                val.as_str(),
                                row_number,
                            ));
                        }
                    }
                }
            }
        }

        if fare_products_ok {
            if let Some(fare_products) = &feed.fare_products {
                for (index, product) in fare_products.rows.iter().enumerate() {
                    let row_number = fare_products.row_number(index);
                    if fare_media_ok {
                        if let Some(fare_media_id) = product.fare_media_id.filter(|id| id.0 != 0) {
                            if !fare_media_ids.contains(&fare_media_id) {
                                let fare_media_value = feed.pool.resolve(fare_media_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_PRODUCTS_FILE,
                                    "fare_media_id",
                                    FARE_MEDIA_FILE,
                                    "fare_media_id",
                                    fare_media_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if rider_categories_ok {
                        if let Some(rider_category_id) =
                            product.rider_category_id.filter(|id| id.0 != 0)
                        {
                            if !rider_category_ids.contains(&rider_category_id) {
                                let rider_category_value = feed.pool.resolve(rider_category_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_PRODUCTS_FILE,
                                    "rider_category_id",
                                    RIDER_CATEGORIES_FILE,
                                    "rider_category_id",
                                    rider_category_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        if fare_leg_rules_ok {
            if let Some(fare_leg_rules) = &feed.fare_leg_rules {
                for (index, rule) in fare_leg_rules.rows.iter().enumerate() {
                    let row_number = fare_leg_rules.row_number(index);
                    if fare_products_ok {
                        let fare_product_id = rule.fare_product_id;
                        if fare_product_id.0 != 0 && !fare_product_ids.contains(&fare_product_id) {
                            let fare_product_value = feed.pool.resolve(fare_product_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                FARE_LEG_RULES_FILE,
                                "fare_product_id",
                                FARE_PRODUCTS_FILE,
                                "fare_product_id",
                                fare_product_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                    if areas_ok {
                        if let Some(area_id) = rule.from_area_id.filter(|id| id.0 != 0) {
                            if !area_ids.contains(&area_id) {
                                let area_value = feed.pool.resolve(area_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_RULES_FILE,
                                    "from_area_id",
                                    AREAS_FILE,
                                    "area_id",
                                    area_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(area_id) = rule.to_area_id.filter(|id| id.0 != 0) {
                            if !area_ids.contains(&area_id) {
                                let area_value = feed.pool.resolve(area_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_RULES_FILE,
                                    "to_area_id",
                                    AREAS_FILE,
                                    "area_id",
                                    area_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if timeframes_ok {
                        if let Some(timeframe_id) =
                            rule.from_timeframe_group_id.filter(|id| id.0 != 0)
                        {
                            if !timeframe_group_ids.contains(&timeframe_id) {
                                let timeframe_value = feed.pool.resolve(timeframe_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_RULES_FILE,
                                    "from_timeframe_group_id",
                                    TIMEFRAMES_FILE,
                                    "timeframe_group_id",
                                    timeframe_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(timeframe_id) =
                            rule.to_timeframe_group_id.filter(|id| id.0 != 0)
                        {
                            if !timeframe_group_ids.contains(&timeframe_id) {
                                let timeframe_value = feed.pool.resolve(timeframe_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_RULES_FILE,
                                    "to_timeframe_group_id",
                                    TIMEFRAMES_FILE,
                                    "timeframe_group_id",
                                    timeframe_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        if fare_transfer_rules_ok {
            if let Some(fare_transfer_rules) = &feed.fare_transfer_rules {
                for (index, rule) in fare_transfer_rules.rows.iter().enumerate() {
                    let row_number = fare_transfer_rules.row_number(index);
                    if fare_leg_rules_ok {
                        if let Some(group_id) = rule.from_leg_group_id.filter(|id| id.0 != 0) {
                            if !fare_leg_group_ids.contains(&group_id) {
                                let group_value = feed.pool.resolve(group_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_TRANSFER_RULES_FILE,
                                    "from_leg_group_id",
                                    FARE_LEG_RULES_FILE,
                                    "leg_group_id",
                                    group_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(group_id) = rule.to_leg_group_id.filter(|id| id.0 != 0) {
                            if !fare_leg_group_ids.contains(&group_id) {
                                let group_value = feed.pool.resolve(group_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_TRANSFER_RULES_FILE,
                                    "to_leg_group_id",
                                    FARE_LEG_RULES_FILE,
                                    "leg_group_id",
                                    group_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if fare_products_ok {
                        if let Some(fare_product_id) = rule.fare_product_id.filter(|id| id.0 != 0) {
                            if !fare_product_ids.contains(&fare_product_id) {
                                let fare_product_value = feed.pool.resolve(fare_product_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_TRANSFER_RULES_FILE,
                                    "fare_product_id",
                                    FARE_PRODUCTS_FILE,
                                    "fare_product_id",
                                    fare_product_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        if stop_areas_ok {
            if let Some(stop_areas) = &feed.stop_areas {
                for (index, row) in stop_areas.rows.iter().enumerate() {
                    let row_number = stop_areas.row_number(index);
                    if areas_ok {
                        let area_id = row.area_id;
                        if area_id.0 != 0 && !area_ids.contains(&area_id) {
                            let area_value = feed.pool.resolve(area_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                STOP_AREAS_FILE,
                                "area_id",
                                AREAS_FILE,
                                "area_id",
                                area_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                    if stops_ok {
                        let stop_id = row.stop_id;
                        if stop_id.0 != 0 && feed.stops.position(stop_id).is_none() {
                            let stop_value = feed.pool.resolve(stop_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                STOP_AREAS_FILE,
                                "stop_id",
                                STOPS_FILE,
                                "stop_id",
                                stop_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                }
            }
        }

        if fare_leg_join_rules_ok {
            if let Some(fare_leg_join_rules) = &feed.fare_leg_join_rules {
                for (index, row) in fare_leg_join_rules.rows.iter().enumerate() {
                    let row_number = fare_leg_join_rules.row_number(index);
                    if stops_ok {
                        if let Some(stop_id) = row.from_stop_id.filter(|id| id.0 != 0) {
                            if feed.stops.position(stop_id).is_none() {
                                let stop_value = feed.pool.resolve(stop_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_JOIN_RULES_FILE,
                                    "from_stop_id",
                                    STOPS_FILE,
                                    "stop_id",
                                    stop_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(stop_id) = row.to_stop_id.filter(|id| id.0 != 0) {
                            if feed.stops.position(stop_id).is_none() {
                                let stop_value = feed.pool.resolve(stop_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_JOIN_RULES_FILE,
                                    "to_stop_id",
                                    STOPS_FILE,
                                    "stop_id",
                                    stop_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    // area_id FK checks only in thorough mode (Java doesn't validate these)
                    if areas_ok && thorough_mode_enabled() {
                        if let Some(area_id) = row.from_area_id.filter(|id| id.0 != 0) {
                            if !area_ids.contains(&area_id) {
                                let area_value = feed.pool.resolve(area_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_JOIN_RULES_FILE,
                                    "from_area_id",
                                    AREAS_FILE,
                                    "area_id",
                                    area_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(area_id) = row.to_area_id.filter(|id| id.0 != 0) {
                            if !area_ids.contains(&area_id) {
                                let area_value = feed.pool.resolve(area_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_LEG_JOIN_RULES_FILE,
                                    "to_area_id",
                                    AREAS_FILE,
                                    "area_id",
                                    area_value.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        if route_networks_ok {
            if let Some(route_networks) = &feed.route_networks {
                let networks_file_ids: FxHashSet<gtfs_guru_model::StringId> = feed
                    .networks
                    .iter()
                    .flat_map(|networks| networks.rows.iter().map(|network| network.network_id))
                    .filter(|id| id.0 != 0)
                    .collect();
                for (index, row) in route_networks.rows.iter().enumerate() {
                    let row_number = route_networks.row_number(index);
                    if routes_ok {
                        let route_id = row.route_id;
                        if route_id.0 != 0 && feed.routes.position(route_id).is_none() {
                            let route_value = feed.pool.resolve(route_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                ROUTE_NETWORKS_FILE,
                                "route_id",
                                ROUTES_FILE,
                                "route_id",
                                route_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                    // route_networks.network_id references networks.txt
                    // alone: routes.network_id is the alternative to
                    // route_networks.txt, not a definition it can point at.
                    // Without networks.txt every reference dangles.
                    if networks_ok {
                        let network_id = row.network_id;
                        if network_id.0 != 0 && !networks_file_ids.contains(&network_id) {
                            let network_value = feed.pool.resolve(network_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                ROUTE_NETWORKS_FILE,
                                "network_id",
                                NETWORKS_FILE,
                                "network_id",
                                network_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                }
            }
        }

        // Java 9.0.1 has no foreign-key validators for this join table.
        // Keep both checks available to callers requesting extra diagnostics.
        if location_group_stops_ok && thorough_mode_enabled() {
            if let Some(location_group_stops) = &feed.location_group_stops {
                for (index, row) in location_group_stops.rows.iter().enumerate() {
                    let row_number = location_group_stops.row_number(index);
                    if location_groups_ok {
                        let location_group_id = row.location_group_id;
                        if location_group_id.0 != 0
                            && !location_group_ids.contains(&location_group_id)
                        {
                            let group_value = feed.pool.resolve(location_group_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                LOCATION_GROUP_STOPS_FILE,
                                "location_group_id",
                                LOCATION_GROUPS_FILE,
                                "location_group_id",
                                group_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                    if stops_ok {
                        let stop_id = row.stop_id;
                        if stop_id.0 != 0 && feed.stops.position(stop_id).is_none() {
                            let stop_value = feed.pool.resolve(stop_id);
                            notices.push(missing_ref_notice(
                                CODE_FOREIGN_KEY_VIOLATION,
                                LOCATION_GROUP_STOPS_FILE,
                                "stop_id",
                                STOPS_FILE,
                                "stop_id",
                                stop_value.as_str(),
                                row_number,
                            ));
                        }
                    }
                }
            }
        }

        if transfers_ok {
            if let Some(transfers) = &feed.transfers {
                for (index, transfer) in transfers.rows.iter().enumerate() {
                    let row_number = transfers.row_number(index);
                    if stops_ok {
                        if let Some(from_stop_id) = transfer.from_stop_id.filter(|id| id.0 != 0) {
                            if feed.stops.position(from_stop_id).is_none() {
                                let val = feed.pool.resolve(from_stop_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "from_stop_id",
                                    STOPS_FILE,
                                    "stop_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(to_stop_id) = transfer.to_stop_id.filter(|id| id.0 != 0) {
                            if feed.stops.position(to_stop_id).is_none() {
                                let val = feed.pool.resolve(to_stop_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "to_stop_id",
                                    STOPS_FILE,
                                    "stop_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if routes_ok {
                        if let Some(from_route_id) = transfer.from_route_id.filter(|id| id.0 != 0) {
                            if feed.routes.position(from_route_id).is_none() {
                                let val = feed.pool.resolve(from_route_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "from_route_id",
                                    ROUTES_FILE,
                                    "route_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(to_route_id) = transfer.to_route_id.filter(|id| id.0 != 0) {
                            if feed.routes.position(to_route_id).is_none() {
                                let val = feed.pool.resolve(to_route_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "to_route_id",
                                    ROUTES_FILE,
                                    "route_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if trips_ok {
                        if let Some(from_trip_id) = transfer.from_trip_id.filter(|id| id.0 != 0) {
                            if feed.trips.position(from_trip_id).is_none() {
                                let val = feed.pool.resolve(from_trip_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "from_trip_id",
                                    TRIPS_FILE,
                                    "trip_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                        if let Some(to_trip_id) = transfer.to_trip_id.filter(|id| id.0 != 0) {
                            if feed.trips.position(to_trip_id).is_none() {
                                let val = feed.pool.resolve(to_trip_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    TRANSFERS_FILE,
                                    "to_trip_id",
                                    TRIPS_FILE,
                                    "trip_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        if fare_rules_ok {
            if let Some(fare_rules) = &feed.fare_rules {
                // Java checks one column at a time. Visit them in validator
                // order before the sample limit discards later violations.
                use gtfs_guru_model::{FareRule, StringId};
                let mut check =
                    |field,
                     parent,
                     parent_field,
                     missing: &dyn Fn(&FareRule) -> Option<StringId>| {
                        for (index, rule) in fare_rules.rows.iter().enumerate() {
                            if let Some(id) = missing(rule).filter(|id| id.0 != 0) {
                                notices.push_with(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    NoticeSeverity::Error,
                                    || {
                                        missing_ref_notice(
                                            CODE_FOREIGN_KEY_VIOLATION,
                                            FARE_RULES_FILE,
                                            field,
                                            parent,
                                            parent_field,
                                            feed.pool.resolve(id).as_str(),
                                            fare_rules.row_number(index),
                                        )
                                    },
                                );
                            }
                        }
                    };
                let missing_zone = |id: &StringId| !zone_ids.contains(id);
                if stops_ok {
                    check("contains_id", STOPS_FILE, "zone_id", &|r| {
                        r.contains_id.filter(missing_zone)
                    });
                    check("destination_id", STOPS_FILE, "zone_id", &|r| {
                        r.destination_id.filter(missing_zone)
                    });
                }
                if fare_attributes_ok {
                    check("fare_id", FARE_ATTRIBUTES_FILE, "fare_id", &|r| {
                        (!fare_ids.contains(&r.fare_id)).then_some(r.fare_id)
                    });
                }
                if stops_ok {
                    check("origin_id", STOPS_FILE, "zone_id", &|r| {
                        r.origin_id.filter(missing_zone)
                    });
                }
                if routes_ok {
                    check("route_id", ROUTES_FILE, "route_id", &|r| {
                        r.route_id.filter(|id| feed.routes.position(*id).is_none())
                    });
                }
            }
        }

        if fare_attributes_ok {
            if let Some(fare_attrs) = &feed.fare_attributes {
                for (index, attr) in fare_attrs.rows.iter().enumerate() {
                    let row_number = fare_attrs.row_number(index);
                    if agency_ok {
                        if let Some(agency_id) = attr.agency_id.filter(|id| id.0 != 0) {
                            if !agency_ids.contains(&agency_id) {
                                let val = feed.pool.resolve(agency_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    FARE_ATTRIBUTES_FILE,
                                    "agency_id",
                                    AGENCY_FILE,
                                    "agency_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }

        // frequencies.txt → trip_id
        if frequencies_ok && trips_ok {
            if let Some(frequencies) = &feed.frequencies {
                for (index, freq) in frequencies.rows.iter().enumerate() {
                    let row_number = frequencies.row_number(index);
                    let trip_id = freq.trip_id;
                    if trip_id.0 != 0 && feed.trips.position(trip_id).is_none() {
                        let val = feed.pool.resolve(trip_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            FREQUENCIES_FILE,
                            "trip_id",
                            TRIPS_FILE,
                            "trip_id",
                            val.as_str(),
                            row_number,
                        ));
                    }
                }
            }
        }

        // pathways.txt → from_stop_id, to_stop_id
        if pathways_ok && stops_ok {
            if let Some(pathways) = &feed.pathways {
                for (index, pathway) in pathways.rows.iter().enumerate() {
                    let row_number = pathways.row_number(index);
                    let from_stop_id = pathway.from_stop_id;
                    if from_stop_id.0 != 0 && feed.stops.position(from_stop_id).is_none() {
                        let val = feed.pool.resolve(from_stop_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            PATHWAYS_FILE,
                            "from_stop_id",
                            STOPS_FILE,
                            "stop_id",
                            val.as_str(),
                            row_number,
                        ));
                    }
                    let to_stop_id = pathway.to_stop_id;
                    if to_stop_id.0 != 0 && feed.stops.position(to_stop_id).is_none() {
                        let val = feed.pool.resolve(to_stop_id);
                        notices.push(missing_ref_notice(
                            CODE_FOREIGN_KEY_VIOLATION,
                            PATHWAYS_FILE,
                            "to_stop_id",
                            STOPS_FILE,
                            "stop_id",
                            val.as_str(),
                            row_number,
                        ));
                    }
                }
            }
        }

        // attributions.txt → agency_id, route_id, trip_id
        if attributions_ok {
            if let Some(attributions) = &feed.attributions {
                for (index, attr) in attributions.rows.iter().enumerate() {
                    let row_number = attributions.row_number(index);
                    if agency_ok {
                        if let Some(agency_id) = attr.agency_id.filter(|id| id.0 != 0) {
                            if !agency_ids.contains(&agency_id) {
                                let val = feed.pool.resolve(agency_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    ATTRIBUTIONS_FILE,
                                    "agency_id",
                                    AGENCY_FILE,
                                    "agency_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if routes_ok {
                        if let Some(route_id) = attr.route_id.filter(|id| id.0 != 0) {
                            if feed.routes.position(route_id).is_none() {
                                let val = feed.pool.resolve(route_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    ATTRIBUTIONS_FILE,
                                    "route_id",
                                    ROUTES_FILE,
                                    "route_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                    if trips_ok {
                        if let Some(trip_id) = attr.trip_id.filter(|id| id.0 != 0) {
                            if feed.trips.position(trip_id).is_none() {
                                let val = feed.pool.resolve(trip_id);
                                notices.push(missing_ref_notice(
                                    CODE_FOREIGN_KEY_VIOLATION,
                                    ATTRIBUTIONS_FILE,
                                    "trip_id",
                                    TRIPS_FILE,
                                    "trip_id",
                                    val.as_str(),
                                    row_number,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

fn missing_ref_notice(
    code: &str,
    child_file: &str,
    child_field: &str,
    parent_file: &str,
    parent_field: &str,
    id: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        code,
        NoticeSeverity::Error,
        format!("missing referenced id {}", id),
    );
    notice.row = Some(row_number);
    notice.field_order = vec![
        "childFieldName".into(),
        "childFilename".into(),
        "csvRowNumber".into(),
        "fieldValue".into(),
        "parentFieldName".into(),
        "parentFilename".into(),
    ];
    notice.insert_context_field("childFieldName", child_field);
    notice.insert_context_field("childFilename", child_file);
    notice.insert_context_field("parentFieldName", parent_field);
    notice.insert_context_field("parentFilename", parent_file);
    notice.insert_context_field("fieldValue", id);
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Pathway, Route, RouteType, Shape, Stop, StopTime, Transfer, Trip};

    #[test]
    fn detects_missing_trip_id_in_stop_times() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("NONEXISTENT"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_FOREIGN_KEY_VIOLATION);
        assert_eq!(
            notice
                .context
                .get("childFieldName")
                .unwrap()
                .as_str()
                .unwrap(),
            "trip_id"
        );
        assert_eq!(
            notice.context.get("fieldValue").unwrap().as_str().unwrap(),
            "NONEXISTENT"
        );
    }

    #[test]
    fn detects_missing_stop_id_in_stop_times() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("NONEXISTENT"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_FOREIGN_KEY_VIOLATION);
        assert_eq!(
            notice
                .context
                .get("childFieldName")
                .unwrap()
                .as_str()
                .unwrap(),
            "stop_id"
        );
    }

    #[test]
    fn detects_missing_route_id_in_trips() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("NONEXISTENT"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_FOREIGN_KEY_VIOLATION);
        assert_eq!(
            notice
                .context
                .get("childFieldName")
                .unwrap()
                .as_str()
                .unwrap(),
            "route_id"
        );
    }

    #[test]
    fn detects_missing_shape_id_in_trips() {
        let mut feed = GtfsFeed::default();
        let trip = |shape_id| Trip {
            shape_id: Some(feed.pool.intern(shape_id)),
            ..Default::default()
        };
        feed.trips = CsvTable {
            rows: ["SH1", "NONEXISTENT", ""].map(trip).into(),
            ..Default::default()
        }
        .into();
        let missing = |feed: &GtfsFeed| -> Vec<_> {
            let mut notices = NoticeContainer::new();
            ReferentialIntegrityValidator.validate(feed, &mut notices);
            let notices = notices.iter();
            notices
                .map(|notice| notice.context["fieldValue"].clone())
                .collect()
        };

        // Without shapes.txt every reference leads nowhere.
        assert_eq!(missing(&feed), ["SH1", "NONEXISTENT"]);
        let point = |shape_id| Shape {
            shape_id: feed.pool.intern(shape_id),
            ..Default::default()
        };
        feed.shapes = Some(
            CsvTable {
                rows: ["", "SH1"].map(point).into(),
                ..Default::default()
            }
            .into(),
        );
        assert_eq!(missing(&feed), ["NONEXISTENT"]);
    }

    #[test]
    fn route_network_id_must_be_defined_in_networks_file() {
        let mut feed = GtfsFeed::default();
        let network = feed.pool.intern("N1");
        let route = feed.pool.intern("R1");
        // routes.network_id does not define a network for route_networks.txt.
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "network_id".into()],
            rows: vec![Route {
                route_id: route,
                route_type: RouteType::Bus,
                network_id: Some(network),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.route_networks = Some(CsvTable {
            headers: vec!["network_id".into(), "route_id".into()],
            rows: vec![gtfs_guru_model::RouteNetwork {
                network_id: network,
                route_id: route,
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        let violations: Vec<_> = notices
            .iter()
            .filter(|n| n.code == CODE_FOREIGN_KEY_VIOLATION)
            .collect();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].context["childFilename"], "route_networks.txt");
        assert_eq!(violations[0].context["parentFilename"], "networks.txt");
        assert_eq!(violations[0].context["fieldValue"], "N1");

        feed.networks = Some(CsvTable {
            headers: vec!["network_id".into()],
            rows: vec![gtfs_guru_model::Network {
                network_id: network,
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);
        assert!(notices.iter().all(|n| n.code != CODE_FOREIGN_KEY_VIOLATION));
    }

    #[test]
    fn booking_rule_references_dangle_when_booking_rules_file_is_absent() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "pickup_booking_rule_id".into(),
                "drop_off_booking_rule_id".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    pickup_booking_rule_id: Some(feed.pool.intern("BR1")),
                    drop_off_booking_rule_id: Some(feed.pool.intern("BR2")),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    pickup_booking_rule_id: Some(feed.pool.intern("BR1")),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.booking_rules = None;
        feed.table_statuses
            .insert(BOOKING_RULES_FILE, TableStatus::MissingFile);

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        let mut capped = NoticeContainer::with_group_limit(Some(1));
        ReferentialIntegrityValidator.validate(&feed, &mut capped);
        assert_eq!(
            capped.group_total(CODE_FOREIGN_KEY_VIOLATION, NoticeSeverity::Error),
            3
        );
        assert_eq!(
            capped.iter().next().unwrap().context["childFieldName"],
            "drop_off_booking_rule_id"
        );

        let mut refs: Vec<(u64, String, String)> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_FOREIGN_KEY_VIOLATION);
                assert_eq!(notice.severity, NoticeSeverity::Error);
                let field = |key: &str| {
                    notice
                        .context
                        .get(key)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string()
                };
                assert_eq!(field("childFilename"), STOP_TIMES_FILE);
                assert_eq!(field("parentFilename"), BOOKING_RULES_FILE);
                assert_eq!(field("parentFieldName"), "booking_rule_id");
                (
                    notice.row.expect("row number"),
                    field("childFieldName"),
                    field("fieldValue"),
                )
            })
            .collect();
        refs.sort();
        assert_eq!(
            refs,
            vec![
                (2, "drop_off_booking_rule_id".into(), "BR2".into()),
                (2, "pickup_booking_rule_id".into(), "BR1".into()),
                (3, "pickup_booking_rule_id".into(), "BR1".into()),
            ]
        );
    }

    /// The violations as (child file, child field, value).
    fn dangling_references(feed: &GtfsFeed) -> Vec<(String, String, String)> {
        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(feed, &mut notices);
        notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_FOREIGN_KEY_VIOLATION);
                let field = |key: &str| notice.context[key].as_str().unwrap().to_string();
                (
                    field("childFilename"),
                    field("childFieldName"),
                    field("fieldValue"),
                )
            })
            .collect()
    }

    #[test]
    fn level_references_dangle_when_levels_file_is_absent() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "level_id".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    level_id: Some(feed.pool.intern("L1")),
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
        feed.table_statuses
            .insert(LEVELS_FILE, TableStatus::MissingFile);

        assert_eq!(
            dangling_references(&feed),
            [(STOPS_FILE.into(), "level_id".into(), "L1".into())]
        );
    }

    #[test]
    fn fare_zone_samples_take_destinations_before_origins() {
        let mut feed = GtfsFeed::default();
        feed.fare_rules = Some(CsvTable {
            headers: vec!["origin_id".into(), "destination_id".into()],
            rows: vec![
                gtfs_guru_model::FareRule {
                    origin_id: Some(feed.pool.intern("A")),
                    destination_id: Some(feed.pool.intern("B")),
                    ..Default::default()
                };
                2
            ],
            row_numbers: vec![2, 3],
        });
        let mut notices = NoticeContainer::with_group_limit(Some(2));
        ReferentialIntegrityValidator.validate(&feed, &mut notices);
        assert_eq!(
            notices.group_total(CODE_FOREIGN_KEY_VIOLATION, NoticeSeverity::Error),
            4
        );
        assert_eq!(
            notices
                .iter()
                .filter(|n| n.context["childFieldName"] == "destination_id")
                .count(),
            2
        );
    }

    #[test]
    fn location_group_stop_references_are_thorough_only() {
        let mut feed = GtfsFeed::default();
        feed.location_group_stops = Some(CsvTable {
            headers: vec!["location_group_id".into(), "stop_id".into()],
            rows: vec![gtfs_guru_model::LocationGroupStop {
                location_group_id: feed.pool.intern("G1"),
                stop_id: feed.pool.intern("S1"),
            }],
            row_numbers: vec![2],
        });
        let _default = crate::validation_context::set_thorough_mode_enabled(false);
        assert!(dangling_references(&feed).is_empty());
        let _thorough = crate::validation_context::set_thorough_mode_enabled(true);
        assert_eq!(
            dangling_references(&feed),
            [
                (
                    LOCATION_GROUP_STOPS_FILE.into(),
                    "location_group_id".into(),
                    "G1".into()
                ),
                (
                    LOCATION_GROUP_STOPS_FILE.into(),
                    "stop_id".into(),
                    "S1".into()
                ),
            ]
        );
    }

    #[test]
    fn stop_references_dangle_when_stops_file_is_absent() {
        let mut feed = GtfsFeed::default();
        feed.table_statuses
            .insert(STOPS_FILE, TableStatus::MissingFile);
        feed.transfers = Some(CsvTable {
            headers: vec!["from_stop_id".into(), "to_stop_id".into()],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.pathways = Some(CsvTable {
            headers: vec!["pathway_id".into(), "from_stop_id".into()],
            rows: vec![Pathway {
                pathway_id: feed.pool.intern("P1"),
                from_stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        assert_eq!(
            dangling_references(&feed),
            [
                (TRANSFERS_FILE.into(), "from_stop_id".into(), "S1".into()),
                (TRANSFERS_FILE.into(), "to_stop_id".into(), "S2".into()),
                (PATHWAYS_FILE.into(), "from_stop_id".into(), "S1".into()),
            ]
        );
    }

    #[test]
    fn passes_with_valid_references() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
