//! Reads the rows of the largest tables in one pass.
//!
//! The general code goes over a row several times: it scans the bytes,
//! normalises them, splits them into cells, checks every cell
//! ([`RowValidator::validate_row`]) and has serde parse them once more. Nearly
//! all rows of a large table get through that without a notice. Here one
//! reader per column takes such rows from the bytes of a block straight into
//! the model struct.
//!
//! The readers only know the plain forms of a value. A cell may be taken if the
//! general code would report nothing for it, `mixed_case_recommended_field`
//! aside, and would give the same value. A reader that is not sure returns
//! false, and the row is left to the general code ([`TypedRows::slow`]). Being
//! too strict costs time, being too generous changes reports, so the tests here
//! and in `csv_blocks` compare the two ways to read a table.

use std::any::Any;
use std::hash::Hasher;
use std::ops::{Range, RangeInclusive};

use compact_str::CompactString;
use gtfs_guru_model::{
    BikesAllowed, CalendarDate, CarsAllowed, ContinuousPickupDropOff, DirectionId, ExceptionType,
    GtfsDate, GtfsTime, LocationType, PickupDropOffType, Shape, Stop, StopAccess, StopTime,
    StringId, Timepoint, Trip, WheelchairAccessible, WheelchairBoarding,
};
use rustc_hash::FxHasher;

use crate::csv_scan::MAX_COLUMNS;
use crate::csv_validation::{
    is_mixed_case_violation, is_valid_timezone, is_valid_url, RowValidator,
};
use crate::StringPool;

/// Line feeds put behind a block while it is read. They end the last cell, so
/// eight bytes can be loaded from any place a cell may start.
pub(crate) const PADDING: usize = 8;

/// The rows of a block, read from `bytes`.
pub(crate) struct TypedRows<T> {
    pub(crate) bytes: Vec<u8>,
    /// Every row, but those in `slow` are only placeholders.
    pub(crate) rows: Vec<T>,
    pub(crate) slow: Vec<SlowRow>,
    /// The only thing a row that is not slow can have a notice for.
    pub(crate) mixed_case: Vec<MixedCase>,
    /// Line feeds in the block.
    pub(crate) lines: usize,
}

/// A row that is left to the general code, provided that its line turns out to
/// be a whole record.
pub(crate) struct SlowRow {
    /// Index in [`TypedRows::rows`].
    pub(crate) index: usize,
    pub(crate) line: Range<usize>,
}

/// A cell that breaks the rule on mixed case.
pub(crate) struct MixedCase {
    /// Index in [`TypedRows::rows`].
    pub(crate) index: usize,
    pub(crate) column: usize,
    pub(crate) value: Range<usize>,
}

/// Interned strings that are likely to come again, so that they need not be
/// looked up in the shared pool. A string takes the place of the one that was
/// there before it.
pub(crate) struct IdCache {
    pool: StringPool,
    ids: Vec<(CompactString, StringId)>,
}

impl IdCache {
    /// A cache for blocks of a file of `file_bytes` bytes. It takes 32 bytes
    /// per entry, at most a megabyte, and an eighth of the file if that is
    /// less.
    pub(crate) fn new(pool: &StringPool, file_bytes: u64) -> Self {
        let entries = (file_bytes / 256).clamp(256, 1 << 15).next_power_of_two();
        Self {
            pool: pool.clone(),
            ids: vec![(CompactString::const_new(""), StringId(0)); entries as usize],
        }
    }

    /// The id of a cell that is not empty, if it is readable.
    #[inline(always)]
    fn id(&mut self, cell: &[u8]) -> Option<StringId> {
        let mut hasher = FxHasher::default();
        hasher.write(cell);
        let index = hasher.finish() as usize & (self.ids.len() - 1);
        let entry = &mut self.ids[index];
        if entry.0.as_bytes() != cell {
            let text = readable(cell)?;
            *entry = (CompactString::new(text), self.pool.intern(text));
        }
        Some(entry.1)
    }
}

/// The text of a cell, unless it has something in it that the general code
/// trims, replaces or reports.
fn readable(cell: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(cell).ok()?;
    let is_plain = text.is_ascii()
        || (text.trim().len() == text.len() && !text.contains(char::REPLACEMENT_CHARACTER));
    is_plain.then_some(text)
}

const ONES: u64 = 0x0101_0101_0101_0101;
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

/// Eight bytes, the first of them lowest.
#[inline(always)]
fn load(text: &[u8], at: usize) -> u64 {
    let bytes = text[at..]
        .first_chunk()
        .expect("there is padding behind the last cell");
    u64::from_le_bytes(*bytes)
}

/// Sets the high bit of the first byte that equals `byte`. Those of the bytes
/// after it mean nothing.
#[inline(always)]
fn mark_equal(word: u64, byte: u8) -> u64 {
    let difference = word ^ (ONES * u64::from(byte));
    difference.wrapping_sub(ONES) & !difference & HIGH_BITS
}

/// Sets the high bit of the first byte below `limit`, which is at most 0x80.
/// Those of the bytes after it mean nothing.
#[inline(always)]
fn mark_below(word: u64, limit: u8) -> u64 {
    word.wrapping_sub(ONES * u64::from(limit)) & !word & HIGH_BITS
}

/// What the bytes of `hh:mm:ss` have to stay below after `00:00:00` has been
/// taken off.
const TIME_LIMITS: u64 = u64::from_le_bytes([10, 10, 1, 6, 10, 1, 6, 10]);

/// The most digits of a number that is read here. They fit in an `i64`, which
/// is how serde sees a number without a decimal point.
const MAX_DIGITS: usize = 18;

const POWERS_OF_TEN: [f64; MAX_DIGITS + 1] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18,
];

/// Where a value goes: a field that needs one, or one that can stay empty.
trait Slot {
    type Value;
    const IS_REQUIRED: bool;
    fn set(&mut self, value: Self::Value);
}

impl<V> Slot for Option<V> {
    type Value = V;
    const IS_REQUIRED: bool = false;
    #[inline(always)]
    fn set(&mut self, value: V) {
        *self = Some(value);
    }
}

macro_rules! required_slots {
    ($($value:ty),*) => {
        $(impl Slot for $value {
            type Value = Self;
            const IS_REQUIRED: bool = true;
            #[inline(always)]
            fn set(&mut self, value: Self) {
                *self = value;
            }
        })*
    };
}
required_slots!(StringId, u32, f64, GtfsDate, ExceptionType);

/// An enum that is written as a single digit.
trait Code: Sized {
    fn from_digit(digit: u8) -> Option<Self>;
}

macro_rules! codes {
    ($($code:ident { $($digit:literal => $variant:ident),* })*) => {
        $(impl Code for $code {
            #[inline(always)]
            fn from_digit(digit: u8) -> Option<Self> {
                match digit {
                    $($digit => Some(Self::$variant),)*
                    _ => None,
                }
            }
        })*
    };
}

