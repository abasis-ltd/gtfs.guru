# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- MCP server: a feed from a URL is downloaded to a temporary file, which is
  deleted after the validation, and no longer held in memory. It takes as much
  memory and time as the same file on disk. For a 37 MB archive that is 215 MiB
  of memory instead of 2.3 GiB.
- Python: `validate` no longer copies the notices for its result. A feed with
  860,000 notices takes a quarter less memory.
- Desktop app: at most 1,000 notices per code and severity are kept, as many as
  the reports list. The totals stay exact and the reports are the same. The map
  shows at most that many places per code. A feed with 860,000 notices takes a
  third of the memory.
- Web server: the files of the site are sent as they are embedded in the
  program, without a copy for each request.
- Web server: a feed that the site fetches through `/cors-proxy` waits in a file
  until the browser has read it, and no longer in memory. Up to 16 feeds can be
  on their way at once instead of 4.
- The web server uses mimalloc as the CLI does, and so do the MCP server and the
  desktop app, except in the glibc builds for Linux. The container image of the
  web server also tells mimalloc to give freed memory back at once. Four large
  feeds at once then take a third less memory than before, and the server is a
  third of its former size when it is idle after them. This costs up to a fifth
  more CPU time.

### Removed

- Releases no longer include the SBOM (`.spdx.json`) of the web server image,
  and that image is no longer pushed to the GitHub container registry.

### Fixed

- MCP server: empty files and files in UTF-16 in a feed from a URL get the
  notices of the Java validator, as they do in a feed on disk.

## [1.4.0] - 2026-12-25

**Breaking changes for Rust library users.** Version 1.4.0 changes public
types and removes methods for trips, stop times and shapes. See the migration
notes below before upgrading from 1.3.0.

### Added

- npm package: callers that do not need the HTML report can leave it out with
  `includeHtml: false`.

### Changed

- Default CLI JSON follows MobilityData 9.0.1. Use `--thorough` for
  `service_never_active` and extra map fields in samples. HTML retains the
  full map data. Rust callers constructing a `GtfsFeed` directly should set
  `file_order` to the input table names or use an empty vector.
- Match the Java expiration boundaries, required and recommended fields,
  booking and frequency checks, Unicode headsign comparisons, shape line
  numbers and CSV errors. Merge diagnostics in source order before sampling.
  Spherical projections retain their 3D coordinates through distance and
  ordering checks to match the Java reference near shared vertices.

- The CLI shares one ZIP directory across loaders. Large trips and shapes
  are packed as their CSV blocks arrive. Repeated trips share stop sequences
  and relative times. Validation no longer needs a row index per trip.
- Rust library users can access trips through `feed.stop_times.patterns()`.
  Use `trips()` for stop sequence order or `runs()` for file order. These
  replace `stop_times_by_trip`, `trip_order` and the index helper methods.
  Stops, routes and trips use `KeyedTable`. Stop times and shapes use
  `PackedTable`. Convert a `CsvTable` with `.into()`. Accessing the
  `rows` field unpacks the table. Use `len()` and `headers()` to avoid it.
- Trips with the same stops, relative times and speed limit now share a
  travel speed check. Each affected trip still counts in the report.
- Large CSV files with stray carriage returns or repeated row errors now
  respect the report's sample limit while loading. Totals still include
  every reported problem.
- Rust library: `StopTime::stop_headsign` and `StopTime::stop_direction_name`
  are now `Option<StringId>`, interned in the feed's string pool like the ids.
  Read them with `feed.pool.resolve(id)`.
- The browser validator keeps a single copy of the uploaded ZIP, limits
  speculative table allocations, and skips HTML generation when requested.
  Its threaded build uses SIMD. Both browser packages limit function inlining
  to reduce compilation work during the first validation.
- The command line downloads for Linux and macOS, which the GitHub Action uses
  too, validate feeds faster: they are now optimized with a profile of the tool
  at work on twelve real feeds. Reports stay the same. The Windows download and
  `cargo install` are built as before.
- Service ranges in `calendar.txt` are kept as ranges instead of lists of days.
  The time and memory a calendar takes depend on its number of rows, not on how
  long its ranges are. Reports do not change.
- Large zone polygons in `locations.geojson` are checked for crossing edges with
  an index, so feeds with detailed zones load faster. Reports do not change.

### Fixed

- A feed with `locations.geojson` can omit `stops.txt`. Translations now
  check whether their target table exists and detect duplicate keys.
- Transfer, shape and calendar checks follow the canonical validator when
  dependent tables fail to load or stop references cannot be resolved.
  The separate missing `fare_attributes.txt` notice requires `--thorough`.
  Standard mode still checks fare references.
