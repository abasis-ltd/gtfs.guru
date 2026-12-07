use std::collections::{BTreeMap, HashSet};

use gtfs_guru_core::notice_schema::{
    FieldSchema, FieldTypeSchema, NoticeSchema, NoticeSchemaSeverity, ReferencesSchema,
    UrlReference,
};
use gtfs_guru_core::{NoticeContainer, NoticeSeverity, ValidationNotice};
use gtfs_guru_model::{GtfsDate, GtfsTime};

use crate::proto::{
    feed_header::Incrementality,
    trip_descriptor::ScheduleRelationship as TripRelationship,
    trip_update::{
        stop_time_update::ScheduleRelationship as StopRelationship, StopTimeEvent, StopTimeUpdate,
    },
    FeedEntity, TripDescriptor, TripUpdate, VehicleDescriptor,
};
use crate::RtFeed;

const SPEC: &str = "https://gtfs.org/documentation/realtime/reference/";
const CANONICAL_RULES: &str =
    "https://github.com/MobilityData/gtfs-realtime-validator/blob/master/RULES.md";
pub(crate) const MAX_POSIX_SECONDS: u64 = 253_402_300_799; // 9999-12-31 UTC.
const MAX_CLOCK_SKEW: u64 = 60;

// One catalog supplies the emitted codes, messages, severities, and exported schema.
macro_rules! rules {
    ($( $name:ident, $code:literal, $severity:ident, $canonical:literal, $summary:literal; )+) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Rule { $( $name, )+ }

        impl Rule {
            fn definition(self) -> (&'static str, NoticeSeverity, &'static str, &'static str) {
                match self {
                    $( Self::$name => ($code, NoticeSeverity::$severity, $canonical, $summary), )+
                }
            }
        }

        const RULES: &[Rule] = &[$(Rule::$name,)+];
    };
}

