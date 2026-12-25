use super::by_pattern::{check_patterns, Order};
use crate::trip_patterns::TripRows;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_DECREASING_OR_EQUAL_STOP_TIME_DISTANCE: &str = "decreasing_or_equal_stop_time_distance";

#[derive(Debug, Default)]
pub struct StopTimeIncreasingDistanceValidator;

impl Validator for StopTimeIncreasingDistanceValidator {
    fn name(&self) -> &'static str {
        "stop_time_increasing_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let headers = feed.stop_times.headers();
        if !headers
            .iter()
            .any(|header| header.eq_ignore_ascii_case("stop_id"))
            || !headers
                .iter()
                .any(|header| header.eq_ignore_ascii_case("shape_dist_traveled"))
        {
            return;
        }

        check_patterns(feed, Order::Java, notices, |trip, notices| {
            check_trip(trip, feed, notices);
        });
    }
}

fn check_trip(trip: &TripRows, feed: &GtfsFeed, notices: &mut NoticeContainer) {
    let mut prev: Option<(u64, &gtfs_guru_model::StopTime)> = None;

    // The rows are sorted by stop_sequence.
    for (index, curr) in trip.rows.iter().enumerate() {
        let row_number = trip.row_number(index);

        if !has_stop_id(curr, feed)
            || curr.location_group_id.is_some()
            || curr.location_id.is_some()
        {
            continue;
        }

        if let Some((prev_row_number, prev_stop_time)) = prev {
            if let (Some(prev_dist), Some(curr_dist)) =
                (prev_stop_time.shape_dist_traveled, curr.shape_dist_traveled)
            {
                if prev_dist >= curr_dist {
                    let mut notice = ValidationNotice::new(
                        CODE_DECREASING_OR_EQUAL_STOP_TIME_DISTANCE,
                        NoticeSeverity::Error,
                        "shape_dist_traveled must increase between stop_times",
                    );
                    notice.insert_context_field("csvRowNumber", row_number);
                    notice.insert_context_field("prevCsvRowNumber", prev_row_number);
                    notice.insert_context_field("prevShapeDistTraveled", prev_dist);
                    notice.insert_context_field("prevStopSequence", prev_stop_time.stop_sequence);
                    notice.insert_context_field("shapeDistTraveled", curr_dist);
                    notice.insert_context_field("stopId", feed.pool.resolve(curr.stop_id).as_str());
                    notice.insert_context_field("stopSequence", curr.stop_sequence);
                    notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
                    notice.field_order = vec![
                        "csvRowNumber".into(),
                        "prevCsvRowNumber".into(),
                        "prevShapeDistTraveled".into(),
                        "prevStopSequence".into(),
                        "shapeDistTraveled".into(),
                        "stopId".into(),
                        "stopSequence".into(),
                        "tripId".into(),
                    ];
                    notices.push(notice);
                }
            }
        }

        prev = Some((row_number, curr));
    }
}

fn has_stop_id(stop_time: &gtfs_guru_model::StopTime, _feed: &GtfsFeed) -> bool {
    stop_time.stop_id.0 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::StopTime;

    #[test]
    fn detects_decreasing_distance() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    shape_dist_traveled: Some(5.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopTimeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_DECREASING_OR_EQUAL_STOP_TIME_DISTANCE
        );
    }

    #[test]
    fn detects_equal_distance() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopTimeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_DECREASING_OR_EQUAL_STOP_TIME_DISTANCE
        );
    }

    #[test]
    fn passes_increasing_distance() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    shape_dist_traveled: Some(15.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopTimeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_without_shape_dist_traveled_header() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into(), "stop_sequence".into()],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    shape_dist_traveled: Some(5.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopTimeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn puts_a_trip_together_from_its_parts() {
        let mut feed = GtfsFeed::default();
        let row = |trip_id: &str, stop_sequence, distance| StopTime {
            trip_id: feed.pool.intern(trip_id),
            stop_id: feed.pool.intern("S1"),
            stop_sequence,
            shape_dist_traveled: Some(distance),
            ..Default::default()
        };
        // The distances of T1 grow in the file, but shrink by stop_sequence.
        feed.stop_times = CsvTable {
            headers: vec!["stop_id".into(), "shape_dist_traveled".into()],
            rows: vec![row("T1", 2, 5.0), row("T2", 1, 7.0), row("T1", 1, 10.0)],
            row_numbers: vec![2, 3, 5],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopTimeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let context = &notices.iter().next().unwrap().context;
        assert_eq!(context["tripId"], "T1");
        assert_eq!(context["csvRowNumber"], 2);
        assert_eq!(context["prevCsvRowNumber"], 5);
    }
}
