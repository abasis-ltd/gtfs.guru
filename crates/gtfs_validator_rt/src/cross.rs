use std::collections::{HashMap, HashSet};

use chrono::{Datelike, NaiveDate, Weekday};
use gtfs_guru_core::feed::{
    AGENCY_FILE, CALENDAR_DATES_FILE, CALENDAR_FILE, FREQUENCIES_FILE, ROUTES_FILE, STOPS_FILE,
    STOP_TIMES_FILE, TRIPS_FILE,
};
use gtfs_guru_core::{GtfsFeed, NoticeContainer};
use gtfs_guru_model::{
    Calendar, DirectionId, ExceptionType, GtfsDate, GtfsTime, LocationType, Route,
    ServiceAvailability, Stop, StopTime, StringId, Trip,
};
use gtfs_guru_report::RealtimeDetourSummary;

use crate::proto::{
    trip_descriptor::ScheduleRelationship, EntitySelector, FeedMessage, TripDescriptor,
};
use crate::rules::{nonempty, parse_date, parse_time, Checks, Location, Rule, Scope};
use crate::vehicle_geometry::VehicleGeometry;
use crate::RtFeed;

const REFERENCE_TABLES: &[&str] = &[
    AGENCY_FILE,
    CALENDAR_DATES_FILE,
    CALENDAR_FILE,
    FREQUENCIES_FILE,
    ROUTES_FILE,
    STOPS_FILE,
    STOP_TIMES_FILE,
    TRIPS_FILE,
];

pub(crate) fn has_unusable_tables(feed: &GtfsFeed) -> bool {
    REFERENCE_TABLES
        .iter()
        .any(|file| feed.table_has_errors(file))
        || (feed.calendar.is_none() && feed.calendar_dates.is_none())
}

pub(crate) struct Schedule<'a> {
    feed: &'a GtfsFeed,
    trips: HashMap<StringId, &'a Trip>,
    stops: HashMap<StringId, &'a Stop>,
    routes: HashMap<StringId, &'a Route>,
    agencies: HashSet<StringId>,
    frequency_trips: HashSet<StringId>,
    calendars: HashMap<StringId, &'a Calendar>,
    exceptions: HashMap<(StringId, GtfsDate), ExceptionType>,
}

