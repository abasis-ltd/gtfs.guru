//! Port of the canonical `DuplicateTripsValidator` (gtfs-validator v9.0.0).
//!
//! Not to be confused with the Google-only `duplicate_trip` rule in
//! `google_rules.rs`, which also compares route, direction, block and shape.

use crate::feed::{STOP_TIMES_FILE, TRIPS_FILE};
use crate::trip_patterns::TripRun;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{StopTime, StringId};

const CODE_DUPLICATE_TRIPS: &str = "duplicate_trips";

/// Checks that no two trips have the same `service_id`, the same ordered list
/// of stops and the same arrival and departure times at each stop.
///
/// Trips without stop times, or with a stop time that has no `stop_id`
/// (GTFS-Flex location-based stop times), are skipped. `frequencies.txt` is
/// ignored on purpose, as in the canonical validator.
#[derive(Debug, Default)]
pub struct DuplicateTripsValidator;

impl Validator for DuplicateTripsValidator {
    fn name(&self) -> &'static str {
        "duplicate_trips"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(TRIPS_FILE) || feed.table_has_errors(STOP_TIMES_FILE) {
            return;
        }
        let patterns = feed.stop_times.patterns();
        let same_calls = patterns.same_calls();
        // Equal but for the last number, the position in trips.txt.
        let mut keys: Vec<(StringId, u32, i32, u32)> = Vec::with_capacity(feed.trips.rows.len());
        for (index, trip) in (0..).zip(&feed.trips.rows) {
            if let Some(run) = patterns.trip(trip.trip_id) {
                let calls = same_calls[run.pattern as usize];
                keys.push((trip.service_id, calls, run.start, index));
            }
        }
        #[cfg(feature = "parallel")]
        rayon::slice::ParallelSliceMut::par_sort_unstable(&mut keys[..]);
        #[cfg(not(feature = "parallel"))]
        keys.sort_unstable();

        // Every trip that equals an earlier one, and the first of its kind.
        let mut duplicates: Vec<(u32, u32)> = Vec::new();
        let mut buffer = Vec::new();
        for same in keys.chunk_by(|a, b| (a.0, a.1, a.2) == (b.0, b.1, b.2)) {
            let [(_, calls, _, first), others @ ..] = same else {
                continue;
            };
            let has_stops = |rows: &[StopTime]| rows.iter().all(|row| row.stop_id.0 != 0);
            let calls = TripRun::of_pattern(*calls);
            if !others.is_empty() && has_stops(patterns.read(&calls, &mut buffer).rows) {
                duplicates.extend(others.iter().map(|&(.., index)| (index, *first)));
            }
        }
        duplicates.sort_unstable();
        for (index, first) in duplicates {
            let [first, trip] = [first, index].map(|index| {
                let trip_id = feed.trips.rows[index as usize].trip_id;
                let run = patterns.trip(trip_id).expect("found above");
                (trip_id, patterns.row_number(run, 0))
            });
            notices.push(duplicate_trips_notice(feed, first, trip));
        }
    }
}

