//! The rows of a trip as a few 32-bit words.
//!
//! The first word says which columns have a value at all, the second how each
//! of them is written. The narrowest form that holds a column is taken, so
//! equal rows always give equal words, and comparing words compares trips.

use gtfs_guru_model::{
    ContinuousPickupDropOff, GtfsTime, PickupDropOffType, StopTime, StringId, Timepoint,
};

/// No value. Ids are far fewer than this, and times, which have at most three
/// digits for the hour, never differ by as much. One second before the start
/// of a trip is `u32::MAX`, so that would not do.
const ABSENT: u32 = 1 << 31;
const ABSENT_HALF: u32 = 0xffff;
const ABSENT_DISTANCE: u64 = u64::MAX;

const STOP: u32 = 0;
const SEQUENCE: u32 = 1;
const ARRIVAL: u32 = 2;
const DEPARTURE: u32 = 3;
const KINDS: u32 = 4;
const HEADSIGN: u32 = 5;
const WHOLE_DISTANCE: u32 = 6;
/// The columns from here on are only there in feeds with on-demand services.
const LOCATION_GROUP: u32 = 7;
const LOCATION: u32 = 8;
const PICKUP_RULE: u32 = 9;
const DROP_OFF_RULE: u32 = 10;
const WINDOW_START: u32 = 11;
const WINDOW_END: u32 = 12;
const DIRECTION_NAME: u32 = 13;
/// Two words per row, after all others.
const EXACT_DISTANCE: u32 = 14;
/// Departures are the arrivals and not written.
const NO_DWELL: u32 = 15;

/// One word: every row has this value.
const SAME: u32 = 0;
/// One word: the value of the first row, then one more in every row.
const RISING: u32 = 1;
const HALVES: u32 = 2;
const WORDS: u32 = 3;

/// Appends the words for `rows`, with arrivals and departures counted from
/// `start`.
pub(super) fn encode(rows: &[StopTime], start: i32, words: &mut Vec<u32>) {
    let mut writer = Writer {
        rows,
        header: words.len(),
        words,
    };
    writer.words.extend([0, 0]);
    let time =
        |time: Option<GtfsTime>| time.map(|time| time.total_seconds().wrapping_sub(start) as u32);
    let window = |time: Option<GtfsTime>| time.map(|time| time.total_seconds() as u32);
    let id = |id: Option<StringId>| id.map(|id| id.0);

    writer.column(STOP, |row| Some(row.stop_id.0));
    writer.column(SEQUENCE, |row| Some(row.stop_sequence));
    writer.column(ARRIVAL, |row| time(row.arrival_time));
    if rows
        .iter()
        .all(|row| row.arrival_time == row.departure_time)
    {
        writer.mark(NO_DWELL);
    } else {
        writer.column(DEPARTURE, |row| time(row.departure_time));
    }
    writer.column(KINDS, kinds);
    writer.column(HEADSIGN, |row| id(row.stop_headsign));
    let is_whole = |row: &StopTime| {
        row.shape_dist_traveled.is_none_or(|distance| {
            let whole = distance as u32;
            whole != ABSENT && f64::from(whole).to_bits() == distance.to_bits()
        })
    };
    let whole_distances = rows.iter().all(is_whole);
    if whole_distances {
        writer.column(WHOLE_DISTANCE, |row| {
            row.shape_dist_traveled.map(|distance| distance as u32)
        });
    }
    if rows.iter().any(has_on_demand_column) {
        writer.column(LOCATION_GROUP, |row| id(row.location_group_id));
        writer.column(LOCATION, |row| id(row.location_id));
        writer.column(PICKUP_RULE, |row| id(row.pickup_booking_rule_id));
        writer.column(DROP_OFF_RULE, |row| id(row.drop_off_booking_rule_id));
        writer.column(WINDOW_START, |row| window(row.start_pickup_drop_off_window));
        writer.column(WINDOW_END, |row| window(row.end_pickup_drop_off_window));
        writer.column(DIRECTION_NAME, |row| id(row.stop_direction_name));
    }
    if !whole_distances {
        writer.mark(EXACT_DISTANCE);
        writer.words.extend(rows.iter().flat_map(|row| {
            let distance = row
                .shape_dist_traveled
                .map_or(ABSENT_DISTANCE, f64::to_bits);
            [distance as u32, (distance >> 32) as u32]
        }));
    }
}