impl<'a> Schedule<'a> {
    pub(crate) fn new(feed: &'a GtfsFeed) -> Self {
        Self {
            feed,
            trips: feed
                .trips
                .rows
                .iter()
                .map(|trip| (trip.trip_id, trip))
                .collect(),
            stops: feed
                .stops
                .rows
                .iter()
                .map(|stop| (stop.stop_id, stop))
                .collect(),
            routes: feed
                .routes
                .rows
                .iter()
                .map(|route| (route.route_id, route))
                .collect(),
            agencies: feed
                .agency
                .rows
                .iter()
                .filter_map(|agency| agency.agency_id)
                .collect(),
            frequency_trips: feed
                .frequencies
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| row.trip_id)
                .collect(),
            calendars: feed
                .calendar
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.service_id, row))
                .collect(),
            exceptions: feed
                .calendar_dates
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| ((row.service_id, row.date), row.exception_type))
                .collect(),
        }
    }

    fn id(&self, id: &str) -> Option<StringId> {
        self.feed.pool.lookup(id)
    }

    fn trip(&self, id: &str) -> Option<&'a Trip> {
        self.id(id).and_then(|id| self.trips.get(&id).copied())
    }

    fn stop(&self, id: &str) -> Option<&'a Stop> {
        self.id(id).and_then(|id| self.stops.get(&id).copied())
    }

    /// The stop time, without its trip_id.
    fn stop_at_sequence(&self, trip: StringId, sequence: u32) -> Option<StopTime> {
        let patterns = self.feed.stop_times.patterns();
        let mut rows = Vec::new();
        let trip = patterns.read(patterns.trip(trip)?, &mut rows);
        let index = trip
            .rows
            .binary_search_by_key(&sequence, |stop| stop.stop_sequence)
            .ok()?;
        Some(trip.rows[index].clone())
    }

    /// The time the trip starts at by its first stop.
    fn scheduled_start(&self, trip: StringId) -> Option<GtfsTime> {
        let patterns = self.feed.stop_times.patterns();
        let first = patterns.row(patterns.trip(trip)?, 0);
        first.arrival_time.or(first.departure_time)
    }

    fn service_active(&self, service: StringId, date: GtfsDate) -> Option<bool> {
        if self.feed.table_has_errors(CALENDAR_FILE)
            || self.feed.table_has_errors(CALENDAR_DATES_FILE)
            || (self.feed.calendar.is_none() && self.feed.calendar_dates.is_none())
        {
            return None;
        }
        match self.exceptions.get(&(service, date)) {
            Some(ExceptionType::Added) => return Some(true),
            Some(ExceptionType::Removed) => return Some(false),
            _ => (),
        }
        let Some(calendar) = self.calendars.get(&service) else {
            return Some(false);
        };
        let weekday =
            NaiveDate::from_ymd_opt(date.year(), date.month().into(), date.day().into())?.weekday();
        let available = match weekday {
            Weekday::Mon => calendar.monday,
            Weekday::Tue => calendar.tuesday,
            Weekday::Wed => calendar.wednesday,
            Weekday::Thu => calendar.thursday,
            Weekday::Fri => calendar.friday,
            Weekday::Sat => calendar.saturday,
            Weekday::Sun => calendar.sunday,
        };
        Some(
            (calendar.start_date..=calendar.end_date).contains(&date)
                && available == ServiceAvailability::Available,
        )
    }

    fn check_descriptor(
        &self,
        descriptor: &'a TripDescriptor,
        location: Location<'a>,
        from_vehicle: bool,
        checks: &mut Checks<'_>,
    ) -> Option<&'a Trip> {
        let route = nonempty(descriptor.route_id.as_deref());
        if let Some(route) = route {
            if !self.feed.table_has_errors(ROUTES_FILE)
                && !self
                    .id(route)
                    .is_some_and(|id| self.routes.contains_key(&id))
            {
                checks.flag(Rule::UnknownRoute, "trip.route_id", location);
            }
        }
        let relationship = descriptor.schedule_relationship();
        if matches!(
            relationship,
            ScheduleRelationship::New | ScheduleRelationship::Added
        ) || (from_vehicle && relationship == ScheduleRelationship::Duplicated)
            || self.feed.table_has_errors(TRIPS_FILE)
        {
            return None;
        }
        let trip_id = nonempty(descriptor.trip_id.as_deref())?;
        let Some(trip) = self.trip(trip_id) else {
            checks.flag(Rule::UnknownTrip, "trip.trip_id", location);
            return None;
        };
        if route.is_some_and(|route| self.id(route) != Some(trip.route_id)) {
            checks.flag(Rule::TripRoute, "trip.route_id", location);
        }
        let direction = match trip.direction_id {
            Some(DirectionId::Direction0) => Some(0),
            Some(DirectionId::Direction1) => Some(1),
            _ => None,
        };
        if direction
            .zip(descriptor.direction_id)
            .is_some_and(|(schedule, realtime)| schedule != realtime)
        {
            checks.emit(
                Rule::Direction,
                "trip.direction_id",
                location,
                descriptor
                    .direction_id
                    .map(|direction| direction.to_string())
                    .as_deref(),
                None,
            );
        }
        if relationship != ScheduleRelationship::Duplicated {
            if let Some(date) = descriptor.start_date.as_deref().and_then(parse_date) {
                if self.service_active(trip.service_id, date) == Some(false) {
                    checks.emit(
                        Rule::InactiveService,
                        "trip.start_date",
                        location,
                        descriptor.start_date.as_deref(),
                        None,
                    );
                }
            }
        }
        if matches!(
            relationship,
            ScheduleRelationship::Scheduled | ScheduleRelationship::Unscheduled
        ) {
            if self.frequency_trips.contains(&trip.trip_id) {
                if nonempty(descriptor.start_time.as_deref()).is_none() {
                    checks.flag(Rule::FrequencyStart, "trip.start_time", location);
                }
            } else if !self.feed.table_has_errors(FREQUENCIES_FILE)
                && !self.feed.table_has_errors(STOP_TIMES_FILE)
            {
                let scheduled = self.scheduled_start(trip.trip_id);
                let realtime = descriptor.start_time.as_deref().and_then(parse_time);
                if scheduled
                    .zip(realtime)
                    .is_some_and(|(scheduled, realtime)| scheduled != realtime)
                {
                    checks.emit(
                        Rule::ScheduledStart,
                        "trip.start_time",
                        location,
                        descriptor.start_time.as_deref(),
                        None,
                    );
                }
            }
        }
        Some(trip)
    }

    fn check_stop(
        &self,
        trip: Option<&Trip>,
        location: Location<'_>,
        assigned: Option<&str>,
        checks: &mut Checks<'_>,
    ) {
        if !self.feed.table_has_errors(STOPS_FILE) {
            if let Some(stop_id) = assigned.or(nonempty(location.stop)) {
                let location = Location {
                    stop: Some(stop_id),
                    path_field: assigned.map(|_| "stop_time_properties.assigned_stop_id"),
                    ..location
                };
                match self.stop(stop_id) {
                    None => checks.flag(Rule::UnknownStop, "stop_id", location),
                    Some(stop)
                        if stop
                            .location_type
                            .is_some_and(|kind| kind != LocationType::StopOrPlatform) =>
                    {
                        checks.flag(Rule::StopType, "stop_id", location);
                    }
                    Some(_) => (),
                }
            }
        }
        if self.feed.table_has_errors(STOP_TIMES_FILE) {
            return;
        }
        if let Some((trip, sequence)) = trip.zip(location.sequence) {
            let Some(scheduled) = self.stop_at_sequence(trip.trip_id, sequence) else {
                checks.flag(Rule::UnknownSequence, "stop_sequence", location);
                return;
            };
            if let Some(stop_id) = nonempty(location.stop) {
                let matches_stop = match assigned {
                    Some(assigned) => stop_id == assigned,
                    None => self.id(stop_id) == Some(scheduled.stop_id),
                };
                if !matches_stop {
                    checks.flag(Rule::StopSequenceMismatch, "stop_id", location);
                }
            }
        }
    }

    fn check_alert<'b>(
        &self,
        selector: &'b EntitySelector,
        location: Location<'b>,
        checks: &mut Checks<'_>,
    ) {
        let trip_id = selector
            .trip
            .as_ref()
            .and_then(|trip| trip.trip_id.as_deref());
        let trip_route = selector
            .trip
            .as_ref()
            .and_then(|trip| trip.route_id.as_deref());
        let location = Location {
            trip: trip_id,
            route: selector.route_id.as_deref().or(trip_route),
            stop: selector.stop_id.as_deref(),
            ..location
        };
        for (field, table, id, exists) in [
            (
                "alert.informed_entity.agency_id",
                AGENCY_FILE,
                selector.agency_id.as_deref(),
                selector
                    .agency_id
                    .as_deref()
                    .and_then(|id| self.id(id))
                    .is_some_and(|id| self.agencies.contains(&id)),
            ),
            (
                "alert.informed_entity.route_id",
                ROUTES_FILE,
                selector.route_id.as_deref(),
                selector
                    .route_id
                    .as_deref()
                    .and_then(|id| self.id(id))
                    .is_some_and(|id| self.routes.contains_key(&id)),
            ),
            (
                "alert.informed_entity.trip.route_id",
                ROUTES_FILE,
                trip_route,
                trip_route
                    .and_then(|id| self.id(id))
                    .is_some_and(|id| self.routes.contains_key(&id)),
            ),
            (
                "alert.informed_entity.trip.trip_id",
                TRIPS_FILE,
                trip_id,
                trip_id.and_then(|id| self.trip(id)).is_some(),
            ),
            (
                "alert.informed_entity.stop_id",
                STOPS_FILE,
                selector.stop_id.as_deref(),
                selector
                    .stop_id
                    .as_deref()
                    .and_then(|id| self.stop(id))
                    .is_some(),
            ),
        ] {
            if id.is_some() && !exists && !self.feed.table_has_errors(table) {
                checks.emit(Rule::AlertReference, field, location, id, None);
            }
        }
    }
}