codes! {
    BikesAllowed { b'0' => NoInfo, b'1' => Allowed, b'2' => NotAllowed }
    CarsAllowed { b'0' => NoInformation, b'1' => Allowed, b'2' => NotAllowed }
    ContinuousPickupDropOff {
        b'0' => Continuous, b'1' => NoContinuous, b'2' => MustPhone, b'3' => MustCoordinateWithDriver
    }
    DirectionId { b'0' => Direction0, b'1' => Direction1 }
    ExceptionType { b'1' => Added, b'2' => Removed }
    LocationType {
        b'0' => StopOrPlatform, b'1' => Station, b'2' => EntranceOrExit, b'3' => GenericNode,
        b'4' => BoardingArea
    }
    PickupDropOffType {
        b'0' => Regular, b'1' => NoPickup, b'2' => MustPhone, b'3' => MustCoordinateWithDriver
    }
    StopAccess { b'0' => AccessibleViaPathways, b'1' => NotAccessibleViaPathways }
    Timepoint { b'0' => Approximate, b'1' => Exact }
    WheelchairAccessible { b'0' => NoInfo, b'1' => Accessible, b'2' => NotAccessible }
    WheelchairBoarding { b'0' => NoInfo, b'1' => Some, b'2' => NotPossible }
}

/// Takes the cell at the cursor into a row.
type ReadCell<R> = fn(&mut Cursor<'_>, &mut R) -> bool;

/// The place in a block up to which it has been read.
///
/// A reader takes as much of a cell as it understands and leaves the cursor
/// behind it. If that is not the end of the cell, [`Self::record`] finds
/// something else than a delimiter there.
struct Cursor<'a> {
    /// The block with its padding.
    text: &'a [u8],
    pos: usize,
    /// The cell started with a quote.
    is_quoted: bool,
    index: usize,
    column: usize,
    /// The last cell [`Self::run_id`] had to look up, with the byte that ended
    /// it, and its id.
    above: (&'a [u8], StringId),
    mixed_case: Vec<MixedCase>,
    ids: &'a mut IdCache,
}

impl<'a> Cursor<'a> {
    /// Reads a line. False if that is not possible, wherever the cursor is by
    /// then.
    #[inline(always)]
    fn record<R>(&mut self, cells: &[ReadCell<R>], row: &mut R) -> bool {
        for (column, read) in cells.iter().enumerate() {
            if column > 0 && !self.eat(b',') {
                return false;
            }
            self.column = column;
            self.is_quoted = self.eat(b'"');
            if !read(self, row) || (self.is_quoted && !self.eat(b'"')) {
                return false;
            }
        }
        self.eat_line_end()
    }

    #[inline(always)]
    fn eat(&mut self, byte: u8) -> bool {
        let is_there = self.text[self.pos] == byte;
        self.pos += usize::from(is_there);
        is_there
    }

    #[inline(always)]
    fn eat_line_end(&mut self) -> bool {
        self.pos += usize::from(self.text[self.pos..].starts_with(b"\r\n"));
        self.eat(b'\n')
    }

    /// The whole cell. `None` if it holds a control character or a quote, has
    /// spaces around it or, with `is_ascii`, a character that is not printable
    /// ASCII.
    #[inline(always)]
    fn cell(&mut self, is_ascii: bool) -> Option<&'a [u8]> {
        let mut end = self.pos;
        loop {
            let word = load(self.text, end);
            let mut stops = mark_below(word, b' ') | mark_equal(word, b'"');
            if !self.is_quoted {
                stops |= mark_equal(word, b',');
            }
            if is_ascii {
                stops |= (word | word.wrapping_add(ONES)) & HIGH_BITS;
            }
            if stops != 0 {
                end += stops.trailing_zeros() as usize / 8;
                break;
            }
            end += 8;
        }
        let is_whole = match self.text[end] {
            b'"' => self.is_quoted,
            b',' | b'\r' | b'\n' => !self.is_quoted,
            _ => false,
        };
        let cell = &self.text[self.pos..end];
        if !is_whole || cell.first() == Some(&b' ') || cell.last() == Some(&b' ') {
            return None;
        }
        self.pos = end;
        Some(cell)
    }

    #[inline(always)]
    fn text_cell(&mut self) -> Option<&'a str> {
        self.cell(false).and_then(readable)
    }

    /// An id whose rows usually follow each other.
    #[inline(always)]
    fn run_id<S: Slot<Value = StringId>>(&mut self, slot: &mut S) -> bool {
        let (above, id) = self.above;
        if !above.is_empty() && self.text[self.pos..].starts_with(above) {
            self.pos += above.len() - 1;
            slot.set(id);
            return true;
        }
        let start = self.pos;
        match self.cell(true).and_then(readable) {
            None => false,
            Some("") => !S::IS_REQUIRED,
            Some(cell) => {
                let id = self.ids.pool.intern(cell);
                self.above = (&self.text[start..=self.pos], id);
                slot.set(id);
                true
            }
        }
    }

    /// An id that comes again and again.
    #[inline(always)]
    fn id<S: Slot<Value = StringId>>(&mut self, slot: &mut S) -> bool {
        self.interned(slot, true, !S::IS_REQUIRED)
    }

    /// An id that serde needs the column for, though a cell may be empty.
    #[inline(always)]
    fn id_or_empty(&mut self, slot: &mut StringId) -> bool {
        self.interned(slot, true, true)
    }

    #[inline(always)]
    fn interned_text(&mut self, slot: &mut Option<StringId>) -> bool {
        self.interned(slot, false, true)
    }

    #[inline(always)]
    fn interned<S>(&mut self, slot: &mut S, is_ascii: bool, may_be_empty: bool) -> bool
    where
        S: Slot<Value = StringId>,
    {
        match self.cell(is_ascii) {
            None => false,
            Some(b"") => may_be_empty,
            Some(cell) => match self.ids.id(cell) {
                None => false,
                Some(id) => {
                    slot.set(id);
                    true
                }
            },
        }
    }

    fn url(&mut self, slot: &mut Option<StringId>) -> bool {
        self.checked_text(slot, is_valid_url)
    }

    fn timezone(&mut self, slot: &mut Option<StringId>) -> bool {
        self.checked_text(slot, is_valid_timezone)
    }

    fn checked_text(&mut self, slot: &mut Option<StringId>, is_valid: fn(&str) -> bool) -> bool {
        match self.text_cell() {
            Some("") => true,
            Some(cell) if is_valid(cell) => {
                *slot = self.ids.id(cell.as_bytes());
                true
            }
            _ => false,
        }
    }

    #[inline(always)]
    fn text(&mut self, slot: &mut Option<CompactString>) -> bool {
        match self.text_cell() {
            None => false,
            Some("") => true,
            Some(cell) => {
                *slot = Some(CompactString::new(cell));
                true
            }
        }
    }

    /// Text that should be in mixed case.
    #[inline(always)]
    fn name(&mut self, slot: &mut Option<CompactString>) -> bool {
        if !self.text(slot) {
            return false;
        }
        if let Some(name) = slot.as_deref().filter(|name| is_mixed_case_violation(name)) {
            self.mixed_case.push(MixedCase {
                index: self.index,
                column: self.column,
                value: self.pos - name.len()..self.pos,
            });
        }
        true
    }

    #[inline(always)]
    fn time(&mut self, slot: &mut Option<GtfsTime>) -> bool {
        // Digits become their values and colons zero. Any other byte ends up
        // above its limit, and then the sum has the high bit set.
        let digits = load(self.text, self.pos) ^ u64::from_le_bytes(*b"00:00:00");
        let too_high = digits.wrapping_add(HIGH_BITS - TIME_LIMITS) | digits;
        if too_high & HIGH_BITS == 0 {
            // Joins every byte with the one after it to a number.
            let pairs = digits
                .wrapping_mul(10)
                .wrapping_add(digits >> 8)
                .to_le_bytes();
            let [hours, minutes, seconds] = [pairs[0], pairs[3], pairs[6]].map(i32::from);
            slot.set(GtfsTime::from_seconds(
                hours * 3600 + minutes * 60 + seconds,
            ));
            self.pos += 8;
            return true;
        }
        self.odd_time(slot)
    }

    #[cold]
    fn odd_time(&mut self, slot: &mut Option<GtfsTime>) -> bool {
        match self.cell(true).and_then(readable) {
            None => false,
            Some("") => true,
            Some(cell) => {
                *slot = GtfsTime::parse(cell).ok();
                slot.is_some()
            }
        }
    }

    #[inline(always)]
    fn date(&mut self, slot: &mut GtfsDate) -> bool {
        // The parser takes nothing but eight digits.
        let cell = std::str::from_utf8(&self.text[self.pos..self.pos + 8]);
        let Some(date) = cell.ok().and_then(|cell| GtfsDate::parse(cell).ok()) else {
            return false;
        };
        *slot = date;
        self.pos += 8;
        true
    }

    #[inline(always)]
    fn code<S: Slot<Value: Code>>(&mut self, slot: &mut S) -> bool {
        if let Some(value) = Code::from_digit(self.text[self.pos]) {
            slot.set(value);
            self.pos += 1;
            return true;
        }
        !S::IS_REQUIRED
    }

    /// Appends the digits here to `number` and returns how many there are.
    #[inline(always)]
    fn digits(&mut self, number: &mut u64) -> usize {
        let start = self.pos;
        while self.text[self.pos].is_ascii_digit() {
            let digit = self.text[self.pos] - b'0';
            *number = number.wrapping_mul(10).wrapping_add(u64::from(digit));
            self.pos += 1;
        }
        self.pos - start
    }

    #[inline(always)]
    fn unsigned(&mut self, slot: &mut u32) -> bool {
        let mut number = 0;
        let digits = self.digits(&mut number);
        slot.set(number as u32);
        // Ten digits may be too much for the field.
        (1..=9).contains(&digits)
    }

    #[inline(always)]
    fn latitude<S: Slot<Value = f64>>(&mut self, slot: &mut S) -> bool {
        self.double(slot, -90.0..=90.0)
    }

    #[inline(always)]
    fn longitude<S: Slot<Value = f64>>(&mut self, slot: &mut S) -> bool {
        self.double(slot, -180.0..=180.0)
    }

    #[inline(always)]
    fn distance(&mut self, slot: &mut Option<f64>) -> bool {
        self.double(slot, 0.0..=f64::MAX)
    }

    #[inline(always)]
    fn any_double(&mut self, slot: &mut Option<f64>) -> bool {
        self.double(slot, f64::MIN..=f64::MAX)
    }

    #[inline(always)]
    fn double<S>(&mut self, slot: &mut S, range: RangeInclusive<f64>) -> bool
    where
        S: Slot<Value = f64>,
    {
        let start = self.pos;
        let is_negative = self.eat(b'-');
        let mut mantissa = 0;
        let mut digits = self.digits(&mut mantissa);
        let mut decimals = 0;
        if self.eat(b'.') {
            decimals = self.digits(&mut mantissa);
            digits += decimals;
        }
        if digits == 0 {
            return self.pos == start && !S::IS_REQUIRED;
        }
        // serde reads `-0` as an integer, so that its sign gets lost.
        if digits > MAX_DIGITS || (is_negative && mantissa == 0) {
            return false;
        }
        let value = if mantissa <= 1 << f64::MANTISSA_DIGITS {
            // Both numbers are exact, so the quotient is rounded only once.
            let value = mantissa as f64 / POWERS_OF_TEN[decimals];
            if is_negative {
                -value
            } else {
                value
            }
        } else {
            let cell = std::str::from_utf8(&self.text[start..self.pos]);
            cell.expect("only digits, a point and a sign")
                .parse()
                .expect("there are digits")
        };
        slot.set(value);
        range.contains(&value)
    }

    /// A field without a reader of its own, which can only stay empty.
    #[inline(always)]
    fn general<V>(&mut self, _slot: &mut Option<V>) -> bool {
        true
    }

    /// A column that is no field of the struct. The normaliser must not have to
    /// change the cell, see `Block::len` in `csv_blocks`.
    #[inline(always)]
    fn ignored(&mut self) -> bool {
        self.cell(true).is_some() || self.text_cell().is_some()
    }
}

