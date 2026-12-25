# Web API (gtfs-guru-web)

## Scope

- Axum-based HTTP service that runs the validator and serves report artifacts.
- Listens on `0.0.0.0:3000` inside the process. Production Compose binds that
  port to `127.0.0.1` on the host and puts Caddy in front.

## Configuration

- `GTFS_VALIDATOR_WEB_BASE_DIR` sets the job workspace directory (default: `target/web_jobs`).
- `GTFS_VALIDATOR_WEB_PUBLIC_BASE_URL` sets the base URL used for upload/report links.
- `GTFS_VALIDATOR_WEB_MAX_UPLOAD_BYTES` caps streamed upload and URL-download size (default: 512 MiB).
- `GTFS_VALIDATOR_WEB_MAX_CONCURRENT_JOBS` caps concurrent validations (default: 4).
- `GTFS_VALIDATOR_WEB_MAX_QUEUED_JOBS` sizes two separate caps (default: 64 each):
  jobs queued or running, and jobs awaiting an upload. A job awaiting its upload
  holds no admission permit, so the two are counted independently.
- `GTFS_VALIDATOR_WEB_MAX_CONCURRENT_UPLOADS` caps concurrent upload streams (default: 4).
- `GTFS_VALIDATOR_WEB_MAX_CREATE_JOB_REQUESTS_PER_MINUTE` rate-limits `POST /create-job` (default: 60).
- `GTFS_VALIDATOR_WEB_PROCESSING_TIMEOUT_SECONDS` bounds a job's time in `Processing`, queue wait included (default: 1800). When it passes, the validation is cancelled (it stops at its next check, between tables, between validators or inside their long loops), its concurrency slot is freed, and the job ends as `error` with a "timed out" message and no report.
- `GTFS_VALIDATOR_WEB_UPLOAD_IDLE_TIMEOUT_SECONDS` abandons an upload that stalls
  between body chunks (default: 60). Without it a half-finished `PUT /upload/:id`
  holds its upload and admission permits until the client disconnects.
- `GTFS_VALIDATOR_WEB_UPLOAD_TIMEOUT_SECONDS` caps the whole upload (default: 1800).
- `GTFS_VALIDATOR_WEB_PENDING_UPLOAD_TTL_SECONDS` expires jobs that still need
  their archive (default: 900). The cleanup sweep runs once a minute.
- `GTFS_VALIDATOR_WEB_PUBSUB_TOKEN` is required for `POST /run-validator`. Send it as
  `x-pubsub-token` or `Authorization: Bearer ...`. Unset or empty → 401.
- `GTFS_VALIDATOR_MAX_MEMBER_BYTES` / `GTFS_VALIDATOR_MAX_TOTAL_BYTES` cap zip
  inflation in the core loader (library defaults 4 GiB / 8 GiB). The 2 GiB
  Compose file lowers these.
- `GTFS_VALIDATOR_WEB_MAX_PROXY_BYTES` caps CORS-proxy responses (default: 70 MiB).
- `GTFS_VALIDATOR_WEB_MAX_CONCURRENT_PROXY_REQUESTS` caps the feeds that the
  proxy fetches or sends at once (default: 16). Each one is an unnamed file in the
  base directory until the client has read it. A client that stops reading loses its
  place after the timeouts of an upload.
- `GTFS_VALIDATOR_WEB_MAX_PROXY_REQUESTS_PER_MINUTE` applies a global proxy rate limit (default: 60).

## Memory

The server uses mimalloc. Left alone, it keeps freed memory for the next
validation and uses huge pages, so the process stays large after a large feed.
The container image sets two variables that mimalloc reads at the start of the
process. Set them as well when you run the server without the image.

- `MIMALLOC_PURGE_DELAY=0` gives freed memory back to the system at once.
- `MIMALLOC_ALLOW_LARGE_OS_PAGES=0` turns transparent huge pages off for the
  process.

Resident memory in MiB of one server process on Linux (arm64 virtual machine,
4 cores), median of three runs, of six in the last column. The archives have 195,
131, 79 and 11 MB, the small one 6 MB and the last one 232 MB:

| | glibc | mimalloc | mimalloc, both settings |
|---|---|---|---|
| Peak, four feeds at once | 1987 | 1803 | 1344 |
| Idle after them | 1276 | 1211 | 418 |
| Idle after one more small feed | 1276 | 837 | 50 |
| Peak, a large feed after that | 2106 | 1651 | 899 |
| CPU time of the four feeds | 41 s | 44 s | 49 s |

Other purge delays keep more memory and save little time, and
`MIMALLOC_PURGE_DECOMMITS=0` keeps nearly all of it.

## Core Endpoints

- `GET /healthz` returns `ok` for health checks.
- `GET /version` returns the running version.
- `GET /cors-proxy?url=<percent-encoded-url>` fetches a public HTTP(S) URL for the same-origin
  browser UI. Private/reserved addresses and cross-site browser requests are rejected.
- `POST /create-job` creates a job. Optional JSON body supports `countryCode` and `url`.
  Returns 429 when the create-job rate limit or pending-upload cap is hit.
- `PUT /upload/:job_id` streams a GTFS zip to disk. A `Content-Length` over the
  cap is refused with 413 before the job is claimed; the job is then claimed
  before the body is read, so a missing id returns 404 without buffering the
  upload. A body that exceeds the cap while streaming also returns 413.
  If the connection drops during the upload, the job returns to
  `awaiting_upload` and the same ID accepts a new upload.
- `POST /run-validator` is the optional Pub/Sub restart hook and requires
  `GTFS_VALIDATOR_WEB_PUBSUB_TOKEN`.
- `GET /jobs/:job_id/status` returns status and report URLs.
- `GET /jobs/:job_id/report.json`, `/report.html`, `/system_errors.json` return artifacts.

## Job Flow

1. `POST /create-job` to get a job id.
2. Upload a feed to `/upload/:job_id` (or provide a URL at job creation).
3. Poll `/jobs/:job_id/status` until `success`.
4. Fetch report artifacts from the job URLs.

## Local Run

```bash
cargo run --release -p gtfs-guru-web
```
