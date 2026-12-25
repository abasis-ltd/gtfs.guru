//! Checks of trips that run once for every pattern.
//!
//! What a check finds in the rows of a trip it finds in every trip of the
//! pattern, only with other ids, row numbers and times. So it is run on the
//! patterns to count notices, and then on the trips whose notices are kept.

use std::collections::HashMap;

use super::in_order::check_in_order;
use crate::java_order::{java_bucket, java_capacity, java_string_hash};
use crate::trip_patterns::{TripRows, TripRun};
use crate::{GtfsFeed, NoticeContainer, ValidationNotice};

/// The order in which a rule goes over the trips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    /// As the canonical validator iterates `byTripIdAsMap()`, a Java
    /// `HashMap` with the trip_ids as keys.
    Java,
    /// By the first row of every trip.
    FirstRow,
    /// Rows as they are in the file, also those without a trip_id.
    File,
}

/// Pushes what calling `check` on every trip would push, in the same order.
///
/// `check` must judge by the rows alone, and by how far apart times are: the
/// rows of a pattern have no trip_id and their times count from its start.
pub(super) fn check_patterns(
    feed: &GtfsFeed,
    order: Order,
    notices: &mut NoticeContainer,
    check: impl Fn(&TripRows, &mut NoticeContainer) + Sync,
) {
    let patterns = feed.stop_times.patterns();
    let trips = match order {
        Order::File => patterns.runs(),
        Order::Java | Order::FirstRow => patterns.trips(),
    };
    let found = patterns.map(|trip| {
        let mut counted = NoticeContainer::with_group_limit(Some(0));
        check(&trip, &mut counted);
        (counted.total_len() > 0).then(|| counted.group_counts().into_boxed_slice())
    });
    let found = |trip: &TripRun| found[trip.pattern as usize].as_deref();

    let mut trips_of_pattern = HashMap::new();
    let mut violating = Vec::new();
    for (position, trip) in (0..).zip(trips) {
        if found(trip).is_some() {
            violating.push(position);
            trips_of_pattern.entry(trip.pattern).or_insert((trip, 0)).1 += 1;
        }
    }
    let mut totals = HashMap::new();
    for (trip, count) in trips_of_pattern.values() {
        for (group, times) in found(trip).into_iter().flatten() {
            *totals.entry(group).or_insert(0) += times * count;
        }
    }

    // The first trips of every group have all of it that is kept.
    let limit = crate::notice_group_limit().unwrap_or(usize::MAX);
    let mut sample = Vec::new();
    if violating.len() <= limit {
        sample = violating;
    } else {
        for group in totals.keys() {
            let has_group = |&position: &u32| {
                let mut groups = found(&trips[position as usize]).into_iter().flatten();
                groups.any(|(own, _)| own == *group)
            };
            let with_group = violating.iter().copied().filter(has_group).collect();
            sample.extend(first_in_order(feed, trips, with_group, order, limit));
        }
        sample.sort_unstable();
        sample.dedup();
    }
    let sample = first_in_order(feed, trips, sample, order, usize::MAX);
    let mut kept = NoticeContainer::new();
    check_in_order(&sample, &mut kept, |_, &position, notices| {
        let mut buffer = Vec::new();
        check(
            &patterns.read(&trips[position as usize], &mut buffer),
            notices,
        );
    });
    for ((code, severity), total) in totals {
        let missing = total - kept.group_total(code, *severity);
        kept.count_many_without_storing(code, *severity, missing);
    }
    notices.merge(kept);
}

