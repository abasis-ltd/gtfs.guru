use crate::feed::STOPS_FILE;
use crate::id_set::IdSet;
use crate::java_order::{java_hashmap_iteration_order, java_string_hash};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::LocationType;

const CODE_WRONG_PARENT_LOCATION_TYPE: &str = "wrong_parent_location_type";
const CODE_PARENT_STATION_MISSING_TIMEZONE: &str = "parent_station_missing_timezone";
const CODE_UNUSED_STATION: &str = "unused_station";

#[derive(Debug, Default)]
pub struct ParentStationValidator;

impl Validator for ParentStationValidator {
    fn name(&self) -> &'static str {
        "parent_station"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        // The canonical validator skips file validators whose tables failed to parse.
        if feed.table_has_errors(STOPS_FILE) {
            return;
        }

        // Station ids in first-seen order; the canonical validator keeps them
        // in a `HashSet<String>` and reports unused ones in its iteration order.
        let mut stations: Vec<gtfs_guru_model::StringId> = Vec::new();
        let mut seen_stations = IdSet::default();
        let mut stations_with_stops = IdSet::default();

        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let row_number = feed.stops.row_number(index);
            let location_type = normalized_location_type(stop.location_type);
            if location_type == LocationType::Station {
                if seen_stations.insert(stop.stop_id) {
                    stations.push(stop.stop_id);
                }
                continue;
            }

            let Some(parent_station) = stop.parent_station else {
                continue;
            };
            // `byStopId` keeps the first row for a duplicated stop_id.
            let Some(parent_index) = feed.stops.position(parent_station) else {
                continue;
            };
            let parent_stop = &feed.stops.rows[parent_index];
            let parent_row_number = feed.stops.row_number(parent_index);

            if location_type == LocationType::StopOrPlatform {
                stations_with_stops.insert(parent_station);
            }

            if let Some(stop_timezone) = stop.stop_timezone.filter(|id| id.0 != 0) {
                if parent_stop.stop_timezone.filter(|id| id.0 != 0).is_none() {
                    let mut notice = ValidationNotice::new(
                        CODE_PARENT_STATION_MISSING_TIMEZONE,
                        NoticeSeverity::Info,
                        "location has a stop_timezone but its parent station does not",
                    );
                    notice.insert_context_field("csvRowNumber", row_number);
                    notice.insert_context_field("parentCsvRowNumber", parent_row_number);
                    notice.insert_context_field(
                        "parentStation",
                        feed.pool.resolve(parent_station).as_str(),
                    );
                    notice.insert_context_field("stopId", feed.pool.resolve(stop.stop_id).as_str());
                    notice.insert_context_field(
                        "stopTimezone",
                        feed.pool.resolve(stop_timezone).as_str(),
                    );
                    notice.field_order = vec![
                        "csvRowNumber".into(),
                        "stopId".into(),
                        "stopTimezone".into(),
                        "parentCsvRowNumber".into(),
                        "parentStation".into(),
                    ];
                    notices.push(notice);
                }
            }

