use super::in_order::check_in_order;
use crate::feed::STOP_TIMES_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_DUPLICATE_KEY: &str = "duplicate_key";

#[derive(Debug, Default)]
pub struct DuplicateStopSequenceValidator;

impl Validator for DuplicateStopSequenceValidator {
    fn name(&self) -> &'static str {
        "duplicate_stop_sequence"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let trip_groups = feed.stop_times_by_trip_ordered();

        check_in_order(&trip_groups, notices, |_, (trip_id, indices), notices| {
            Self::check_trip(feed, *trip_id, indices, notices);
        });
    }
}

impl DuplicateStopSequenceValidator {
    fn check_trip(
        feed: &GtfsFeed,
        trip_id: gtfs_guru_model::StringId,
        indices: &[usize],
        notices: &mut NoticeContainer,
    ) {
        // The index is sorted by stop_sequence and keeps file order between
        // equal ones, so the rows sharing a value follow its first row.
        let mut first: Option<(u32, u64)> = None;
        for &idx in indices {
            let stop_time = &feed.stop_times.rows[idx];
            let row_number = feed.stop_times.row_number(idx);
            let seq = stop_time.stop_sequence;
            if let Some((_, previous_row)) = first.filter(|(first, _)| *first == seq) {
                let trip_id_value = feed.pool.resolve(trip_id);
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
        };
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
        };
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
        };
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        DuplicateStopSequenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
