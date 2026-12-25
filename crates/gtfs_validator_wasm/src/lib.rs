#![forbid(unsafe_code)]
use serde::Serialize;
use wasm_bindgen::prelude::*;

use gtfs_guru_core::{
    canonical_baseline_id, default_runner, diff_feeds, set_notice_group_limit,
    set_thorough_mode_enabled, set_validation_country_code, set_validation_date, spec_revision_id,
    validate_bytes_reader, validate_bytes_reader_with_timing, GtfsBytesReader, TimingCollector,
    ValidationOutcome,
};
use gtfs_guru_report::{
    generate_html_report_string, HtmlReportContext, ReportSummary, ReportSummaryContext,
};

#[cfg(feature = "console_error_panic_hook")]
pub use console_error_panic_hook::set_once as set_panic_hook;

// Multithreaded build only: exposes `initThreadPool(numThreads)` to JS. The
// worker must await it once (after `init()`) before calling `validate_gtfs`,
// otherwise the first rayon parallel iterator has no pool and panics.
#[cfg(feature = "threads")]
pub use wasm_bindgen_rayon::init_thread_pool;

/// Initialize the WASM module (call once on page load)
#[wasm_bindgen]
pub fn init() {
    #[cfg(feature = "console_error_panic_hook")]
    console_error_panic_hook::set_once();
}

/// Get the validator version
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Validation result returned to JavaScript
#[wasm_bindgen]
pub struct ValidationResult {
    json: String,
    html: String,
    timings_json: String,
    error_count: u32,
    warning_count: u32,
    info_count: u32,
    truncated: bool,
}

#[wasm_bindgen]
impl ValidationResult {
    /// Get the full validation report as JSON
    #[wasm_bindgen(getter)]
    pub fn json(&self) -> String {
        self.json.clone()
    }

    /// Get the full validation report as HTML, empty if it was not asked for
    #[wasm_bindgen(getter)]
    pub fn html(&self) -> String {
        self.html.clone()
    }

    /// Get the loading and per-validator timing breakdown as JSON.
    #[wasm_bindgen(getter)]
    pub fn timings_json(&self) -> String {
        self.timings_json.clone()
    }

    /// Move the JSON report into JavaScript without cloning it in Rust.
    pub fn take_json(&mut self) -> String {
        std::mem::take(&mut self.json)
    }

    /// Move the HTML report into JavaScript without cloning it in Rust.
    pub fn take_html(&mut self) -> String {
        std::mem::take(&mut self.html)
    }

    /// Move the timing report into JavaScript without cloning it in Rust.
    pub fn take_timings_json(&mut self) -> String {
        std::mem::take(&mut self.timings_json)
    }

    /// Get the number of errors
    #[wasm_bindgen(getter)]
    pub fn error_count(&self) -> u32 {
        self.error_count
    }

    /// Get the number of warnings
    #[wasm_bindgen(getter)]
    pub fn warning_count(&self) -> u32 {
        self.warning_count
    }

    /// Get the number of info notices
    #[wasm_bindgen(getter)]
    pub fn info_count(&self) -> u32 {
        self.info_count
    }

    /// Check if validation passed (no errors)
    #[wasm_bindgen(getter)]
    pub fn is_valid(&self) -> bool {
        self.error_count == 0
    }