struct Column<R> {
    name: &'static str,
    /// serde does not make a row without this column.
    is_required: bool,
    read: ReadCell<R>,
}

/// A row that can be read in one pass.
trait TypedRow: Default + 'static {
    const COLUMNS: &'static [Column<Self>];
}

const fn is_required<R, S: Slot>(_field: fn(&mut R) -> &mut S) -> bool {
    S::IS_REQUIRED
}

/// Names the reader for every field of a struct.
macro_rules! typed_row {
    ($row:ident { $($field:ident: $reader:ident),* $(,)? }) => {
        impl TypedRow for $row {
            const COLUMNS: &'static [Column<Self>] = &[$(Column {
                name: stringify!($field),
                is_required: is_required(|row: &mut Self| &mut row.$field),
                read: |cursor, row| cursor.$reader(&mut row.$field),
            }),*];
        }
        // Does not compile if a field is missing.
        const _: fn($row) = |$row { $($field: _),* }| {};
    };
}

typed_row!(StopTime {
    trip_id: run_id,
    arrival_time: time,
    departure_time: time,
    stop_id: id_or_empty,
    location_group_id: id,
    location_id: id,
    stop_sequence: unsigned,
    stop_headsign: interned_text,
    pickup_type: code,
    drop_off_type: code,
    pickup_booking_rule_id: id,
    drop_off_booking_rule_id: id,
    continuous_pickup: code,
    continuous_drop_off: code,
    shape_dist_traveled: distance,
    timepoint: code,
    start_pickup_drop_off_window: time,
    end_pickup_drop_off_window: time,
    stop_direction_name: interned_text,
});

typed_row!(Shape {
    shape_id: run_id,
    shape_pt_lat: latitude,
    shape_pt_lon: longitude,
    shape_pt_sequence: unsigned,
    shape_dist_traveled: distance,
});

typed_row!(Trip {
    route_id: id,
    service_id: id,
    trip_id: run_id,
    trip_headsign: name,
    trip_short_name: name,
    direction_id: code,
    block_id: id,
    shape_id: id,
    wheelchair_accessible: code,
    bikes_allowed: code,
    cars_allowed: code,
    safe_duration_factor: any_double,
    safe_duration_offset: any_double,
    continuous_pickup: code,
    continuous_drop_off: code,
});

typed_row!(Stop {
    stop_id: run_id,
    stop_code: text,
    stop_name: name,
    tts_stop_name: text,
    stop_desc: text,
    stop_lat: latitude,
    stop_lon: longitude,
    zone_id: id,
    stop_url: url,
    location_type: code,
    parent_station: id,
    stop_timezone: timezone,
    wheelchair_boarding: code,
    level_id: id,
    platform_code: text,
    stop_access: code,
    stop_address: text,
    stop_city: text,
    stop_region: text,
    stop_postcode: text,
    stop_country: text,
    stop_phone: general,
    signposted_as: general,
    vehicle_type: general,
});

typed_row!(CalendarDate {
    service_id: id,
    date: date,
    exception_type: code,
});

