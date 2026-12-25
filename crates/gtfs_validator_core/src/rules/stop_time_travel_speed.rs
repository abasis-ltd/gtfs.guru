use super::in_order::check_in_order;
use super::s2_earth::distance_meters;
use crate::farm_hash::farm_hash_fingerprint_64;
use crate::java_order::{java_hashmap_iteration_order, java_long_hash};
use crate::{
    feed::STOPS_FILE, GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator,
};
use gtfs_guru_model::{RouteType, StringId};
use rustc_hash::FxHashMap;

const CODE_FAST_TRAVEL_CONSECUTIVE: &str = "fast_travel_between_consecutive_stops";
const CODE_FAST_TRAVEL_FAR: &str = "fast_travel_between_far_stops";
const MAX_DISTANCE_OVER_MAX_SPEED_KM: f64 = 10.0;
const SECONDS_PER_MINUTE: i32 = 60;
const SECONDS_PER_HOUR: f64 = 3600.0;

#[derive(Debug, Default)]
pub struct StopTimeTravelSpeedValidator;

impl Validator for StopTimeTravelSpeedValidator {
    fn name(&self) -> &'static str {
        "stop_time_travel_speed"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(STOPS_FILE) {
            return;
        }
        // Of rows with the same id the canonical validator looks up the first.
        let mut stops_by_id: FxHashMap<gtfs_guru_model::StringId, &gtfs_guru_model::Stop> =
            FxHashMap::default();
        for stop in &feed.stops.rows {
            let stop_id = stop.stop_id;
            if stop_id.0 == 0 {
                continue;
            }
            stops_by_id.entry(stop_id).or_insert(stop);
        }

        let mut routes_by_id: FxHashMap<gtfs_guru_model::StringId, &gtfs_guru_model::Route> =
            FxHashMap::default();
        for route in &feed.routes.rows {
            let route_id = route.route_id;
            if route_id.0 == 0 {
                continue;
            }
            routes_by_id.entry(route_id).or_insert(route);
        }

        // Build trips_by_id for fast lookup
        let mut trips_by_id: FxHashMap<gtfs_guru_model::StringId, (usize, &gtfs_guru_model::Trip)> =
            FxHashMap::default();
        for (trip_index, trip) in feed.trips.rows.iter().enumerate() {
            let trip_id = trip.trip_id;
            if trip_id.0 != 0 {
                trips_by_id.entry(trip_id).or_insert((trip_index, trip));
            }
        }

        let context = ValidationContext {
            stops_by_id,
            routes_by_id,
            trips_by_id,
        };

        // Trips are grouped in the order `byTripIdAsMap()` iterates them. Those
        // of a missing route take part: they have a place in the canonical map.
        let trip_groups = feed.stop_times_by_trip_java_order();
        let encoded_ids = EncodedIds::new(feed);
        let fingerprint = |(trip_id, indices): &(StringId, &[usize])| {
            let (_, trip) = context.trips_by_id.get(trip_id)?;
            let fingerprint = Self::trip_fingerprint(trip, indices, feed, &encoded_ids);
            Some((fingerprint, *trip_id))
        };
        #[cfg(feature = "parallel")]
        let fingerprints: Vec<(u64, StringId)> = {
            use rayon::prelude::*;
            trip_groups.par_iter().filter_map(fingerprint).collect()
        };
        #[cfg(not(feature = "parallel"))]
        let fingerprints: Vec<(u64, StringId)> =
            trip_groups.iter().filter_map(fingerprint).collect();

