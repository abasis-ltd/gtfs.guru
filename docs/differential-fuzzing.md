# Differential Fuzzing

Most changes of the engine are meant to leave every report as it is: a faster
reader, less memory, another data structure. The golden suite and the
real-world corpus check that on known feeds. Those hold few of the odd inputs
that a new code path gets wrong: a trip that differs from the one before it in
a single cell, a service that ends exactly seven days from now, a line break
inside quotes. `scripts/differential_fuzz.py` makes small feeds full of them,
runs two builds of the CLI on each and compares the reports.

`.github/workflows/differential.yml` does this for every pull request that
touches the engine. It takes the commit the branch started from as the other
build, and compares twice: built as released, and built with
`RUSTFLAGS="--cfg gtfs_small_blocks"`, with which tables of any size go through
the block reader that otherwise only sees large ones.

## Run it

Build the CLI of both commits with the same settings:

```bash
git switch --detach "$(git merge-base origin/main HEAD)"
cargo build --release -p gtfs-guru
cp target/release/gtfs-guru target/gtfs-guru-base
git switch -
cargo build --release -p gtfs-guru

python3 scripts/differential_fuzz.py feeds \
  --base target/gtfs-guru-base --new target/release/gtfs-guru --seconds 120
```

| Command | What it compares |
|---------|------------------|
| `feeds` | Random feeds, nine in ten as an archive and the others as a folder. |
| `archives [PATH...]` | ZIP archives with one member that is damaged or there twice, made from random feeds or from the given ones. |
| `compare PATH...` | The given feeds as they are: archives, feed folders, or folders that hold them, such as `test-gtfs-feeds`. |

`--seed` chooses the random feeds, and a seed stands for the same feeds on every
machine. (Damaged archives also depend on the zlib that packed them.) The feeds
take turns with four sets of validator flags; `--flags` names others. `--help`
lists the rest.

The exit code is 0 if all reports were the same, 1 if any differed, and 2 if the
comparison could not be made.

## What counts as a difference

The totals, the samples and their order, the summary, the system errors and the
exit code. Numbers are compared as they are written, so 1 is not 1.0 and the
last digit of a distance counts. A crash or a time-out counts as well, even if
both builds have it.

Not compared are the HTML report and what describes the run or the build: times,
memory, threads, versions. Six rules list their notices in another order each
time they run, so the samples of their codes (`UNORDERED_CODES` in the script)
are compared as sets.

## Read a failure

The output shows the first difference of each notice code, and at the end how
many feeds differ in it. The first few feeds of each code are kept in
`target/differential-fuzz/`, or in CI in the artifact `differing-feeds-...`, with
a folder for each:

- `difference.txt` says which codes differ and how, shows the first sample that
  differs, and gives the two commands that repeat the runs;
- `feed.zip` or the folder `feed` is the feed, unless it was given to `compare`;
- `base/` and `new/` hold the two reports.

After a fix, `compare` with the kept feed shows whether the difference is gone:

```bash
python3 scripts/differential_fuzz.py compare \
  --base target/gtfs-guru-base --new target/release/gtfs-guru \
  target/differential-fuzz/feeds-1-246/feed.zip
```

If nothing but the last digits of distances differ, check first that both
builds were made with the same profile and flags. On macOS a sine computed
together with its cosine can be rounded differently from a sine computed alone,
and the optimiser decides which of the two a build gets.

## Declare an intended change

A pull request that changes reports on purpose names the codes in its text, in a
line of its own:

```
Report-changes: stop_too_far_from_shape, expired_calendar
```

Differences in these codes are accepted, and all other codes are still compared.
The word `summary` stands for the summary of the report. Editing the text starts
the workflow again. On the command line, `--allow CODE` does the same.

This is meant for changes of single rules. A change in how files are read can
reach nearly every code, and naming them all would switch the comparison off.
Leave the check red then, and explain the differences in the text.

## Change the generator

`--codes` shows how often the base build reported each notice code, and which of
the codes in `docs/rules.md` never occurred. `scripts/differential_fuzz_test.py`
fails when the validator's schema has a table or a column that the generator
does not know, and when a seed no longer gives the same feeds; after a change of
the generator, renew the digest there.