/// How to read the rows of a table: one reader per column of its header.
pub(crate) struct Plan<T> {
    cells: Vec<ReadCell<T>>,
    read: fn(&Self, Vec<u8>, &mut IdCache, Vec<T>) -> Result<TypedRows<T>, Vec<u8>>,
}

impl<T: 'static> Plan<T> {
    /// `None` if the table has to be read the general way: its rows have no
    /// readers here, or its header is unusual. `names` are those in the file,
    /// for which [`validate_headers`] must have found no error.
    ///
    /// [`validate_headers`]: crate::csv_validation::validate_headers
    pub(crate) fn for_table(names: &[String], validator: &RowValidator) -> Option<Self> {
        let mut plan: Option<Self> = None;
        fill::<StopTime>(&mut plan, names, validator);
        fill::<Shape>(&mut plan, names, validator);
        fill::<Trip>(&mut plan, names, validator);
        fill::<Stop>(&mut plan, names, validator);
        fill::<CalendarDate>(&mut plan, names, validator);
        plan
    }

    /// Reads a block that starts at a record. Gives the bytes back if the
    /// general code is the better choice for all of it.
    pub(crate) fn read(
        &self,
        bytes: Vec<u8>,
        ids: &mut IdCache,
        rows: Vec<T>,
    ) -> Result<TypedRows<T>, Vec<u8>> {
        (self.read)(self, bytes, ids, rows)
    }
}

/// Sets `plan` if it is one for rows of type `R`.
fn fill<R: TypedRow>(plan: &mut dyn Any, names: &[String], validator: &RowValidator) {
    if let Some(plan) = plan.downcast_mut::<Option<Plan<R>>>() {
        *plan = plan_for(names, validator);
    }
}

fn plan_for<R: TypedRow>(names: &[String], validator: &RowValidator) -> Option<Plan<R>> {
    let is_missing =
        |column: &Column<R>| column.is_required && names.iter().all(|name| name != column.name);
    // serde gets the names trimmed, so that two of them may be the same to it.
    if names.len() > MAX_COLUMNS
        || names.iter().any(|name| name.trim() != name)
        || R::COLUMNS.iter().any(is_missing)
    {
        return None;
    }
    let cells = names.iter().enumerate().map(|(index, name)| {
        let known = R::COLUMNS.iter().find(|column| column.name == name);
        match known {
            Some(column) => Some(column.read),
            // The validator also knows names in another case, and it checks some
            // columns by name whatever the table.
            None => validator
                .is_ignored(index)
                .then_some((|cursor, _| cursor.ignored()) as ReadCell<R>),
        }
    });
    Some(Plan {
        cells: cells.collect::<Option<_>>()?,
        read: read_rows,
    })
}