/// Pushes the notice that `check` has for a trip, in the order of
/// [`Order::Java`]. Only those that are kept are made. The others are counted
/// as notices of the same code and severity.
pub(super) fn push_for_trips<'a, N: FnOnce() -> ValidationNotice>(
    feed: &'a GtfsFeed,
    notices: &mut NoticeContainer,
    check: impl Fn(&'a TripRun) -> Option<N> + Sync,
) {
    let trips = feed.stop_times.patterns().trips();
    let found: Vec<u32> = (0..)
        .zip(trips)
        .filter(|(_, trip)| check(trip).is_some())
        .map(|(position, _)| position)
        .collect();
    let notice = |position: u32| check(&trips[position as usize]).map(|notice| notice());
    let Some(any) = found.first().and_then(|&position| notice(position)) else {
        return;
    };
    let total = found.len();
    let limit = crate::notice_group_limit().unwrap_or(usize::MAX);
    let kept = first_in_order(feed, trips, found, Order::Java, limit);
    check_in_order(&kept, notices, |_, &position, notices| {
        if let Some(notice) = notice(position) {
            notices.push(notice);
        }
    });
    notices.count_many_without_storing(&any.code, any.severity, total - kept.len());
}

/// The first `limit` of the trips at `positions`, which are ascending.
pub(super) fn first_in_order(
    feed: &GtfsFeed,
    trips: &[TripRun],
    mut positions: Vec<u32>,
    order: Order,
    limit: usize,
) -> Vec<u32> {
    if order != Order::Java {
        positions.truncate(limit);
        return positions;
    }
    let mut places = java_places(feed, trips, &positions);
    if limit > 0 && limit < places.len() {
        places.select_nth_unstable(limit - 1);
    }
    places.truncate(limit);
    places.sort_unstable();
    places.into_iter().map(|(_, position)| position).collect()
}