    /// True when the notice list in `json` was capped per issue type to keep
    /// memory bounded. Counts (`error_count` etc.) are always exact.
    #[wasm_bindgen(getter)]
    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

/// Coarse upper bound on the ZIP itself (sanity check before we even look
/// inside). The real gate is `MAX_UNCOMPRESSED_BYTES` below.
const MAX_FILE_SIZE_BYTES: usize = 150 * 1024 * 1024;

/// Maximum uncompressed feed size accepted for in-browser (wasm32) validation.
///
/// The ceiling is the wasm32 linear-memory limit (~4 GB), and the measured
/// peak memory of large feeds is ~2-4x the UNCOMPRESSED size — the ZIP size is
/// a bad proxy in both directions (Hallandstrafiken is 129 MB zip / 576 MB
/// raw, while Île-de-France is 107 MB zip / 1.06 GB raw). 700 MB raw keeps
/// peak under ~3 GB.
/// Entry sizes come from the ZIP central directory (no decompression), so
/// this also rejects zip bombs cheaply. Beyond the limit we bail out with a
/// clear message pointing at the desktop app / CLI rather than risk an OOM
/// that takes down the worker.
const MAX_UNCOMPRESSED_BYTES: u64 = 700 * 1024 * 1024;

/// Returns a user-facing error when the feed is too big for in-browser
/// validation, `None` when it is fine. An unreadable archive returns `None`:
/// `validate_bytes` will produce the proper "not a valid ZIP" notice.
fn feed_size_error(zip_bytes: &[u8]) -> Option<String> {
    if zip_bytes.len() > MAX_FILE_SIZE_BYTES {
        let size_mb = zip_bytes.len() as f64 / (1024.0 * 1024.0);
        return Some(format!(
            "File too large ({:.1} MB). Maximum size for browser validation is {} MB. \
             Please download the desktop application or CLI for larger feeds.",
            size_mb,
            MAX_FILE_SIZE_BYTES / (1024 * 1024),
        ));
    }

    let uncompressed = uncompressed_size(zip_bytes)?;
    if uncompressed > MAX_UNCOMPRESSED_BYTES {
        let raw_mb = uncompressed as f64 / (1024.0 * 1024.0);
        return Some(format!(
            "This feed unpacks to {:.0} MB of data — too large for in-browser validation \
             (limit: {} MB uncompressed, roughly the memory a browser tab can hold). \
             Please download the desktop application or CLI for feeds of any size.",
            raw_mb,
            MAX_UNCOMPRESSED_BYTES / (1024 * 1024),
        ));
    }
    None
}

fn uncompressed_size(zip_bytes: &[u8]) -> Option<u64> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).ok()?;
    let mut total = 0_u64;
    for index in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(index) {
            total = total.saturating_add(entry.size());
        }
    }
    Some(total)
}

fn diff_size_error(old_zip_bytes: &[u8], new_zip_bytes: &[u8]) -> Option<String> {
    if let Some(message) = feed_size_error(old_zip_bytes) {
        return Some(format!("Previous feed: {message}"));
    }
    if let Some(message) = feed_size_error(new_zip_bytes) {
        return Some(format!("New feed: {message}"));
    }

    let combined_zip_size = old_zip_bytes.len().saturating_add(new_zip_bytes.len());
    if combined_zip_size > MAX_FILE_SIZE_BYTES {
        return Some(format!(
            "The two feeds total {:.1} MB. Browser comparison is limited to {} MB combined. \
             Please use the desktop application or CLI for larger comparisons.",
            combined_zip_size as f64 / (1024.0 * 1024.0),
            MAX_FILE_SIZE_BYTES / (1024 * 1024),
        ));
    }

    if let (Some(old_size), Some(new_size)) = (
        uncompressed_size(old_zip_bytes),
        uncompressed_size(new_zip_bytes),
    ) {
        let combined_size = old_size.saturating_add(new_size);
        if combined_size > MAX_UNCOMPRESSED_BYTES {
            return Some(format!(
                "The two feeds unpack to {:.0} MB of data. Browser comparison is limited to \
                 {} MB combined. Please use the desktop application or CLI for larger comparisons.",
                combined_size as f64 / (1024.0 * 1024.0),
                MAX_UNCOMPRESSED_BYTES / (1024 * 1024),
            ));
        }
    }

    None
}

/// Maximum notices stored per (code, severity) group in the browser.
///
/// Feeds with pervasive issues can emit millions of notices for the same
/// rule; each one holds several heap strings plus a context map, so an
/// unbounded list — and the flat JSON string built from it — is what
/// actually OOMs the wasm32 heap, not the feed size. Storing the first 10k
/// per issue type keeps memory bounded while the report still shows exact
/// totals (counters keep counting dropped notices).
const MAX_NOTICES_PER_CODE_AND_SEVERITY: usize = 10_000;

