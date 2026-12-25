use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{ContinuousPickupDropOff, StopTime};

const CODE_FORBIDDEN_CONTINUOUS_PICKUP_DROP_OFF: &str = "forbidden_continuous_pickup_drop_off";

/// Returns true if continuous pickup/drop-off is enabled (values 0, 2, 3).
/// Value 1 (NoContinuous) means disabled and should not trigger validation.
fn is_continuous_enabled(value: Option<ContinuousPickupDropOff>) -> bool {
    matches!(
        value,
        Some(ContinuousPickupDropOff::Continuous)
            | Some(ContinuousPickupDropOff::MustPhone)
            | Some(ContinuousPickupDropOff::MustCoordinateWithDriver)
    )
}

#[derive(Debug, Default)]
pub struct ContinuousPickupDropOffValidator;

impl Validator for ContinuousPickupDropOffValidator {
    fn name(&self) -> &'static str {
        "continuous_pickup_drop_off"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if !has_route_headers(&feed.routes.headers)
            || !has_stop_time_headers(feed.stop_times.headers())
        {
            return;
        }

        let patterns = feed.stop_times.patterns();
        let has_windows = patterns.map(|trip| trip.rows.iter().any(has_window));
        // Trips with windows in the order of trips.txt, by the position of the
        // first row with their route_id.
        let mut trips_by_route = vec![Vec::new(); feed.routes.rows.len()];
        for trip in &feed.trips.rows {
            let Some(run) = patterns.trip(trip.trip_id) else {
                continue;
            };
            if !has_windows[run.pattern as usize] {
                continue;
            }
            if let Some(position) = feed.routes.position(trip.route_id) {
                trips_by_route[position].push(run);
            }
        }

        let mut buffer = Vec::new();
        for (route_index, route) in feed.routes.rows.iter().enumerate() {
            let route_row_number = feed.routes.row_number(route_index);
            if !is_continuous_enabled(route.continuous_pickup)
                && !is_continuous_enabled(route.continuous_drop_off)
            {
                continue;
            }
            let Some(position) = feed.routes.position(route.route_id) else {
                continue;
            };
            for run in &trips_by_route[position] {
                let trip = patterns.read(run, &mut buffer);
                let mut stop_times: Vec<_> = trip
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, stop_time)| has_window(stop_time))
                    .map(|(index, stop_time)| (trip.row_number(index), stop_time))
                    .collect();
                // The rows of a trip come by stop_sequence, not as in the file.
                stop_times.sort_by_key(|(row_number, _)| *row_number);
                for (row_number, stop_time) in stop_times {
                    let trip_id_value = feed.pool.resolve(trip.trip_id);
                    let mut notice = ValidationNotice::new(
                        CODE_FORBIDDEN_CONTINUOUS_PICKUP_DROP_OFF,
                        NoticeSeverity::Error,
                        "continuous pickup/drop-off forbids pickup/drop-off windows",
                    );
                    notice.insert_context_field(
                        "endPickupDropOffWindow",
                        time_value(stop_time.end_pickup_drop_off_window),
                    );
                    notice.insert_context_field("routeCsvRowNumber", route_row_number);
                    notice.insert_context_field(
                        "startPickupDropOffWindow",
                        time_value(stop_time.start_pickup_drop_off_window),
                    );
                    notice.insert_context_field("stopTimeCsvRowNumber", row_number);
                    notice.insert_context_field("tripId", trip_id_value.as_str());
                    notice.field_order = vec![
                        "endPickupDropOffWindow".into(),
                        "routeCsvRowNumber".into(),
                        "startPickupDropOffWindow".into(),
                        "stopTimeCsvRowNumber".into(),
                        "tripId".into(),
                    ];
                    notices.push(notice);
                }
            }
        }
    }
}

fn has_window(stop_time: &StopTime) -> bool {
    stop_time.start_pickup_drop_off_window.is_some()
        || stop_time.end_pickup_drop_off_window.is_some()
}

fn has_route_headers(headers: &[String]) -> bool {
    headers
        .iter()
        .any(|header| header.eq_ignore_ascii_case("continuous_pickup"))
        || headers
            .iter()
            .any(|header| header.eq_ignore_ascii_case("continuous_drop_off"))
}

fn has_stop_time_headers(headers: &[String]) -> bool {
    headers
        .iter()
        .any(|header| header.eq_ignore_ascii_case("start_pickup_drop_off_window"))
        || headers
            .iter()
            .any(|header| header.eq_ignore_ascii_case("end_pickup_drop_off_window"))
}

