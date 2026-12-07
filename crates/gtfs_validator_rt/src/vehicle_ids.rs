use std::collections::BTreeMap;

use gtfs_guru_core::NoticeContainer;
use gtfs_guru_report::VehicleIdConsistency;

use crate::proto::{trip_descriptor::ScheduleRelationship, TripDescriptor};
use crate::rules::{nonempty, parse_time, Checks, Location, Rule, Scope, MAX_POSIX_SECONDS};
use crate::RtFeed;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StartTime<'a> {
    Seconds(i32),
    Unparsed(&'a str),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Instance<'a> {
    date: Option<&'a str>,
    time: Option<StartTime<'a>>,
}

impl<'a> Instance<'a> {
    fn new(date: Option<&'a str>, time: Option<&'a str>) -> Self {
        Self {
            date: nonempty(date),
            time: nonempty(time).map(|time| {
                parse_time(time).map_or(StartTime::Unparsed(time), |parsed| {
                    StartTime::Seconds(parsed.total_seconds())
                })
            }),
        }
    }

    fn compatible(self, other: Self) -> bool {
        (self.date.is_none() || other.date.is_none() || self.date == other.date)
            && (self.time.is_none() || other.time.is_none() || self.time == other.time)
    }
}

struct Record<'a> {
    location: Location<'a>,
    instance: Instance<'a>,
    raw_time: Option<&'a str>,
}

struct Records<T> {
    updates: Vec<T>,
    positions: Vec<T>,
}

impl<T> Default for Records<T> {
    fn default() -> Self {
        Self {
            updates: Vec::new(),
            positions: Vec::new(),
        }
    }
}

