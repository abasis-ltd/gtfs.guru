//! Port of the canonical `TooManyConsecutiveStopTimesWithSameTimeValidator`
//! (gtfs-validator v9.0.0), itself a rule of the historical Google Python
//! validator.

use super::in_order::check_in_order;
use crate::feed::STOP_TIMES_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{GtfsTime, StringId};

const CODE_TOO_MANY_CONSECUTIVE_STOP_TIMES_WITH_SAME_TIME: &str =
    "too_many_consecutive_stop_times_with_same_time";
const MAX_CONSECUTIVE_SAME_TIME_STOP_TIMES: usize = 5;

/// Reports trips with more than five consecutive stop times sharing the same
/// arrival/departure time.
///
/// Stop times with a missing arrival or departure time may lie within a
/// potential same-time run and count towards its length if a later fully
/// specified stop time confirms the same time.
#[derive(Debug, Default)]
pub struct TooManyConsecutiveStopTimesWithSameTimeValidator;

impl Validator for TooManyConsecutiveStopTimesWithSameTimeValidator {
    fn name(&self) -> &'static str {
        "too_many_consecutive_stop_times_with_same_time"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(STOP_TIMES_FILE) {
            return;
        }
        // The canonical validator walks `byTripIdAsMap().values()`, a Java
        // HashMap keyed by trip_id.
        let trip_groups = feed.stop_times_by_trip_java_order();
        check_in_order(&trip_groups, notices, |_, (trip_id, indices), notices| {
            validate_trip(feed, *trip_id, indices, notices);
        });
    }
}

fn validate_trip(
    feed: &GtfsFeed,
    trip_id: StringId,
    indices: &[usize],
    notices: &mut NoticeContainer,
) {
    let mut previous_departure_time: Option<GtfsTime> = None;
    let mut potentially_same_time_count = 0usize;
    let mut fully_specified_same_time_count = 0usize;

    for &index in indices {
        let stop_time = &feed.stop_times.rows[index];
        let (Some(arrival_time), Some(departure_time)) =
            (stop_time.arrival_time, stop_time.departure_time)
        else {
            potentially_same_time_count += 1;
            continue;
        };

        if previous_departure_time == Some(arrival_time) && arrival_time == departure_time {
            potentially_same_time_count += 1;
            fully_specified_same_time_count = potentially_same_time_count;
        } else {
            add_notice_if_needed(
                feed,
                trip_id,
                fully_specified_same_time_count,
                previous_departure_time,
                notices,
            );
            potentially_same_time_count = 1;
            fully_specified_same_time_count = 1;
        }

        previous_departure_time = Some(departure_time);
    }

    add_notice_if_needed(
        feed,
        trip_id,
        fully_specified_same_time_count,
        previous_departure_time,
        notices,
    );
}

