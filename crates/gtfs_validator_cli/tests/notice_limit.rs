use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

const UNUSED_STOPS: usize = 1200;
const CODE: &str = "stop_without_stop_time";

fn write_feed(dir: &Path) {
    let mut stops = String::from("stop_id,stop_name,stop_lat,stop_lon\n");
    for stop in 0..UNUSED_STOPS + 2 {
        writeln!(stops, "S{stop},Stop number {stop},52.{stop:04},13.4").unwrap();
    }
    for (name, contents) in [
        (
            "agency.txt",
            "agency_id,agency_name,agency_url,agency_timezone\nA,Agency,https://example.com,Europe/Berlin\n",
        ),
        ("stops.txt", stops.as_str()),
        (
            "routes.txt",
            "route_id,agency_id,route_short_name,route_type\nR,A,1,3\n",
        ),
        ("trips.txt", "route_id,service_id,trip_id\nR,W,T\n"),
        (
            "stop_times.txt",
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nT,08:00:00,08:00:00,S0,1\nT,08:05:00,08:05:00,S1,2\n",
        ),
        (
            "calendar.txt",
            "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nW,1,1,1,1,1,0,0,20260101,20261231\n",
        ),
    ] {
        fs::write(dir.join(name), contents).unwrap();
    }
}

fn run(feed: &Path, out: &Path, extra: &[&str]) -> Value {
    let status = Command::new(env!("CARGO_BIN_EXE_gtfs-guru"))
        .arg("-i")
        .arg(feed)
        .arg("-o")
        .arg(out)
        .args(["-d", "2026-06-01", "--skip_validator_update"])
        .args(extra)
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap()
}

/// Plain runs store only the notices the reports list; SARIF needs them all.
#[test]
fn bounded_storage_leaves_reports_unchanged_and_sarif_complete() {
    let dir = tempfile::tempdir().unwrap();
    let feed = dir.path().join("feed");
    fs::create_dir(&feed).unwrap();
    write_feed(&feed);

    let bounded = run(&feed, &dir.path().join("bounded"), &[]);
    let full_dir = dir.path().join("full");
    let full = run(&feed, &full_dir, &["--sarif", "report.sarif"]);

    assert_eq!(bounded["notices"], full["notices"]);
    let group = bounded["notices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["code"] == CODE)
        .unwrap();
    assert_eq!(group["totalNotices"], UNUSED_STOPS);
    assert_eq!(group["sampleNotices"].as_array().unwrap().len(), 1000);

    let sarif: Value =
        serde_json::from_slice(&fs::read(full_dir.join("report.sarif")).unwrap()).unwrap();
    let listed = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|result| result["ruleId"] == CODE)
        .count();
    assert_eq!(listed, UNUSED_STOPS);
}
