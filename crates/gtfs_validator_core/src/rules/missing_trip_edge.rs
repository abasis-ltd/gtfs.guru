use super::by_pattern::{check_patterns, Order};
use crate::trip_patterns::TripRows;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_MISSING_TRIP_EDGE: &str = "missing_trip_edge";

#[derive(Debug, Default)]
pub struct MissingTripEdgeValidator;

impl Validator for MissingTripEdgeValidator {
    fn name(&self) -> &'static str {
        "missing_trip_edge"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        check_patterns(feed, Order::Java, notices, |trip, notices| {
            for index in [0, trip.rows.len() - 1] {
                check_trip_edge(trip, index, notices, feed);
            }
        });
    }
}

fn check_trip_edge(trip: &TripRows, index: usize, notices: &mut NoticeContainer, feed: &GtfsFeed) {
    let stop_time = &trip.rows[index];
    if stop_time.start_pickup_drop_off_window.is_some()
        || stop_time.end_pickup_drop_off_window.is_some()
    {
        return;
    }

    if stop_time.arrival_time.is_none() {
        notices.push(missing_trip_edge_notice(trip, index, "arrival_time", feed));
    }
    if stop_time.departure_time.is_none() {
        notices.push(missing_trip_edge_notice(
            trip,
            index,
            "departure_time",
            feed,
        ));
    }
}

fn missing_trip_edge_notice(
    trip: &TripRows,
    index: usize,
    field: &str,
    feed: &GtfsFeed,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_TRIP_EDGE,
        NoticeSeverity::Error,
        "missing arrival_time or departure_time at trip edge",
    );
    notice.insert_context_field("csvRowNumber", trip.row_number(index));
    notice.insert_context_field("specifiedField", field);
    notice.insert_context_field("stopSequence", trip.rows[index].stop_sequence);
    notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
    notice.field_order = vec![
        "csvRowNumber".into(),
        "specifiedField".into(),
        "stopSequence".into(),
        "tripId".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{GtfsTime, StopTime};

    #[test]
    fn detects_missing_arrival_at_start() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "departure_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    arrival_time: None,
                    departure_time: Some(GtfsTime::from_seconds(3600)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(4000)),
                    departure_time: Some(GtfsTime::from_seconds(4100)),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        MissingTripEdgeValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_MISSING_TRIP_EDGE
            && n.message.contains("missing arrival_time or departure_time")));
    }

    #[test]
    fn detects_missing_departure_at_end() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "arrival_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    arrival_time: Some(GtfsTime::from_seconds(3600)),
                    departure_time: Some(GtfsTime::from_seconds(3700)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(4000)),
                    departure_time: None,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        MissingTripEdgeValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_MISSING_TRIP_EDGE));
    }

    #[test]
    fn passes_valid_trip_edges() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "arrival_time".into(),
                "departure_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    arrival_time: Some(GtfsTime::from_seconds(3600)),
                    departure_time: Some(GtfsTime::from_seconds(3700)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(4000)),
                    departure_time: Some(GtfsTime::from_seconds(4100)),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        MissingTripEdgeValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_flex_windows() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "start_pickup_drop_off_window".into(),
            ],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_sequence: 1,
                start_pickup_drop_off_window: Some(GtfsTime::from_seconds(3600)),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        MissingTripEdgeValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
