//! Port of the canonical `StopStationDistanceValidator` (gtfs-validator 9.0.0).
//!
//! Stops (`location_type` 0) and stations (`location_type` 1) closer than 2 m
//! to each other are reported, except points near the origin or the poles and
//! pairs that `levels.txt` places on different vertical levels.
//!
//! The canonical validator looks up neighbours with an `S2PointIndex`. A
//! latitude/longitude grid gives the same neighbour sets without the O(n^2)
//! pair scan, and notices are emitted in the canonical order: the outer loop
//! walks locations in `stops.txt` order and, for each, the later locations
//! within range in ascending order.

use std::collections::HashMap;

use super::s2_earth;
use crate::feed::{LEVELS_FILE, STOPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{Level, LocationType, Stop, StringId};

const CODE_STATIONS_TOO_CLOSE: &str = "stations_too_close";
const CODE_STOPS_TOO_CLOSE: &str = "stops_too_close";
const CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION: &str = "stop_too_close_to_non_parent_station";

const DISTANCE_THRESHOLD_METERS: f64 = 2.0;
/// Grid search radius. Larger than the 2 m threshold so that every pair the
/// exact distance test accepts is among the candidates.
const SEARCH_RADIUS_METERS: f64 = 2.5;
/// Grid cell size in degrees (about 11 m of latitude).
const CELL_DEGREES: f64 = 1e-4;
/// Number of longitude cells around the globe, used to wrap the antimeridian.
const LON_CELLS: i64 = 3_600_000;

#[derive(Debug, Default)]
pub struct StopStationDistanceValidator;

#[derive(Clone, Copy)]
struct Location<'a> {
    stop: &'a Stop,
    row_number: u64,
    is_station: bool,
    lat: f64,
    lon: f64,
}

impl Validator for StopStationDistanceValidator {
    fn name(&self) -> &'static str {
        "stop_station_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(STOPS_FILE) || feed.table_has_errors(LEVELS_FILE) {
            return;
        }

        let locations: Vec<Location<'_>> = feed
            .stops
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, stop)| {
                let is_station = match stop.location_type.unwrap_or(LocationType::StopOrPlatform) {
                    LocationType::StopOrPlatform => false,
                    LocationType::Station => true,
                    _ => return None,
                };
                let (lat, lon) = (stop.stop_lat?, stop.stop_lon?);
                if s2_earth::is_near_origin_or_pole(lat, lon) {
                    return None;
                }
                Some(Location {
                    stop,
                    row_number: feed.stops.row_number(index),
                    is_station,
                    lat,
                    lon,
                })
            })
            .collect();
        if locations.len() < 2 {
            return;
        }

        // `byLevelId` keeps the first row for a duplicated level_id.
        let mut level_index_by_id: HashMap<StringId, f64> = HashMap::new();
        if let Some(levels) = &feed.levels {
            for Level {
                level_id,
                level_index,
                ..
            } in &levels.rows
            {
                if level_id.0 != 0 {
                    level_index_by_id.entry(*level_id).or_insert(*level_index);
                }
            }
        }
        let levels = feed.levels.as_ref().map(|_| &level_index_by_id);

        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (index, location) in locations.iter().enumerate() {
            grid.entry((lat_cell(location.lat), lon_cell(location.lon)))
                .or_default()
                .push(index);
        }

        let search_radius_degrees =
            (SEARCH_RADIUS_METERS / s2_earth::EARTH_RADIUS_METERS).to_degrees();
        let mut neighbors: Vec<usize> = Vec::new();
        for (i, loc1) in locations.iter().enumerate() {
            neighbors.clear();
            let lat_min = lat_cell(loc1.lat - search_radius_degrees) - 1;
            let lat_max = lat_cell(loc1.lat + search_radius_degrees) + 1;
            // Every location is below 89 degrees of latitude, so the longitude
            // span stays bounded (at most about 0.13 degrees).
            let widest_lat = (loc1.lat.abs() + search_radius_degrees).min(89.0);
            let lon_radius_degrees = search_radius_degrees / widest_lat.to_radians().cos();
            let lon_min = lon_cell_unwrapped(loc1.lon - lon_radius_degrees) - 1;
            let lon_max = lon_cell_unwrapped(loc1.lon + lon_radius_degrees) + 1;
            let lon_span = (lon_max - lon_min + 1).min(LON_CELLS);
            for lat_key in lat_min..=lat_max {
                for offset in 0..lon_span {
                    let lon_key = (lon_min + offset).rem_euclid(LON_CELLS);
                    let Some(cell) = grid.get(&(lat_key, lon_key)) else {
                        continue;
                    };
                    neighbors.extend(cell.iter().copied().filter(|&j| j > i));
                }
            }
            neighbors.sort_unstable();
            neighbors.dedup();
            for &j in &neighbors {
                let loc2 = &locations[j];
                let distance = s2_earth::distance_meters(loc1.lat, loc1.lon, loc2.lat, loc2.lon);
                if distance < DISTANCE_THRESHOLD_METERS {
                    validate_pair(feed, levels, loc1, loc2, notices);
                }
            }
        }
    }
}

