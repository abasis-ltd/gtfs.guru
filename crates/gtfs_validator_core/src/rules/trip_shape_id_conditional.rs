//! Port of the canonical `TripShapeIdConditionalValidator` (gtfs-validator v9.0.0).

use std::collections::HashMap;

use crate::feed::{ROUTES_FILE, STOP_TIMES_FILE, TRIPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{ContinuousPickupDropOff, Route, StringId};

const CODE_MISSING_REQUIRED_FIELD: &str = "missing_required_field";

/// `trips.shape_id` is required when the trip has continuous pickup or
/// drop-off behavior, defined either in `routes.txt` or in `stop_times.txt`.
///
/// Only `0`, `2` and `3` are continuous; `1`, like an empty value, is not.
/// Values in `stop_times.txt` override those in `routes.txt`. The check only
/// runs when one of those files has a `continuous_pickup` or
/// `continuous_drop_off` column.
#[derive(Debug, Default)]
pub struct TripShapeIdConditionalValidator;

impl Validator for TripShapeIdConditionalValidator {
    fn name(&self) -> &'static str {
        "trip_shape_id_conditional"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(TRIPS_FILE)
            || feed.table_has_errors(ROUTES_FILE)
            || feed.table_has_errors(STOP_TIMES_FILE)
        {
            return;
        }
        if !has_continuous_column(&feed.routes.headers)
            && !has_continuous_column(&feed.stop_times.headers)
        {
            return;
        }

        // The first row wins for a duplicated route_id, as in the canonical index.
        let mut routes_by_id: HashMap<StringId, &Route> = HashMap::new();
        for route in &feed.routes.rows {
            if route.route_id.0 != 0 {
                routes_by_id.entry(route.route_id).or_insert(route);
            }
        }

        for (index, trip) in feed.trips.rows.iter().enumerate() {
            if trip.shape_id.is_some_and(|shape_id| shape_id.0 != 0) {
                continue;
            }
            if has_continuous_behavior(feed, trip, &routes_by_id) {
                notices.push(missing_shape_id_notice(feed.trips.row_number(index)));
            }
        }
    }
}

fn has_continuous_column(headers: &[String]) -> bool {
    headers
        .iter()
        .any(|header| header == "continuous_pickup" || header == "continuous_drop_off")
}

/// True if any stop time of the trip has continuous pickup or drop-off
/// behavior, falling back to the route's values where the stop time sets none.
fn has_continuous_behavior(
    feed: &GtfsFeed,
    trip: &gtfs_guru_model::Trip,
    routes_by_id: &HashMap<StringId, &Route>,
) -> bool {
    let route = routes_by_id.get(&trip.route_id);
    let route_pickup = route.and_then(|route| route.continuous_pickup);
    let route_drop_off = route.and_then(|route| route.continuous_drop_off);

    let stop_time_indices = feed
        .stop_times_by_trip
        .get(&trip.trip_id)
        .map(|indices| indices.as_slice())
        .unwrap_or(&[]);
    if stop_time_indices.is_empty() {
        return is_continuous(route_pickup) || is_continuous(route_drop_off);
    }
    stop_time_indices.iter().any(|&index| {
        let stop_time = &feed.stop_times.rows[index];
        is_continuous(stop_time.continuous_pickup.or(route_pickup))
            || is_continuous(stop_time.continuous_drop_off.or(route_drop_off))
    })
}

fn is_continuous(value: Option<ContinuousPickupDropOff>) -> bool {
    matches!(
        value,
        Some(
            ContinuousPickupDropOff::Continuous
                | ContinuousPickupDropOff::MustPhone
                | ContinuousPickupDropOff::MustCoordinateWithDriver
        )
    )
}

