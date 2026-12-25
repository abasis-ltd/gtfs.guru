use crate::feed::STOPS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_UNUSED_STOP: &str = "unused_stop";

use crate::validation_context::thorough_mode_enabled;

#[derive(Debug, Default)]
pub struct UnusedStopValidator;

impl Validator for UnusedStopValidator {
    fn name(&self) -> &'static str {
        "unused_stop"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if !thorough_mode_enabled() {
            return;
        }

        let patterns = feed.stop_times.patterns();
        // By the position of the last row with the stop_id.
        let mut used = vec![false; feed.stops.rows.len()];
        let mut buffer = Vec::new();
        for run in patterns.first_runs() {
            for stop_time in patterns.read(run, &mut buffer).rows {
                // Parent stations of used stops are used, too.
                let mut id = Some(stop_time.stop_id);
                while let Some(position) = id.and_then(|id| feed.stops.last_position(id)) {
                    if std::mem::replace(&mut used[position], true) {
                        break;
                    }
                    id = feed.stops.rows[position].parent_station;
                }
            }
        }

        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let stop_id = stop.stop_id;
            let position = feed.stops.last_position(stop_id);
            if position.is_some_and(|position| !used[position]) {
                let stop_id_value = feed.pool.resolve(stop_id);
                let mut notice = ValidationNotice::new(
                    CODE_UNUSED_STOP,
                    NoticeSeverity::Warning,
                    "stop is not used by any trip",
                );
                notice.file = Some(STOPS_FILE.to_string());
                notice.insert_context_field("csvRowNumber", feed.stops.row_number(index));
                notice.insert_context_field("stopId", stop_id_value.as_str());
                notice.insert_context_field("stopName", stop.stop_name.as_deref().unwrap_or(""));
                notice.field_order =
                    vec!["csvRowNumber".into(), "stopId".into(), "stopName".into()];
                notices.push(notice);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{LocationType, Stop, StopTime};

    #[test]
    fn detects_unused_stop() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_name".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_name: Some("Stop 1".into()),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_name: Some("Stop 2".into()),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        UnusedStopValidator.validate(&feed, &mut notices);

        assert_eq!(
            notices
                .iter()
                .filter(|n| n.code == CODE_UNUSED_STOP)
                .count(),
            1
        );
        let notice = notices.iter().find(|n| n.code == CODE_UNUSED_STOP).unwrap();
        assert_eq!(
            notice.context.get("stopId").unwrap().as_str().unwrap(),
            "S2"
        );
    }

    #[test]
    fn passes_used_stop_and_parent_station() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![
                "stop_id".into(),
                "stop_name".into(),
                "parent_station".into(),
                "location_type".into(),
            ],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_name: Some("Stop 1".into()),
                    parent_station: Some(feed.pool.intern("ST1")),
                    location_type: Some(LocationType::StopOrPlatform),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("ST1"),
                    stop_name: Some("Station 1".into()),
                    location_type: Some(LocationType::Station),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        UnusedStopValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }

    #[test]
    fn detects_unused_station_without_used_children() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_name".into(), "location_type".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("ST1"),
                stop_name: Some("Station 1".into()),
                location_type: Some(LocationType::Station),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable::default().into();

        let mut notices = NoticeContainer::new();
        UnusedStopValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_UNUSED_STOP));
    }
}
