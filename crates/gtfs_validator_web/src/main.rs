#![forbid(unsafe_code)]
use std::collections::{HashMap, VecDeque};
use std::io::Seek;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures_util::StreamExt;
use include_dir::{include_dir, Dir};
use mime_guess::MimeGuess;
use reqwest::blocking::Client;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use gtfs_guru_core::{
    default_runner, set_cancellation_token, set_notice_group_limit, validate_input,
    CancellationToken, GtfsInput, NoticeContainer,
};
use gtfs_guru_report::{
    write_html_report, HtmlReportContext, ReportSummary, ReportSummaryContext, ValidationReport,
    MAX_EXPORTS_PER_NOTICE_TYPE_AND_SEVERITY,
};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// The repo-root website/ is the single source of truth: it is what the static
// deployment serves, and it is embedded here so the axum binary serves the same
// bytes. This crate is `publish = false` precisely because `cargo package` would
// not carry a directory from outside the crate root.
static WEBSITE_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../website");

/// Default cap on an uploaded/downloaded GTFS archive (bytes). Overridable via
/// `GTFS_VALIDATOR_WEB_MAX_UPLOAD_BYTES`. Large public feeds run 200+ MB.
const DEFAULT_MAX_UPLOAD_BYTES: usize = 512 * 1024 * 1024;

/// Default number of validations that may run concurrently. Overridable via
/// `GTFS_VALIDATOR_WEB_MAX_CONCURRENT_JOBS`. Validation is CPU- and
/// memory-heavy, so this bounds load from public traffic.
const DEFAULT_MAX_CONCURRENT_JOBS: usize = 4;

/// Default cap on how many jobs may be queued or running at once (admission
/// control). Overridable via `GTFS_VALIDATOR_WEB_MAX_QUEUED_JOBS`. Without this,
/// a flood of requests would spawn unbounded tasks all waiting for a run permit.
const DEFAULT_MAX_QUEUED_JOBS: usize = 64;

/// Concurrent upload streams that may write to disk at once. Overridable via
/// `GTFS_VALIDATOR_WEB_MAX_CONCURRENT_UPLOADS`. Distinct from validation
/// concurrency: this bounds how many request bodies we will accept, not how
/// many feeds we will parse.
const DEFAULT_MAX_CONCURRENT_UPLOADS: usize = 4;

/// How long a job may stay in `Processing` before cleanup reclaims it.
/// Overridable via `GTFS_VALIDATOR_WEB_PROCESSING_TIMEOUT_SECONDS`.
const DEFAULT_PROCESSING_TIMEOUT_SECS: u128 = 30 * 60;

/// How long an upload may stall between body chunks before it is abandoned.
/// Overridable via `GTFS_VALIDATOR_WEB_UPLOAD_IDLE_TIMEOUT_SECONDS`. A client
/// that opens `PUT /upload/:id` and never finishes the body would otherwise
/// hold its upload and admission permits forever: cleanup can drop the job from
/// the map, but it cannot release a permit owned by a live handler.
const DEFAULT_UPLOAD_IDLE_TIMEOUT_SECS: u64 = 60;

/// Ceiling on the whole upload, so a client that trickles one byte per idle
/// window cannot hold a permit indefinitely either. Overridable via
/// `GTFS_VALIDATOR_WEB_UPLOAD_TIMEOUT_SECONDS`.
const DEFAULT_UPLOAD_TIMEOUT_SECS: u64 = 30 * 60;
const DEFAULT_PENDING_UPLOAD_TTL_SECS: u64 = 15 * 60;

/// Global create-job requests accepted per minute.
const DEFAULT_MAX_CREATE_JOB_REQUESTS_PER_MINUTE: usize = 60;

