use super::by_pattern::{check_patterns, Order};
use crate::feed::STOP_TIMES_FILE;
use crate::trip_patterns::TripRows;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_DUPLICATE_KEY: &str = "duplicate_key";

#[derive(Debug, Default)]
pub struct DuplicateStopSequenceValidator;

impl Validator for DuplicateStopSequenceValidator {
    fn name(&self) -> &'static str {
        "duplicate_stop_sequence"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        check_patterns(feed, Order::FirstRow, notices, |trip, notices| {
            Self::check_trip(feed, trip, notices);
        });
    }
}

impl DuplicateStopSequenceValidator {
    fn check_trip(feed: &GtfsFeed, trip: &TripRows, notices: &mut NoticeContainer) {
        // The rows are sorted by stop_sequence and keep file order between
        // equal ones, so the rows sharing a value follow its first row.
        let mut first: Option<(u32, u64)> = None;
        for (index, stop_time) in trip.rows.iter().enumerate() {
            let row_number = trip.row_number(index);
            let seq = stop_time.stop_sequence;
            if let Some((_, previous_row)) = first.filter(|(first, _)| *first == seq) {
                let trip_id_value = feed.pool.resolve(trip.trip_id);
                let mut notice = ValidationNotice::new(
                    CODE_DUPLICATE_KEY,
                    NoticeSeverity::Error,
                    "duplicate key",
                );
                notice.insert_context_field("fieldName1", "trip_id");
                notice.insert_context_field("fieldName2", "stop_sequence");
                notice.insert_context_field("fieldValue1", trip_id_value.as_str());
                notice.insert_context_field("fieldValue2", seq);
                notice.insert_context_field("filename", STOP_TIMES_FILE);
                notice.insert_context_field("newCsvRowNumber", row_number);
                notice.insert_context_field("oldCsvRowNumber", previous_row);
                notice.field_order = vec![
                    "fieldName1".into(),
                    "fieldName2".into(),
                    "fieldValue1".into(),
                    "fieldValue2".into(),
                    "filename".into(),
                    "newCsvRowNumber".into(),
                    "oldCsvRowNumber".into(),
                ];
                notices.push(notice);
            } else {
                first = Some((seq, row_number));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::StopTime;

    #[test]
    fn detects_duplicate_stop_sequence() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_sequence".into()],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        DuplicateStopSequenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_DUPLICATE_KEY);
    }

    #[test]
    fn passes_with_unique_sequences() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_sequence".into()],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        DuplicateStopSequenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn allows_same_sequence_different_trips() {
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_sequence".into()],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T2"),
                    stop_sequence: 1,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        DuplicateStopSequenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
