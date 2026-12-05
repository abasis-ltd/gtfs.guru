//! GTFS Validator Desktop GUI - Tauri Library
//!
//! This module provides Tauri commands for GTFS validation.
#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tauri::State;

use gtfs_guru_core::{
    default_runner, diff_feeds, set_validation_country_code, validate_input_and_progress, FeedDiff,
    GtfsInput, NoticeGeometry, NoticeSeverity, ProgressHandler, ValidationNotice,
};
use gtfs_guru_report::{
    write_html_report, HtmlReportContext, ReportSummary, ReportSummaryContext, ValidationReport,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::{AppHandle, Emitter};
#[cfg(desktop)]
use tauri_plugin_updater::UpdaterExt;

struct TauriProgressHandler {
    app: AppHandle,
    total_files: AtomicUsize,
    loaded_files: AtomicUsize,
    total_validators: AtomicUsize,
    completed_validators: AtomicUsize,
}

impl TauriProgressHandler {
    fn new(app: AppHandle) -> Self {
        Self {
            app,
            total_files: AtomicUsize::new(15), // Typical GTFS has ~10-15 files
            loaded_files: AtomicUsize::new(0),
            total_validators: AtomicUsize::new(50), // Typical active validators
            completed_validators: AtomicUsize::new(0),
        }
    }

    fn emit_progress(&self, phase: &str, message: &str) {
        let progress = if phase == "loading" {
            let loaded = self.loaded_files.load(Ordering::Relaxed) as f32;
            let total = self.total_files.load(Ordering::Relaxed).max(1) as f32;
            // 0-35% of total progress
            (loaded / total) * 0.35
        } else if phase == "validating" {
            let completed = self.completed_validators.load(Ordering::Relaxed) as f32;
            let total = self.total_validators.load(Ordering::Relaxed).max(1) as f32;
            // 35-90% of total progress
            0.35 + (completed / total) * 0.55
        } else {
            // Reporting phase: 90-100%
            0.90
        };

        self.emit_direct_progress(phase, message, Some(progress));
    }

    fn emit_direct_progress(&self, phase: &str, message: &str, progress: Option<f32>) {
        let _ = self.app.emit(
            "validation-progress",
            ProgressEvent {
                phase: phase.into(),
                message: message.into(),
                progress,
            },
        );
    }
}

#[derive(Serialize, Clone)]
struct ProgressEvent {
    phase: String,
    message: String,
    progress: Option<f32>,
}

impl ProgressHandler for TauriProgressHandler {
    fn on_start_file_load(&self, file: &str) {
        self.emit_progress("loading", &format!("Loading {}...", file));
    }

    fn on_finish_file_load(&self, file: &str) {
        self.loaded_files.fetch_add(1, Ordering::Relaxed);
        // Emit updated progress after loading completes
        self.emit_progress("loading", &format!("Loaded {}", file));
    }

    fn on_start_validation(&self, validator_name: &str) {
        self.emit_progress("validating", &format!("Running {}...", validator_name));
    }

    fn on_finish_validation(&self, validator_name: &str) {
        self.completed_validators.fetch_add(1, Ordering::Relaxed);
        // Emit updated progress after validation completes
        self.emit_progress("validating", &format!("Completed {}", validator_name));
    }

    fn set_total_files(&self, count: usize) {
        self.total_files.store(count.max(1), Ordering::Relaxed);
    }

    fn set_total_validators(&self, count: usize) {
        self.total_validators.store(count.max(1), Ordering::Relaxed);
    }

    fn increment_validator_progress(&self) {
        self.completed_validators.fetch_add(1, Ordering::Relaxed);
    }

    fn on_progress(&self, progress: f32, message: &str) {
        // Core reports 0.0 to 1.0 for the current phase (presently only loading)
        let overall_progress = progress * 0.35;
        self.emit_direct_progress("loading", message, Some(overall_progress));
    }

    fn on_start_reporting(&self) {
        self.emit_progress("reporting", "Generating reports...");
    }

    fn on_finish_reporting(&self) {
        self.emit_direct_progress("complete", "Validation complete", Some(1.0));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeoError {
    pub stop_name: String,
    pub stop_lat: f64,
    pub stop_lon: f64,
    pub match_lat: f64,
    pub match_lon: f64,
    pub shape_path: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationResult {
    pub success: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
    pub validation_time_secs: f64,
    pub html_report_path: Option<String>,
    pub json_report_path: Option<String>,
    pub error_message: Option<String>,
    pub geo_errors: Vec<GeoError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffResult {
    pub report: FeedDiff,
    pub comparison_time_secs: f64,
    pub json_report_path: String,
    pub old_source: String,
    pub new_source: String,
}

#[derive(Default)]
pub struct AppState {
    reports: Mutex<HashSet<PathBuf>>,
}

impl AppState {
    fn register_reports<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
        self.reports
            .lock()
            .map_err(|error| error.to_string())?
            .extend(paths.into_iter().map(PathBuf::from));
        Ok(())
    }

    fn can_open_report(&self, path: &Path) -> bool {
        self.reports.lock().is_ok_and(|paths| paths.contains(path))
            && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNotice {
    pub available: bool,
    pub install_in_app: bool,
    pub version: Option<String>,
    pub body: Option<String>,
    pub pub_date: Option<String>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            #[cfg(desktop)]
            {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }
            Ok(())
        })
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            validate_gtfs,
            diff_gtfs,
            check_for_updates,
            install_update,
            get_update_download_url,
            get_version,
            open_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[tauri::command]
async fn validate_gtfs(
    path: Option<String>,
    url: Option<String>,
    country_code: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<ValidationResult, String> {
    if path.is_none() && url.is_none() {
        return Err("Either path or url must be provided".to_string());
    }

    // Run validation in blocking task
    let result = tauri::async_runtime::spawn_blocking(move || {
        let progress = TauriProgressHandler::new(app);
        run_validation(path, url, country_code.as_deref(), Some(&progress))
    })
    .await
    .map_err(|e| e.to_string())?;

    let result = result?;

    state.register_reports(
        [
            result.html_report_path.as_deref(),
            result.json_report_path.as_deref(),
        ]
        .into_iter()
        .flatten(),
    )?;
    Ok(result)
}

#[tauri::command]
async fn diff_gtfs(
    old_path: String,
    new_path: String,
    country_code: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<DiffResult, String> {
    if old_path.trim().is_empty() || new_path.trim().is_empty() {
        return Err("Select both the previous and new GTFS feeds".to_string());
    }

    let result = tauri::async_runtime::spawn_blocking(move || {
        run_diff(&old_path, &new_path, country_code.as_deref(), &app)
    })
    .await
    .map_err(|error| error.to_string())??;

    state.register_reports([result.json_report_path.as_str()])?;
    Ok(result)
}

#[tauri::command]
fn get_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[cfg(windows)]
fn windows_update_target() -> Option<String> {
    use tauri::utils::{config::BundleType, platform::bundle_type};

    let installer = match bundle_type()? {
        BundleType::Msi => "msi",
        BundleType::Nsis => "nsis",
        _ => return None,
    };
    let platform = tauri_plugin_updater::target()?;
    Some(format!("{platform}-{installer}"))
}

#[cfg(desktop)]
#[tauri::command]
async fn check_for_updates(app: AppHandle) -> Result<UpdateNotice, String> {
    #[cfg(windows)]
    let install_target = windows_update_target();
    #[cfg(not(windows))]
    let install_target: Option<String> = None;

    let builder = app.updater_builder();
    let install_in_app = install_target.is_some();
    let builder = match install_target {
        Some(target) => builder.target(target),
        None => builder,
    };
    let updater = builder.build().map_err(|e| e.to_string())?;

    let update = updater.check().await.map_err(|e| e.to_string())?;

    Ok(match update {
        Some(update) => UpdateNotice {
            available: true,
            install_in_app,
            version: Some(update.version),
            body: update.body,
            pub_date: update.date.map(|date| date.to_string()),
        },
        None => UpdateNotice {
            available: false,
            install_in_app: false,
            version: None,
            body: None,
            pub_date: None,
        },
    })
}

#[cfg(not(desktop))]
#[tauri::command]
async fn check_for_updates(_app: AppHandle) -> Result<UpdateNotice, String> {
    Ok(UpdateNotice {
        available: false,
        install_in_app: false,
        version: None,
        body: None,
        pub_date: None,
    })
}

#[cfg(windows)]
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let target = windows_update_target().ok_or("Installer type is unavailable.")?;
    let is_nsis = target.ends_with("-nsis");
    let builder = app.updater_builder().target(target);
    // Passive NSIS installers can still show the installer language dialog.
    let builder = if is_nsis {
        builder.installer_arg("/S")
    } else {
        builder
    };
    let updater = builder.build().map_err(|e| e.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("No update is available.")?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
#[tauri::command]
async fn install_update() -> Result<(), String> {
    Err("In-app installation is unavailable on this platform.".into())
}

#[cfg(desktop)]
#[tauri::command]
fn get_update_download_url() -> Option<String> {
    let target = tauri_plugin_updater::target()?;
    let filename = if target.starts_with("darwin-") {
        "gtfs-guru-macos.dmg"
    } else if target.starts_with("windows-") {
        "gtfs-guru-windows-x64.msi"
    } else if target.starts_with("linux-") {
        "gtfs-guru-linux-amd64.AppImage"
    } else {
        return None;
    };

    Some(format!(
        "https://github.com/abasis-ltd/gtfs.guru/releases/latest/download/{}",
        filename
    ))
}

#[cfg(not(desktop))]
#[tauri::command]
fn get_update_download_url() -> Option<String> {
    None
}

#[tauri::command]
fn open_path(path: String, state: State<'_, AppState>) -> Result<(), String> {
    if !state.can_open_report(Path::new(&path)) {
        return Err(format!(
            "Report is missing or was not generated by this session: {path}"
        ));
    }

    #[cfg(target_os = "macos")]
    let command = "open";
    #[cfg(target_os = "windows")]
    let command = "explorer";
    #[cfg(target_os = "linux")]
    let command = "xdg-open";

    // Spawn rather than wait: this command runs on the main thread, and
    // xdg-open can stay attached to the viewer it launches. explorer.exe also
    // exits 1 after opening a file, so its status says nothing about success.
    let mut child = std::process::Command::new(command)
        .arg(&path)
        .spawn()
        .map_err(|e| format!("Failed to spawn open command: {}", e))?;
    tauri::async_runtime::spawn_blocking(move || child.wait());

    Ok(())
}

fn create_report_directory(kind: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("gtfs_{kind}_{}", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir(&path)?;
    Ok(path)
}

fn run_validation(
    path: Option<String>,
    url: Option<String>,
    country_code: Option<&str>,
    progress_handler: Option<&dyn ProgressHandler>,
) -> Result<ValidationResult, String> {
    /// Removes a downloaded feed when validation finishes, however it ends.
    struct RemoveOnDrop(Option<PathBuf>);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            if let Some(path) = &self.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    // Determine input path (download if URL)
    let (input_path, _download_cleanup) = if let Some(url_str) = url {
        if url_str.trim().is_empty() {
            return Err("URL cannot be empty".to_string());
        }
        let temp_dir = std::env::temp_dir();
        let file_name = format!("gtfs_download_{}.zip", uuid::Uuid::new_v4());
        let download_path = temp_dir.join(&file_name);

        let cleanup = RemoveOnDrop(Some(download_path.clone()));
        download_url_to_path(&url_str, &download_path).map_err(|e| e.to_string())?;
        (download_path, cleanup)
    } else if let Some(p) = path {
        (PathBuf::from(p), RemoveOnDrop(None))
    } else {
        return Err("No input provided".to_string());
    };

    let input = GtfsInput::from_path(&input_path).map_err(|e| e.to_string())?;

    let started_at = Instant::now();

    // Set country code if provided
    let _guard = country_code.map(|c| set_validation_country_code(Some(c.to_string())));

    let runner = default_runner();
    let outcome = validate_input_and_progress(&input, &runner, progress_handler);
    let elapsed = started_at.elapsed();

    // Create output directory
    // A fresh, unguessable directory: two runs in the same second must not
    // share one, and on a shared /tmp another user must not be able to
    // pre-create it (with symlinked report files) ahead of us.
    let output_dir = create_report_directory("validation").map_err(|e| e.to_string())?;

    // Generate reports
    if let Some(p) = progress_handler {
        p.on_start_reporting();
    }
    let mut summary_context = ReportSummaryContext::new()
        .with_gtfs_input(&input_path)
        .with_output_directory(&output_dir)
        .with_validation_time_seconds(elapsed.as_secs_f64())
        .with_validator_version(env!("CARGO_PKG_VERSION"))
        .with_threads(1);

    if let Some(code) = country_code {
        summary_context = summary_context.with_country_code(code);
    }
    if let Some(feed) = outcome.feed.as_ref() {
        summary_context = summary_context.with_feed(feed);
    }

    let summary = ReportSummary::from_context(summary_context);
    let gtfs_source_label = input_path.display().to_string();
    let html_context = HtmlReportContext::from_summary(&summary, gtfs_source_label);

    let html_path = output_dir.join("report.html");
    let json_path = output_dir.join("report.json");

    write_html_report(&html_path, &outcome.notices, &summary, html_context)
        .map_err(|e| e.to_string())?;

    let report = ValidationReport::from_container_with_summary(&outcome.notices, summary);
    report.write_json(&json_path).map_err(|e| e.to_string())?;

    // Count notices and extract geographic errors
    let mut error_count = 0;
    let mut warning_count = 0;
    let mut info_count = 0;
    let mut geo_errors = Vec::new();

    for notice in outcome.notices.iter() {
        match notice.severity {
            NoticeSeverity::Error => error_count += 1,
            NoticeSeverity::Warning => warning_count += 1,
            NoticeSeverity::Info => info_count += 1,
        }

        if let Some(geo_error) = extract_geo_error(notice) {
            geo_errors.push(geo_error);
        }
    }

    if let Some(p) = progress_handler {
        p.on_finish_reporting();
    }

    Ok(ValidationResult {
        success: true,
        error_count,
        warning_count,
        info_count,
        validation_time_secs: elapsed.as_secs_f64(),
        html_report_path: Some(html_path.to_string_lossy().to_string()),
        json_report_path: Some(json_path.to_string_lossy().to_string()),
        error_message: None,
        geo_errors,
    })
}

fn run_diff(
    old_path: &str,
    new_path: &str,
    country_code: Option<&str>,
    app: &AppHandle,
) -> Result<DiffResult, String> {
    let old_input = GtfsInput::from_path(old_path).map_err(|error| error.to_string())?;
    let new_input = GtfsInput::from_path(new_path).map_err(|error| error.to_string())?;
    let _country_guard =
        country_code.map(|code| set_validation_country_code(Some(code.to_string())));
    let runner = default_runner();
    let started_at = Instant::now();

    let emit = |phase: &str, message: &str, progress: f32| {
        let _ = app.emit(
            "diff-progress",
            ProgressEvent {
                phase: phase.to_string(),
                message: message.to_string(),
                progress: Some(progress),
            },
        );
    };

    emit("old", "Validating previous feed…", 0.05);
    let old_outcome = validate_input_and_progress(&old_input, &runner, None);
    let old_feed = old_outcome
        .feed
        .as_ref()
        .ok_or_else(|| "The previous source could not be parsed as a GTFS feed".to_string())?;

    emit("new", "Validating new feed…", 0.48);
    let new_outcome = validate_input_and_progress(&new_input, &runner, None);
    let new_feed = new_outcome
        .feed
        .as_ref()
        .ok_or_else(|| "The new source could not be parsed as a GTFS feed".to_string())?;

    emit(
        "comparing",
        "Comparing routes, stops, trips, and notices…",
        0.9,
    );
    let report = diff_feeds(
        old_feed,
        new_feed,
        &old_outcome.notices,
        &new_outcome.notices,
    );

    let output_dir = create_report_directory("diff").map_err(|error| error.to_string())?;
    let json_path = output_dir.join("diff.json");
    let json = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    std::fs::write(&json_path, json).map_err(|error| error.to_string())?;

    emit("complete", "Comparison complete", 1.0);
    Ok(DiffResult {
        report,
        comparison_time_secs: started_at.elapsed().as_secs_f64(),
        json_report_path: json_path.to_string_lossy().to_string(),
        old_source: old_path.to_string(),
        new_source: new_path.to_string(),
    })
}

fn extract_geo_error(notice: &ValidationNotice) -> Option<GeoError> {
    if let Some(NoticeGeometry::PointAndLine {
        point,
        line,
        nearest_point: Some(nearest_point),
    }) = &notice.geometry
    {
        return Some(GeoError {
            stop_name: notice
                .context
                .get("stopName")
                .and_then(|value| value.as_str())
                .unwrap_or("Unknown")
                .to_string(),
            stop_lat: point.latitude,
            stop_lon: point.longitude,
            match_lat: nearest_point.latitude,
            match_lon: nearest_point.longitude,
            shape_path: line
                .iter()
                .map(|point| [point.latitude, point.longitude])
                .collect(),
        });
    }

    extract_legacy_geo_error(&notice.context)
}

fn extract_legacy_geo_error(
    context: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Option<GeoError> {
    let stop_location = context.get("stopLocation")?.as_array()?;
    let match_location = context.get("match")?.as_array()?;

    if stop_location.len() < 2 || match_location.len() < 2 {
        return None;
    }

    let stop_lat = stop_location[0].as_f64()?;
    let stop_lon = stop_location[1].as_f64()?;
    let match_lat = match_location[0].as_f64()?;
    let match_lon = match_location[1].as_f64()?;
    let stop_name = context
        .get("stopName")
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown")
        .to_string();

    // Extract shape path if available
    let shape_path = context
        .get("shapePath")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|pt| {
                    let arr = pt.as_array()?;
                    if arr.len() >= 2 {
                        Some([arr[0].as_f64()?, arr[1].as_f64()?])
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    Some(GeoError {
        stop_name,
        stop_lat,
        stop_lon,
        match_lat,
        match_lon,
        shape_path,
    })
}

fn download_url_to_path(url: &str, path: &std::path::Path) -> Result<(), anyhow::Error> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(format!("gtfs-validator-gui/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let mut response = client.get(url).send()?.error_for_status()?;

    let mut file = std::fs::File::create(path)?;
    std::io::copy(&mut response, &mut file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_existing_reports_registered_for_this_session_can_be_opened() {
        let directory = create_report_directory("validation-test").unwrap();
        let another = create_report_directory("validation-test").unwrap();
        assert_ne!(directory, another);
        let report = directory.join("report.json");
        let unrelated = another.join("report.json");
        std::fs::write(&report, "{}").unwrap();
        std::fs::write(&unrelated, "{}").unwrap();

        let state = AppState::default();
        state.register_reports([report.to_str().unwrap()]).unwrap();
        assert!(state.can_open_report(&report));
        assert!(!state.can_open_report(&unrelated));
        std::fs::remove_dir_all(directory).unwrap();
        std::fs::remove_dir_all(another).unwrap();
        assert!(!state.can_open_report(&report));
    }
}