        // Patterns in first-appearance order, each with its trips.
        let mut patterns: Vec<(u64, Vec<StringId>)> = Vec::new();
        let mut pattern_index: FxHashMap<u64, usize> = FxHashMap::default();
        for (fingerprint, trip_id) in fingerprints {
            let index = *pattern_index.entry(fingerprint).or_insert(patterns.len());
            if index == patterns.len() {
                patterns.push((fingerprint, Vec::new()));
            }
            patterns[index].1.push(trip_id);
        }
        let pattern_ids: Vec<(u64, usize)> = patterns
            .iter()
            .enumerate()
            .map(|(index, (fingerprint, _))| (*fingerprint, index))
            .collect();
        let pattern_order = java_hashmap_iteration_order(&pattern_ids, |(fingerprint, _)| {
            java_long_hash(*fingerprint)
        });

        check_in_order(&pattern_order, notices, |_, (_, index), notices| {
            Self::check_pattern_group(feed, &patterns[*index].1, &context, notices);
        });
    }
}

/// The ids of stops and routes as the canonical fingerprint takes them in: the
/// length, then the UTF-16 code units, all little-endian.
struct EncodedIds(FxHashMap<StringId, Box<[u8]>>);

impl EncodedIds {
    fn new(feed: &GtfsFeed) -> Self {
        let stops = feed.stops.rows.iter().map(|stop| stop.stop_id);
        let routes = feed.routes.rows.iter().map(|route| route.route_id);
        Self(
            stops
                .chain(routes)
                .map(|id| (id, Self::encode(id, feed)))
                .collect(),
        )
    }

    fn encode(id: StringId, feed: &GtfsFeed) -> Box<[u8]> {
        feed.pool.with_resolved(id, |value| {
            let len = value.encode_utf16().count() as i32;
            let units = value.encode_utf16().flat_map(u16::to_le_bytes);
            len.to_le_bytes().into_iter().chain(units).collect()
        })
    }

    fn append_to(&self, bytes: &mut Vec<u8>, id: StringId, feed: &GtfsFeed) {
        match self.0.get(&id) {
            Some(encoded) => bytes.extend_from_slice(encoded),
            // Ids of stops and routes that do not exist are not in the table.
            None => bytes.extend_from_slice(&Self::encode(id, feed)),
        }
    }
}

struct ValidationContext<'a> {
    stops_by_id: FxHashMap<gtfs_guru_model::StringId, &'a gtfs_guru_model::Stop>,
    routes_by_id: FxHashMap<gtfs_guru_model::StringId, &'a gtfs_guru_model::Route>,
    trips_by_id: FxHashMap<gtfs_guru_model::StringId, (usize, &'a gtfs_guru_model::Trip)>,
}

impl StopTimeTravelSpeedValidator {
    fn check_pattern_group(
        feed: &GtfsFeed,
        trip_ids: &[gtfs_guru_model::StringId],
        context: &ValidationContext,
        notices: &mut NoticeContainer,
    ) {
        let Some(first_trip_id) = trip_ids.first().copied() else {
            return;
        };
        let (_, first_trip) = match context.trips_by_id.get(&first_trip_id) {
            Some(t) => *t,
            None => return,
        };
        let first_route_id = first_trip.route_id;
        if first_route_id.0 == 0 {
            return;
        }
        let route = match context.routes_by_id.get(&first_route_id) {
            Some(route) => *route,
            None => return,
        };
        let max_speed_kph = max_speed_kph(route.route_type);

        let first_indices = match feed.stop_times_by_trip.get(&first_trip_id) {
            Some(indices) => indices,
            None => return,
        };
        if first_indices.len() <= 1 {
            return;
        }

        let stop_times: Vec<&gtfs_guru_model::StopTime> = first_indices
            .iter()
            .map(|&i| &feed.stop_times.rows[i])
            .collect();
        let coords: Vec<Option<(f64, f64)>> = stop_times
            .iter()
            .map(|stop_time| stop_coords(stop_time, &context.stops_by_id))
            .collect();
        let distances_km = distances_between_stops(&coords);

        // As in the canonical validator, these notices show the stop times of
        // the first trip for every trip of the group.
        for violation in consecutive_violations(&stop_times, &coords, &distances_km, max_speed_kph)
        {
            for trip_id in trip_ids {
                let notice = ValidationNotice::new(
                    CODE_FAST_TRAVEL_CONSECUTIVE,
                    NoticeSeverity::Warning,
                    "fast travel between consecutive stops",
                );
                push_travel_speed_notice(
                    notice,
                    *trip_id,
                    first_indices,
                    &violation,
                    feed,
                    context,
                    notices,
                );
            }
        }

        let far = far_violation(
            &stop_times,
            &coords,
            &distances_km,
            max_speed_kph,
            &context.stops_by_id,
        );
        if let Some(violation) = far {
            for trip_id in trip_ids {
                let Some(indices) = feed.stop_times_by_trip.get(trip_id) else {
                    continue;
                };
                // Another number of stop times means that two fingerprints collide.
                if indices.len() != first_indices.len() {
                    continue;
                }
                let notice = ValidationNotice::new(
                    CODE_FAST_TRAVEL_FAR,
                    NoticeSeverity::Warning,
                    "fast travel between far stops",
                );
                push_travel_speed_notice(
                    notice, *trip_id, indices, &violation, feed, context, notices,
                );
            }
        }
    }

