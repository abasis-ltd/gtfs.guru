//! WASM integration tests
//!
//! Run with: wasm-pack test --node
//! Or for browser: wasm-pack test --headless --chrome

#![cfg(target_arch = "wasm32")]

use std::io::{Cursor, Write};

use wasm_bindgen_test::*;

use gtfs_guru_wasm::{diff_gtfs, init, validate_gtfs, validate_gtfs_json, version};

/// An uncompressed archive in a buffer of `capacity` bytes, so that building it
/// leaves no free memory behind that could hide a copy.
fn archive(files: &[(&str, &[u8])], capacity: usize) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(capacity)));
    let options =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, content) in files {
        writer.start_file(*name, options).unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[wasm_bindgen_test]
fn test_init() {
    // Should not panic
    init();
}

#[wasm_bindgen_test]
fn test_version() {
    let v = version();
    assert!(!v.is_empty(), "Version should not be empty");
    assert!(v.contains('.'), "Version should contain a dot");
}

#[wasm_bindgen_test]
fn test_validate_empty_bytes() {
    let result = validate_gtfs(Vec::new(), None, None, None).expect("Validation should not fail");
    // Empty bytes should produce errors
    assert!(
        result.error_count() > 0,
        "Empty input should produce errors"
    );
    assert!(!result.is_valid(), "Empty input should not be valid");
}

#[wasm_bindgen_test]
fn test_validate_invalid_zip() {
    let invalid_data = vec![0u8; 100];
    let result = validate_gtfs(invalid_data, None, None, None).expect("Validation should not fail");
    // Invalid ZIP should produce errors
    assert!(
        result.error_count() > 0,
        "Invalid ZIP should produce errors"
    );
    assert!(!result.is_valid(), "Invalid ZIP should not be valid");
}

#[wasm_bindgen_test]
fn test_validate_with_country_code() {
    // Should handle country code without panicking
    let result = validate_gtfs(Vec::new(), Some("US".to_string()), None, None)
        .expect("Validation should not fail");
    assert!(result.error_count() > 0);
}

#[wasm_bindgen_test]
fn test_validate_json_returns_valid_json() {
    let json = validate_gtfs_json(Vec::new(), None, None).expect("Validation should not fail");
    // Should be valid JSON (at minimum an empty array or error object)
    assert!(
        json.starts_with('[') || json.starts_with('{'),
        "Should return valid JSON"
    );
}

#[wasm_bindgen_test]
fn test_validation_result_accessors() {
    let result = validate_gtfs(Vec::new(), None, None, None).expect("Validation should not fail");

    // All accessors should work without panic
    let _ = result.json();
    let _ = result.error_count();
    let _ = result.warning_count();
    let _ = result.info_count();
    let _ = result.is_valid();
}

#[wasm_bindgen_test]
fn test_json_parseable() {
    let result = validate_gtfs(Vec::new(), None, None, None).expect("Validation should not fail");
    let json = result.json();

    // JSON should be parseable
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&json);
    assert!(parsed.is_ok(), "JSON should be parseable: {}", json);
}

#[wasm_bindgen_test]
fn test_html_report_can_be_left_out() {
    let validate = |include_html| {
        validate_gtfs(Vec::new(), None, None, include_html).expect("Validation should not fail")
    };

    let with_html = validate(None);
    assert!(with_html.html().starts_with("<!DOCTYPE html>"));

    let without_html = validate(Some(false));
    assert!(without_html.html().is_empty());
    assert_eq!(without_html.json(), with_html.json());
}

#[wasm_bindgen_test]
fn test_archive_is_held_once() {
    const NOTES_BYTES: usize = 32 * 1024 * 1024;
    let notes = vec![b'a'; NOTES_BYTES];
    let bytes = archive(
        &[
            ("stops.txt", b"stop_id,stop_name\n1,A\n"),
            ("notes.txt", &notes),
        ],
        NOTES_BYTES + 1024,
    );

    // `notes` is still allocated here. A freed block of that size could hold a
    // copy without the memory growing.
    let before = core::arch::wasm32::memory_size(0) * 65536;
    let result = validate_gtfs(bytes, None, None, None).expect("Validation should not fail");
    let grown = core::arch::wasm32::memory_size(0) * 65536 - before;

    assert!(result.json().contains("unknown_file"));
    assert!(grown < NOTES_BYTES / 2, "WASM memory grew by {grown} bytes");
}

#[wasm_bindgen_test]
fn test_diff_reads_both_archives() {
    let old = archive(
        &[("stops.txt", b"stop_id,stop_name\nA,Kept\nB,Gone\n")],
        1024,
    );
    let new = archive(
        &[("stops.txt", b"stop_id,stop_name\nA,Kept\nC,Here\n")],
        1024,
    );

    let json = diff_gtfs(old, new, None, None).expect("Comparison should not fail");
    let diff: serde_json::Value = serde_json::from_str(&json).unwrap();

    assert_eq!(diff["stops"]["added"], serde_json::json!(["C"]));
    assert_eq!(diff["stops"]["removed"], serde_json::json!(["B"]));
}