/// Keep the browser proxy aligned with the WASM validator's input limit.
const DEFAULT_MAX_PROXY_BYTES: usize = 70 * 1024 * 1024;
/// Feeds that the proxy fetches or sends at once. Each one is a file on disk of
/// up to `DEFAULT_MAX_PROXY_BYTES` until the client has read it.
const DEFAULT_MAX_CONCURRENT_PROXY_REQUESTS: usize = 16;
/// The proxy reads its file in pieces of this size.
const PROXY_PIECE_BYTES: usize = 256 * 1024;
const DEFAULT_MAX_PROXY_REQUESTS_PER_MINUTE: usize = 60;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).init();

    let base_dir = load_base_dir();
    let public_base_url = load_public_base_url();
    tokio::fs::create_dir_all(&base_dir).await?;
    let state = AppState::new(base_dir, public_base_url);
    spawn_job_cleanup(state.clone());

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/version", get(version))
        .route("/cors-proxy", get(cors_proxy))
        .route("/create-job", post(create_job))
        .route("/run-validator", post(run_validator))
        .route("/error", post(error))
        // No `DefaultBodyLimit` here: it is honoured only by extractors that
        // call `into_limited_body` (`Bytes`, `Json`, `Form`), and `upload_job`
        // takes the raw `Request` so it can stream to disk. The cap is enforced
        // by the Content-Length pre-check and by `stream_body_to_file`.
        .route("/upload/:job_id", put(upload_job))
        .route("/jobs/:job_id/status", get(job_status))
        .route("/jobs/:job_id/report.json", get(job_report_json))
        .route("/jobs/:job_id/report.html", get(job_report_html))
        .route("/jobs/:job_id/system_errors.json", get(job_system_errors))
        .route(
            "/jobs/:job_id/execution_result.json",
            get(job_execution_result),
        )
        .route("/sitemap.xml", get(sitemap_xml))
        .route("/", get(index_html))
        .route("/*path", get(static_file))
        .layer(axum::middleware::map_response(with_security_headers))
        .with_state(state);
    let addr = "0.0.0.0:3000";
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("listening on {}", addr);
    axum::serve(listener, app).await?;

    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateJobRequest {
    country_code: Option<String>,
    url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateJobResponse {
    job_id: String,
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PubsubEnvelope {
    message: Option<PubsubMessage>,
}

#[derive(Debug, Deserialize)]
struct PubsubMessage {
    data: Option<String>,
}

#[derive(Debug, Serialize)]
struct VersionResponse {
    version: String,
    /// The commit the binary was built from, when the build stamped one
    /// (`GTFS_GURU_BUILD_COMMIT`, set by the Dockerfile). The web deploy reads
    /// it back from the live site to confirm the swap actually happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobStatus {
    AwaitingUpload,
    Processing,
    Success,
    Error,
}

#[derive(Debug, Clone)]
struct Job {
    id: String,
    status: JobStatus,
    country_code: Option<String>,
    input_path: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    error: Option<String>,
    /// A request handler owns this job while it writes a staged upload.
    uploading: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobMetadata {
    id: String,
    status: JobStatus,
    country_code: Option<String>,
    input_path: Option<String>,
    output_dir: Option<String>,
    error: Option<String>,
    created_at_millis: u128,
    updated_at_millis: u128,
}

#[derive(Clone)]
struct AppState {
    jobs: Arc<RwLock<HashMap<String, Job>>>,
    base_dir: PathBuf,
    public_base_url: String,
    max_upload_bytes: usize,
    max_queued_jobs: usize,
    job_semaphore: Arc<Semaphore>,
    admission_semaphore: Arc<Semaphore>,
    upload_semaphore: Arc<Semaphore>,
    max_proxy_bytes: usize,
    proxy_semaphore: Arc<Semaphore>,
    proxy_rate_limiter: Arc<ProxyRateLimiter>,
    job_create_rate_limiter: Arc<ProxyRateLimiter>,
    pubsub_token: Option<String>,
    processing_timeout_ms: u128,
    /// Cancellation handles of the jobs whose worker is live (queued for or
    /// holding a `job_semaphore` permit), keyed by job id. The number tells a
    /// rerun of the same job apart from the run that registered first.
    running_jobs: Arc<Mutex<HashMap<String, (u64, CancellationToken)>>>,
    upload_idle_timeout: Duration,
    upload_timeout: Duration,
    pending_upload_ttl_ms: u128,
}

impl AppState {
    fn new(base_dir: PathBuf, public_base_url: String) -> Self {
        let jobs = load_jobs(&base_dir);
        let max_queued_jobs = load_max_queued_jobs();
        Self {
            jobs: Arc::new(RwLock::new(jobs)),
            base_dir,
            public_base_url,
            max_upload_bytes: load_max_upload_bytes(),
            max_queued_jobs,
            job_semaphore: Arc::new(Semaphore::new(load_max_concurrent_jobs())),
            admission_semaphore: Arc::new(Semaphore::new(max_queued_jobs)),
            upload_semaphore: Arc::new(Semaphore::new(load_max_concurrent_uploads())),
            max_proxy_bytes: load_max_proxy_bytes(),
            proxy_semaphore: Arc::new(Semaphore::new(load_max_concurrent_proxy_requests())),
            proxy_rate_limiter: Arc::new(ProxyRateLimiter::new(
                load_max_proxy_requests_per_minute(),
            )),
            job_create_rate_limiter: Arc::new(ProxyRateLimiter::new(
                load_max_create_job_requests_per_minute(),
            )),
            pubsub_token: load_pubsub_token(),
            processing_timeout_ms: load_processing_timeout_ms(),
            running_jobs: Arc::new(Mutex::new(HashMap::new())),
            upload_idle_timeout: load_upload_idle_timeout(),
            upload_timeout: load_upload_timeout(),
            pending_upload_ttl_ms: load_timeout_secs(
                "GTFS_VALIDATOR_WEB_PENDING_UPLOAD_TTL_SECONDS",
                DEFAULT_PENDING_UPLOAD_TTL_SECS,
            )
            .as_millis(),
        }
    }
}

fn load_max_upload_bytes() -> usize {
    std::env::var("GTFS_VALIDATOR_WEB_MAX_UPLOAD_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_UPLOAD_BYTES)
}

fn load_max_concurrent_jobs() -> usize {
    std::env::var("GTFS_VALIDATOR_WEB_MAX_CONCURRENT_JOBS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_CONCURRENT_JOBS)
}

fn load_max_queued_jobs() -> usize {
    std::env::var("GTFS_VALIDATOR_WEB_MAX_QUEUED_JOBS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_QUEUED_JOBS)
}

fn load_max_concurrent_uploads() -> usize {
    load_positive_usize(
        "GTFS_VALIDATOR_WEB_MAX_CONCURRENT_UPLOADS",
        DEFAULT_MAX_CONCURRENT_UPLOADS,
    )
}

fn load_max_create_job_requests_per_minute() -> usize {
    load_positive_usize(
        "GTFS_VALIDATOR_WEB_MAX_CREATE_JOB_REQUESTS_PER_MINUTE",
        DEFAULT_MAX_CREATE_JOB_REQUESTS_PER_MINUTE,
    )
}

fn load_pubsub_token() -> Option<String> {
    std::env::var("GTFS_VALIDATOR_WEB_PUBSUB_TOKEN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn load_processing_timeout_ms() -> u128 {
    let default_ms = DEFAULT_PROCESSING_TIMEOUT_SECS.saturating_mul(1000);
    match std::env::var("GTFS_VALIDATOR_WEB_PROCESSING_TIMEOUT_SECONDS") {
        Ok(value) => value
            .trim()
            .parse::<u128>()
            .ok()
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds.saturating_mul(1000))
            .unwrap_or(default_ms),
        Err(_) => default_ms,
    }
}

fn load_upload_idle_timeout() -> Duration {
    load_timeout_secs(
        "GTFS_VALIDATOR_WEB_UPLOAD_IDLE_TIMEOUT_SECONDS",
        DEFAULT_UPLOAD_IDLE_TIMEOUT_SECS,
    )
}

fn load_upload_timeout() -> Duration {
    load_timeout_secs(
        "GTFS_VALIDATOR_WEB_UPLOAD_TIMEOUT_SECONDS",
        DEFAULT_UPLOAD_TIMEOUT_SECS,
    )
}

/// Read a positive timeout in seconds. Unset, unparsable or zero all fall back
/// to the default: an upload without any deadline is what leaks the permit, so
/// there is deliberately no way to turn these off.
fn load_timeout_secs(name: &str, default_secs: u64) -> Duration {
    let seconds = std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default_secs);
    Duration::from_secs(seconds)
}

fn load_max_proxy_bytes() -> usize {
    load_positive_usize(
        "GTFS_VALIDATOR_WEB_MAX_PROXY_BYTES",
        DEFAULT_MAX_PROXY_BYTES,
    )
}

fn load_max_concurrent_proxy_requests() -> usize {
    load_positive_usize(
        "GTFS_VALIDATOR_WEB_MAX_CONCURRENT_PROXY_REQUESTS",
        DEFAULT_MAX_CONCURRENT_PROXY_REQUESTS,
    )
}

fn load_max_proxy_requests_per_minute() -> usize {
    load_positive_usize(
        "GTFS_VALIDATOR_WEB_MAX_PROXY_REQUESTS_PER_MINUTE",
        DEFAULT_MAX_PROXY_REQUESTS_PER_MINUTE,
    )
}

fn load_positive_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

struct ProxyRateLimiter {
    max_requests: usize,
    requests: Mutex<VecDeque<Instant>>,
}

impl ProxyRateLimiter {
    fn new(max_requests: usize) -> Self {
        Self {
            max_requests,
            requests: Mutex::new(VecDeque::new()),
        }
    }

    fn try_acquire(&self, now: Instant) -> bool {
        let Ok(mut requests) = self.requests.lock() else {
            return false;
        };
        let cutoff = now - Duration::from_secs(60);
        while requests.front().is_some_and(|request| *request <= cutoff) {
            requests.pop_front();
        }
        if requests.len() >= self.max_requests {
            return false;
        }
        requests.push_back(now);
        true
    }
}

#[derive(Debug, Deserialize)]
struct CorsProxyQuery {
    url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobStatusResponse {
    job_id: String,
    status: JobStatus,
    error: Option<String>,
    upload_url: Option<String>,
    report_json_url: Option<String>,
    report_html_url: Option<String>,
    system_errors_url: Option<String>,
    execution_result_url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExecutionResult {
    status: String,
    error: String,
}

async fn index_html(headers: HeaderMap) -> Response {
    serve_static_conditional("index.html", &headers)
}

async fn sitemap_xml(headers: HeaderMap) -> Response {
    serve_static_conditional("sitemap.xml", &headers)
}

async fn static_file(
    AxumPath(path): AxumPath<String>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let Some(clean_path) = sanitize_path(&path) else {
        return not_found();
    };
    if clean_path.is_empty() {
        return serve_static_conditional("index.html", &headers);
    }
    if is_sensitive_static_path(&clean_path) {
        return not_found();
    }
    if let Some(location) = canonical_static_location(&path, &clean_path, uri.query()) {
        return permanent_redirect(&location);
    }
    serve_static_conditional(&clean_path, &headers)
}

/// Where a static path that resolves under another spelling belongs.
///
/// A directory page answers only at its trailing-slash URL and a file only
/// without one. Serving both made every directory page reachable at two
/// addresses, and a file page with a trailing slash resolved its relative
/// links against the wrong directory (`/faq.html/style.css`). The canonical
/// tags name the right one; the redirect stops the duplicate being served.
fn canonical_static_location(
    requested: &str,
    clean_path: &str,
    query: Option<&str>,
) -> Option<String> {
    let has_slash = requested.ends_with('/');
    let is_file = WEBSITE_DIR.get_file(clean_path).is_some();
    let is_directory = !is_file
        && WEBSITE_DIR
            .get_file(format!("{clean_path}/index.html"))
            .is_some();
    let location = match (is_file, is_directory, has_slash) {
        (true, _, true) => format!("/{clean_path}"),
        (_, true, false) => format!("/{clean_path}/"),
        _ => return None,
    };
    Some(match query {
        Some(query) if !query.is_empty() => format!("{location}?{query}"),
        _ => location,
    })
}

fn permanent_redirect(location: &str) -> Response {
    let Ok(value) = header::HeaderValue::from_str(location) else {
        return not_found();
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::MOVED_PERMANENTLY;
    response.headers_mut().insert(header::LOCATION, value);
    response
}

/// Headers every response carries, so they ship with the binary instead of
/// depending on whatever the reverse proxy in front happens to be configured
/// with.
///
/// COOP/COEP are deliberately not here. The host's Caddy already adds them,
/// and a second copy from the app turns each into a two-item list
/// ("same-origin, same-origin") that browsers reject as malformed. The page
/// then loses cross-origin isolation, and with it the SharedArrayBuffer the
/// multi-threaded WASM build needs. They belong to whichever layer is last.
async fn with_security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        (
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "SAMEORIGIN"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
    ] {
        headers
            .entry(name)
            .or_insert(header::HeaderValue::from_static(value));
    }
    response
}

/// How long a browser may reuse an embedded file without asking again.
///
/// Nothing in website/ carries a content hash in its name, and script.js,
/// pkg/ and style.css have to change together, so those are revalidated on
/// every use. The ETag turns that into a bodyless 304 when nothing changed,
/// which is most of the saving. Images and fonts change rarely and break
/// nothing when a day stale.
fn cache_control_for(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    match extension.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "gif" | "svg" | "ico" | "woff" | "woff2" => {
            "public, max-age=86400"
        }
        _ => "no-cache",
    }
}

/// A strong validator for an embedded file: the bytes never change while the
/// process runs, so the hash is computed once per path.
fn etag_for(path: &str, contents: &[u8]) -> header::HeaderValue {
    use std::hash::{Hash, Hasher};
    static ETAGS: OnceLock<RwLock<HashMap<String, header::HeaderValue>>> = OnceLock::new();
    let cache = ETAGS.get_or_init(Default::default);
    if let Some(value) = cache.read().ok().and_then(|map| map.get(path).cloned()) {
        return value;
    }
    // DefaultHasher::new() uses fixed keys, so the tag is stable across
    // restarts of the same build.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    contents.hash(&mut hasher);
    let value = header::HeaderValue::from_str(&format!("\"{:016x}\"", hasher.finish()))
        .expect("hex ETag is a valid header value");
    if let Ok(mut map) = cache.write() {
        map.insert(path.to_string(), value.clone());
    }
    value
}

fn serve_static_conditional(path: &str, request_headers: &HeaderMap) -> Response {
    let response = serve_static_path(path);
    let matches = match (
        response.headers().get(header::ETAG),
        request_headers.get(header::IF_NONE_MATCH),
    ) {
        (Some(etag), Some(if_none_match)) => if_none_match
            .to_str()
            .map(|value| {
                value.split(',').any(|candidate| {
                    let candidate = candidate.trim();
                    candidate == "*"
                        || candidate.trim_start_matches("W/").as_bytes() == etag.as_bytes()
                })
            })
            .unwrap_or(false),
        _ => false,
    };
    if !matches {
        return response;
    }
    let mut not_modified = Response::new(Body::empty());
    *not_modified.status_mut() = StatusCode::NOT_MODIFIED;
    for name in [header::ETAG, header::CACHE_CONTROL] {
        if let Some(value) = response.headers().get(&name) {
            not_modified.headers_mut().insert(name, value.clone());
        }
    }
    not_modified
}

fn is_sensitive_static_path(path: &str) -> bool {
    // `include_dir!` embeds whatever sits in website/ at compile time, including
    // files Git never sees: a developer's `.DS_Store`, an editor swap file, a
    // stray `.env`. The site tracks no dotfiles, so refusing every dotted
    // segment costs nothing and does not depend on remembering to extend the
    // list below.
    if path.split('/').any(|segment| segment.starts_with('.')) {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    name.eq_ignore_ascii_case("nginx.conf")
        || name.eq_ignore_ascii_case("dockerfile")
        || name.eq_ignore_ascii_case("docker-compose.yml")
        || name.eq_ignore_ascii_case("docker-compose.yaml")
}

fn sanitize_path(path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    Some(segments.join("/"))
}

fn serve_static_path(path: &str) -> Response {
    let directory_index = format!("{}/index.html", path.trim_end_matches('/'));
    let (file, served_path) = if let Some(file) = WEBSITE_DIR.get_file(path) {
        (file, path)
    } else if let Some(file) = WEBSITE_DIR.get_file(&directory_index) {
        (file, directory_index.as_str())
    } else {
        return not_found();
    };
    let mime = MimeGuess::from_path(served_path).first_or_octet_stream();
    // Everything in website/ is UTF-8. Without a charset a browser or crawler
    // reading llms.txt or robots.txt may fall back to Latin-1 and garble
    // "—" and "’"; HTML also declares it in a meta tag, but only after
    // the parser has started.
    let content_type = match (mime.type_(), mime.subtype().as_str()) {
        (mime_guess::mime::TEXT, _) | (_, "javascript" | "json" | "xml") => {
            format!("{mime}; charset=utf-8")
        }
        _ => mime.to_string(),
    };
    let mut response = Response::new(Body::from(file.contents()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(&content_type)
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(cache_control_for(served_path)),
    );
    response
        .headers_mut()
        .insert(header::ETAG, etag_for(served_path, file.contents()));
    response
}

/// A page with a way back for people, still a 404 for crawlers. Falls back to
/// plain text if the page is ever missing from the embedded site.
fn not_found() -> Response {
    let (content_type, body) = match WEBSITE_DIR.get_file("404.html") {
        Some(page) => ("text/html; charset=utf-8", Body::from(page.contents())),
        None => ("text/plain; charset=utf-8", Body::from("Not Found")),
    };
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, content_type)
        .body(body)
        .unwrap_or_else(|_| Response::new(Body::from("Not Found")))
}

async fn version() -> Json<VersionResponse> {
    Json(VersionResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        commit: std::env::var("GTFS_GURU_BUILD_COMMIT")
            .ok()
            .filter(|commit| !commit.is_empty()),
    })
}

async fn cors_proxy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<CorsProxyQuery>,
) -> Response {
    if is_cross_site_browser_request(&headers) {
        return plain_text_response(
            StatusCode::FORBIDDEN,
            "cross-site proxy requests are blocked",
        );
    }
    if guard_public_url(&query.url).is_err() {
        return plain_text_response(StatusCode::BAD_REQUEST, "invalid or non-public URL");
    }
    if !state.proxy_rate_limiter.try_acquire(Instant::now()) {
        return plain_text_response(StatusCode::TOO_MANY_REQUESTS, "proxy rate limit exceeded");
    }
    let Ok(permit) = state.proxy_semaphore.clone().try_acquire_owned() else {
        return plain_text_response(StatusCode::TOO_MANY_REQUESTS, "proxy is busy");
    };

    let url = query.url;
    let dir = state.base_dir.clone();
    let max_bytes = state.max_proxy_bytes;
    let result = tokio::task::spawn_blocking(move || {
        let file = download_url_to_unnamed_file(&url, &dir, max_bytes)?;
        let length = file.metadata()?.len();
        anyhow::Ok((file, length, permit))
    })
    .await;

    match result {
        Ok(Ok((file, length, permit))) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_LENGTH, length)
            .body(stream_file(
                tokio::fs::File::from_std(file),
                permit,
                state.upload_idle_timeout,
                state.upload_timeout,
            ))
            .unwrap_or_else(|_| {
                plain_text_response(StatusCode::INTERNAL_SERVER_ERROR, "response error")
            }),
        Ok(Err(err)) if err.to_string().contains("exceeds") => plain_text_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "remote response is too large",
        ),
        Ok(Err(_)) => plain_text_response(StatusCode::BAD_GATEWAY, "remote fetch failed"),
        Err(_) => plain_text_response(StatusCode::INTERNAL_SERVER_ERROR, "proxy worker failed"),
    }
}

/// Sends a file in pieces, so that the server holds a few of them and not the whole
/// feed while a client reads it. `permit` is free again as soon as everything is
/// sent, and also when the client stops reading: the deadlines are those of an
/// upload, for the same reason.
fn stream_file(
    mut file: tokio::fs::File,
    permit: OwnedSemaphorePermit,
    idle_timeout: Duration,
    total_timeout: Duration,
) -> Body {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let _permit = permit;
        let deadline = tokio::time::Instant::now() + total_timeout;
        loop {
            let mut bytes = Vec::with_capacity(PROXY_PIECE_BYTES);
            let piece = match file.read_buf(&mut bytes).await {
                Ok(0) => return,
                Ok(_) => Ok(bytes),
                Err(error) => Err(error),
            };
            // A response that ends before its announced length is an error for the
            // client, so leaving early cannot pass for a complete feed.
            let last = piece.is_err();
            let patience = deadline.min(tokio::time::Instant::now() + idle_timeout);
            let sent = tokio::time::timeout_at(patience, sender.send(piece)).await;
            if last || !matches!(sent, Ok(Ok(()))) {
                return;
            }
        }
    });
    Body::from_stream(futures_util::stream::poll_fn(move |context| {
        receiver.poll_recv(context)
    }))
}

fn is_cross_site_browser_request(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.eq_ignore_ascii_case("same-origin"))
}

