use super::by_pattern::java_places;
use super::in_order::check_in_order;
use super::s2_earth::{distance_meters, EARTH_RADIUS_METERS};
use crate::farm_hash::farm_hash_fingerprint_64;
use crate::java_order::{java_bucket, java_capacity, java_long_hash};
use crate::trip_patterns::TripRun;
use crate::{
    feed::STOPS_FILE, parallel, GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice,
    Validator,
};
use gtfs_guru_model::{GtfsTime, RouteType, Stop, StopTime, StringId};
use rustc_hash::{FxHashMap, FxHashSet};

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
        let trips = grouped_trips(feed);
        let violations = find_violations(feed, &trips);
        if violations.is_empty() {
            return;
        }
        let groups = groups_with_violations(feed, trips, &violations);

        let groups = allocate_samples(groups, crate::notice_group_limit());
        check_in_order(&groups, notices, |_, (group, room), notices| {
            group.push_notices(feed, *room, notices);
        });
    }
}

/// Assign each group its remaining sample budget before the parallel loop.
/// Otherwise every worker can build another full set of samples.
fn allocate_samples(groups: Vec<Group<'_>>, limit: Option<usize>) -> Vec<(Group<'_>, [usize; 2])> {
    let mut room = [limit.unwrap_or(usize::MAX); 2];
    groups
        .into_iter()
        .map(|group| {
            let own_room = room;
            for (room, total) in room.iter_mut().zip(group.totals()) {
                *room = room.saturating_sub(total);
            }
            (group, own_room)
        })
        .collect()
}

/// A trip that is in `trips.txt`, too. Those of a group follow each other when
/// they are sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct GroupedTrip {
    key: GroupKey,
    /// In `TripPatterns::trips`.
    position: u32,
}

/// The canonical validator groups trips by a fingerprint of their route, stops
/// and times. This is the same for trips with the same fingerprint, too, but
/// does not take reading every trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    route_id: StringId,
    /// The number in `TripPatterns::same_calls`.
    calls: u32,
    start: i32,
}

impl GroupKey {
    /// For the few trips that need it, the fingerprint itself.
    fn of_fingerprint(fingerprint: u64) -> Self {
        Self {
            route_id: StringId((fingerprint >> 32) as u32),
            calls: u32::MAX,
            start: fingerprint as u32 as i32,
        }
    }
}

fn grouped_trips(feed: &GtfsFeed) -> Vec<GroupedTrip> {
    let patterns = feed.stop_times.patterns();
    let positions: Vec<u32> = (0..patterns.trips().len() as u32).collect();
    let trips = parallel::map(&positions, |&position| {
        let run = &patterns.trips()[position as usize];
        let key = GroupKey {
            route_id: feed.trips.by_id(run.trip_id)?.route_id,
            calls: patterns.same_calls()[run.pattern as usize],
            start: run.start,
        };
        Some(GroupedTrip { key, position })
    });
    trips.into_iter().flatten().collect()
}

/// What is too fast in the trips with certain calls on routes with a certain
/// speed limit. Nothing else matters, so it is found out once for all of them.
type ViolationsByCalls = FxHashMap<(u32, u32), Violations>;

fn find_violations(feed: &GtfsFeed, trips: &[GroupedTrip]) -> ViolationsByCalls {
    let patterns = feed.stop_times.patterns();
    let places = Places::new(feed);

    // Most trips are slow enough for the strictest limit there is for their
    // calls. The others are checked for each of these limits.
    let mut strictest = vec![u32::MAX; patterns.pattern_count()];
    for GroupedTrip { key, .. } in trips {
        if let Some(limit) = speed_limit(feed, key.route_id) {
            let strictest = &mut strictest[key.calls as usize];
            *strictest = limit.min(*strictest);
        }
    }
    let calls: Vec<u32> = (0..)
        .zip(&strictest)
        .filter(|(_, limit)| **limit < u32::MAX)
        .map(|(calls, _)| calls)
        .collect();
    let may_be = patterns.map_some(&calls, |trip| {
        may_be_too_fast(trip.rows, &places, strictest[trip.pattern as usize])
    });
    let mut suspicious = vec![false; patterns.pattern_count()];
    for (calls, may_be) in calls.into_iter().zip(may_be) {
        suspicious[calls as usize] = may_be;
    }
    let to_check: FxHashSet<(u32, u32)> = trips
        .iter()
        .filter(|trip| suspicious[trip.key.calls as usize])
        .filter_map(|trip| Some((trip.key.calls, speed_limit(feed, trip.key.route_id)?)))
        .collect();
    let to_check: Vec<(u32, u32)> = to_check.into_iter().collect();
    let found = parallel::map(&to_check, |&(calls, limit)| {
        let mut buffer = Vec::new();
        let trip = patterns.read(&TripRun::of_pattern(calls), &mut buffer);
        Violations::find(trip.rows, &places, f64::from(limit))
    });
    let found = to_check.into_iter().zip(found);
    found.filter(|(_, found)| !found.is_empty()).collect()
}