/// Validate a GTFS ZIP file from bytes
///
/// # Arguments
/// * `zip_bytes` - The raw bytes of a GTFS ZIP file
/// * `country_code` - Optional ISO 3166-1 alpha-2 country code for country-specific validation
/// * `date` - Optional validation date in YYYY-MM-DD format
/// * `include_html` - Whether to build the HTML report as well, true if omitted
///
/// # Returns
/// A ValidationResult containing the JSON report and summary counts
///
/// # Errors
/// Throws a JavaScript error if the feed exceeds the browser size limits
/// (150 MB zipped / 700 MB uncompressed)
#[wasm_bindgen]
pub fn validate_gtfs(
    zip_bytes: Vec<u8>,
    country_code: Option<String>,
    date: Option<String>,
    include_html: Option<bool>,
) -> Result<ValidationResult, JsValue> {
    if let Some(message) = feed_size_error(&zip_bytes) {
        return Err(JsValue::from_str(&message));
    }

    // JavaScript has already copied the input into the WASM heap. The reader
    // takes over that copy, so the archive is held only once. `feed_size_error`
    // above already rejected feeds whose central directory declares more than
    // MAX_UNCOMPRESSED_BYTES.
    let reader = GtfsBytesReader::from_zip_bytes(zip_bytes);

    // The report quotes both, and they stay in memory for good. Loaded after
    // the feed, they would split the space that it leaves behind, and the next
    // feed would not fit there.
    let _ = (spec_revision_id(), canonical_baseline_id());

    // Set validation context
    // We clone these for the report context later
    let report_country_code = country_code.clone();
    let report_date = date.clone();

    let _country_guard = set_validation_country_code(country_code);
    let naive_date = date.and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok());
    let _date_guard = set_validation_date(naive_date);
    let _thorough_guard = set_thorough_mode_enabled(false); // Default to standard mode
    let _notice_limit_guard = set_notice_group_limit(Some(MAX_NOTICES_PER_CODE_AND_SEVERITY));

    // Create runner with all validators
    let runner = default_runner();
    let timing = TimingCollector::new();

    // Run validation (no progress handler in WASM - it runs synchronously)
    let outcome = validate_bytes_reader_with_timing(&reader, &runner, &timing);
    // Make room for the reports.
    drop(reader);
    let timings_json = timing.summary().to_json().to_string();

    // Exact severity totals (they include notices dropped by the group cap)
    let (errors, warnings, infos) = outcome.notices.severity_counts();
    let (error_count, warning_count, info_count) = (errors as u32, warnings as u32, infos as u32);
    let truncated = outcome.notices.is_truncated();

    // Encode notices to JSON
    let notices_vec: Vec<_> = outcome
        .notices
        .iter()
        .map(|notice| WasmNotice {
            notice,
            total_notices: outcome.notices.group_total(&notice.code, notice.severity),
        })
        .collect();
    let json = serde_json::to_string(&notices_vec).unwrap_or_else(|_| "[]".to_string());

    let html = if include_html.unwrap_or(true) {
        html_report(&outcome, report_country_code, report_date)
    } else {
        String::new()
    };

    Ok(ValidationResult {
        json,
        html,
        timings_json,
        error_count,
        warning_count,
        info_count,
        truncated,
    })
}

fn html_report(
    outcome: &ValidationOutcome,
    country_code: Option<String>,
    date: Option<String>,
) -> String {
    let mut summary_context = ReportSummaryContext::new().with_validator_version(version());

    if let Some(cc) = country_code {
        summary_context = summary_context.with_country_code(cc);
    }
    if let Some(d) = date {
        summary_context = summary_context.with_date_for_validation(d);
    }

    if let Some(feed) = &outcome.feed {
        summary_context = summary_context.with_feed(feed);
    }

    let summary = ReportSummary::from_context(summary_context);
    let html_context = HtmlReportContext::from_summary(&summary, "Uploaded File");
    generate_html_report_string(&outcome.notices, &summary, html_context)
}