rules! {
    PosixTime, "rt_invalid_posix_time", Error, "E001", "Use POSIX seconds, rather than milliseconds, for GTFS-Realtime times.";
    StopOrder, "rt_unsorted_stop_time_updates", Error, "E002", "Stop time updates with a stop_sequence must be in strictly increasing order.";
    TimestampAfterHeader, "rt_timestamp_after_header", Error, "E012", "An entity timestamp is later than the feed header timestamp.";
    UnchangedHeaderTimestamp, "rt_changed_feed_same_timestamp", Error, "E017", "The realtime feed content changed while its header timestamp stayed the same.";
    DecreasedHeaderTimestamp, "rt_header_timestamp_decreased", Error, "E018", "The current header timestamp is earlier than the previous snapshot's header timestamp.";
    StartTimeFormat, "rt_invalid_start_time", Error, "E020", "Trip start_time must be a GTFS service time in HH:MM:SS format.";
    StartDateFormat, "rt_invalid_start_date", Error, "E021", "Trip start_date must be a valid service date in YYYYMMDD format.";
    StopTimeOrder, "rt_non_increasing_stop_times", Error, "E022", "Predicted times must increase between stops: this time is equal to or earlier than a previous stop time.";
    DepartureBeforeArrival, "rt_departure_before_arrival", Error, "E025", "Departure time precedes arrival time at this stop.";
    Position, "rt_invalid_vehicle_position", Error, "E026", "Vehicle latitude and longitude must be within the WGS84 coordinate ranges.";
    Bearing, "rt_invalid_vehicle_bearing", Error, "E027", "Vehicle bearing must be between 0 and 360 degrees.";
    OutsideCoverage, "rt_vehicle_outside_coverage", Error, "E028", "This vehicle position is outside the GTFS coverage area.";
    OffTripShape, "rt_vehicle_off_trip_shape", Error, "E029", "This vehicle position is more than 200 meters from its scheduled trip shape.";
    VehicleIdMismatch, "rt_vehicle_id_pairing_mismatch", Error, "E047", "Trip Updates and Vehicle Positions assign different vehicle IDs to the same trip instance.";
    Version, "rt_invalid_version", Error, "E038", "The feed header must specify a supported GTFS-Realtime version (1.0 or 2.0).";
    IsDeleted, "rt_is_deleted_in_full_dataset", Error, "E039", "A FULL_DATASET feed must omit is_deleted.";
    MissingStop, "rt_missing_stop_reference", Error, "E040", "The stop time update must specify stop_id or stop_sequence.";
    MissingStopUpdates, "rt_missing_stop_time_updates", Error, "E041", "This trip update needs at least one stop time update.";
    NoDataTimes, "rt_times_for_no_data_stop", Error, "E042", "A NO_DATA stop update must omit arrival and departure.";
    MissingStopTimes, "rt_missing_stop_time_events", Error, "E043", "This stop update must include arrival or departure.";
    MissingPrediction, "rt_missing_event_time_or_delay", Error, "E044", "This stop time event must specify an absolute time or a delay.";
    HeaderTimestamp, "rt_missing_header_timestamp", Error, "E048", "GTFS-Realtime 2.0 requires a header timestamp.";
    Incrementality, "rt_invalid_incrementality", Error, "E049", "The feed header must use a valid incrementality value and specify it explicitly in GTFS-Realtime 2.0.";
    FutureTimestamp, "rt_future_timestamp", Error, "E050", "This timestamp is more than 60 seconds in the future.";
    DuplicateVehicle, "rt_duplicate_vehicle_id", Error, "E052", "This vehicle ID occurs more than once in VehiclePositions.";
    EntityTimestamp, "rt_missing_entity_timestamp", Warning, "W001", "Include timestamps so clients can assess how current the information is.";
    VehicleId, "rt_missing_vehicle_id", Warning, "W002", "Include vehicle.id so clients can associate updates with a vehicle.";
    MissingRelationship, "rt_missing_schedule_relationship", Warning, "W009", "Specify schedule_relationship explicitly, including SCHEDULED when it applies.";
    Stale, "rt_stale_feed", Warning, "", "The feed header timestamp exceeds the configured age limit.";
    UnknownTrip, "rt_unknown_trip_id", Error, "E003", "This trip_id is absent from trips.txt. Apps may show only the scheduled time because they cannot match the prediction.";
    UnknownRoute, "rt_unknown_route_id", Error, "E004", "This route_id is absent from routes.txt.";
    TripRoute, "rt_trip_route_mismatch", Error, "E035", "The realtime route_id differs from the route assigned to the trip in trips.txt.";
    UnknownStop, "rt_unknown_stop_id", Error, "E011", "This stop_id is absent from stops.txt.";
    StopType, "rt_stop_is_not_platform", Error, "E015", "Trip and vehicle updates must refer to a stop or platform (location_type 0).";
    UnknownSequence, "rt_unknown_stop_sequence", Error, "E051", "This stop_sequence is absent from the trip in stop_times.txt.";
    StopSequenceMismatch, "rt_stop_sequence_mismatch", Error, "E045", "The stop_id and stop_sequence refer to different stops on this trip.";
    Direction, "rt_direction_mismatch", Error, "E024", "The realtime direction_id differs from the direction in trips.txt.";
    InactiveService, "rt_trip_service_inactive", Error, "", "No service is scheduled for this trip on its realtime start_date.";
    ScheduledStart, "rt_start_time_mismatch", Error, "E023", "The start_time differs from the first scheduled time for this trip.";
    FrequencyStart, "rt_frequency_trip_missing_start_time", Error, "E006", "A frequency-based trip update needs start_time to identify the trip instance.";
    AlertReference, "rt_alert_unknown_entity", Error, "", "The alert selector references an entity absent from the schedule.";
}

const CONTEXT_FIELDS: &[(&str, &str)] = &[
    ("filename", "string"),
    ("fieldName", "string"),
    ("entityPath", "string"),
    ("entityId", "string"),
    ("tripId", "string"),
    ("routeId", "string"),
    ("vehicleId", "string"),
    ("stopId", "string"),
    ("stopSequence", "integer"),
    ("timestamp", "integer"),
    ("previousTimestamp", "integer"),
    ("previousSource", "string"),
    ("previousFieldName", "string"),
    ("fieldValue", "string"),
];