/// Whole kilometres per hour, or `None` for a route that does not exist.
fn speed_limit(feed: &GtfsFeed, route_id: StringId) -> Option<u32> {
    Some(match feed.routes.by_id(route_id)?.route_type {
        RouteType::Tram => 100,
        RouteType::Rail => 500,
        RouteType::Subway | RouteType::Monorail | RouteType::Bus | RouteType::Trolleybus => 150,
        RouteType::Ferry => 80,
        RouteType::CableCar => 30,
        RouteType::Gondola | RouteType::Funicular => 50,
        RouteType::Extended(_) | RouteType::Unknown => 200,
    })
}

/// Trips with the same route, stops and times.
struct Group<'a> {
    /// In the order in which the canonical validator comes to them.
    trips: Vec<TripRun>,
    violations: &'a Violations,
}

/// The groups that have violations, in the order of the canonical validator.
fn groups_with_violations<'a>(
    feed: &GtfsFeed,
    mut trips: Vec<GroupedTrip>,
    violations: &'a ViolationsByCalls,
) -> Vec<Group<'a>> {
    let patterns = feed.stop_times.patterns();
    let calls_of = |position: u32| {
        let run = &patterns.trips()[position as usize];
        patterns.same_calls()[run.pattern as usize]
    };
    let mut has_violations = vec![false; patterns.pattern_count()];
    for (calls, _) in violations.keys() {
        has_violations[*calls as usize] = true;
    }

    take_blank_for_midnight(feed, &mut trips);
    parallel::sort_unstable(&mut trips);
    let mut group_count = 0;
    let candidates: Vec<&[GroupedTrip]> = trips
        .chunk_by(|a, b| a.key == b.key)
        .inspect(|_| group_count += 1)
        .filter(|group| {
            let mut calls = group.iter().map(|trip| calls_of(trip.position));
            calls.any(|calls| has_violations[calls as usize])
        })
        .collect();

    // The canonical validator goes over a Java `HashMap` with the fingerprints
    // as keys. Those in one bucket come in the order of their first trips.
    let capacity = java_capacity(group_count);
    let groups = parallel::map(&candidates, |group| {
        let positions: Vec<u32> = group.iter().map(|trip| trip.position).collect();
        let mut places = java_places(feed, patterns.trips(), &positions);
        places.sort_unstable();
        // The first trip decides for the whole group.
        let first = places[0];
        let route_id = route_of(feed, patterns.trips()[first.1 as usize].trip_id);
        let limit = speed_limit(feed, route_id)?;
        let violations = violations.get(&(calls_of(first.1), limit))?;
        let bucket = java_bucket(capacity, java_long_hash(fingerprint(feed, first.1)));
        let trips = places
            .iter()
            .map(|&(_, position)| patterns.trips()[position as usize])
            .collect();
        Some(((bucket, first), Group { trips, violations }))
    });
    let mut groups: Vec<_> = groups.into_iter().flatten().collect();
    groups.sort_unstable_by_key(|(place, _)| *place);
    groups.into_iter().map(|(_, group)| group).collect()
}