    /// The canonical fingerprint of a trip. It takes a blank time for midnight.
    fn trip_fingerprint(
        trip: &gtfs_guru_model::Trip,
        indices: &[usize],
        feed: &GtfsFeed,
        encoded_ids: &EncodedIds,
    ) -> u64 {
        let mut bytes = Vec::new();
        encoded_ids.append_to(&mut bytes, trip.route_id, feed);
        bytes.extend_from_slice(&(indices.len() as i32).to_le_bytes());
        for &index in indices {
            let stop_time = &feed.stop_times.rows[index];
            encoded_ids.append_to(&mut bytes, stop_time.stop_id, feed);
            for time in [stop_time.arrival_time, stop_time.departure_time] {
                let seconds = time.unwrap_or_default().total_seconds();
                bytes.extend_from_slice(&seconds.to_le_bytes());
            }
        }
        farm_hash_fingerprint_64(&bytes)
    }
}

struct SpeedViolation {
    start_idx: usize,
    end_idx: usize,
    speed_kph: f64,
    distance_km: f64,
}

/// The distance from each stop to the next one, for the far stops check to add
/// up.
fn distances_between_stops(coords: &[Option<(f64, f64)>]) -> Vec<f64> {
    // The canonical validator measures from latitude and longitude 0 when the
    // first stop has no coordinates.
    let mut current = coords[0].unwrap_or_default();
    coords[1..]
        .iter()
        .map(|next| match *next {
            Some(next) => {
                let distance = distance_km(current, next);
                current = next;
                distance
            }
            // A Flex GeoJSON location has no single coordinate. Its segment
            // contributes zero distance, while the last known fixed-stop
            // coordinate is retained for the next calculable segment.
            None => 0.0,
        })
        .collect()
}

/// Compares each stop with the one before it. A stop that has no arrival time
/// or no coordinates is passed over: the next one is compared with the stop
/// before the gap. After a stop with an arrival but no departure time the
/// canonical validator compares nothing more.
fn consecutive_violations(
    stop_times: &[&gtfs_guru_model::StopTime],
    coords: &[Option<(f64, f64)>],
    distances_km: &[f64],
    max_speed_kph: f64,
) -> Vec<SpeedViolation> {
    let mut violations = Vec::new();
    let mut start_idx = 0;
    for end_idx in 1..stop_times.len() {
        let (Some(start), Some(end)) = (coords[start_idx], coords[end_idx]) else {
            continue;
        };
        let (Some(departure), Some(arrival)) = (
            stop_times[start_idx].departure_time,
            stop_times[end_idx].arrival_time,
        ) else {
            continue;
        };
        let distance_km = if start_idx + 1 == end_idx {
            distances_km[start_idx]
        } else {
            distance_km(start, end)
        };
        let speed_kph = speed_kph(
            distance_km,
            departure.total_seconds(),
            arrival.total_seconds(),
        );
        if speed_kph > max_speed_kph {
            violations.push(SpeedViolation {
                start_idx,
                end_idx,
                speed_kph,
                distance_km,
            });
        }
        start_idx = end_idx;
    }
    violations
}

