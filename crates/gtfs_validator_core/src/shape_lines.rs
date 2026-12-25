//! The points of `shapes.txt` in a compact form.
//!
//! Rows that follow each other with one shape_id are a run. Their numbers
//! count up, and mostly so do their sequences, which leaves little more of a
//! row than its coordinates. A line is a whole shape with its points in the
//! order of shape_pt_sequence. Nearly always that is the only run of the
//! shape as it stands. The rows of any other shape are kept once more in that
//! order, so that rules can go over lines whatever the file looks like.

use gtfs_guru_model::{Shape, StringId};
use rustc_hash::FxHashMap;

use crate::{CsvTable, PackedRows};

/// Seven decimals of a degree are about a centimetre, and fit in 32 bits.
const UNITS_PER_DEGREE: f64 = 1e7;

/// Stands for a missing distance among others. No text is read as this NaN.
const NO_DISTANCE: f64 = f64::from_bits(u64::MAX);

/// `shapes.txt`, with little more than two coordinates for a row.
pub type Shapes = crate::PackedTable<ShapeLines>;

#[derive(Debug, Clone, Default)]
pub struct ShapeLines {
    /// What the rows of a run do not have in common, one run after the other
    /// and in each of them one column after the other.
    words: Vec<u32>,
    runs: Vec<Run>,
    lines: Vec<Run>,
    /// By shape_id, the position in `lines`. There are no more of them than
    /// ids, which have 32 bits, too.
    positions: FxHashMap<StringId, u32>,
}

/// Rows with one shape_id, either as in the file or by sequence.
///
/// Every column takes the fewest words for a row that give back all of its
/// values bit for bit. Each run has its own choice: when one coordinate has
/// more decimals than usual, most others of the shape have them, too.
///
/// Neither positions nor row numbers are cut to 32 bits, so billions of points
/// need no special care. Where `usize` is that short, memory ends long before.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// `StringId(0)` for rows without one.
    shape_id: StringId,
    first_sequence: u32,
    /// How much higher every sequence is than the one before, or 0 if they
    /// are listed.
    step: u32,
    /// Words in a row for the latitude and the longitude.
    point_words: u8,
    distance_words: u8,
    /// None if the row numbers count up from the first one.
    row_number_words: u8,
    first_row: u64,
    first_word: usize,
    len: usize,
}

/// The points of a shape in the order of shape_pt_sequence, or a run of rows
/// as in the file. There is at least one.
#[derive(Debug, Clone, Copy)]
pub struct ShapeLine<'a> {
    run: Run,
    points: &'a [u32],
    sequences: &'a [u32],
    distances: &'a [u32],
    row_numbers: &'a [u32],
}

impl ShapeLines {
    /// The rows as in the file, also those without a shape_id.
    pub fn runs(&self) -> impl ExactSizeIterator<Item = ShapeLine<'_>> {
        self.runs.iter().map(|run| self.read(run))
    }

    /// One line for every shape_id, by its first row in the file.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = ShapeLine<'_>> {
        self.lines.iter().map(|line| self.read(line))
    }

    /// The line at a position in [`Self::lines`].
    pub fn line(&self, position: usize) -> ShapeLine<'_> {
        self.read(&self.lines[position])
    }

    /// Where a shape is in [`Self::lines`].
    pub fn position(&self, shape_id: StringId) -> Option<usize> {
        let position = *self.positions.get(&shape_id)?;
        Some(position as usize)
    }

    fn read(&self, run: &Run) -> ShapeLine<'_> {
        let mut words = &self.words[run.first_word..];
        let mut column = |words_in_row: u8| {
            let (column, rest) = words.split_at(usize::from(words_in_row) * run.len);
            words = rest;
            column
        };
        ShapeLine {
            run: *run,
            points: column(run.point_words),
            sequences: column(u8::from(run.step == 0)),
            distances: column(run.distance_words),
            row_numbers: column(run.row_number_words),
        }
    }
}

impl<'a> ShapeLine<'a> {
    pub fn shape_id(&self) -> StringId {
        self.run.shape_id
    }

    pub fn len(&self) -> usize {
        self.run.len
    }

    pub fn is_empty(&self) -> bool {
        self.run.len == 0
    }