pub(crate) fn check(
    trip_updates: &RtFeed,
    vehicle_positions: &RtFeed,
    notices: &mut NoticeContainer,
) -> VehicleIdConsistency {
    let header_time = |rt: &RtFeed| {
        rt.message
            .header
            .timestamp
            .filter(|t| (1..=MAX_POSIX_SECONDS).contains(t))
    };
    let mut result = VehicleIdConsistency {
        header_skew_seconds: header_time(trip_updates)
            .zip(header_time(vehicle_positions))
            .map(|(update, position)| update.abs_diff(position)),
        ..Default::default()
    };
    let mut trips: BTreeMap<&str, Records<Record<'_>>> = BTreeMap::new();
    for (index, entity) in trip_updates.message.entity.iter().enumerate() {
        let Some(update) = entity.trip_update.as_ref() else {
            continue;
        };
        if entity.is_deleted.unwrap_or(false) || !active(&update.trip) {
            result.skipped_trip_updates += 1;
            continue;
        }
        let (trip, date, time) =
            if update.trip.schedule_relationship() == ScheduleRelationship::Duplicated {
                let Some(properties) = &update.trip_properties else {
                    result.skipped_trip_updates += 1;
                    continue;
                };
                (
                    properties.trip_id.as_deref(),
                    properties.start_date.as_deref(),
                    properties.start_time.as_deref(),
                )
            } else {
                (
                    update.trip.trip_id.as_deref(),
                    update.trip.start_date.as_deref(),
                    update.trip.start_time.as_deref(),
                )
            };
        let Some(trip_id) = nonempty(trip) else {
            result.skipped_trip_updates += 1;
            continue;
        };
        trips.entry(trip_id).or_default().updates.push(Record {
            instance: Instance::new(date, time),
            raw_time: time,
            location: Location {
                scope: Scope::TripUpdate,
                trip: Some(trip_id),
                vehicle: nonempty(
                    update
                        .vehicle
                        .as_ref()
                        .and_then(|vehicle| vehicle.id.as_deref()),
                ),
                ..Location::for_entity(index, entity).for_trip(&update.trip)
            },
        });
    }
    for (index, entity) in vehicle_positions.message.entity.iter().enumerate() {
        let Some(position) = entity.vehicle.as_ref() else {
            continue;
        };
        let Some(trip) = position.trip.as_ref() else {
            result.skipped_vehicle_positions += 1;
            continue;
        };
        let Some(trip_id) = nonempty(trip.trip_id.as_deref()) else {
            result.skipped_vehicle_positions += 1;
            continue;
        };
        if entity.is_deleted.unwrap_or(false) || !active(trip) {
            result.skipped_vehicle_positions += 1;
            continue;
        }
        trips.entry(trip_id).or_default().positions.push(Record {
            instance: Instance::new(trip.start_date.as_deref(), trip.start_time.as_deref()),
            raw_time: trip.start_time.as_deref(),
            location: Location {
                scope: Scope::Vehicle,
                vehicle: nonempty(
                    position
                        .vehicle
                        .as_ref()
                        .and_then(|vehicle| vehicle.id.as_deref()),
                ),
                ..Location::for_entity(index, entity).for_trip(trip)
            },
        });
    }

    let mut checks = Checks {
        rt: trip_updates,
        notices,
    };
    for records in trips.into_values() {
        let mut matched = 0;
        let mut compare = |update, position| {
            matched += 1;
            compare_pair(
                update,
                position,
                vehicle_positions,
                &mut result,
                &mut checks,
            );
        };
        match (records.updates.as_slice(), records.positions.as_slice()) {
            ([update], [position]) if update.instance.compatible(position.instance) => {
                compare(update, position)
            }
            ([], _) | (_, []) | ([_], [_]) => (),
            (updates, positions) => {
                // Repeated trip IDs can represent multiple service dates or frequency
                // departures. Pair only unique, explicit instance keys in such groups.
                let mut instances: BTreeMap<Instance<'_>, Records<&Record<'_>>> = BTreeMap::new();
                for update in updates {
                    instances
                        .entry(update.instance)
                        .or_default()
                        .updates
                        .push(update);
                }
                for position in positions {
                    instances
                        .entry(position.instance)
                        .or_default()
                        .positions
                        .push(position);
                }
                for (key, records) in instances {
                    if let ([update], [position]) =
                        (records.updates.as_slice(), records.positions.as_slice())
                    {
                        if key != Instance::default() {
                            compare(update, position);
                        }
                    }
                }
                if matched < updates.len().min(positions.len()) {
                    result.ambiguous_trip_ids += 1;
                }
            }
        }
        result.unpaired_trip_updates += records.updates.len() - matched;
        result.unpaired_vehicle_positions += records.positions.len() - matched;
    }
    result
}

fn active(trip: &TripDescriptor) -> bool {
    !matches!(
        trip.schedule_relationship(),
        ScheduleRelationship::Canceled | ScheduleRelationship::Deleted
    )
}

