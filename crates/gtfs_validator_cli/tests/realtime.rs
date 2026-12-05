use std::fs;
use std::path::Path;
use std::process::Command;

use gtfs_guru_rt::proto::{
    trip_descriptor::ScheduleRelationship, FeedEntity, FeedHeader, FeedMessage, TripDescriptor,
    TripUpdate, VehicleDescriptor,
};
use prost::Message;
use serde_json::Value;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gtfs-guru"))
}

fn write_inputs(dir: &Path) {
    let feed = dir.join("schedule");
    fs::create_dir(&feed).unwrap();
    for (name, csv) in [
        ("agency.txt", "agency_id,agency_name,agency_url,agency_timezone\nmetro,Metro,https://example.com,America/Los_Angeles\n"),
        ("routes.txt", "route_id,agency_id,route_short_name,route_type\nroute,metro,1,3\n"),
        ("trips.txt", "route_id,service_id,trip_id\nroute,service,trip\n"),
        ("stops.txt", "stop_id,stop_name,stop_lat,stop_lon\nstop,,47.6,-122.3\n"),
        ("stop_times.txt", "trip_id,stop_id,stop_sequence,arrival_time,departure_time\ntrip,stop,1,25:10:00,25:10:00\n"),
        ("calendar_dates.txt", "service_id,date,exception_type\nservice,20261204,1\n"),
    ] {
        fs::write(feed.join(name), csv).unwrap();
    }
    let timestamp = 1_796_482_901;
    let message = FeedMessage {
        header: FeedHeader {
            gtfs_realtime_version: "2.0".into(),
            incrementality: Some(0),
            timestamp: Some(timestamp),
            ..Default::default()
        },
        entity: vec![FeedEntity {
            id: "canceled-trip".into(),
            trip_update: Some(TripUpdate {
                trip: TripDescriptor {
                    trip_id: Some("missing-trip".into()),
                    schedule_relationship: Some(ScheduleRelationship::Canceled.into()),
                    ..Default::default()
                },
                timestamp: Some(timestamp),
                vehicle: Some(VehicleDescriptor {
                    id: Some("bus-1".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    fs::write(dir.join("tripupdates.pb"), message.encode_to_vec()).unwrap();
}

fn json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn combined_report_and_exit_status_include_both_feeds() {
    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    let result = cli()
        .current_dir(dir.path())
        .args([
            "rt",
            "--rt",
            "tripupdates.pb",
            "-i",
            "schedule",
            "--rt-at",
            "2026-12-05T15:01:56Z",
            "-o",
            "out",
            "--sarif",
            "rt.sarif.json",
            "--fail-on",
            "error",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");

    let out = dir.path().join("out");
    let report = json(&out.join("report.json"));
    assert_eq!(report["summary"]["realtime"]["scheduleStatus"], "checked");
    assert_eq!(report["summary"]["realtime"]["entityCount"], 1);
    let notices = report["notices"].as_array().unwrap();
    assert!(notices
        .iter()
        .any(|notice| notice["code"] == "missing_stop_name"));
    let rt = notices
        .iter()
        .find(|notice| notice["code"] == "rt_unknown_trip_id")
        .unwrap();
    assert_eq!(rt["totalNotices"], 1);
    assert_eq!(rt["sampleNotices"][0]["entityId"], "canceled-trip");
    assert_eq!(rt["sampleNotices"][0]["tripId"], "missing-trip");
    assert!(rt["sampleNotices"][0].get("csvRowNumber").is_none());

    let html = fs::read_to_string(out.join("report.html")).unwrap();
    assert!(html.contains("GTFS Schedule and Realtime Validation Report"));
    assert!(html.contains("rt_unknown_trip_id"));
    assert!(html.contains("missing_stop_name"));
    let sarif = json(&out.join("rt.sarif.json"));
    let findings = sarif["runs"][0]["results"].as_array().unwrap();
    assert!(findings
        .iter()
        .any(|finding| finding["ruleId"] == "missing_stop_name"));
    assert!(findings
        .iter()
        .any(|finding| finding["ruleId"] == "rt_unknown_trip_id"));
    assert_eq!(
        json(&out.join("system_errors.json"))["notices"],
        serde_json::json!([])
    );
}

#[test]
fn realtime_only_stdout_reports_skipped_checks_and_applies_freshness() {
    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    let result = cli()
        .current_dir(dir.path())
        .args([
            "rt",
            "--rt",
            "tripupdates.pb",
            "--no-static",
            "--rt-at",
            "2026-12-05T15:01:56Z",
            "--rt-max-age",
            "10",
            "--stdout",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        report["summary"]["realtime"]["scheduleStatus"],
        "notProvided"
    );
    assert_eq!(report["summary"]["realtime"]["crossChecksSkipped"], 12);
    let notices = report["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["code"], "rt_stale_feed");
}

#[test]
fn cli_requires_an_explicit_schedule_choice() {
    let result = cli()
        .args(["rt", "--rt", "tripupdates.pb", "--stdout"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("--no-static"));
}