- CSV diagnostics now match the canonical parser when a header fails to
  parse or a record exceeds 512 columns. Empty GeoJSON input reports a
  missing root object.

- `fast_travel_between_consecutive_stops` compares the two stops around a stop
  without times. Such pairs were skipped, so too fast a trip between them went
  unnoticed. This notice and `fast_travel_between_far_stops` now agree with
  the canonical validator on totals, distances and rows.
- The fast travel notices are listed in the order of the canonical validator,
  so a report that is cut at 1,000 notices shows the same ones.
- `single_shape_point` and `overlapping_frequency` come in the order of the
  canonical validator. Before, the order changed with every run, and so did the
  choice of samples in a report that is cut at 1,000 notices.
- A table that starts with a byte order mark is read as it is without one.
  Before, a line of spaces above the header went unreported, a quoted first
  column name lost the spaces after a comma, and a doubled mark made the
  first column unknown.
- When an archive holds a file twice, the first copy is validated, as in the
  canonical validator. Before, tables below 32 MB were read from the last.
- Tables of 32 MB and more get the same report as smaller ones in two rare
  cases: with `--thorough`, the byte positions in messages about rows that
  cannot be parsed when the table is not valid UTF-8; and which rows before an
  unescaped quote or an overlong last line are still reported.
- A validation that reaches the processing timeout of the web server also stops
  while it reads a table or checks a zone.
- `invalid_geometry` is also reported if an inner ring of a zone polygon crosses
  itself, or if a ring does not end where it starts or has too few points, as in
  the canonical validator.
- `stop_too_far_from_shape` gives the distance to the nearest point of the
  shape, as the canonical validator does. Before, the nearest part of the shape
  was chosen by degrees, so the distance was often too large, by up to 30% in
  the feeds compared, and the matched point was the wrong one.
- Stops beside a shape that crosses longitude 180, or beside a very long
  straight piece of a shape, are no longer reported as too far from it.
- A coordinate written as `NaN` in `stops.txt` or `shapes.txt` no longer stops
  the check of stops against shapes with `runtime_exception_in_validator_error`.
- `timeframe_overlap` reports every overlap between neighbouring rows of a
  timeframe group, where it used to stop at the first one. A blank time counts
  as midnight, and the notices have the order of the canonical validator.
- `inconsistent_route_type_for_block_id` and
  `inconsistent_route_type_for_in_seat_transfer` no longer leave out routes
  with an extended type. As in the canonical validator, all extended types
  count as one type, `UNRECOGNIZED`, which differs from every basic one. Both
  notices name the types, such as `BUS, FERRY`, instead of giving numbers, and
  blocks come in the canonical order.
- `duplicate_geography_id` compares the ids of `location_groups.txt`, where
  location groups are defined, with those of stops and locations. It used to
  read `location_group_stops.txt`, which only refers to them. The notices come
  in the canonical order.
- `foreign_key_violation` covers missing `levels.txt` and references to an
  absent `stops.txt` from tables such as transfers and pathways. Checks of
  `location_group_stops.txt` references are available with `--thorough`.
- A row of `fare_rules.txt` that names an unknown fare or route gets one
  error per invalid field. Unreadable network tables no longer trigger
  spurious network errors in `fare_leg_join_rules.txt`.
- Reports group foreign-key samples in Java validator order. Fare rules and
  stop times take samples by column so the first 1,000 examples for a field
  stay in file order even when many rows contain several broken references.
- The block reader reports the same byte offsets as the in-memory reader on
  CSV files with two leading UTF-8 byte order marks.
- `csv_parsing_failed` is no longer added for a broken row in a file whose
  header has an error, such as a missing required column. The canonical
  validator reports the header and does not read the rows.

## [1.3.0] - 2026-12-22

### Changed

- Large feeds validate 2.5 to 5 times faster on a multi-core machine and
  need a third to a half less memory: tables of 32 MB and more are parsed in
  parallel blocks, and rules share one stop-times index.
- The command line and web server store at most 1,000 notices per code and
  severity, which is what the reports list. Totals still count every notice,
  and `--sarif` and the `--fix` options still use the full list.
- Rust library: `GtfsFeed` has a new public field, `trip_order`. Code that
  builds the struct field by field has to set it.

### Fixed

- A damaged archive member of 32 MB or more is reported in
  `system_errors.json`. Before, the rows read up to the damage were
  validated as if the table were complete.
- When a row cannot be parsed (an unescaped quote or too many columns), the
  notices for that row, the one before it, and all later rows are left out,
  as in the canonical validator.

## [1.2.2] - 2026-12-10