            if let Some(expected) = expected_parent_location_type(location_type) {
                let parent_location_type = normalized_location_type(parent_stop.location_type);
                if parent_location_type != expected {
                    let parent_station_value = feed.pool.resolve(parent_station);
                    let mut notice = ValidationNotice::new(
                        CODE_WRONG_PARENT_LOCATION_TYPE,
                        NoticeSeverity::Error,
                        "parent_station has invalid location_type",
                    );
                    notice.insert_context_field("csvRowNumber", row_number);
                    notice.insert_context_field(
                        "expectedLocationType",
                        location_type_value(expected),
                    );
                    notice.insert_context_field("locationType", location_type_value(location_type));
                    notice.insert_context_field("parentCsvRowNumber", parent_row_number);
                    notice.insert_context_field(
                        "parentLocationType",
                        location_type_value(parent_location_type),
                    );
                    notice.insert_context_field("parentStation", parent_station_value.as_str());
                    notice.insert_context_field(
                        "parentStopName",
                        parent_stop.stop_name.as_deref().unwrap_or(""),
                    );
                    notice.insert_context_field("stopId", feed.pool.resolve(stop.stop_id).as_str());
                    notice
                        .insert_context_field("stopName", stop.stop_name.as_deref().unwrap_or(""));
                    // Declaration order of the canonical notice.
                    notice.field_order = vec![
                        "csvRowNumber".into(),
                        "stopId".into(),
                        "stopName".into(),
                        "locationType".into(),
                        "parentCsvRowNumber".into(),
                        "parentStation".into(),
                        "parentStopName".into(),
                        "parentLocationType".into(),
                        "expectedLocationType".into(),
                    ];
                    notices.push(notice);
                }
            }
        }

        let stations = java_hashmap_iteration_order(&stations, |id| {
            feed.pool.with_resolved(*id, java_string_hash)
        });
        for station_id in stations {
            if stations_with_stops.contains(station_id) {
                continue;
            }
            let Some(station_index) = feed.stops.position(station_id) else {
                continue;
            };
            let station_stop = &feed.stops.rows[station_index];
            let row_number = feed.stops.row_number(station_index);
            let station_id_value = feed.pool.resolve(station_id);
            let mut notice = ValidationNotice::new(
                CODE_UNUSED_STATION,
                NoticeSeverity::Warning,
                "station is not referenced by any stop",
            );
            notice.insert_context_field("csvRowNumber", row_number);
            notice.insert_context_field("stopId", station_id_value.as_str());
            notice
                .insert_context_field("stopName", station_stop.stop_name.as_deref().unwrap_or(""));
            notice.field_order = vec!["csvRowNumber".into(), "stopId".into(), "stopName".into()];
            notices.push(notice);
        }
    }
}

fn normalized_location_type(location_type: Option<LocationType>) -> LocationType {
    location_type.unwrap_or(LocationType::StopOrPlatform)
}

fn expected_parent_location_type(location_type: LocationType) -> Option<LocationType> {
    match location_type {
        LocationType::StopOrPlatform | LocationType::EntranceOrExit | LocationType::GenericNode => {
            Some(LocationType::Station)
        }
        LocationType::BoardingArea => Some(LocationType::StopOrPlatform),
        _ => None,
    }
}

#[allow(dead_code)]
fn unused_parent_station_notice(
    row_number: u64,
    stop_id: &str,
    stop_name: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "unused_parent_station",
        NoticeSeverity::Info,
        "unused parent station",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("stopId", stop_id);
    notice.insert_context_field("stopName", stop_name);
    notice.field_order = vec!["csvRowNumber".into(), "stopId".into(), "stopName".into()];
    notice
}