fn has_on_demand_column(row: &StopTime) -> bool {
    row.location_group_id.is_some()
        || row.location_id.is_some()
        || row.pickup_booking_rule_id.is_some()
        || row.drop_off_booking_rule_id.is_some()
        || row.start_pickup_drop_off_window.is_some()
        || row.end_pickup_drop_off_window.is_some()
        || row.stop_direction_name.is_some()
}

struct Writer<'a> {
    rows: &'a [StopTime],
    words: &'a mut Vec<u32>,
    header: usize,
}

impl Writer<'_> {
    fn mark(&mut self, column: u32) {
        self.words[self.header] |= 1 << column;
    }

    fn column(&mut self, column: u32, value: impl Fn(&StopTime) -> Option<u32>) {
        let first = value(&self.rows[0]);
        let mut next = first;
        let (mut same, mut rising, mut halves) = (true, true, true);
        for row in self.rows {
            let value = value(row);
            same &= value == first;
            rising &= value.is_some() && value == next;
            halves &= value.is_none_or(|value| value < ABSENT_HALF);
            next = value.map(|value| value.wrapping_add(1));
        }
        let form = if same || rising {
            // Nothing is written for a column without values.
            let Some(first) = first else {
                return;
            };
            self.words.push(first);
            if same {
                SAME
            } else {
                RISING
            }
        } else if halves {
            let half = |row| value(row).unwrap_or(ABSENT_HALF);
            self.words.extend(
                self.rows
                    .chunks(2)
                    .map(|rows| half(&rows[0]) | rows.get(1).map_or(0, half) << 16),
            );
            HALVES
        } else {
            let word = |row| value(row).unwrap_or(ABSENT);
            self.words.extend(self.rows.iter().map(word));
            WORDS
        };
        self.mark(column);
        self.words[self.header + 1] |= form << (2 * column);
    }
}

/// Reads `rows.len()` rows from the row `first` on back into `rows`, which
/// have default values. `len` is the number of rows `words` were made of.
pub(super) fn decode(words: &[u32], len: usize, first: usize, start: i32, rows: &mut [StopTime]) {
    let mut reader = Reader {
        columns: words[0],
        forms: words[1],
        words: &words[2..],
        len,
        first,
        rows,
    };
    let time = |seconds: Option<u32>| {
        seconds.map(|seconds| GtfsTime::from_seconds((seconds as i32).wrapping_add(start)))
    };
    let window =
        |seconds: Option<u32>| seconds.map(|seconds| GtfsTime::from_seconds(seconds as i32));
    let id = |id: Option<u32>| id.map(StringId);

    // A value that happens to be `ABSENT` comes back as such a value here:
    // these two columns have no rows without one.
    reader.column(STOP, |row, stop| {
        row.stop_id = StringId(stop.unwrap_or(ABSENT))
    });
    reader.column(SEQUENCE, |row, sequence| {
        row.stop_sequence = sequence.unwrap_or(ABSENT);
    });
    if reader.has(NO_DWELL) {
        reader.column(ARRIVAL, |row, seconds| {
            row.arrival_time = time(seconds);
            row.departure_time = row.arrival_time;
        });
    } else {
        reader.column(ARRIVAL, |row, seconds| row.arrival_time = time(seconds));
        reader.column(DEPARTURE, |row, seconds| row.departure_time = time(seconds));
    }
    reader.column(KINDS, set_kinds);
    reader.column(HEADSIGN, |row, headsign| row.stop_headsign = id(headsign));
    reader.column(WHOLE_DISTANCE, |row, distance| {
        row.shape_dist_traveled = distance.map(f64::from);
    });
    if reader.columns >> LOCATION_GROUP != 0 {
        reader.column(LOCATION_GROUP, |row, group| {
            row.location_group_id = id(group)
        });
        reader.column(LOCATION, |row, location| row.location_id = id(location));
        reader.column(PICKUP_RULE, |row, rule| {
            row.pickup_booking_rule_id = id(rule)
        });
        reader.column(DROP_OFF_RULE, |row, rule| {
            row.drop_off_booking_rule_id = id(rule)
        });
        reader.column(WINDOW_START, |row, seconds| {
            row.start_pickup_drop_off_window = window(seconds);
        });
        reader.column(WINDOW_END, |row, seconds| {
            row.end_pickup_drop_off_window = window(seconds);
        });
        reader.column(DIRECTION_NAME, |row, name| {
            row.stop_direction_name = id(name)
        });
    }
    if reader.has(EXACT_DISTANCE) {
        let (pairs, _) = reader.words[2 * first..].as_chunks();
        for (row, &[low, high]) in reader.rows.iter_mut().zip(pairs) {
            let distance = u64::from(low) | u64::from(high) << 32;
            row.shape_dist_traveled =
                (distance != ABSENT_DISTANCE).then(|| f64::from_bits(distance));
        }
    }
}

