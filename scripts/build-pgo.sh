#!/usr/bin/env bash
# Build the release CLI for one target with profile-guided optimization.
#
#   scripts/build-pgo.sh [TARGET]      TARGET defaults to the host
#
# Builds an instrumented CLI, validates the pinned real-world feeds with it to
# record a profile, and builds the CLI again with that profile. The result is
# where `cargo build --release --target TARGET` puts it.
#
# A profile only fits the target, features and compiler it was recorded with, so
# this machine has to be able to run TARGET, and no profile is kept in git.
#
# Needs the llvm-tools component of the toolchain. LLVM_PROFDATA names another
# llvm-profdata to use instead.
set -euo pipefail

cd "$(dirname "$0")/.."

fail() {
  echo "build-pgo.sh: $*" >&2
  exit 1
}

for tool in cargo rustc python3; do
  command -v "$tool" >/dev/null || fail "$tool is not installed"
done

# Cargo reads flags from one place only. These variables, even empty ones, would
# replace the profile flags below and leave a plain build.
if [ -n "${RUSTFLAGS+set}${CARGO_ENCODED_RUSTFLAGS+set}" ]; then
  fail "unset RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS, Cargo would ignore the profile"
fi

host="$(rustc -vV | sed -n 's/^host: //p')"
target="${1:-$host}"
llvm_profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}"
command -v "$llvm_profdata" >/dev/null ||
  fail "no $llvm_profdata, run 'rustup component add llvm-tools' or set LLVM_PROFDATA"

target_dir="${CARGO_TARGET_DIR:-target}"
mkdir -p "$target_dir/pgo/$target"
work="$(cd "$target_dir/pgo/$target" && pwd)"
instrumented="$work/instrumented/$target/release/gtfs-guru"
optimized="$target_dir/$target/release/gtfs-guru"

# Where the C compiler is Clang, the cc crate hands it the profile flags too, and
# Apple's Clang writes a profile format that Rust's runtime refuses. The few C
# files do without a profile. GCC never gets the flags, and would take these two
# as a request to optimize less.
case "$target" in
  *-apple-*) export CFLAGS="${CFLAGS:-} -fno-profile-generate -fno-profile-use" ;;
esac

# Cargo adds this flag to the ones in .cargo/config.toml, so the profile is all
# that sets the build apart from a plain one.
build() {
  cargo build --release -p gtfs-guru --target "$target" --target-dir "$1" \
    --config "target.$target.rustflags=['$2']"
}

# One thread keeps the profile independent of the machine's core count. The gate
# fails on a crash and on a report that differs from the committed baseline.
validate() {
  python3 scripts/real_world_parity.py run --bin "$1" --threads 1 \
    --out-dir "$work/reports" --results "$work/reports/results.json"
  python3 scripts/real_world_parity.py gate "$work/reports/results.json"
}

python3 scripts/real_world_corpus.py fetch

echo "==> Instrumented build for $target"
build "$work/instrumented" "-Cprofile-generate=$work/raw"
"$instrumented" --version || fail "this machine cannot run $target"

echo "==> Recording the profile"
rm -rf "$work/raw"
# One file per run. By default all runs add to one file, which loses the targets
# of indirect calls, as their addresses change from run to run.
LLVM_PROFILE_FILE="$work/raw/%p.profraw" validate "$instrumented"
"$llvm_profdata" merge -o "$work/merged.profdata" "$work/raw" ||
  fail "the instrumented build left no profile that $llvm_profdata can read"

# To rustc an unreadable profile is only worth a warning, and the build after it
# would be a plain one.
complaint="$(rustc --target "$target" --crate-type lib --emit obj \
  -Cprofile-use="$work/merged.profdata" -o "$work/probe.o" - </dev/null 2>&1 || true)"
[ -z "$complaint" ] || fail "rustc cannot read the merged profile: $complaint"

echo "==> Optimized build for $target"
build "$target_dir" "-Cprofile-use=$work/merged.profdata"

echo "==> Checking the optimized build"
validate "$optimized"

echo "==> $optimized, $(wc -c <"$optimized" | tr -d ' ') bytes"