/// The canonical fingerprint takes a blank time for midnight. So if a trip has
/// a stop at midnight, there can be others with the same fingerprint that do
/// not have the same calls. They all get the fingerprint for a key.
fn take_blank_for_midnight(feed: &GtfsFeed, trips: &mut [GroupedTrip]) {
    let patterns = feed.stop_times.patterns();
    let times = patterns.map(|trip| {
        let times = || {
            let times = |row: &StopTime| [row.arrival_time, row.departure_time];
            trip.rows.iter().flat_map(times)
        };
        let earliest = times().flatten().map(|time| time.total_seconds()).min();
        (earliest, times().any(|time| time.is_none()))
    });
    let run = |trip: &GroupedTrip| &patterns.trips()[trip.position as usize];
    let has_midnight = |trip: &GroupedTrip| {
        let (earliest, _) = times[run(trip).pattern as usize];
        earliest.is_some_and(|earliest| earliest.wrapping_add(run(trip).start) <= 0)
    };
    let route_and_len = |trip: &GroupedTrip| (trip.key.route_id, patterns.len_of(run(trip)));

    let with_midnight = trips.iter().filter(|trip| has_midnight(trip));
    let with_midnight: FxHashSet<(StringId, usize)> = with_midnight.map(route_and_len).collect();
    if with_midnight.is_empty() {
        return;
    }
    let chosen: Vec<usize> = (0..trips.len())
        .filter(|&index| {
            let trip = &trips[index];
            let (_, has_blank) = times[run(trip).pattern as usize];
            (has_blank || has_midnight(trip)) && with_midnight.contains(&route_and_len(trip))
        })
        .collect();
    let fingerprints = parallel::map(&chosen, |&index| fingerprint(feed, trips[index].position));
    for (index, fingerprint) in chosen.into_iter().zip(fingerprints) {
        trips[index].key = GroupKey::of_fingerprint(fingerprint);
    }
}

/// The canonical fingerprint of the trip at a position in `TripPatterns::trips`.
fn fingerprint(feed: &GtfsFeed, position: u32) -> u64 {
    let patterns = feed.stop_times.patterns();
    let mut buffer = Vec::new();
    let trip = patterns.read(&patterns.trips()[position as usize], &mut buffer);
    let mut bytes = Vec::new();
    push_id(&mut bytes, feed, route_of(feed, trip.trip_id));
    bytes.extend_from_slice(&(trip.rows.len() as i32).to_le_bytes());
    for row in trip.rows {
        push_id(&mut bytes, feed, row.stop_id);
        for time in [row.arrival_time, row.departure_time] {
            let seconds = time.unwrap_or_default().total_seconds();
            bytes.extend_from_slice(&seconds.to_le_bytes());
        }
    }
    farm_hash_fingerprint_64(&bytes)
}

/// The length, then the UTF-16 code units, all little-endian.
fn push_id(bytes: &mut Vec<u8>, feed: &GtfsFeed, id: StringId) {
    feed.pool.with_resolved(id, |value| {
        let len = value.encode_utf16().count() as i32;
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
    });
}

fn route_of(feed: &GtfsFeed, trip_id: StringId) -> StringId {
    let trip = feed.trips.by_id(trip_id);
    trip.map_or(StringId(0), |trip| trip.route_id)
}

impl Group<'_> {
    /// How many notices of each of the two codes there are.
    fn totals(&self) -> [usize; 2] {
        let Violations { consecutive, far } = self.violations;
        [consecutive.len(), far.iter().len()].map(|count| count * self.trips.len())
    }

    /// Makes no more notices of a code than there is room for and only counts
    /// the others.
    fn push_notices(&self, feed: &GtfsFeed, room: [usize; 2], notices: &mut NoticeContainer) {
        let for_every_trip = |violation| self.trips.iter().map(move |trip| (violation, trip));
        let consecutive = self.violations.consecutive.iter().flat_map(for_every_trip);
        for (violation, trip) in consecutive.take(room[0]) {
            let notice = ValidationNotice::new(
                CODE_FAST_TRAVEL_CONSECUTIVE,
                NoticeSeverity::Warning,
                "fast travel between consecutive stops",
            );
            // As in the canonical validator, these show the stop times of the
            // first trip for every trip of the group.
            let shown = &self.trips[0];
            notices.push(with_context(notice, feed, trip, shown, violation));
        }
        let far = self.violations.far.iter().flat_map(for_every_trip);
        for (violation, trip) in far.take(room[1]) {
            let notice = ValidationNotice::new(
                CODE_FAST_TRAVEL_FAR,
                NoticeSeverity::Warning,
                "fast travel between far stops",
            );
            notices.push(with_context(notice, feed, trip, trip, violation));
        }
        let codes = [CODE_FAST_TRAVEL_CONSECUTIVE, CODE_FAST_TRAVEL_FAR];
        for ((code, total), room) in codes.into_iter().zip(self.totals()).zip(room) {
            let left = total.saturating_sub(room);
            notices.count_many_without_storing(code, NoticeSeverity::Warning, left);
        }
    }
}