struct Reader<'a, 'b> {
    columns: u32,
    forms: u32,
    words: &'a [u32],
    len: usize,
    first: usize,
    rows: &'b mut [StopTime],
}

impl Reader<'_, '_> {
    fn has(&self, column: u32) -> bool {
        self.columns >> column & 1 == 1
    }

    fn column(&mut self, column: u32, set: impl Fn(&mut StopTime, Option<u32>)) {
        if !self.has(column) {
            return;
        }
        let form = self.forms >> (2 * column) & 3;
        let count = match form {
            SAME | RISING => 1,
            HALVES => self.len.div_ceil(2),
            _ => self.len,
        };
        let (words, rest) = self.words.split_at(count);
        self.words = rest;
        let rows = (self.first..).zip(self.rows.iter_mut());
        match form {
            SAME => rows.for_each(|(_, row)| set(row, Some(words[0]))),
            RISING => rows.for_each(|(at, row)| set(row, Some(words[0].wrapping_add(at as u32)))),
            HALVES => rows.for_each(|(at, row)| {
                let half = words[at / 2] >> (at % 2 * 16) & 0xffff;
                set(row, (half != ABSENT_HALF).then_some(half));
            }),
            _ => {
                rows.for_each(|(at, row)| set(row, Some(words[at]).filter(|&word| word != ABSENT)))
            }
        }
    }
}

/// The small enumerations of a row in one number, unless it has none of them.
fn kinds(row: &StopTime) -> Option<u32> {
    const NONE: u32 = 7;
    let pickup = |kind: Option<PickupDropOffType>| kind.map_or(NONE, |kind| kind as u32);
    let continuous = |kind: Option<ContinuousPickupDropOff>| kind.map_or(NONE, |kind| kind as u32);
    let kinds = pickup(row.pickup_type)
        | pickup(row.drop_off_type) << 3
        | continuous(row.continuous_pickup) << 6
        | continuous(row.continuous_drop_off) << 9
        | row.timepoint.map_or(NONE, |timepoint| timepoint as u32) << 12;
    (kinds != 0o77777).then_some(kinds)
}

