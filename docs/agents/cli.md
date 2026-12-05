# CLI (gtfs-guru)

## Scope

- Binary name: `gtfs-guru` (crate `gtfs-guru`).
- Clap-based interface for local file or URL validation.

## Inputs

- `--input /path/to/gtfs.zip` or `--url https://...` (mutually exclusive).
- `--storage-directory /tmp/gtfs` keeps downloaded feeds when using `--url`.

## Outputs

- `--output_base /path/to/output` is required unless `--stdout` is used.
- `--stdout` writes only the JSON validation report to standard output.
- Default outputs include `report.json`, `report.html`, and `system_errors.json`.
- `--sarif report.sarif.json` adds SARIF output for CI tooling.
- `--export-notices-schema` writes `notice_schema.json` into the output directory.
- `--badge <PATH>` / `--badge-svg <PATH>` write a status badge. Unlike the reports,
  these paths are used verbatim instead of being joined to `--output_base`, and they
  are written under `--stdout` as well. `--badge-label` overrides the left-hand text.
  Rendering lives in `crates/gtfs_validator_report/src/badge.rs`.

## Validation Options

- `--country-code`, `--date-for-validation`, `--google-rules`, `--thorough`.
- `--threads` controls the reported thread count in the summary.
- Run `gtfs-guru --help` for the full flag list.

## GTFS-Realtime

- `gtfs-guru rt --rt tripupdates.pb -i feed.zip -o out` validates the snapshot
  and schedule into one report.
- `--rt-url` fetches one HTTP(S) snapshot. `--no-static` explicitly requests
  realtime-only checks. `--rt-at` sets the capture time for a local message.
- `--stdout`, `--sarif`, and `--fail-on` apply to the combined findings.
- See [the GTFS-Realtime guide](../rt-mvp.md) for the archived Puget Sound pair.

## Feed Diff

- `gtfs-guru diff old.zip new.zip` compares two local archives or directories.
- The default console report covers table presence, feed version/date range,
  agencies, routes, added/removed/renamed/moved stops, route-level trip counts,
  frequency windows, and notice-count changes.
- `--json <PATH|->` and `--markdown <PATH|->` produce CI-friendly reports.
- `--fail-on-new-errors` exits `2` when an error group's count increases.
- `--no-validation` skips all validation rules and compares only feed contents.
- Diff logic and its serializable result types live in
  `gtfs_validator_core::diff`; CLI code only loads inputs and renders output.

## Feed Profile and Explanation

- `gtfs-guru profile -i feed.zip` emits deterministic model-friendly JSON.
- `gtfs-guru explain -i feed.zip` emits an evidence-backed Markdown summary;
  add `--json` for structured output.
- Both commands accept `--url`, `--date`, `--country-code`, `--google-rules`,
  and `--thorough`.
- Facts and prose structures live in `gtfs-guru-profile`; the CLI must not
  duplicate service-calendar or issue-ranking logic.
- Service facts cover seven actual dates beginning with the analysis date and
  apply `calendar_dates.txt` additions and removals.

## Spec Surface

- `gtfs-guru spec-surface` emits the files, fields, required and recommended
  fields, enum domains, and notice codes this build supports, as JSON.
- `--output <PATH>` writes to a file instead of stdout; `--pretty` indents.
- Derived from `csv_schema.rs`, the enum tables in `csv_validation.rs`, and the
  notice schema, so it cannot disagree with what validation does. Never restate
  the surface by hand.
- `scripts/spec_watch.py` diffs it against the published GTFS reference and the
  canonical validator's `rules.json`. See `docs/spec-watch.md`.

## Report Summary Extensions

- Every JSON report's `summary` carries `specRevision` and `canonicalBaseline`,
  read from `crates/gtfs_validator_core/spec_baseline.json` at compile time, so a
  stored report states which upstream state produced it.
- They are gtfs.guru extensions to the canonical report schema; the golden suite
  strips them under `--strip-runtime-fields`.

## Fix Flags

- Suggestions are derived in `crates/gtfs_validator_core/src/fix_suggest.rs`; each one is
  re-checked against the validator that rejected the value before it is offered.
- `--fix-dry-run` enumerates planned edits without writing anything.
- `--fix` applies safe fixes; `--fix-unsafe` also applies confirm-level and unsafe ones.
- `--fix-output` sets the destination (default `<input>.fixed.<ext>`). The input is never
  modified; an existing output path is refused, and so is a path inside the input
  feed directory, which would otherwise be copied into itself.
- Safe structural fixes can reorder raw `stop_times.txt` records; orphan row
  deletion is reserved for `--fix-unsafe` and guarded by the expected foreign-key value.
- After writing, the CLI validates the repaired feed and prints resolved,
  remaining, and introduced notice counts.
- Fix modes cannot be combined with `--stdout`; clap rejects the command instead
  of silently skipping the requested repair or preview.
- Planning and rewriting live in `crates/gtfs_validator_core/src/fix.rs`
  (`FixPlan`, `apply_fixes`); the CLI only formats the plan and reports conflicts.

## Examples

```bash
# Local file
./target/release/gtfs-guru -i feeds/nl.zip -o out

# Machine-readable JSON without creating report files
./target/release/gtfs-guru -i feeds/nl.zip --stdout | jq '.summary'

# URL input with cached download
./target/release/gtfs-guru -u https://example.com/gtfs.zip -s /tmp/gtfs -o out

# Compare a feed update and fail CI on newly introduced errors
./target/release/gtfs-guru diff old.zip new.zip --markdown - --fail-on-new-errors

# Which files, fields, enums, and notices this build supports
./target/release/gtfs-guru spec-surface --pretty | jq '.files["stops.txt"].enums'
```
