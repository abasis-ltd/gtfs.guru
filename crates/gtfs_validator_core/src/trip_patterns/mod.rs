//! The distinct trips of `stop_times.txt`.
//!
//! A timetable runs the same trip many times a day. Rows that follow each
//! other with one trip_id are a run. Runs share a pattern when they are equal
//! in every column but trip_id, with arrivals and departures counted from the
//! start of the run. Only the rows of each pattern are kept, and a trip is a
//! pattern, a start time and the number of its first row in the file.

mod words;

use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;

use gtfs_guru_model::{GtfsTime, StopTime, StringId};
use rustc_hash::FxHashMap;

use crate::{CsvTable, PackedRows};

/// Words in a chunk of the store. Chunks are never moved, so that the store
/// grows without needing room for a second copy of itself.
const CHUNK_WORDS: usize = 1 << 18;

/// The rows of longer patterns stay written out once a rule has asked for
/// them. Rules run side by side, and each would hold a copy otherwise.
const LONG_PATTERN: usize = 1 << 16;

/// Instead of the first row number of a [`ScatteredTrip`].
const LISTED: u32 = u32::MAX;

/// `stop_times.txt`, with the rows of equal trips held once.
pub type StopTimes = crate::PackedTable<TripPatterns>;

impl StopTimes {
    pub fn patterns(&self) -> &TripPatterns {
        self.packed()
    }
}

/// A trip, or a run of rows with one trip_id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TripRun {
    /// `StringId(0)` for rows without one.
    pub trip_id: StringId,
    /// The same number for equal rows.
    pub pattern: u32,
    /// Seconds to add to the arrivals and departures of the pattern.
    pub start: i32,
    /// CSV row number of the first row, or `LISTED`.
    first_row: u32,
}

impl TripRun {
    /// Stands for all trips of a pattern: no trip_id, and arrivals and
    /// departures counted from the start.
    pub fn of_pattern(pattern: u32) -> Self {
        Self {
            trip_id: StringId(0),
            pattern,
            start: 0,
            first_row: 2,
        }
    }
}

/// What to know about a trip whose rows are not a single run with a growing
/// stop_sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScatteredTrip {
    /// CSV row numbers by stop_sequence.
    pub row_numbers: Vec<u32>,
    /// The rows still follow each other by stop_sequence, without repeating
    /// one, if those that could not be read are left aside.
    pub in_order: bool,
}

/// The rows of a trip, with everything in them but the trip_id.
#[derive(Debug, Clone, Copy)]
pub struct TripRows<'a> {
    pub trip_id: StringId,
    pub pattern: u32,
    pub rows: &'a [StopTime],
    numbers: RowNumbers<'a>,
}

#[derive(Debug, Clone, Copy)]
enum RowNumbers<'a> {
    From(u32),
    Listed(&'a [u32]),
}

impl RowNumbers<'_> {
    fn get(self, index: usize) -> u64 {
        match self {
            Self::From(first) => u64::from(first) + index as u64,
            Self::Listed(numbers) => u64::from(numbers[index]),
        }
    }
}

impl TripRows<'_> {
    /// CSV row number of `rows[index]`.
    pub fn row_number(&self, index: usize) -> u64 {
        self.numbers.get(index)
    }
}

#[derive(Debug, Clone, Copy)]
struct Pattern {
    chunk: u32,
    first_word: u32,
    /// Number of rows.
    len: u32,
    /// The rows are in stop_sequence order, without a repeated one.
    grows: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TripPatterns {
    chunks: Vec<Vec<u32>>,
    patterns: Vec<Pattern>,
    long: FxHashMap<u32, OnceLock<Vec<StopTime>>>,
    runs: Vec<TripRun>,
    /// `None` when they are the runs.
    trips: Option<Vec<TripRun>>,
    scattered: FxHashMap<StringId, ScatteredTrip>,
    /// By trip_id, the position in `trips` plus one.
    positions: Vec<u32>,
    same_calls: Vec<u32>,
    row_count: usize,
}

impl TripPatterns {
    /// Runs in the order of the file. Rows without a trip_id are here, too.
    pub fn runs(&self) -> &[TripRun] {
        &self.runs
    }

