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

fn inspect(dir: &Path, path: &str) -> std::process::Output {
    cli()
        .current_dir(dir)
        .args(["rt", "inspect", "--rt", "tripupdates.pb", "--path", path])
        .output()
        .unwrap()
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
    let path = "entity[0].trip_update.trip.trip_id";
    assert_eq!(rt["sampleNotices"][0]["entityPath"], path);
    assert_eq!(rt["sampleNotices"][0]["fieldName"], "trip.trip_id");
    assert!(rt["sampleNotices"][0].get("csvRowNumber").is_none());
    let inspected = inspect(
        dir.path(),
        rt["sampleNotices"][0]["entityPath"].as_str().unwrap(),
    );
    assert!(inspected.status.success(), "{inspected:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&inspected.stdout).unwrap(),
        "missing-trip"
    );

    let html = fs::read_to_string(out.join("report.html")).unwrap();
    assert!(html.contains("GTFS Schedule and Realtime Validation Report"));
    assert!(html.contains("rt_unknown_trip_id"));
    assert!(html.contains("missing_stop_name"));
    assert!(html.contains(path));
    let sarif = json(&out.join("rt.sarif.json"));
    let findings = sarif["runs"][0]["results"].as_array().unwrap();
    assert!(findings
        .iter()
        .any(|finding| finding["ruleId"] == "missing_stop_name"));
    let rt_finding = findings
        .iter()
        .find(|finding| finding["ruleId"] == "rt_unknown_trip_id")
        .unwrap();
    assert!(rt_finding["message"]["text"]
        .as_str()
        .unwrap()
        .contains(path));
    assert_eq!(
        json(&out.join("system_errors.json"))["notices"],
        serde_json::json!([])
    );
}

