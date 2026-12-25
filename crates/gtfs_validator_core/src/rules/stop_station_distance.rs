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
//!
//! Like the canonical validator, the pair search is quadratic when many
//! locations share one spot: n stops at one coordinate make n(n-1)/2 notices.
//! Two bounds keep such input from exhausting memory or time. Neither is near
//! the reach of real feeds: Germany's 641k stops visit 1.3M grid entries,
//! and the largest count seen is 15k `stops_too_close` (Switzerland).
//!
//! - Past [`MAX_STORED_NOTICES_PER_CODE`] notices of one code, further pairs
//!   are counted without being stored, so totals stay exact.
//! - Past [`MAX_CANDIDATE_VISITS`] grid entries, the search stops before the
//!   location that would exceed it and reports one
//!   `runtime_exception_in_validator_error`. Notices for earlier locations are
//!   complete and in canonical order; later locations are not checked.

use std::collections::HashMap;

use super::s2_earth;
use crate::feed::{LEVELS_FILE, STOPS_FILE};
use crate::validator::runtime_exception_in_validator_error_notice;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{Level, LocationType, Stop, StringId};

const VALIDATOR_NAME: &str = "stop_station_distance";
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
/// Work bound: grid entries the pair search may visit, about one distance
/// check each. Spending it takes a few seconds; n stops at one coordinate
/// reach it at about 14k stops.
const MAX_CANDIDATE_VISITS: u64 = 200_000_000;

/// Locations between cancellation checks. Even inside the work bound a
/// location visits at most a few thousand entries, so this stays well under a
/// second between checks.
const CANCELLATION_CHECK_INTERVAL: usize = 256;
/// Memory bound: notices of one code stored in full (about 1 KB each). The
/// report exports only the first 1000 per code, so samples are unaffected.
const MAX_STORED_NOTICES_PER_CODE: usize = 100_000;

#[derive(Clone, Copy)]
struct Limits {
    max_candidate_visits: u64,
    max_stored_notices_per_code: usize,
}

const LIMITS: Limits = Limits {
    max_candidate_visits: MAX_CANDIDATE_VISITS,
    max_stored_notices_per_code: MAX_STORED_NOTICES_PER_CODE,
};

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
        VALIDATOR_NAME
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        Self::validate_with_limits(feed, notices, LIMITS);
    }
}

impl StopStationDistanceValidator {
    fn validate_with_limits(feed: &GtfsFeed, notices: &mut NoticeContainer, limits: Limits) {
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

        let grid = Grid::new(&locations);
        let search_radius_degrees =
            (SEARCH_RADIUS_METERS / s2_earth::EARTH_RADIUS_METERS).to_degrees();
        let mut neighbors: Vec<usize> = Vec::new();
        let mut emitter = Emitter {
            notices,
            stored: [0; 3],
            max_stored: limits.max_stored_notices_per_code,
        };
        let mut visits: u64 = 0;
        let mut stopped_at: Option<usize> = None;
        'locations: for (i, loc1) in locations.iter().enumerate() {
            // A cancelled run reports itself once (see `ValidatorRunner`).
            if i % CANCELLATION_CHECK_INTERVAL == 0 && crate::is_cancelled() {
                break;
            }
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
            let lon_start = lon_min.rem_euclid(LON_CELLS);
            let lon_end = lon_start + lon_span;
            for lat_key in lat_min..=lat_max {
                let row = grid.row(lat_key);
                let before = |lon_key| row.partition_point(|&(cell, _)| i64::from(cell) < lon_key);
                // Cells are counted eastwards from the prime meridian. The
                // second piece is what lies beyond it.
                for cells in [
                    &row[before(lon_start)..before(lon_end)],
                    &row[..before(lon_end - LON_CELLS)],
                ] {
                    visits += cells.len() as u64;
                    if visits > limits.max_candidate_visits {
                        stopped_at = Some(i);
                        break 'locations;
                    }
                    let indices = cells.iter().map(|&(_, index)| index as usize);
                    neighbors.extend(indices.filter(|&j| j > i));
                }
            }
            neighbors.sort_unstable();
            neighbors.dedup();
            for &j in &neighbors {
                let loc2 = &locations[j];
                let distance = s2_earth::distance_meters(loc1.lat, loc1.lon, loc2.lat, loc2.lon);
                if distance < DISTANCE_THRESHOLD_METERS {
                    if let Some(kind) = pair_kind(levels, loc1, loc2) {
                        emitter.emit(feed, kind, loc1, loc2);
                    }
                }
            }
        }
        if let Some(i) = stopped_at {
            notices.push(work_limit_notice(
                &locations[i],
                locations.len() - i,
                locations.len(),
                limits.max_candidate_visits,
            ));
        }
    }
}

