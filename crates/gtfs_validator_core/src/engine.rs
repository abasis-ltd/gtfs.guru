use std::panic::{catch_unwind, AssertUnwindSafe};
use web_time::Instant;

use crate::{
    input::{collect_input_notices, GtfsBytesReader},
    GtfsFeed, GtfsInput, GtfsInputError, NoticeContainer, NoticeSeverity, ValidationNotice,
    ValidatorRunner,
};

pub struct ValidationOutcome {
    pub feed: Option<GtfsFeed>,
    pub notices: NoticeContainer,
}

pub fn validate_input(input: &GtfsInput, runner: &ValidatorRunner) -> ValidationOutcome {
    validate_input_and_progress(input, runner, None)
}

pub fn validate_input_and_progress(
    input: &GtfsInput,
    runner: &ValidatorRunner,
    progress: Option<&dyn crate::ProgressHandler>,
) -> ValidationOutcome {
    let mut notices = NoticeContainer::new();

    if let Ok(input_notices) = collect_input_notices(input) {
        for notice in input_notices {
            notices.push(notice);
        }
    }

    let load_result = catch_unwind(AssertUnwindSafe(|| {
        GtfsFeed::from_input_with_notices_and_progress(input, &mut notices, progress)
    }));

    if crate::is_cancelled() {
        return loader_cancelled_outcome(runner);
    }

    match load_result {
        Ok(Ok(feed)) => {
            runner.run_with_progress(&feed, &mut notices, progress);
            ValidationOutcome {
                feed: Some(feed),
                notices,
            }
        }
        Ok(Err(err)) => {
            push_input_error_notice(&mut notices, err);
            ValidationOutcome {
                feed: None,
                notices,
            }
        }
        Err(panic) => {
            notices.push(runtime_exception_in_loader_error_notice(
                input.path().display().to_string(),
                panic_payload_message(&*panic),
            ));
            ValidationOutcome {
                feed: None,
                notices,
            }
        }
    }
}

/// Validate GTFS feed from in-memory ZIP bytes (for WASM compatibility)
pub fn validate_bytes(zip_bytes: &[u8], runner: &ValidatorRunner) -> ValidationOutcome {
    let reader = GtfsBytesReader::from_slice(zip_bytes);
    validate_bytes_reader(&reader, runner)
}

/// Validate GTFS feed from a bytes reader
pub fn validate_bytes_reader(
    reader: &GtfsBytesReader,
    runner: &ValidatorRunner,
) -> ValidationOutcome {
    validate_bytes_reader_and_progress(reader, runner, None)
}

/// Validate a bytes reader and collect loading and per-validator timings.
pub fn validate_bytes_reader_with_timing(
    reader: &GtfsBytesReader,
    runner: &ValidatorRunner,
    timing: &crate::TimingCollector,
) -> ValidationOutcome {
    validate_bytes_reader_and_progress_and_timing(reader, runner, None, Some(timing))
}

pub fn validate_bytes_reader_and_progress(
    reader: &GtfsBytesReader,
    runner: &ValidatorRunner,
    progress: Option<&dyn crate::ProgressHandler>,
) -> ValidationOutcome {
    validate_bytes_reader_and_progress_and_timing(reader, runner, progress, None)
}

pub fn validate_bytes_reader_and_progress_and_timing(
    reader: &GtfsBytesReader,
    runner: &ValidatorRunner,
    progress: Option<&dyn crate::ProgressHandler>,
    timing: Option<&crate::TimingCollector>,
) -> ValidationOutcome {
    let mut notices = NoticeContainer::new();

    // Collect input notices (unknown files, etc.)
    if let Ok(files) = reader.list_files() {
        let known: std::collections::HashSet<String> = crate::feed::GTFS_FILE_NAMES
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        for path in files {
            let normalized = path.replace('\\', "/");
            let file_name = normalized.rsplit('/').next().unwrap_or(normalized.as_str());
            if file_name.eq_ignore_ascii_case(".ds_store") {
                continue;
            }
            if !known.contains(&file_name.to_ascii_lowercase()) {
                notices.push(unknown_file_notice(file_name));
            }
        }
    }
    if reader.has_nested_gtfs_files().unwrap_or(false) {
        notices.push(crate::input::invalid_input_files_notice());
    }

    let load_started = Instant::now();
    let load_result = catch_unwind(AssertUnwindSafe(|| {
        GtfsFeed::from_bytes_reader_with_notices_and_progress_and_timing(
            reader,
            &mut notices,
            progress,
            timing,
        )
    }));
    if let Some(timing) = timing {
        timing.record(
            "feed_loading",
            load_started.elapsed(),
            crate::TimingCategory::Loading,
        );
    }

    if crate::is_cancelled() {
        return loader_cancelled_outcome(runner);
    }

    match load_result {
        Ok(Ok(feed)) => {
            runner.run_with_progress_and_timing(&feed, &mut notices, progress, timing);
            ValidationOutcome {
                feed: Some(feed),
                notices,
            }
        }
        Ok(Err(err)) => {
            push_input_error_notice(&mut notices, err);
            ValidationOutcome {
                feed: None,
                notices,
            }
        }
        Err(panic) => {
            notices.push(runtime_exception_in_loader_error_notice(
                "<memory>".into(),
                panic_payload_message(&*panic),
            ));
            ValidationOutcome {
                feed: None,
                notices,
            }
        }
    }
}