fn add_notice_if_needed(
    feed: &GtfsFeed,
    trip_id: StringId,
    consecutive_stop_time_count: usize,
    time: Option<GtfsTime>,
    notices: &mut NoticeContainer,
) {
    let Some(time) = time else {
        return;
    };
    if consecutive_stop_time_count <= MAX_CONSECUTIVE_SAME_TIME_STOP_TIMES {
        return;
    }
    let mut notice = ValidationNotice::new(
        CODE_TOO_MANY_CONSECUTIVE_STOP_TIMES_WITH_SAME_TIME,
        NoticeSeverity::Info,
        "more than five consecutive stop times have the same time",
    );
    notice.insert_context_field("tripId", feed.pool.resolve(trip_id).as_str());
    notice.insert_context_field("entityCount", consecutive_stop_time_count as u64);
    notice.insert_context_field("time", time.to_string());
    notice.field_order = vec!["tripId".into(), "entityCount".into(), "time".into()];
    notices.push(notice);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::StopTime;
    use serde_json::json;

    /// Builds stop times for `trip_id` from (arrival, departure) pairs, in sequence order.
    fn stop_times(
        feed: &GtfsFeed,
        trip_id: &str,
        times: &[(Option<&str>, Option<&str>)],
    ) -> Vec<StopTime> {
        times
            .iter()
            .enumerate()
            .map(|(index, (arrival, departure))| StopTime {
                trip_id: feed.pool.intern(trip_id),
                stop_id: feed.pool.intern(&format!("S{index}")),
                stop_sequence: index as u32 + 1,
                arrival_time: arrival.map(|value| GtfsTime::parse(value).unwrap()),
                departure_time: departure.map(|value| GtfsTime::parse(value).unwrap()),
                ..Default::default()
            })
            .collect()
    }

    fn run(rows: Vec<StopTime>, feed: &mut GtfsFeed) -> Vec<ValidationNotice> {
        let row_numbers = (2..2 + rows.len() as u64).collect();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "arrival_time".into(),
                "departure_time".into(),
                "stop_id".into(),
                "stop_sequence".into(),
            ],
            rows,
            row_numbers,
        }
        .into();
        feed.rebuild_stop_times_index();
        let mut notices = NoticeContainer::new();
        TooManyConsecutiveStopTimesWithSameTimeValidator.validate(feed, &mut notices);
        notices.into_vec()
    }

    const T: Option<&str> = Some("08:00:00");

    #[test]
    fn five_same_times_are_fine_six_are_reported() {
        let mut feed = GtfsFeed::default();
        let rows = stop_times(&feed, "t1", &[(T, T); 5]);
        assert!(run(rows, &mut feed).is_empty());

        let mut feed = GtfsFeed::default();
        let mut rows = stop_times(&feed, "t1", &[(T, T); 6]);
        rows.extend(stop_times(&feed, "t2", &[(T, T), (Some("08:05:00"), None)]));
        let notices = run(rows, &mut feed);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].severity, NoticeSeverity::Info);
        assert_eq!(notices[0].context["tripId"], json!("t1"));
        assert_eq!(notices[0].context["entityCount"], json!(6));
        assert_eq!(notices[0].context["time"], json!("08:00:00"));
    }

    #[test]
    fn missing_times_count_only_when_confirmed_by_a_later_time() {
        // A run of 3 confirmed, then 3 rows without times, then a matching row:
        // all 7 count.
        let mut feed = GtfsFeed::default();
        let rows = stop_times(
            &feed,
            "t1",
            &[
                (T, T),
                (T, T),
                (T, T),
                (None, None),
                (None, None),
                (None, None),
                (T, T),
            ],
        );
        let notices = run(rows, &mut feed);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].context["entityCount"], json!(7));

        // Without the confirming row, the trailing rows do not count.
        let mut feed = GtfsFeed::default();
        let rows = stop_times(
            &feed,
            "t1",
            &[
                (T, T),
                (T, T),
                (T, T),
                (None, None),
                (None, None),
                (None, None),
            ],
        );
        assert!(run(rows, &mut feed).is_empty());
    }

    #[test]
    fn reports_each_run_with_its_time() {
        let later = Some("09:00:00");
        let mut feed = GtfsFeed::default();
        let mut times = vec![(T, T); 6];
        times.extend([(later, later); 7]);
        let rows = stop_times(&feed, "t1", &times);
        let notices = run(rows, &mut feed);
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0].context["entityCount"], json!(6));
        assert_eq!(notices[0].context["time"], json!("08:00:00"));
        assert_eq!(notices[1].context["entityCount"], json!(7));
        assert_eq!(notices[1].context["time"], json!("09:00:00"));
    }

    #[test]
    fn dwell_breaks_the_run() {
        // A stop time with arrival != departure ends the run and starts a new
        // one from its departure.
        let mut feed = GtfsFeed::default();
        let rows = stop_times(
            &feed,
            "t1",
            &[
                (T, T),
                (T, T),
                (T, T),
                (T, Some("08:01:00")),
                (Some("08:01:00"), Some("08:01:00")),
                (Some("08:01:00"), Some("08:01:00")),
            ],
        );
        assert!(run(rows, &mut feed).is_empty());
    }

    #[test]
    fn trips_follow_java_hash_map_order() {
        // "b" (hash 98) is listed first but Java's HashMap iterates "a" (97)
        // before it.
        let mut feed = GtfsFeed::default();
        let mut rows = stop_times(&feed, "b", &[(T, T); 6]);
        rows.extend(stop_times(&feed, "a", &[(T, T); 6]));
        let notices = run(rows, &mut feed);
        let trips: Vec<_> = notices
            .iter()
            .map(|notice| notice.context["tripId"].clone())
            .collect();
        assert_eq!(trips, vec![json!("a"), json!("b")]);
    }
}