fn time_value(value: Option<gtfs_guru_model::GtfsTime>) -> String {
    value.map(|time| time.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{GtfsTime, Route, Trip};

    #[test]
    fn detects_forbidden_windows() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "continuous_pickup".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                continuous_pickup: Some(ContinuousPickupDropOff::Continuous),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["route_id".into(), "trip_id".into()],
            rows: vec![Trip {
                route_id: feed.pool.intern("R1"),
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "start_pickup_drop_off_window".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                start_pickup_drop_off_window: Some(GtfsTime::parse("08:00:00").unwrap()),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ContinuousPickupDropOffValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_FORBIDDEN_CONTINUOUS_PICKUP_DROP_OFF
        );
    }

    #[test]
    fn passes_without_windows() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "continuous_pickup".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                continuous_pickup: Some(ContinuousPickupDropOff::Continuous),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["route_id".into(), "trip_id".into()],
            rows: vec![Trip {
                route_id: feed.pool.intern("R1"),
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ContinuousPickupDropOffValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_without_headers() {
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec!["route_id".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        // stop_times missing window headers, validator should skip
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                start_pickup_drop_off_window: Some(GtfsTime::parse("08:00:00").unwrap()),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ContinuousPickupDropOffValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_when_continuous_disabled() {
        // NoContinuous (value=1) means continuous is disabled, should not trigger error
        let mut feed = GtfsFeed::default();
        feed.routes = CsvTable {
            headers: vec![
                "route_id".into(),
                "continuous_pickup".into(),
                "continuous_drop_off".into(),
            ],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                continuous_pickup: Some(ContinuousPickupDropOff::NoContinuous),
                continuous_drop_off: Some(ContinuousPickupDropOff::NoContinuous),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["route_id".into(), "trip_id".into()],
            rows: vec![Trip {
                route_id: feed.pool.intern("R1"),
                trip_id: feed.pool.intern("T1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "start_pickup_drop_off_window".into(),
                "end_pickup_drop_off_window".into(),
            ],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                start_pickup_drop_off_window: Some(GtfsTime::parse("08:00:00").unwrap()),
                end_pickup_drop_off_window: Some(GtfsTime::parse("18:00:00").unwrap()),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ContinuousPickupDropOffValidator.validate(&feed, &mut notices);

        // Should NOT generate error because continuous is disabled (value=1)
        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn follows_routes_then_trips_then_rows_of_the_file() {
        let mut feed = GtfsFeed::default();
        let id = |id: &str| feed.pool.intern(id);
        let route = |route_id: &str, continuous_pickup| Route {
            route_id: id(route_id),
            continuous_pickup: Some(continuous_pickup),
            ..Default::default()
        };
        let trip = |route_id: &str, trip_id: &str| Trip {
            route_id: id(route_id),
            trip_id: id(trip_id),
            ..Default::default()
        };
        let stop_time = |trip_id: &str, stop_sequence, window: Option<&str>| StopTime {
            trip_id: id(trip_id),
            stop_sequence,
            end_pickup_drop_off_window: window.map(|time| GtfsTime::parse(time).unwrap()),
            ..Default::default()
        };
        let window = Some("10:00:00");
        // R1 and T2 are listed twice, and the rows of T1 are apart and not
        // sorted.
        let routes = vec![
            route("R2", ContinuousPickupDropOff::NoContinuous),
            route("R1", ContinuousPickupDropOff::MustPhone),
            route("", ContinuousPickupDropOff::Continuous),
            route("R1", ContinuousPickupDropOff::Continuous),
        ];
        let trips = vec![
            trip("R1", "T2"),
            trip("R2", "T3"),
            trip("", "T4"),
            trip("R1", ""),
            trip("R1", "T1"),
            trip("R3", "T5"),
            trip("R1", "T2"),
            trip("R1", "T6"),
        ];
        let stop_times = vec![
            stop_time("T1", 3, window),
            stop_time("T1", 2, None),
            stop_time("T2", 1, window),
            stop_time("", 1, window),
            stop_time("T3", 1, window),
            stop_time("T4", 1, window),
            stop_time("T5", 1, window),
            stop_time("T1", 1, window),
        ];
        feed.routes = CsvTable {
            headers: vec!["continuous_pickup".into()],
            rows: routes,
            row_numbers: Vec::new(),
        }
        .into();
        feed.trips = CsvTable {
            headers: Vec::new(),
            rows: trips,
            row_numbers: Vec::new(),
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["end_pickup_drop_off_window".into()],
            rows: stop_times,
            row_numbers: Vec::new(),
        }
        .into();

        let mut notices = NoticeContainer::new();
        ContinuousPickupDropOffValidator.validate(&feed, &mut notices);

        let found: Vec<_> = notices
            .iter()
            .map(|notice| {
                let number = |field: &str| notice.context[field].as_u64().unwrap();
                (
                    number("routeCsvRowNumber"),
                    notice.context["tripId"].as_str().unwrap(),
                    number("stopTimeCsvRowNumber"),
                )
            })
            .collect();
        let of_route = |row| {
            [
                (row, "T2", 4),
                (row, "T1", 2),
                (row, "T1", 9),
                (row, "T2", 4),
            ]
        };
        assert_eq!(found, [of_route(3), of_route(5)].concat());
    }
}
