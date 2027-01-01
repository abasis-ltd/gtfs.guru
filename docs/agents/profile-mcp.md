# Feed Profiles, Explanations, and MCP

## Scope

- `gtfs-guru-profile` derives deterministic facts from a parsed `GtfsFeed` and
  its `NoticeContainer`.
- `gtfs-guru-mcp` exposes those facts through a read-only Model Context
  Protocol server using the official Rust SDK.
- Provider-specific LLM calls do not belong in either crate. The MCP host can
  paraphrase structured facts; calculations remain testable Rust code.

## FeedProfile Contract

- Increment `PROFILE_SCHEMA_VERSION` for breaking serialized-shape changes.
- Counts use unique non-empty entity IDs where applicable.
- The service horizon is seven dates beginning at `analysis_date`.
- Active service combines regular `calendar.txt` rows with additions/removals
  from `calendar_dates.txt`.
- Times remain GTFS service times and may exceed `24:00:00`.
- Notice totals come from exact `NoticeContainer` counters even when stored
  samples are capped.

## MCP Tools

- `list_gtfs_feeds`: bounded, deterministic discovery of ZIP archives and
  unzipped feeds under the configured allowed roots. Optional `nameContains`
  filters by file or directory name, case-insensitively.
- `validate_gtfs`: profile, exact grouped validation results, and up to three
  concrete examples per code/severity group. Examples carry the available
  file, row, field, message, context values, and suggested fix when one exists.
- `validate_gtfs_rt`: validate one protobuf snapshot from `source` and optionally
  its schedule from `scheduleSource`. Returns the combined exact totals,
  concrete notice examples, and the status of the schedule cross-checks.
- `explain_gtfs`: the same validation payload plus a deterministic explanation.
- `get_notice_details`: canonical notice metadata and references.

The default is three returned examples per group. Operators can change it with
`--notice-examples-per-group`; `0` keeps only the exact grouped totals.

`list_gtfs_feeds` orders matches by path before applying its 200-entry cap, so
the entries dropped are always the ones sorting last rather than whichever the
filesystem happened to yield. `feedCount` is how many came back, `totalMatches`
how many matched, and `truncated` is set when those differ or when the walk
exhausted its entry budget before seeing the whole tree. Filtering narrows the
set before the cap applies, so `nameContains` still reaches a feed that a bare
listing would have dropped.

The stdio server never writes logs to stdout because that would corrupt MCP
JSON-RPC. Local paths are confined to roots configured with `--allow-dir`.
Network access is disabled unless `--allow-url` is supplied; enabled downloads
reject local/private/reserved addresses, credentials, oversized bodies, and
more than five redirects. A downloaded schedule is stored in the system's
temporary directory until its validation ends. Leave room there for
`--max-download-mib` times `--max-concurrent-validations`.

## Transports

The default stdio transport is intended for a local MCP host:

```bash
cargo run --release -p gtfs-guru-mcp -- \
  --allow-dir /path/to/feeds
```

Enable public feed URLs explicitly:

```bash
cargo run --release -p gtfs-guru-mcp -- \
  --allow-dir /path/to/feeds \
  --allow-url \
  --max-download-mib 512
```

Stateless Streamable HTTP is available for remote clients:

```bash
export GTFS_GURU_MCP_BEARER_TOKEN="$(openssl rand -hex 32)"
cargo run --release -p gtfs-guru-mcp -- \
  --transport http \
  --bind 127.0.0.1:3000 \
  --allow-dir /path/to/feeds \
  --allow-url
```

- `/mcp` requires an exact bearer token read from the configured environment
  variable. Tokens shorter than 32 bytes are rejected at startup.
- `/healthz` is intentionally unauthenticated and returns no feed information.
- Request bodies, rolling request rate, concurrent validations, download size,
  download duration, and redirects are bounded.
- The SDK's loopback Host allowlist remains active by default. A reverse proxy
  must pass its external hostname with `--allowed-host`; known browser origins
  can be restricted with `--allowed-origin`.
- Terminate TLS before exposing the endpoint to the internet. Validation is
  synchronous and stateless: this server does not provide a durable job queue
  or multi-tenant usage accounting.

## Memory

On macOS, on Windows and in the musl build for Linux, the server uses mimalloc,
which keeps freed memory for the next validation. To give it back to the system
at once, set `MIMALLOC_PURGE_DELAY=0` in the environment of the process, and on
Linux also `MIMALLOC_ALLOW_LARGE_OS_PAGES=0`. After ten validations of archives
of 6 to 195 MB in one process on macOS the footprint was then 17 MiB instead of
711 MiB, and its peak 626 MiB instead of 1212 MiB.

The glibc builds for Linux use the allocator of the system. Without the two
settings, mimalloc needs more memory there for the first validations.

## Verification

```bash
cargo test -p gtfs-guru-profile -p gtfs-guru-mcp
cargo clippy -p gtfs-guru-profile -p gtfs-guru-mcp --all-targets -- -D warnings
```