    /// Latitude and longitude of a point.
    pub fn point(&self, at: usize) -> (f64, f64) {
        let coordinate = |at| match self.run.point_words {
            2 => degrees(self.points[at]),
            _ => f64::from_bits(joined(self.points, at)),
        };
        (coordinate(2 * at), coordinate(2 * at + 1))
    }

    /// Latitudes and longitudes of all points.
    pub fn points(&self) -> impl ExactSizeIterator<Item = (f64, f64)> + 'a {
        let line = *self;
        (0..line.len()).map(move |at| line.point(at))
    }

    pub fn sequence(&self, at: usize) -> u32 {
        match self.run.step {
            0 => self.sequences[at],
            step => self.run.first_sequence + step * at as u32,
        }
    }

    /// Whether every sequence is higher than the one before.
    pub fn grows(&self) -> bool {
        // None are listed where all of them are higher by the same step.
        self.sequences.is_sorted_by(|before, after| before < after)
    }

    pub fn distance(&self, at: usize) -> Option<f64> {
        match self.run.distance_words {
            0 => None,
            1 => Some(f64::from(self.distances[at])),
            _ => {
                let bits = joined(self.distances, at);
                (bits != NO_DISTANCE.to_bits()).then(|| f64::from_bits(bits))
            }
        }
    }

    /// Whether any of the points has a distance.
    pub fn has_distances(&self) -> bool {
        self.run.distance_words > 0
    }

    /// CSV row number of a point.
    pub fn row_number(&self, at: usize) -> u64 {
        match self.run.row_number_words {
            0 => self.run.first_row + at as u64,
            _ => joined(self.row_numbers, at),
        }
    }

    /// CSV row number of the point that comes first in the file.
    pub fn first_row(&self) -> u64 {
        self.run.first_row
    }

    fn row(&self, at: usize) -> Shape {
        let (shape_pt_lat, shape_pt_lon) = self.point(at);
        Shape {
            shape_id: self.run.shape_id,
            shape_pt_lat,
            shape_pt_lon,
            shape_pt_sequence: self.sequence(at),
            shape_dist_traveled: self.distance(at),
        }
    }
}

impl PackedRows for ShapeLines {
    type Row = Shape;

    fn pack(table: &CsvTable<Shape>) -> Self {
        let mut builder = LineBuilder::default();
        builder.found.words.reserve_exact(2 * table.rows.len());
        let mut first = 0;
        for index in 1..=table.rows.len() {
            let goes_on = table.rows.get(index).is_some_and(|row| {
                row.shape_id == table.rows[first].shape_id
                    && table.row_number(index) == table.row_number(index - 1) + 1
            });
            if !goes_on {
                builder.push_run(&table.rows[first..index], table.row_number(first));
                first = index;
            }
        }
        builder.finish()
    }

    fn unpack(&self) -> (Vec<Shape>, Vec<u64>) {
        let mut rows = Vec::with_capacity(self.row_count());
        let mut row_numbers = Vec::with_capacity(self.row_count());
        for run in self.runs() {
            rows.extend((0..run.len()).map(|at| run.row(at)));
            row_numbers.extend((0..run.len()).map(|at| run.row_number(at)));
        }
        (rows, row_numbers)
    }

    fn row_count(&self) -> usize {
        self.runs.iter().map(|run| run.len).sum()
    }
}

/// Collects the lines of a file from its runs.
#[derive(Default)]
pub(crate) struct LineBuilder {
    /// `lines` and `positions` are left for the end.
    found: ShapeLines,
}

#[cfg(feature = "parallel")]
impl crate::csv_blocks::RunBuilder<Shape> for LineBuilder {
    type Packed = ShapeLines;
    fn id(row: &Shape) -> StringId {
        row.shape_id
    }
    fn push(&mut self, rows: &[Shape], first: u64) {
        self.push_run(rows, first);
    }
    fn complete(self) -> Self::Packed {
        self.finish()
    }
}

impl LineBuilder {
    /// Takes the next rows of the file. They have one shape_id, and numbers
    /// that count up from `first_row`. A run handed over in parts makes the
    /// same line as in one, but takes the memory of its points twice.
    fn push_run(&mut self, rows: &[Shape], first_row: u64) {
        let run = self.write(rows, first_row, &[]);
        self.found.runs.push(run);
    }