fn lat_cell(lat: f64) -> i64 {
    (lat / CELL_DEGREES).floor() as i64
}

fn lon_cell_unwrapped(lon: f64) -> i64 {
    (lon / CELL_DEGREES).floor() as i64
}

fn lon_cell(lon: f64) -> i64 {
    lon_cell_unwrapped(lon).rem_euclid(LON_CELLS)
}

fn validate_pair(
    feed: &GtfsFeed,
    levels: Option<&HashMap<StringId, f64>>,
    loc1: &Location<'_>,
    loc2: &Location<'_>,
    notices: &mut NoticeContainer,
) {
    if should_ignore_by_level(levels, loc1.stop, loc2.stop) {
        return;
    }
    match (loc1.is_station, loc2.is_station) {
        (true, true) => notices.push(pair_notice(
            feed,
            CODE_STATIONS_TOO_CLOSE,
            NoticeSeverity::Warning,
            "stations are less than 2 meters apart",
            loc1,
            loc2,
        )),
        (false, false) => notices.push(pair_notice(
            feed,
            CODE_STOPS_TOO_CLOSE,
            NoticeSeverity::Warning,
            "stops are less than 2 meters apart",
            loc1,
            loc2,
        )),
        _ => {
            let (stop, station) = if loc1.is_station {
                (loc2, loc1)
            } else {
                (loc1, loc2)
            };
            let parent = stop.stop.parent_station.filter(|id| id.0 != 0);
            if parent == Some(station.stop.stop_id) {
                return;
            }
            let mut notice = ValidationNotice::new(
                CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION,
                NoticeSeverity::Warning,
                "stop is less than 2 meters from a station that is not its parent",
            );
            notice.insert_context_field("stationCsvRowNumber", station.row_number);
            notice.insert_context_field(
                "stationId",
                feed.pool.resolve(station.stop.stop_id).as_str(),
            );
            notice.insert_context_field("stationLat", station.lat);
            notice.insert_context_field("stationLon", station.lon);
            notice.insert_context_field("stopCsvRowNumber", stop.row_number);
            notice.insert_context_field("stopId", feed.pool.resolve(stop.stop.stop_id).as_str());
            notice.insert_context_field("stopLat", stop.lat);
            notice.insert_context_field("stopLon", stop.lon);
            notice.field_order = vec![
                "stopCsvRowNumber".into(),
                "stopId".into(),
                "stopLat".into(),
                "stopLon".into(),
                "stationCsvRowNumber".into(),
                "stationId".into(),
                "stationLat".into(),
                "stationLon".into(),
            ];
            notices.push(notice);
        }
    }
}

fn pair_notice(
    feed: &GtfsFeed,
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    loc1: &Location<'_>,
    loc2: &Location<'_>,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber1", loc1.row_number);
    notice.insert_context_field("csvRowNumber2", loc2.row_number);
    notice.insert_context_field("stopId1", feed.pool.resolve(loc1.stop.stop_id).as_str());
    notice.insert_context_field("stopId2", feed.pool.resolve(loc2.stop.stop_id).as_str());
    notice.insert_context_field("stopLat1", loc1.lat);
    notice.insert_context_field("stopLat2", loc2.lat);
    notice.insert_context_field("stopLon1", loc1.lon);
    notice.insert_context_field("stopLon2", loc2.lon);
    notice.field_order = vec![
        "csvRowNumber1".into(),
        "stopId1".into(),
        "stopLat1".into(),
        "stopLon1".into(),
        "csvRowNumber2".into(),
        "stopId2".into(),
        "stopLat2".into(),
        "stopLon2".into(),
    ];
    notice
}

