use std::collections::{HashMap, HashSet};

use crate::feed::STOPS_FILE;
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
        let mut stops_by_id: HashMap<gtfs_guru_model::StringId, &gtfs_guru_model::Stop> =
            HashMap::new();
        let mut rows_by_id: HashMap<gtfs_guru_model::StringId, u64> = HashMap::new();
        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let stop_id = stop.stop_id;
            if stop_id.0 == 0 {
                continue;
            }
            // `byStopId` keeps the first row for a duplicated stop_id.
            if let std::collections::hash_map::Entry::Vacant(entry) = stops_by_id.entry(stop_id) {
                entry.insert(stop);
                rows_by_id.insert(stop_id, feed.stops.row_number(index));
            }
        }

        // Station ids in first-seen order; the canonical validator keeps them
        // in a `HashSet<String>` and reports unused ones in its iteration order.
        let mut stations: Vec<gtfs_guru_model::StringId> = Vec::new();
        let mut seen_stations: HashSet<gtfs_guru_model::StringId> = HashSet::new();
        let mut stations_with_stops: HashSet<gtfs_guru_model::StringId> = HashSet::new();

        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let row_number = feed.stops.row_number(index);
            let location_type = normalized_location_type(stop.location_type);
            if location_type == LocationType::Station {
                if seen_stations.insert(stop.stop_id) {
                    stations.push(stop.stop_id);
                }
                continue;
            }

            let parent_station = match stop.parent_station.filter(|id| id.0 != 0) {
                Some(parent_station) => parent_station,
                None => continue,
            };

            let parent_stop = match stops_by_id.get(&parent_station) {
                Some(stop) => *stop,
                None => continue,
            };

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
                    notice.insert_context_field(
                        "parentCsvRowNumber",
                        rows_by_id.get(&parent_station).copied().unwrap_or(2),
                    );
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
                    notice.insert_context_field(
                        "parentCsvRowNumber",
                        rows_by_id.get(&parent_station).copied().unwrap_or(2),
                    );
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

        let stations = java_hash_set_iteration_order(&stations, |id| {
            java_string_hash(feed.pool.resolve(*id).as_str())
        });
        for station_id in stations {
            if stations_with_stops.contains(&station_id) {
                continue;
            }
            let Some(station_stop) = stops_by_id.get(&station_id) else {
                continue;
            };
            let row_number = rows_by_id.get(&station_id).copied().unwrap_or(2);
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

/// Iteration order of a `java.util.HashSet` (default capacity and load factor)
/// after inserting `keys` in order. Removals do not reorder the survivors.
fn java_hash_set_iteration_order<T: Copy>(keys: &[T], hash: impl Fn(&T) -> i32) -> Vec<T> {
    let spread = |key: &T| {
        let h = hash(key) as u32;
        (h ^ (h >> 16)) as usize
    };
    let mut capacity = 16usize;
    while keys.len() > capacity * 3 / 4 {
        capacity *= 2;
    }
    // Resizing keeps the relative order of keys that share a bucket, so
    // distributing into the final table in insertion order is equivalent.
    let mut buckets: Vec<Vec<T>> = vec![Vec::new(); capacity];
    for key in keys {
        buckets[spread(key) & (capacity - 1)].push(*key);
    }
    buckets.into_iter().flatten().collect()
}

/// `String.hashCode()` over UTF-16 code units.
fn java_string_hash(value: &str) -> i32 {
    value.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(unit as i32)
    })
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

    #[test]
    fn unused_stations_follow_java_hash_set_order() {
        assert_eq!(java_string_hash("hello"), 99_162_322);
        assert_eq!(java_string_hash("Aa"), java_string_hash("BB"));
        let order =
            java_hash_set_iteration_order(&["b", "BB", "a", "Aa"], |key| java_string_hash(key));
        // "a" (97) and "b" (98) land in buckets 1 and 2; "BB" and "Aa" share
        // bucket 2112 & 15 == 0 and keep insertion order.
        assert_eq!(order, vec!["BB", "Aa", "a", "b"]);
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