### Changed

- The WASM package now publishes through npm Trusted Publishing instead of a stored npm token.

### Fixed

- Generated notice pages no longer report false changes on Windows checkouts with CRLF line endings.

## [1.2.1] - 2026-12-07

### Changed

- The HTML report uses GTFS Guru's warm paper, black ink, and signal yellow.
  The coverage boundary and trip shape use the same yellow on the map.
- E047 puts the Trip Updates and Vehicle Positions IDs side by side, with a
  button for each snapshot record. Both IDs are visible on narrow screens
  without horizontal scrolling.

### Fixed

- Long paths, URLs, and tooltips fit narrow report layouts.
- The Docker release workflow can read its generated software bill of materials
  and attach it to the GitHub release.

## [1.2.0] - 2026-12-07

### Added

- `gtfs-guru rt` validates GTFS-Realtime alongside GTFS Schedule and writes
  combined HTML, JSON, and SARIF reports. The command can check a single
  snapshot or combine Trip Updates, Vehicle Positions, and Service Alerts
  in one report.
- Realtime findings identify the exact protobuf field. Open the record in
  the HTML report or use `gtfs-guru rt inspect --path` to print it as JSON.
- Realtime checks cover prediction order (E022), implicit schedule
  relationships (W009), and repeated or decreasing feed timestamps
  across consecutive snapshots (E017 and E018).
- E028 maps vehicles outside the schedule coverage area and groups repeated
  coordinates. E029 shows the vehicle, its trip shape, and their distance
  in meters. The report lists applicable detours from Service Alerts.
- E047 detects different vehicle IDs for the same trip instance in Trip
  Updates and Vehicle Positions. The report shows the pairing totals and the
  source field for each ID in a mismatch.