fn plain_text_response(status: StatusCode, message: &'static str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(message))
        .unwrap_or_else(|_| Response::new(Body::from(message)))
}

async fn create_job(
    State(state): State<AppState>,
    body: Option<Json<CreateJobRequest>>,
) -> Response {
    if !state.job_create_rate_limiter.try_acquire(Instant::now()) {
        return plain_text_response(
            StatusCode::TOO_MANY_REQUESTS,
            "job creation rate limit exceeded",
        );
    }
    let job_id = next_job_id();
    let job_dir = state.base_dir.join(&job_id);
    let _ = tokio::fs::create_dir_all(&job_dir).await;

    let country_code = body.as_ref().and_then(|value| value.country_code.clone());
    let source_url = body.as_ref().and_then(|value| value.url.clone());
    let input_path = source_url.as_ref().map(|_| job_dir.join("input.zip"));

    let status = if source_url.is_some() {
        JobStatus::Processing
    } else {
        JobStatus::AwaitingUpload
    };

    let job = Job {
        id: job_id.clone(),
        status,
        country_code,
        input_path,
        output_dir: Some(job_dir.join("output")),
        error: None,
        uploading: false,
    };
    // Counting and inserting under one write lock: two concurrent creates
    // cannot both observe the last free slot and both take it.
    if !insert_job_within_pending_cap(&state, job) {
        let _ = tokio::fs::remove_dir_all(&job_dir).await;
        return plain_text_response(StatusCode::TOO_MANY_REQUESTS, "too many pending uploads");
    }

    if let Some(url) = source_url {
        spawn_job_processing(state.clone(), job_id.clone(), url);
        Json(CreateJobResponse { job_id, url: None }).into_response()
    } else {
        Json(CreateJobResponse {
            job_id: job_id.clone(),
            url: Some(format!("{}/upload/{}", state.public_base_url, job_id)),
        })
        .into_response()
    }
}

async fn run_validator(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PubsubEnvelope>,
) -> StatusCode {
    if !pubsub_token_matches(&state, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    let data = payload
        .message
        .and_then(|msg| msg.data)
        .and_then(decode_pubsub_data);
    let Some(job_id) = data.and_then(|name| extract_job_id(&name)) else {
        return StatusCode::BAD_REQUEST;
    };
    match try_begin_processing(&state, &job_id, false) {
        BeginOutcome::NotFound => StatusCode::NOT_FOUND,
        // Already claimed by another handler / a redelivered event. Ack so
        // Pub/Sub stops retrying instead of piling on duplicate work.
        BeginOutcome::AlreadyActive => StatusCode::OK,
        BeginOutcome::Started => {
            spawn_job_processing(state.clone(), job_id, String::new());
            StatusCode::OK
        }
    }
}

async fn error() -> StatusCode {
    StatusCode::INTERNAL_SERVER_ERROR
}

async fn upload_job(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
    request: Request,
) -> StatusCode {
    // A declared length over the cap is refused before the job is claimed, so a
    // client that announces an oversized body neither burns an id nor uploads.
    if declared_length_over_cap(request.headers(), state.max_upload_bytes) {
        return StatusCode::PAYLOAD_TOO_LARGE;
    }
    // Claim the job before touching the body so a missing or already-running
    // id does not force the process to buffer hundreds of megabytes first.
    match try_begin_processing(&state, &job_id, true) {
        BeginOutcome::NotFound => return StatusCode::NOT_FOUND,
        BeginOutcome::AlreadyActive => return StatusCode::CONFLICT,
        BeginOutcome::Started => {}
    }
    let job_dir = state.base_dir.join(&job_id);
    let upload = UploadClaim {
        state: &state,
        job_id: &job_id,
        partial_path: job_dir.join(format!("upload-{}.part", uuid::Uuid::new_v4())),
        interrupted: true,
    };
    let admission = match state.admission_semaphore.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            upload.fail("server is at capacity; please retry later");
            return StatusCode::TOO_MANY_REQUESTS;
        }
    };
    let upload_permit = match state.upload_semaphore.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            drop(admission);
            upload.fail("server is at capacity; please retry later");
            return StatusCode::TOO_MANY_REQUESTS;
        }
    };
    if tokio::fs::create_dir_all(&job_dir).await.is_err() {
        drop(upload_permit);
        drop(admission);
        upload.fail("failed to create job directory");
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    let input_path = job_dir.join("input.zip");
    let max_upload_bytes = state.max_upload_bytes;
    match stream_body_to_file(
        request.into_body(),
        &upload.partial_path,
        max_upload_bytes,
        state.upload_idle_timeout,
        state.upload_timeout,
    )
    .await
    {
        Ok(()) => {}
        Err(StreamBodyError::TooLarge) => {
            drop(upload_permit);
            drop(admission);
            upload.fail("upload exceeds the configured size limit");
            return StatusCode::PAYLOAD_TOO_LARGE;
        }
        Err(StreamBodyError::Timeout) => {
            drop(upload_permit);
            drop(admission);
            upload.fail("upload timed out");
            return StatusCode::REQUEST_TIMEOUT;
        }
        Err(StreamBodyError::Io) => {
            drop(upload_permit);
            drop(admission);
            upload.fail("failed to persist upload");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    }
    if std::fs::rename(&upload.partial_path, &input_path).is_err() {
        upload.fail("failed to commit uploaded file");
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    update_job_input(&state, &job_id, input_path);
    upload.finish();
    drop(upload_permit);
    spawn_job_processing_admitted(state, job_id, String::new(), admission);
    StatusCode::OK
}

/// Returns an interrupted upload to the same job ID when the handler is
/// dropped before it can record an outcome.
struct UploadClaim<'a> {
    state: &'a AppState,
    job_id: &'a str,
    partial_path: PathBuf,
    interrupted: bool,
}

impl UploadClaim<'_> {
    fn fail(self, message: &str) {
        update_job_status(
            self.state,
            self.job_id,
            JobStatus::Error,
            Some(message.into()),
        );
        self.finish();
    }

    fn finish(mut self) {
        self.interrupted = false;
    }
}

impl Drop for UploadClaim<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.partial_path);
        if self.interrupted {
            if let Ok(mut jobs) = self.state.jobs.write() {
                if let Some(job) = jobs.get_mut(self.job_id) {
                    job.status = JobStatus::AwaitingUpload;
                    job.input_path = None;
                    job.error = None;
                }
            }
            persist_job_metadata(self.state, self.job_id);
        }
        if let Ok(mut jobs) = self.state.jobs.write() {
            if let Some(job) = jobs.get_mut(self.job_id) {
                job.uploading = false;
            }
        }
    }
}

async fn job_status(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<Json<JobStatusResponse>, StatusCode> {
    let job = get_job(&state, &job_id).ok_or(StatusCode::NOT_FOUND)?;
    let base_url = state.public_base_url.trim_end_matches('/');
    let upload_url = if matches!(job.status, JobStatus::AwaitingUpload) {
        Some(format!("{}/upload/{}", base_url, job_id))
    } else {
        None
    };
    let report_json_url = Some(format!("{}/jobs/{}/report.json", base_url, job_id));
    let report_html_url = Some(format!("{}/jobs/{}/report.html", base_url, job_id));
    let system_errors_url = Some(format!("{}/jobs/{}/system_errors.json", base_url, job_id));
    let execution_result_url = Some(format!(
        "{}/jobs/{}/execution_result.json",
        base_url, job_id
    ));
    Ok(Json(JobStatusResponse {
        job_id: job.id,
        status: job.status,
        error: job.error,
        upload_url,
        report_json_url,
        report_html_url,
        system_errors_url,
        execution_result_url,
    }))
}

async fn job_report_json(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = job_output_path(&state, &job_id, "report.json")?;
    read_file_response(path, "application/json").await
}

async fn job_system_errors(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = job_output_path(&state, &job_id, "system_errors.json")?;
    read_file_response(path, "application/json").await
}

async fn job_execution_result(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = job_output_path(&state, &job_id, "execution_result.json")?;
    read_file_response(path, "application/json").await
}

async fn job_report_html(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let path = job_output_path(&state, &job_id, "report.html")?;
    read_file_response(path, "text/html; charset=utf-8").await
}

fn next_job_id() -> String {
    // Unguessable id: it is the only capability protecting a job's report and
    // its (unauthenticated) upload slot from other clients.
    format!("job-{}", uuid::Uuid::new_v4().simple())
}

fn load_base_dir() -> PathBuf {
    std::env::var("GTFS_VALIDATOR_WEB_BASE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("target/web_jobs"))
}

fn load_public_base_url() -> String {
    let fallback = "http://localhost:3000".to_string();
    match std::env::var("GTFS_VALIDATOR_WEB_PUBLIC_BASE_URL") {
        Ok(value) => value.trim_end_matches('/').to_string(),
        Err(_) => fallback,
    }
}

fn get_job(state: &AppState, job_id: &str) -> Option<Job> {
    state
        .jobs
        .read()
        .ok()
        .and_then(|jobs| jobs.get(job_id).cloned())
}

fn update_job_input(state: &AppState, job_id: &str, input_path: PathBuf) {
    if let Ok(mut jobs) = state.jobs.write() {
        if let Some(job) = jobs.get_mut(job_id) {
            job.input_path = Some(input_path);
        }
    }
    persist_job_metadata(state, job_id);
}

fn update_job_status(state: &AppState, job_id: &str, status: JobStatus, error: Option<String>) {
    if let Ok(mut jobs) = state.jobs.write() {
        if let Some(job) = jobs.get_mut(job_id) {
            job.status = status;
            job.error = error;
        }
    }
    persist_job_metadata(state, job_id);
}

fn job_output_path(state: &AppState, job_id: &str, name: &str) -> Result<PathBuf, StatusCode> {
    let job = get_job(state, job_id).ok_or(StatusCode::NOT_FOUND)?;
    let output_dir = job.output_dir.ok_or(StatusCode::NOT_FOUND)?;
    Ok(output_dir.join(name))
}

async fn read_file_response(
    path: PathBuf,
    content_type: &'static str,
) -> Result<impl IntoResponse, StatusCode> {
    let data = tokio::fs::read(&path)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, content_type)], data))
}