/// `shouldIgnoreByLevel`: locations on different vertical levels may share
/// coordinates. `levels` is `None` when `levels.txt` is absent.
fn should_ignore_by_level(
    levels: Option<&HashMap<StringId, f64>>,
    loc1: &Stop,
    loc2: &Stop,
) -> bool {
    let Some(levels) = levels else {
        return false;
    };
    let (Some(level1), Some(level2)) = (
        loc1.level_id.filter(|id| id.0 != 0),
        loc2.level_id.filter(|id| id.0 != 0),
    ) else {
        return false;
    };
    let (Some(&index1), Some(&index2)) = (levels.get(&level1), levels.get(&level2)) else {
        return false;
    };

    let parent1 = loc1.parent_station.filter(|id| id.0 != 0);
    if parent1.is_some() && parent1 == loc2.parent_station.filter(|id| id.0 != 0) {
        return index1 != index2;
    }

    (index1 >= 0.0 && index2 < 0.0)
        || (index2 >= 0.0 && index1 < 0.0)
        || (index1 <= 0.0 && index2 > 0.0)
        || (index2 <= 0.0 && index1 > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    /// About 1.1 m of latitude.
    const NEAR: f64 = 0.00001;

    struct Row<'a> {
        id: &'a str,
        station: bool,
        lat: f64,
        lon: f64,
        parent: Option<&'a str>,
        level: Option<&'a str>,
    }

    fn row(id: &str, station: bool, lat: f64, lon: f64) -> Row<'_> {
        Row {
            id,
            station,
            lat,
            lon,
            parent: None,
            level: None,
        }
    }

    fn run(rows: &[Row<'_>], levels: Option<&[(&str, f64)]>) -> Vec<ValidationNotice> {
        let mut feed = GtfsFeed::default();
        let stops = rows
            .iter()
            .map(|r| Stop {
                stop_id: feed.pool.intern(r.id),
                location_type: Some(if r.station {
                    LocationType::Station
                } else {
                    LocationType::StopOrPlatform
                }),
                stop_lat: Some(r.lat),
                stop_lon: Some(r.lon),
                parent_station: r.parent.map(|p| feed.pool.intern(p)),
                level_id: r.level.map(|l| feed.pool.intern(l)),
                ..Default::default()
            })
            .collect();
        feed.stops = CsvTable {
            headers: Vec::new(),
            rows: stops,
            row_numbers: Vec::new(),
        };
        feed.levels = levels.map(|levels| CsvTable {
            headers: Vec::new(),
            rows: levels
                .iter()
                .map(|(id, index)| Level {
                    level_id: feed.pool.intern(id),
                    level_index: *index,
                    level_name: None,
                })
                .collect(),
            row_numbers: Vec::new(),
        });
        let mut notices = NoticeContainer::new();
        StopStationDistanceValidator.validate(&feed, &mut notices);
        notices.iter().cloned().collect()
    }

    fn summary(notices: &[ValidationNotice]) -> Vec<(String, String, String)> {
        notices
            .iter()
            .map(|n| {
                let (a, b) = if n.code == CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION {
                    ("stopId", "stationId")
                } else {
                    ("stopId1", "stopId2")
                };
                (
                    n.code.clone(),
                    n.context[a].as_str().unwrap().to_string(),
                    n.context[b].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn s(code: &str, a: &str, b: &str) -> (String, String, String) {
        (code.into(), a.into(), b.into())
    }

    #[test]
    fn reports_each_pair_type_in_canonical_order() {
        let notices = run(
            &[
                row("A", false, 45.0, 10.0),
                row("ST1", true, 45.0 + NEAR, 10.0),
                row("B", false, 45.0, 10.0 + NEAR),
                row("ST2", true, 45.0 + NEAR, 10.0 + NEAR),
                // Far away.
                row("C", false, 46.0, 10.0),
            ],
            None,
        );
        assert_eq!(
            summary(&notices),
            vec![
                s(CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION, "A", "ST1"),
                s(CODE_STOPS_TOO_CLOSE, "A", "B"),
                s(CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION, "A", "ST2"),
                s(CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION, "B", "ST1"),
                s(CODE_STATIONS_TOO_CLOSE, "ST1", "ST2"),
                s(CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION, "B", "ST2"),
            ]
        );
        let first = &notices[1];
        assert_eq!(first.context["csvRowNumber1"], 2);
        assert_eq!(first.context["csvRowNumber2"], 4);
        assert_eq!(first.context["stopLat1"], 45.0);
        assert_eq!(first.context["stopLon2"], 10.0 + NEAR);
        let station_notice = &notices[0];
        assert_eq!(station_notice.context["stationCsvRowNumber"], 3);
        assert_eq!(station_notice.context["stopCsvRowNumber"], 2);
    }

    #[test]
    fn honours_threshold_and_parent_station() {
        let notices = run(
            &[
                row("ST", true, 45.0, 10.0),
                Row {
                    parent: Some("ST"),
                    ..row("CHILD", false, 45.0, 10.0)
                },
                // 2.2 m away from ST: no notice.
                row("FAR", false, 45.00002, 10.0),
            ],
            None,
        );
        assert!(notices.is_empty(), "{notices:#?}");
    }

    #[test]
    fn skips_degenerate_points_and_other_location_types() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: Vec::new(),
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("E1"),
                    location_type: Some(LocationType::EntranceOrExit),
                    stop_lat: Some(45.0),
                    stop_lon: Some(10.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(45.0),
                    stop_lon: Some(10.0),
                    ..Default::default()
                },
            ],
            row_numbers: Vec::new(),
        };
        let mut notices = NoticeContainer::new();
        StopStationDistanceValidator.validate(&feed, &mut notices);
        assert!(notices.is_empty());

        let notices = run(
            &[
                row("O1", false, 0.5, 0.5),
                row("O2", false, 0.5, 0.5),
                row("P1", false, 89.5, 10.0),
                row("P2", false, 89.5, 10.0),
            ],
            None,
        );
        assert!(notices.is_empty());
    }

    #[test]
    fn finds_pairs_across_the_antimeridian_and_cell_edges() {
        let notices = run(
            &[
                row("W", false, 10.0, 179.999_999),
                row("E", false, 10.0, -179.999_999),
                row("N", false, 60.000_099_9, 25.0),
                row("S", false, 60.000_100_1, 25.0),
                // High latitude: a longitude step of 4e-5 degrees is ~0.4 m.
                row("H1", false, 88.9, 25.0),
                row("H2", false, 88.9, 25.000_04),
            ],
            None,
        );
        assert_eq!(
            summary(&notices),
            vec![
                s(CODE_STOPS_TOO_CLOSE, "W", "E"),
                s(CODE_STOPS_TOO_CLOSE, "N", "S"),
                s(CODE_STOPS_TOO_CLOSE, "H1", "H2"),
            ]
        );
    }

    #[test]
    fn level_rules() {
        let levels: &[(&str, f64)] = &[("G", 0.0), ("U", 1.0), ("U2", 2.0), ("B", -1.0)];
        let at = |id: &'static str, level: &'static str, parent: Option<&'static str>| Row {
            level: Some(level),
            parent,
            ..row(id, false, 45.0, 10.0)
        };

        // Different sides of the ground level: ignored.
        assert!(run(&[at("A", "G", None), at("B", "U", None)], Some(levels)).is_empty());
        assert!(run(&[at("A", "B", None), at("B", "G", None)], Some(levels)).is_empty());
        // Both above ground, different parents: reported.
        assert_eq!(
            run(&[at("A", "U", None), at("B", "U2", None)], Some(levels)).len(),
            1
        );
        // Same parent, different levels: ignored even above ground.
        assert!(run(
            &[at("A", "U", Some("ST")), at("B", "U2", Some("ST"))],
            Some(levels)
        )
        .is_empty());
        // Same parent, same level: reported.
        assert_eq!(
            run(
                &[at("A", "U", Some("ST")), at("B", "U", Some("ST"))],
                Some(levels)
            )
            .len(),
            1
        );
        // Unknown level or no levels.txt: reported.
        assert_eq!(
            run(&[at("A", "G", None), at("B", "X", None)], Some(levels)).len(),
            1
        );
        assert_eq!(
            run(&[at("A", "G", None), at("B", "U", None)], None).len(),
            1
        );
    }

    #[test]
    fn many_stops_on_a_grid_stay_linear() {
        // 200 x 200 stops 5 m apart: no pair is within 2 m.
        let ids: Vec<String> = (0..40_000).map(|i| format!("S{i}")).collect();
        let rows: Vec<Row<'_>> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let lat = 45.0 + (i / 200) as f64 * 0.000_045;
                let lon = 10.0 + (i % 200) as f64 * 0.000_064;
                row(id, false, lat, lon)
            })
            .collect();
        assert!(run(&rows, None).is_empty());
    }
}
