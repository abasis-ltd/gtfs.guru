use crate::java_order::{java_grouping_by, java_string_hash};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_TIMEFRAME_OVERLAP: &str = "timeframe_overlap";

#[derive(Debug, Default)]
pub struct TimeframeOverlapValidator;

impl Validator for TimeframeOverlapValidator {
    fn name(&self) -> &'static str {
        "timeframe_overlap"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(timeframes) = &feed.timeframes else {
            return;
        };

        let rows = timeframes
            .rows
            .iter()
            .enumerate()
            .map(|(index, timeframe)| {
                let group_id = timeframe.timeframe_group_id.unwrap_or_default();
                // As in the canonical validator, a blank time stands for midnight.
                let start_time = timeframe.start_time.unwrap_or_default();
                let end_time = timeframe.end_time.unwrap_or_default();
                (
                    (group_id, timeframe.service_id),
                    (timeframes.row_number(index), start_time, end_time),
                )
            });
        let java_hash = |id| feed.pool.with_resolved(id, java_string_hash);
        let grouped = java_grouping_by(rows, |(group_id, service_id)| {
            java_key_hash(java_hash(*group_id), java_hash(*service_id))
        });

        for ((group_id, service_id), mut timeframes) in grouped {
            let group_id = feed.pool.resolve(group_id);
            let service_id = feed.pool.resolve(service_id);
            timeframes.sort_by_key(|(_, start, end)| (start.total_seconds(), end.total_seconds()));
            for window in timeframes.windows(2) {
                let (prev_row, _prev_start, prev_end) = window[0];
                let (curr_row, curr_start, _) = window[1];
                if curr_start.total_seconds() < prev_end.total_seconds() {
                    let mut notice = ValidationNotice::new(
                        CODE_TIMEFRAME_OVERLAP,
                        NoticeSeverity::Error,
                        "timeframes overlap for same timeframe_group_id and service_id",
                    );
                    notice.insert_context_field("currCsvRowNumber", curr_row);
                    notice.insert_context_field("currStartTime", curr_start.to_string());
                    notice.insert_context_field("prevCsvRowNumber", prev_row);
                    notice.insert_context_field("prevEndTime", prev_end.to_string());
                    notice.insert_context_field("serviceId", service_id.as_str());
                    notice.insert_context_field("timeframeGroupId", group_id.as_str());
                    notice.field_order = vec![
                        "currCsvRowNumber".into(),
                        "currStartTime".into(),
                        "prevCsvRowNumber".into(),
                        "prevEndTime".into(),
                        "serviceId".into(),
                        "timeframeGroupId".into(),
                    ];
                    notices.push(notice);
                }
            }
        }
    }
}