    /// The first run of every pattern, in the order of the file. Whatever is
    /// somewhere in the table, its first row is in one of them.
    pub fn first_runs(&self) -> impl Iterator<Item = &TripRun> {
        let mut next = 0;
        self.runs.iter().filter(move |run| {
            let is_first = run.pattern == next;
            next += u32::from(is_first);
            is_first
        })
    }

    /// One entry for every trip_id, by its first row in the file.
    pub fn trips(&self) -> &[TripRun] {
        self.trips.as_deref().unwrap_or(&self.runs)
    }

    /// Where a trip is in [`Self::trips`].
    pub fn position(&self, trip_id: StringId) -> Option<usize> {
        let position = *self.positions.get(trip_id.0 as usize)?;
        (position as usize).checked_sub(1)
    }

    pub fn trip(&self, trip_id: StringId) -> Option<&TripRun> {
        self.position(trip_id)
            .map(|position| &self.trips()[position])
    }

    pub fn scattered(&self, trip_id: StringId) -> Option<&ScatteredTrip> {
        self.scattered.get(&trip_id)
    }

    /// Patterns have the numbers from 0 to this. Not every one need have a
    /// trip, or a run.
    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }

    /// Number of rows in a trip or run.
    pub fn len_of(&self, run: &TripRun) -> usize {
        self.patterns[run.pattern as usize].len as usize
    }

    /// The rows of a run as in the file, or those of a trip by stop_sequence.
    /// They are written to `buffer`, which can serve again for the next one.
    pub fn read<'a>(&'a self, run: &TripRun, buffer: &'a mut Vec<StopTime>) -> TripRows<'a> {
        let rows = match self.long.get(&run.pattern) {
            Some(rows) => rows.get_or_init(|| {
                let mut rows = Vec::new();
                self.decode(run.pattern, 0, &mut rows);
                rows
            }),
            None => {
                self.decode(run.pattern, run.start, buffer);
                &*buffer
            }
        };
        TripRows {
            trip_id: run.trip_id,
            pattern: run.pattern,
            rows,
            numbers: self.numbers(run),
        }
    }