fn unknown_file_notice(file_name: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "unknown_file",
        NoticeSeverity::Info,
        "unknown file in input",
    );
    notice.insert_context_field("filename", file_name);
    notice.field_order = vec!["filename".into()];
    notice
}

/// The loader skips tables once the run is cancelled, so what it reported
/// (missing required files, empty tables) is an artifact of the cancellation:
/// the outcome is the cancellation alone.
fn loader_cancelled_outcome(runner: &ValidatorRunner) -> ValidationOutcome {
    let total = runner.len();
    let mut notices = NoticeContainer::new();
    notices.push(crate::validator::cancelled_notice(
        "feed_loader",
        total,
        total,
    ));
    ValidationOutcome {
        feed: None,
        notices,
    }
}

fn push_input_error_notice(notices: &mut NoticeContainer, err: GtfsInputError) {
    match err {
        GtfsInputError::MissingFile(name) => {
            notices.push_missing_file(name);
        }
        GtfsInputError::Csv(csv_err) => {
            notices.push_csv_error(&csv_err);
        }
        GtfsInputError::Json { file, source } => {
            notices.push(malformed_json_notice(&file, &source));
        }
        other => {
            notices.push(io_error_notice(&other));
        }
    }
}

fn malformed_json_notice(file: &str, source: &serde_json::Error) -> ValidationNotice {
    let mut notice =
        ValidationNotice::new("malformed_json", NoticeSeverity::Error, source.to_string());
    notice.file = Some(file.to_string());
    notice.insert_context_field("message", source.to_string());
    notice.field_order = vec!["filename".into(), "message".into()];
    notice
}

fn io_error_notice(error: &GtfsInputError) -> ValidationNotice {
    let (exception, message) = match error {
        GtfsInputError::MissingPath(_) => ("MissingPath", error.to_string()),
        GtfsInputError::InvalidPath(_) => ("InvalidPath", error.to_string()),
        GtfsInputError::InvalidZip(_) => ("InvalidZip", error.to_string()),
        GtfsInputError::NotAFile(_) => ("NotAFile", error.to_string()),
        GtfsInputError::Io { source, .. } => ("io::Error", source.to_string()),
        GtfsInputError::ZipArchive { source, .. } => ("zip::result::ZipError", source.to_string()),
        GtfsInputError::ZipFile { source, .. } => ("zip::result::ZipError", source.to_string()),
        GtfsInputError::ZipFileIo { source, .. } => ("io::Error", source.to_string()),
        GtfsInputError::Json { source, .. } => ("serde_json::Error", source.to_string()),
        GtfsInputError::MissingFile(_) | GtfsInputError::Csv(_) => {
            ("GtfsInputError", error.to_string())
        }
    };
    let mut notice = ValidationNotice::new("i_o_error", NoticeSeverity::Error, message.clone());
    notice.insert_context_field("exception", exception);
    notice.insert_context_field("message", message);
    notice.field_order = vec!["exception".into(), "message".into()];
    notice
}

fn runtime_exception_in_loader_error_notice(file: String, message: String) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "runtime_exception_in_loader_error",
        NoticeSeverity::Error,
        "runtime exception while loading gtfs",
    );
    notice.insert_context_field("exception", "panic");
    notice.insert_context_field("filename", file);
    notice.insert_context_field("message", message);
    notice.field_order = vec!["exception".into(), "filename".into(), "message".into()];
    notice
}

fn panic_payload_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        message.to_string()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "panic".into()
    }
}

#[allow(dead_code)]
fn uri_syntax_error_notice(exception: &str, message: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "u_r_i_syntax_error",
        NoticeSeverity::Error,
        "uri syntax error",
    );
    notice.insert_context_field("exception", exception);
    notice.insert_context_field("message", message);
    notice.field_order = vec!["exception".into(), "message".into()];
    notice
}

#[allow(dead_code)]
fn runtime_exception_in_validator_error_notice(
    exception: &str,
    message: &str,
    validator: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "runtime_exception_in_validator_error",
        NoticeSeverity::Error,
        "runtime exception while validating gtfs",
    );
    notice.insert_context_field("exception", exception);
    notice.insert_context_field("message", message);
    notice.insert_context_field("validator", validator);
    notice.field_order = vec!["exception".into(), "message".into(), "validator".into()];
    notice
}

