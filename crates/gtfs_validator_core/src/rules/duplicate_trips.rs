//! Port of the canonical `DuplicateTripsValidator` (gtfs-validator v9.0.0).
//!
//! Not to be confused with the Google-only `duplicate_trip` rule in
//! `google_rules.rs`, which also compares route, direction, block and shape.

use std::collections::hash_map::{Entry, RandomState};
use std::hash::{BuildHasher, Hash, Hasher};

use crate::feed::{STOP_TIMES_FILE, TRIPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{GtfsTime, StopTime, StringId, Trip};
use rustc_hash::FxHashMap;

const CODE_DUPLICATE_TRIPS: &str = "duplicate_trips";

/// Hashed value the canonical validator uses for an absent arrival or departure time.
const ABSENT_TIME: i32 = -1;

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
        // Like the canonical validator, bucket trips by a fingerprint and
        // compare candidates exactly. The hasher is randomly seeded, so a feed
        // cannot be built to collide.
        let hasher = RandomState::new();
        let fingerprint = |trip: &Trip| {
            let stop_times = trip_stop_times(feed, trip.trip_id)?;
            let mut hash = hasher.build_hasher();
            trip.service_id.hash(&mut hash);
            stop_times.len().hash(&mut hash);
            for &index in stop_times {
                let key = stop_time_key(&feed.stop_times.rows[index]);
                if key.0 .0 == 0 {
                    return None;
                }
                key.hash(&mut hash);
            }
            Some(hash.finish())
        };
        #[cfg(feature = "parallel")]
        let fingerprints: Vec<Option<u64>> = {
            use rayon::prelude::*;
            feed.trips.rows.par_iter().map(fingerprint).collect()
        };
        #[cfg(not(feature = "parallel"))]
        let fingerprints: Vec<Option<u64>> = feed.trips.rows.iter().map(fingerprint).collect();

        // The first trip, in trips.txt order, of every kind. Trips that differ
        // but share a fingerprint take the next free one.
        let mut first_trips: FxHashMap<u64, u32> =
            FxHashMap::with_capacity_and_hasher(feed.trips.rows.len(), Default::default());
        for (index, (trip, fingerprint)) in feed.trips.rows.iter().zip(fingerprints).enumerate() {
            let Some(mut slot) = fingerprint else {
                continue;
            };
            let first = loop {
                match first_trips.entry(slot) {
                    Entry::Vacant(entry) => {
                        entry.insert(index as u32);
                        break None;
                    }
                    Entry::Occupied(entry) => {
                        let first = &feed.trips.rows[*entry.get() as usize];
                        if same_trip(feed, first, trip) {
                            break Some(first);
                        }
                        slot = slot.wrapping_add(1);
                    }
                }
            };
            let Some(first) = first else {
                continue;
            };
            let first_row = |trip: &Trip| {
                let indices = trip_stop_times(feed, trip.trip_id).unwrap_or_default();
                indices
                    .first()
                    .map(|&index| feed.stop_times.row_number(index))
            };
            if let (Some(row_1), Some(row_2)) = (first_row(first), first_row(trip)) {
                notices.push(duplicate_trips_notice(
                    feed,
                    first.trip_id,
                    row_1,
                    trip.trip_id,
                    row_2,
                ));
            }
        }
    }
}

/// Rows of a trip's stop times in stop_sequence order, if it has any.
fn trip_stop_times(feed: &GtfsFeed, trip_id: StringId) -> Option<&[usize]> {
    if trip_id.0 == 0 {
        return None;
    }
    let indices = feed.stop_times_by_trip.get(&trip_id)?;
    (!indices.is_empty()).then_some(indices.as_slice())
}

/// What two stop times must share for their trips to be duplicates.
fn stop_time_key(stop_time: &StopTime) -> (StringId, i32, i32) {
    (
        stop_time.stop_id,
        seconds(stop_time.arrival_time),
        seconds(stop_time.departure_time),
    )
}

fn same_trip(feed: &GtfsFeed, a: &Trip, b: &Trip) -> bool {
    let keys = |trip: &Trip| {
        let indices = trip_stop_times(feed, trip.trip_id).unwrap_or_default();
        indices
            .iter()
            .map(|&index| stop_time_key(&feed.stop_times.rows[index]))
    };
    a.service_id == b.service_id && keys(a).eq(keys(b))
}

fn seconds(time: Option<GtfsTime>) -> i32 {
    time.map(|time| time.total_seconds()).unwrap_or(ABSENT_TIME)
}

fn duplicate_trips_notice(
    feed: &GtfsFeed,
    trip_id_1: StringId,
    first_stop_time_row_1: u64,
    trip_id_2: StringId,
    first_stop_time_row_2: u64,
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
    use gtfs_guru_model::{StopTime, Trip};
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
        feed.rebuild_stop_times_index();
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