pub fn notice_schema() -> BTreeMap<String, NoticeSchema> {
    RULES
        .iter()
        .map(|&rule| {
            let (code, severity, canonical, description) = rule.definition();
            let severity = match severity {
                NoticeSeverity::Error => NoticeSchemaSeverity::Error,
                NoticeSeverity::Warning => NoticeSchemaSeverity::Warning,
                NoticeSeverity::Info => NoticeSchemaSeverity::Info,
            };
            let mut schema = NoticeSchema::new(code, severity);
            schema.short_summary = Some(description.into());
            schema.description = Some(description.into());
            let mut links = vec![UrlReference {
                label: "GTFS-Realtime reference".into(),
                url: SPEC.into(),
            }];
            if !canonical.is_empty() {
                schema.canonical_rule_id = Some(canonical.into());
                links.push(UrlReference {
                    label: format!("MobilityData {canonical}"),
                    url: format!("{CANONICAL_RULES}#{canonical}"),
                });
            }
            schema.references = Some(ReferencesSchema {
                url_references: links,
                ..Default::default()
            });
            let extra_fields: &[(&str, &str)] = match rule {
                Rule::OutsideCoverage => &[("distanceMeters", "number"), ("limitMeters", "number")],
                Rule::OffTripShape => &[
                    ("distanceMeters", "number"),
                    ("limitMeters", "number"),
                    ("shapeId", "string"),
                ],
                Rule::VehicleIdMismatch => &[
                    ("relatedFilename", "string"),
                    ("relatedEntityPath", "string"),
                    ("relatedEntityId", "string"),
                    ("relatedVehicleId", "string"),
                    ("startDate", "string"),
                    ("startTime", "string"),
                ],
                _ => &[],
            };
            schema.properties = CONTEXT_FIELDS
                .iter()
                .chain(extra_fields)
                .map(|&(name, kind)| {
                    (
                        name.into(),
                        FieldSchema {
                            field_type: FieldTypeSchema::from_type_name(kind),
                            field_name: name.into(),
                            description: None,
                        },
                    )
                })
                .collect();
            (code.to_string(), schema)
        })
        .collect()
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Scope {
    #[default]
    Header,
    Entity,
    TripUpdate,
    StopTimeUpdate(usize),
    Vehicle,
    AlertPeriod(usize),
    AlertSelector(usize),
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Location<'a> {
    pub scope: Scope,
    pub entity_index: usize,
    pub path_field: Option<&'static str>,
    pub entity: Option<&'a str>,
    pub trip: Option<&'a str>,
    pub route: Option<&'a str>,
    pub vehicle: Option<&'a str>,
    pub stop: Option<&'a str>,
    pub sequence: Option<u32>,
}

impl<'a> Location<'a> {
    pub(crate) fn for_entity(index: usize, entity: &'a FeedEntity) -> Self {
        Self {
            scope: Scope::Entity,
            entity_index: index,
            entity: Some(entity.id.as_str()),
            ..Self::default()
        }
    }

    pub(crate) fn for_trip(self, trip: &'a TripDescriptor) -> Self {
        Self {
            trip: trip.trip_id.as_deref(),
            route: trip.route_id.as_deref(),
            ..self
        }
    }

    pub(crate) fn for_stop(self, index: usize, stop: &'a StopTimeUpdate) -> Self {
        Self {
            scope: Scope::StopTimeUpdate(index),
            stop: stop.stop_id.as_deref(),
            sequence: stop.stop_sequence,
            ..self
        }
    }

    pub(crate) fn entity_path(self, field: &str) -> String {
        let entity = self.entity_index;
        // The public fieldName predates indexed paths and uses a few qualified names.
        let field = self.path_field.unwrap_or(field);
        match self.scope {
            Scope::Header => field.into(),
            Scope::Entity => format!("entity[{entity}].{field}"),
            Scope::TripUpdate => {
                let field = field.strip_prefix("trip_update.").unwrap_or(field);
                format!("entity[{entity}].trip_update.{field}")
            }
            Scope::StopTimeUpdate(stop) => {
                let field = field.strip_prefix("stop_time_update.").unwrap_or(field);
                format!("entity[{entity}].trip_update.stop_time_update[{stop}].{field}")
            }
            Scope::Vehicle => {
                let field = match field {
                    "vehicle.id" => field,
                    "stop_sequence" => "current_stop_sequence",
                    _ => field.strip_prefix("vehicle.").unwrap_or(field),
                };
                format!("entity[{entity}].vehicle.{field}")
            }
            Scope::AlertPeriod(period) => {
                let field = field.strip_prefix("alert.active_period.").unwrap_or(field);
                format!("entity[{entity}].alert.active_period[{period}].{field}")
            }
            Scope::AlertSelector(selector) => {
                let field = field
                    .strip_prefix("alert.informed_entity.")
                    .unwrap_or(field);
                format!("entity[{entity}].alert.informed_entity[{selector}].{field}")
            }
        }
    }
}

pub(crate) struct Checks<'a> {
    pub rt: &'a RtFeed,
    pub notices: &'a mut NoticeContainer,
}