/// `shown` is the trip whose stop times the notice has.
fn with_context(
    mut notice: ValidationNotice,
    feed: &GtfsFeed,
    trip: &TripRun,
    shown: &TripRun,
    violation: &SpeedViolation,
) -> ValidationNotice {
    let patterns = feed.stop_times.patterns();
    let [stop_time1, stop_time2] =
        [violation.start_idx, violation.end_idx].map(|index| patterns.row(shown, index));
    let stop_name = |stop_id| {
        let stop = feed.stops.by_id(stop_id);
        stop.and_then(|stop| stop.stop_name.as_deref())
            .unwrap_or("")
    };
    let trip_row = feed.trips.position(trip.trip_id).unwrap_or_default();
    notice.insert_context_field("tripCsvRowNumber", feed.trips.row_number(trip_row));
    notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
    let route_id = feed.trips.rows[trip_row].route_id;
    notice.insert_context_field("routeId", feed.pool.resolve(route_id).as_str());
    notice.insert_context_field("speedKph", violation.speed_kph);
    notice.insert_context_field("distanceKm", violation.distance_km);
    let row_number1 = patterns.row_number(shown, violation.start_idx);
    notice.insert_context_field("csvRowNumber1", row_number1);
    notice.insert_context_field("stopSequence1", stop_time1.stop_sequence);
    notice.insert_context_field("stopId1", feed.pool.resolve(stop_time1.stop_id).as_str());
    notice.insert_context_field("stopName1", stop_name(stop_time1.stop_id));
    // Blank here only for a trip that shares a fingerprint with one that has
    // midnight in this place.
    notice.insert_context_field(
        "departureTime1",
        stop_time1.departure_time.unwrap_or_default(),
    );
    let row_number2 = patterns.row_number(shown, violation.end_idx);
    notice.insert_context_field("csvRowNumber2", row_number2);
    notice.insert_context_field("stopSequence2", stop_time2.stop_sequence);
    notice.insert_context_field("stopId2", feed.pool.resolve(stop_time2.stop_id).as_str());
    notice.insert_context_field("stopName2", stop_name(stop_time2.stop_id));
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
    notice
}

/// Where the stops are.
struct Places<'a> {
    feed: &'a GtfsFeed,
    by_stop_row: Vec<Option<Place>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    lat: f64,
    lon: f64,
    /// Cosine of the latitude, without the sign.
    cos: f64,
}

impl Place {
    fn new((lat, lon): (f64, f64)) -> Self {
        let cos = lat.to_radians().cos().abs();
        Self { lat, lon, cos }
    }

    fn coords(self) -> (f64, f64) {
        (self.lat, self.lon)
    }

    /// Radians between two places for going along a meridian and then along a
    /// parallel, which is never shorter than the great circle.
    fn detour_to(self, other: Self) -> f64 {
        let across = (other.lon - self.lon).abs() * other.cos.min(self.cos);
        ((other.lat - self.lat).abs() + across).to_radians()
    }
}

impl<'a> Places<'a> {
    fn new(feed: &'a GtfsFeed) -> Self {
        let place = |stop: &Stop| stop_coords(feed, stop).map(Place::new);
        Self {
            feed,
            by_stop_row: feed.stops.rows.iter().map(place).collect(),
        }
    }

    fn of(&self, stop_id: StringId) -> Option<Place> {
        self.by_stop_row[self.feed.stops.position(stop_id)?]
    }

    fn has_stop(&self, stop_id: StringId) -> bool {
        self.feed.stops.position(stop_id).is_some()
    }

    /// Whether the stop exists and does not have impossible coordinates.
    fn has_valid_stop(&self, stop_id: StringId) -> bool {
        let stop = self.feed.stops.by_id(stop_id);
        stop.is_some_and(|stop| !stop_has_invalid_coords(stop))
    }
}