pub(crate) fn check(
    schedule: &Schedule<'_>,
    rt: &RtFeed,
    companion_alerts: Option<&FeedMessage>,
    notices: &mut NoticeContainer,
) -> Vec<RealtimeDetourSummary> {
    let mut checks = Checks { rt, notices };
    let feed = schedule.feed;
    let mut vehicle_geometry = None;
    for (index, entity) in rt.message.entity.iter().enumerate() {
        let location = Location::for_entity(index, entity);
        if let Some(update) = &entity.trip_update {
            let location = Location {
                scope: Scope::TripUpdate,
                ..location.for_trip(&update.trip)
            };
            let trip = schedule.check_descriptor(&update.trip, location, false, &mut checks);
            let trip = trip.filter(|_| {
                update.trip.schedule_relationship() != ScheduleRelationship::Replacement
            });
            for (index, stop) in update.stop_time_update.iter().enumerate() {
                let assigned = stop
                    .stop_time_properties
                    .as_ref()
                    .and_then(|properties| nonempty(properties.assigned_stop_id.as_deref()));
                schedule.check_stop(trip, location.for_stop(index, stop), assigned, &mut checks);
            }
        }
        if let Some(vehicle) = &entity.vehicle {
            let mut location = Location {
                scope: Scope::Vehicle,
                stop: vehicle.stop_id.as_deref(),
                sequence: vehicle.current_stop_sequence,
                vehicle: vehicle
                    .vehicle
                    .as_ref()
                    .and_then(|vehicle| vehicle.id.as_deref()),
                ..location
            };
            let trip = vehicle.trip.as_ref().and_then(|trip| {
                location = location.for_trip(trip);
                schedule
                    .check_descriptor(trip, location, true, &mut checks)
                    .filter(|_| trip.schedule_relationship() != ScheduleRelationship::Replacement)
            });
            schedule.check_stop(trip, location, None, &mut checks);
            if vehicle.position.is_some() {
                let route = trip.and_then(|trip| schedule.routes.get(&trip.route_id).copied());
                let scheduled_stop = if nonempty(location.stop).is_none()
                    && !feed.table_has_errors(STOP_TIMES_FILE)
                {
                    trip.zip(location.sequence)
                        .and_then(|(trip, sequence)| {
                            schedule.stop_at_sequence(trip.trip_id, sequence)
                        })
                        .map(|stop| feed.pool.resolve(stop.stop_id))
                } else {
                    None
                };
                let location = Location {
                    stop: nonempty(location.stop).or(scheduled_stop.as_deref()),
                    ..location
                };
                vehicle_geometry
                    .get_or_insert_with(|| VehicleGeometry::new(feed, rt, companion_alerts))
                    .check_position(vehicle, trip, route, location, &mut checks);
            }
        }
        if let Some(alert) = &entity.alert {
            for (index, selector) in alert.informed_entity.iter().enumerate() {
                let location = Location {
                    scope: Scope::AlertSelector(index),
                    ..location
                };
                schedule.check_alert(selector, location, &mut checks);
            }
        }
    }
    vehicle_geometry.map_or_else(Vec::new, VehicleGeometry::into_detour_summaries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtfs_guru_core::{trip_patterns::StopTimes, CsvTable};

    #[test]
    fn stops_are_looked_up_in_the_packed_table() {
        let stop = |trip_id, stop_sequence, minutes: Option<i32>| StopTime {
            trip_id: StringId(trip_id),
            stop_id: StringId(10 + stop_sequence),
            stop_sequence,
            departure_time: minutes.map(|minutes| GtfsTime::from_seconds(60 * minutes)),
            ..Default::default()
        };
        let feed = GtfsFeed {
            stop_times: StopTimes::pack(CsvTable {
                rows: vec![
                    stop(1, 4, Some(70)),
                    stop(1, 2, Some(60)),
                    stop(2, 2, Some(90)),
                    stop(2, 4, Some(100)),
                    stop(3, 1, None),
                    stop(3, 3, Some(50)),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let schedule = Schedule::new(&feed);

        let minutes = |trip| Some(schedule.scheduled_start(StringId(trip))?.total_seconds() / 60);
        assert_eq!([1, 2, 3, 4].map(minutes), [Some(60), Some(90), None, None]);
        let stop_id = |trip, at| Some(schedule.stop_at_sequence(StringId(trip), at)?.stop_id.0);
        assert_eq!(
            [2, 3, 4].map(|at| stop_id(1, at)),
            [Some(12), None, Some(14)]
        );
        assert_eq!([1, 3].map(|at| stop_id(3, at)), [Some(11), Some(13)]);
        assert_eq!(stop_id(4, 1), None);
        assert!(!feed.stop_times.is_written_out());
    }
}