#[allow(dead_code)]
fn thread_execution_error_notice(exception: &str, message: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "thread_execution_error",
        NoticeSeverity::Error,
        "thread execution error",
    );
    notice.insert_context_field("exception", exception);
    notice.insert_context_field("message", message);
    notice.field_order = vec!["exception".into(), "message".into()];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Cursor, Write};
    use std::sync::mpsc::Sender;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos))
    }

    #[test]
    fn cancelled_load_reports_only_the_cancellation() {
        let dir = temp_dir("gtfs_cancelled_load");
        fs::create_dir_all(&dir).expect("create dir");
        fs::write(
            dir.join("agency.txt"),
            "agency_name,agency_url,agency_timezone\nTest,https://example.com,UTC\n",
        )
        .expect("write file");

        let input = GtfsInput::from_path(&dir).expect("input");
        let runner = crate::default_runner();
        let token = crate::CancellationToken::new();
        token.cancel();
        let outcome = {
            let _guard = crate::set_cancellation_token(Some(token));
            validate_input(&input, &runner)
        };

        assert_only_the_cancellation(&outcome);
        fs::remove_dir_all(&dir).ok();
    }

    fn assert_only_the_cancellation(outcome: &ValidationOutcome) {
        assert!(outcome.feed.is_none());
        let notices: Vec<_> = outcome.notices.iter().collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].code, "runtime_exception_in_validator_error");
        assert_eq!(notices[0].context["exception"], "cancelled");
        assert_eq!(notices[0].context["validator"], "feed_loader");
    }

    /// Sends the name of every file the loader turns to.
    struct StartedFiles(Sender<String>);

    impl crate::ProgressHandler for StartedFiles {
        fn on_start_file_load(&self, file: &str) {
            self.0.send(file.to_string()).ok();
        }
        fn on_finish_file_load(&self, _: &str) {}
        fn on_start_validation(&self, _: &str) {}
        fn on_finish_validation(&self, _: &str) {}
        fn set_total_validators(&self, _: usize) {}
        fn increment_validator_progress(&self) {}
    }

    #[test]
    fn a_run_cancelled_during_the_check_of_a_zone_ends_soon() {
        let dir = temp_dir("gtfs_cancelled_zone");
        fs::create_dir_all(&dir).expect("create dir");
        // Numbers this small are compared edge by edge, so the check is still going
        // on when the run is cancelled.
        let ring: Vec<String> = (0..100_000)
            .map(|i| format!("[{i}e-120,{}e-120]", i % 2))
            .chain(["[0,-1e-120]".to_string(), "[0,0]".to_string()])
            .collect();
        let zone = format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","id":"zone",
            "properties":{{}},"geometry":{{"type":"Polygon","coordinates":[[{}]]}}}}]}}"#,
            ring.join(",")
        );
        fs::write(dir.join("locations.geojson"), zone).expect("write file");

        let (started, files) = std::sync::mpsc::channel();
        let token = crate::CancellationToken::new();
        let cancelling = std::thread::spawn({
            let token = token.clone();
            move || {
                files.iter().find(|file| file == "locations.geojson");
                std::thread::sleep(Duration::from_secs(1));
                token.cancel();
                Instant::now()
            }
        });
        let input = GtfsInput::from_path(&dir).expect("input");
        let outcome = {
            let _guard = crate::set_cancellation_token(Some(token));
            let runner = crate::default_runner();
            validate_input_and_progress(&input, &runner, Some(&StartedFiles(started)))
        };
        let elapsed = cancelling.join().expect("cancelling thread").elapsed();

        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
        assert_only_the_cancellation(&outcome);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn returns_notice_on_missing_required_file() {
        let dir = temp_dir("gtfs_missing_file");
        fs::create_dir_all(&dir).expect("create dir");
        fs::write(
            dir.join("agency.txt"),
            "agency_name,agency_url,agency_timezone\nTest,https://example.com,UTC\n",
        )
        .expect("write file");

        let input = GtfsInput::from_path(&dir).expect("input");
        let runner = ValidatorRunner::new();
        let outcome = validate_input(&input, &runner);

        // Feed loading now creates partial feeds with empty tables for missing files
        // The missing_required_file notice is still emitted
        assert!(outcome.feed.is_some());
        let missing_file_notices: Vec<_> = outcome
            .notices
            .iter()
            .filter(|n| n.code == "missing_required_file")
            .collect();
        assert!(
            !missing_file_notices.is_empty(),
            "Expected at least one missing_required_file notice"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zip_reports_nested_gtfs_files_the_same_from_path_and_memory() {
        const CODE: &str = "invalid_input_files_in_subfolder";
        let dir = temp_dir("gtfs_nested_zip");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("feed.zip");
        let runner = ValidatorRunner::new();

        for (member, expected) in [("agency.txt", 0), ("feed/AGENCY.TXT", 1)] {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            writer
                .start_file(member, zip::write::FileOptions::default())
                .unwrap();
            writer
                .write_all(
                    b"agency_name,agency_url,agency_timezone\nTest,https://example.com,UTC\n",
                )
                .unwrap();
            writer
                .start_file("docs/README.md", zip::write::FileOptions::default())
                .unwrap();
            writer.write_all(b"Feed information").unwrap();
            let bytes = writer.finish().unwrap().into_inner();
            fs::write(&path, &bytes).unwrap();
            let input = GtfsInput::from_path(&path).unwrap();

            for outcome in [
                validate_input(&input, &runner),
                validate_bytes(&bytes, &runner),
            ] {
                assert_eq!(
                    outcome
                        .notices
                        .iter()
                        .filter(|notice| notice.code == CODE)
                        .count(),
                    expected,
                    "{member}",
                );
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