#[test]
fn synchronized_report_checks_all_files_and_inspects_both_sides_of_e047() {
    use gtfs_guru_rt::proto::{Alert, EntitySelector, VehiclePosition};

    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    let update_path = dir.path().join("tripupdates.pb");
    let mut updates = FeedMessage::decode(fs::read(&update_path).unwrap().as_slice()).unwrap();
    let update = updates.entity[0].trip_update.as_mut().unwrap();
    update.trip.trip_id = Some("trip".into());
    update.trip.schedule_relationship = Some(ScheduleRelationship::Scheduled.into());
    let positions = FeedMessage {
        header: updates.header.clone(),
        entity: vec![FeedEntity {
            id: "position-record".into(),
            vehicle: Some(VehiclePosition {
                trip: Some(update.trip.clone()),
                vehicle: Some(VehicleDescriptor {
                    id: Some("bus-2".into()),
                    ..Default::default()
                }),
                timestamp: updates.header.timestamp,
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    let alerts = FeedMessage {
        header: updates.header.clone(),
        entity: vec![FeedEntity {
            id: "alert-record".into(),
            alert: Some(Alert {
                informed_entity: vec![EntitySelector {
                    stop_id: Some("absent-alert-stop".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    fs::write(update_path, updates.encode_to_vec()).unwrap();
    fs::write(dir.path().join("positions.pb"), positions.encode_to_vec()).unwrap();
    fs::write(dir.path().join("alerts.pb"), alerts.encode_to_vec()).unwrap();

    let result = cli()
        .current_dir(dir.path())
        .args([
            "rt",
            "--trip-updates",
            "tripupdates.pb",
            "--vehicle-positions",
            "positions.pb",
            "--service-alerts",
            "alerts.pb",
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
    let summary = &report["summary"]["realtime"];
    assert_eq!(summary["entityCount"], 3);
    assert_eq!(summary["streams"][0]["role"], "tripUpdates");
    assert_eq!(summary["streams"][1]["role"], "vehiclePositions");
    assert_eq!(summary["streams"][2]["role"], "serviceAlerts");
    assert_eq!(summary["vehicleIdConsistency"]["comparedPairs"], 1);
    assert_eq!(summary["vehicleIdConsistency"]["mismatchedPairs"], 1);
    let notices = report["notices"].as_array().unwrap();
    let mismatch = notices
        .iter()
        .find(|notice| notice["code"] == "rt_vehicle_id_pairing_mismatch")
        .unwrap();
    assert_eq!(mismatch["totalNotices"], 1);
    let sample = &mismatch["sampleNotices"][0];
    assert_eq!(sample["filename"], "tripupdates.pb");
    assert_eq!(sample["vehicleId"], "bus-1");
    assert_eq!(sample["entityPath"], "entity[0].trip_update.vehicle.id");
    assert_eq!(sample["relatedFilename"], "positions.pb");
    assert_eq!(sample["relatedVehicleId"], "bus-2");
    assert_eq!(sample["relatedEntityPath"], "entity[0].vehicle.vehicle.id");
    assert!(notices
        .iter()
        .any(|notice| notice["code"] == "rt_alert_unknown_entity"
            && notice["sampleNotices"][0]["filename"] == "alerts.pb"));

    let html = fs::read_to_string(out.join("report.html")).unwrap();
    assert!(html.contains("Vehicle ID consistency"));
    assert!(html.contains("E047 · Vehicle ID mismatch"));
    let pairs = html.split_once("<ul class='vehicle-id-pairs'>").unwrap().1;
    let pairs = pairs.split_once("</ul>").unwrap().0;
    assert!(!pairs.contains("<table"));
    for (stream, id) in [("Trip Updates", "bus-1"), ("Vehicle Positions", "bus-2")] {
        let heading = format!("<h4>{stream}</h4>");
        let source = pairs.split_once(&heading).unwrap().1;
        let source = source.split_once("</div>").unwrap().0;
        assert!(source.contains(&format!("<code class='vehicle-id-value'>{id}</code>")));
        assert!(source.contains(&format!(
            "aria-label='View {stream} record'>View record</button><template>"
        )));
    }
    for (path, filename) in [
        ("entity[0].trip_update.vehicle.id", "tripupdates.pb"),
        ("entity[0].vehicle.vehicle.id", "positions.pb"),
        ("entity[0].alert.informed_entity[0].stop_id", "alerts.pb"),
    ] {
        assert!(html.contains(&format!(
            "<template><code>{path}</code><p>Source <code>{filename}</code>"
        )));
    }

    let sarif = json(&out.join("rt.sarif.json"));
    let findings = sarif["runs"][0]["results"].as_array().unwrap();
    assert!(findings
        .iter()
        .any(|finding| finding["ruleId"] == "rt_vehicle_id_pairing_mismatch"));
}

#[test]
fn html_embeds_the_stop_record_for_a_departure_before_arrival() {
    use gtfs_guru_rt::proto::trip_update::{StopTimeEvent, StopTimeUpdate};

    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    let path = dir.path().join("tripupdates.pb");
    let mut feed = FeedMessage::decode(fs::read(&path).unwrap().as_slice()).unwrap();
    let update = feed.entity[0].trip_update.as_mut().unwrap();
    update.stop_time_update = vec![StopTimeUpdate {
        stop_id: Some("<Terminal & Park>".into()),
        arrival: Some(StopTimeEvent {
            time: Some(1796483000),
            ..Default::default()
        }),
        departure: Some(StopTimeEvent {
            time: Some(1796482990),
            ..Default::default()
        }),
        ..Default::default()
    }];
    fs::write(&path, feed.encode_to_vec()).unwrap();
    let status = cli()
        .current_dir(dir.path())
        .args([
            "rt",
            "--rt",
            "tripupdates.pb",
            "--no-static",
            "--rt-at",
            "2026-12-05T15:01:56Z",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let html = fs::read_to_string(dir.path().join("out/report.html")).unwrap();
    let path = "entity[0].trip_update.stop_time_update[0].departure.time";
    let (_, after) = html
        .split_once(&format!("<template><code>{path}</code>"))
        .unwrap();
    let (record, _) = after.split_once("</template>").unwrap();
    for expected in [
        "missing-trip",
        "&lt;Terminal &amp; Park&gt;",
        "&quot;arrival&quot;",
        "1796483000",
        "&quot;departure&quot;",
        "1796482990",
    ] {
        assert!(record.contains(expected), "{record}");
    }
}

#[test]
fn previous_snapshot_adds_one_error_to_the_current_report() {
    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    let original = fs::read(dir.path().join("tripupdates.pb")).unwrap();
    let mut current = FeedMessage::decode(original.as_slice()).unwrap();
    current.entity[0].id = "updated".into();
    fs::write(dir.path().join("second.pb"), current.encode_to_vec()).unwrap();

    let result = cli()
        .current_dir(dir.path())
        .args([
            "rt",
            "--previous-rt",
            "tripupdates.pb",
            "--rt",
            "second.pb",
            "--no-static",
            "--rt-at",
            "2026-12-05T15:01:56Z",
            "--fail-on",
            "error",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report = json(&dir.path().join("out/report.json"));
    let summary = &report["summary"]["realtime"];
    assert_eq!(summary["previousSource"], "tripupdates.pb");
    assert_eq!(summary["previousTimestamp"], summary["timestamp"]);
    let notices = report["notices"].as_array().unwrap();
    let finding = notices
        .iter()
        .find(|n| n["code"] == "rt_changed_feed_same_timestamp")
        .unwrap();
    assert_eq!(finding["totalNotices"], 1);
    let sample = &finding["sampleNotices"][0];
    assert_eq!(sample["filename"], "second.pb");
    assert_eq!(sample["entityPath"], "header.timestamp");
    assert_eq!(sample["previousTimestamp"], summary["timestamp"]);
    assert_eq!(sample["previousSource"], "tripupdates.pb");
}

#[test]
fn inspect_resolves_messages_lists_and_unset_fields() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    for (path, expected) in [
        ("header.timestamp", json!("1796482901")),
        ("header.incrementality", json!("FULL_DATASET")),
        (
            "entity[0].trip_update.trip",
            json!({"trip_id": "missing-trip", "schedule_relationship": "CANCELED"}),
        ),
        ("entity[0].vehicle.vehicle.id", Value::Null),
        ("entity[0].trip_update.stop_time_update", json!([])),
    ] {
        let result = inspect(dir.path(), path);
        assert!(result.status.success(), "{path}: {result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            expected,
            "{path}"
        );
    }

    let result = inspect(dir.path(), "entity");
    assert!(result.status.success(), "{result:?}");
    let entities: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(entities.as_array().unwrap().len(), 1);
    assert_eq!(entities[0]["id"], "canceled-trip");
}

#[test]
fn inspect_errors_are_written_to_stderr_without_json() {
    let dir = tempfile::tempdir().unwrap();
    write_inputs(dir.path());
    for (path, diagnostic) in [
        ("entity[1].id", "out of bounds"),
        ("entity[0].missing_field", "unknown protobuf field"),
        ("entity[-1]", "invalid index"),
        ("entity[0].", "invalid protobuf field"),
        ("entity.id", "requires an index"),
        ("header[0]", "is not repeated"),
        ("header.timestamp.timezone", "has no child fields"),
    ] {
        let result = inspect(dir.path(), path);
        assert_eq!(result.status.code(), Some(1), "{path}: {result:?}");
        assert!(result.stdout.is_empty(), "{path}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{path}: {result:?}"
        );
    }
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
    assert_eq!(report["summary"]["realtime"]["crossChecksSkipped"], 14);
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