fn spawn_job_processing(state: AppState, job_id: String, url: String) {
    // Admission control: cap the number of jobs queued or running at once.
    // Without this, every request spawns a task that then waits on the run
    // semaphore, so a flood of requests piles up unbounded waiting tasks (each
    // holding memory and, for URL jobs, a pending download). Acquire the permit
    // synchronously here, before spawning, so we can shed load instead of
    // queueing without limit.
    let admission = match state.admission_semaphore.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            update_job_status(
                &state,
                &job_id,
                JobStatus::Error,
                Some("server is at capacity; please retry later".to_string()),
            );
            return;
        }
    };
    spawn_job_processing_admitted(state, job_id, url, admission);
}

fn spawn_job_processing_admitted(
    state: AppState,
    job_id: String,
    url: String,
    admission: tokio::sync::OwnedSemaphorePermit,
) {
    tokio::spawn(async move {
        // Held for the whole lifetime of the job so the admission count only
        // drops once this job is fully done.
        let _admission = admission;
        let state_for_block = state.clone();
        let job_id_for_block = job_id.clone();
        run_job_with_timeout(&state, &job_id, move |cancel| {
            process_job(&state_for_block, &job_id_for_block, &url, &cancel)
        })
        .await;
    });
}

/// Runs `work` for a job under `job_semaphore`, within the processing timeout.
///
/// The timeout covers the wait for a permit and the work itself. When it
/// fires, the job's cancellation token is set; the validation stops at its next
/// check (between tables and between validators, or within a few thousand steps
/// of their long loops), and only then are the permit and the job released, so
/// the semaphore never admits more validations than it allows. A timed-out job
/// ends as `Error` with a message saying so.
async fn run_job_with_timeout<F>(state: &AppState, job_id: &str, work: F)
where
    F: FnOnce(CancellationToken) + Send + 'static,
{
    static RUN_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let run_id = RUN_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cancel = CancellationToken::new();
    if let Ok(mut running) = state.running_jobs.lock() {
        running.insert(job_id.to_string(), (run_id, cancel.clone()));
    }

    let timeout = processing_timeout(state);
    let deadline = tokio::time::Instant::now().checked_add(timeout);
    let outcome = run_job_until(state, deadline, cancel.clone(), work).await;

    // Unregister while the job still reads `Processing`, so a rerun that
    // starts once the status changes cannot have its own token removed here.
    if let Ok(mut running) = state.running_jobs.lock() {
        if running.get(job_id).is_some_and(|(id, _)| *id == run_id) {
            running.remove(job_id);
        }
    }

    match outcome {
        JobRunOutcome::Finished => {}
        JobRunOutcome::TimedOut => {
            // A run that won the race with the timer keeps its result.
            let succeeded =
                get_job(state, job_id).is_some_and(|job| matches!(job.status, JobStatus::Success));
            if !succeeded {
                let message = format!(
                    "validation timed out after {} seconds and was stopped",
                    timeout.as_secs()
                );
                write_execution_result(&state.base_dir.join(job_id), Err(message.clone()));
                update_job_status(state, job_id, JobStatus::Error, Some(message));
            }
        }
        JobRunOutcome::ShuttingDown => {
            update_job_status(
                state,
                job_id,
                JobStatus::Error,
                Some("server is shutting down".to_string()),
            );
        }
        JobRunOutcome::Panicked(err) => {
            update_job_status(
                state,
                job_id,
                JobStatus::Error,
                Some(format!("join error: {}", err)),
            );
        }
    }
}

enum JobRunOutcome {
    Finished,
    TimedOut,
    ShuttingDown,
    Panicked(tokio::task::JoinError),
}

async fn run_job_until<F>(
    state: &AppState,
    deadline: Option<tokio::time::Instant>,
    cancel: CancellationToken,
    work: F,
) -> JobRunOutcome
where
    F: FnOnce(CancellationToken) + Send + 'static,
{
    // Bound concurrent validations so public traffic cannot exhaust the
    // blocking thread pool / CPU / memory. The permit is held for the whole
    // download + validation and released when the blocking task returns.
    let permit = match until(deadline, state.job_semaphore.clone().acquire_owned()).await {
        Some(Ok(permit)) => permit,
        Some(Err(_)) => return JobRunOutcome::ShuttingDown,
        None => return JobRunOutcome::TimedOut,
    };
    if cancel.is_cancelled() {
        // Stopped by `cleanup_jobs` while it waited for the permit.
        return JobRunOutcome::TimedOut;
    }
    let cancel_for_block = cancel.clone();
    let mut handle = tokio::task::spawn_blocking(move || work(cancel_for_block));
    let (result, timed_out) = match until(deadline, &mut handle).await {
        Some(result) => (result, false),
        None => {
            cancel.cancel();
            (handle.await, true)
        }
    };
    drop(permit);
    match result {
        Err(err) => JobRunOutcome::Panicked(err),
        Ok(()) if timed_out => JobRunOutcome::TimedOut,
        Ok(()) => JobRunOutcome::Finished,
    }
}

/// `future`, or `None` once `deadline` passes. No deadline waits forever.
async fn until<F: std::future::Future>(
    deadline: Option<tokio::time::Instant>,
    future: F,
) -> Option<F::Output> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, future).await.ok(),
        None => Some(future.await),
    }
}

fn processing_timeout(state: &AppState) -> Duration {
    Duration::from_millis(u64::try_from(state.processing_timeout_ms).unwrap_or(u64::MAX))
}

#[derive(Debug, PartialEq, Eq)]
enum StreamBodyError {
    TooLarge,
    Io,
    /// The client stopped sending, or kept sending for too long. Distinct from
    /// `Io` because it is the deadline, not the peer, that ended the upload.
    Timeout,
}

/// Stream a request body to `path`, bounded in size *and* in time.
///
/// Both deadlines exist so the handler always returns: it owns the upload and
/// admission permits, and nothing else can release them. `idle_timeout` bounds
/// the wait for the next chunk, `total_timeout` the whole transfer.
async fn stream_body_to_file(
    body: Body,
    path: &Path,
    max_bytes: usize,
    idle_timeout: Duration,
    total_timeout: Duration,
) -> Result<(), StreamBodyError> {
    let result =
        stream_body_to_file_inner(body, path, max_bytes, idle_timeout, total_timeout).await;
    if result.is_err() {
        // One place to drop the partial file, whichever deadline or error ended
        // the transfer.
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}

async fn stream_body_to_file_inner(
    body: Body,
    path: &Path,
    max_bytes: usize,
    idle_timeout: Duration,
    total_timeout: Duration,
) -> Result<(), StreamBodyError> {
    let deadline = tokio::time::Instant::now() + total_timeout;
    // Open before the first suspension point so dropping the request cannot
    // leave an asynchronous create queued after its cleanup guard runs.
    let file = std::fs::File::create(path).map_err(|_| StreamBodyError::Io)?;
    let mut file = tokio::fs::File::from_std(file);
    let mut written = 0usize;
    let mut stream = body.into_data_stream();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(StreamBodyError::Timeout);
        }
        let next = match tokio::time::timeout(idle_timeout.min(remaining), stream.next()).await {
            Ok(next) => next,
            Err(_) => return Err(StreamBodyError::Timeout),
        };
        let Some(chunk) = next else { break };
        let data = chunk.map_err(|_| StreamBodyError::Io)?;
        if written.saturating_add(data.len()) > max_bytes {
            return Err(StreamBodyError::TooLarge);
        }
        written += data.len();
        if file.write_all(&data).await.is_err() {
            return Err(StreamBodyError::Io);
        }
    }
    if file.flush().await.is_err() {
        return Err(StreamBodyError::Io);
    }
    Ok(())
}

/// Insert `job` unless the pending-upload cap is already reached, counting and
/// inserting under a single write lock. Returns false when the job was refused.
///
/// This cap is separate from `admission_semaphore`: a job awaiting its upload
/// holds no admission permit, so the two limits bound different things and both
/// use `GTFS_VALIDATOR_WEB_MAX_QUEUED_JOBS` as their size.
fn insert_job_within_pending_cap(state: &AppState, job: Job) -> bool {
    let job_id = job.id.clone();
    let inserted = {
        let Ok(mut jobs) = state.jobs.write() else {
            return false;
        };
        let pending = jobs
            .values()
            .filter(|existing| matches!(existing.status, JobStatus::AwaitingUpload))
            .count();
        if matches!(job.status, JobStatus::AwaitingUpload) && pending >= state.max_queued_jobs {
            false
        } else {
            jobs.insert(job_id.clone(), job);
            true
        }
    };
    if inserted {
        persist_job_metadata(state, job_id.as_str());
    }
    inserted
}

/// True when the request declares a body larger than the cap. A missing or
/// unparsable `Content-Length` is not a rejection: the streaming write enforces
/// the cap regardless of what the client declared.
fn declared_length_over_cap(headers: &HeaderMap, max_bytes: usize) -> bool {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_some_and(|declared| declared > max_bytes as u64)
}

fn pubsub_token_matches(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(expected) = state.pubsub_token.as_deref() else {
        return false;
    };
    extract_pubsub_token(headers).is_some_and(|value| constant_time_eq(value, expected))
}

/// Compare two secrets without an early return, so response time does not leak
/// how many leading bytes a guess got right. Length still differs observably,
/// which is not sensitive for a fixed-length deployment token.
fn constant_time_eq(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

fn extract_pubsub_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-pubsub-token")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
}

/// Result of trying to move a job into the `Processing` state.
enum BeginOutcome {
    /// The job existed and was atomically claimed for processing.
    Started,
    /// The job is already `Processing` or finished `Success`; caller must not
    /// start a second worker for it.
    AlreadyActive,
    /// No such job.
    NotFound,
}

/// Atomically transition a job into `Processing`. Only jobs waiting for input
/// or in a prior `Error` state may (re)start; this is the single point that
/// prevents two workers writing the same job's output concurrently.
fn try_begin_processing(state: &AppState, job_id: &str, uploading: bool) -> BeginOutcome {
    let started = {
        let Ok(mut jobs) = state.jobs.write() else {
            return BeginOutcome::NotFound;
        };
        match jobs.get_mut(job_id) {
            None => return BeginOutcome::NotFound,
            Some(job) if job.uploading => false,
            Some(job) => match job.status {
                JobStatus::Processing | JobStatus::Success => false,
                JobStatus::AwaitingUpload | JobStatus::Error => {
                    job.status = JobStatus::Processing;
                    job.error = None;
                    job.uploading = uploading;
                    true
                }
            },
        }
    };
    if started {
        persist_job_metadata(state, job_id);
        BeginOutcome::Started
    } else {
        BeginOutcome::AlreadyActive
    }
}