    fn numbers(&self, run: &TripRun) -> RowNumbers<'_> {
        match run.first_row {
            LISTED => RowNumbers::Listed(&self.scattered[&run.trip_id].row_numbers),
            first => RowNumbers::From(first),
        }
    }

    /// CSV row number of a row of a trip or run.
    pub fn row_number(&self, run: &TripRun, index: usize) -> u64 {
        self.numbers(run).get(index)
    }

    /// One row of a trip or run, without its trip_id.
    pub fn row(&self, run: &TripRun, index: usize) -> StopTime {
        let mut row = [StopTime::default()];
        let pattern = self.patterns[run.pattern as usize];
        assert!(index < pattern.len as usize);
        words::decode(
            self.words(pattern),
            pattern.len as usize,
            index,
            run.start,
            &mut row,
        );
        let [row] = row;
        row
    }

    /// What `f` makes of every pattern, by number. See [`TripRun::of_pattern`]
    /// for what it gets to see.
    pub fn map<R: Send>(&self, f: impl Fn(TripRows) -> R + Sync) -> Vec<R> {
        let all: Vec<u32> = (0..self.patterns.len() as u32).collect();
        self.map_some(&all, f)
    }

    /// What `f` makes of these patterns, in the same order.
    pub fn map_some<R: Send>(&self, patterns: &[u32], f: impl Fn(TripRows) -> R + Sync) -> Vec<R> {
        let map = |buffer: &mut Vec<StopTime>, &pattern: &u32| {
            f(self.read(&TripRun::of_pattern(pattern), buffer))
        };
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            let context = crate::ValidationContextState::capture();
            patterns
                .par_iter()
                .with_min_len(512)
                .map_init(
                    || (context.apply(), Vec::new()),
                    |(_, buffer), pattern| map(buffer, pattern),
                )
                .collect()
        }
        #[cfg(not(feature = "parallel"))]
        {
            let mut buffer = Vec::new();
            let map = |pattern| map(&mut buffer, pattern);
            patterns.iter().map(map).collect()
        }
    }

    /// For every pattern, the first one with the same stops, arrivals and
    /// departures. Trips agree in those if they agree in this and in `start`.
    pub fn same_calls(&self) -> &[u32] {
        &self.same_calls
    }

    pub fn any_row(&self, test: impl Fn(&StopTime) -> bool + Sync) -> bool {
        self.map(|trip| trip.rows.iter().any(&test)).contains(&true)
    }

    /// Whether the rows of any trip pass. Rows without a trip_id are none.
    pub fn any_trip(&self, test: impl Fn(&[StopTime]) -> bool + Sync) -> bool {
        let passes = self.map(|trip| test(trip.rows));
        let mut trips = self.trips().iter();
        trips.any(|trip| passes[trip.pattern as usize])
    }

    fn words(&self, pattern: Pattern) -> &[u32] {
        &self.chunks[pattern.chunk as usize][pattern.first_word as usize..]
    }

    fn decode(&self, pattern: u32, start: i32, rows: &mut Vec<StopTime>) {
        let pattern = self.patterns[pattern as usize];
        let len = pattern.len as usize;
        rows.clear();
        rows.resize(len, StopTime::default());
        words::decode(self.words(pattern), len, 0, start, rows);
    }
}

impl PackedRows for TripPatterns {
    type Row = StopTime;

    fn pack(table: &CsvTable<StopTime>) -> Self {
        let mut builder = PatternBuilder::default();
        let mut first = 0;
        for index in 1..=table.rows.len() {
            let goes_on = table.rows.get(index).is_some_and(|row| {
                row.trip_id == table.rows[first].trip_id
                    && table.row_number(index) == table.row_number(index - 1) + 1
            });
            if !goes_on {
                builder.push_run(&table.rows[first..index], table.row_number(first));
                first = index;
            }
        }
        builder.finish()
    }

    fn unpack(&self) -> (Vec<StopTime>, Vec<u64>) {
        let mut rows = Vec::with_capacity(self.row_count);
        let mut row_numbers = Vec::with_capacity(self.row_count);
        let mut buffer = Vec::new();
        for run in &self.runs {
            let trip = self.read(run, &mut buffer);
            row_numbers.extend((0..trip.rows.len()).map(|index| trip.row_number(index)));
            rows.extend(trip.rows.iter().map(|row| StopTime {
                trip_id: trip.trip_id,
                ..row.clone()
            }));
        }
        (rows, row_numbers)
    }

    fn row_count(&self) -> usize {
        self.row_count
    }
}

/// Collects the patterns of a file from its runs.
#[derive(Default)]
pub(crate) struct PatternBuilder {
    /// `scattered`, `trips` and `positions` are left for the end.
    found: TripPatterns,
    /// Patterns by the hash of their words. Another one with the same hash
    /// takes the next number that is free.
    by_hash: FxHashMap<u64, u32>,
    /// The first pattern with certain calls, by their hash in the same way.
    by_calls: FxHashMap<u64, u32>,
    /// Has a random key: nobody can write a feed whose hashes all collide.
    hasher: RandomState,
    words: Vec<u32>,
    buffer: Vec<StopTime>,
}

#[cfg(feature = "parallel")]
impl crate::csv_blocks::RunBuilder<StopTime> for PatternBuilder {
    type Packed = TripPatterns;
    fn id(row: &StopTime) -> StringId {
        row.trip_id
    }
    fn push(&mut self, rows: &[StopTime], first: u64) {
        self.push_run(rows, first);
    }
    fn complete(self) -> Self::Packed {
        self.finish()
    }
}

