# Scripts

Utility scripts for building, testing, and deploying the GTFS Validator.

## Build & Deploy

| Script | Description |
|--------|-------------|
| `bootstrap.sh` | Creates the full project structure from scratch. Useful for onboarding new developers. |
| `build-installers.sh` | Builds platform-specific installers (DMG, MSI, DEB) using Tauri. |
| `build-pgo.sh` | Builds the CLI for one target with profile-guided optimization, as the release does for Linux and macOS. See [docs/agents/benchmarks.md](../docs/agents/benchmarks.md#profile-guided-builds). |
| `build-wasm.sh` | Builds ignored crate-local WASM packages and refreshes the canonical browser assets embedded from `website/`. |
| `deploy-to-hetzner.sh` | Deploys the validator to a Hetzner server via SSH + Docker Compose. |
| `generate_all_icons.sh` | Regenerates the desktop app icon set (macOS, Windows, Linux, iOS, Android) from `website/favicon.svg` and `crates/gtfs_validator_gui/icon-src/`. |
| `generate_og_image.sh` | Renders the link preview `website/og-image.jpg` (1200x630) from `scripts/og-image/og-image.html`. Needs Google Chrome and ffmpeg. |
| `check.sh` | Pre-commit checks: cargo fmt, clippy, and tests. |
| `check_repository_artifacts.py` | Rejects tracked build, benchmark, profiling, and generated WASM outputs. |

## Benchmarking

| Script | Description |
|--------|-------------|
| `benchmark_compare.py` | Compares Rust vs Java validator performance with timing statistics. |
| `run_benchmark_comparison.py` | Runs benchmark comparisons across multiple GTFS feeds. |
| `run_google_tests.py` | Runs the validator against Google's transitfeed test suite. |

## Golden Testing

Golden tests compare validator output against expected reference files.

| Script | Description |
|--------|-------------|
| `golden.py` | Main entry point for golden test workflows (suite/single/validate/update). |
| `run_golden_suite.py` | Runs all golden tests from a TSV manifest. |
| `run_golden_compare.py` | Compares a single feed against expected output. |
| `run_golden_suite.sh` | Shell wrapper for `run_golden_suite.py`. |
| `run_golden_compare.sh` | Shell wrapper for `run_golden_compare.py`. |
| `golden.sh` | Shell wrapper for `golden.py`. |
| `golden_single.py` | Runs a single golden test case. |
| `golden_single.sh` | Shell wrapper for `golden_single.py`. |
| `ci_golden.sh` | CI-optimized golden test runner. |
| `validate_golden_manifest.py` | Validates the golden test manifest for correctness. |
| `update_expected_from_manifest.py` | Updates expected outputs from actual validator results. |
| `compare_reports.py` | Compares two validator output directories (JSON + HTML). |

## Real-World Parity

Ecosystem checks against twelve pinned MobilityData datasets (flexible services,
Fares v2, pathways; 31 KiB to 229 MiB unpacked). The feed `.zip` files are never
committed. See `docs/real-world-parity.md`.

| Script | Description |
|--------|-------------|
| `real_world_corpus.py` | Fetches, verifies and drift-checks the pinned corpus; prints the coverage matrix. |
| `real_world_parity.py` | Runs both validators, gates the result, renders reports, updates baselines, and builds the release impact report. |
| `ci_real_world.sh` | CI wrapper; `MODE=self` for per-commit, `MODE=full` to add the Java baseline. |

### Real-World Parity Data Files

| File | Description |
|------|-------------|
| `real_world/corpus.json` | Pinned feeds with dataset ids, hashes, sizes and per-feed rationale. |
| `real_world/gate.json` | Java baseline pin, timeouts, performance thresholds and gate weights. |
| `real_world/expected_deltas.json` | Approved gtfs.guru vs Java differences. |
| `real_world/baseline/*.json` | Per-feed committed notice fingerprints and counts. |

### Golden Test Configuration Files

| File | Description |
|------|-------------|
| `golden.env.example` | Example environment variables for golden tests. |
| `golden_manifest.example.tsv` | Example TSV manifest format for golden tests. |
| `expected_layout.example.txt` | Example expected output directory structure. |

## Differential Fuzzing

Compares the reports of two builds of the validator on random feeds, damaged
archives or given feeds, so that a change of the engine cannot change a report
unnoticed. See `docs/differential-fuzzing.md`.

| Script | Description |
|--------|-------------|
| `differential_fuzz.py` | Makes the feeds, runs both builds, reports which notice codes differ and keeps the feeds that show it. |
| `differential_fuzz_test.py` | Offline tests with small scripts in place of the two builds. |

## Upstream Spec Watch

Tracks the GTFS specification (`google/transit`) and the canonical validator
(`MobilityData/gtfs-validator`) against the accepted baseline in
`crates/gtfs_validator_core/spec_baseline.json`. See `docs/spec-watch.md`.

| Script | Description |
|--------|-------------|
| `spec_watch.py` | `check` reports unacknowledged drift; `update-baseline` accepts the current upstream state. Quiet when nothing drifted. |
| `spec_watch_test.py` | Offline tests: injects a field, an enum value, and a rule into the fixtures and asserts each is detected. |
| `spec_watch_fixtures/` | Trimmed real snapshots of the spec reference, the supported surface, and the canonical `rules.json`. |

## Usage Examples

```bash
# Run pre-commit checks
./scripts/check.sh

# Build WASM package
./scripts/build-wasm.sh

# Build desktop installers
./scripts/build-installers.sh

# Run benchmarks comparing Rust vs Java
python3 scripts/benchmark_compare.py benchmark-feeds/nl.zip --iterations 3

# Run the committed canonical-v8 golden suite
scripts/ci_golden.sh

# Compare the reports of two builds on random feeds
python3 scripts/differential_fuzz.py feeds --seconds 120 \
  --base target/gtfs-guru-base --new target/release/gtfs-guru

# Check the GTFS spec and the canonical validator for drift
cargo build --release -p gtfs-guru
GTFS_VALIDATOR_BIN=./target/release/gtfs-guru python3 scripts/spec_watch.py check

# Deploy to production server
./scripts/deploy-to-hetzner.sh validator.example.com
```