fn missing_shape_id_notice(row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_REQUIRED_FIELD,
        NoticeSeverity::Error,
        "required field is missing",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", "shape_id");
    notice.insert_context_field("filename", TRIPS_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "fieldName".into(), "filename".into()];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{StopTime, Trip};
    use serde_json::json;

    struct Case {
        route_headers: Vec<&'static str>,
        route: (
            Option<ContinuousPickupDropOff>,
            Option<ContinuousPickupDropOff>,
        ),
        stop_time_headers: Vec<&'static str>,
        stop_times: Vec<(
            Option<ContinuousPickupDropOff>,
            Option<ContinuousPickupDropOff>,
        )>,
        shape_id: Option<&'static str>,
    }

    impl Default for Case {
        fn default() -> Self {
            Self {
                route_headers: vec!["route_id", "route_type", "continuous_pickup"],
                route: (None, None),
                stop_time_headers: vec!["trip_id", "stop_id", "stop_sequence"],
                stop_times: vec![(None, None), (None, None)],
                shape_id: None,
            }
        }
    }

    fn run(case: Case) -> Vec<ValidationNotice> {
        let mut feed = GtfsFeed::default();
        let route_id = feed.pool.intern("R1");
        let trip_id = feed.pool.intern("T1");
        feed.routes = CsvTable {
            headers: case.route_headers.iter().map(|h| h.to_string()).collect(),
            rows: vec![Route {
                route_id,
                continuous_pickup: case.route.0,
                continuous_drop_off: case.route.1,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec![
                "route_id".into(),
                "service_id".into(),
                "trip_id".into(),
                "shape_id".into(),
            ],
            rows: vec![Trip {
                route_id,
                trip_id,
                service_id: feed.pool.intern("S"),
                shape_id: case.shape_id.map(|id| feed.pool.intern(id)),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        let rows: Vec<StopTime> = case
            .stop_times
            .iter()
            .enumerate()
            .map(|(index, (pickup, drop_off))| StopTime {
                trip_id,
                stop_id: feed.pool.intern("STOP"),
                stop_sequence: index as u32,
                continuous_pickup: *pickup,
                continuous_drop_off: *drop_off,
                ..Default::default()
            })
            .collect();
        feed.stop_times = CsvTable {
            headers: case
                .stop_time_headers
                .iter()
                .map(|h| h.to_string())
                .collect(),
            row_numbers: (2..2 + rows.len() as u64).collect(),
            rows,
        }
        .into();
        feed.rebuild_stop_times_index();
        let mut notices = NoticeContainer::new();
        TripShapeIdConditionalValidator.validate(&feed, &mut notices);
        notices.into_vec()
    }

    #[test]
    fn route_continuous_pickup_requires_shape_id() {
        let notices = run(Case {
            route: (Some(ContinuousPickupDropOff::Continuous), None),
            ..Default::default()
        });
        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert_eq!(notice.code, CODE_MISSING_REQUIRED_FIELD);
        assert_eq!(notice.severity, NoticeSeverity::Error);
        assert_eq!(notice.context["csvRowNumber"], json!(2));
        assert_eq!(notice.context["fieldName"], json!("shape_id"));
        assert_eq!(notice.context["filename"], json!("trips.txt"));
    }

    #[test]
    fn shape_id_satisfies_the_requirement() {
        let notices = run(Case {
            route: (Some(ContinuousPickupDropOff::MustPhone), None),
            shape_id: Some("SH1"),
            ..Default::default()
        });
        assert!(notices.is_empty());
    }

    #[test]
    fn value_one_is_not_continuous() {
        let notices = run(Case {
            route: (
                Some(ContinuousPickupDropOff::NoContinuous),
                Some(ContinuousPickupDropOff::NoContinuous),
            ),
            ..Default::default()
        });
        assert!(notices.is_empty());
    }

    #[test]
    fn stop_times_override_route_values() {
        // Every stop time switches continuous behavior off.
        let notices = run(Case {
            route: (Some(ContinuousPickupDropOff::Continuous), None),
            stop_time_headers: vec!["trip_id", "stop_id", "stop_sequence", "continuous_pickup"],
            stop_times: vec![
                (Some(ContinuousPickupDropOff::NoContinuous), None),
                (Some(ContinuousPickupDropOff::NoContinuous), None),
            ],
            ..Default::default()
        });
        assert!(notices.is_empty());

        // One stop time switches continuous drop-off on.
        let notices = run(Case {
            route_headers: vec!["route_id", "route_type"],
            stop_time_headers: vec!["trip_id", "stop_id", "stop_sequence", "continuous_drop_off"],
            stop_times: vec![
                (None, None),
                (
                    None,
                    Some(ContinuousPickupDropOff::MustCoordinateWithDriver),
                ),
            ],
            ..Default::default()
        });
        assert_eq!(notices.len(), 1);
    }

    #[test]
    fn skipped_without_continuous_columns() {
        let notices = run(Case {
            route_headers: vec!["route_id", "route_type"],
            route: (Some(ContinuousPickupDropOff::Continuous), None),
            ..Default::default()
        });
        assert!(notices.is_empty());
    }

    #[test]
    fn trip_without_stop_times_uses_route_values() {
        let notices = run(Case {
            route: (None, Some(ContinuousPickupDropOff::Continuous)),
            stop_times: vec![],
            ..Default::default()
        });
        assert_eq!(notices.len(), 1);
    }
}