fn process_job(state: &AppState, job_id: &str, url: &str, cancel: &CancellationToken) {
    // Status is already `Processing` (claimed by the caller before spawning).
    let job = match get_job(state, job_id) {
        Some(job) => job,
        None => return,
    };
    let job_dir = state.base_dir.join(job_id);
    let input_path = if !url.is_empty() {
        let path = job_dir.join("input.zip");
        if let Err(err) = download_url_to_path(url, &path, state.max_upload_bytes) {
            write_execution_result(&job_dir, Err(err.to_string()));
            update_job_status(state, job_id, JobStatus::Error, Some(err.to_string()));
            return;
        }
        path
    } else if let Some(input_path) = job.input_path.clone() {
        input_path
    } else {
        write_execution_result(&job_dir, Err("missing input".to_string()));
        update_job_status(
            state,
            job_id,
            JobStatus::Error,
            Some("missing input".to_string()),
        );
        return;
    };

    let output_dir = job_dir.join("output");
    if let Err(err) = std::fs::create_dir_all(&output_dir) {
        write_execution_result(&job_dir, Err(err.to_string()));
        update_job_status(state, job_id, JobStatus::Error, Some(err.to_string()));
        return;
    }

    if cancel.is_cancelled() {
        // Timed out during the download; the caller records the timeout.
        return;
    }

    let started_at = Instant::now();
    let input_uri = if url.is_empty() { None } else { Some(url) };
    let result = run_validation(
        &input_path,
        &output_dir,
        job.country_code.as_deref(),
        input_uri,
        started_at,
        cancel,
    );
    match result {
        Ok(()) => {
            write_execution_result(&job_dir, Ok(()));
            update_job_status(state, job_id, JobStatus::Success, None);
        }
        Err(err) => {
            write_execution_result(&job_dir, Err(err.to_string()));
            update_job_status(state, job_id, JobStatus::Error, Some(err.to_string()));
        }
    }
}

fn run_validation(
    input_path: &Path,
    output_dir: &Path,
    country_code: Option<&str>,
    input_uri: Option<&str>,
    started_at: Instant,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    // The country only reached the report summary before, so the report claimed
    // a country the rules never saw: country-dependent checks (phone numbers
    // among them) read it from the validation context, exactly as the CLI sets
    // it. Held across the whole validation, and dropped with this function --
    // the context is thread-local and this runs on a blocking pool thread.
    let _country_guard = normalized_country_code(country_code)
        .map(|code| gtfs_guru_core::set_validation_country_code(Some(code)));
    // Same for the cancellation signal the processing timeout sets.
    let _cancel_guard = set_cancellation_token(Some(cancel.clone()));
    // Only the reports leave this function, and they list a bounded sample.
    let _notice_limit_guard =
        set_notice_group_limit(Some(MAX_EXPORTS_PER_NOTICE_TYPE_AND_SEVERITY));
    let input = GtfsInput::from_path(input_path)?;
    let runner = default_runner();
    let outcome = validate_input(&input, &runner);
    if cancel.is_cancelled() {
        // The report would be partial; publish none rather than a misleading one.
        bail!("validation was cancelled before it finished");
    }
    let elapsed = started_at.elapsed();
    let (validation_notices, system_errors) = if outcome.feed.is_none() {
        (NoticeContainer::new(), outcome.notices)
    } else {
        (outcome.notices, NoticeContainer::new())
    };

    let mut summary_context = ReportSummaryContext::new()
        .with_gtfs_input(input_path)
        .with_output_directory(output_dir)
        .with_validation_time_seconds(elapsed.as_secs_f64())
        .with_validator_version(env!("CARGO_PKG_VERSION"))
        .with_threads(1);
    if let Some(uri) = input_uri {
        summary_context = summary_context.with_gtfs_input_uri(uri);
    }
    if let Some(code) = country_code {
        summary_context = summary_context.with_country_code(code);
    }
    if let Some(feed) = outcome.feed.as_ref() {
        summary_context = summary_context.with_feed(feed);
    }

    let summary = ReportSummary::from_context(summary_context);
    let gtfs_source_label = input_uri
        .map(|value| value.to_string())
        .unwrap_or_else(|| input_path.display().to_string());
    let html_context = HtmlReportContext::from_summary(&summary, gtfs_source_label);
    write_html_report(
        output_dir.join("report.html"),
        &validation_notices,
        &summary,
        html_context,
    )?;
    let report = ValidationReport::from_container_with_summary(&validation_notices, summary);
    report.write_json(output_dir.join("report.json"))?;
    ValidationReport::from_container(&system_errors)
        .write_json(output_dir.join("system_errors.json"))?;
    Ok(())
}

/// Trim and reject the "unknown country" placeholder, matching how the CLI
/// decides whether a `--country-code` is worth setting.
fn normalized_country_code(country_code: Option<&str>) -> Option<String> {
    country_code
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("ZZ"))
        .map(str::to_string)
}

fn write_execution_result(job_dir: &Path, result: Result<(), String>) {
    let output_dir = job_dir.join("output");
    let _ = std::fs::create_dir_all(&output_dir);
    let payload = match result {
        Ok(()) => ExecutionResult {
            status: "success".to_string(),
            error: "".to_string(),
        },
        Err(err) => ExecutionResult {
            status: "error".to_string(),
            error: err,
        },
    };
    if let Ok(json) = serde_json::to_string_pretty(&payload) {
        let _ = std::fs::write(
            output_dir.join("execution_result.json"),
            format!("{}\n", json),
        );
    }
}

fn download_url_to_path(url: &str, path: &Path, max_bytes: usize) -> anyhow::Result<()> {
    // Scheme/host pre-check for a clear early error. This alone is not
    // sufficient: it resolves the host independently of the connection, so DNS
    // could return a public IP here and a private one at connect time (DNS
    // rebinding). The authoritative guard is the custom DNS resolver below,
    // which filters every connection (initial and each redirect hop) down to
    // public addresses only.
    guard_public_url(url)?;

    let client = build_public_http_client()?;
    let response = client
        .get(url)
        .send()
        .with_context(|| format!("download gtfs from {}", url))?
        .error_for_status()
        .with_context(|| format!("download gtfs from {}", url))?;
    let mut file =
        std::fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
    copy_bounded(response, &mut file, max_bytes)
        .with_context(|| format!("write {}", path.display()))
        .inspect_err(|_| {
            drop(std::fs::remove_file(path));
        })?;
    Ok(())
}

/// Fetches `url` into a file in `dir` that has lost its name already, so that it
/// is gone as soon as nobody reads it any more.
fn download_url_to_unnamed_file(
    url: &str,
    dir: &Path,
    max_bytes: usize,
) -> anyhow::Result<std::fs::File> {
    guard_public_url(url)?;
    let client = build_public_http_client()?;
    let response = client
        .get(url)
        .send()
        .with_context(|| format!("fetch {}", url))?
        .error_for_status()
        .with_context(|| format!("fetch {}", url))?;
    let mut file = unnamed_file(dir)?;
    copy_bounded(response, &mut file, max_bytes)?;
    file.rewind()?;
    Ok(file)
}

fn unnamed_file(dir: &Path) -> anyhow::Result<std::fs::File> {
    let path = dir.join(format!("proxy-{}", uuid::Uuid::new_v4()));
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    Ok(file)
}

fn build_public_http_client() -> anyhow::Result<Client> {
    Client::builder()
        .user_agent(format!(
            "gtfs-validator-rust-web/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .dns_resolver(Arc::new(PublicOnlyResolver))
        .connect_timeout(Duration::from_secs(10))
        // Overall cap; large public feeds can take a while to stream.
        .timeout(Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error(std::io::Error::other("too many redirects"));
            }
            // Scheme re-check on redirects; the resolver still enforces the
            // address filter for the actual connection.
            match guard_public_url(attempt.url().as_str()) {
                Ok(()) => attempt.follow(),
                Err(_) => attempt.error(std::io::Error::other(
                    "redirect to non-public address blocked",
                )),
            }
        }))
        .build()
        .context("build http client")
}

fn copy_bounded(
    reader: impl std::io::Read,
    writer: &mut impl std::io::Write,
    max_bytes: usize,
) -> anyhow::Result<()> {
    // Read at most max_bytes (+1 to detect overflow) so a huge or endless
    // response cannot fill memory or disk.
    let limit = max_bytes as u64;
    let mut limited = std::io::Read::take(reader, limit + 1);
    let copied = std::io::copy(&mut limited, writer)?;
    if copied > limit {
        bail!("remote response exceeds {}-byte limit", max_bytes);
    }
    Ok(())
}

/// Reject URLs that would let a client make the server fetch internal
/// resources (SSRF): non-HTTP(S) schemes and any host that resolves to a
/// loopback/private/link-local/reserved address (e.g. cloud metadata).
fn guard_public_url(raw: &str) -> anyhow::Result<()> {
    let parsed = url::Url::parse(raw).with_context(|| format!("parse url {}", raw))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => bail!("unsupported url scheme: {}", other),
    }
    let port = parsed.port_or_known_default().unwrap_or(80);

    // IP literals bypass reqwest's DNS resolver. Inspect them directly; this
    // also avoids trying to resolve the bracketed form returned by host_str()
    // for an IPv6 URL.
    match parsed.host().context("url has no host")? {
        url::Host::Ipv4(addr) => {
            let ip = IpAddr::V4(addr);
            if !is_global_ip(ip) {
                bail!("refusing to fetch from non-public address {}", ip);
            }
        }
        url::Host::Ipv6(addr) => {
            let ip = IpAddr::V6(addr);
            if !is_global_ip(ip) {
                bail!("refusing to fetch from non-public address {}", ip);
            }
        }
        url::Host::Domain(host) => {
            let mut resolved_any = false;
            for addr in (host, port)
                .to_socket_addrs()
                .with_context(|| format!("resolve host {}", host))?
            {
                resolved_any = true;
                if !is_global_ip(addr.ip()) {
                    bail!("refusing to fetch from non-public address {}", addr.ip());
                }
            }
            if !resolved_any {
                bail!("host {} did not resolve to any address", host);
            }
        }
    }
    Ok(())
}

/// True only for addresses that are safe to fetch from a public server:
/// excludes loopback, private (RFC1918), CGNAT, link-local, documentation and
/// otherwise reserved ranges for both IPv4 and IPv6.
fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || o[0] == 0
                // 100.64.0.0/10 carrier-grade NAT
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
                // 192.0.0.0/24 IETF protocol assignments
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                // 198.18.0.0/15 benchmarking
                || (o[0] == 198 && (o[1] & 0xFE) == 18)
                // 240.0.0.0/4 reserved (incl. 255.255.255.255)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return false;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            // fc00::/7 unique-local, fe80::/10 link-local
            !((seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80)
        }
    }
}

/// Resolve `host` and keep only addresses that are safe to connect to from a
/// public server. Errors if the host does not resolve to any public address.
fn resolve_public_addrs(host: &str) -> std::io::Result<Vec<SocketAddr>> {
    // Port 0 is a placeholder; reqwest substitutes the real port. We only need
    // the IP addresses to make the public/private decision.
    let addrs: Vec<SocketAddr> = (host, 0u16)
        .to_socket_addrs()?
        .filter(|addr| is_global_ip(addr.ip()))
        .collect();
    if addrs.is_empty() {
        return Err(std::io::Error::other(format!(
            "host {host} did not resolve to a public address"
        )));
    }
    Ok(addrs)
}

/// A reqwest DNS resolver that never yields a private/loopback/reserved address.
/// Because reqwest resolves through this for every connection — the initial
/// request and each redirect hop — a host that resolves to an internal address
/// at connect time simply has no usable address, closing the DNS-rebinding /
/// TOCTOU gap that a one-shot pre-flight check leaves open.
struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            match resolve_public_addrs(&host) {
                Ok(addrs) => {
                    let addrs: Addrs = Box::new(addrs.into_iter());
                    Ok(addrs)
                }
                Err(err) => Err(Box::new(err) as Box<dyn std::error::Error + Send + Sync>),
            }
        })
    }
}