/// The coordinates of a stop, or else of its station, or else of the parent of
/// that.
fn stop_coords(feed: &GtfsFeed, stop: &Stop) -> Option<(f64, f64)> {
    let parent = |stop: &&Stop| feed.stops.by_id(stop.parent_station?);
    std::iter::successors(Some(stop), parent)
        .take(3)
        .find_map(|stop| stop.stop_lat.zip(stop.stop_lon))
}

fn stop_has_invalid_coords(stop: &Stop) -> bool {
    let (Some(lat), Some(lon)) = (stop.stop_lat, stop.stop_lon) else {
        return false;
    };
    !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon)
}

/// Whether a trip could be too fast between two of its stops. That takes one
/// look at every stop, not at every pair, and is never false for a trip that
/// [`Violations::find`] finds something in.
fn may_be_too_fast(rows: &[StopTime], places: &Places, max_speed_kph: u32) -> bool {
    // `time_between_stops` adds a minute if both times are full minutes.
    let is_full_minute = |time: Option<GtfsTime>| {
        time.is_none_or(|time| time.total_seconds() % SECONDS_PER_MINUTE == 0)
    };
    let mut all_times = rows
        .iter()
        .flat_map(|row| [row.arrival_time, row.departure_time]);
    let added = if all_times.all(is_full_minute) {
        f64::from(SECONDS_PER_MINUTE)
    } else {
        0.0
    };
    // Rounding must not hide a trip that is at the very limit.
    let tolerance = 1e-3 + 1e-6 * rows.len() as f64;
    let seconds_per_radian =
        EARTH_RADIUS_METERS / 1000.0 / f64::from(max_speed_kph) * SECONDS_PER_HOUR * (1.0 + 1e-7);

    // When it could be at the stop if it had left all stops before on time and
    // kept to the speed limit.
    let mut earliest_arrival = f64::NEG_INFINITY;
    // Where `distances_between_stops` starts.
    let mut place = Place::new((0.0, 0.0));
    for row in rows {
        if let Some(next) = places.of(row.stop_id) {
            let seconds = place.detour_to(next) * seconds_per_radian;
            if !seconds.is_finite() {
                return true;
            }
            earliest_arrival += seconds;
            place = next;
        }
        if let Some(arrival) = row.arrival_time {
            let arrival = f64::from(arrival.total_seconds());
            if earliest_arrival > arrival + added - tolerance {
                return true;
            }
        }
        if let Some(departure) = row.departure_time {
            earliest_arrival = earliest_arrival.max(f64::from(departure.total_seconds()));
        }
    }
    false
}

#[derive(Debug, Default)]
struct Violations {
    consecutive: Vec<SpeedViolation>,
    far: Option<SpeedViolation>,
}

impl Violations {
    fn find(rows: &[StopTime], places: &Places, max_speed_kph: f64) -> Self {
        let coords: Vec<Option<(f64, f64)>> = rows
            .iter()
            .map(|row| places.of(row.stop_id).map(Place::coords))
            .collect();
        let distances_km = distances_between_stops(&coords);
        // There is no notice about a stop that does not exist or has impossible
        // coordinates.
        let has_notice = |violation: &SpeedViolation| {
            let ends = [violation.start_idx, violation.end_idx];
            ends.iter()
                .all(|&index| places.has_valid_stop(rows[index].stop_id))
        };
        let mut consecutive = consecutive_violations(rows, &coords, &distances_km, max_speed_kph);
        consecutive.retain(has_notice);
        let far = far_violation(rows, &distances_km, max_speed_kph, places);
        Self {
            consecutive,
            far: far.filter(has_notice),
        }
    }

    fn is_empty(&self) -> bool {
        self.consecutive.is_empty() && self.far.is_none()
    }
}