    /// Appends the words of some rows. Without a list of row numbers they
    /// count up from the first one.
    fn write(&mut self, rows: &[Shape], first_row: u64, row_numbers: &[u64]) -> Run {
        let words = &mut self.found.words;
        let first_word = words.len();

        let coordinates = rows
            .iter()
            .flat_map(|row| [row.shape_pt_lat, row.shape_pt_lon]);
        let point_words = 2 * push_numbers(words, coordinates, units);

        let sequences = rows.iter().map(|row| row.shape_pt_sequence);
        let first_sequence = rows[0].shape_pt_sequence;
        let second_sequence = sequences.clone().nth(1);
        let step = second_sequence.map_or(1, |second| second.saturating_sub(first_sequence));
        let mut pairs = sequences.clone().zip(sequences.clone().skip(1));
        let is_even = pairs.all(|(before, after)| before.checked_add(step) == Some(after));
        let step = if is_even { step } else { 0 };
        if step == 0 {
            words.extend(sequences);
        }

        let distances = rows.iter().map(|row| row.shape_dist_traveled);
        let distance_words = if distances.clone().all(|distance| distance.is_none()) {
            0
        } else {
            let distances = distances.map(|distance| distance.unwrap_or(NO_DISTANCE));
            push_numbers(words, distances, whole)
        };

        words.extend(row_numbers.iter().flat_map(|&number| halves(number)));
        Run {
            shape_id: rows[0].shape_id,
            first_sequence,
            step,
            point_words,
            distance_words,
            row_number_words: if row_numbers.is_empty() { 0 } else { 2 },
            first_row,
            first_word,
            len: rows.len(),
        }
    }

    fn finish(mut self) -> ShapeLines {
        // Where the runs of every shape are.
        let mut parts: Vec<Vec<usize>> = Vec::new();
        for (index, run) in self.found.runs.iter().enumerate() {
            if run.shape_id.0 == 0 {
                continue;
            }
            let next = parts.len() as u32;
            let position = *self.found.positions.entry(run.shape_id).or_insert(next);
            if position == next {
                parts.push(Vec::new());
            }
            parts[position as usize].push(index);
        }

        for parts in parts {
            let run = self.found.runs[parts[0]];
            let is_line = parts.len() == 1 && self.found.read(&run).sequences.is_sorted();
            let line = if is_line { run } else { self.gather(&parts) };
            self.found.lines.push(line);
        }
        self.found.words.shrink_to_fit();
        self.found.runs.shrink_to_fit();
        self.found.lines.shrink_to_fit();
        self.found
    }

    /// Puts a line together from the runs of a shape.
    fn gather(&mut self, parts: &[usize]) -> Run {
        let mut rows = Vec::new();
        for &part in parts {
            let run = self.found.read(&self.found.runs[part]);
            rows.extend((0..run.len()).map(|at| (run.row(at), run.row_number(at))));
        }
        let (_, first_row) = rows[0];
        // Rows with the same sequence stay in the order of the file.
        rows.sort_by_key(|(row, _)| row.shape_pt_sequence);
        let (rows, row_numbers): (Vec<Shape>, Vec<u64>) = rows.into_iter().unzip();
        self.write(&rows, first_row, &row_numbers)
    }
}

/// Appends numbers in one word each if `short` has one for all of them, and in
/// two otherwise. Returns how many it took.
fn push_numbers(
    words: &mut Vec<u32>,
    numbers: impl Iterator<Item = f64> + Clone,
    short: impl Fn(f64) -> Option<u32>,
) -> u8 {
    let start = words.len();
    let mut all_short = true;
    words.extend(numbers.clone().map(|number| {
        let word = short(number);
        all_short &= word.is_some();
        word.unwrap_or_default()
    }));
    if all_short {
        return 1;
    }
    words.truncate(start);
    words.extend(numbers.flat_map(|number| halves(number.to_bits())));
    2
}

/// A coordinate in one word, if it comes back from there bit for bit. What has
/// more decimals, is far off the globe, or is negative zero does not.
fn units(coordinate: f64) -> Option<u32> {
    let units = (coordinate * UNITS_PER_DEGREE).round() as i32 as u32;
    (degrees(units).to_bits() == coordinate.to_bits()).then_some(units)
}

fn degrees(units: u32) -> f64 {
    f64::from(units as i32) / UNITS_PER_DEGREE
}