/// Takes the ids of both trips, each with the row number of its first stop time.
fn duplicate_trips_notice(
    feed: &GtfsFeed,
    (trip_id_1, first_stop_time_row_1): (StringId, u64),
    (trip_id_2, first_stop_time_row_2): (StringId, u64),
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_DUPLICATE_TRIPS,
        NoticeSeverity::Warning,
        "two trips have the same service_id, stops and stop times",
    );
    notice.insert_context_field("tripId1", feed.pool.resolve(trip_id_1).as_str());
    notice.insert_context_field("tripId2", feed.pool.resolve(trip_id_2).as_str());
    notice.insert_context_field("csvRowNumberTripId1FirstStopTime", first_stop_time_row_1);
    notice.insert_context_field("csvRowNumberTripId2FirstStopTime", first_stop_time_row_2);
    notice.field_order = vec![
        "tripId1".into(),
        "tripId2".into(),
        "csvRowNumberTripId1FirstStopTime".into(),
        "csvRowNumberTripId2FirstStopTime".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{GtfsTime, Trip};
    use serde_json::json;

    fn trip(feed: &GtfsFeed, trip_id: &str, service_id: &str) -> Trip {
        Trip {
            trip_id: feed.pool.intern(trip_id),
            service_id: feed.pool.intern(service_id),
            route_id: feed.pool.intern("R1"),
            ..Default::default()
        }
    }

    fn stop_time(
        feed: &GtfsFeed,
        trip_id: &str,
        stop_id: &str,
        sequence: u32,
        time: Option<&str>,
    ) -> StopTime {
        let time = time.map(|value| GtfsTime::parse(value).unwrap());
        StopTime {
            trip_id: feed.pool.intern(trip_id),
            stop_id: feed.pool.intern(stop_id),
            stop_sequence: sequence,
            arrival_time: time,
            departure_time: time,
            ..Default::default()
        }
    }

    fn build(trips: Vec<Trip>, stop_times: Vec<StopTime>, feed: &mut GtfsFeed) {
        let trip_rows = (2..2 + trips.len() as u64).collect();
        feed.trips = CsvTable {
            headers: vec!["route_id".into(), "service_id".into(), "trip_id".into()],
            rows: trips,
            row_numbers: trip_rows,
        }
        .into();
        let stop_time_rows = (2..2 + stop_times.len() as u64).collect();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "arrival_time".into(),
                "departure_time".into(),
                "stop_id".into(),
                "stop_sequence".into(),
            ],
            rows: stop_times,
            row_numbers: stop_time_rows,
        }
        .into();
    }

    fn run(feed: &GtfsFeed) -> Vec<ValidationNotice> {
        let mut notices = NoticeContainer::new();
        DuplicateTripsValidator.validate(feed, &mut notices);
        notices.into_vec()
    }

    #[test]
    fn reports_each_duplicate_against_the_first_trip() {
        let mut feed = GtfsFeed::default();
        let trips = vec![
            trip(&feed, "t1", "WEEK"),
            trip(&feed, "t2", "WEEK"),
            trip(&feed, "t3", "WEEK"),
        ];
        let stop_times = vec![
            stop_time(&feed, "t1", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t1", "B", 2, Some("08:10:00")),
            // t2 lists its stop times out of order; the sequence decides.
            stop_time(&feed, "t2", "B", 2, Some("08:10:00")),
            stop_time(&feed, "t2", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t3", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t3", "B", 2, Some("08:10:00")),
        ];
        build(trips, stop_times, &mut feed);

        let notices = run(&feed);
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0].code, CODE_DUPLICATE_TRIPS);
        assert_eq!(notices[0].severity, NoticeSeverity::Warning);
        assert_eq!(notices[0].context["tripId1"], json!("t1"));
        assert_eq!(notices[0].context["tripId2"], json!("t2"));
        assert_eq!(
            notices[0].context["csvRowNumberTripId1FirstStopTime"],
            json!(2)
        );
        assert_eq!(
            notices[0].context["csvRowNumberTripId2FirstStopTime"],
            json!(5)
        );
        assert_eq!(notices[1].context["tripId1"], json!("t1"));
        assert_eq!(notices[1].context["tripId2"], json!("t3"));
    }

    #[test]
    fn different_service_times_or_stops_are_not_duplicates() {
        let mut feed = GtfsFeed::default();
        let trips = vec![
            trip(&feed, "t1", "WEEK"),
            trip(&feed, "t2", "SAT"),
            trip(&feed, "t3", "WEEK"),
            trip(&feed, "t4", "WEEK"),
        ];
        let stop_times = vec![
            stop_time(&feed, "t1", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t1", "B", 2, Some("08:10:00")),
            stop_time(&feed, "t2", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t2", "B", 2, Some("08:10:00")),
            stop_time(&feed, "t3", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t3", "B", 2, Some("08:11:00")),
            stop_time(&feed, "t4", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t4", "C", 2, Some("08:10:00")),
        ];
        build(trips, stop_times, &mut feed);

        assert!(run(&feed).is_empty());
    }

    #[test]
    fn absent_times_compare_equal() {
        let mut feed = GtfsFeed::default();
        let trips = vec![trip(&feed, "t1", "WEEK"), trip(&feed, "t2", "WEEK")];
        let stop_times = vec![
            stop_time(&feed, "t1", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t1", "B", 2, None),
            stop_time(&feed, "t1", "C", 3, Some("08:20:00")),
            stop_time(&feed, "t2", "A", 1, Some("08:00:00")),
            stop_time(&feed, "t2", "B", 2, None),
            stop_time(&feed, "t2", "C", 3, Some("08:20:00")),
        ];
        build(trips, stop_times, &mut feed);

        assert_eq!(run(&feed).len(), 1);
    }

    #[test]
    fn skips_trips_with_location_based_stop_times() {
        let mut feed = GtfsFeed::default();
        let trips = vec![trip(&feed, "t1", "WEEK"), trip(&feed, "t2", "WEEK")];
        let mut flex_1 = stop_time(&feed, "t1", "", 1, Some("08:00:00"));
        flex_1.stop_id = StringId(0);
        let mut flex_2 = stop_time(&feed, "t2", "", 1, Some("08:00:00"));
        flex_2.stop_id = StringId(0);
        let stop_times = vec![
            flex_1,
            stop_time(&feed, "t1", "B", 2, Some("08:10:00")),
            flex_2,
            stop_time(&feed, "t2", "B", 2, Some("08:10:00")),
        ];
        build(trips, stop_times, &mut feed);

        assert!(run(&feed).is_empty());
    }
}