impl Checks<'_> {
    pub(crate) fn emit(
        &mut self,
        rule: Rule,
        field: &str,
        location: Location<'_>,
        value: Option<&str>,
        timestamp: Option<u64>,
    ) {
        let mut notice = self.notice(rule, field, location);
        if let Some(value) = value {
            notice.insert_context_field("fieldValue", value);
        }
        if let Some(timestamp) = timestamp {
            notice.insert_context_field("timestamp", timestamp);
        }
        self.notices.push(notice);
    }

    pub(crate) fn notice(
        &self,
        rule: Rule,
        field: &str,
        location: Location<'_>,
    ) -> ValidationNotice {
        let (code, severity, _, description) = rule.definition();
        let mut notice = ValidationNotice::new(code, severity, description);
        notice.file = Some(self.rt.source.clone());
        notice.field = Some(field.into());
        notice
            .field_order
            .extend(["filename".into(), "fieldName".into()]);
        notice.insert_context_field("entityPath", location.entity_path(field));
        for (key, value) in [
            ("entityId", location.entity),
            ("tripId", location.trip),
            ("routeId", location.route),
            ("vehicleId", location.vehicle),
            ("stopId", location.stop),
        ] {
            if let Some(value) = value {
                notice.insert_context_field(key, value);
            }
        }
        if let Some(sequence) = location.sequence {
            notice.insert_context_field("stopSequence", sequence);
        }
        notice
    }

    pub(crate) fn flag(&mut self, rule: Rule, field: &str, location: Location<'_>) {
        self.emit(rule, field, location, None, None);
    }

    fn timestamp(&mut self, field: &str, value: u64, location: Location<'_>, header: Option<u64>) {
        if value > MAX_POSIX_SECONDS {
            self.emit(Rule::PosixTime, field, location, None, Some(value));
            return;
        }
        let now = self.rt.fetched_at.timestamp().max(0) as u64;
        if value > now.saturating_add(MAX_CLOCK_SKEW) {
            self.emit(Rule::FutureTimestamp, field, location, None, Some(value));
        }
        if header.is_some_and(|header| header <= MAX_POSIX_SECONDS && value > header) {
            self.emit(
                Rule::TimestampAfterHeader,
                field,
                location,
                None,
                Some(value),
            );
        }
    }

    fn entity_timestamp(&mut self, field: &str, value: Option<u64>, location: Location<'_>) {
        if let Some(value) = value.filter(|value| *value != 0) {
            let header = self
                .rt
                .message
                .header
                .timestamp
                .filter(|timestamp| *timestamp != 0);
            self.timestamp(field, value, location, header);
        } else {
            self.flag(Rule::EntityTimestamp, field, location);
        }
    }

    fn descriptor(&mut self, trip: &TripDescriptor, location: Location<'_>) {
        if trip.schedule_relationship.is_none() {
            self.flag(
                Rule::MissingRelationship,
                "trip.schedule_relationship",
                location,
            );
        }
        if let Some(value) = trip
            .start_time
            .as_deref()
            .filter(|value| parse_time(value).is_none())
        {
            self.emit(
                Rule::StartTimeFormat,
                "trip.start_time",
                location,
                Some(value),
                None,
            );
        }
        if let Some(value) = trip
            .start_date
            .as_deref()
            .filter(|value| parse_date(value).is_none())
        {
            self.emit(
                Rule::StartDateFormat,
                "trip.start_date",
                location,
                Some(value),
                None,
            );
        }
    }

    fn trip_update(&mut self, update: &TripUpdate, location: Location<'_>) {
        let location = Location {
            scope: Scope::TripUpdate,
            ..location.for_trip(&update.trip)
        };
        let location = self.vehicle_id(update.vehicle.as_ref(), location);
        self.entity_timestamp("trip_update.timestamp", update.timestamp, location);
        self.descriptor(&update.trip, location);
        if update.stop_time_update.is_empty()
            && !matches!(
                update.trip.schedule_relationship(),
                TripRelationship::Canceled | TripRelationship::Deleted
            )
        {
            self.flag(Rule::MissingStopUpdates, "stop_time_update", location);
        }
        let mut previous = None;
        let mut previous_times = [None; 2];
        let mut warned_about_stop_relationship = false;
        for (index, stop) in update.stop_time_update.iter().enumerate() {
            let location = location.for_stop(index, stop);
            if let Some(sequence) = stop.stop_sequence {
                if previous.is_some_and(|previous| sequence <= previous) {
                    self.flag(Rule::StopOrder, "stop_sequence", location);
                }
                previous = Some(sequence);
            } else if nonempty(stop.stop_id.as_deref()).is_none() {
                self.flag(Rule::MissingStop, "stop_id", location);
            }
            if !warned_about_stop_relationship && stop.schedule_relationship.is_none() {
                self.flag(
                    Rule::MissingRelationship,
                    "stop_time_update.schedule_relationship",
                    location,
                );
                warned_about_stop_relationship = true;
            }
            self.stop_times(stop, location);
            self.stop_time_order(stop, location, &mut previous_times);
        }
    }

    fn stop_time_order(
        &mut self,
        stop: &StopTimeUpdate,
        location: Location<'_>,
        previous: &mut [Option<i64>; 2],
    ) {
        let fields = ["arrival.time", "departure.time"];
        let current = [
            stop.arrival.as_ref().and_then(|event| event.time),
            stop.departure.as_ref().and_then(|event| event.time),
        ];
        for (field, time) in fields.into_iter().zip(current) {
            let Some(time) = time else { continue };
            for (previous_field, previous_time) in fields.into_iter().zip(*previous) {
                if let Some(previous_time) = previous_time.filter(|value| time <= *value) {
                    let mut notice = self.notice(Rule::StopTimeOrder, field, location);
                    notice.insert_context_field("timestamp", time);
                    notice.insert_context_field("previousTimestamp", previous_time);
                    notice.insert_context_field("previousFieldName", previous_field);
                    self.notices.push(notice);
                }
            }
        }
        // Keep the last known time of each kind across updates that omit it.
        for (previous, current) in previous.iter_mut().zip(current) {
            if current.is_some() {
                *previous = current;
            }
        }
    }

    fn vehicle_id<'a>(
        &mut self,
        vehicle: Option<&'a VehicleDescriptor>,
        location: Location<'a>,
    ) -> Location<'a> {
        let vehicle = nonempty(vehicle.and_then(|vehicle| vehicle.id.as_deref()));
        if vehicle.is_none() {
            self.flag(Rule::VehicleId, "vehicle.id", location);
        }
        Location {
            vehicle,
            ..location
        }
    }

    fn stop_times(&mut self, stop: &StopTimeUpdate, location: Location<'_>) {
        let relationship = stop.schedule_relationship();
        let has_event = stop.arrival.is_some() || stop.departure.is_some();
        if relationship == StopRelationship::NoData && has_event {
            self.flag(Rule::NoDataTimes, "schedule_relationship", location);
        } else if !matches!(
            relationship,
            StopRelationship::Skipped | StopRelationship::NoData
        ) && !has_event
        {
            self.flag(Rule::MissingStopTimes, "schedule_relationship", location);
        }

        for (field, time_field, event) in [
            ("arrival", "arrival.time", stop.arrival.as_ref()),
            ("departure", "departure.time", stop.departure.as_ref()),
        ] {
            if let Some(event) = event {
                if !matches!(
                    relationship,
                    StopRelationship::Skipped | StopRelationship::NoData
                ) && event.time.is_none()
                    && event.delay.is_none()
                {
                    self.flag(Rule::MissingPrediction, field, location);
                }
                if let Some(time) = event.time.filter(|time| !valid_event_time(*time)) {
                    self.emit(
                        Rule::PosixTime,
                        field,
                        Location {
                            path_field: Some(time_field),
                            ..location
                        },
                        Some(&time.to_string()),
                        None,
                    );
                }
            }
        }
        if stop
            .arrival
            .as_ref()
            .and_then(event_time)
            .zip(stop.departure.as_ref().and_then(event_time))
            .is_some_and(|(arrival, departure)| departure < arrival)
        {
            self.flag(
                Rule::DepartureBeforeArrival,
                "departure",
                Location {
                    path_field: Some("departure.time"),
                    ..location
                },
            );
        }
    }
}