/// Where the trips at `positions` are in a Java `HashMap` of all `trips`:
/// ordered as it iterates them. Only the size of the map depends on the rest.
pub(super) fn java_places(
    feed: &GtfsFeed,
    trips: &[TripRun],
    positions: &[u32],
) -> Vec<(u32, u32)> {
    let capacity = java_capacity(trips.len());
    let place = |&position: &u32| {
        let trip_id = trips[position as usize].trip_id;
        let hash = feed.pool.with_resolved(trip_id, java_string_hash);
        (java_bucket(capacity, hash), position)
    };
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        positions.par_iter().with_min_len(1024).map(place).collect()
    }
    #[cfg(not(feature = "parallel"))]
    positions.iter().map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trip_patterns::tests::Random;
    use crate::{CsvTable, NoticeSeverity};
    use gtfs_guru_model::StopTime;

    /// Two notices with a share of the rows each, and one for the whole trip.
    fn check(trip: &TripRows, notices: &mut NoticeContainer) {
        let mut push = |code: &str, severity, row_number: u64, time| {
            let mut notice = ValidationNotice::new(code, severity, code);
            notice.insert_context_field("tripId", trip.trip_id.0);
            notice.insert_context_field("csvRowNumber", row_number);
            notice.insert_context_field("time", format!("{time:?}"));
            notices.push(notice);
        };
        for (index, row) in trip.rows.iter().enumerate() {
            if row.stop_sequence % 5 == 1 {
                push(
                    "a",
                    NoticeSeverity::Error,
                    trip.row_number(index),
                    row.arrival_time,
                );
            }
            if row.stop_headsign.is_some() {
                push(
                    "b",
                    NoticeSeverity::Info,
                    trip.row_number(index),
                    row.departure_time,
                );
            }
        }
        if trip.rows.len() % 4 == 1 {
            push("a", NoticeSeverity::Info, trip.row_number(0), None);
        }
    }

    #[test]
    fn finds_what_a_loop_over_the_trips_finds() {
        let mut random = Random::new();
        for round in 0..60 {
            let mut feed = GtfsFeed::default();
            let trip_ids: Vec<_> = (0..40)
                .map(|n| feed.pool.intern(&format!("t{n}")))
                .collect();
            let kinds: Vec<_> = (0..5).map(|_| random.rows()).collect();
            let mut table = CsvTable::default();
            for _ in 0..80 {
                let trip_id = trip_ids[random.below(40)];
                let rows = kinds[random.below(5)].iter().cloned();
                table
                    .rows
                    .extend(rows.map(|row| StopTime { trip_id, ..row }));
            }
            feed.stop_times = table.into();

            let patterns = feed.stop_times.patterns();
            let _limit =
                crate::set_notice_group_limit([Some(0), Some(7), Some(50), None][round % 4]);
            for order in [Order::Java, Order::FirstRow, Order::File] {
                let trips = match order {
                    Order::File => patterns.runs(),
                    _ => patterns.trips(),
                };
                let mut looped = NoticeContainer::new();
                let every = (0..trips.len() as u32).collect();
                for position in first_in_order(&feed, trips, every, order, usize::MAX) {
                    let mut buffer = Vec::new();
                    check(
                        &patterns.read(&trips[position as usize], &mut buffer),
                        &mut looped,
                    );
                }
                let mut notices = NoticeContainer::new();
                check_patterns(&feed, order, &mut notices, check);
                assert_eq!(notices.group_counts(), looped.group_counts());
                assert_eq!(notices.severity_counts(), looped.severity_counts());
                assert_eq!(
                    format!("{:?}", notices.into_vec()),
                    format!("{:?}", looped.into_vec())
                );
            }
        }
    }

    #[test]
    fn counts_the_trips_beyond_the_limit() {
        let mut feed = GtfsFeed::default();
        let row = |n: u32| StopTime {
            trip_id: feed.pool.intern(&format!("trip {n}")),
            stop_sequence: n % 3,
            ..Default::default()
        };
        feed.stop_times = CsvTable {
            rows: (0..600).map(row).collect(),
            ..Default::default()
        }
        .into();
        let patterns = feed.stop_times.patterns();
        let check = |trip: &TripRun| {
            let stop_sequence = patterns.row(trip, 0).stop_sequence;
            let trip_id = trip.trip_id.0;
            (stop_sequence > 0).then_some(move || {
                let mut notice = ValidationNotice::new("a", NoticeSeverity::Info, "a");
                notice.insert_context_field("tripId", trip_id);
                notice
            })
        };
        let mut every = first_in_order(
            &feed,
            patterns.trips(),
            (0..600).collect(),
            Order::Java,
            usize::MAX,
        );
        every.retain(|position| position % 3 > 0);

        for limit in [Some(0), Some(7), Some(400), None] {
            let _limit = crate::set_notice_group_limit(limit);
            let mut notices = NoticeContainer::new();
            push_for_trips(&feed, &mut notices, check);
            assert_eq!(notices.severity_counts(), (0, 0, 400));
            assert_eq!(notices.group_total("a", NoticeSeverity::Info), 400);
            let kept: Vec<_> = notices
                .iter()
                .map(|notice| notice.context["tripId"].as_u64().unwrap())
                .collect();
            let first = every
                .iter()
                .map(|&position| u64::from(patterns.trips()[position as usize].trip_id.0));
            assert!(kept.into_iter().eq(first.take(limit.unwrap_or(400))));
        }

        let mut notices = NoticeContainer::new();
        push_for_trips(&feed, &mut notices, |_| None::<fn() -> ValidationNotice>);
        assert_eq!(notices.total_len(), 0);
    }

    #[test]
    fn java_order_is_that_of_the_whole_map() {
        let mut feed = GtfsFeed::default();
        let mut table = CsvTable::default();
        for n in 0..500 {
            table.rows.push(StopTime {
                trip_id: feed.pool.intern(&format!("trip {n}")),
                ..Default::default()
            });
        }
        feed.stop_times = table.into();
        let trips = feed.stop_times.patterns().trips();
        let places = first_in_order(&feed, trips, (0..500).collect(), Order::Java, 20);
        let first: Vec<_> = places
            .iter()
            .map(|&at| trips[at as usize].trip_id)
            .collect();
        let hashed: Vec<_> = trips
            .iter()
            .map(|run| {
                (
                    run.trip_id,
                    feed.pool
                        .with_resolved(run.trip_id, crate::java_order::java_string_hash),
                )
            })
            .collect();
        let whole = crate::java_order::java_hashmap_iteration_order(&hashed, |(_, hash)| *hash);
        assert!(first.iter().eq(whole[..20].iter().map(|(id, _)| id)));
    }
}
