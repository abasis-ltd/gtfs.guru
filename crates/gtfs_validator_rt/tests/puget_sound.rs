use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use gtfs_guru_core::{
    default_runner, set_validation_date, validate_input, GtfsInput, NoticeSeverity,
};
use gtfs_guru_report::ScheduleStatus;
use gtfs_guru_rt::proto::{trip_descriptor::ScheduleRelationship, FeedMessage};
use gtfs_guru_rt::{validate, RtFeed, DEFAULT_MAX_AGE};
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
