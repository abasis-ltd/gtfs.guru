use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use gtfs_guru_core::{
    default_runner, set_validation_date, validate_input, GtfsInput, NoticeContainer, NoticeSeverity,
};
use gtfs_guru_report::ScheduleStatus;
use gtfs_guru_rt::proto::{trip_descriptor::ScheduleRelationship, FeedMessage};
use gtfs_guru_rt::{validate, validate_synchronized, RtFeed, DEFAULT_MAX_AGE};
use prost::Message;

#[test]
#[ignore = "requires the archived King County Metro pair; see docs/rt-mvp.md"]
fn archived_king_county_metro_pair() {
    let dir = std::env::var_os("GTFS_GURU_PUGET_SOUND_DIR").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../benchmark-feeds/puget-sound/2026-12-05T150156Z")
        },
        PathBuf::from,
    );
    let snapshot = fs::read(dir.join("tripupdates.pb")).expect("read archived Trip Updates");
    let schedule = GtfsInput::from_path(dir.join("static.zip")).expect("open archived schedule");
    let capture_time = "2026-12-05T15:01:56Z".parse::<DateTime<Utc>>().unwrap();
    let _date = set_validation_date(Some(capture_time.date_naive()));
    let schedule = validate_input(&schedule, &default_runner());
    let feed = schedule.feed.as_ref().unwrap();
    let info = &feed.feed_info.as_ref().unwrap().rows[0];
    assert_eq!(info.feed_version.as_deref(), Some("FAL26-161.6"));

    let source = "King County Metro Trip Updates".to_string();
    let rt = RtFeed::from_reader(snapshot.as_slice(), source.clone(), capture_time).unwrap();
    let mut outcome = validate(rt, Some(schedule), DEFAULT_MAX_AGE);
    assert_eq!(outcome.realtime.schedule_status, ScheduleStatus::Checked);
    assert_eq!(outcome.realtime.version, "2.0");
    assert_eq!(outcome.realtime.timestamp, Some(1_796_482_901));
    assert_eq!(outcome.realtime.entity_count, 711);
    for (code, severity, total) in [
        ("rt_missing_entity_timestamp", NoticeSeverity::Warning, 437),
        ("rt_missing_vehicle_id", NoticeSeverity::Warning, 435),
        (
            "rt_missing_schedule_relationship",
            NoticeSeverity::Warning,
            1_422,
        ),
        ("rt_non_increasing_stop_times", NoticeSeverity::Error, 28),
    ] {
        assert_eq!(outcome.notices.group_total(code, severity), total, "{code}");
    }
    assert_eq!(outcome.notices.severity_counts().0, 28);
    assert!(outcome
        .notices
        .iter()
        .any(|notice| notice.code == "expired_calendar"));

    // Positive control on the same captured bytes: replacing one known trip ID
    // must produce a cross-reference error with the changed ID in the evidence.
    let mut modified = FeedMessage::decode(snapshot.as_slice()).unwrap();
    let update = modified
        .entity
        .iter_mut()
        .filter_map(|entity| entity.trip_update.as_mut())
        .find(|update| {
            update.trip.schedule_relationship() == ScheduleRelationship::Scheduled
                && update
                    .trip
                    .trip_id
                    .as_ref()
                    .is_some_and(|id| !id.is_empty())
        })
        .expect("captured scheduled trip update");
    let unknown = "test-trip-id-missing-from-king-county-schedule";
    update.trip.trip_id = Some(unknown.to_string());
    let bytes = modified.encode_to_vec();
    let rt = RtFeed::from_reader(bytes.as_slice(), source, capture_time).unwrap();
    let combined = validate(
        rt,
        Some(gtfs_guru_core::ValidationOutcome {
            feed: outcome.schedule.take(),
            notices: gtfs_guru_core::NoticeContainer::new(),
        }),
        DEFAULT_MAX_AGE,
    );
    let notice = combined
        .notices
        .iter()
        .find(|notice| notice.code == "rt_unknown_trip_id")
        .unwrap();
    assert_eq!(notice.context["tripId"], unknown);
}

#[test]
#[ignore = "requires the synchronized King County Metro snapshots; see docs/rt-mvp.md"]
fn synchronized_king_county_metro_vehicle_ids() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benchmark-feeds/puget-sound");
    let capture = root.join("2026-12-05T183430Z");
    let capture_time = "2026-12-05T18:34:30Z".parse::<DateTime<Utc>>().unwrap();
    let _date = set_validation_date(Some(capture_time.date_naive()));
    let input = GtfsInput::from_path(root.join("2026-12-05T150156Z/static.zip")).unwrap();
    let read = |name: &str| {
        RtFeed::from_reader(
            fs::File::open(capture.join(name)).unwrap(),
            name.to_owned(),
            capture_time,
        )
        .unwrap()
    };
    let mut baseline = validate_synchronized(
        read("tripupdates.pb"),
        read("vehiclepositions.pb"),
        read("alerts.pb"),
        Some(validate_input(&input, &default_runner())),
        DEFAULT_MAX_AGE,
    );
    assert_eq!(baseline.realtime.entity_count, 1385);
    let pairs = baseline.realtime.vehicle_id_consistency.unwrap();
    assert_eq!(pairs.header_skew_seconds, Some(0));
    assert_eq!(pairs.matching_pairs, 402);
    assert_eq!(pairs.mismatched_pairs, 0);
    assert_eq!(pairs.unpaired_vehicle_positions, 0);
    assert_eq!(pairs.unpaired_trip_updates, 496);
    assert_eq!(pairs.skipped_trip_updates, 7);
    assert_eq!(baseline.realtime.detours[0].alert_id, "98487");
    assert_eq!(baseline.realtime.detours[0].position_count, 2);

    let bytes = fs::read(capture.join("vehiclepositions.pb")).unwrap();
    let mut positions = FeedMessage::decode(bytes.as_slice()).unwrap();
    let vehicle = positions
        .entity
        .iter_mut()
        .filter_map(|entity| {
            entity
                .vehicle
                .as_mut()
                .and_then(|position| position.vehicle.as_mut())
        })
        .find(|vehicle| vehicle.id.as_deref() == Some("7050"))
        .expect("captured vehicle 7050");
    vehicle.id = Some("different-vehicle".into());
    let changed = positions.encode_to_vec();
    let outcome = validate_synchronized(
        read("tripupdates.pb"),
        RtFeed::from_reader(
            changed.as_slice(),
            "changed-positions.pb".into(),
            capture_time,
        )
        .unwrap(),
        read("alerts.pb"),
        Some(gtfs_guru_core::ValidationOutcome {
            feed: baseline.schedule.take(),
            notices: NoticeContainer::new(),
        }),
        DEFAULT_MAX_AGE,
    );
    let pairs = outcome.realtime.vehicle_id_consistency.unwrap();
    assert_eq!(pairs.matching_pairs, 401);
    assert_eq!(pairs.mismatched_pairs, 1);
    assert_eq!(
        outcome
            .notices
            .group_total("rt_vehicle_id_pairing_mismatch", NoticeSeverity::Error),
        1,
    );
    let error = outcome
        .notices
        .iter()
        .find(|notice| notice.code == "rt_vehicle_id_pairing_mismatch")
        .unwrap();
    assert_eq!(error.context["vehicleId"], "7050");
    assert_eq!(error.context["relatedVehicleId"], "different-vehicle");
    assert_eq!(error.context["relatedFilename"], "changed-positions.pb");
}