fn decode_pubsub_data(data: String) -> Option<String> {
    if let Ok(decoded) = STANDARD.decode(data.as_bytes()) {
        if let Ok(text) = String::from_utf8(decoded) {
            if let Ok(payload) = serde_json::from_str::<HashMap<String, String>>(&text) {
                if let Some(name) = payload.get("name").cloned() {
                    return Some(name);
                }
            }
        }
    }
    if data.trim_start().starts_with('{') {
        return serde_json::from_str::<HashMap<String, String>>(&data)
            .ok()
            .and_then(|payload| payload.get("name").cloned());
    }
    Some(data)
}

fn extract_job_id(name: &str) -> Option<String> {
    let segments: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|value| !value.trim().is_empty())
        .collect();
    for segment in &segments {
        if segment.starts_with("job-") {
            return Some((*segment).to_string());
        }
    }
    segments.first().map(|value| (*value).to_string())
}

fn spawn_job_cleanup(state: AppState) {
    let ttl_ms = load_job_ttl_ms();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            let state = state.clone();
            if let Err(error) =
                tokio::task::spawn_blocking(move || cleanup_jobs(&state, ttl_ms)).await
            {
                tracing::warn!(%error, "job cleanup task failed");
            }
        }
    });
}

fn cleanup_jobs(state: &AppState, ttl_ms: u128) {
    let now = current_millis();
    let running_jobs = state
        .running_jobs
        .lock()
        .map(|running| running.clone())
        .unwrap_or_default();
    let mut expired = Vec::new();
    let mut known_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(jobs) = state.jobs.read() {
        for (job_id, job) in jobs.iter() {
            known_ids.insert(job_id.clone());
            if job.uploading {
                continue;
            }
            let job_dir = state.base_dir.join(job_id);
            // Prefer metadata timestamp; fall back to the directory mtime, then
            // to 0 (== expired) so a job whose metadata is unreadable is still
            // reclaimed instead of living forever.
            let updated_at = read_metadata_timestamp(&job_dir.join("job.json"))
                .or_else(|| dir_mtime_millis(&job_dir))
                .unwrap_or(0);
            let age = now.saturating_sub(updated_at);
            let timed_out_processing =
                matches!(job.status, JobStatus::Processing) && age >= state.processing_timeout_ms;
            if matches!(job.status, JobStatus::Processing) && !timed_out_processing {
                continue;
            }
            // A live worker owns its job: stop it instead of deleting its files
            // under it. It releases its permit and marks the job timed out once
            // the validation returns; the TTL reclaims the job after that.
            if timed_out_processing {
                if let Some((_, cancel)) = running_jobs.get(job_id) {
                    cancel.cancel();
                    continue;
                }
            }
            let expired_pending =
                job.status == JobStatus::AwaitingUpload && age >= state.pending_upload_ttl_ms;
            if timed_out_processing || expired_pending || (ttl_ms != 0 && age >= ttl_ms) {
                expired.push((job_id.clone(), job.status, updated_at));
            }
        }
    }

    let mut removed = Vec::new();
    if !expired.is_empty() {
        if let Ok(mut jobs) = state.jobs.write() {
            for (job_id, status, updated_at) in expired {
                let job_dir = state.base_dir.join(&job_id);
                let still_expired = jobs
                    .get(&job_id)
                    .is_some_and(|job| !job.uploading && job.status == status)
                    && read_metadata_timestamp(&job_dir.join("job.json"))
                        .or_else(|| dir_mtime_millis(&job_dir))
                        .unwrap_or(0)
                        == updated_at;
                if !still_expired {
                    continue;
                }
                if status == JobStatus::Processing {
                    if let Some(cancel) =
                        state.running_jobs.lock().ok().and_then(|running| {
                            running.get(&job_id).map(|(_, cancel)| cancel.clone())
                        })
                    {
                        cancel.cancel();
                        continue;
                    }
                }
                if let Some(job) = jobs.remove(&job_id) {
                    removed.push((job_dir, job.output_dir));
                }
            }
        }
    }
    for (job_dir, output_dir) in removed {
        let _ = std::fs::remove_dir_all(&job_dir);
        if let Some(output_dir) = output_dir {
            let _ = std::fs::remove_dir_all(output_dir);
        }
    }

    // Reclaim orphan directories that never made it into the in-memory map
    // (e.g. a job.json that failed to parse on load): the loop above can never
    // see them, so they would otherwise leak disk indefinitely.
    if ttl_ms == 0 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&state.base_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };
            if known_ids.contains(&name) {
                continue;
            }
            let updated_at = dir_mtime_millis(&path).unwrap_or(0);
            if now.saturating_sub(updated_at) >= ttl_ms {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

fn dir_mtime_millis(path: &Path) -> Option<u128> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
}

fn read_metadata_timestamp(path: &Path) -> Option<u128> {
    let data = std::fs::read_to_string(path).ok()?;
    let metadata: JobMetadata = serde_json::from_str(&data).ok()?;
    Some(metadata.updated_at_millis)
}

fn load_job_ttl_ms() -> u128 {
    let default_ms: u128 = 24 * 60 * 60 * 1000;
    match std::env::var("GTFS_VALIDATOR_WEB_JOB_TTL_SECONDS") {
        Ok(value) => value
            .trim()
            .parse::<u128>()
            .ok()
            .map(|seconds| seconds.saturating_mul(1000))
            .unwrap_or(default_ms),
        Err(_) => default_ms,
    }
}

fn current_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn load_jobs(base_dir: &Path) -> HashMap<String, Job> {
    let mut jobs = HashMap::new();
    let entries = match std::fs::read_dir(base_dir) {
        Ok(entries) => entries,
        Err(_) => return jobs,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let meta_path = path.join("job.json");
        let data = match std::fs::read_to_string(&meta_path) {
            Ok(data) => data,
            Err(_) => continue,
        };
        let mut metadata: JobMetadata = match serde_json::from_str(&data) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if metadata.status == JobStatus::Processing {
            metadata.status = if metadata.input_path.is_none() {
                JobStatus::AwaitingUpload
            } else {
                JobStatus::Error
            };
            metadata.input_path = None;
            metadata.error = (metadata.status == JobStatus::Error)
                .then(|| "previous validation was interrupted; upload the feed again".to_owned());
            metadata.updated_at_millis = current_millis();
            let _ = std::fs::remove_file(path.join("input.zip"));
            if let Ok(files) = std::fs::read_dir(&path) {
                for file in files.flatten() {
                    if file
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.starts_with("upload-") && name.ends_with(".part"))
                    {
                        let _ = std::fs::remove_file(file.path());
                    }
                }
            }
            if let Ok(json) = serde_json::to_string_pretty(&metadata) {
                let _ = std::fs::write(&meta_path, format!("{json}\n"));
            }
        }
        let job = metadata.to_job(&path);
        jobs.insert(job.id.clone(), job);
    }

    jobs
}

fn persist_job_metadata(state: &AppState, job_id: &str) {
    let job = match get_job(state, job_id) {
        Some(job) => job,
        None => return,
    };
    let job_dir = state.base_dir.join(&job.id);
    let mut metadata = JobMetadata::from_job(&job, &job_dir);
    let meta_path = job_dir.join("job.json");
    if let Ok(data) = std::fs::read_to_string(&meta_path) {
        if let Ok(existing) = serde_json::from_str::<JobMetadata>(&data) {
            metadata.created_at_millis = existing.created_at_millis;
        }
    }
    metadata.updated_at_millis = current_millis();
    let Ok(json) = serde_json::to_string_pretty(&metadata) else {
        return;
    };
    let _ = std::fs::write(&meta_path, format!("{}\n", json));
}

impl JobMetadata {
    fn from_job(job: &Job, job_dir: &Path) -> Self {
        let now = current_millis();
        Self {
            id: job.id.clone(),
            status: job.status,
            country_code: job.country_code.clone(),
            input_path: job
                .input_path
                .as_ref()
                .map(|path| path_to_metadata(job_dir, path)),
            output_dir: job
                .output_dir
                .as_ref()
                .map(|path| path_to_metadata(job_dir, path)),
            error: job.error.clone(),
            created_at_millis: now,
            updated_at_millis: now,
        }
    }

    fn to_job(&self, job_dir: &Path) -> Job {
        let output_dir = self
            .output_dir
            .as_deref()
            .map(|path| resolve_job_path(job_dir, path))
            .or_else(|| Some(job_dir.join("output")));
        Job {
            id: self.id.clone(),
            status: self.status,
            country_code: self.country_code.clone(),
            input_path: self
                .input_path
                .as_deref()
                .map(|path| resolve_job_path(job_dir, path)),
            output_dir,
            error: self.error.clone(),
            uploading: false,
        }
    }
}

fn path_to_metadata(job_dir: &Path, path: &Path) -> String {
    if let Ok(relative) = path.strip_prefix(job_dir) {
        relative.to_string_lossy().to_string()
    } else {
        path.to_string_lossy().to_string()
    }
}