pub(crate) fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

pub(crate) fn parse_date(value: &str) -> Option<GtfsDate> {
    (value.len() == 8)
        .then(|| GtfsDate::parse(value).ok())
        .flatten()
}

pub(crate) fn parse_time(value: &str) -> Option<GtfsTime> {
    // Limit the hour field before calling GtfsTime::parse, which computes seconds in i32.
    let len = value.len();
    let (hour, tail) = value.split_once(':')?;
    if !(7..=8).contains(&len)
        || hour.is_empty()
        || hour.len() > 2
        || tail.len() != 5
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || tail.as_bytes()[2] != b':'
        || !tail
            .bytes()
            .enumerate()
            .all(|(i, byte)| i == 2 || byte.is_ascii_digit())
    {
        return None;
    }
    GtfsTime::parse(value).ok()
}

fn valid_event_time(time: i64) -> bool {
    (0..=MAX_POSIX_SECONDS as i64).contains(&time)
}

fn event_time(event: &StopTimeEvent) -> Option<i64> {
    event.time.filter(|time| valid_event_time(*time))
}

pub(crate) fn check_sequence(previous: &RtFeed, current: &RtFeed, notices: &mut NoticeContainer) {
    let (Some(before), Some(now)) = (
        previous.message.header.timestamp,
        current.message.header.timestamp,
    ) else {
        return;
    };
    if before == 0 || now == 0 {
        return;
    }
    let rule = match now.cmp(&before) {
        std::cmp::Ordering::Less => Rule::DecreasedHeaderTimestamp,
        // Java deduplicates the wire payload before comparing timestamps. This
        // also detects changes to extensions omitted by the generated bindings.
        std::cmp::Ordering::Equal if previous.wire_digest != current.wire_digest => {
            Rule::UnchangedHeaderTimestamp
        }
        _ => return,
    };
    let checks = Checks {
        rt: current,
        notices,
    };
    let mut notice = checks.notice(rule, "header.timestamp", Location::default());
    notice.insert_context_field("timestamp", now);
    notice.insert_context_field("previousTimestamp", before);
    notice.insert_context_field("previousSource", &previous.source);
    checks.notices.push(notice);
}