/// The first pair of far stops with too fast a travel between them. The
/// canonical validator reports no more than one for a trip.
fn far_violation(
    stop_times: &[&gtfs_guru_model::StopTime],
    coords: &[Option<(f64, f64)>],
    distances_km: &[f64],
    max_speed_kph: f64,
    stops_by_id: &FxHashMap<StringId, &gtfs_guru_model::Stop>,
) -> Option<SpeedViolation> {
    // The check ends at a stop that stops.txt does not have.
    let stop_exists = |index: usize| {
        coords[index].is_some() || stops_by_id.contains_key(&stop_times[index].stop_id)
    };
    for end_idx in 0..stop_times.len() {
        let Some(arrival) = stop_times[end_idx].arrival_time else {
            continue;
        };
        if !stop_exists(end_idx) {
            return None;
        }
        let mut distance_to_end = 0.0;
        for start_idx in (0..end_idx).rev() {
            distance_to_end += distances_km[start_idx];
            let Some(departure) = stop_times[start_idx].departure_time else {
                continue;
            };
            let speed_kph = speed_kph(
                distance_to_end,
                departure.total_seconds(),
                arrival.total_seconds(),
            );
            if speed_kph <= max_speed_kph {
                continue;
            }
            if !stop_exists(start_idx) {
                return None;
            }
            if distance_to_end > MAX_DISTANCE_OVER_MAX_SPEED_KM {
                return Some(SpeedViolation {
                    start_idx,
                    end_idx,
                    speed_kph,
                    distance_km: distance_to_end,
                });
            }
        }
    }
    None
}

fn push_travel_speed_notice(
    mut notice: ValidationNotice,
    trip_id: StringId,
    indices: &[usize],
    violation: &SpeedViolation,
    feed: &GtfsFeed,
    context: &ValidationContext,
    notices: &mut NoticeContainer,
) {
    let Some((trip_index, trip)) = context.trips_by_id.get(&trip_id).copied() else {
        return;
    };
    let (index1, index2) = (indices[violation.start_idx], indices[violation.end_idx]);
    let stop_time1 = &feed.stop_times.rows[index1];
    let stop_time2 = &feed.stop_times.rows[index2];
    let (Some(stop1), Some(stop2)) = (
        stop_by_id(&context.stops_by_id, stop_time1.stop_id),
        stop_by_id(&context.stops_by_id, stop_time2.stop_id),
    ) else {
        return;
    };
    notice.insert_context_field("tripCsvRowNumber", feed.trips.row_number(trip_index));
    notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
    notice.insert_context_field("routeId", feed.pool.resolve(trip.route_id).as_str());
    notice.insert_context_field("speedKph", violation.speed_kph);
    notice.insert_context_field("distanceKm", violation.distance_km);
    notice.insert_context_field("csvRowNumber1", feed.stop_times.row_number(index1));
    notice.insert_context_field("stopSequence1", stop_time1.stop_sequence);
    notice.insert_context_field("stopId1", feed.pool.resolve(stop_time1.stop_id).as_str());
    notice.insert_context_field("stopName1", stop1.stop_name.as_deref().unwrap_or(""));
    // Blank here only for a trip that shares a fingerprint with one that has
    // midnight in this place.
    notice.insert_context_field(
        "departureTime1",
        stop_time1.departure_time.unwrap_or_default(),
    );
    notice.insert_context_field("csvRowNumber2", feed.stop_times.row_number(index2));
    notice.insert_context_field("stopSequence2", stop_time2.stop_sequence);
    notice.insert_context_field("stopId2", feed.pool.resolve(stop_time2.stop_id).as_str());
    notice.insert_context_field("stopName2", stop2.stop_name.as_deref().unwrap_or(""));
    notice.insert_context_field("arrivalTime2", stop_time2.arrival_time.unwrap_or_default());
    notice.field_order = vec![
        "tripCsvRowNumber".into(),
        "tripId".into(),
        "routeId".into(),
        "speedKph".into(),
        "distanceKm".into(),
        "csvRowNumber1".into(),
        "stopSequence1".into(),
        "stopId1".into(),
        "stopName1".into(),
        "departureTime1".into(),
        "csvRowNumber2".into(),
        "stopSequence2".into(),
        "stopId2".into(),
        "stopName2".into(),
        "arrivalTime2".into(),
    ];
    notices.push(notice);
}

