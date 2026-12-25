# Benchmarks and Profiling

## Inputs and Baseline

- Feeds and baseline jar live in `benchmark-feeds/`.
- Java baseline: `benchmark-feeds/gtfs-validator.jar`.
- Keep output directories alongside inputs (see `benchmark-feeds/output-java-*` and `benchmark-feeds/output-guru-*`).

## Running Benchmarks

- Build the Rust CLI:

```bash
cargo build --release -p gtfs-guru
```

- Run the Rust validator on a feed and write to a dedicated output dir:

```bash
./target/release/gtfs-guru -i benchmark-feeds/nl.zip -o benchmark-feeds/output-guru-nl
```

- Run the Java validator from the `../gtfs-validator-java` repo with the same input and output naming.
- Record wall time, commit hash, and machine details for comparisons.
- Build both sides of a comparison the same way. The published binaries are
  profile-guided builds (see below) and beat a plain `cargo build --release` of
  the same source.

## Profile-Guided Builds

The CLI archives for Linux and macOS on the release page come from
`scripts/build-pgo.sh`. The script builds an instrumented CLI, validates the
pinned real-world feeds with it, and builds the CLI again with the profile of
those runs. Then it validates the feeds once more, and fails if a report differs
from the committed baseline.

```bash
rustup component add llvm-tools
scripts/build-pgo.sh                             # for this machine
scripts/build-pgo.sh x86_64-unknown-linux-musl   # for another target it can run
```

- The result is `target/TARGET/release/gtfs-guru`, where
  `cargo build --release -p gtfs-guru --target TARGET` puts a plain build. In
  `release.yml` that command can take the place of the script if it ever has to.
- A profile fits one target, feature set and compiler, so each build records its
  own on a machine of that architecture. That is why the Linux arm64 CLI has its
  own job. The Intel Mac build runs in Rosetta.
- The feeds have to reach the parallel reader for large tables, which starts at
  `STREAMING_THRESHOLD_BYTES`, or its code counts as unused. The `stop_times.txt`
  of `mdb-205`, `mdb-502` and `tdg-83024` do.
- The Windows archive, the MCP server, the web server, the desktop app, the
  Python and WASM packages, and `cargo install` are plain builds.
- `.github/workflows/pgo.yml` runs the script for the Linux targets on pull
  requests that touch it, the release workflow or `Cargo.lock`. Its summary
  compares the times of a plain and a profile-guided build. To do that by hand:

```bash
python3 scripts/benchmark_toolchains.py --threads 1 --out-dir output-pgo \
  --baseline target/release/gtfs-guru \
  --candidate target/aarch64-apple-darwin/release/gtfs-guru \
  benchmark-feeds/nl.zip benchmark-feeds/il.zip benchmark-feeds/paris.zip
```

## Comparing Outputs

- Use `scripts/compare_reports.py` to diff report outputs:

```bash
python3 scripts/compare_reports.py \
  benchmark-feeds/output-java-nl \
  benchmark-feeds/output-guru-nl \
  --strip-runtime-fields --ignore-notice-order
```

## Profiling

- Profile the Rust CLI when it regresses vs Java; use release builds and the same feed.
- Linux example (if `perf` is installed):

```bash
perf record --call-graph dwarf -- \
  ./target/release/gtfs-guru -i benchmark-feeds/nl.zip -o benchmark-feeds/output-guru-nl
perf report
```

- For flamegraphs, `cargo flamegraph` is supported when installed.
