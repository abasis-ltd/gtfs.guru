//! Port of the canonical `TripShapeIdConditionalValidator` (gtfs-validator v9.0.0).

use crate::feed::{ROUTES_FILE, STOP_TIMES_FILE, TRIPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{ContinuousPickupDropOff, StopTime};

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
            && !has_continuous_column(feed.stop_times.headers())
        {
            return;
        }

        let patterns = feed.stop_times.patterns();
        let continuous = patterns.map(|trip| Continuous::of(trip.rows));
        for (index, trip) in feed.trips.rows.iter().enumerate() {
            if trip.shape_id.is_some_and(|shape_id| shape_id.0 != 0) {
                continue;
            }
            let own = patterns
                .trip(trip.trip_id)
                .map_or(Continuous::WITHOUT_STOP_TIMES, |run| {
                    continuous[run.pattern as usize]
                });
            // The first row wins for a duplicated route_id, as in the canonical index.
            let route = feed.routes.by_id(trip.route_id);
            let route_pickup = route.and_then(|route| route.continuous_pickup);
            let route_drop_off = route.and_then(|route| route.continuous_drop_off);
            if own.is_set
                || own.leaves_pickup && is_continuous(route_pickup)
                || own.leaves_drop_off && is_continuous(route_drop_off)
            {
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

/// What the stop times of a trip say about continuous pickup and drop-off.
#[derive(Debug, Clone, Copy)]
struct Continuous {
    /// One of them has a continuous value.
    is_set: bool,
    /// One of them has no value, so that of the route holds there.
    leaves_pickup: bool,
    leaves_drop_off: bool,
}

impl Continuous {
    const WITHOUT_STOP_TIMES: Self = Self {
        is_set: false,
        leaves_pickup: true,
        leaves_drop_off: true,
    };

    fn of(stop_times: &[StopTime]) -> Self {
        let any = |test: fn(&StopTime) -> bool| stop_times.iter().any(test);
        Self {
            is_set: any(|row| {
                is_continuous(row.continuous_pickup) || is_continuous(row.continuous_drop_off)
            }),
            leaves_pickup: any(|row| row.continuous_pickup.is_none()),
            leaves_drop_off: any(|row| row.continuous_drop_off.is_none()),
        }
    }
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
    use gtfs_guru_model::{Route, Trip};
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
    fn trips_with_equal_stop_times_have_their_own_routes() {
        let mut feed = GtfsFeed::default();
        let [with, without, unknown] = ["R1", "R2", "R3"].map(|id| feed.pool.intern(id));
        let route = |(route_id, continuous_pickup)| Route {
            route_id,
            continuous_pickup,
            ..Default::default()
        };
        let continuous = Some(ContinuousPickupDropOff::Continuous);
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "continuous_pickup".into()],
            rows: [(with, continuous), (without, None), (without, continuous)]
                .map(route)
                .to_vec(),
            row_numbers: vec![2, 3, 4],
        }
        .into();
        let trips = [("T1", without), ("T2", with), ("T3", unknown), ("T4", with)]
            .map(|(trip_id, route_id)| Trip {
                trip_id: feed.pool.intern(trip_id),
                route_id,
                ..Default::default()
            })
            .to_vec();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into()],
            rows: trips
                .iter()
                .flat_map(|trip| [trip.trip_id; 2])
                .map(|trip_id| StopTime {
                    trip_id,
                    ..Default::default()
                })
                .collect(),
            row_numbers: (2..10).collect(),
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: trips,
            row_numbers: (2..6).collect(),
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripShapeIdConditionalValidator.validate(&feed, &mut notices);
        let rows = notices.iter().map(|notice| &notice.context["csvRowNumber"]);
        assert!(rows.eq([&json!(3), &json!(5)]));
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
