//! Port of the canonical `ParentStationDistanceValidator` (gtfs-validator 9.0.0).
//!
//! Child stops (`location_type` 0) are compared with their parent station.
//! Points near the origin or the poles are skipped because `point_near_origin`
//! and `point_near_pole` already report them.

use super::s2_earth;
use crate::feed::STOPS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{LocationType, Stop};

const CODE_CHILD_STOP_FAR_FROM_PARENT_STATION: &str = "child_stop_far_from_parent_station";
const CODE_CHILD_STOP_TOO_FAR_FROM_PARENT_STATION: &str = "child_stop_too_far_from_parent_station";

const FAR_THRESHOLD_METERS: f64 = 1_000.0;
const TOO_FAR_THRESHOLD_METERS: f64 = 10_000.0;

#[derive(Debug, Default)]
pub struct ParentStationDistanceValidator;

impl Validator for ParentStationDistanceValidator {
    fn name(&self) -> &'static str {
        "parent_station_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(STOPS_FILE) {
            return;
        }

        for stop in &feed.stops.rows {
            if stop.location_type.unwrap_or(LocationType::StopOrPlatform)
                != LocationType::StopOrPlatform
            {
                continue;
            }
            // `byStopId` keeps the first row for a duplicated stop_id.
            let Some(parent) = stop.parent_station.and_then(|id| feed.stops.by_id(id)) else {
                continue;
            };
            let Some((stop_lat, stop_lon)) = usable_coordinates(stop) else {
                continue;
            };
            if parent.location_type != Some(LocationType::Station) {
                continue;
            }
            let Some((parent_lat, parent_lon)) = usable_coordinates(parent) else {
                continue;
            };

            let distance = s2_earth::distance_meters(stop_lat, stop_lon, parent_lat, parent_lon);
            let (code, severity, message) = if distance > TOO_FAR_THRESHOLD_METERS {
                (
                    CODE_CHILD_STOP_TOO_FAR_FROM_PARENT_STATION,
                    NoticeSeverity::Warning,
                    "child stop is more than 10 km away from its parent station",
                )
            } else if distance > FAR_THRESHOLD_METERS {
                (
                    CODE_CHILD_STOP_FAR_FROM_PARENT_STATION,
                    NoticeSeverity::Info,
                    "child stop is more than 1 km away from its parent station",
                )
            } else {
                continue;
            };

            let mut notice = ValidationNotice::new(code, severity, message);
            notice.insert_context_field("childStopId", feed.pool.resolve(stop.stop_id).as_str());
            notice.insert_context_field("childStopLat", stop_lat);
            notice.insert_context_field("childStopLon", stop_lon);
            notice.insert_context_field("distance", distance);
            notice.insert_context_field(
                "parentStationId",
                feed.pool.resolve(parent.stop_id).as_str(),
            );
            notice.insert_context_field("parentStationLat", parent_lat);
            notice.insert_context_field("parentStationLon", parent_lon);
            notice.field_order = vec![
                "childStopId".into(),
                "childStopLat".into(),
                "childStopLon".into(),
                "parentStationId".into(),
                "parentStationLat".into(),
                "parentStationLon".into(),
                "distance".into(),
            ];
            notices.push(notice);
        }
    }
}