fn location_type_value(location_type: LocationType) -> i32 {
    match location_type {
        LocationType::StopOrPlatform => 0,
        LocationType::Station => 1,
        LocationType::EntranceOrExit => 2,
        LocationType::GenericNode => 3,
        LocationType::BoardingArea => 4,
        LocationType::Other => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    #[test]
    fn emits_notice_for_wrong_parent_type() {
        let mut feed = GtfsFeed::default();
        let stops = vec![
            station("STATION1", &feed),
            stop_with_parent(
                "STOP1",
                "STATION1",
                Some(LocationType::StopOrPlatform),
                &feed,
            ),
            stop_with_parent("STOP2", "STOP1", Some(LocationType::StopOrPlatform), &feed),
        ];
        feed_with_stops(stops, &mut feed);

        let mut notices = NoticeContainer::new();
        ParentStationValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|notice| notice.code == CODE_WRONG_PARENT_LOCATION_TYPE));
        let notice = notices
            .iter()
            .find(|notice| notice.code == CODE_WRONG_PARENT_LOCATION_TYPE)
            .unwrap();
        assert_eq!(context_u64(notice, "csvRowNumber"), 4);
        assert_eq!(context_i64(notice, "expectedLocationType"), 1);
        assert_eq!(context_i64(notice, "locationType"), 0);
        assert_eq!(context_u64(notice, "parentCsvRowNumber"), 3);
        assert_eq!(context_i64(notice, "parentLocationType"), 0);
        assert_eq!(context_str(notice, "parentStation"), "STOP1");
        assert_eq!(context_str(notice, "parentStopName"), "Stop");
        assert_eq!(context_str(notice, "stopId"), "STOP2");
        assert_eq!(context_str(notice, "stopName"), "Stop");
    }

    #[test]
    fn emits_unused_station_notice() {
        let mut feed = GtfsFeed::default();
        let stops = vec![station("STATION1", &feed)];
        feed_with_stops(stops, &mut feed);

        let mut notices = NoticeContainer::new();
        ParentStationValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|notice| notice.code == CODE_UNUSED_STATION));
        let notice = notices
            .iter()
            .find(|notice| notice.code == CODE_UNUSED_STATION)
            .unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Warning);
        assert_eq!(context_u64(notice, "csvRowNumber"), 2);
        assert_eq!(context_str(notice, "stopId"), "STATION1");
        assert_eq!(context_str(notice, "stopName"), "Station");
    }

    #[test]
    fn emits_parent_station_missing_timezone_notice() {
        let mut feed = GtfsFeed::default();
        let mut with_timezone = stop_with_parent(
            "STOP1",
            "STATION1",
            Some(LocationType::StopOrPlatform),
            &feed,
        );
        with_timezone.stop_timezone = Some(feed.pool.intern("America/Chicago"));
        let mut entrance = stop_with_parent(
            "ENTRANCE1",
            "STATION1",
            Some(LocationType::EntranceOrExit),
            &feed,
        );
        entrance.stop_timezone = Some(feed.pool.intern("America/Denver"));
        let mut station_with_timezone = station("STATION2", &feed);
        station_with_timezone.stop_timezone = Some(feed.pool.intern("America/Chicago"));
        let mut child_of_zoned = stop_with_parent(
            "STOP2",
            "STATION2",
            Some(LocationType::StopOrPlatform),
            &feed,
        );
        child_of_zoned.stop_timezone = Some(feed.pool.intern("America/Denver"));
        let stops = vec![
            station("STATION1", &feed),
            with_timezone,
            entrance,
            station_with_timezone,
            child_of_zoned,
            stop_with_parent("STOP3", "STATION1", None, &feed),
        ];
        feed_with_stops(stops, &mut feed);

        let mut notices = NoticeContainer::new();
        ParentStationValidator.validate(&feed, &mut notices);

        let found: Vec<&ValidationNotice> = notices
            .iter()
            .filter(|notice| notice.code == CODE_PARENT_STATION_MISSING_TIMEZONE)
            .collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].severity, NoticeSeverity::Info);
        assert_eq!(context_u64(found[0], "csvRowNumber"), 3);
        assert_eq!(context_str(found[0], "stopId"), "STOP1");
        assert_eq!(context_str(found[0], "stopTimezone"), "America/Chicago");
        assert_eq!(context_u64(found[0], "parentCsvRowNumber"), 2);
        assert_eq!(context_str(found[0], "parentStation"), "STATION1");
        assert_eq!(context_str(found[1], "stopId"), "ENTRANCE1");
        assert_eq!(context_str(found[1], "stopTimezone"), "America/Denver");
    }

    #[test]
    fn skips_when_station_has_stop() {
        let mut feed = GtfsFeed::default();
        let stops = vec![
            station("STATION1", &feed),
            stop_with_parent(
                "STOP1",
                "STATION1",
                Some(LocationType::StopOrPlatform),
                &feed,
            ),
        ];
        feed_with_stops(stops, &mut feed);

        let mut notices = NoticeContainer::new();
        ParentStationValidator.validate(&feed, &mut notices);

        assert!(!notices
            .iter()
            .any(|notice| notice.code == CODE_UNUSED_STATION));
    }

    fn found(feed: &GtfsFeed) -> Vec<(String, String, u64)> {
        let mut notices = NoticeContainer::new();
        ParentStationValidator.validate(feed, &mut notices);
        notices
            .iter()
            .map(|notice| {
                let stop_id = context_str(notice, "stopId").to_string();
                (
                    notice.code.clone(),
                    stop_id,
                    context_u64(notice, "csvRowNumber"),
                )
            })
            .collect()
    }

    #[test]
    fn unused_stations_follow_java_hash_set_order() {
        let mut feed = GtfsFeed::default();
        let stations = ["b", "BB", "a", "Aa", "b"].map(|id| station(id, &feed));
        feed_with_stops(stations.to_vec(), &mut feed);
        // "a" (97) and "b" (98) land in buckets 1 and 2; "BB" and "Aa" share
        // bucket 2112 & 15 == 0 and keep insertion order.
        let unused = |id: &str, row| (CODE_UNUSED_STATION.to_string(), id.to_string(), row);
        assert_eq!(
            found(&feed),
            [
                unused("BB", 3),
                unused("Aa", 5),
                unused("a", 4),
                unused("b", 2)
            ]
        );
    }

    #[test]
    fn a_blank_station_id_counts_for_the_size_of_the_java_hash_set() {
        let mut feed = GtfsFeed::default();
        // Twelve keys fit into 16 buckets, where "p" (112) is in the first.
        // The thirteenth doubles them and puts "p" behind the others.
        let ids = [
            "p", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "",
        ];
        for (keys, last) in [(12, "k"), (13, "p")] {
            let stations = ids[..keys].iter().map(|id| station(id, &feed)).collect();
            feed_with_stops(stations, &mut feed);
            let found = found(&feed);
            assert_eq!(found.len(), 12);
            assert_eq!(found[11].1, last);
        }
    }

    #[test]
    fn a_repeated_stop_id_stands_for_its_first_row() {
        let mut feed = GtfsFeed::default();
        let platform = Some(LocationType::StopOrPlatform);
        let stops = vec![
            stop_with_parent("USED", "", platform, &feed),
            station("USED", &feed),
            stop_with_parent("UNUSED", "", platform, &feed),
            station("UNUSED", &feed),
            stop_with_parent("CHILD", "USED", platform, &feed),
        ];
        feed_with_stops(stops, &mut feed);
        let wrong = CODE_WRONG_PARENT_LOCATION_TYPE.to_string();
        let unused = CODE_UNUSED_STATION.to_string();
        assert_eq!(
            found(&feed),
            [(wrong, "CHILD".into(), 6), (unused, "UNUSED".into(), 4)]
        );
    }

    fn station(stop_id: &str, feed: &GtfsFeed) -> gtfs_guru_model::Stop {
        gtfs_guru_model::Stop {
            stop_id: feed.pool.intern(stop_id),
            stop_name: Some("Station".into()),
            stop_lat: Some(10.0),
            stop_lon: Some(20.0),
            location_type: Some(LocationType::Station),
            ..Default::default()
        }
    }

    fn stop_with_parent(
        stop_id: &str,
        parent_station: &str,
        location_type: Option<LocationType>,
        feed: &GtfsFeed,
    ) -> gtfs_guru_model::Stop {
        gtfs_guru_model::Stop {
            stop_id: feed.pool.intern(stop_id),
            stop_name: Some("Stop".into()),
            stop_lat: Some(10.0),
            stop_lon: Some(20.0),
            location_type,
            parent_station: Some(feed.pool.intern(parent_station)),
            ..Default::default()
        }
    }

    fn feed_with_stops(stops: Vec<gtfs_guru_model::Stop>, feed: &mut GtfsFeed) {
        feed.agency = CsvTable {
            headers: Vec::new(),
            rows: vec![gtfs_guru_model::Agency {
                agency_id: None,
                agency_name: "Agency".into(),
                agency_url: feed.pool.intern("https://example.com"),
                agency_timezone: feed.pool.intern("UTC"),
                agency_lang: None,
                agency_phone: None,
                agency_fare_url: None,
                agency_email: None,
                cemv_support: None,
            }],
            row_numbers: Vec::new(),
        };
        feed.stops = CsvTable {
            headers: Vec::new(),
            rows: stops,
            row_numbers: Vec::new(),
        }
        .into();
        feed.routes = CsvTable::default().into();
        feed.trips = CsvTable::default().into();
        feed.stop_times = CsvTable::default().into();
    }

    fn context_str<'a>(notice: &'a ValidationNotice, key: &str) -> &'a str {
        notice
            .context
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    }

    fn context_u64(notice: &ValidationNotice, key: &str) -> u64 {
        notice
            .context
            .get(key)
            .and_then(|value| value.as_u64())
            .unwrap_or(0)
    }

    fn context_i64(notice: &ValidationNotice, key: &str) -> i64 {
        notice
            .context
            .get(key)
            .and_then(|value| value.as_i64())
            .unwrap_or(0)
    }
}