fn stop_coords(
    stop_time: &gtfs_guru_model::StopTime,
    stops_by_id: &FxHashMap<gtfs_guru_model::StringId, &gtfs_guru_model::Stop>,
) -> Option<(f64, f64)> {
    let mut current_id = stop_time.stop_id;
    if current_id.0 == 0 {
        return None;
    }
    for _ in 0..3 {
        let stop = match stops_by_id.get(&current_id) {
            Some(stop) => *stop,
            None => break,
        };
        if let (Some(lat), Some(lon)) = (stop.stop_lat, stop.stop_lon) {
            return Some((lat, lon));
        }
        let Some(parent) = stop.parent_station.filter(|id| id.0 != 0) else {
            break;
        };
        current_id = parent;
    }
    None
}

fn stop_by_id<'a>(
    stops_by_id: &'a FxHashMap<gtfs_guru_model::StringId, &gtfs_guru_model::Stop>,
    stop_id: gtfs_guru_model::StringId,
) -> Option<&'a gtfs_guru_model::Stop> {
    if stop_id.0 == 0 {
        return None;
    }
    let stop = stops_by_id.get(&stop_id).copied()?;
    if stop_has_invalid_coords(stop) {
        return None;
    }
    Some(stop)
}

fn stop_has_invalid_coords(stop: &gtfs_guru_model::Stop) -> bool {
    let (Some(lat), Some(lon)) = (stop.stop_lat, stop.stop_lon) else {
        return false;
    };
    !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon)
}

fn speed_kph(distance_km: f64, departure_sec: i32, arrival_sec: i32) -> f64 {
    let time_sec = time_between_stops(arrival_sec, departure_sec) as f64;
    distance_km * SECONDS_PER_HOUR / time_sec
}

fn time_between_stops(arrival_sec: i32, departure_sec: i32) -> i32 {
    let mut delta = arrival_sec - departure_sec;
    if delta <= 0 {
        return SECONDS_PER_MINUTE;
    }
    if arrival_sec % SECONDS_PER_MINUTE == 0 && departure_sec % SECONDS_PER_MINUTE == 0 {
        delta += SECONDS_PER_MINUTE;
    }
    delta
}

fn max_speed_kph(route_type: RouteType) -> f64 {
    match route_type {
        RouteType::Tram => 100.0,
        RouteType::Rail => 500.0,
        RouteType::Subway | RouteType::Monorail | RouteType::Bus | RouteType::Trolleybus => 150.0,
        RouteType::Ferry => 80.0,
        RouteType::CableCar => 30.0,
        RouteType::Gondola | RouteType::Funicular => 50.0,
        RouteType::Extended(_) | RouteType::Unknown => 200.0,
    }
}