/// `hasStopLatLon()` and not `S2Earth.isNearOriginOrPole`.
fn usable_coordinates(stop: &Stop) -> Option<(f64, f64)> {
    let (lat, lon) = (stop.stop_lat?, stop.stop_lon?);
    (!s2_earth::is_near_origin_or_pole(lat, lon)).then_some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    fn stop(
        feed: &GtfsFeed,
        id: &str,
        location_type: Option<LocationType>,
        parent: Option<&str>,
        lat: f64,
        lon: f64,
    ) -> Stop {
        Stop {
            stop_id: feed.pool.intern(id),
            location_type,
            parent_station: parent.map(|p| feed.pool.intern(p)),
            stop_lat: Some(lat),
            stop_lon: Some(lon),
            ..Default::default()
        }
    }

    fn run(build: impl FnOnce(&GtfsFeed) -> Vec<Stop>) -> Vec<ValidationNotice> {
        let mut feed = GtfsFeed::default();
        let rows = build(&feed);
        feed.stops = CsvTable {
            headers: Vec::new(),
            rows,
            row_numbers: Vec::new(),
        }
        .into();
        let mut notices = NoticeContainer::new();
        ParentStationDistanceValidator.validate(&feed, &mut notices);
        notices.iter().cloned().collect()
    }

    #[test]
    fn classifies_by_distance() {
        let notices = run(|feed| {
            vec![
                stop(feed, "ST", Some(LocationType::Station), None, 45.0, 10.0),
                // ~111 m north: no notice.
                stop(feed, "NEAR", None, Some("ST"), 45.001, 10.0),
                // ~2.2 km north: info.
                stop(feed, "FAR", None, Some("ST"), 45.02, 10.0),
                // ~22 km north: warning.
                stop(
                    feed,
                    "TOO_FAR",
                    Some(LocationType::StopOrPlatform),
                    Some("ST"),
                    45.2,
                    10.0,
                ),
            ]
        });
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0].code, CODE_CHILD_STOP_FAR_FROM_PARENT_STATION);
        assert_eq!(notices[0].severity, NoticeSeverity::Info);
        assert_eq!(notices[0].context["childStopId"], "FAR");
        assert_eq!(notices[0].context["parentStationId"], "ST");
        assert_eq!(notices[0].context["childStopLat"], 45.02);
        assert_eq!(notices[0].context["parentStationLon"], 10.0);
        let distance = notices[0].context["distance"].as_f64().unwrap();
        assert!((distance - 2223.9).abs() < 1.0, "{distance}");
        assert_eq!(notices[1].code, CODE_CHILD_STOP_TOO_FAR_FROM_PARENT_STATION);
        assert_eq!(notices[1].severity, NoticeSeverity::Warning);
        assert_eq!(notices[1].context["childStopId"], "TOO_FAR");
    }

    #[test]
    fn skips_non_stops_non_station_parents_and_degenerate_points() {
        let notices = run(|feed| {
            vec![
                stop(feed, "ST", Some(LocationType::Station), None, 45.0, 10.0),
                stop(feed, "PLATFORM", None, None, 45.5, 10.0),
                stop(
                    feed,
                    "ENTRANCE",
                    Some(LocationType::EntranceOrExit),
                    Some("ST"),
                    46.0,
                    10.0,
                ),
                // Parent is not a station.
                stop(feed, "CHILD_OF_STOP", None, Some("PLATFORM"), 47.0, 10.0),
                // Near the origin.
                stop(feed, "ORIGIN", None, Some("ST"), 0.5, 0.5),
                // Near the pole.
                stop(feed, "POLE", None, Some("ST"), 89.5, 10.0),
                // Unknown parent.
                stop(feed, "ORPHAN", None, Some("MISSING"), 47.0, 10.0),
                Stop {
                    stop_id: feed.pool.intern("NO_COORDS"),
                    parent_station: Some(feed.pool.intern("ST")),
                    ..Default::default()
                },
            ]
        });
        assert!(notices.is_empty(), "{notices:#?}");
    }

    #[test]
    fn skips_parent_station_near_origin() {
        let notices = run(|feed| {
            vec![
                stop(feed, "ST", Some(LocationType::Station), None, 0.0, 0.0),
                stop(feed, "CHILD", None, Some("ST"), 45.0, 10.0),
            ]
        });
        assert!(notices.is_empty());
    }

    #[test]
    fn a_repeated_station_stands_for_its_first_row() {
        let station = Some(LocationType::Station);
        let notices = run(|feed| {
            vec![
                stop(feed, "ST", station, None, 45.0, 10.0),
                stop(feed, "ST", station, None, 46.0, 10.0),
                stop(feed, "NEAR_FIRST", None, Some("ST"), 45.0, 10.0),
                stop(feed, "NEAR_LAST", None, Some("ST"), 46.0, 10.0),
            ]
        });
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].context["childStopId"], "NEAR_LAST");
        assert_eq!(notices[0].context["parentStationLat"], 45.0);
    }
}