impl PatternBuilder {
    fn push_run(&mut self, rows: &[StopTime], first_row: u64) {
        let (pattern, start) = self.intern(rows);
        self.found.row_count += rows.len();
        self.found.runs.push(TripRun {
            trip_id: rows[0].trip_id,
            pattern,
            start,
            first_row: row_number(first_row),
        });
    }

    /// The pattern of some rows, and what to add to its times.
    fn intern(&mut self, rows: &[StopTime]) -> (u32, i32) {
        let start = start_of(rows);
        self.words.clear();
        words::encode(rows, start, &mut self.words);
        let words = &self.words[..];
        let len = rows.len() as u32;

        let mut hash = self.hasher.hash_one((len, words));
        while let Some(&pattern) = self.by_hash.get(&hash) {
            let known = self.found.patterns[pattern as usize];
            // The first words and the number of rows tell how many words
            // there are, so there is no need to compare the ends.
            if known.len == len && self.found.words(known).starts_with(words) {
                return (pattern, start);
            }
            hash = hash.wrapping_add(1);
        }

        let chunks = &mut self.found.chunks;
        let has_room = |chunk: &Vec<u32>| chunk.capacity() - chunk.len() >= words.len();
        if !chunks.last().is_some_and(has_room) {
            let stored: usize = chunks.iter().map(Vec::len).sum();
            let room = stored.clamp(1024, CHUNK_WORDS).max(words.len());
            chunks.push(Vec::with_capacity(room));
        }
        let chunk = chunks.len() - 1;
        let pattern = self.found.patterns.len() as u32;
        self.found.patterns.push(Pattern {
            chunk: chunk as u32,
            first_word: chunks[chunk].len() as u32,
            len,
            grows: rows
                .windows(2)
                .all(|pair| pair[0].stop_sequence < pair[1].stop_sequence),
        });
        chunks[chunk].extend_from_slice(words);
        if rows.len() > LONG_PATTERN {
            self.found.long.insert(pattern, OnceLock::new());
        }
        self.by_hash.insert(hash, pattern);
        let same_calls = self.find_calls(rows, start, pattern);
        self.found.same_calls.push(same_calls);
        (pattern, start)
    }

    /// The first pattern with the stops and times of `rows`, which are those
    /// of the new `pattern`.
    fn find_calls(&mut self, rows: &[StopTime], start: i32, pattern: u32) -> u32 {
        let calls = || rows.iter().map(|row| call(row, start));
        self.words.clear();
        for (stop_id, times) in calls() {
            let [arrival, departure] = times.map(|time| time.unwrap_or(i32::MIN) as u32);
            self.words.extend([stop_id.0, arrival, departure]);
        }
        let mut hash = self.hasher.hash_one(&self.words[..]);
        loop {
            let first = *self.by_calls.entry(hash).or_insert(pattern);
            if first == pattern {
                return first;
            }
            self.found.decode(first, 0, &mut self.buffer);
            if self.buffer.iter().map(|row| call(row, 0)).eq(calls()) {
                return first;
            }
            hash = hash.wrapping_add(1);
        }
    }