fn read_rows<R: TypedRow>(
    plan: &Plan<R>,
    mut bytes: Vec<u8>,
    ids: &mut IdCache,
    mut rows: Vec<R>,
) -> Result<TypedRows<R>, Vec<u8>> {
    // The padding would make a line ending of it.
    if bytes.last() == Some(&b'\r') {
        return Err(bytes);
    }
    let len = bytes.len();
    let lines = memchr::memchr_iter(b'\n', &bytes).count();
    bytes.resize(len + PADDING, b'\n');

    // A row has a delimiter behind each of its cells, so there are not as many
    // rows as line feeds if most of the lines are blank.
    debug_assert!(rows.is_empty());
    rows.reserve_exact(lines.min(len / plan.cells.len()) + 1);
    let mut slow = Vec::new();
    let mut is_worth_it = true;
    let mut cursor = Cursor {
        text: &bytes,
        pos: 0,
        is_quoted: false,
        index: 0,
        column: 0,
        above: (b"", StringId(0)),
        mixed_case: Vec::new(),
        ids,
    };
    while cursor.pos < len && is_worth_it {
        // A blank line is no row.
        if cursor.eat_line_end() {
            continue;
        }
        let start = cursor.pos;
        let mixed_case = cursor.mixed_case.len();
        cursor.index = rows.len();
        rows.push(R::default());
        let row = rows.last_mut().expect("just pushed");
        if !cursor.record(&plan.cells, row) {
            cursor.mixed_case.truncate(mixed_case);
            let end = memchr::memchr(b'\n', &bytes[start..len]).map_or(len, |at| start + at + 1);
            cursor.pos = end;
            slow.push(SlowRow {
                index: rows.len() - 1,
                line: start..end,
            });
            // Slow rows cost more than in a block that is read the general way.
            is_worth_it = slow.len() <= 64 || slow.len() <= rows.len() / 8;
        }
    }
    let mixed_case = cursor.mixed_case;
    bytes.truncate(len);
    if !is_worth_it {
        return Err(bytes);
    }
    Ok(TypedRows {
        bytes,
        rows,
        slow,
        mixed_case,
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv_blocks::read_table;
    use crate::csv_reader::CsvTable;
    use crate::csv_validation::mixed_case_notice;
    use crate::input::read_table_in_memory;
    use crate::{
        set_notice_group_limit, set_thorough_mode_enabled, set_validation_country_code,
        NoticeContainer, ValidationNotice,
    };
    use serde::de::DeserializeOwned;
    use std::fmt::Debug;

    const BOM: &[u8] = b"\xEF\xBB\xBF";

    /// A table with the columns it cannot do without and a usual value for each.
    struct Table {
        file: &'static str,
        columns: &'static [(&'static str, &'static str)],
    }

    const STOP_TIMES: Table = Table {
        file: "stop_times.txt",
        columns: &[("trip_id", "T1"), ("stop_id", "S1"), ("stop_sequence", "1")],
    };
    const SHAPES: Table = Table {
        file: "shapes.txt",
        columns: &[
            ("shape_id", "S1"),
            ("shape_pt_lat", "47.5"),
            ("shape_pt_lon", "8.25"),
            ("shape_pt_sequence", "1"),
        ],
    };
    const TRIPS: Table = Table {
        file: "trips.txt",
        columns: &[("route_id", "R1"), ("service_id", "W"), ("trip_id", "T1")],
    };
    const STOPS: Table = Table {
        file: "stops.txt",
        // The second one keeps a line with an empty id from being blank.
        columns: &[("stop_id", "S1"), ("stop_code", "A")],
    };
    const CALENDAR_DATES: Table = Table {
        file: "calendar_dates.txt",
        columns: &[
            ("service_id", "W"),
            ("date", "20240229"),
            ("exception_type", "1"),
        ],
    };

    fn plan<T: 'static>(file: &str, header: &str) -> Option<Plan<T>> {
        let names: Vec<String> = header.split(',').map(String::from).collect();
        Plan::for_table(&names, &RowValidator::new(file, names.clone()))
    }

    /// Reads `lines` in one pass. Returns which of them were taken, after
    /// checking that the general code makes the same rows of those and has
    /// nothing else to report.
    fn taken<T>(file: &str, header: &str, lines: &[String], line_end: &str) -> Vec<bool>
    where
        T: DeserializeOwned + Debug + Send + 'static,
    {
        let lines: Vec<String> = lines
            .iter()
            .map(|line| format!("{line}{line_end}"))
            .collect();
        let text = lines.concat();
        let pool = StringPool::new();
        let plan = plan::<T>(file, header).expect("a header without surprises");
        let Ok(typed) = plan.read(
            text.clone().into_bytes(),
            &mut IdCache::new(&pool, 0),
            Vec::new(),
        ) else {
            panic!("{file}: too many slow rows for {header}");
        };
        assert_eq!(typed.bytes, text.as_bytes());
        assert_eq!(typed.rows.len(), lines.len(), "{text:?}");
        assert_eq!(typed.lines, lines.len());
        let mut is_taken = vec![true; lines.len()];
        for row in &typed.slow {
            is_taken[row.index] = false;
            assert_eq!(&typed.bytes[row.line.clone()], lines[row.index].as_bytes());
        }

        let read = |lines: String| {
            let mut notices = NoticeContainer::new();
            let data = format!("{header}{line_end}{lines}");
            let table: CsvTable<T> =
                read_table_in_memory(file, data.as_bytes(), &mut notices, &pool, |_, _| true)
                    .expect("a readable table");
            (table.rows, notices)
        };
        let (_, header_notices) = read(String::new());
        let indexes: Vec<usize> = (0..lines.len()).filter(|&index| is_taken[index]).collect();
        let (rows, notices) = read(indexes.iter().map(|&index| lines[index].as_str()).collect());
        assert_eq!(rows.len(), indexes.len(), "{file}: {header}\n{text:?}");
        for (row, &index) in rows.iter().zip(&indexes) {
            let (typed, general) = (format!("{:?}", typed.rows[index]), format!("{row:?}"));
            assert_eq!(typed, general, "{file}: {header}\n{:?}", lines[index]);
        }

        let found = typed.mixed_case.iter().map(|cell| {
            // The header is row 1.
            let row = indexes.binary_search(&cell.index).expect("a taken row") + 2;
            let field = header.split(',').nth(cell.column).unwrap();
            let value = std::str::from_utf8(&typed.bytes[cell.value.clone()]).unwrap();
            mixed_case_notice(file, field, row as u64, value)
        });
        let found: Vec<ValidationNotice> = found.collect();
        let expected: Vec<&ValidationNotice> = notices.iter().skip(header_notices.len()).collect();
        assert_eq!(
            format!("{found:#?}"),
            format!("{expected:#?}"),
            "{file}: {header}"
        );
        is_taken
    }

    /// Puts each cell into two rows between usual ones, at the start and at the
    /// end of the line. Returns which cells were taken.
    fn taken_cells<T>(table: &Table, column: &str, cells: &[String]) -> Vec<bool>
    where
        T: DeserializeOwned + Debug + Send + 'static,
    {
        let is_other = |(name, _): &&(&str, &str)| *name != column;
        let others: Vec<_> = table.columns.iter().filter(is_other).collect();
        let names: String = others.iter().map(|(name, _)| format!(",{name}")).collect();
        let values: String = others
            .iter()
            .map(|(_, value)| format!(",{value}"))
            .collect();
        let usual = table.columns.iter().find(|(name, _)| *name == column);
        let usual = usual.map_or("", |(_, value)| value);

        let mut is_taken = Vec::new();
        // No more than the slow rows that are always put up with.
        for cells in cells.chunks(32) {
            let row = |cell: &str, comes_first: bool| match comes_first {
                true => format!("{cell}{values}"),
                false => format!("{},{cell}", values.trim_start_matches(',')),
            };
            let mut results = Vec::new();
            for (comes_first, line_end) in [(true, "\n"), (false, "\n"), (false, "\r\n")] {
                let mut lines = vec![row(usual, comes_first)];
                for cell in cells {
                    lines.push(row(cell, comes_first));
                    lines.push(row(cell, comes_first));
                }
                lines.push(row(usual, comes_first));
                let header = match comes_first {
                    true => format!("{column}{names}"),
                    false => format!("{},{column}", names.trim_start_matches(',')),
                };
                let lines_taken = taken::<T>(table.file, &header, &lines, line_end);
                assert!(lines_taken[0] && lines_taken[lines.len() - 1], "{header}");
                let pairs = lines_taken[1..lines.len() - 1].chunks(2);
                results.push(pairs.map(|pair| [pair[0], pair[1]]).collect::<Vec<_>>());
            }
            for (index, cell) in cells.iter().enumerate() {
                let first = results[0][index][0];
                for result in &results {
                    assert_eq!(result[index], [first; 2], "{column} {cell:?}");
                }
                is_taken.push(first);
            }
        }
        is_taken
    }

    /// What an id may be, and what makes it a case for the general code.
    const IDS: &[&str] = &[
        "1",
        "T1",
        "a_b-9",
        "0:1",
        "trip 5",
        "12345678",
        "123456789",
        "a_much_longer_identifier_0001",
        "a_much_longer_identifier_0002",
        "\"a,b\"",
        "true",
        "1e5",
    ];
    const ODD_IDS: &[&str] = &[
        " x",
        "x ",
        " ",
        "a\tb",
        "a\u{7f}b",
        "\u{1}",
        "5\0",
        "\u{e9}1",
        "\u{a0}T1",
        "\u{feff}T1",
        "\u{fffd}",
        "a,b",
        "a\"b",
        "\"a\"\"b\"",
        " \"a\"",
        "\"a\" ",
    ];
    const TEXTS: &[&str] = &[
        "Zoo",
        "Main St",
        "\"Main St, North\"",
        "Z\u{fc}rich HB",
        "\u{5ea}\u{5dc} \u{5d0}",
        "a\u{7f}b",
        "\u{feff}x",
        "\u{1f68c}",
    ];
    const ODD_TEXTS: &[&str] = &[
        " x",
        "x ",
        " ",
        "x\u{a0}",
        "\u{2003}x",
        "x\u{3000}",
        "\u{85}x",
        "x\u{2028}",
        "a\tb",
        "\u{fffd}",
        "a,b",
        "a\"b",
        "\"a\"\"b\"",
        " \"a\"",
        "\"a\" ",
    ];
    const NAMES: &[&str] = &[
        "CENTRAL STATION",
        "central",
        "central station",
        "Central STATION",
        "HB",
        "a",
        "Z\u{dc}RICH HB",
        "z\u{fc}rich",
        "LINE 5a",
    ];
    const TIMES: &[&str] = &[
        "00:00:00",
        "8:00:00",
        "08:00:00",
        "23:59:59",
        "99:59:59",
        "100:00:00",
        "999:59:59",
    ];
    const ODD_TIMES: &[&str] = &[
        "08:60:00",
        "08:00:60",
        "08:00",
        "080:00",
        "1000:00:00",
        "-1:00:00",
        " 08:00:00",
        "08:00:00 ",
        "08.00.00",
        "08:00:000",
        "08:00:0a",
        "/8:00:00",
        ":8:00:00",
        "::::::::",
        "8:0:0",
        "12:0:00",
    ];
    const UNSIGNED: &[&str] = &["0", "1", "01", "007", "12345678", "999999999"];
    const ODD_UNSIGNED: &[&str] = &[
        "-1",
        "+1",
        "-0",
        "1.0",
        "1000000000",
        "4294967295",
        "4294967296",
        "0x10",
        "1e3",
        "1 ",
        "1a",
        "\u{661}",
    ];
    const DOUBLES: &[&str] = &[
        "0",
        "0.0",
        "1",
        "1.5",
        ".5",
        "5.",
        "0.1",
        "00.10",
        "0.30000000000000004",
        "47.376887",
        "0.12345678901234567",
        "9.007199254740993",
    ];
    /// These are out of range for a coordinate.
    const LARGE_DOUBLES: &[&str] = &[
        "9007199254740992",
        "9007199254740993",
        "9007199254740993.5",
        "123456789012345678",
        "12345678901234567.8",
    ];
    const ODD_DOUBLES: &[&str] = &[
        "-0",
        "-0.0",
        "-",
        ".",
        "-.",
        "+1.5",
        "--1",
        "1-2",
        "1.2.3",
        "1e5",
        "1E-5",
        "1.5f",
        "0x1p3",
        "1_000",
        "1,5",
        "NaN",
        "Infinity",
        "inf",
        " 1.5",
        "1.5 ",
        "\u{661}",
        "1234567890123456789",
        "0.123456789012345678",
        "-1234567890123456789",
        "18446744073709551616",
    ];
    const DATES: &[&str] = &["20240229", "19700101", "00000101", "99991231"];
    const ODD_DATES: &[&str] = &[
        "20230229",
        "20240000",
        "20241301",
        "2024022",
        "202402291",
        "2024-1-1",
        " 20240229",
        "20240229 ",
        "+2024022",
        "2024022a",
    ];
    const URLS: &[&str] = &[
        "https://example.com",
        "http://a.b/c?d=e",
        "\"https://a.b/c,d\"",
    ];
    const ODD_URLS: &[&str] = &["example.com", "http://", " https://example.com"];
    const ZONES: &[&str] = &["Europe/Berlin", "UTC"];
    const ODD_ZONES: &[&str] = &["Europe/Atlantis", "europe/berlin", "Europe/Berlin "];

    /// Random numbers that are the same each time.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % bound as u64) as usize
        }

        fn one_in(&mut self, bound: usize) -> bool {
            self.below(bound) == 0
        }

        fn pick<'a, V>(&mut self, from: &'a [V]) -> &'a V {
            &from[self.below(from.len())]
        }
    }

    /// The cells as they are, and in quotes if that does not change the value.
    fn with_quotes(cells: &[&[&str]]) -> Vec<String> {
        let mut all = Vec::new();
        for cell in cells.iter().copied().flatten() {
            all.push(cell.to_string());
            if !cell.contains([',', '"']) {
                all.push(format!("\"{cell}\""));
            }
        }
        all
    }

    fn assert_taken<T>(table: &Table, column: &str, taken: &[&[&str]], left: &[&[&str]])
    where
        T: DeserializeOwned + Debug + Send + 'static,
    {
        for (cells, expected) in [(taken, true), (left, false)] {
            let cells = with_quotes(cells);
            for (cell, is_taken) in cells.iter().zip(taken_cells::<T>(table, column, &cells)) {
                assert_eq!(is_taken, expected, "{} {column}: {cell:?}", table.file);
            }
        }
    }

    #[test]
    fn takes_the_plain_forms_of_a_value_and_leaves_the_others() {
        const EMPTY: &[&str] = &[""];
        assert_taken::<StopTime>(&STOP_TIMES, "location_id", &[EMPTY, IDS], &[ODD_IDS]);
        assert_taken::<StopTime>(&STOP_TIMES, "stop_id", &[EMPTY, IDS], &[ODD_IDS]);
        assert_taken::<StopTime>(&STOP_TIMES, "trip_id", &[IDS], &[EMPTY, ODD_IDS]);
        assert_taken::<Trip>(&TRIPS, "route_id", &[IDS], &[EMPTY, ODD_IDS]);

        let texts: [&[&str]; 3] = [EMPTY, TEXTS, NAMES];
        assert_taken::<StopTime>(&STOP_TIMES, "stop_headsign", &texts, &[ODD_TEXTS]);
        assert_taken::<Stop>(&STOPS, "stop_desc", &texts, &[ODD_TEXTS]);
        assert_taken::<Stop>(&STOPS, "stop_name", &texts, &[ODD_TEXTS]);
        assert_taken::<Stop>(&STOPS, "stop_url", &[EMPTY, URLS], &[ODD_URLS, ODD_TEXTS]);
        assert_taken::<Stop>(
            &STOPS,
            "stop_timezone",
            &[EMPTY, ZONES],
            &[ODD_ZONES, ODD_TEXTS],
        );
        // Left to the general code unless empty, and of no interest to it.
        assert_taken::<Stop>(&STOPS, "stop_phone", &[EMPTY], &[TEXTS, ODD_TEXTS]);
        assert_taken::<Stop>(&STOPS, "platform_colour", &texts, &[ODD_TEXTS]);

        assert_taken::<StopTime>(&STOP_TIMES, "arrival_time", &[EMPTY, TIMES], &[ODD_TIMES]);
        assert_taken::<CalendarDate>(&CALENDAR_DATES, "date", &[DATES], &[EMPTY, ODD_DATES]);
        assert_taken::<Shape>(
            &SHAPES,
            "shape_pt_sequence",
            &[UNSIGNED],
            &[EMPTY, ODD_UNSIGNED],
        );

        let large: [&[&str]; 2] = [LARGE_DOUBLES, ODD_DOUBLES];
        assert_taken::<Shape>(
            &SHAPES,
            "shape_dist_traveled",
            &[EMPTY, DOUBLES, LARGE_DOUBLES],
            &[&["-1", "-0.5"], ODD_DOUBLES],
        );
        assert_taken::<Trip>(
            &TRIPS,
            "safe_duration_offset",
            &[
                EMPTY,
                DOUBLES,
                LARGE_DOUBLES,
                &["-1", "-123456789.5", "-9007199254740993"],
            ],
            &[ODD_DOUBLES],
        );
        assert_taken::<Stop>(
            &STOPS,
            "stop_lat",
            &[EMPTY, DOUBLES, &["90", "-90", "90.0", "-47.376887"]],
            &[&["90.000001", "-91", "180"], large[0], large[1]],
        );
        assert_taken::<Shape>(
            &SHAPES,
            "shape_pt_lon",
            &[DOUBLES, &["90.000001", "180", "-180.0"]],
            &[EMPTY, &["180.000001", "-181"], large[0], large[1]],
        );
    }

    fn all_cells() -> Vec<String> {
        let numbers: Vec<String> = (0..=12).map(|number| number.to_string()).collect();
        let numbers: Vec<&str> = numbers.iter().map(String::as_str).collect();
        with_quotes(&[
            &[""],
            &numbers,
            IDS,
            ODD_IDS,
            TEXTS,
            ODD_TEXTS,
            NAMES,
            TIMES,
            ODD_TIMES,
            UNSIGNED,
            ODD_UNSIGNED,
            DOUBLES,
            LARGE_DOUBLES,
            ODD_DOUBLES,
            DATES,
            ODD_DATES,
            URLS,
            ODD_URLS,
            ZONES,
            ODD_ZONES,
        ])
    }

    /// Being wrong about a column is as bad as being wrong about a value, so
    /// this puts every value into every column.
    #[test]
    fn a_taken_cell_is_what_the_general_code_makes_of_it() {
        fn check<T: TypedRow + DeserializeOwned + Debug + Send>(table: &Table, cells: &[String]) {
            for column in T::COLUMNS {
                let is_taken = taken_cells::<T>(table, column.name, cells);
                assert!(is_taken.contains(&true), "{} {}", table.file, column.name);
            }
        }
        let cells = all_cells();
        check::<StopTime>(&STOP_TIMES, &cells);
        check::<Shape>(&SHAPES, &cells);
        check::<Trip>(&TRIPS, &cells);
        check::<Stop>(&STOPS, &cells);
        check::<CalendarDate>(&CALENDAR_DATES, &cells);
    }

    /// The codes are listed a second time here, so this looks for missing ones.
    #[test]
    fn takes_every_digit_that_the_validator_accepts() {
        const LEFT_ANYWAY: [&str; 3] = ["stop_phone", "signposted_as", "vehicle_type"];

        fn check<T: TypedRow + DeserializeOwned + Debug + Send>(table: &Table) {
            let digits: Vec<String> = (0..10).map(|digit| digit.to_string()).collect();
            for column in T::COLUMNS {
                if LEFT_ANYWAY.contains(&column.name) {
                    continue;
                }
                let others = table
                    .columns
                    .iter()
                    .filter(|(name, _)| *name != column.name);
                let (names, values): (Vec<&str>, Vec<&str>) = others.copied().unzip();
                let names = std::iter::once(column.name).chain(names).map(String::from);
                let validator = RowValidator::new(table.file, names.collect());
                let is_taken = taken_cells::<T>(table, column.name, &digits);
                for (digit, is_taken) in digits.iter().zip(is_taken) {
                    let mut record = csv::StringRecord::from(vec![digit.as_str()]);
                    record.extend(&values);
                    let is_accepted = validator.validate_row(&record, 2).is_empty();
                    assert_eq!(is_taken, is_accepted, "{} {digit}", column.name);
                }
            }
        }
        check::<StopTime>(&STOP_TIMES);
        check::<Shape>(&SHAPES);
        check::<Trip>(&TRIPS);
        check::<Stop>(&STOPS);
        check::<CalendarDate>(&CALENDAR_DATES);
    }

    #[test]
    fn takes_a_time_exactly_if_the_parser_does() {
        let mut cells = Vec::new();
        for time in ["12:34:56", "00:00:00", "99:59:59"] {
            for at in 0..time.len() {
                let bytes = (0..=127).filter(|byte| !b"\n\r\",".contains(byte));
                cells.extend(bytes.map(|byte| {
                    let mut cell = time.as_bytes().to_vec();
                    cell[at] = byte;
                    String::from_utf8(cell).unwrap()
                }));
            }
        }
        let is_taken = taken_cells::<StopTime>(&STOP_TIMES, "departure_time", &cells);
        for (cell, is_taken) in cells.iter().zip(is_taken) {
            let is_time = GtfsTime::parse(cell).is_ok() && cell.trim() == cell;
            assert_eq!(is_taken, is_time, "{cell:?}");
        }
    }

    /// Numbers that lie anywhere between two doubles have to be rounded the way
    /// the general code does it.
    #[test]
    fn rounds_a_number_like_the_general_code() {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
        let mut cells = Vec::new();
        for _ in 0..3000 {
            let mut cell = String::new();
            if dice.one_in(4) {
                cell.push('-');
            }
            for _ in 0..dice.below(10) {
                cell.push(*dice.pick(&['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']));
            }
            if !dice.one_in(8) {
                cell.push('.');
                for _ in 0..dice.below(12) {
                    cell.push(*dice.pick(&['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']));
                }
            }
            cells.push(cell);
        }
        let is_taken = taken_cells::<Trip>(&TRIPS, "safe_duration_factor", &cells);
        let count = is_taken.iter().filter(|&&is_taken| is_taken).count();
        assert!(count > 2500, "only {count} were taken");
    }

    /// The columns of a random table with the cells that are taken there and
    /// those that are not.
    type RandomColumns = [(String, Vec<String>, Vec<String>)];

    /// Returns a header row and the lines behind it.
    fn random_table(columns: &RandomColumns, dice: &mut Dice) -> (Vec<u8>, Vec<u8>) {
        const ODD_LINES: [&[u8]; 14] = [
            b"",
            b"  ",
            b"x",
            b",,,",
            b"x,\"a\nb\"",
            b"x,\"\n\",\"\"",
            b"\xEF\xBB\xBF",
            b"\xEF\xBB\xBFx,y",
            b"x,\xff,\xe2\x82",
            b"x\r",
            // Nothing behind these is read.
            b"x\ry",
            b"\r\"x",
            b"\"x\"y",
            b"\"",
        ];
        let line_end: &[u8] = if dice.one_in(3) { b"\r\n" } else { b"\n" };
        // One in so many cells or lines is odd. Some tables have none.
        let odd_cells = *dice.pick(&[3, 30, 300, usize::MAX]);
        let odd_lines = *dice.pick(&[20, 200, usize::MAX, usize::MAX]);

        let mut header = Vec::new();
        match dice.below(16) {
            0 => header.extend_from_slice(BOM),
            1 => header.extend_from_slice(b"\n\r\n"),
            _ => {}
        }
        for (index, (name, ..)) in columns.iter().enumerate() {
            if index > 0 {
                header.push(b',');
            }
            let name = match dice.below(200) {
                0 => name.to_uppercase(),
                1 => format!("\" {name}\""),
                2..6 => format!(" {name} "),
                6..20 => format!("\"{name}\""),
                _ => name.clone(),
            };
            header.extend_from_slice(name.as_bytes());
        }
        header.extend_from_slice(line_end);

        let mut lines = Vec::new();
        let mut row: Vec<&String> = columns
            .iter()
            .map(|(_, taken, _)| dice.pick(taken))
            .collect();
        for _ in 0..dice.below(150) {
            if dice.one_in(odd_lines) {
                lines.extend_from_slice(dice.pick::<&[u8]>(&ODD_LINES));
            } else {
                for (index, (_, taken, left)) in columns.iter().enumerate() {
                    // Values often come several times in a row.
                    if dice.one_in(odd_cells) && !left.is_empty() {
                        row[index] = dice.pick(left);
                    } else if dice.one_in(2) || left.contains(row[index]) {
                        row[index] = dice.pick(taken);
                    }
                    if index > 0 {
                        lines.push(b',');
                    }
                    lines.extend_from_slice(row[index].as_bytes());
                }
            }
            lines.extend_from_slice(line_end);
        }
        if dice.one_in(4) {
            lines.truncate(lines.len().saturating_sub(line_end.len()));
        }
        (header, lines)
    }

    /// Reads random tables in blocks of several sizes and in memory.
    #[test]
    fn a_table_is_the_same_whichever_way_it_is_read() {
        /// Everything a table and its notices can differ in.
        fn describe<T: Debug>(table: &CsvTable<T>, notices: &NoticeContainer) -> String {
            let stored: Vec<_> = notices.iter().collect();
            let (rows, numbers) = (&table.rows, &table.row_numbers);
            let counts = notices.group_counts();
            format!(
                "{:?}\n{rows:?}\n{numbers:?}\n{stored:#?}\n{counts:?}",
                table.headers
            )
        }

        fn check<T: TypedRow + DeserializeOwned + Debug + Send>(table: &Table) {
            let cells = all_cells();
            let names = T::COLUMNS
                .iter()
                .map(|column| column.name)
                .chain(["note", "memo"]);
            let columns: Vec<_> = names
                .map(|name| {
                    let is_taken = taken_cells::<T>(table, name, &cells);
                    let (taken, left): (Vec<_>, Vec<_>) = cells
                        .iter()
                        .cloned()
                        .zip(is_taken)
                        .partition(|(_, is_taken)| *is_taken);
                    let cells =
                        |cells: Vec<(String, bool)>| cells.into_iter().map(|(cell, _)| cell);
                    (
                        name.to_string(),
                        cells(taken).collect(),
                        cells(left).collect(),
                    )
                })
                .collect::<Vec<(String, Vec<String>, Vec<String>)>>();

            let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
            let (mut taken, mut slow) = (0, 0);
            for case in 0..200 {
                // A table needs some of its columns, in any order.
                let is_required =
                    |name: &str| table.columns.iter().any(|(needed, _)| *needed == name);
                let mut chosen = columns.clone();
                chosen.retain(|(name, ..)| is_required(name) || dice.one_in(3));
                for index in 1..chosen.len() {
                    chosen.swap(index, dice.below(index + 1));
                }
                let (header, lines) = random_table(&chosen, &mut dice);
                let data = [header, lines.clone()].concat();

                let _limit = set_notice_group_limit(*dice.pick(&[None, Some(0), Some(1), Some(3)]));
                let _thorough = set_thorough_mode_enabled(dice.one_in(3));
                let country = dice.one_in(5).then(|| "US".to_string());
                let _country = set_validation_country_code(country);
                let keep_errors = dice.one_in(2);
                let pool = StringPool::new();

                let mut notices = NoticeContainer::new();
                let general: CsvTable<T> =
                    read_table_in_memory(table.file, &data, &mut notices, &pool, |_, _| {
                        keep_errors
                    })
                    .expect("a readable table");
                let expected = describe(&general, &notices);
                for block_bytes in [1 + dice.below(40), 100 + dice.below(1000), 1 << 16] {
                    let mut notices = NoticeContainer::new();
                    let in_blocks: CsvTable<T> = read_table::<T, CsvTable<T>, _>(
                        table.file,
                        block_bytes,
                        &mut notices,
                        &pool,
                        |_, _| keep_errors,
                        |blocks| {
                            blocks
                                .pump(data.as_slice(), data.len() as u64)
                                .expect("slice read");
                            Ok(true)
                        },
                    )
                    .expect("a readable table")
                    .expect("a table that is there");
                    let actual = describe(&in_blocks, &notices);
                    let mut lines = actual.lines().zip(expected.lines());
                    assert!(
                        actual == expected,
                        "{} {case} in blocks of {block_bytes} bytes: {:?}\n{:?}",
                        table.file,
                        lines.find(|(actual, expected)| actual != expected),
                        String::from_utf8_lossy(&data)
                    );
                }

                let names: Vec<&str> = chosen.iter().map(|(name, ..)| name.as_str()).collect();
                let plan = plan::<T>(table.file, &names.join(",")).expect("the usual names");
                if let Ok(rows) = plan.read(lines, &mut IdCache::new(&pool, 0), Vec::new()) {
                    taken += rows.rows.len() - rows.slow.len();
                    slow += rows.slow.len();
                }
            }
            // Else this test would compare the general code with itself.
            assert!(
                taken > 3000 && slow > 300,
                "{}: {taken} rows, {slow} slow",
                table.file
            );
        }
        check::<StopTime>(&STOP_TIMES);
        check::<Shape>(&SHAPES);
        check::<Trip>(&TRIPS);
        check::<Stop>(&STOPS);
        check::<CalendarDate>(&CALENDAR_DATES);
    }

    #[test]
    fn leaves_a_table_with_an_unusual_header_to_the_general_code() {
        let columns = |count: usize| {
            let others = (1..count).map(|index| format!(",column_{index}"));
            std::iter::once("stop_id".to_string())
                .chain(others)
                .collect::<String>()
        };
        for (header, is_read) in [
            ("stop_id", true),
            ("stop_name,stop_id", true),
            ("stop_id,platform_colour", true),
            (&columns(MAX_COLUMNS), true),
            (&columns(MAX_COLUMNS + 1), false),
            // serde needs the column.
            ("stop_name", false),
            // The validator ignores case and spaces, serde only spaces. It has a
            // field for the city, which the validator does not know.
            ("stop_id,STOP_NAME", false),
            ("stop_id, stop_name", false),
            ("stop_id,stop_name\u{a0}", false),
            ("stop_id,STOP_CITY", true),
            ("stop_id, stop_city", false),
            ("stop_id,stop_city, stop_city", false),
            // Columns of other tables that are checked here as well.
            ("stop_id,route_type", false),
            ("stop_id,start_date", false),
            ("stop_id,route_url", false),
            ("stop_id,agency_name", false),
        ] {
            assert_eq!(
                plan::<Stop>("stops.txt", header).is_some(),
                is_read,
                "{header}"
            );
        }
        // No readers for these rows.
        let header = "route_id,route_type";
        assert!(plan::<gtfs_guru_model::Route>("routes.txt", header).is_none());
    }

    #[test]
    fn gives_a_block_back_if_the_general_code_is_the_better_choice() {
        let plan = plan::<Stop>("stops.txt", "stop_id,stop_code").unwrap();
        let mut ids = IdCache::new(&StringPool::new(), 0);
        let mut read = |text: String| {
            let result = plan.read(text.clone().into_bytes(), &mut ids, Vec::new());
            if let Err(bytes) = &result {
                assert_eq!(bytes, text.as_bytes());
            }
            result.is_ok()
        };
        let (row, slow_row) = ("S1,A\n", " S1,A\n");
        // The end of a line that is cut off.
        assert!(read(format!("{row}S1,A")));
        assert!(!read(format!("{row}S1,A\r")));
        // A few slow rows are all right, wherever they are.
        assert!(read(slow_row.repeat(64)));
        assert!(!read(slow_row.repeat(65)));
        assert!(read(row.repeat(456) + &slow_row.repeat(65)));
        assert!(!read(row.repeat(454) + &slow_row.repeat(65)));
    }

    #[test]
    fn needs_no_more_memory_than_the_rows_take() {
        let plan = plan::<Stop>("stops.txt", "stop_id,stop_code").unwrap();
        let mut ids = IdCache::new(&StringPool::new(), 0);
        // Blank lines are no rows, so they do not count as such beforehand.
        for (text, most) in [("S1,A\n".repeat(1000), 1001), ("\n".repeat(9000), 4501)] {
            let mut bytes = Vec::with_capacity(text.len() + PADDING);
            bytes.extend_from_slice(text.as_bytes());
            let address = bytes.as_ptr();
            let typed = plan.read(bytes, &mut ids, Vec::new()).expect("clean rows");
            assert_eq!(typed.bytes.as_ptr(), address);
            assert!(typed.rows.capacity() <= most);
        }
    }

    #[test]
    fn finds_the_first_mark_in_a_word() {
        for at in 0..8 {
            // Whatever is behind the byte must not hide it.
            for behind in [0, b' ', b',', b'\x7f', 0xFF] {
                let mut bytes = [b'-'; 8];
                bytes[at] = b',';
                bytes[at + 1..].fill(behind);
                let word = u64::from_le_bytes(bytes);
                assert_eq!(mark_equal(word, b',').trailing_zeros() as usize / 8, at);
                assert_eq!(mark_below(word, b'-').trailing_zeros() as usize / 8, at);
            }
        }
        let plain = u64::from_le_bytes(*b"-z\x7f\xff\x80-~-");
        assert_eq!((mark_equal(plain, b','), mark_below(plain, b'-')), (0, 0));
    }
}
