//! Memory over several validations. The tests of one file share a module, whose
//! memory never shrinks, so this one has a file of its own.

#![cfg(target_arch = "wasm32")]

use std::io::{Cursor, Write};

use wasm_bindgen_test::*;

use gtfs_guru_wasm::validate_gtfs;

/// A feed whose stop times take most of the memory.
fn feed() -> Vec<u8> {
    let stops: String = (10..60)
        .map(|stop| format!("S{stop},Stop {stop},48.{stop},2.3\n"))
        .collect();
    let trips: String = (0..1000).map(|trip| format!("R,C,T{trip}\n")).collect();
    let stop_times: String = (0..1000)
        .flat_map(|trip| (10..60).map(move |stop| (trip, stop)))
        .map(|(trip, stop)| format!("T{trip},08:{stop}:00,08:{stop}:00,S{stop},{stop}\n"))
        .collect();
    let files = [
        (
            "agency.txt",
            "agency_id,agency_name,agency_url,agency_timezone\n",
            "A,Agency,https://example.com,Europe/Paris\n",
        ),
        ("stops.txt", "stop_id,stop_name,stop_lat,stop_lon\n", &stops),
        (
            "routes.txt",
            "route_id,agency_id,route_short_name,route_type\n",
            "R,A,1,3\n",
        ),
        (
            "calendar_dates.txt",
            "service_id,date,exception_type\n",
            "C,20260601,1\n",
        ),
        ("trips.txt", "route_id,service_id,trip_id\n", &trips),
        (
            "stop_times.txt",
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n",
            &stop_times,
        ),
    ];
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, header, rows) in files {
        writer
            .start_file(name, zip::write::FileOptions::default())
            .unwrap();
        writer.write_all(header.as_bytes()).unwrap();
        writer.write_all(rows.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[wasm_bindgen_test]
fn test_next_feed_fits_into_the_memory_of_the_last() {
    let archive = feed();
    let memory_after_validating = |archive| {
        validate_gtfs(archive, None, None, None).expect("Validation should not fail");
        core::arch::wasm32::memory_size(0) * 65536
    };

    let first = memory_after_validating(archive.clone());
    let second = memory_after_validating(archive);
    assert!(
        second - first < 1024 * 1024,
        "The second validation should not need more memory, but it grew from {first} to {second}"
    );
}