    fn finish(mut self) -> TripPatterns {
        let runs = std::mem::take(&mut self.found.runs);
        let ids = runs.iter().map(|run| run.trip_id.0 as usize + 1).max();
        let mut positions = vec![0; ids.unwrap_or(0)];
        // Positions of the runs of trips that have several.
        let mut parts: FxHashMap<StringId, Vec<u32>> = FxHashMap::default();
        for (position, run) in (0..).zip(&runs) {
            let first = &mut positions[run.trip_id.0 as usize];
            if *first == 0 {
                *first = position + 1;
            } else {
                parts
                    .entry(run.trip_id)
                    .or_insert_with(|| vec![*first - 1])
                    .push(position);
            }
        }

        let has_blank = positions.first().is_some_and(|&position| position > 0);
        let all_grow = self.found.patterns.iter().all(|pattern| pattern.grows);
        if has_blank || !parts.is_empty() || !all_grow {
            let mut trips = Vec::new();
            // Position in the file of the first row of every run.
            let mut first_rows = Vec::with_capacity(runs.len());
            let mut row_count = 0;
            for run in &runs {
                first_rows.push(row_count);
                row_count += self.found.len_of(run);
            }
            for (position, run) in (0..).zip(&runs) {
                let slot = run.trip_id.0 as usize;
                if slot == 0 || positions[slot] != position + 1 {
                    continue;
                }
                let own = [position];
                let parts = parts.get(&run.trip_id).map_or(&own[..], Vec::as_slice);
                trips.push(
                    if parts.len() == 1 && self.found.patterns[run.pattern as usize].grows {
                        *run
                    } else {
                        self.gather(&runs, parts, &first_rows)
                    },
                );
                // Never the number the later runs of this trip look for.
                positions[slot] = trips.len() as u32;
            }
            self.found.trips = Some(trips);
            positions[0] = 0;
        }

        self.found.runs = runs;
        self.found.runs.shrink_to_fit();
        self.found.patterns.shrink_to_fit();
        self.found.same_calls.shrink_to_fit();
        self.found.positions = positions;
        self.found
    }

    /// Puts a trip together from its runs.
    fn gather(&mut self, runs: &[TripRun], parts: &[u32], first_rows: &[usize]) -> TripRun {
        let mut rows = Vec::new();
        let mut buffer = Vec::new();
        for &part in parts {
            let run = &runs[part as usize];
            let read = self.found.read(run, &mut buffer);
            rows.extend(read.rows.iter().enumerate().map(|(index, row)| {
                let number = row_number(read.row_number(index));
                (row.clone(), number, first_rows[part as usize] + index)
            }));
        }
        rows.sort_by_key(|(row, ..)| row.stop_sequence);
        let trip_id = runs[parts[0] as usize].trip_id;
        let scattered = ScatteredTrip {
            row_numbers: rows.iter().map(|(_, number, _)| *number).collect(),
            in_order: rows.windows(2).all(|pair| {
                pair[1].2 == pair[0].2 + 1 && pair[1].0.stop_sequence != pair[0].0.stop_sequence
            }),
        };
        self.found.scattered.insert(trip_id, scattered);
        let rows: Vec<StopTime> = rows.into_iter().map(|(row, ..)| row).collect();
        let (pattern, start) = self.intern(&rows);
        TripRun {
            trip_id,
            pattern,
            start,
            first_row: LISTED,
        }
    }
}

/// The stop, and the arrival and departure in seconds from `start`.
fn call(row: &StopTime, start: i32) -> (StringId, [Option<i32>; 2]) {
    let times = [row.arrival_time, row.departure_time];
    let seconds = |time: GtfsTime| time.total_seconds().wrapping_sub(start);
    (row.stop_id, times.map(|time| time.map(seconds)))
}

/// Rows past the last number there is all get that one.
fn row_number(number: u64) -> u32 {
    number.min(u64::from(LISTED) - 1) as u32
}