fn set_kinds(row: &mut StopTime, kinds: Option<u32>) {
    let Some(kinds) = kinds else {
        return;
    };
    let pickup = |kind: u32| {
        Some(match kind & 7 {
            0 => PickupDropOffType::Regular,
            1 => PickupDropOffType::NoPickup,
            2 => PickupDropOffType::MustPhone,
            3 => PickupDropOffType::MustCoordinateWithDriver,
            4 => PickupDropOffType::Other,
            _ => return None,
        })
    };
    let continuous = |kind: u32| {
        Some(match kind & 7 {
            0 => ContinuousPickupDropOff::Continuous,
            1 => ContinuousPickupDropOff::NoContinuous,
            2 => ContinuousPickupDropOff::MustPhone,
            3 => ContinuousPickupDropOff::MustCoordinateWithDriver,
            4 => ContinuousPickupDropOff::Other,
            _ => return None,
        })
    };
    row.pickup_type = pickup(kinds);
    row.drop_off_type = pickup(kinds >> 3);
    row.continuous_pickup = continuous(kinds >> 6);
    row.continuous_drop_off = continuous(kinds >> 9);
    row.timepoint = match kinds >> 12 & 7 {
        0 => Some(Timepoint::Approximate),
        1 => Some(Timepoint::Exact),
        2 => Some(Timepoint::Other),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trip_patterns::tests::Random;

    fn written(rows: &[StopTime], start: i32) -> Vec<u32> {
        let mut words = Vec::new();
        encode(rows, start, &mut words);
        words
    }

    fn read(words: &[u32], len: usize, first: usize, start: i32) -> Vec<StopTime> {
        let mut rows = vec![StopTime::default(); len - first];
        decode(words, len, first, start, &mut rows);
        rows
    }

    #[test]
    fn rows_come_back_from_their_words() {
        let mut random = Random::new();
        for _ in 0..3000 {
            let rows = random.rows();
            let start = random.below(100_000) as i32;
            let words = written(&rows, start);
            for first in 0..rows.len() {
                let read = read(&words, rows.len(), first, start);
                assert_eq!(format!("{read:?}"), format!("{:?}", &rows[first..]));
            }
        }
    }

    #[test]
    fn equal_words_mean_equal_rows() {
        let mut random = Random::new();
        for _ in 0..3000 {
            let rows = random.rows();
            let mut other = rows.clone();
            let index = random.below(rows.len());
            random.change(&mut other[index]);
            assert_eq!(
                written(&rows, 0) == written(&other, 0),
                format!("{rows:?}") == format!("{other:?}"),
            );
        }
    }

    #[test]
    fn a_later_start_gives_the_same_words() {
        let mut random = Random::new();
        let rows = random.rows();
        let words = written(&rows, 0);
        let later = read(&words, rows.len(), 0, 3600);
        assert_eq!(written(&later, 3600), words);
    }

    /// A timetable as most are: whole minutes, stop_sequence by one.
    #[test]
    fn common_trips_take_few_words() {
        let rows: Vec<StopTime> = (0..20)
            .map(|index| StopTime {
                stop_id: StringId(100_000 + 7 * index),
                stop_sequence: index + 1,
                arrival_time: Some(GtfsTime::from_seconds(28_800 + 60 * index as i32)),
                departure_time: Some(GtfsTime::from_seconds(28_800 + 60 * index as i32)),
                pickup_type: Some(PickupDropOffType::Regular),
                ..Default::default()
            })
            .collect();
        // The header, the stops, one for stop_sequence, half a word for
        // every time, one for the kinds.
        assert_eq!(written(&rows, 28_800).len(), 2 + 20 + 1 + 10 + 1);
    }

    #[test]
    fn values_that_look_like_none_stay() {
        let row = StopTime {
            stop_id: StringId(ABSENT),
            stop_sequence: ABSENT,
            shape_dist_traveled: Some(f64::from(ABSENT)),
            ..Default::default()
        };
        let other = StopTime {
            stop_sequence: ABSENT_HALF,
            shape_dist_traveled: Some(-0.0),
            ..Default::default()
        };
        for rows in [
            vec![row.clone()],
            vec![row.clone(), other.clone()],
            vec![other.clone(), StopTime::default()],
            vec![other, StopTime::default(), row],
        ] {
            let read = read(&written(&rows, 0), rows.len(), 0, 0);
            assert_eq!(format!("{read:?}"), format!("{rows:?}"));
        }
    }
}