/// Validate GTFS and return only the JSON report (simpler API)
#[wasm_bindgen]
pub fn validate_gtfs_json(
    zip_bytes: Vec<u8>,
    country_code: Option<String>,
    date: Option<String>,
) -> Result<String, JsValue> {
    let mut result = validate_gtfs(zip_bytes, country_code, date, Some(false))?;
    Ok(result.take_json())
}

/// Validate and compare two GTFS ZIP files, returning a semantic diff as JSON.
#[wasm_bindgen]
pub fn diff_gtfs(
    old_zip_bytes: Vec<u8>,
    new_zip_bytes: Vec<u8>,
    country_code: Option<String>,
    date: Option<String>,
) -> Result<String, JsValue> {
    if let Some(message) = diff_size_error(&old_zip_bytes, &new_zip_bytes) {
        return Err(JsValue::from_str(&message));
    }

    let _country_guard = set_validation_country_code(country_code);
    let naive_date = date.and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok());
    let _date_guard = set_validation_date(naive_date);
    let _thorough_guard = set_thorough_mode_enabled(false);
    let _notice_limit_guard = set_notice_group_limit(Some(MAX_NOTICES_PER_CODE_AND_SEVERITY));

    let runner = default_runner();
    // Each reader lives for one statement, so an archive is freed as soon as its
    // feed has been validated.
    let old_outcome =
        validate_bytes_reader(&GtfsBytesReader::from_zip_bytes(old_zip_bytes), &runner);
    let new_outcome =
        validate_bytes_reader(&GtfsBytesReader::from_zip_bytes(new_zip_bytes), &runner);

    let old_feed = old_outcome.feed.as_ref().ok_or_else(|| {
        JsValue::from_str("The previous archive could not be parsed as a GTFS feed.")
    })?;
    let new_feed = new_outcome
        .feed
        .as_ref()
        .ok_or_else(|| JsValue::from_str("The new archive could not be parsed as a GTFS feed."))?;

    let report = diff_feeds(
        old_feed,
        new_feed,
        &old_outcome.notices,
        &new_outcome.notices,
    );
    serde_json::to_string(&report)
        .map_err(|error| JsValue::from_str(&format!("Could not serialize comparison: {error}")))
}

#[derive(Serialize)]
struct WasmNotice<'a> {
    #[serde(flatten)]
    notice: &'a gtfs_guru_core::ValidationNotice,
    #[serde(rename = "totalNotices")]
    total_notices: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version() {
        let v = version();
        assert!(!v.is_empty());
    }

    fn zip_with_stored_entry(name: &str, payload: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file(name, options).unwrap();
        writer.write_all(payload).unwrap();
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn small_feed_passes_size_gate() {
        let bytes = zip_with_stored_entry("stops.txt", b"stop_id,stop_name\n1,A\n");
        assert_eq!(feed_size_error(&bytes), None);
    }

    #[test]
    fn dense_feed_rejected_by_uncompressed_size() {
        // Highly compressible payload: tiny zip, huge uncompressed size —
        // exactly the IDFM-style case the old zip-size cap missed.
        let payload = vec![b'a'; (MAX_UNCOMPRESSED_BYTES + 1) as usize];
        let bytes = zip_with_stored_entry("stop_times.txt", &payload);
        assert!(bytes.len() < MAX_FILE_SIZE_BYTES);
        let message = feed_size_error(&bytes).expect("must be rejected");
        assert!(message.contains("unpacks to"), "got: {message}");
    }

    #[test]
    fn non_zip_bytes_pass_gate_for_downstream_error() {
        assert_eq!(feed_size_error(b"not a zip at all"), None);
    }

    #[test]
    fn comparison_gate_accepts_two_small_feeds() {
        let old_bytes = zip_with_stored_entry("stops.txt", b"stop_id,stop_name\n1,Old\n");
        let new_bytes = zip_with_stored_entry("stops.txt", b"stop_id,stop_name\n1,New\n");
        assert_eq!(diff_size_error(&old_bytes, &new_bytes), None);
    }
}