#[allow(deprecated)] // TimeRange is still published by existing producers.
pub(crate) fn check(rt: &RtFeed, max_age: u64, notices: &mut NoticeContainer) {
    let mut checks = Checks { rt, notices };
    let header = &rt.message.header;
    let version = header.gtfs_realtime_version.as_str();
    let location = Location::default();
    if !matches!(version, "1.0" | "2.0") {
        checks.emit(
            Rule::Version,
            "header.gtfs_realtime_version",
            location,
            Some(version),
            None,
        );
    }
    if header
        .incrementality
        .is_some_and(|value| Incrementality::try_from(value).is_err())
        || (version == "2.0" && header.incrementality.is_none())
    {
        checks.flag(Rule::Incrementality, "header.incrementality", location);
    }
    match header.timestamp.filter(|timestamp| *timestamp != 0) {
        Some(timestamp) => {
            checks.timestamp("header.timestamp", timestamp, location, None);
            let now = rt.fetched_at.timestamp().max(0) as u64;
            if now.saturating_sub(timestamp) > max_age {
                checks.emit(
                    Rule::Stale,
                    "header.timestamp",
                    location,
                    None,
                    Some(timestamp),
                );
            }
        }
        None if version == "2.0" => {
            checks.flag(Rule::HeaderTimestamp, "header.timestamp", location)
        }
        None if version == "1.0" => {
            checks.flag(Rule::EntityTimestamp, "header.timestamp", location)
        }
        None => (),
    }

    let mut vehicle_ids = HashSet::new();
    for (index, entity) in rt.message.entity.iter().enumerate() {
        let location = Location::for_entity(index, entity);
        if entity.is_deleted.is_some()
            && header.incrementality.unwrap_or_default() == Incrementality::FullDataset as i32
        {
            checks.flag(Rule::IsDeleted, "is_deleted", location);
        }
        if let Some(update) = &entity.trip_update {
            checks.trip_update(update, location);
        }
        if let Some(vehicle) = &entity.vehicle {
            let mut location = Location {
                scope: Scope::Vehicle,
                stop: vehicle.stop_id.as_deref(),
                sequence: vehicle.current_stop_sequence,
                ..location
            };
            if let Some(trip) = &vehicle.trip {
                location = location.for_trip(trip);
                checks.descriptor(trip, location);
            }
            let location = checks.vehicle_id(vehicle.vehicle.as_ref(), location);
            if location.vehicle.is_some_and(|id| !vehicle_ids.insert(id)) {
                checks.flag(Rule::DuplicateVehicle, "vehicle.id", location);
            }
            checks.entity_timestamp("vehicle.timestamp", vehicle.timestamp, location);
            if let Some(position) = &vehicle.position {
                if !(-90.0..=90.0).contains(&position.latitude)
                    || !(-180.0..=180.0).contains(&position.longitude)
                {
                    checks.flag(Rule::Position, "vehicle.position", location);
                }
                if position
                    .bearing
                    .is_some_and(|value| !(0.0..=360.0).contains(&value))
                {
                    checks.flag(Rule::Bearing, "vehicle.position.bearing", location);
                }
            }
        }
        if let Some(alert) = &entity.alert {
            for (index, active) in alert.active_period.iter().enumerate() {
                let location = Location {
                    scope: Scope::AlertPeriod(index),
                    ..location
                };
                for (field, value) in [
                    ("alert.active_period.start", active.start),
                    ("alert.active_period.end", active.end),
                ] {
                    if let Some(value) = value.filter(|value| *value > MAX_POSIX_SECONDS) {
                        checks.emit(Rule::PosixTime, field, location, None, Some(value));
                    }
                }
            }
            for (index, selector) in alert.informed_entity.iter().enumerate() {
                if let Some(trip) = &selector.trip {
                    checks.descriptor(
                        trip,
                        Location {
                            scope: Scope::AlertSelector(index),
                            ..location.for_trip(trip)
                        },
                    );
                }
            }
        }
    }
}