/// The time the rows of a pattern are counted from: the first one there is,
/// at the full minute. That keeps whether all times are full minutes, which
/// matters for travel speeds, the same for every trip of a pattern.
fn start_of(rows: &[StopTime]) -> i32 {
    if rows.len() > LONG_PATTERN {
        return 0;
    }
    rows.iter()
        .find_map(|row| row.arrival_time.or(row.departure_time))
        .map_or(0, |time| {
            let seconds = time.total_seconds();
            seconds.wrapping_sub(seconds.rem_euclid(60))
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gtfs_guru_model::{ContinuousPickupDropOff, GtfsTime, PickupDropOffType, Timepoint};

    /// The same numbers on every run.
    pub(crate) struct Random(u64);

    impl Random {
        pub(crate) fn new() -> Self {
            Self(0x9e37_79b9_7f4a_7c15)
        }

        pub(crate) fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 32) as usize % end
        }

        fn maybe<T>(&mut self, value: impl FnOnce(&mut Self) -> T) -> Option<T> {
            (self.below(3) > 0).then(|| value(self))
        }

        fn time(&mut self) -> Option<GtfsTime> {
            let end = [90, 5_000, 200_000][self.below(3)];
            self.maybe(|random| GtfsTime::from_seconds(random.below(end) as i32))
        }

        fn id(&mut self) -> Option<StringId> {
            let end = [3, 70_000, 3_000_000][self.below(3)];
            self.maybe(|random| StringId(1 + random.below(end) as u32))
        }

        /// Gives a row another value in one column, or the same again.
        pub(crate) fn change(&mut self, row: &mut StopTime) {
            let pickup = |random: &mut Self| {
                [
                    PickupDropOffType::Regular,
                    PickupDropOffType::NoPickup,
                    PickupDropOffType::MustPhone,
                    PickupDropOffType::MustCoordinateWithDriver,
                    PickupDropOffType::Other,
                ][random.below(5)]
            };
            let continuous = |random: &mut Self| {
                [
                    ContinuousPickupDropOff::Continuous,
                    ContinuousPickupDropOff::NoContinuous,
                    ContinuousPickupDropOff::MustPhone,
                    ContinuousPickupDropOff::MustCoordinateWithDriver,
                    ContinuousPickupDropOff::Other,
                ][random.below(5)]
            };
            let timepoint = |random: &mut Self| {
                [Timepoint::Approximate, Timepoint::Exact, Timepoint::Other][random.below(3)]
            };
            match self.below(18) {
                0 => row.arrival_time = self.time(),
                1 => row.departure_time = self.time(),
                2 => row.departure_time = row.arrival_time,
                3 => row.stop_id = self.id().unwrap_or_default(),
                4 => row.location_group_id = self.id(),
                5 => row.location_id = self.id(),
                6 => {
                    let end = [9, 70_000, u32::MAX as usize][self.below(3)];
                    row.stop_sequence = self.below(end) as u32;
                }
                7 => row.stop_headsign = self.id(),
                8 => row.pickup_type = self.maybe(pickup),
                9 => row.drop_off_type = self.maybe(pickup),
                10 => row.pickup_booking_rule_id = self.id(),
                11 => row.drop_off_booking_rule_id = self.id(),
                12 => row.continuous_pickup = self.maybe(continuous),
                13 => row.continuous_drop_off = self.maybe(continuous),
                14 => {
                    let of = [
                        0.0,
                        -0.0,
                        7.0,
                        0.1,
                        1e6,
                        1e10,
                        -3.0,
                        f64::NAN,
                        f64::INFINITY,
                    ];
                    row.shape_dist_traveled = self.maybe(|random| of[random.below(9)]);
                }
                15 => row.timepoint = self.maybe(timepoint),
                16 => row.start_pickup_drop_off_window = self.time(),
                _ => match self.below(2) {
                    0 => row.end_pickup_drop_off_window = self.time(),
                    _ => row.stop_direction_name = self.id(),
                },
            }
        }

        /// Rows with a few columns filled, alike or each on its own.
        pub(crate) fn rows(&mut self) -> Vec<StopTime> {
            let mut common = StopTime::default();
            for _ in 0..self.below(12) {
                self.change(&mut common);
            }
            let mut rows = vec![common; 1 + self.below(9)];
            for (index, row) in rows.iter_mut().enumerate() {
                row.stop_sequence = row.stop_sequence.wrapping_add(index as u32);
            }
            for _ in 0..self.below(12) {
                let index = self.below(rows.len());
                self.change(&mut rows[index]);
            }
            rows
        }
    }

    fn table(rows: Vec<StopTime>) -> CsvTable<StopTime> {
        CsvTable {
            headers: vec!["trip_id".into()],
            rows,
            row_numbers: Vec::new(),
        }
    }

    fn row(trip_id: u32, stop_sequence: u32, seconds: i32) -> StopTime {
        StopTime {
            trip_id: StringId(trip_id),
            stop_sequence,
            arrival_time: Some(GtfsTime::from_seconds(seconds)),
            departure_time: Some(GtfsTime::from_seconds(seconds)),
            ..Default::default()
        }
    }

    #[test]
    fn trips_that_only_start_later_share_their_rows() {
        let patterns = TripPatterns::pack(&table(vec![
            row(1, 1, 3600),
            row(1, 2, 3700),
            row(2, 1, 7200),
            row(2, 2, 7300),
            row(3, 1, 7200),
            row(3, 2, 7301),
        ]));
        let numbers: Vec<u32> = patterns.trips().iter().map(|trip| trip.pattern).collect();
        assert_eq!(numbers, [0, 0, 1]);

        let mut buffer = Vec::new();
        let trip = patterns.read(patterns.trip(StringId(2)).unwrap(), &mut buffer);
        assert_eq!(trip.trip_id, StringId(2));
        assert_eq!(
            trip.rows[1].arrival_time,
            Some(GtfsTime::from_seconds(7300))
        );
        assert_eq!((trip.row_number(0), trip.row_number(1)), (4, 5));
        assert!(patterns.trip(StringId(0)).is_none() && patterns.trip(StringId(4)).is_none());
    }

    #[test]
    fn patterns_with_the_same_calls_are_found() {
        let mut random = Random::new();
        let mut rows = Vec::new();
        for trip_id in 1..=400 {
            let trip = [row(0, 1, 60), row(0, 2, 120), row(0, 3, 180)];
            for mut row in trip.into_iter().take(1 + random.below(3)) {
                row.trip_id = StringId(trip_id);
                for _ in 0..random.below(3) {
                    match random.below(4) {
                        0 => row.departure_time = None,
                        1 => row.arrival_time = Some(GtfsTime::from_seconds(61)),
                        2 => row.stop_id = StringId(random.below(3) as u32),
                        _ => row.stop_headsign = Some(StringId(random.below(9) as u32)),
                    }
                }
                rows.push(row);
            }
        }
        let patterns = TripPatterns::pack(&table(rows));
        let calls: Vec<Vec<_>> =
            patterns.map(|trip| trip.rows.iter().map(|row| call(row, 0)).collect());
        let expected: Vec<u32> = calls
            .iter()
            .map(|own| calls.iter().position(|other| other == own).unwrap() as u32)
            .collect();
        assert_eq!(patterns.same_calls(), expected);
        assert!(expected.iter().zip(0..).any(|(&first, own)| first != own));
    }

    /// Tables with trips in one piece, in several, backwards, without an id
    /// and with rows left out, against the rows sorted one by one.
    #[test]
    fn trips_have_the_rows_of_the_table_by_stop_sequence() {
        let mut random = Random::new();
        for round in 0..600 {
            let mut rows = Vec::new();
            for _ in 0..random.below(12) {
                let trip_id = StringId(random.below(6) as u32);
                rows.extend(
                    random
                        .rows()
                        .into_iter()
                        .map(|row| StopTime { trip_id, ..row }),
                );
            }
            if round % 3 == 0 {
                rows.sort_by_key(|row| row.stop_sequence);
            }
            let mut table = table(rows);
            if round % 2 == 0 {
                let mut number = 1;
                table.row_numbers.extend(table.rows.iter().map(|_| {
                    number += 1 + random.below(8) as u64 / 7;
                    number
                }));
            }

            let patterns = TripPatterns::pack(&table);
            let mut buffer = Vec::new();
            let mut trip_ids: Vec<StringId> = Vec::new();
            for row in &table.rows {
                if row.trip_id.0 != 0 && !trip_ids.contains(&row.trip_id) {
                    trip_ids.push(row.trip_id);
                }
            }
            assert_eq!(patterns.trips().len(), trip_ids.len());
            for (position, &trip_id) in trip_ids.iter().enumerate() {
                assert_eq!(patterns.position(trip_id), Some(position));
                let mut expected: Vec<usize> = (0..table.rows.len())
                    .filter(|&index| table.rows[index].trip_id == trip_id)
                    .collect();
                expected.sort_by_key(|&index| table.rows[index].stop_sequence);

                let run = patterns.trips()[position];
                assert_eq!(patterns.len_of(&run), expected.len());
                let trip = patterns.read(&run, &mut buffer);
                for (offset, &index) in expected.iter().enumerate() {
                    assert_eq!(trip.row_number(offset), table.row_number(index));
                    assert_eq!(patterns.row_number(&run, offset), table.row_number(index));
                    let row = StopTime {
                        trip_id: StringId(0),
                        ..table.rows[index].clone()
                    };
                    assert_eq!(format!("{:?}", trip.rows[offset]), format!("{row:?}"));
                    assert_eq!(
                        format!("{:?}", patterns.row(&run, offset)),
                        format!("{row:?}")
                    );
                }
                let in_order = expected.windows(2).all(|pair| {
                    pair[1] == pair[0] + 1
                        && table.rows[pair[0]].stop_sequence != table.rows[pair[1]].stop_sequence
                });
                assert!(patterns.scattered(trip_id).map_or(in_order, |trip| {
                    trip.in_order == in_order && trip.row_numbers.len() == expected.len()
                }));
            }

            let mut seen = Vec::new();
            for run in patterns.runs() {
                if !seen.contains(&run.pattern) {
                    seen.push(run.pattern);
                }
            }
            let first_runs = patterns.first_runs().map(|run| run.pattern);
            assert_eq!(first_runs.collect::<Vec<_>>(), seen);

            let rule = |row: &StopTime| row.pickup_booking_rule_id.is_some();
            assert_eq!(patterns.any_row(rule), table.rows.iter().any(rule));
            let has_rule = |row: &StopTime| row.trip_id.0 != 0 && rule(row);
            assert_eq!(
                patterns.any_trip(|rows| rows.iter().any(rule)),
                table.rows.iter().any(has_rule)
            );

            let (rows, row_numbers) = patterns.unpack();
            assert_eq!(format!("{rows:?}"), format!("{:?}", table.rows));
            assert_eq!(patterns.row_count(), rows.len());
            assert!((0..rows.len()).all(|index| row_numbers[index] == table.row_number(index)));
        }
    }

    #[test]
    fn long_patterns_are_written_out_once() {
        let rows =
            |trip_id| (0..LONG_PATTERN as u32 + 1).map(move |at| row(trip_id, at, at as i32));
        let patterns = TripPatterns::pack(&table(rows(1).chain(rows(2)).collect()));
        assert_eq!(patterns.pattern_count(), 1);
        let mut buffer = Vec::new();
        for trip in patterns.trips() {
            let read = patterns.read(trip, &mut buffer);
            assert_eq!(read.rows[LONG_PATTERN].stop_sequence, LONG_PATTERN as u32);
        }
        assert!(buffer.is_empty());
    }

    #[test]
    fn maps_every_pattern_in_order() {
        let rows = (1..5000).flat_map(|trip| (0..1 + trip % 7).map(move |at| row(trip, at, 0)));
        let patterns = TripPatterns::pack(&table(rows.collect()));
        let lengths = patterns.map(|trip| trip.rows.len());
        assert_eq!(lengths, [2, 3, 4, 5, 6, 7, 1]);
        assert!(patterns.any_row(|row| row.stop_sequence == 6));
        assert!(!patterns.any_row(|row| row.stop_sequence == 7));
    }
}