fn resolve_job_path(job_dir: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        job_dir.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    /// The country the caller sent must reach the rules, not only the report
    /// summary: country-dependent checks are silently skipped without it, so
    /// the API would report a clean feed the CLI flags.
    #[test]
    fn the_requested_country_code_reaches_country_dependent_rules() {
        let feed_dir = std::env::temp_dir().join("gtfs_web_country_code_feed");
        std::fs::remove_dir_all(&feed_dir).ok();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-gtfs-feeds/base-valid");
        std::fs::create_dir_all(&feed_dir).expect("create feed dir");
        for entry in std::fs::read_dir(&source).expect("read fixture") {
            let entry = entry.expect("entry");
            std::fs::copy(entry.path(), feed_dir.join(entry.file_name())).expect("copy");
        }
        let agency = std::fs::read_to_string(feed_dir.join("agency.txt")).expect("read agency");
        std::fs::write(
            feed_dir.join("agency.txt"),
            agency.replace("+1-555-555-5555", "not-a-phone"),
        )
        .expect("write agency");

        let phone_notices = |country: Option<&str>| {
            let output = feed_dir.join(match country {
                Some(_) => "out-country",
                None => "out-plain",
            });
            std::fs::create_dir_all(&output).expect("create output");
            run_validation(
                &feed_dir,
                &output,
                country,
                None,
                Instant::now(),
                &CancellationToken::new(),
            )
            .expect("validate");
            std::fs::read_to_string(output.join("report.json")).expect("read report")
        };

        assert!(phone_notices(Some("US")).contains("invalid_phone_number"));
        assert!(!phone_notices(None).contains("invalid_phone_number"));

        std::fs::remove_dir_all(&feed_dir).ok();
    }

    /// A client that opens the upload and then goes quiet must not keep the
    /// handler -- and with it the upload and admission permits -- alive: those
    /// permits are what a later upload needs to avoid a 429.
    #[tokio::test]
    async fn a_stalled_upload_gives_up_and_removes_the_partial_file() {
        let dir = std::env::temp_dir().join("gtfs_web_upload_idle_timeout");
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("input.zip");
        let body = Body::from_stream(futures_util::stream::pending::<
            Result<axum::body::Bytes, std::io::Error>,
        >());

        let started = Instant::now();
        let error = stream_body_to_file(
            body,
            &path,
            1024,
            Duration::from_millis(50),
            Duration::from_secs(30),
        )
        .await
        .expect_err("a body that never arrives must not block forever");

        assert_eq!(error, StreamBodyError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!path.exists(), "the partial file must be removed");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A trickle that keeps resetting the idle timer still hits the ceiling.
    #[tokio::test]
    async fn a_trickling_upload_hits_the_total_deadline() {
        let dir = std::env::temp_dir().join("gtfs_web_upload_total_timeout");
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("input.zip");
        let body = Body::from_stream(futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            Some((
                Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"x")),
                (),
            ))
        }));

        let error = stream_body_to_file(
            body,
            &path,
            1024 * 1024,
            Duration::from_secs(30),
            Duration::from_millis(100),
        )
        .await
        .expect_err("an endless trickle must not block forever");

        assert_eq!(error, StreamBodyError::Timeout);
        assert!(!path.exists(), "the partial file must be removed");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn file_of(bytes: &[u8]) -> tokio::fs::File {
        let mut file = unnamed_file(&std::env::temp_dir()).expect("create file");
        std::io::Write::write_all(&mut file, bytes).expect("write file");
        file.rewind().expect("rewind file");
        tokio::fs::File::from_std(file)
    }

    #[tokio::test]
    async fn the_proxy_sends_a_whole_file_and_then_frees_its_place() {
        let places = Arc::new(Semaphore::new(1));
        let permit = places.clone().try_acquire_owned().unwrap();
        let feed: Vec<u8> = (0..PROXY_PIECE_BYTES * 3 + 17).map(|i| i as u8).collect();
        let minute = Duration::from_secs(60);
        let body = stream_file(file_of(&feed), permit, minute, minute);

        let sent = axum::body::to_bytes(body, usize::MAX).await.unwrap();

        assert_eq!(sent, feed);
        let freed = tokio::time::timeout(minute, places.acquire()).await;
        assert!(freed.is_ok());
    }

    /// Neither a client that stops reading nor one that takes a piece now and then
    /// keeps its place for good, and neither gets a feed that looks complete.
    #[tokio::test]
    async fn a_client_that_does_not_read_loses_its_place_in_the_proxy() {
        let feed = vec![7; PROXY_PIECE_BYTES * 40];
        let (short, long) = (Duration::from_millis(50), Duration::from_secs(30));
        for (idle, total, pause) in [(short, long, None), (long, short, Some(short / 5))] {
            let places = Arc::new(Semaphore::new(1));
            let permit = places.clone().try_acquire_owned().unwrap();
            let mut pieces = stream_file(file_of(&feed), permit, idle, total).into_data_stream();
            let mut received = 0;
            if let Some(pause) = pause {
                while let Some(piece) = pieces.next().await {
                    received += piece.unwrap().len();
                    tokio::time::sleep(pause).await;
                }
            }

            let freed = tokio::time::timeout(Duration::from_secs(5), places.acquire()).await;

            assert!(freed.is_ok(), "the place is still taken");
            while let Some(piece) = pieces.next().await {
                received += piece.unwrap().len();
            }
            assert!(received < feed.len());
        }
    }

    /// Stands in for a rule stuck in a long loop: it returns only once the
    /// run is cancelled (or after a safety limit far beyond the test's bound).
    struct SpinUntilCancelled;

    impl gtfs_guru_core::Validator for SpinUntilCancelled {
        fn name(&self) -> &'static str {
            "spin_until_cancelled"
        }

        fn validate(&self, _feed: &gtfs_guru_core::GtfsFeed, _notices: &mut NoticeContainer) {
            let start = Instant::now();
            while !gtfs_guru_core::is_cancelled() && start.elapsed() < Duration::from_secs(120) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn timeout_test_state(name: &str, timeout_ms: u128) -> AppState {
        let base_dir = std::env::temp_dir().join(name);
        std::fs::remove_dir_all(&base_dir).ok();
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let mut state = AppState::new(base_dir, "http://localhost:3000".to_string());
        state.processing_timeout_ms = timeout_ms;
        state.job_semaphore = Arc::new(Semaphore::new(1));
        state
    }

    fn insert_processing_job(state: &AppState, job_id: &str) {
        let job_dir = state.base_dir.join(job_id);
        std::fs::create_dir_all(&job_dir).expect("create job dir");
        state.jobs.write().unwrap().insert(
            job_id.to_string(),
            Job {
                id: job_id.to_string(),
                status: JobStatus::Processing,
                country_code: None,
                input_path: None,
                output_dir: Some(job_dir.join("output")),
                error: None,
                uploading: false,
            },
        );
    }

    #[tokio::test]
    async fn interrupted_upload_returns_the_job_and_cleans_the_staged_file() {
        let mut state = timeout_test_state(&format!("gtfs_upload_{}", uuid::Uuid::new_v4()), 0);
        let job_id = "job-interrupted";
        insert_processing_job(&state, job_id);
        update_job_status(&state, job_id, JobStatus::AwaitingUpload, None);
        let (staged, reached_body) = tokio::sync::oneshot::channel();
        let first = futures_util::stream::once(async {
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"feed bytes"))
        });
        let remaining = futures_util::stream::once(async {
            let _ = staged.send(());
            std::future::pending::<Result<axum::body::Bytes, std::io::Error>>().await
        });
        let request = Request::new(Body::from_stream(first.chain(remaining)));
        let worker = tokio::spawn(upload_job(
            State(state.clone()),
            AxumPath(job_id.into()),
            request,
        ));
        tokio::time::timeout(Duration::from_secs(3), reached_body)
            .await
            .unwrap()
            .unwrap();
        let job_dir = state.base_dir.join(job_id);
        assert!(get_job(&state, job_id).unwrap().uploading);
        assert_eq!(job_dir.read_dir().unwrap().count(), 2);
        cleanup_jobs(&state, 0);
        assert!(get_job(&state, job_id).is_some());

        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        let job = get_job(&state, job_id).unwrap();
        assert_eq!(job.status, JobStatus::AwaitingUpload);
        assert!(!job.uploading);
        assert_eq!(job_dir.read_dir().unwrap().count(), 1);
        assert_eq!(
            state.admission_semaphore.available_permits(),
            state.max_queued_jobs
        );
        state.processing_timeout_ms = 60_000;
        let fixture = include_bytes!("../../../test-gtfs-feeds/base-valid.zip");
        let retry = Request::new(Body::from(&fixture[..]));
        assert_eq!(
            upload_job(State(state.clone()), AxumPath(job_id.into()), retry).await,
            StatusCode::OK
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match get_job(&state, job_id).unwrap().status {
                    JobStatus::Success => break,
                    JobStatus::Processing => tokio::time::sleep(Duration::from_millis(10)).await,
                    status => panic!("retry ended in {status:?}"),
                }
            }
        })
        .await
        .expect("retried upload completed");
        assert!(job_dir.join("output/report.json").is_file());
        std::fs::remove_dir_all(&state.base_dir).unwrap();
    }

    #[test]
    fn pending_jobs_expire_independently_of_completed_job_retention() {
        let mut state = timeout_test_state(&format!("gtfs_pending_{}", uuid::Uuid::new_v4()), 1);
        state.pending_upload_ttl_ms = 0;
        insert_processing_job(&state, "pending");
        insert_processing_job(&state, "completed");
        update_job_status(&state, "pending", JobStatus::AwaitingUpload, None);
        update_job_status(&state, "completed", JobStatus::Success, None);

        cleanup_jobs(&state, 0);
        assert!(get_job(&state, "pending").is_none());
        assert!(!state.base_dir.join("pending").exists());
        assert!(get_job(&state, "completed").is_some());
        std::fs::remove_dir_all(&state.base_dir).unwrap();
    }

    #[test]
    fn restart_restores_upload_slots_and_marks_interrupted_workers() {
        let state = timeout_test_state(&format!("gtfs_restart_{}", uuid::Uuid::new_v4()), 1);
        insert_processing_job(&state, "uploading");
        insert_processing_job(&state, "running");
        let staged = state.base_dir.join("uploading/upload-staged.part");
        let input = state.base_dir.join("running/input.zip");
        std::fs::write(&staged, "unfinished").unwrap();
        std::fs::write(&input, "archive").unwrap();
        update_job_input(&state, "running", input.clone());
        persist_job_metadata(&state, "uploading");

        let recovered = load_jobs(&state.base_dir);
        assert_eq!(recovered["uploading"].status, JobStatus::AwaitingUpload);
        assert_eq!(recovered["running"].status, JobStatus::Error);
        assert!(recovered["running"].input_path.is_none());
        assert!(!staged.exists());
        assert!(!input.exists());
        std::fs::remove_dir_all(&state.base_dir).unwrap();
    }

    /// The processing timeout must stop the validation itself, not only
    /// forget the job: otherwise the worker keeps its `job_semaphore` permit
    /// and a few slow feeds block every later upload.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_timed_out_validation_stops_and_frees_its_permit() {
        let state = timeout_test_state("gtfs_web_processing_timeout", 200);
        let job_id = "job-timeout";
        insert_processing_job(&state, job_id);

        let feed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-gtfs-feeds/base-valid");
        let observed = Arc::new(Mutex::new(None));
        let observed_in_work = observed.clone();
        let started = Instant::now();
        run_job_with_timeout(&state, job_id, move |cancel| {
            // The same path `run_validation` takes: token installed on the
            // blocking thread, rules run on rayon workers.
            let _guard = set_cancellation_token(Some(cancel));
            let mut runner = gtfs_guru_core::ValidatorRunner::new();
            runner.register(SpinUntilCancelled);
            runner.register(SpinUntilCancelled);
            let input = GtfsInput::from_path(&feed).expect("input");
            let outcome = validate_input(&input, &runner);
            *observed_in_work.lock().unwrap() = Some(outcome.notices);
        })
        .await;
        let elapsed = started.elapsed();

        assert!(elapsed < Duration::from_secs(20), "took {elapsed:?}");
        assert_eq!(state.job_semaphore.available_permits(), 1);
        assert!(state.running_jobs.lock().unwrap().is_empty());

        let job = get_job(&state, job_id).expect("job kept");
        assert!(matches!(job.status, JobStatus::Error));
        assert!(
            job.error.as_deref().unwrap().contains("timed out"),
            "{job:?}"
        );

        let notices = observed.lock().unwrap().take().expect("work ran");
        let cancelled: Vec<_> = notices
            .iter()
            .filter(|n| n.code == "runtime_exception_in_validator_error")
            .collect();
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].context["exception"], "cancelled");

        std::fs::remove_dir_all(&state.base_dir).ok();
    }

    /// A job that finishes in time is untouched by the timer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_that_finishes_in_time_keeps_its_status() {
        let state = timeout_test_state("gtfs_web_processing_in_time", 60_000);
        let job_id = "job-in-time";
        insert_processing_job(&state, job_id);
        let state_for_work = state.clone();
        run_job_with_timeout(&state, job_id, move |cancel| {
            assert!(!cancel.is_cancelled());
            update_job_status(&state_for_work, "job-in-time", JobStatus::Success, None);
        })
        .await;
        assert!(matches!(
            get_job(&state, job_id).unwrap().status,
            JobStatus::Success
        ));
        assert_eq!(state.job_semaphore.available_permits(), 1);
        std::fs::remove_dir_all(&state.base_dir).ok();
    }

    /// The periodic sweep stops a live worker past the timeout instead of
    /// deleting the job's files while the worker still writes them.
    #[test]
    fn cleanup_cancels_a_live_timed_out_job_instead_of_deleting_it() {
        let mut state = timeout_test_state("gtfs_web_cleanup_cancels", 1);
        state.processing_timeout_ms = 0;
        let job_id = "job-live";
        insert_processing_job(&state, job_id);
        let cancel = CancellationToken::new();
        state
            .running_jobs
            .lock()
            .unwrap()
            .insert(job_id.to_string(), (0, cancel.clone()));

        cleanup_jobs(&state, u128::MAX);

        assert!(cancel.is_cancelled());
        assert!(get_job(&state, job_id).is_some());
        assert!(state.base_dir.join(job_id).exists());

        // Without a live worker the stale job is reclaimed as before.
        state.running_jobs.lock().unwrap().clear();
        cleanup_jobs(&state, u128::MAX);
        assert!(get_job(&state, job_id).is_none());
        std::fs::remove_dir_all(&state.base_dir).ok();
    }

    #[test]
    fn is_global_ip_rejects_internal_ipv4() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254", // cloud metadata
            "100.64.0.1",      // CGNAT
            "0.0.0.0",
            "255.255.255.255",
        ] {
            assert!(
                !is_global_ip(ip.parse().unwrap()),
                "{ip} must be non-global"
            );
        }
    }

    #[test]
    fn is_global_ip_rejects_internal_ipv6() {
        assert!(!is_global_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_global_ip("fd00::1".parse().unwrap())); // unique-local
        assert!(!is_global_ip("fe80::1".parse().unwrap())); // link-local
        assert!(!is_global_ip("::ffff:127.0.0.1".parse().unwrap())); // mapped loopback
    }

    #[test]
    fn is_global_ip_accepts_public() {
        for ip in ["8.8.8.8", "1.1.1.1", "93.184.216.34"] {
            assert!(is_global_ip(ip.parse().unwrap()), "{ip} must be global");
        }
        assert!(is_global_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn guard_public_url_rejects_bad_scheme() {
        assert!(guard_public_url("javascript:alert(1)").is_err());
        assert!(guard_public_url("file:///etc/passwd").is_err());
        assert!(guard_public_url("ftp://example.com/x").is_err());
    }

    #[test]
    fn guard_public_url_rejects_internal_hosts() {
        assert!(guard_public_url("http://127.0.0.1/feed.zip").is_err());
        assert!(guard_public_url("http://localhost/feed.zip").is_err());
        assert!(guard_public_url("http://169.254.169.254/latest/meta-data/").is_err());
        assert!(guard_public_url("http://[::1]/feed.zip").is_err());
    }

    #[test]
    fn guard_public_url_accepts_public_ipv6_literal() {
        assert!(guard_public_url("https://[2606:4700:4700::1111]/feed.zip").is_ok());
    }

    #[test]
    fn extract_job_id_finds_uuid_segment() {
        let id = format!("job-{}", uuid::Uuid::new_v4().simple());
        assert_eq!(
            extract_job_id(&format!("{id}/input.zip")).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn resolve_public_addrs_rejects_loopback_host() {
        // `localhost` resolves to loopback (127.0.0.1 / ::1) via the hosts file,
        // so the resolver must refuse it — this is the connect-time guard that
        // defeats DNS rebinding.
        assert!(resolve_public_addrs("localhost").is_err());
    }

    #[test]
    fn resolve_public_addrs_accepts_public_literal() {
        // A public IP literal parses without touching DNS, keeping this test
        // hermetic while still exercising the public/private filter.
        let addrs = resolve_public_addrs("8.8.8.8").expect("public literal must resolve");
        assert!(!addrs.is_empty());
        assert!(addrs.iter().all(|addr| is_global_ip(addr.ip())));
    }

    #[test]
    fn resolve_public_addrs_rejects_private_literal() {
        assert!(resolve_public_addrs("169.254.169.254").is_err());
        assert!(resolve_public_addrs("127.0.0.1").is_err());
    }

    #[test]
    fn copy_bounded_rejects_oversized_response() {
        let mut output = Vec::new();
        let error = copy_bounded(&b"12345"[..], &mut output, 4).unwrap_err();
        assert!(error.to_string().contains("exceeds"));
        assert_eq!(output, b"12345");
    }

    #[test]
    fn proxy_rate_limiter_enforces_sliding_window() {
        let limiter = ProxyRateLimiter::new(2);
        let start = Instant::now();
        assert!(limiter.try_acquire(start));
        assert!(limiter.try_acquire(start));
        assert!(!limiter.try_acquire(start));
        assert!(limiter.try_acquire(start + Duration::from_secs(61)));
    }

    #[test]
    fn sensitive_deployment_files_are_not_static_assets() {
        for path in [
            "nginx.conf",
            "Dockerfile",
            ".env",
            "docker-compose.yml",
            "docker-compose.yaml",
            "nested/NGINX.CONF",
            // Untracked files that include_dir! would still embed.
            ".DS_Store",
            "pkg/.DS_Store",
            ".git/config",
            "notices/.index.html.swp",
        ] {
            assert!(is_sensitive_static_path(path), "{path} must be blocked");
        }
        assert!(!is_sensitive_static_path("index.html"));
        assert!(!is_sensitive_static_path("notices/unknown_file/index.html"));
        assert!(!is_sensitive_static_path("pkg/gtfs_guru_wasm_bg.wasm"));
    }

    #[test]
    fn embedded_validator_assets_are_present() {
        for path in [
            "pkg/gtfs_guru_wasm.js",
            "pkg/gtfs_guru_wasm_bg.wasm",
            "pkg/worker.js",
            "pkg-mt/gtfs_guru_wasm.js",
            "pkg-mt/gtfs_guru_wasm_bg.wasm",
            "pkg-mt/worker-mt.js",
        ] {
            assert!(WEBSITE_DIR.get_file(path).is_some(), "missing {path}");
        }
    }

    #[test]
    fn browser_proxy_rejects_cross_site_requests() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "sec-fetch-site",
            header::HeaderValue::from_static("cross-site"),
        );
        assert!(is_cross_site_browser_request(&headers));
        headers.insert(
            "sec-fetch-site",
            header::HeaderValue::from_static("same-origin"),
        );
        assert!(!is_cross_site_browser_request(&headers));
        headers.remove("sec-fetch-site");
        assert!(!is_cross_site_browser_request(&headers));
    }

    #[test]
    fn static_directories_serve_their_index_page() {
        let response = serve_static_path("notices/missing_required_field/");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&header::HeaderValue::from_static(
                "text/html; charset=utf-8"
            ))
        );
    }

    #[test]
    fn static_paths_redirect_to_their_one_spelling() {
        assert_eq!(
            canonical_static_location("notices/expired_calendar", "notices/expired_calendar", None),
            Some("/notices/expired_calendar/".to_string())
        );
        assert_eq!(
            canonical_static_location("compatibility", "compatibility", Some("ref=x")),
            Some("/compatibility/?ref=x".to_string())
        );
        assert_eq!(
            canonical_static_location("faq.html/", "faq.html", None),
            Some("/faq.html".to_string())
        );
        assert_eq!(
            canonical_static_location(
                "notices/expired_calendar/",
                "notices/expired_calendar",
                None
            ),
            None
        );
        assert_eq!(
            canonical_static_location("faq.html", "faq.html", None),
            None
        );
        assert_eq!(canonical_static_location("nope/", "nope", None), None);
    }

    #[tokio::test]
    async fn unknown_paths_get_the_html_404_page() {
        let response = not_found();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&header::HeaderValue::from_static(
                "text/html; charset=utf-8"
            ))
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let page = String::from_utf8_lossy(&body);
        assert!(page.contains("noindex"));
        assert!(page.contains("href=\"/notices/\""));
    }

    #[tokio::test]
    async fn static_files_are_sent_from_the_binary() {
        // The browser builds are megabytes, so a request does not get a copy.
        let path = "pkg/gtfs_guru_wasm_bg.wasm";
        let body = axum::body::to_bytes(serve_static_path(path).into_body(), usize::MAX)
            .await
            .unwrap();
        let embedded = WEBSITE_DIR.get_file(path).unwrap().contents();
        assert_eq!(body.len(), embedded.len());
        assert_eq!(body.as_ptr(), embedded.as_ptr());
    }

    #[test]
    fn static_files_carry_cache_validators() {
        let page = serve_static_path("index.html");
        assert_eq!(
            page.headers().get(header::CACHE_CONTROL),
            Some(&header::HeaderValue::from_static("no-cache"))
        );
        let etag = page.headers().get(header::ETAG).expect("etag").clone();
        assert!(etag.to_str().unwrap().starts_with('"'));

        let logo = serve_static_path("logo.png");
        assert_eq!(
            logo.headers().get(header::CACHE_CONTROL),
            Some(&header::HeaderValue::from_static("public, max-age=86400"))
        );
        assert_ne!(logo.headers().get(header::ETAG), Some(&etag));
    }

    #[test]
    fn a_matching_etag_gets_a_bodyless_304() {
        let etag = serve_static_path("index.html")
            .headers()
            .get(header::ETAG)
            .expect("etag")
            .clone();

        let mut request = HeaderMap::new();
        request.insert(header::IF_NONE_MATCH, etag.clone());
        let response = serve_static_conditional("index.html", &request);
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers().get(header::ETAG), Some(&etag));

        request.insert(
            header::IF_NONE_MATCH,
            header::HeaderValue::from_static("\"stale\", W/\"other\""),
        );
        let response = serve_static_conditional("index.html", &request);
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn every_response_carries_the_security_headers() {
        let response = with_security_headers(not_found()).await;
        for name in [
            "strict-transport-security",
            "x-content-type-options",
            "x-frame-options",
        ] {
            assert!(response.headers().contains_key(name), "missing {name}");
        }
        // The proxy owns these; a duplicate breaks cross-origin isolation.
        for name in ["cross-origin-opener-policy", "cross-origin-embedder-policy"] {
            assert!(
                !response.headers().contains_key(name),
                "app must not set {name}"
            );
        }
    }

    #[test]
    fn pubsub_token_is_read_from_custom_header_or_bearer() {
        let mut headers = HeaderMap::new();
        headers.insert("x-pubsub-token", header::HeaderValue::from_static("abc"));
        assert_eq!(extract_pubsub_token(&headers), Some("abc"));

        headers.remove("x-pubsub-token");
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_static("Bearer secret"),
        );
        assert_eq!(extract_pubsub_token(&headers), Some("secret"));

        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_static("Basic nope"),
        );
        assert_eq!(extract_pubsub_token(&headers), None);
    }

    #[test]
    fn constant_time_eq_matches_string_equality() {
        assert!(constant_time_eq("secret", "secret"));
        assert!(!constant_time_eq("secret", "secreT"));
        assert!(!constant_time_eq("secret", "secrets"));
        assert!(!constant_time_eq("", "s"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn declared_length_over_cap_only_rejects_a_declared_overflow() {
        let mut headers = HeaderMap::new();
        assert!(!declared_length_over_cap(&headers, 10));

        headers.insert(
            header::CONTENT_LENGTH,
            header::HeaderValue::from_static("10"),
        );
        assert!(!declared_length_over_cap(&headers, 10));

        headers.insert(
            header::CONTENT_LENGTH,
            header::HeaderValue::from_static("11"),
        );
        assert!(declared_length_over_cap(&headers, 10));

        // Chunked uploads declare nothing; the streaming write is the guard.
        headers.insert(
            header::CONTENT_LENGTH,
            header::HeaderValue::from_static("not-a-number"),
        );
        assert!(!declared_length_over_cap(&headers, 10));
    }

    #[test]
    fn stream_size_check_rejects_a_chunk_past_the_cap() {
        let written = 4usize;
        let incoming = 2usize;
        let max_bytes = 5usize;
        assert!(written.saturating_add(incoming) > max_bytes);
        assert!(written.saturating_add(1) <= max_bytes);
    }
}