- Realtime validation is also available for individual snapshots through the
  Python `validate_rt` function and the MCP `validate_gtfs_rt` tool. The
  repository includes [GTFS attachment plugins](https://github.com/abasis-ltd/gtfs.guru/tree/main/plugins)
  for ChatGPT and Claude.
- Thorough Schedule validation flags long gaps between consecutive shape points.

### Fixed

- Schedule validation follows the canonical Java validator more closely for
  CSV and time parsing, duplicate keys, network references, fares, pathways,
  service calendars, and notice locations.
- Malformed URLs get safer correction suggestions, and nested GTFS files are
  identified consistently when opening ZIP archives from disk or memory.
- The CLI completes SARIF locations and cleans up temporary downloads.
- The browser SDK handles worker shutdown and typed-array inputs consistently.
  The web validator recovers interrupted uploads and expires stale pending jobs.

### Verification

- The [realtime regression suite](https://github.com/abasis-ltd/gtfs.guru/blob/main/docs/rt-mvp.md)
  checks 14 frozen scenarios against the pinned MobilityData Java validator.
  The synchronized Puget Sound capture matches all 402 paired vehicle IDs.
  Changing one ID produces a single E047.

## [1.1.2] - 2026-12-04

### Changed

- The desktop app uses the GTFS Guru signage mark as its icon on all supported platforms.
- The site, documentation and link previews share the GTFS Guru signage mark. Generated pages share the homepage navigation and footer.
- GitHub Releases publish one file per installer format and per CLI or MCP build, under stable download names.
- Local development, CI, and Docker builds use Rust 1.100.1.

### Fixed

- The Windows PowerShell installer reads the correct checksum for its download.
- The homepage, guides, compatibility page and site footer fit narrow screens. The Validate and Compare feeds tabs support arrow keys on the site and in the desktop app.


## [1.1.1] - 2026-12-04

### Changed

- The desktop app has the same look as the website: warm paper, black ink,
  one signal yellow for the primary action, and IBM Plex Sans and Plex Mono
  bundled with the app, so it still needs no network for its interface. Every
  screen is restyled, including the geographic errors map and feed
  comparison. Nothing about how it validates or compares feeds has changed.
- gtfs.guru is restyled as transit signage. The decorative gradients, grid
  overlay, pill badges and stat strip are gone, cards became plain lists, and
  the notice, changelog and compatibility pages follow the same style. Fonts
  are self-hosted IBM Plex.
- The website has a release notes page at `/changelog/`, generated from this
  file, and the homepage links to it.

The validator, its rules and its reports are the same as in 1.1.0.

## [1.1.0] - 2026-12-03

### Added

- Parity with the canonical MobilityData validator v9.0.1, which is now the
  baseline (`summary.canonicalBaseline`), along with GTFS reference
  `google/transit@9e5344c`. The golden suite compares against 9.0.1 output.
- `licenses.txt` is read and validated: `missing_license_spdx_id_or_custom_license_url`,
  `forbidden_license_spdx_id_or_custom_license_url`, `invalid_license_spdx_id`,
  `deprecated_license_spdx_id` (SPDX License List 3.29.0, refreshed with
  `scripts/update_spdx_licenses.py`), `licenses_unknown_table_name`, and
  `duplicate_key` for two licenses on one table or two feed-wide licenses.
  The summary lists the "License Information" feature.
- Stop and station checks: `parent_station_missing_timezone`,
  `child_stop_far_from_parent_station` (over 1 km),
  `child_stop_too_far_from_parent_station` (over 10 km), `stations_too_close`,
  `stops_too_close` and `stop_too_close_to_non_parent_station` (under 2 m).
- Trip checks: `duplicate_trips`, `too_many_consecutive_stop_times_with_same_time`,
  and `trips.shape_id` required when a trip's stop times or route use
  continuous pickup or drop-off.
- Transfer, pathway and translation checks: `transfer_walking_speed_too_fast`,
  `min_transfer_time` required for `transfer_type=2`, stop ids required when
  `transfer_type` is empty, `length`/`stair_count`/`traversal_time` recommended
  by pathway mode, `irrelevant_max_slope_set_for_pathway_mode`,
  `translation_unknown_field_name` and `translation_unknown_field_value`.
- File-level checks: `empty_required_file` for a required file with a header
  and no records (in every mode), `invalid_line_ending` for CR or CR CR LF line
  endings, and `csv_parsing_failed` with univocity's message for a stray
  character after a closing quote, which drops the table as in Java.
- `shapes.txt` is a recommended file unless the feed only describes
  demand-responsive service, and `trip_headsign` is a recommended field.

### Changed

- **Breaking:** `non_ascii_or_non_printable_char` reports the column as
  `fieldName` instead of `columnName`, as the canonical validator does since
  v9.0. Consumers that read `columnName` must switch.
- `unused_station` is a warning instead of info.
- `fare_products.amount` may be negative.
- Checks that walk stop times trip by trip report in the canonical
  validator's trip order, and calendars whose `start_date` is after their
  `end_date` no longer count towards the service window.
- Validators that the canonical validator runs on the whole feed (licenses,
  missing shapes, translations) are skipped when a table failed to parse, and
  an empty `stops.txt` no longer also reports `missing_required_file`.
- Translations of every canonical table are recognised, and the legacy
  translation-format checks are gone, as in v9.
- In `--thorough` mode, `length` is no longer asked for on stairs,
  escalators, elevators or moving sidewalks.

### Fixed

- The web server's processing timeout now stops the validation it times out.
  Before, the job was dropped but the validation kept running and holding its
  worker slot, so a few slow feeds could stall every later upload. A cancelled
  run reports one `runtime_exception_in_validator_error`.

## [1.0.2] - 2026-11-25

### Changed

- Notice pages open with one sentence naming the code, its severity and the
  files to check. Related notices must share a file or a word of the code
  (severity alone used to fill the list, so `bidirectional_exit_gate` showed
  up on 21 unrelated pages), and each page links the guides that cover it.
- Notice, notices-index and compatibility pages reference the homepage's
  Organization and WebSite by `@id`, and describe each code as a
  `DefinedTerm` in one `DefinedTermSet`.
- The website has an About page, four new guides (Python, CI, the MCP server,
  and a comparison with MobilityData's validator), self-hosted Inter and Fira
  Code fonts instead of Google Fonts, a pinned lucide version instead of
  `@latest`, a JPEG Open Graph image at a third of the PNG's size, a `<main>`
  landmark and underlined in-text links.
- Guides drop unsourced figures and outdated sources, and the
  create-a-feed sample now validates with no errors or warnings.
- Text, JavaScript, JSON and XML files are served with `charset=utf-8`.

### Fixed

- The notice schema lists context fields for the 30 notices whose rules fill
  them in a helper (`stop_too_far_from_shape`, `invalid_url`,
  `feed_expiration_date7_days` and others). The source scan in `build.rs`
  found none for these, so `--export_notices_schema` and the gtfs.guru notice
  pages said they carried no fields. Where the scan finds nothing, the fields
  now come from the canonical notice metadata.
- Notice page meta descriptions end the summary with a full stop instead of
  running it into the template, and stay whole sentences within 158
  characters.
- The web server sends `Cache-Control` and an `ETag` on every embedded file and
  answers `If-None-Match` with `304 Not Modified`. HTML, scripts and WASM are
  revalidated on each use, and images and icons are cached for a day.
- The web server sets HSTS, `X-Content-Type-Options`, `X-Frame-Options` and
  `Referrer-Policy` itself, so they no longer depend on the reverse proxy
  configuration. COOP/COEP stay with the proxy: a second copy from the app
  makes browsers drop cross-origin isolation, which disables the
  multi-threaded WASM build.
- The web server answers unknown paths with an HTML 404 page linking to the
  validator, notice codes and guides, instead of plain "Not Found". A
  directory page requested without its trailing slash, and a file page
  requested with one, get a 301 to their single address instead of a second
  copy of the page.

## [1.0.1] - 2026-11-25

### Fixed

- Windows MSI and NSIS installations can install signed updates from inside
  the app. Each installation uses its own installer format.
- Windows installers are signed with Authenticode and include a trusted
  timestamp. The macOS release checks the disk image signature and notarization
  ticket before publication.

## [1.0.0] - 2026-09-15

First stable release. The CLI, core, model, report, profile, MCP, web, WASM,
Python, and desktop crates share the 1.0.0 version and their public APIs are
now covered by semantic versioning.

### Added

- `gtfs-guru diff old.zip new.zip` compares files, feed metadata, agencies,
  routes, stops (including moves over 10 m), trip counts and frequency windows
  by route, and exact validation notice counts. It can emit JSON or Markdown
  and fail CI with `--fail-on-new-errors`.
- `--fail-on <none|error|warning>` for CI quality gates. Reports are written
  before the process exits with status `2`.
- `--badge` and `--badge-svg` write a feed status badge: a shields.io endpoint
  descriptor and a self-contained SVG. `--badge-label` replaces the default
  `GTFS` label. Both paths are used verbatim rather than joined to
  `--output_base`, and both work under `--stdout`.
- A composite GitHub Action in `action/`. It installs a checksum-verified
  release binary, validates a local or remote feed, uploads SARIF to code
  scanning, writes a job summary, publishes the counts as step outputs, and
  fails the job at the chosen severity.
- A one-click example feed on the website: a small two-route network carrying
  deliberate mistakes, rebuilt reproducibly by `scripts/build_demo_feed.py`.
- Shareable report links. The browser report is compressed into the URL
  fragment, so a link can be sent to a colleague or a vendor without the feed
  or its findings ever reaching a server. Long reports keep a sample of each
  issue type and exact per-rule counts.
- `llms.txt`, plus `SoftwareApplication` and `FAQPage` structured data on the
  home page, so AI assistants can answer questions about GTFS Guru from
  something better than a guess.
- `--fix` and `--fix-unsafe` write a repaired copy of the feed. `--fix-output`
  picks the destination, defaulting to `<input>.fixed.<ext>` beside the input.
  The input is never modified and an existing output path is refused. Only the
  CSV records carrying an edit are re-serialized, so line endings, quoting, a
  UTF-8 BOM, and every untouched file survive byte for byte. A fix whose target
  field no longer holds the expected value is reported and skipped rather than
  applied.
- Auto-fix suggestions for the defects with exactly one reading:
  `invalid_color` (`#FF0000` and the `0F0` shorthand), `invalid_date`
  (separator forms of `YYYYMMDD`), `invalid_time` (a missing `:SS`, an all-zero
  fraction), `invalid_url` (a missing scheme), and `invalid_email` (a `mailto:`
  prefix or angle brackets) are safe; a decimal comma in `invalid_float` and a
  redundant fraction in `invalid_integer` need `--fix-unsafe`. Every suggestion
  is re-checked against the validator that rejected the value, so applying one
  cannot introduce a new notice. Ambiguous input gets no suggestion: `01-05-2026`
  could be either day-first or month-first, and `1,500` could be 1.5 or 1500.
- Safe auto-fixes now trim declared GTFS fields and canonically order
  `stop_times.txt` by trip and `stop_sequence` while preserving each raw record.
  `--fix-unsafe` can delete child rows with missing foreign-key parents, with an
  expected-value guard that refuses stale plans. Every repaired feed is
  automatically validated again and reports resolved, remaining, and introduced
  notice totals.
- `gtfs_validator_core::fix` exposing `FixPlan` and `apply_fixes` for embedders.
- `gtfs-guru profile` and `gtfs-guru explain`, backed by the new
  `gtfs-guru-profile` crate. The profile is deterministic: entity counts, route
  types, completeness facts, seven actual service dates with calendar
  exceptions applied, and grouped validation issues. The explanation is derived
  from that same profile, so every statement can be checked without sending the
  feed to an LLM provider.
- `gtfs-guru-mcp`, a read-only MCP server exposing `validate_gtfs`,
  `explain_gtfs`, and `get_notice_details`. It speaks stdio for a local host and
  authenticated stateless Streamable HTTP for a remote one. Local reads are
  confined to the roots passed with `--allow-dir`; downloading a public URL is
  off until `--allow-url` is given. HTTP defaults to 60 authenticated requests
  per rolling minute, four concurrent validations, and 64 KiB request bodies.
  Validation and explanation responses include bounded concrete notice examples
  with available file, row, field, context, and suggested-fix details, so an MCP
  host can show actionable errors instead of only grouped counts.
- The browser validator now renders a local “What ChatGPT receives” preview
  from the real validation report, with exact totals and concrete error
  examples. It does not call an AI provider or upload the feed.
- `gtfs-guru --version`.
- `service_never_active`, which flags calendar.txt rows with no active weekday
  and no added dates in calendar_dates.txt.
- `feed_version` in the Feed Info section of the JSON and HTML reports.
- Multithreaded in-browser validation: a wasm-threads build backed by a rayon
  Web Worker pool, served to cross-origin-isolated pages with an automatic
  fallback to the single-threaded package.
- In-browser validation of large feeds, with the work moved into a Web Worker
  so an out-of-memory failure kills the worker instead of the tab, and a
  main-thread fallback when the worker cannot load.
- An interactive map showing the stops a notice refers to.
- Prebuilt Python wheels for Linux x86_64/aarch64, macOS x86_64/arm64, and
  Windows x64, plus an sdist and post-upload PyPI verification.
- A pre-publish Python wheel smoke test covering the synchronous and
  asynchronous APIs, progress callbacks, notice conversion, and report export.
- A security policy and operator guidance.
- A public compatibility page at <https://gtfs.guru/compatibility/>, generated and
  committed alongside the notice pages. It names the GTFS specification revision
  and the canonical validator release this build answers for, lists what changed
  upstream recently with a support status and a source for each, maps all 191
  notice codes to their canonical rule (or marks them as GTFS Guru additions or
  as deprecated upstream), states every accepted difference, and shows the
  per-file column coverage. Linked from every website page's footer, from the
  home page, from the documentation, and from the release notes.
- `crates/gtfs_validator_core/spec_changes.json`: the curated, versioned record
  of recent upstream changes and this build's support status for each, with
  `gtfs_guru_core::validate_spec_changes` checking every claim against the
  build's own spec surface and the baseline's accepted differences. A claim the
  build does not satisfy fails `cargo test`.
- Two CI gates against stale or self-contradictory metadata: `cargo run -p
  gtfs-guru-web --bin generate-notice-pages -- --check` now runs on every Rust
  CI build, so committed generated pages cannot fall behind the code; and
  `scripts/spec_watch.py check-coordination` fails a pull request that moves the
  baseline without moving the change log the page is built from.
- Spec Watch: a weekly CI run that compares the GTFS specification
  (`google/transit`) and the canonical validator's published rules against what
  this build supports, and opens or updates a single Linear issue when the two
  drift apart. It stays silent when nothing drifted. The accepted upstream state
  lives in `crates/gtfs_validator_core/spec_baseline.json`;
  `docs/spec-watch.md` documents the workflow and the protocol for moving it.
- `gtfs-guru spec-surface` emits the files, fields, enum domains, and notice
  codes this build supports as JSON, derived from the same tables validation
  uses.
- Every JSON report's `summary` now carries `specRevision` and
  `canonicalBaseline`, so a stored report states which specification revision and
  canonical validator release it was produced against.

- `scripts/mdb_parity.py`: the mdb-50 catalogue parity check. Fifty
  MobilityDatabase feeds pinned in `scripts/real_world/mdb50.json`, both
  validators on the same zips, a per-feed diff classified against
  `expected_deltas.json` and `mdb50_expected_deltas.json`. 46 of 50 feeds are
  exact and 50 of 50 exact-on-shared; see `docs/real-world-parity.md`.

### Changed

- Every crate now sets `#![forbid(unsafe_code)]`, except the CLI, which uses
  `#![deny(unsafe_code)]` with a single documented opt-out for the `getrusage`
  call behind its peak-memory reporting. Three hand-written `unsafe impl Send`
  / `Sync` blocks were removed: the types derived both automatically, so the
  impls only suppressed the compiler's check on data shared across rayon
  workers.
- The embedded website no longer serves dotfiles. `include_dir!` bakes in
  whatever is on disk at build time, so an untracked `.DS_Store` or editor swap
  file in `website/` could otherwise be fetched from a locally built server.
- `gtfs-guru-web` is no longer published to crates.io. It is the deployed server
  binary rather than a library, and it now embeds the repo-root `website/`
  directly, which `cargo package` cannot carry. The previously published 0.9.x
  versions stay available; anyone running the server should build it from this
  repository or use the Docker image.
- The website is stored once. `website/` is served by nginx and embedded into
  `gtfs-guru-web` from the same path, replacing the second copy under
  `crates/gtfs_validator_web/` that had to be kept in sync by hand.
- `sitemap.xml` no longer carries a `<lastmod>`. It was stamped with the time
  of the request, so every crawl saw the whole site as freshly modified —
  worse than omitting the field, which is what search engines fall back to.
- The comparison with the Java validator on the home page is a real `<table>`
  instead of a grid of `<div>`s, which is what "X vs Y" answers are extracted
  from.
- Notices are capped per (code, severity) group in memory while the reported
  totals stay exact, so feeds with pervasive issues no longer exhaust the
  browser heap. Reports mark a capped list as truncated.
- In-browser validation is gated on the uncompressed feed size declared in the
  ZIP central directory (150 MB compressed / 700 MB uncompressed) rather than
  the compressed size alone, which predicts peak memory poorly in both
  directions.
- Python bindings now use PyO3 0.29.
- The desktop app shares the workspace's `reqwest` 0.12 dependency instead of
  retaining a second 0.11 TLS stack.
- `[PERF]` diagnostics require `GTFS_PERF_DEBUG`.
- SARIF output identifies the tool and repository as GTFS Guru.
- Documentation reports the current 110 validators and 191 notice codes, and
  uses the measured 4.6–6.7x benchmark results.
- `docs/rules.md` is generated from the notice schema instead of being edited by
  hand, and the generator's `--check` mode fails CI when it drifts. That is what
  moved the documented total from 190 to 191: `leading_or_trailing_whitespaces`
  was already emitted but had never been listed.
- `inconsistent_route_type_for_block_id` and
  `inconsistent_route_type_for_in_seat_transfer` no longer compare extended
  route types. MobilityData's canonical typed route table rejects extended HVT
  values, so the validators that read that table never see them.
- `--threads` is documented as report metadata; actual parallelism is
  controlled with `RAYON_NUM_THREADS`.
- Parallel CSV loading is faster, and the hottest rules were optimized.
- Website polish: mobile navigation, scroll-reveal that degrades without
  JavaScript, clearer size-limit copy, and a cache-buster for site scripts.
- Tagging a release now rebuilds and deploys the website after the GitHub
  Release, crates.io, PyPI, and npm jobs succeed.
- Release binaries ship without debug symbols. Use the `profiling` profile
  (`cargo build --profile profiling`) when a flamegraph needs them.

### Fixed

- Per-validator timings are measured in the browser again. The parallel run
  path hardcoded a zero duration on `wasm32` even though the crate's `Instant`
  is `web_time::Instant`, which is backed by `performance.now()` there, so the
  multithreaded browser build reported every rule as taking no time at all.

- The browser's remote-feed fallback now uses the guarded Rust
  `/cors-proxy?url=...` endpoint instead of an unrestricted nginx forward
  proxy. It rejects private and reserved addresses on every redirect and
  limits request rate, concurrency, response size, and duration.
- IPv6 URL literals are classified directly, so public IPv6 hosts work while
  private and loopback literals remain blocked.
- Zip decompression is capped per member and across the archive.
- Negative `pathways.txt` stair counts are loaded as valid downward stairs
  instead of silently dropping the pathway and producing false reachability
  errors.
- The home page advertised `cargo install gtfs-guru-cli` and a `--json` flag.
  The crate is `gtfs-guru` and the flag is `--stdout`, so both copied commands
  failed for anyone who followed them.
- The home page no longer overflows horizontally on a 375 px viewport; the
  stats row, install commands, and footer links wrap instead. A Chromium check
  asserts the mobile page has no horizontal scroll.
- tzdb backward-compatibility link names (for example `Europe/Nicosia`,
  `US/Eastern`) are accepted, matching Java's `ZoneId`.
- Translation foreign-key lookups are indexed instead of scanned, which fixed a
  quadratic single-threaded hang on feeds with many translations.
- `duplicate_route_name` matches the canonical validator for extended route
  types.
- Service windows account for dates added through calendar_dates.txt.
- Placeholder notice codes from test modules no longer leak into the generated
  notice schema.
- Website container images remove deployment inputs such as `nginx.conf`,
  `Dockerfile`, Compose files, and `.env` from the public document root.
- Compose deployments require explicit PostgreSQL and Umami secrets.
- The Python package version is read from Cargo metadata, so a release can no
  longer publish wheels carrying the previous version.
- Updated `anyhow`, `bytes`, `crossbeam-epoch`, `plist`/`quick-xml`,
  `quinn-proto`, `rustls-webpki`, `tar`, `time`, and `wayland-scanner`.
- `stop_times.txt` references to `pickup_booking_rule_id` and
  `drop_off_booking_rule_id` are now checked when `booking_rules.txt` is
  absent, so every such reference is a `foreign_key_violation`, as the
  canonical validator reports. The check used to be skipped entirely without
  the file, which hid 50,631 dangling references on one real-world feed
  (GTF-33).
- `fare_products.txt` rows are keyed on the specification's primary key,
  `(fare_product_id, rider_category_id, fare_media_id)`, so a product sold to
  several rider categories is no longer a `duplicate_key`. Thorough mode keeps
  the stricter globally unique `fare_product_id` (GTF-34).
- `geo_json_duplicated_element` for repeated MultiPolygon geometries is now
  reported only under `--thorough`, matching the Polygon case. The canonical
  validator uses that code for duplicated JSON keys, so the default profile
  no longer emits it for geometry (GTF-34).
- The four remaining real-world parity differences on `mdb-3234` and
  `mdb-502` are recorded as reviewed in `scripts/real_world/expected_deltas.json`
  with the evidence for keeping each one (GTF-34, GTF-35).
- The demo feed archive is stored rather than deflated, so
  `scripts/build_demo_feed.py --check` agrees with the committed copy on every
  machine. Deflate output is only stable for a given zlib implementation, so a
  contributor whose Python links zlib-ng saw the committed archive as stale and a
  rebuild produced a diff CI rejected. The archive's contents are unchanged.
- `block_trips_with_overlapping_stop_times` now follows the canonical
  validator step for step: a trip's interval is its first and last stop_time
  by `stop_sequence` (both need arrival and departure), a pair whose boundary
  stop repeats the same arrival/departure is a block transfer and not an
  overlap, and two trips only overlap on a date both services are active on,
  with no shortcut for identical `service_id`s. `intersection` is that first
  shared date (`YYYYMMDD`) instead of a time range. Hyderabad (mdb-2457) loses
  793 false errors and SNCB (mdb-686) 177.
- `non_ascii_or_non_printable_char` no longer fires on the `_id` fields the
  canonical validator does not type as IDs: `frequencies.trip_id`,
  `translations.record_id` / `record_sub_id`, `timeframes.service_id`,
  `location_group_stops.location_group_id` / `stop_id`,
  `booking_rules.prior_notice_service_id` and `trips.direction_id`.
- The CSV reader applies univocity's field boundaries before parsing (GTF-35):
  whitespace around a bare field is dropped, a quote after that whitespace
  still opens the field, whitespace inside quotes is kept. `817, "DUS"` is now
  the value `DUS`, not `"DUS"` (Latvia, mdb-992: 28 false
  `mixed_case_recommended_field`), and `leading_or_trailing_whitespaces` is
  reported in default mode exactly when the canonical validator reports it,
  so it no longer needs `--thorough`.
- `mixed_case_recommended_field` tokenises like Java's `[^\p{L}]+`: combining
  vowel signs and tone marks (Thai, Lao, Indic scripts) split a word into
  several caseless tokens, lengths count UTF-16 units, and the notice is held
  back on rows whose fields failed to parse, as Java's entity validators never
  see those rows.
- Shape-to-stop matching uses an operation-for-operation port of
  `S2EdgeUtil.getClosestPoint`, `S2LatLng` and `S2LatLng.getDistance`, so
  near-ties on degenerate shapes (a polyline jittering between two points
  centimetres apart, or repeated points) resolve the way the canonical
  validator resolves them. Thailand (mdb-1831) `stop_has_too_many_matches_for_shape`
  goes from 57 to Java's 63 and `stops_match_shape_out_of_order` from 75 to 71
  against 72; the last pair differs in the final ulp of a trig call.

## [0.9.4] - 2026-02-05

- Release metadata and documentation update for 0.9.4.

[Unreleased]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.4.0...HEAD
[1.4.0]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.2.2...v1.3.0
[1.2.2]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.2.1...v1.2.2
[1.2.1]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.2.0...v1.2.1
[1.2.0]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.1.2...v1.2.0
[1.1.2]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.1.1...v1.1.2
[1.1.1]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.1.0...v1.1.1
[1.1.0]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.0.2...v1.1.0
[1.0.2]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/abasis-ltd/gtfs.guru/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/abasis-ltd/gtfs.guru/compare/v0.9.4...v1.0.0
[0.9.4]: https://github.com/abasis-ltd/gtfs.guru/releases/tag/v0.9.4