/// `hashCode()` of the canonical group key, a class that AutoValue generates.
fn java_key_hash(group_id: i32, service_id: i32) -> i32 {
    let hash = 1_000_003 ^ group_id;
    hash.wrapping_mul(1_000_003) ^ service_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{GtfsTime, Timeframe};

    /// Validates timeframes with these groups, hours and services, in rows from
    /// 2 on. Returns the rows of each reported pair.
    fn overlaps(timeframes: &[(&str, Option<i32>, Option<i32>, &str)]) -> Vec<(u64, u64)> {
        let mut feed = GtfsFeed::default();
        let time = |hours: Option<i32>| hours.map(|hours| GtfsTime::from_seconds(hours * 3600));
        feed.timeframes = Some(CsvTable {
            headers: vec!["timeframe_group_id".into()],
            rows: timeframes
                .iter()
                .map(|(group_id, start, end, service_id)| Timeframe {
                    timeframe_group_id: Some(feed.pool.intern(group_id)),
                    start_time: time(*start),
                    end_time: time(*end),
                    service_id: feed.pool.intern(service_id),
                })
                .collect(),
            row_numbers: (2..timeframes.len() as u64 + 2).collect(),
        });

        let mut notices = NoticeContainer::new();
        TimeframeOverlapValidator.validate(&feed, &mut notices);
        let row = |notice: &ValidationNotice, field: &str| notice.context[field].as_u64().unwrap();
        notices
            .iter()
            .map(|n| (row(n, "prevCsvRowNumber"), row(n, "currCsvRowNumber")))
            .collect()
    }

    #[test]
    fn reports_every_overlap_of_a_group() {
        let found = overlaps(&[
            ("g1", Some(8), Some(12), "s1"),
            ("g1", Some(9), Some(10), "s1"),
            ("g1", Some(11), Some(13), "s1"),
            ("g1", Some(12), Some(14), "s1"),
        ]);
        // Only neighbours are compared, so rows 2 and 4 are not reported.
        assert_eq!(found, [(2, 3), (4, 5)]);
    }

    #[test]
    fn takes_a_blank_time_for_midnight() {
        let found = overlaps(&[
            ("g1", None, Some(6), "s1"),
            ("g1", Some(0), Some(8), "s1"),
            ("g1", Some(7), None, "s1"),
            ("g1", Some(8), Some(9), "s1"),
            ("g1", None, None, "s1"),
        ]);
        assert_eq!(found, [(2, 3), (3, 4)]);
    }

    #[test]
    fn reports_in_the_canonical_order() {
        let mut timeframes = Vec::new();
        for group_id in ["b", "a", "q", "c"] {
            for service_id in ["s2", "s1"] {
                timeframes.push((group_id, Some(8), Some(12), service_id));
                timeframes.push((group_id, Some(9), Some(13), service_id));
            }
        }
        let rows: Vec<u64> = overlaps(&timeframes).iter().map(|(row, _)| *row).collect();
        assert_eq!(rows, [6, 8, 16, 10, 4, 14, 12, 2]);
    }

    #[test]
    fn detects_timeframe_overlap() {
        let mut feed = GtfsFeed::default();
        feed.timeframes = Some(CsvTable {
            headers: vec![
                "timeframe_group_id".into(),
                "start_time".into(),
                "end_time".into(),
                "service_id".into(),
            ],
            rows: vec![
                Timeframe {
                    timeframe_group_id: Some(feed.pool.intern("G1")),
                    start_time: Some(GtfsTime::from_seconds(3600)),
                    end_time: Some(GtfsTime::from_seconds(7200)),
                    service_id: feed.pool.intern("S1"),
                },
                Timeframe {
                    timeframe_group_id: Some(feed.pool.intern("G1")),
                    start_time: Some(GtfsTime::from_seconds(7000)), // Overlaps
                    end_time: Some(GtfsTime::from_seconds(10000)),
                    service_id: feed.pool.intern("S1"),
                },
            ],
            row_numbers: vec![2, 3],
        });

        let mut notices = NoticeContainer::new();
        TimeframeOverlapValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(notices.iter().next().unwrap().code, CODE_TIMEFRAME_OVERLAP);
    }

    #[test]
    fn passes_no_overlap() {
        let mut feed = GtfsFeed::default();
        feed.timeframes = Some(CsvTable {
            headers: vec![
                "timeframe_group_id".into(),
                "start_time".into(),
                "end_time".into(),
                "service_id".into(),
            ],
            rows: vec![
                Timeframe {
                    timeframe_group_id: Some(feed.pool.intern("G1")),
                    start_time: Some(GtfsTime::from_seconds(3600)),
                    end_time: Some(GtfsTime::from_seconds(7200)),
                    service_id: feed.pool.intern("S1"),
                },
                Timeframe {
                    timeframe_group_id: Some(feed.pool.intern("G1")),
                    start_time: Some(GtfsTime::from_seconds(7200)), // Starts at end of previous
                    end_time: Some(GtfsTime::from_seconds(10000)),
                    service_id: feed.pool.intern("S1"),
                },
            ],
            row_numbers: vec![2, 3],
        });

        let mut notices = NoticeContainer::new();
        TimeframeOverlapValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