#[derive(Debug)]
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
    stop_times: &[StopTime],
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
    stop_times: &[StopTime],
    distances_km: &[f64],
    max_speed_kph: f64,
    places: &Places,
) -> Option<SpeedViolation> {
    // The check ends at a stop that stops.txt does not have.
    let stop_exists = |index: usize| places.has_stop(stop_times[index].stop_id);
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

fn distance_km(from: (f64, f64), to: (f64, f64)) -> f64 {
    distance_meters(from.0, from.1, to.0, to.1) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java_order::{java_hashmap_iteration_order, java_string_hash};
    use crate::trip_patterns::tests::Random;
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
    fn only_full_minutes_allow_extra_travel_time() {
        // About 5.56 km takes more than 120 seconds and less than 180.
        let calls = |start| {
            [
                ("S3", Some(start), Some(start)),
                ("S4", Some(start + 120), Some(start + 120)),
            ]
        };
        assert!(consecutive(&calls(60)).is_empty());
        assert_eq!(consecutive(&calls(61)).len(), 1);
    }

    #[test]
    fn invalid_endpoints_are_excluded_from_both_checks() {
        let calls = [("S1", Some(0), Some(0)), ("S2", Some(1), Some(1))];
        let mut feed = feed_with_trips(&[("T", &calls)]);
        feed.stops.rows[1].stop_lat = Some(120.0);
        assert!(notices_of(&feed, CODE_FAST_TRAVEL_CONSECUTIVE).is_empty());
        assert!(notices_of(&feed, CODE_FAST_TRAVEL_FAR).is_empty());
    }

    #[test]
    fn invalid_intermediate_latitudes_do_not_shorten_the_detour() {
        // The far check sums segments even at an invalid intermediate stop.
        let a = Place::new((89.0, 0.0));
        let b = Place::new((120.0, 90.0));
        assert!(
            a.detour_to(b) * EARTH_RADIUS_METERS >= 1000.0 * distance_km(a.coords(), b.coords())
        );
    }

    #[test]
    fn groups_share_one_sample_budget_per_code() {
        let calls = [("S1", Some(0), Some(0)), ("S2", Some(1), Some(1))];
        let feed = feed_with_trips(&[("T", &calls)]);
        let trips = feed.stop_times.patterns().trips();
        let mut buffer = Vec::new();
        let rows = feed.stop_times.patterns().read(&trips[0], &mut buffer);
        let violations = Violations::find(rows.rows, &Places::new(&feed), 150.0);
        let groups = (0..3)
            .map(|_| Group {
                trips: trips.to_vec(),
                violations: &violations,
            })
            .collect();
        let rooms: Vec<_> = allocate_samples(groups, Some(1))
            .into_iter()
            .map(|(_, room)| room)
            .collect();
        assert_eq!(rooms, [[1, 1], [0, 1], [0, 1]]);
    }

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
        assert_eq!(fingerprint(&feed, 0), 0xd1cc_4f33_bf94_ef8c);
    }

    /// A feed whose trips have few different stops and times, so that many are
    /// equal or nearly so.
    fn random_feed(random: &mut Random) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        let pool = feed.pool.clone();
        let id = |prefix: &str, number: usize| match number {
            0 => StringId(0),
            _ => pool.intern(&format!("{prefix}{number}")),
        };
        for number in 1..=9 {
            // About 1 to 50 km apart, or not on the globe at all.
            let step = [0.01, 0.1, 0.5][random.below(3)];
            let degrees = |random: &mut Random| match random.below(40) {
                0 => None,
                1 => Some(f64::NAN),
                2 => Some(f64::INFINITY),
                3 => Some(200.0),
                _ => Some(step * random.below(9) as f64),
            };
            feed.stops.rows.push(Stop {
                // Some ids are there twice, others are missing.
                stop_id: id("S", 1 + random.below(number)),
                stop_lat: degrees(random),
                stop_lon: degrees(random),
                parent_station: Some(id("S", random.below(9))),
                ..Default::default()
            });
        }
        for number in 1..=3 {
            feed.routes.rows.push(Route {
                route_id: id("R", 1 + random.below(number)),
                route_type: [
                    RouteType::Bus,
                    RouteType::Rail,
                    RouteType::CableCar,
                    RouteType::Unknown,
                ][random.below(4)],
                ..Default::default()
            });
        }

        let calls: Vec<Vec<(StringId, [i32; 2])>> = (0..4)
            .map(|_| {
                let unit = [1, 60][random.below(2)];
                let mut time = 0;
                let calls = 0..1 + random.below(6);
                calls
                    .map(|_| {
                        let stop_id = id("S", random.below(9));
                        time += unit * random.below(1200 / unit as usize) as i32;
                        (stop_id, [time, time + unit * random.below(3) as i32])
                    })
                    .collect()
            })
            .collect();
        for number in 1..=40 {
            let trip_id = id("T", number);
            if random.below(9) > 0 {
                feed.trips.rows.push(Trip {
                    trip_id,
                    route_id: id("R", random.below(4)),
                    ..Default::default()
                });
            }
            let start = [0, 0, 3600, 3601][random.below(4)];
            let blank_at_midnight = random.below(2) == 0;
            for (index, (stop_id, times)) in calls[random.below(4)].iter().enumerate() {
                let time = |seconds: i32, random: &mut Random| {
                    let is_blank =
                        random.below(12) == 0 || (blank_at_midnight && start + seconds == 0);
                    (!is_blank).then(|| GtfsTime::from_seconds(start + seconds))
                };
                feed.stop_times.rows.push(StopTime {
                    trip_id,
                    stop_id: *stop_id,
                    stop_sequence: index as u32,
                    arrival_time: time(times[0], random),
                    departure_time: time(times[1], random),
                    ..Default::default()
                });
            }
        }
        feed
    }

    /// The notices from going over all trips one by one.
    fn found_trip_by_trip(feed: &GtfsFeed) -> NoticeContainer {
        let patterns = feed.stop_times.patterns();
        let places = Places::new(feed);
        let positions: Vec<u32> = (0..patterns.trips().len() as u32).collect();
        let mut groups: Vec<(u64, Vec<TripRun>)> = Vec::new();
        for position in java_hashmap_iteration_order(&positions, |position| {
            let trip_id = patterns.trips()[*position as usize].trip_id;
            feed.pool.with_resolved(trip_id, java_string_hash)
        }) {
            let trip = patterns.trips()[position as usize];
            if feed.trips.by_id(trip.trip_id).is_some() {
                let own = fingerprint(feed, position);
                match groups.iter_mut().find(|(other, _)| *other == own) {
                    Some((_, trips)) => trips.push(trip),
                    None => groups.push((own, vec![trip])),
                }
            }
        }
        let numbers: Vec<usize> = (0..groups.len()).collect();
        let mut notices = NoticeContainer::new();
        for number in
            java_hashmap_iteration_order(&numbers, |&number| java_long_hash(groups[number].0))
        {
            let trips = &groups[number].1;
            let route_id = route_of(feed, trips[0].trip_id);
            if let Some(limit) = speed_limit(feed, route_id) {
                let mut buffer = Vec::new();
                let rows = patterns.read(&trips[0], &mut buffer).rows;
                let violations = &Violations::find(rows, &places, f64::from(limit));
                let trips = trips.clone();
                Group { trips, violations }.push_notices(feed, [usize::MAX; 2], &mut notices);
            }
        }
        notices
    }

    #[test]
    fn distinct_trips_give_the_notices_of_all_trips() {
        let mut random = Random::new();
        let mut totals = [0; 2];
        for round in 0..1500 {
            let feed = random_feed(&mut random);
            let limit = [None, Some(0), Some(1), Some(7)][round % 4];
            let _limit = crate::set_notice_group_limit(limit);
            let expected = found_trip_by_trip(&feed);
            let mut notices = NoticeContainer::new();
            StopTimeTravelSpeedValidator.validate(&feed, &mut notices);
            // The numbers are the same to the last bit, but NaN is not NaN.
            assert_eq!(
                format!("{:?}", notices.iter().collect::<Vec<_>>()),
                format!("{:?}", expected.iter().collect::<Vec<_>>())
            );
            for (total, code) in totals
                .iter_mut()
                .zip([CODE_FAST_TRAVEL_CONSECUTIVE, CODE_FAST_TRAVEL_FAR])
            {
                let count = notices.group_total(code, NoticeSeverity::Warning);
                assert_eq!(count, expected.group_total(code, NoticeSeverity::Warning));
                *total += count;
            }
        }
        assert!(totals.iter().all(|&total| total > 1000), "{totals:?}");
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
        let places = Places::new(&feed);
        let coords: Vec<_> = feed
            .stop_times
            .rows
            .iter()
            .map(|stop_time| places.of(stop_time.stop_id).map(Place::coords))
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
        feed.table_statuses
            .insert(STOPS_FILE, TableStatus::ParseError);

        let mut notices = NoticeContainer::new();
        StopTimeTravelSpeedValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}
