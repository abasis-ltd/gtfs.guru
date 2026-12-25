use std::collections::HashMap;

use crate::java_order::{java_hashmap_iteration_order, java_string_hash};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_OVERLAPPING_FREQUENCY: &str = "overlapping_frequency";

#[derive(Debug, Default)]
pub struct OverlappingFrequencyValidator;

impl Validator for OverlappingFrequencyValidator {
    fn name(&self) -> &'static str {
        "overlapping_frequency"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(crate::feed::FREQUENCIES_FILE) {
            return;
        }
        let Some(frequencies) = &feed.frequencies else {
            return;
        };

        let mut by_trip: HashMap<
            gtfs_guru_model::StringId,
            Vec<(u64, &gtfs_guru_model::Frequency)>,
        > = HashMap::new();
        let mut trip_ids = Vec::new();
        for (index, freq) in frequencies.rows.iter().enumerate() {
            let row_number = frequencies.row_number(index);
            let trip_id = freq.trip_id;
            if trip_id.0 == 0 {
                continue;
            }
            by_trip
                .entry(trip_id)
                .or_insert_with(|| {
                    trip_ids.push(trip_id);
                    Vec::new()
                })
                .push((row_number, freq));
        }

        // The canonical validator goes through the trips in the order of a Java
        // hash map.
        let trip_ids = java_hashmap_iteration_order(&trip_ids, |trip_id| {
            feed.pool.with_resolved(*trip_id, java_string_hash)
        });
        for trip_id in trip_ids {
            let Some(freqs) = by_trip.get_mut(&trip_id) else {
                continue;
            };
            freqs.sort_by(|(_, a), (_, b)| {
                let start_cmp = a
                    .start_time
                    .total_seconds()
                    .cmp(&b.start_time.total_seconds());
                if start_cmp != std::cmp::Ordering::Equal {
                    return start_cmp;
                }
                let end_cmp = a.end_time.total_seconds().cmp(&b.end_time.total_seconds());
                if end_cmp != std::cmp::Ordering::Equal {
                    return end_cmp;
                }
                a.headway_secs.cmp(&b.headway_secs)
            });

            for window in freqs.windows(2) {
                let (prev_row, prev) = window[0];
                let (curr_row, curr) = window[1];
                if curr.start_time.total_seconds() < prev.end_time.total_seconds() {
                    let mut notice = ValidationNotice::new(
                        CODE_OVERLAPPING_FREQUENCY,
                        NoticeSeverity::Error,
                        "frequencies overlap for a trip",
                    );
                    notice.insert_context_field("currCsvRowNumber", curr_row);
                    notice.insert_context_field("currStartTime", curr.start_time);
                    notice.insert_context_field("prevCsvRowNumber", prev_row);
                    notice.insert_context_field("prevEndTime", prev.end_time);
                    notice.insert_context_field("tripId", feed.pool.resolve(curr.trip_id).as_str());
                    notice.field_order = vec![
                        "currCsvRowNumber".into(),
                        "currStartTime".into(),
                        "prevCsvRowNumber".into(),
                        "prevEndTime".into(),
                        "tripId".into(),
                    ];
                    notices.push(notice);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Frequency, GtfsTime};

    #[test]
    fn detects_overlapping_frequency() {
        let mut feed = GtfsFeed::default();
        feed.frequencies = Some(CsvTable {
            headers: vec![
                "trip_id".into(),
                "start_time".into(),
                "end_time".into(),
                "headway_secs".into(),
            ],
            rows: vec![
                Frequency {
                    trip_id: feed.pool.intern("T1"),
                    start_time: GtfsTime::from_seconds(3600),
                    end_time: GtfsTime::from_seconds(7200),
                    headway_secs: 300,
                    ..Default::default()
                },
                Frequency {
                    trip_id: feed.pool.intern("T1"),
                    start_time: GtfsTime::from_seconds(7000), // Overlaps
                    end_time: GtfsTime::from_seconds(10000),
                    headway_secs: 300,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        });

        let mut notices = NoticeContainer::new();
        OverlappingFrequencyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_OVERLAPPING_FREQUENCY
        );
    }

    #[test]
    fn reports_in_the_canonical_order() {
        let mut feed = GtfsFeed::default();
        let trip_ids = ["b", "a", "q", "b", "a", "q"];
        feed.frequencies = Some(CsvTable {
            headers: vec!["trip_id".into(), "start_time".into(), "end_time".into()],
            rows: trip_ids
                .iter()
                .map(|trip_id| Frequency {
                    trip_id: feed.pool.intern(trip_id),
                    start_time: GtfsTime::from_seconds(3600),
                    end_time: GtfsTime::from_seconds(7200),
                    ..Default::default()
                })
                .collect(),
            row_numbers: vec![2, 3, 4, 5, 6, 7],
        });

        let mut notices = NoticeContainer::new();
        OverlappingFrequencyValidator.validate(&feed, &mut notices);

        let trip_ids: Vec<_> = notices.iter().map(|n| &n.context["tripId"]).collect();
        assert_eq!(trip_ids, ["a", "q", "b"]);
    }

    #[test]
    fn passes_when_frequencies_dont_overlap() {
        let mut feed = GtfsFeed::default();
        feed.frequencies = Some(CsvTable {
            headers: vec![
                "trip_id".into(),
                "start_time".into(),
                "end_time".into(),
                "headway_secs".into(),
            ],
            rows: vec![
                Frequency {
                    trip_id: feed.pool.intern("T1"),
                    start_time: GtfsTime::from_seconds(3600),
                    end_time: GtfsTime::from_seconds(7200),
                    headway_secs: 300,
                    ..Default::default()
                },
                Frequency {
                    trip_id: feed.pool.intern("T1"),
                    start_time: GtfsTime::from_seconds(7200), // Starts at end of previous
                    end_time: GtfsTime::from_seconds(10000),
                    headway_secs: 300,
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        });

        let mut notices = NoticeContainer::new();
        OverlappingFrequencyValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}
