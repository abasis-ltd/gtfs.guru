use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use gtfs_guru_core::{
    shape_lines::Shapes, GtfsFeed, NoticeContainer, NoticeGeometry, ValidationOutcome,
};
use gtfs_guru_model::{
    Calendar, CalendarDate, DirectionId, ExceptionType, Frequency, GtfsDate, GtfsTime,
    LocationType, Route, ServiceAvailability, Shape, Stop, StopTime, Trip,
};
use gtfs_guru_report::ScheduleStatus;
use gtfs_guru_rt::proto::{
    feed_header::Incrementality,
    trip_descriptor::ScheduleRelationship as TripRelationship,
    trip_update::{
        stop_time_update::ScheduleRelationship as StopRelationship, StopTimeEvent, StopTimeUpdate,
    },
    Alert, EntitySelector, FeedEntity, FeedHeader, FeedMessage, Position, TripDescriptor,
    TripUpdate, VehicleDescriptor, VehiclePosition,
};
use gtfs_guru_rt::{validate, RtFeed, RtOutcome, DEFAULT_MAX_AGE};
use prost::Message;

const NOW: u64 = 1_796_482_916; // 2026-12-05 15:01:56 UTC.

fn message() -> FeedMessage {
    let time = (NOW + 90) as i64;
    let vehicle = VehicleDescriptor {
        id: Some("bus-1".into()),
        ..Default::default()
    };
    let trip = TripDescriptor {
        trip_id: Some("night-trip".into()),
        route_id: Some("route-1".into()),
        direction_id: Some(0),
        start_date: Some("20261204".into()),
        start_time: Some("25:10:00".into()),
        schedule_relationship: Some(TripRelationship::Scheduled.into()),
        ..Default::default()
    };
    FeedMessage {
        header: FeedHeader {
            gtfs_realtime_version: "2.0".into(),
            incrementality: Some(Incrementality::FullDataset.into()),
            timestamp: Some(NOW - 1),
            ..Default::default()
        },
        entity: vec![FeedEntity {
            id: "update-1".into(),
            trip_update: Some(TripUpdate {
                trip,
                vehicle: Some(vehicle),
                timestamp: Some(NOW - 2),
                stop_time_update: vec![
                    StopTimeUpdate {
                        stop_sequence: Some(1),
                        stop_id: Some("stop-1".into()),
                        schedule_relationship: Some(StopRelationship::Scheduled.into()),
                        arrival: Some(StopTimeEvent {
                            time: Some(time),
                            ..Default::default()
                        }),
                        departure: Some(StopTimeEvent {
                            time: Some(time + 15),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    StopTimeUpdate {
                        stop_sequence: Some(2),
                        stop_id: Some("stop-2".into()),
                        schedule_relationship: Some(StopRelationship::Skipped.into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        }],
    }
}

fn update(message: &mut FeedMessage) -> &mut TripUpdate {
    message.entity[0].trip_update.as_mut().unwrap()
}

fn stop(message: &mut FeedMessage) -> &mut StopTimeUpdate {
    &mut update(message).stop_time_update[0]
}

fn vehicles(message: &mut FeedMessage) -> &mut VehiclePosition {
    message.entity[0]
        .vehicle
        .get_or_insert_with(|| VehiclePosition {
            timestamp: Some(NOW - 2),
            vehicle: Some(VehicleDescriptor {
                id: Some("bus-1".into()),
                ..Default::default()
            }),
            position: Some(Position {
                latitude: 47.6,
                longitude: -122.3,
                bearing: Some(359.0),
                ..Default::default()
            }),
            ..Default::default()
        })
}

fn schedule() -> GtfsFeed {
    let mut feed = GtfsFeed::default();
    let trip_id = feed.pool.intern("night-trip");
    let route_id = feed.pool.intern("route-1");
    let service_id = feed.pool.intern("service");
    let stop1 = feed.pool.intern("stop-1");
    let stop2 = feed.pool.intern("stop-2");
    feed.trips.rows.push(Trip {
        trip_id,
        route_id,
        service_id,
        direction_id: Some(DirectionId::Direction0),
        ..Default::default()
    });
    feed.routes.rows.push(Route {
        route_id,
        ..Default::default()
    });
    feed.routes.rows.push(Route {
        route_id: feed.pool.intern("route-2"),
        ..Default::default()
    });
    feed.stops.rows.push(Stop {
        stop_id: stop1,
        ..Default::default()
    });
    feed.stops.rows.push(Stop {
        stop_id: stop2,
        ..Default::default()
    });
    feed.stops.rows.push(Stop {
        stop_id: feed.pool.intern("station"),
        location_type: Some(LocationType::Station),
        ..Default::default()
    });
    feed.stop_times.rows.extend([
        StopTime {
            trip_id,
            stop_id: stop2,
            stop_sequence: 2,
            arrival_time: GtfsTime::parse("25:11:00").ok(),
            ..Default::default()
        },
        StopTime {
            trip_id,
            stop_id: stop1,
            stop_sequence: 1,
            arrival_time: GtfsTime::parse("25:10:00").ok(),
            ..Default::default()
        },
    ]);
    feed.rebuild_stop_times_index();
    feed.calendar
        .get_or_insert_with(Default::default)
        .rows
        .push(Calendar {
            service_id,
            start_date: GtfsDate::parse("20261201").unwrap(),
            end_date: GtfsDate::parse("20261231").unwrap(),
            friday: ServiceAvailability::Available,
            ..Default::default()
        });
    feed
}

fn run(message: FeedMessage, schedule: Option<ValidationOutcome>) -> RtOutcome {
    validate(read_snapshot(message), schedule, DEFAULT_MAX_AGE)
}

fn read_snapshot(message: FeedMessage) -> RtFeed {
    let bytes = message.encode_to_vec();
    RtFeed::from_reader(
        bytes.as_slice(),
        "feed.pb".into(),
        DateTime::<Utc>::from_timestamp(NOW as i64, 0).unwrap(),
    )
    .unwrap()
}

fn with_schedule(feed: GtfsFeed) -> Option<ValidationOutcome> {
    Some(ValidationOutcome {
        feed: Some(feed),
        notices: NoticeContainer::new(),
    })
}

type RtCase = (&'static str, fn(&mut FeedMessage));

const RT_CASES: &[RtCase] = &[
    ("rt_invalid_posix_time", |m| {
        m.header.timestamp = Some(NOW * 1000)
    }),
    ("rt_unsorted_stop_time_updates", |m| {
        update(m).stop_time_update.reverse()
    }),
    ("rt_timestamp_after_header", |m| {
        update(m).timestamp = Some(NOW)
    }),
    ("rt_invalid_start_time", |m| {
        update(m).trip.start_time = Some("2147483647:00:00".into())
    }),
    ("rt_invalid_start_date", |m| {
        update(m).trip.start_date = Some("20260229".into())
    }),
    ("rt_non_increasing_stop_times", |m| {
        update(m).stop_time_update[1].arrival = Some(StopTimeEvent {
            time: Some((NOW + 90) as i64),
            ..Default::default()
        });
    }),
    ("rt_missing_schedule_relationship", |m| {
        update(m).trip.schedule_relationship = None;
    }),
    ("rt_departure_before_arrival", |m| {
        stop(m).departure.as_mut().unwrap().time = Some(NOW as i64)
    }),
    ("rt_invalid_vehicle_position", |m| {
        vehicles(m).position.as_mut().unwrap().latitude = f32::NAN
    }),
    ("rt_invalid_vehicle_bearing", |m| {
        vehicles(m).position.as_mut().unwrap().bearing = Some(361.0)
    }),
    ("rt_invalid_version", |m| {
        m.header.gtfs_realtime_version.clear()
    }),
    ("rt_is_deleted_in_full_dataset", |m| {
        m.entity[0].is_deleted = Some(false)
    }),
    ("rt_missing_stop_reference", |m| {
        stop(m).stop_sequence = None;
        stop(m).stop_id = Some("".into());
    }),
    ("rt_missing_stop_time_updates", |m| {
        update(m).stop_time_update.clear()
    }),
    ("rt_times_for_no_data_stop", |m| {
        stop(m).schedule_relationship = Some(StopRelationship::NoData.into())
    }),
    ("rt_missing_stop_time_events", |m| {
        stop(m).arrival = None;
        stop(m).departure = None;
    }),
    ("rt_missing_event_time_or_delay", |m| {
        stop(m).arrival = Some(StopTimeEvent::default())
    }),
    ("rt_missing_header_timestamp", |m| m.header.timestamp = None),
    ("rt_invalid_incrementality", |m| {
        m.header.incrementality = None
    }),
    ("rt_future_timestamp", |m| {
        m.header.timestamp = Some(NOW + 61)
    }),
    ("rt_duplicate_vehicle_id", |m| {
        let v = vehicles(m).clone();
        m.entity.push(FeedEntity {
            id: "vehicle-2".into(),
            vehicle: Some(v),
            ..Default::default()
        });
    }),
    ("rt_missing_entity_timestamp", |m| {
        update(m).timestamp = None
    }),
    ("rt_missing_vehicle_id", |m| update(m).vehicle = None),
    ("rt_stale_feed", |m| {
        m.header.timestamp = Some(NOW - DEFAULT_MAX_AGE - 1)
    }),
];

type CrossCase = (&'static str, fn(&mut FeedMessage, &mut GtfsFeed));

fn place_vehicle(
    fixture: &mut FeedMessage,
    schedule: &mut GtfsFeed,
    latitude: f32,
    longitude: f32,
) {
    let trip = update(fixture).trip.clone();
    let vehicle = vehicles(fixture);
    vehicle.trip = Some(trip);
    let position = vehicle.position.as_mut().unwrap();
    position.latitude = latitude;
    position.longitude = longitude;

    let shape_id = schedule.pool.intern("night-shape");
    schedule.trips.rows[0].shape_id = Some(shape_id);
    schedule
        .shapes
        .get_or_insert_with(Default::default)
        .rows
        .extend([
            Shape {
                shape_id,
                shape_pt_lat: 47.6,
                shape_pt_lon: -122.2,
                shape_pt_sequence: 2,
                shape_dist_traveled: None,
            },
            Shape {
                shape_id,
                shape_pt_lat: 47.6,
                shape_pt_lon: -122.4,
                shape_pt_sequence: 1,
                shape_dist_traveled: None,
            },
        ]);
}

const CROSS_CASES: &[CrossCase] = &[
    ("rt_vehicle_outside_coverage", |m, feed| {
        place_vehicle(m, feed, 0.0, 0.0)
    }),
    ("rt_vehicle_off_trip_shape", |m, feed| {
        place_vehicle(m, feed, 47.603, -122.3)
    }),
    ("rt_unknown_trip_id", |m, _| {
        update(m).trip.trip_id = Some("unknown-trip".into())
    }),
    ("rt_unknown_route_id", |m, _| {
        update(m).trip.route_id = Some("unknown-route".into())
    }),
    ("rt_trip_route_mismatch", |m, _| {
        update(m).trip.route_id = Some("route-2".into())
    }),
    ("rt_unknown_stop_id", |m, _| {
        stop(m).stop_id = Some("unknown-stop".into())
    }),
    ("rt_stop_is_not_platform", |m, _| {
        stop(m).stop_id = Some("station".into())
    }),
    ("rt_unknown_stop_sequence", |m, _| {
        stop(m).stop_sequence = Some(100)
    }),
    ("rt_stop_sequence_mismatch", |m, _| {
        stop(m).stop_id = Some("stop-2".into())
    }),
    ("rt_direction_mismatch", |m, _| {
        update(m).trip.direction_id = Some(1)
    }),
    ("rt_trip_service_inactive", |m, _| {
        update(m).trip.start_date = Some("20261205".into())
    }),
    ("rt_start_time_mismatch", |m, _| {
        update(m).trip.start_time = Some("01:10:00".into())
    }),
    ("rt_frequency_trip_missing_start_time", |m, feed| {
        update(m).trip.start_time = None;
        feed.frequencies
            .get_or_insert_with(Default::default)
            .rows
            .push(Frequency {
                trip_id: feed.trips.rows[0].trip_id,
                ..Default::default()
            });
    }),
    ("rt_alert_unknown_entity", |m, _| {
        m.entity[0].alert = Some(Alert {
            informed_entity: vec![EntitySelector {
                stop_id: Some("unknown-stop".into()),
                ..Default::default()
            }],
            ..Default::default()
        });
    }),
];

#[test]
fn realtime_rules_fire_with_positive_and_negative_controls() {
    assert!(run(message(), None).notices.is_empty());
    for (code, change) in RT_CASES {
        let mut fixture = message();
        change(&mut fixture);
        let outcome = run(fixture, None);
        assert!(
            outcome.notices.iter().any(|notice| notice.code == *code),
            "{code}"
        );
    }
}

#[test]
fn compares_all_absolute_time_pairs_across_an_untimed_stop() {
    let mut fixture = message();
    let time = (NOW + 90) as i64;
    let stops = &mut update(&mut fixture).stop_time_update;
    stops[1].arrival = Some(StopTimeEvent {
        delay: Some(15),
        ..Default::default()
    });
    stops.push(StopTimeUpdate {
        stop_sequence: Some(3),
        schedule_relationship: Some(StopRelationship::Scheduled.into()),
        arrival: Some(StopTimeEvent {
            time: Some(time),
            ..Default::default()
        }),
        departure: Some(StopTimeEvent {
            time: Some(time + 15),
            ..Default::default()
        }),
        ..Default::default()
    });
    let outcome = run(fixture.clone(), None);
    let notices: Vec<_> = outcome
        .notices
        .iter()
        .filter(|notice| notice.code == "rt_non_increasing_stop_times")
        .collect();
    assert_eq!(notices.len(), 3);
    assert!(notices
        .iter()
        .all(|notice| notice.context["stopSequence"] == 3));
    assert!(notices
        .iter()
        .any(|notice| notice.field.as_deref() == Some("arrival.time")
            && notice.context["entityPath"]
                == "entity[0].trip_update.stop_time_update[2].arrival.time"
            && notice.context["previousFieldName"] == "departure.time"
            && notice.context["previousTimestamp"] == time + 15));

    // Equality within the same stop is valid when both times follow the previous stop.
    let stop = &mut update(&mut fixture).stop_time_update[2];
    stop.arrival.as_mut().unwrap().time = Some(time + 16);
    stop.departure.as_mut().unwrap().time = Some(time + 16);
    assert!(run(fixture, None).notices.is_empty());
}

#[test]
fn warns_for_descriptors_and_only_the_first_implicit_stop_per_update() {
    let mut fixture = message();
    let update = update(&mut fixture);
    update.trip.schedule_relationship = None;
    update.stop_time_update[0].schedule_relationship = None;
    update.stop_time_update[1].schedule_relationship = None;
    let mut second_update = update.clone();
    second_update.stop_time_update[0].schedule_relationship =
        Some(StopRelationship::Scheduled.into());
    fixture.entity.push(FeedEntity {
        id: "update-1".into(),
        trip_update: Some(second_update),
        ..Default::default()
    });
    vehicles(&mut fixture).trip = Some(TripDescriptor::default());
    fixture.entity[0].alert = Some(Alert {
        informed_entity: vec![EntitySelector {
            trip: Some(TripDescriptor::default()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let outcome = run(fixture, None);
    let notices: Vec<_> = outcome
        .notices
        .iter()
        .filter(|notice| notice.code == "rt_missing_schedule_relationship")
        .collect();
    assert_eq!(notices.len(), 6);
    let stop_warnings: Vec<_> = notices
        .iter()
        .filter(|notice| notice.context.contains_key("stopSequence"))
        .map(|notice| {
            (
                notice.context["entityId"].as_str(),
                notice.context["stopSequence"].as_u64(),
                notice.context["entityPath"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        stop_warnings,
        [
            (
                Some("update-1"),
                Some(1),
                "entity[0].trip_update.stop_time_update[0].schedule_relationship"
            ),
            (
                Some("update-1"),
                Some(2),
                "entity[1].trip_update.stop_time_update[1].schedule_relationship"
            ),
        ]
    );
}

#[test]
#[allow(deprecated)] // TimeRange is still published by existing producers.
fn paths_follow_protobuf_fields_in_vehicle_alert_and_cross_reference_notices() {
    use gtfs_guru_rt::proto::{trip_update::stop_time_update::StopTimeProperties, TimeRange};

    let mut fixture = message();
    fixture.header.timestamp = None;
    stop(&mut fixture).arrival.as_mut().unwrap().time = Some(-1);
    stop(&mut fixture).stop_time_properties = Some(StopTimeProperties {
        assigned_stop_id: Some("unknown-stop".into()),
        ..Default::default()
    });
    let trip = update(&mut fixture).trip.clone();
    let vehicle = vehicles(&mut fixture);
    vehicle.trip = Some(trip);
    vehicle.current_stop_sequence = Some(100);
    vehicle.vehicle = None;
    vehicle.timestamp = None;
    fixture.entity[0].alert = Some(Alert {
        active_period: vec![
            TimeRange::default(),
            TimeRange {
                end: Some(u64::MAX),
                ..Default::default()
            },
        ],
        informed_entity: vec![
            EntitySelector::default(),
            EntitySelector {
                stop_id: Some("unknown-stop".into()),
                trip: Some(TripDescriptor::default()),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let outcome = run(fixture, with_schedule(schedule()));
    for (field, path) in [
        ("header.timestamp", "header.timestamp"),
        (
            "arrival",
            "entity[0].trip_update.stop_time_update[0].arrival.time",
        ),
        (
            "stop_id",
            "entity[0].trip_update.stop_time_update[0].stop_time_properties.assigned_stop_id",
        ),
        ("stop_sequence", "entity[0].vehicle.current_stop_sequence"),
        ("vehicle.id", "entity[0].vehicle.vehicle.id"),
        ("vehicle.timestamp", "entity[0].vehicle.timestamp"),
        (
            "alert.active_period.end",
            "entity[0].alert.active_period[1].end",
        ),
        (
            "trip.schedule_relationship",
            "entity[0].alert.informed_entity[1].trip.schedule_relationship",
        ),
        (
            "alert.informed_entity.stop_id",
            "entity[0].alert.informed_entity[1].stop_id",
        ),
    ] {
        assert!(
            outcome.notices.iter().any(|notice| {
                notice.field.as_deref() == Some(field) && notice.context["entityPath"] == path
            }),
            "{path}"
        );
    }
}

#[test]
fn cross_reference_rules_fire_only_when_schedule_is_available() {
    assert!(run(message(), with_schedule(schedule())).notices.is_empty());
    for (code, change) in CROSS_CASES {
        let mut fixture = message();
        let mut feed = schedule();
        change(&mut fixture, &mut feed);
        let rt_only = run(fixture.clone(), None);
        assert!(
            !rt_only.notices.iter().any(|notice| notice.code == *code),
            "{code}"
        );
        assert_eq!(rt_only.realtime.cross_checks_skipped, Some(14));
        let combined = run(fixture, with_schedule(feed));
        let notice = combined
            .notices
            .iter()
            .find(|notice| notice.code == *code)
            .unwrap_or_else(|| panic!("{code}"));
        assert_eq!(notice.file.as_deref(), Some("feed.pb"));
        assert_eq!(notice.row, None);
        assert_eq!(notice.context["entityId"], "update-1");
    }
}

#[test]
fn vehicle_shape_distances_and_detour_scope_follow_the_observation_time() {
    use gtfs_guru_rt::proto::{alert::Effect, TimeRange};

    let mut fixture = message();
    let mut feed = schedule();
    place_vehicle(&mut fixture, &mut feed, 47.603, -122.3);
    vehicles(&mut fixture).current_stop_sequence = Some(1);
    let alerts = |end, route, direction, stop: Option<&str>| {
        let mut alerts = message();
        alerts.entity = vec![FeedEntity {
            id: "detour".into(),
            alert: Some(Alert {
                effect: Some(Effect::Detour.into()),
                impact_period: vec![TimeRange {
                    start: Some(NOW - 3),
                    end,
                }],
                informed_entity: vec![EntitySelector {
                    route_id: Some(route),
                    direction_id: Some(direction),
                    stop_id: stop.map(str::to_owned),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }];
        read_snapshot(alerts)
    };

    let check = |fixture: FeedMessage, companion| {
        let mut rt = read_snapshot(fixture);
        if let Some(alerts) = companion {
            rt = rt.with_service_alerts(alerts);
        }
        validate(rt, with_schedule(feed.clone()), DEFAULT_MAX_AGE)
    };

    for (companion, off_shape) in [
        (None, true),
        (Some(alerts(Some(NOW - 2), "route-1".into(), 0, None)), true),
        (Some(alerts(None, "route-2".into(), 0, None)), true),
        (Some(alerts(None, "route-1".into(), 1, None)), true),
        (
            Some(alerts(None, "route-1".into(), 0, Some("stop-2"))),
            true,
        ),
        (
            Some(alerts(None, "route-1".into(), 0, Some("stop-1"))),
            false,
        ),
        (Some(alerts(None, "route-1".into(), 0, None)), false),
    ] {
        let outcome = check(fixture.clone(), companion);
        let notice = outcome
            .notices
            .iter()
            .find(|notice| notice.code == "rt_vehicle_off_trip_shape");
        assert_eq!(notice.is_some(), off_shape);
        if let Some(notice) = notice {
            assert!((320.0..340.0).contains(&notice.context["distanceMeters"].as_f64().unwrap()));
            assert_eq!(notice.context["limitMeters"], 200.0);
            assert_eq!(notice.context["shapeId"], "night-shape");
            assert_eq!(notice.context["entityPath"], "entity[0].vehicle.position");
            let Some(gtfs_guru_core::NoticeGeometry::PointAndLine {
                point,
                line,
                nearest_point: Some(nearest),
            }) = &notice.geometry
            else {
                panic!("expected vehicle position, trip line and nearest point");
            };
            assert!((point.latitude - 47.603).abs() < 0.00001);
            assert_eq!(line.first().unwrap().longitude, -122.4);
            assert_eq!(line.last().unwrap().longitude, -122.2);
            assert!((nearest.longitude + 122.3).abs() < 0.00001);
            assert!(outcome.realtime.detours.is_empty());
        } else {
            let [detour] = outcome.realtime.detours.as_slice() else {
                panic!("expected one applied detour");
            };
            assert_eq!(detour.alert_id, "detour");
            assert_eq!(detour.position_count, 1);
        }
        assert!(!outcome
            .notices
            .iter()
            .any(|notice| notice.code == "rt_vehicle_outside_coverage"));
    }

    vehicles(&mut fixture).position.as_mut().unwrap().latitude = 47.601;
    assert!(!check(fixture.clone(), None)
        .notices
        .iter()
        .any(|notice| notice.code == "rt_vehicle_off_trip_shape"));

    vehicles(&mut fixture).position.as_mut().unwrap().latitude = 0.0;
    let outside = check(fixture, Some(alerts(None, "route-1".into(), 0, None)));
    assert!(outside
        .notices
        .iter()
        .any(|notice| notice.code == "rt_vehicle_outside_coverage"));
    assert!(!outside
        .notices
        .iter()
        .any(|notice| notice.code == "rt_vehicle_off_trip_shape"));
    assert!(outside.realtime.detours.is_empty());
}

#[test]
fn vehicle_positions_are_checked_against_packed_shapes() {
    let mut fixture = message();
    let mut feed = schedule();
    place_vehicle(&mut fixture, &mut feed, 47.603, -122.3);
    let shape_id = feed.trips.rows[0].shape_id.unwrap();
    let mut table = std::mem::take(&mut **feed.shapes.as_mut().unwrap());
    // Behind an invalid point is another part, farther from the vehicle.
    for (shape_pt_sequence, shape_pt_lat) in [(3, f64::NAN), (4, 48.0), (5, 48.1)] {
        table.rows.push(Shape {
            shape_id,
            shape_pt_lat,
            shape_pt_lon: -122.3,
            shape_pt_sequence,
            shape_dist_traveled: None,
        });
    }
    // As the loader leaves it.
    feed.shapes = Some(Shapes::pack(table));

    let outcome = run(fixture, with_schedule(feed));
    let notice = outcome
        .notices
        .iter()
        .find(|notice| notice.code == "rt_vehicle_off_trip_shape")
        .unwrap();
    let Some(NoticeGeometry::PointAndLine { line, .. }) = &notice.geometry else {
        panic!("expected the vehicle position and the trip line");
    };
    let longitudes: Vec<_> = line.iter().map(|point| point.longitude).collect();
    assert_eq!(longitudes, [-122.4, -122.2]);
    let shapes = outcome.schedule.unwrap().shapes.unwrap();
    assert!(!shapes.is_written_out());
}

#[test]
fn coverage_falls_back_to_stops_without_a_shape_table() {
    let mut fixture = message();
    let trip = update(&mut fixture).trip.clone();
    let vehicle = vehicles(&mut fixture);
    vehicle.trip = Some(trip);
    vehicle.position.as_mut().unwrap().latitude = 48.0;
    let mut feed = schedule();
    feed.stops.rows[0].stop_lat = Some(47.6);
    feed.stops.rows[0].stop_lon = Some(-122.3);
    let outcome = run(fixture, with_schedule(feed));
    assert!(outcome
        .notices
        .iter()
        .any(|notice| notice.code == "rt_vehicle_outside_coverage"));
    assert!(!outcome
        .notices
        .iter()
        .any(|notice| notice.code == "rt_vehicle_off_trip_shape"));
}

#[test]
fn midnight_service_date_and_calendar_exceptions() {
    let mut fixture = message();
    let mut feed = schedule();
    let service_id = feed.trips.rows[0].service_id;
    let friday = GtfsDate::parse("20261204").unwrap();
    let saturday = GtfsDate::parse("20261205").unwrap();
    feed.calendar_dates
        .get_or_insert_with(Default::default)
        .rows
        .extend([
            CalendarDate {
                service_id,
                date: friday,
                exception_type: ExceptionType::Removed,
            },
            CalendarDate {
                service_id,
                date: saturday,
                exception_type: ExceptionType::Added,
            },
        ]);
    let removed = run(fixture.clone(), with_schedule(feed.clone()));
    assert!(removed
        .notices
        .iter()
        .any(|notice| notice.code == "rt_trip_service_inactive"));
    update(&mut fixture).trip.start_date = Some(saturday.to_string());
    assert!(run(fixture, with_schedule(feed)).notices.is_empty());
}

#[test]
fn cancelled_and_new_trips_and_stop_reassignments_follow_rt_semantics() {
    let mut fixture = message();
    update(&mut fixture).trip.schedule_relationship = Some(TripRelationship::Canceled.into());
    update(&mut fixture).stop_time_update.clear();
    assert!(run(fixture, with_schedule(schedule())).notices.is_empty());

    let mut fixture = message();
    update(&mut fixture).trip.schedule_relationship = Some(TripRelationship::New.into());
    update(&mut fixture).trip.trip_id = Some("extra-trip".into());
    assert!(run(fixture, with_schedule(schedule())).notices.is_empty());

    let mut fixture = message();
    stop(&mut fixture).stop_id = Some("stop-2".into());
    stop(&mut fixture).stop_time_properties = Some(
        gtfs_guru_rt::proto::trip_update::stop_time_update::StopTimeProperties {
            assigned_stop_id: Some("stop-2".into()),
            ..Default::default()
        },
    );
    assert!(run(fixture, with_schedule(schedule())).notices.is_empty());
}

#[test]
fn incomplete_schedule_keeps_available_checks_without_inventing_missing_references() {
    use gtfs_guru_core::{feed::STOPS_FILE, TableStatus};
    let mut feed = schedule();
    feed.stops.rows.clear();
    feed.table_statuses
        .insert(STOPS_FILE, TableStatus::ParseError);
    let mut fixture = message();
    stop(&mut fixture).stop_sequence = Some(100);
    let outcome = run(fixture, with_schedule(feed));
    assert_eq!(outcome.realtime.schedule_status, ScheduleStatus::Partial);
    let codes: Vec<_> = outcome
        .notices
        .iter()
        .map(|notice| notice.code.as_str())
        .collect();
    assert!(codes.contains(&"rt_unknown_stop_sequence"));
    assert!(!codes.contains(&"rt_unknown_stop_id"));
}

const E017: &str = "rt_changed_feed_same_timestamp";
const E018: &str = "rt_header_timestamp_decreased";
const E047: &str = "rt_vehicle_id_pairing_mismatch";

#[test]
fn sequence_rules_follow_capture_order_and_compare_wire_content() {
    let at = DateTime::<Utc>::from_timestamp(NOW as i64, 0).unwrap();
    let cases = [
        (Some(NOW), Some(NOW), false, None),
        (Some(NOW), Some(NOW), true, Some(E017)),
        (Some(NOW), Some(NOW - 1), false, Some(E018)),
        (Some(NOW), Some(NOW + 1), true, None),
        (None, Some(NOW), true, None),
        (Some(NOW), None, true, None),
        (Some(0), Some(NOW), true, None),
        (Some(NOW), Some(0), true, None),
        (Some(0), Some(0), true, None),
    ];
    for (before, now, extended, expected) in cases {
        let mut frame = message();
        frame.header.timestamp = before;
        let previous =
            RtFeed::from_reader(frame.encode_to_vec().as_slice(), "first.pb".into(), at).unwrap();
        frame.header.timestamp = now;
        let mut wire = frame.encode_to_vec();
        if extended {
            // Unknown varint field 1000, discarded by the generated Rust type.
            wire.extend_from_slice(&[0xc0, 0x3e, 0x01]);
        }
        let current = RtFeed::from_reader(wire.as_slice(), "second.pb".into(), at).unwrap();
        let result =
            gtfs_guru_rt::validate_with_previous(current, Some(&previous), None, DEFAULT_MAX_AGE);
        let sequence: Vec<_> = result
            .notices
            .iter()
            .filter(|n| matches!(n.code.as_str(), E017 | E018))
            .collect();
        assert_eq!(
            sequence.iter().map(|n| n.code.as_str()).collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        if let Some(notice) = sequence.first() {
            assert_eq!(notice.context["previousSource"], "first.pb");
            assert_eq!(notice.context["previousTimestamp"].as_u64(), before);
            assert_eq!(notice.context["timestamp"].as_u64(), now);
            assert_eq!(notice.context["entityPath"], "header.timestamp");
            assert_eq!(notice.file.as_deref(), Some("second.pb"));
        }
    }
}

#[test]
fn exported_notice_catalog_covers_every_tested_rule() {
    let catalog = gtfs_guru_rt::notice_schema();
    let covered: BTreeSet<_> = RT_CASES
        .iter()
        .map(|(code, _)| *code)
        .chain(CROSS_CASES.iter().map(|(code, _)| *code))
        .chain([E017, E018, E047])
        .collect();
    assert_eq!(
        catalog.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        covered
    );
    assert_eq!(catalog[E017].canonical_rule_id.as_deref(), Some("E017"));
    assert_eq!(catalog[E018].canonical_rule_id.as_deref(), Some("E018"));
    assert_eq!(catalog[E047].canonical_rule_id.as_deref(), Some("E047"));
    assert_eq!(
        catalog["rt_unknown_trip_id"].canonical_rule_id.as_deref(),
        Some("E003")
    );
}

#[test]
fn malformed_and_oversized_messages_are_rejected() {
    let at = DateTime::<Utc>::from_timestamp(NOW as i64, 0).unwrap();
    assert!(RtFeed::from_reader(&[255][..], "malformed.pb".into(), at).is_err());
    let reader = std::io::Read::take(
        std::io::repeat(0),
        gtfs_guru_rt::MAX_MESSAGE_BYTES as u64 + 1,
    );
    let result = RtFeed::from_reader(reader, "oversized.pb".into(), at);
    assert!(result.err().unwrap().to_string().contains("exceeds"));
}