fn compare_pair(
    update: &Record<'_>,
    position: &Record<'_>,
    vehicle_positions: &RtFeed,
    result: &mut VehicleIdConsistency,
    checks: &mut Checks<'_>,
) {
    let (Some(update_id), Some(position_id)) = (update.location.vehicle, position.location.vehicle)
    else {
        result.pairs_missing_vehicle_id += 1;
        return;
    };
    result.compared_pairs += 1;
    if update_id == position_id {
        result.matching_pairs += 1;
        return;
    }
    result.mismatched_pairs += 1;
    let mut notice = checks.notice(Rule::VehicleIdMismatch, "vehicle.id", update.location);
    notice.insert_context_field("relatedFilename", &vehicle_positions.source);
    notice.insert_context_field(
        "relatedEntityPath",
        position.location.entity_path("vehicle.id"),
    );
    if let Some(entity_id) = position.location.entity {
        notice.insert_context_field("relatedEntityId", entity_id);
    }
    notice.insert_context_field("relatedVehicleId", position_id);
    if let Some(date) = update.instance.date.or(position.instance.date) {
        notice.insert_context_field("startDate", date);
    }
    if let Some(time) = update.raw_time.or(position.raw_time) {
        notice.insert_context_field("startTime", time);
    }
    checks.notices.push(notice);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{
        trip_update::TripProperties, FeedEntity, FeedMessage, TripUpdate, VehicleDescriptor,
        VehiclePosition,
    };
    use prost::Message;

    fn snapshot(entities: Vec<FeedEntity>) -> RtFeed {
        let bytes = FeedMessage {
            entity: entities,
            ..Default::default()
        }
        .encode_to_vec();
        RtFeed::from_reader(
            bytes.as_slice(),
            "test.pb".into(),
            chrono::DateTime::UNIX_EPOCH,
        )
        .unwrap()
    }

    fn descriptors(
        id: &str,
        time: Option<&str>,
        vehicle_id: Option<&str>,
    ) -> (TripDescriptor, VehicleDescriptor) {
        (
            TripDescriptor {
                trip_id: Some(id.to_owned()),
                start_date: Some("20261205".into()),
                start_time: time.map(str::to_owned),
                ..Default::default()
            },
            VehicleDescriptor {
                id: vehicle_id.map(str::to_owned),
                ..Default::default()
            },
        )
    }

    fn update(id: &str, time: Option<&str>, vehicle_id: Option<&str>) -> FeedEntity {
        let (trip, vehicle) = descriptors(id, time, vehicle_id);
        FeedEntity {
            trip_update: Some(TripUpdate {
                trip,
                vehicle: Some(vehicle),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn position(id: &str, time: Option<&str>, vehicle_id: Option<&str>) -> FeedEntity {
        let (trip, vehicle) = descriptors(id, time, vehicle_id);
        FeedEntity {
            vehicle: Some(VehiclePosition {
                trip: Some(trip),
                vehicle: Some(vehicle),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn pairs_repeated_trip_ids_by_instance_and_skips_unresolved_records() {
        let mut next_day = position("overnight", None, Some("bus-6"));
        next_day
            .vehicle
            .as_mut()
            .unwrap()
            .trip
            .as_mut()
            .unwrap()
            .start_date = Some("20261206".into());
        let updates = snapshot(vec![
            update("frequency", Some("08:00:00"), Some("bus-1")),
            update("frequency", Some("09:00:00"), Some("bus-2")),
            update("ambiguous", None, Some("bus-3")),
            update("ambiguous", None, Some("bus-4")),
            update("missing", None, None),
            update("overnight", None, Some("bus-5")),
        ]);
        let positions = snapshot(vec![
            position("frequency", Some("09:00:00"), Some("bus-2")),
            position("frequency", Some("8:00:00"), Some("bus-1")),
            position("ambiguous", None, Some("bus-4")),
            position("missing", None, Some("bus-2")),
            next_day,
        ]);
        let mut notices = NoticeContainer::new();
        let result = check(&updates, &positions, &mut notices);
        assert_eq!(result.compared_pairs, 2);
        assert_eq!(result.matching_pairs, 2);
        assert_eq!(result.pairs_missing_vehicle_id, 1);
        assert_eq!(result.ambiguous_trip_ids, 1);
        assert_eq!(result.unpaired_trip_updates, 3);
        assert_eq!(result.unpaired_vehicle_positions, 2);
        assert!(notices.is_empty());
    }

    #[test]
    fn duplicated_trip_uses_the_new_trip_id() {
        let mut duplicate = update("original", Some("08:00:00"), Some("bus-1"));
        let trip_update = duplicate.trip_update.as_mut().unwrap();
        trip_update.trip.schedule_relationship = Some(ScheduleRelationship::Duplicated.into());
        trip_update.trip_properties = Some(TripProperties {
            trip_id: Some("duplicate".into()),
            start_date: Some("20261205".into()),
            start_time: Some("09:00:00".into()),
            ..Default::default()
        });
        let updates = snapshot(vec![duplicate]);
        let positions = snapshot(vec![position("duplicate", Some("09:00:00"), Some("bus-1"))]);
        let mut notices = NoticeContainer::new();
        let result = check(&updates, &positions, &mut notices);
        assert_eq!(result.matching_pairs, 1);
        assert!(notices.is_empty());
    }
}