fn distance_km(from: (f64, f64), to: (f64, f64)) -> f64 {
    distance_meters(from.0, from.1, to.0, to.1) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::STOPS_FILE;
    use crate::{CsvTable, TableStatus};
    use gtfs_guru_model::{GtfsTime, Route, RouteType, Stop, StopTime, Trip};

    /// A stop id, an arrival and a departure time in seconds.
    type Call = (&'static str, Option<i32>, Option<i32>);

    /// Bus trips along four stops, each about 6 km from the next, and `S0` without
    /// coordinates.
    fn feed_with_trips(trips: &[(&str, &[Call])]) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        let route_id = feed.pool.intern("R1");
        for (stop_id, coords) in [
            ("S1", Some((40.0, -74.0))),
            ("S2", Some((40.05, -74.02))),
            ("S3", Some((40.1, -74.0))),
            ("S4", Some((40.15, -74.0))),
            ("S0", None),
        ] {
            feed.stops.rows.push(Stop {
                stop_id: feed.pool.intern(stop_id),
                stop_lat: coords.map(|(lat, _)| lat),
                stop_lon: coords.map(|(_, lon)| lon),
                ..Default::default()
            });
        }
        feed.routes.rows.push(Route {
            route_id,
            route_type: RouteType::Bus,
            ..Default::default()
        });
        for (trip_id, calls) in trips {
            let trip_id = feed.pool.intern(trip_id);
            feed.trips.rows.push(Trip {
                trip_id,
                route_id,
                ..Default::default()
            });
            for (sequence, (stop_id, arrival, departure)) in calls.iter().enumerate() {
                feed.stop_times.rows.push(StopTime {
                    trip_id,
                    stop_id: feed.pool.intern(stop_id),
                    stop_sequence: sequence as u32 + 1,
                    arrival_time: arrival.map(GtfsTime::from_seconds),
                    departure_time: departure.map(GtfsTime::from_seconds),
                    ..Default::default()
                });
            }
        }
        feed.rebuild_stop_times_index();
        feed
    }

    /// Trip, rows of the two stop times and distance in metres of each notice.
    fn notices_of(feed: &GtfsFeed, code: &str) -> Vec<(String, u64, u64, i64)> {
        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(feed, &mut notices);
        notices
            .iter()
            .filter(|notice| notice.code == code)
            .map(|notice| {
                let context = &notice.context;
                (
                    context["tripId"].as_str().unwrap().to_string(),
                    context["csvRowNumber1"].as_u64().unwrap(),
                    context["csvRowNumber2"].as_u64().unwrap(),
                    (context["distanceKm"].as_f64().unwrap() * 1000.0).round() as i64,
                )
            })
            .collect()
    }

    fn consecutive(calls: &[Call]) -> Vec<(u64, u64, i64)> {
        let feed = feed_with_trips(&[("T1", calls)]);
        notices_of(&feed, CODE_FAST_TRAVEL_CONSECUTIVE)
            .into_iter()
            .map(|(_, row1, row2, distance)| (row1, row2, distance))
            .collect()
    }

    fn far(calls: &[Call]) -> Vec<(u64, u64, i64)> {
        let feed = feed_with_trips(&[("T1", calls)]);
        notices_of(&feed, CODE_FAST_TRAVEL_FAR)
            .into_iter()
            .map(|(_, row1, row2, distance)| (row1, row2, distance))
            .collect()
    }

    // The expected notices of the tests below are what the canonical validator
    // reports for the same stops and times.

    #[test]
    fn compares_the_stops_around_blank_times() {
        // In a straight line from S1 to S3, not by way of S2.
        let calls = [
            ("S1", Some(0), Some(0)),
            ("S2", None, None),
            ("S3", Some(120), Some(120)),
        ];
        assert_eq!(consecutive(&calls), [(2, 4, 11_120)]);
        assert_eq!(far(&calls), [(2, 4, 11_629)]);
    }

    #[test]
    fn passes_over_a_stop_without_an_arrival_time() {
        let calls = [
            ("S1", Some(0), Some(0)),
            ("S2", None, Some(60)),
            ("S3", Some(120), Some(120)),
            ("S4", Some(150), Some(150)),
        ];
        assert_eq!(consecutive(&calls), [(2, 4, 11_120), (4, 5, 5_560)]);
    }

    #[test]
    fn compares_nothing_after_a_stop_without_a_departure_time() {
        let calls = [
            ("S1", Some(0), Some(0)),
            ("S2", Some(60), None),
            ("S3", Some(120), Some(120)),
            ("S4", Some(150), Some(150)),
        ];
        assert_eq!(consecutive(&calls), [(2, 3, 5_815)]);
        assert_eq!(far(&calls), [(2, 4, 11_629)]);
    }

    #[test]
    fn far_check_ends_at_a_stop_that_does_not_exist() {
        let calls = [
            ("S1", Some(0), Some(0)),
            ("gone", Some(60), Some(60)),
            ("S4", Some(120), Some(120)),
        ];
        assert_eq!(consecutive(&calls), [(2, 4, 16_679)]);
        assert_eq!(far(&calls), []);
    }

    #[test]
    fn far_distance_of_a_first_stop_without_coordinates_starts_at_zero() {
        let calls = [
            ("S0", Some(0), Some(0)),
            ("S1", Some(60), Some(60)),
            ("S2", Some(3600), Some(3600)),
        ];
        assert_eq!(consecutive(&calls), []);
        assert_eq!(far(&calls), [(2, 3, 8_652_115)]);
    }

    #[test]
    fn equal_trips_share_the_rows_of_the_first_one_between_consecutive_stops() {
        let calls: &[Call] = &[
            ("S1", Some(0), Some(0)),
            ("S2", Some(60), Some(60)),
            ("S4", Some(120), Some(120)),
        ];
        let feed = feed_with_trips(&[("T1", calls), ("T2", calls)]);
        let trip = |id: &str, row1, row2, distance| (id.to_string(), row1, row2, distance);
        assert_eq!(
            notices_of(&feed, CODE_FAST_TRAVEL_CONSECUTIVE),
            [
                trip("T1", 2, 3, 5_815),
                trip("T2", 2, 3, 5_815),
                trip("T1", 3, 4, 11_249),
                trip("T2", 3, 4, 11_249),
            ]
        );
        assert_eq!(
            notices_of(&feed, CODE_FAST_TRAVEL_FAR),
            [trip("T1", 3, 4, 11_249), trip("T2", 6, 7, 11_249)]
        );
    }

    #[test]
    fn the_first_of_two_stops_with_the_same_id_counts() {
        let calls: &[Call] = &[("S1", Some(0), Some(0)), ("S2", Some(60), Some(60))];
        let mut feed = feed_with_trips(&[("T1", calls)]);
        let elsewhere = Stop {
            stop_lat: Some(41.0),
            ..feed.stops.rows[1].clone()
        };
        feed.stops.rows.push(elsewhere);
        let found = notices_of(&feed, CODE_FAST_TRAVEL_CONSECUTIVE);
        assert_eq!(found, [("T1".to_string(), 2, 3, 5_815)]);
    }

    #[test]
    fn groups_follow_the_canonical_fingerprints() {
        let calls: Vec<[Call; 2]> = (1..9)
            .map(|i| [("S1", Some(i), Some(i)), ("S3", Some(i + 60), Some(i + 60))])
            .collect();
        let ids: Vec<String> = (1..9).map(|i| format!("T{i}")).collect();
        let trips: Vec<(&str, &[Call])> = ids
            .iter()
            .zip(&calls)
            .map(|(id, calls)| (id.as_str(), calls.as_slice()))
            .collect();
        let feed = feed_with_trips(&trips);
        let order: Vec<String> = notices_of(&feed, CODE_FAST_TRAVEL_CONSECUTIVE)
            .into_iter()
            .map(|(trip_id, ..)| trip_id)
            .collect();
        assert_eq!(order, ["T3", "T2", "T1", "T5", "T7", "T4", "T6", "T8"]);
    }

    #[test]
    fn fingerprint_matches_the_canonical_one() {
        let mut feed = feed_with_trips(&[("T1", &[("S1", None, Some(60))])]);
        // The length of an id counts UTF-16 code units, not bytes.
        feed.stop_times.rows[0].stop_id = feed.pool.intern("Sé");
        assert_eq!(
            StopTimeTravelSpeedValidator::trip_fingerprint(
                &feed.trips.rows[0],
                &[0],
                &feed,
                &EncodedIds::new(&feed),
            ),
            0xd1cc_4f33_bf94_ef8c
        );
    }

    #[test]
    fn detects_fast_travel_consecutive() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(0.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(0.1),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "route_type".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "departure_time".into(),
                "arrival_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    departure_time: Some(GtfsTime::from_seconds(0)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(120)), // 2 minutes, very fast
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_FAST_TRAVEL_CONSECUTIVE));
    }

    #[test]
    fn detects_fast_travel_far() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(0.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(0.05),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S3"),
                    stop_lat: Some(0.1),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4],
        }
        .into();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "route_type".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "departure_time".into(),
                "arrival_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    departure_time: Some(GtfsTime::from_seconds(0)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(300)),
                    departure_time: Some(GtfsTime::from_seconds(300)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S3"),
                    stop_sequence: 3,
                    arrival_time: Some(GtfsTime::from_seconds(200)), // < 266s is fast (> 150 kph) for 11.1km
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_FAST_TRAVEL_FAR));
    }

    #[test]
    fn flex_location_between_stops_preserves_last_fixed_coordinate() {
        let mut feed = GtfsFeed::default();
        let stop_1 = feed.pool.intern("S1");
        let stop_2 = feed.pool.intern("S2");
        feed.stops.rows = vec![
            Stop {
                stop_id: stop_1,
                stop_lat: Some(0.0),
                stop_lon: Some(0.0),
                ..Default::default()
            },
            Stop {
                stop_id: stop_2,
                stop_lat: Some(0.1),
                stop_lon: Some(0.0),
                ..Default::default()
            },
        ];
        feed.stop_times.rows = vec![
            StopTime {
                stop_id: stop_1,
                stop_sequence: 1,
                ..Default::default()
            },
            StopTime {
                location_id: Some(feed.pool.intern("FLEX")),
                stop_sequence: 2,
                ..Default::default()
            },
            StopTime {
                stop_id: stop_2,
                stop_sequence: 3,
                ..Default::default()
            },
        ];
        let stops_by_id = feed
            .stops
            .rows
            .iter()
            .map(|stop| (stop.stop_id, stop))
            .collect();
        let coords: Vec<_> = feed
            .stop_times
            .rows
            .iter()
            .map(|stop_time| stop_coords(stop_time, &stops_by_id))
            .collect();

        let distances = distances_between_stops(&coords);

        assert_eq!(distances[0], 0.0);
        assert!((distances[1] - 11.119).abs() < 0.01);
    }

    #[test]
    fn passes_normal_speed() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(0.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(0.1),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "route_type".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "departure_time".into(),
                "arrival_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    departure_time: Some(GtfsTime::from_seconds(0)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(600)), // 10 minutes, normal speed
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();

        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_when_stops_have_errors() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(0.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(0.1),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.routes = CsvTable {
            headers: vec!["route_id".into(), "route_type".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                route_type: RouteType::Bus,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "departure_time".into(),
                "arrival_time".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S1"),
                    stop_sequence: 1,
                    departure_time: Some(GtfsTime::from_seconds(0)),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_id: feed.pool.intern("S2"),
                    stop_sequence: 2,
                    arrival_time: Some(GtfsTime::from_seconds(120)),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.rebuild_stop_times_index();
        feed.table_statuses
            .insert(STOPS_FILE, TableStatus::ParseError);

        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}