/// The locations by cell: in rows of the same latitude cell, and by longitude
/// within a row. Whatever is near a location is then in one piece of each of
/// the few rows around it.
struct Grid {
    /// The southernmost row with a location.
    south: i64,
    /// Where every row from that one on starts in `entries`, and where the
    /// northernmost one ends. From pole to pole there are 1.8 million rows.
    row_starts: Vec<u32>,
    /// Longitude cell and index of every location.
    entries: Vec<(u32, u32)>,
}

impl Grid {
    fn new(locations: &[Location<'_>]) -> Self {
        let rows = || locations.iter().map(|location| lat_cell(location.lat));
        let south = rows().min().unwrap_or(0);
        let north = rows().max().unwrap_or(0);
        let mut row_starts = vec![0; (north - south) as usize + 2];
        for row in rows() {
            row_starts[(row - south) as usize] += 1;
        }
        // First where every row ends: filling it from there leaves its start.
        let mut end = 0;
        for count in &mut row_starts {
            end += *count;
            *count = end;
        }
        let mut entries = vec![(0, 0); locations.len()];
        for (index, location) in (0..).zip(locations) {
            let start = &mut row_starts[(lat_cell(location.lat) - south) as usize];
            *start -= 1;
            entries[*start as usize] = (lon_cell(location.lon) as u32, index);
        }
        for row in row_starts.windows(2) {
            entries[row[0] as usize..row[1] as usize].sort_unstable();
        }
        Self {
            south,
            row_starts,
            entries,
        }
    }

    /// Longitude cell and index of the locations in a row.
    fn row(&self, lat_cell: i64) -> &[(u32, u32)] {
        let row = usize::try_from(lat_cell - self.south).ok();
        match row.and_then(|row| self.row_starts.get(row..row + 2)) {
            Some(&[start, end]) => &self.entries[start as usize..end as usize],
            _ => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairKind {
    Stations,
    Stops,
    StopAndStation,
}

impl PairKind {
    fn code(self) -> &'static str {
        match self {
            PairKind::Stations => CODE_STATIONS_TOO_CLOSE,
            PairKind::Stops => CODE_STOPS_TOO_CLOSE,
            PairKind::StopAndStation => CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Stores the first notices of each code in full and only counts the rest.
struct Emitter<'n> {
    notices: &'n mut NoticeContainer,
    stored: [usize; 3],
    max_stored: usize,
}

impl Emitter<'_> {
    fn emit(&mut self, feed: &GtfsFeed, kind: PairKind, loc1: &Location<'_>, loc2: &Location<'_>) {
        let stored = &mut self.stored[kind.index()];
        if *stored < self.max_stored {
            *stored += 1;
            self.notices
                .push_with(kind.code(), NoticeSeverity::Warning, || {
                    pair_notice(feed, kind, loc1, loc2)
                });
        } else {
            self.notices
                .count_without_storing(kind.code(), NoticeSeverity::Warning);
        }
    }
}

/// Reported once when the pair search stops at [`MAX_CANDIDATE_VISITS`].
/// Reuses the canonical system error so consumers flag the run as incomplete.
fn work_limit_notice(
    first_unchecked: &Location<'_>,
    unchecked: usize,
    total: usize,
    max_visits: u64,
) -> ValidationNotice {
    runtime_exception_in_validator_error_notice(
        VALIDATOR_NAME,
        "work_limit_exceeded",
        format!(
            "stop distance check stopped after {max_visits} candidate checks: too many stops \
             or stations lie within a few meters of each other. {unchecked} of {total} \
             locations, from stops.txt row {} (lat {}, lon {}), were not checked, so \
             {CODE_STOPS_TOO_CLOSE}, {CODE_STATIONS_TOO_CLOSE} and \
             {CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION} may be incomplete",
            first_unchecked.row_number, first_unchecked.lat, first_unchecked.lon
        ),
    )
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

/// Which notice, if any, a pair closer than the threshold produces.
fn pair_kind(
    levels: Option<&HashMap<StringId, f64>>,
    loc1: &Location<'_>,
    loc2: &Location<'_>,
) -> Option<PairKind> {
    if should_ignore_by_level(levels, loc1.stop, loc2.stop) {
        return None;
    }
    match (loc1.is_station, loc2.is_station) {
        (true, true) => Some(PairKind::Stations),
        (false, false) => Some(PairKind::Stops),
        _ => {
            let (stop, station) = if loc1.is_station {
                (loc2, loc1)
            } else {
                (loc1, loc2)
            };
            let parent = stop.stop.parent_station.filter(|id| id.0 != 0);
            (parent != Some(station.stop.stop_id)).then_some(PairKind::StopAndStation)
        }
    }
}

fn pair_notice(
    feed: &GtfsFeed,
    kind: PairKind,
    loc1: &Location<'_>,
    loc2: &Location<'_>,
) -> ValidationNotice {
    match kind {
        PairKind::Stations => two_location_notice(
            feed,
            CODE_STATIONS_TOO_CLOSE,
            NoticeSeverity::Warning,
            "stations are less than 2 meters apart",
            loc1,
            loc2,
        ),
        PairKind::Stops => two_location_notice(
            feed,
            CODE_STOPS_TOO_CLOSE,
            NoticeSeverity::Warning,
            "stops are less than 2 meters apart",
            loc1,
            loc2,
        ),
        PairKind::StopAndStation => {
            let (stop, station) = if loc1.is_station {
                (loc2, loc1)
            } else {
                (loc1, loc2)
            };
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
            notice
        }
    }
}

fn two_location_notice(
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
        let feed = feed(rows, levels);
        let mut notices = NoticeContainer::new();
        StopStationDistanceValidator.validate(&feed, &mut notices);
        notices.iter().cloned().collect()
    }

    fn run_with_limits(rows: &[Row<'_>], limits: Limits) -> NoticeContainer {
        let feed = feed(rows, None);
        let mut notices = NoticeContainer::with_group_limit(None);
        StopStationDistanceValidator::validate_with_limits(&feed, &mut notices, limits);
        notices
    }

    fn feed(rows: &[Row<'_>], levels: Option<&[(&str, f64)]>) -> GtfsFeed {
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
        }
        .into();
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
        feed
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
        }
        .into();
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
    fn finds_pairs_across_meridians_and_cell_edges() {
        let notices = run(
            &[
                row("W", false, 10.0, 179.999_999),
                row("E", false, 10.0, -179.999_999),
                row("W0", false, 51.5, -0.000_001),
                row("E0", false, 51.5, 0.000_001),
                row("E1", false, 51.6, 0.000_001),
                row("W1", false, 51.6, -0.000_001),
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
                s(CODE_STOPS_TOO_CLOSE, "W0", "E0"),
                s(CODE_STOPS_TOO_CLOSE, "E1", "W1"),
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

    /// `n` stops, then a station, all at one coordinate.
    fn cluster(ids: &[String]) -> Vec<Row<'_>> {
        let (station, stops) = ids.split_last().unwrap();
        let mut rows: Vec<Row<'_>> = stops.iter().map(|id| row(id, false, 45.0, 10.0)).collect();
        rows.push(row(station, true, 45.0, 10.0));
        rows
    }

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("S{i}")).collect()
    }

    #[test]
    fn storage_bound_keeps_exact_totals_and_canonical_prefix() {
        let ids = ids(41);
        let rows = cluster(&ids);
        let unlimited = run_with_limits(
            &rows,
            Limits {
                max_candidate_visits: u64::MAX,
                max_stored_notices_per_code: usize::MAX,
            },
        );
        let bounded = run_with_limits(
            &rows,
            Limits {
                max_candidate_visits: u64::MAX,
                max_stored_notices_per_code: 7,
            },
        );
        let warning = NoticeSeverity::Warning;
        for container in [&unlimited, &bounded] {
            assert_eq!(
                container.group_total(CODE_STOPS_TOO_CLOSE, warning),
                40 * 39 / 2
            );
            assert_eq!(
                container.group_total(CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION, warning),
                40
            );
            assert_eq!(container.total_len(), 40 * 39 / 2 + 40);
        }
        assert_eq!(unlimited.len(), unlimited.total_len());
        assert_eq!(bounded.len(), 14);
        // The stored notices are the first ones of each code, in order.
        let unlimited: Vec<_> = unlimited.iter().cloned().collect();
        let bounded: Vec<_> = bounded.iter().cloned().collect();
        for code in [
            CODE_STOPS_TOO_CLOSE,
            CODE_STOP_TOO_CLOSE_TO_NON_PARENT_STATION,
        ] {
            let first = |notices: &[ValidationNotice]| {
                summary(notices)
                    .into_iter()
                    .filter(|(c, _, _)| c == code)
                    .take(7)
                    .collect::<Vec<_>>()
            };
            assert_eq!(first(&bounded), first(&unlimited));
        }
    }

    #[test]
    fn cancelled_search_stops_without_its_own_notice() {
        let ids = ids(1000);
        let rows = cluster(&ids);
        let token = crate::CancellationToken::new();
        token.cancel();
        let _guard = crate::set_cancellation_token(Some(token));
        // The check runs before the first location, so nothing is searched;
        // the runner, not the rule, reports the cancellation.
        let notices = run_with_limits(&rows, LIMITS);
        assert_eq!(notices.total_len(), 0);
    }

    #[test]
    fn work_bound_stops_at_a_location_and_reports_once() {
        let ids = ids(100);
        let mut rows = cluster(&ids);
        // A far pair before the cluster is reported in full.
        rows.insert(0, row("FAR2", false, 46.0, 10.0 + NEAR));
        rows.insert(0, row("FAR1", false, 46.0, 10.0));
        let unlimited = run_with_limits(&rows, LIMITS);
        assert_eq!(unlimited.total_len(), 1 + 99 * 98 / 2 + 99);
        // 102 locations: FAR1 and FAR2 visit 2 entries each, each cluster
        // location visits the 100 cluster entries. The 11th cluster location
        // (index 12, CSV row 14) would pass the bound, so the search stops.
        let bounded = run_with_limits(
            &rows,
            Limits {
                max_candidate_visits: 4 + 10 * 100 + 50,
                max_stored_notices_per_code: usize::MAX,
            },
        );
        let notices: Vec<_> = bounded.iter().cloned().collect();
        let (system, pairs) = notices.split_last().unwrap();
        assert_eq!(system.code, "runtime_exception_in_validator_error");
        assert_eq!(system.severity, NoticeSeverity::Error);
        assert_eq!(system.context["exception"], "work_limit_exceeded");
        assert_eq!(system.context["validator"], "stop_station_distance");
        let message = system.context["message"].as_str().unwrap();
        assert!(message.contains("90 of 102 locations"), "{message}");
        assert!(message.contains("stops.txt row 14"), "{message}");
        // Pairs found before the stop match the canonical prefix exactly.
        let expected: Vec<_> = unlimited.iter().take(pairs.len()).cloned().collect();
        assert_eq!(summary(pairs), summary(&expected));
        // FAR1-FAR2, then 10 cluster locations with all their later partners.
        let checked: usize = (0..10).map(|k| 99 - k).sum();
        assert_eq!(pairs.len(), 1 + checked);
        assert_eq!(bounded.iter().filter(|n| n.code == system.code).count(), 1);
    }

    #[test]
    fn default_bounds_do_not_change_a_dense_cluster() {
        // 500 stops and a station at one point: 124,750 stop pairs pass the
        // storage bound, so the rest are counted, and 250k visits stay far
        // below the work bound.
        let ids = ids(501);
        let rows = cluster(&ids);
        let notices = run_with_limits(&rows, LIMITS);
        assert_eq!(notices.total_len(), 500 * 499 / 2 + 500);
        assert_eq!(notices.len(), MAX_STORED_NOTICES_PER_CODE + 500);
        assert!(notices
            .iter()
            .all(|n| n.code != "runtime_exception_in_validator_error"));
    }

    /// Manual benchmark for degenerate input: N stops at one coordinate.
    /// `STOP_DISTANCE_BENCH_N` (comma-separated sizes) and
    /// `STOP_DISTANCE_BENCH_CAP` (container group limit, unset = unlimited).
    ///
    /// cargo test --release -p gtfs-guru-core stop_station_distance::tests::bench \
    ///   -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_identical_coordinates() {
        let sizes: Vec<usize> = std::env::var("STOP_DISTANCE_BENCH_N")
            .unwrap_or_else(|_| "1000,2000".into())
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect();
        let cap = std::env::var("STOP_DISTANCE_BENCH_CAP")
            .ok()
            .map(|n| n.parse().unwrap());
        for n in sizes {
            let mut feed = GtfsFeed::default();
            let rows = (0..n)
                .map(|i| Stop {
                    stop_id: feed.pool.intern(&format!("S{i}")),
                    stop_lat: Some(45.0),
                    stop_lon: Some(10.0),
                    ..Default::default()
                })
                .collect();
            feed.stops = CsvTable {
                headers: Vec::new(),
                rows,
                row_numbers: Vec::new(),
            }
            .into();
            let mut notices = NoticeContainer::with_group_limit(cap);
            let start = std::time::Instant::now();
            StopStationDistanceValidator.validate(&feed, &mut notices);
            eprintln!(
                "n={n} cap={cap:?} elapsed={:?} total={} stored={}",
                start.elapsed(),
                notices.total_len(),
                notices.len()
            );
        }
    }
}