/// A distance in one word, if it is a whole number.
fn whole(distance: f64) -> Option<u32> {
    let whole = distance as u32;
    (f64::from(whole).to_bits() == distance.to_bits()).then_some(whole)
}

fn halves(bits: u64) -> [u32; 2] {
    [bits as u32, (bits >> 32) as u32]
}

/// The `at`th number of a column with two words for each.
fn joined(words: &[u32], at: usize) -> u64 {
    u64::from(words[2 * at]) | u64::from(words[2 * at + 1]) << 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trip_patterns::tests::Random;

    impl Random {
        fn coordinate(&mut self) -> f64 {
            let odd = [
                0.0,
                -0.0,
                90.0,
                -180.0,
                214.7483647,
                214.7483648,
                -214.7483648,
                1.0 / 3.0,
                52.12345678,
                1e-8,
                1e300,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ];
            match self.below(40) {
                0 => odd[self.below(odd.len())],
                _ => (self.below(3_600_000_000) as f64 - 1.8e9) / 1e7,
            }
        }

        fn distance(&mut self) -> f64 {
            let odd = [
                -0.0,
                -1.0,
                0.1,
                4_294_967_295.0,
                4_294_967_296.0,
                1e300,
                f64::NAN,
                f64::INFINITY,
            ];
            match self.below(40) {
                0 => odd[self.below(odd.len())],
                _ => self.below(9) as f64,
            }
        }

        /// Rows that follow each other in one shape.
        fn line(&mut self) -> Vec<Shape> {
            let first = [0, 1, 70_000, u32::MAX - 9][self.below(4)];
            let step = [1, 1, 5][self.below(3)];
            let (odd_steps, blanks) = (self.below(3) == 0, self.below(4));
            let mut sequence = first;
            let mut line = Vec::new();
            for _ in 0..1 + self.below(9) {
                line.push(Shape {
                    shape_id: StringId(0),
                    shape_pt_lat: self.coordinate(),
                    shape_pt_lon: self.coordinate(),
                    shape_pt_sequence: sequence,
                    shape_dist_traveled: match blanks {
                        0 => None,
                        1 if self.below(5) == 0 => None,
                        _ => Some(self.distance()),
                    },
                });
                sequence = match odd_steps && self.below(3) == 0 {
                    true => self.below(4) as u32,
                    false => sequence.saturating_add(step),
                };
            }
            line
        }
    }

    fn bits(row: &Shape) -> (StringId, u64, u64, u32, Option<u64>) {
        (
            row.shape_id,
            row.shape_pt_lat.to_bits(),
            row.shape_pt_lon.to_bits(),
            row.shape_pt_sequence,
            row.shape_dist_traveled.map(f64::to_bits),
        )
    }

    fn table(rows: Vec<Shape>) -> CsvTable<Shape> {
        CsvTable {
            headers: vec!["shape_id".into()],
            rows,
            row_numbers: Vec::new(),
        }
    }

    /// A line of points that are as alike as in most files.
    fn plain_rows(shape_id: u32, len: u32) -> impl Iterator<Item = Shape> {
        (0..len).map(move |at| Shape {
            shape_id: StringId(shape_id),
            shape_pt_lat: f64::from(52_100_000 + at) / 1e6,
            shape_pt_lon: -4.5,
            shape_pt_sequence: 10 * at,
            shape_dist_traveled: None,
        })
    }

    /// Tables with shapes in one piece, in several, backwards, without an id
    /// and with rows left out, against the rows sorted one by one.
    #[test]
    fn lines_have_the_rows_of_the_table_by_sequence() {
        let mut random = Random::new();
        for round in 0..4_000 {
            let mut rows = Vec::new();
            for _ in 0..random.below(9) {
                let shape_id = StringId(random.below(6) as u32);
                let line = random.line().into_iter();
                rows.extend(line.map(|row| Shape { shape_id, ..row }));
            }
            if round % 3 == 0 {
                rows.sort_by_key(|row| row.shape_pt_sequence);
            }
            let mut table = table(rows);
            if round % 2 == 0 {
                let mut number = 1;
                table.row_numbers.extend(table.rows.iter().map(|_| {
                    number += 1 + random.below(8) as u64 / 7;
                    number
                }));
            }

            let lines = ShapeLines::pack(&table);
            let (rows, row_numbers) = lines.unpack();
            assert_eq!(rows.len(), table.rows.len());
            assert_eq!(rows.len(), lines.row_count());
            assert!(rows.iter().map(bits).eq(table.rows.iter().map(bits)));
            assert!((0..rows.len()).all(|index| row_numbers[index] == table.row_number(index)));

            let mut shape_ids: Vec<StringId> = Vec::new();
            for row in &table.rows {
                if row.shape_id.0 != 0 && !shape_ids.contains(&row.shape_id) {
                    shape_ids.push(row.shape_id);
                }
            }
            assert_eq!(lines.lines().len(), shape_ids.len());
            assert_eq!(lines.position(StringId(0)), None);
            assert_eq!(lines.position(StringId(6)), None);
            for (position, line) in lines.lines().enumerate() {
                let shape_id = shape_ids[position];
                assert_eq!(lines.position(shape_id), Some(position));
                assert_eq!(line.shape_id(), shape_id);
                let mut expected: Vec<usize> = (0..table.rows.len())
                    .filter(|&index| table.rows[index].shape_id == shape_id)
                    .collect();
                assert_eq!(line.first_row(), table.row_number(expected[0]));
                expected.sort_by_key(|&index| table.rows[index].shape_pt_sequence);

                assert_eq!(line.len(), expected.len());
                assert_eq!(line.points().len(), expected.len());
                for (at, (latitude, longitude)) in line.points().enumerate() {
                    let row = &table.rows[expected[at]];
                    assert_eq!(line.row_number(at), table.row_number(expected[at]));
                    assert_eq!(bits(&line.row(at)), bits(row));
                    assert_eq!(latitude.to_bits(), row.shape_pt_lat.to_bits());
                    assert_eq!(longitude.to_bits(), row.shape_pt_lon.to_bits());
                }
                let expected = expected.iter().map(|&index| &table.rows[index]);
                assert_eq!(
                    line.has_distances(),
                    expected
                        .clone()
                        .any(|row| row.shape_dist_traveled.is_some())
                );
                let sequences: Vec<u32> = expected.map(|row| row.shape_pt_sequence).collect();
                assert_eq!(
                    line.grows(),
                    sequences.windows(2).all(|pair| pair[0] < pair[1])
                );
            }
        }
    }

    #[test]
    fn a_plain_point_takes_two_words() {
        let plain = table(plain_rows(1, 50).chain(plain_rows(2, 50)).collect());
        let lines = ShapeLines::pack(&plain);
        assert_eq!(lines.words.len(), 200);

        // Four with sequences that leave some out and whole distances.
        let mut uneven = plain.clone();
        for (at, row) in uneven.rows.iter_mut().enumerate() {
            row.shape_pt_sequence += u32::from(at % 50 > 7);
            row.shape_dist_traveled = Some(row.shape_pt_sequence.into());
        }
        let lines = ShapeLines::pack(&uneven);
        assert_eq!(lines.words.len(), 400);
        assert!(lines.lines().all(|line| line.grows()));

        // One coordinate that needs all of its bits only counts for its run.
        let mut exact = plain;
        exact.rows[7].shape_pt_lat = 1.0 / 3.0;
        let lines = ShapeLines::pack(&exact);
        assert_eq!(lines.words.len(), 4 * 50 + 2 * 50);
        assert_eq!(lines.line(0).point(7), (1.0 / 3.0, -4.5));
    }

    #[test]
    fn a_run_in_parts_is_the_same_line() {
        let rows: Vec<Shape> = plain_rows(3, 9).chain(plain_rows(4, 9)).collect();
        for cut in 1..rows.len() {
            let mut builder = LineBuilder::default();
            let mut first_row = 2;
            for block in [&rows[..cut], &rows[cut..]] {
                for run in block.chunk_by(|a, b| a.shape_id == b.shape_id) {
                    builder.push_run(run, first_row);
                    first_row += run.len() as u64;
                }
            }
            let lines = builder.finish();
            assert_eq!(lines.lines().len(), 2);
            for (line, expected) in lines.lines().zip(rows.chunks(9)) {
                assert_eq!(line.len(), 9);
                for (at, row) in expected.iter().enumerate() {
                    assert_eq!(bits(&line.row(at)), bits(row));
                    assert_eq!(line.row_number(at), line.first_row() + at as u64);
                }
            }
        }
    }
}
