//! Block-parallel CSV loader for large tables.
//!
//! One producer thread does the only work that cannot be split, inflating the
//! zip member (or reading the file), and cuts the bytes into blocks after a
//! line feed. Everything else runs on the rayon pool, a batch of blocks at a
//! time:
//!
//! 1. every block is scanned ([`CsvByteScanner`]), normalised
//!    ([`Normalizer`]) and has its records counted, on the assumption that it
//!    starts at a record boundary;
//! 2. the scans are folded together in file order. A cut that landed inside a
//!    quoted value breaks the assumption for the next block, which is then
//!    appended to the one before it and rescanned from that state;
//! 3. with the number of records before each block known, blocks are parsed,
//!    deserialized and validated in parallel.
//!
//! The rows of the largest tables mostly need less. Once the header row of such
//! a table has been read, step 1 takes them from the bytes in one pass
//! ([`csv_typed`]), and only the rows that this leaves over get to step 3. A
//! block where a line is not always a row goes the long way.
//!
//! Row numbers, notices, their order, and the positions quoted in parse errors
//! are the ones a single sequential reader produces.
//!
//! [`csv_typed`]: crate::csv_typed

use std::borrow::Cow;
use std::io::{self, Read};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;

use rayon::prelude::*;
use serde::de::DeserializeOwned;

use crate::csv_reader::{
    deserialize_validate_record, map_csv_error, reserve_rows, with_worker_context, CsvParseError,
    CsvTable,
};
use crate::csv_scan::CsvByteScanner;
use crate::csv_typed::{IdCache, Plan, TypedRows, PADDING};
use crate::csv_univocity::{needs_normalization, Normalizer};
use crate::csv_validation::{mixed_case_notice, validate_headers, RowValidator, MAX_ROW_NUMBER};
use crate::validation_context::ValidationContextState;
use crate::{GtfsInputError, NoticeContainer, NoticeSeverity, StringPool, ValidationNotice};

/// Size of the blocks handed to the pool, large enough to amortise the
/// per-block setup and small enough to keep every core busy. Test builds with
/// `gtfs_small_blocks` cut a table every few rows.
pub(crate) const BLOCK_BYTES: usize = if cfg!(gtfs_small_blocks) {
    300
} else {
    1 << 20
};

/// How far a table may grow in one step, see [`reserve_rows`].
const MAX_GROWTH: f64 = 4.0;

const BOM: &[u8] = b"\xEF\xBB\xBF";

struct RawBlock {
    bytes: Vec<u8>,
    /// The input ended with this block.
    last: bool,
    /// Declared size of the whole file, to size the table.
    file_bytes: u64,
}

impl RawBlock {
    /// Cuts the block behind its first line that is not blank, which is the
    /// header row if this is the first block, and returns what follows.
    fn split_header(&mut self) -> Option<Self> {
        let is_content = |byte: &u8| !matches!(byte, b'\r' | b'\n');
        let start = self.bytes.iter().position(is_content)?;
        let end = start + memchr::memchr(b'\n', &self.bytes[start..])? + 1;
        if end == self.bytes.len() {
            return None;
        }
        // The larger part keeps the memory reserved for the block.
        let header = self.bytes.drain(..end).collect();
        Some(Self {
            bytes: std::mem::replace(&mut self.bytes, header),
            last: std::mem::take(&mut self.last),
            file_bytes: self.file_bytes,
        })
    }
}

/// The producer's end: cuts a reader into blocks and sends them.
pub(crate) struct BlockSender {
    tx: SyncSender<RawBlock>,
    block_bytes: usize,
}

impl BlockSender {
    /// Keep a sliding history across line boundaries. Only complete lines
    /// go to the workers. CRC and byte limits apply to all bytes exactly once.
    pub(crate) fn pump_deflated<R: Read>(
        self,
        deflated: R,
        checksum: u32,
        file_bytes: u64,
        mut charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::inflate::{Inflater, Step, SLACK, WINDOW};
        let mut inflater = Inflater::new(deflated);
        let mut hasher = crc32fast::Hasher::new();
        let mut buffer = vec![0; WINDOW + self.block_bytes + SLACK];
        let (mut start, mut at) = (0, 0);
        loop {
            let limit = at + self.block_bytes;
            if buffer.len() < limit + SLACK {
                buffer.resize(limit + SLACK, 0);
            }
            let (step, end) = inflater.run(&mut buffer, at, limit)?;
            charge((end - at) as u64)?;
            hasher.update(&buffer[at..end]);
            let cut = if step == Step::Done {
                if hasher.finalize() != checksum {
                    return Err(io::Error::other("Invalid checksum"));
                }
                let _ = self.tx.send(RawBlock {
                    bytes: buffer[start..end].to_vec(),
                    last: true,
                    file_bytes,
                });
                return Ok(());
            } else if let Some(cut) = memchr::memrchr(b'\n', &buffer[at..end]) {
                at + cut + 1
            } else {
                at = end;
                continue;
            };
            let mut bytes = Vec::with_capacity(cut - start + PADDING);
            bytes.extend_from_slice(&buffer[start..cut]);
            if self
                .tx
                .send(RawBlock {
                    bytes,
                    last: false,
                    file_bytes,
                })
                .is_err()
            {
                return Ok(());
            }
            let discard = cut.min(end.saturating_sub(WINDOW));
            buffer.copy_within(discard..end, 0);
            start = cut - discard;
            at = end - discard;
        }
    }

    /// Reads `reader` to its end. `file_bytes` is only a hint. Stops early,
    /// without an error, when the consumer has gone away.
    pub(crate) fn pump<R: Read>(self, mut reader: R, file_bytes: u64) -> io::Result<()> {
        let mut block: Vec<u8> = Vec::new();
        loop {
            block.reserve_exact(self.block_bytes + PADDING);
            let searched = block.len();
            let read = (&mut reader)
                .take(self.block_bytes as u64)
                .read_to_end(&mut block)?;
            if read < self.block_bytes {
                let _ = self.tx.send(RawBlock {
                    bytes: block,
                    last: true,
                    file_bytes,
                });
                return Ok(());
            }
            // Only the new bytes can hold a line feed: what was carried over
            // is the tail after the previous one.
            let Some(cut) = memchr::memrchr(b'\n', &block[searched..]) else {
                continue;
            };
            let tail = block.split_off(searched + cut + 1);
            let full = RawBlock {
                bytes: std::mem::replace(&mut block, tail),
                last: false,
                file_bytes,
            };
            if self.tx.send(full).is_err() {
                return Ok(());
            }
        }
    }
}

/// The csv crate drops a BOM at the start of its input, but one in the middle
/// of the file is data. A blank line in front of a block hides it.
fn bom_guard(at_file_start: bool) -> &'static [u8] {
    if at_file_start {
        b""
    } else {
        b"\n"
    }
}

/// Counts the records the csv crate will find, and tracks whether the bytes
/// seen so far end between two records.
struct RecordCounter {
    core: csv_core::Reader,
    records: u64,
    inside_record: bool,
}

impl RecordCounter {
    fn new(at_file_start: bool) -> Self {
        let mut counter = Self {
            // Not `Reader::default()`, whose state table is left empty.
            core: csv_core::ReaderBuilder::new().build(),
            records: 0,
            inside_record: false,
        };
        counter.push(bom_guard(at_file_start));
        counter
    }

    fn push(&mut self, mut input: &[u8]) {
        // The field contents are not needed, only where records end.
        let mut fields = [0u8; 4096];
        let mut ends = [0usize; 128];
        while !input.is_empty() {
            let (result, read, written, ended) =
                self.core.read_record(input, &mut fields, &mut ends);
            input = &input[read..];
            match result {
                csv_core::ReadRecordResult::Record => {
                    self.records += 1;
                    self.inside_record = false;
                }
                _ => self.inside_record |= written > 0 || ended > 0,
            }
        }
    }
}

/// Records in text without quotes or stray carriage returns: its non-empty
/// lines, as the csv crate skips empty ones.
fn count_plain_records(text: &[u8]) -> u64 {
    let mut records = 0;
    let mut start = 0;
    for end in memchr::memchr_iter(b'\n', text) {
        let line = &text[start..end];
        records += u64::from(!line.is_empty() && line != b"\r");
        start = end + 1;
    }
    records
}

/// The bytes with invalid UTF-8 replaced, or `None` if there is none. A block
/// is decoded before the csv crate counts its bytes, so that the positions in
/// messages are those of a table decoded in one piece. No character reaches
/// into the next block, as a block ends with a line feed.
fn replace_invalid_utf8(bytes: &[u8]) -> Option<Vec<u8>> {
    match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(_) => None,
        Cow::Owned(text) => Some(text.into_bytes()),
    }
}

struct Block<T> {
    /// The bytes as read, kept only when `text` differs from them.
    raw: Option<Vec<u8>>,
    /// The normalised and decoded bytes the csv crate gets.
    text: Vec<u8>,
    /// The rows, if they were read in one pass. `text` then holds the lines of
    /// the slow ones only.
    typed: Option<TypedRows<T>>,
    raw_len: u64,
    last: bool,
    scanner: CsvByteScanner,
    /// Unset while the scan has not needed them; see [`Block::append`].
    normalizer: Option<Normalizer>,
    counter: RecordCounter,
}

impl<T: 'static> Block<T> {
    /// Reads a block behind the header row in one pass, if its rows allow it.
    fn read(plan: &Plan<T>, raw: Vec<u8>, last: bool, ids: &mut IdCache, rows: Vec<T>) -> Self {
        let typed = match plan.read(raw, ids, rows) {
            Ok(typed) => typed,
            Err(raw) => return Self::scan(raw, last, false, false),
        };
        let mut lines = Vec::new();
        for row in &typed.slow {
            lines.extend_from_slice(&typed.bytes[row.line.clone()]);
        }
        let slow = Self::scan(lines, false, false, false);
        // Each slow line was taken for a row. They are if they hold as many
        // records: a line that ends inside a quoted value would share its
        // record with the next one.
        let slow_rows = typed.slow.len() as u64;
        if slow.counter.records != slow_rows
            || !slow.scanner.is_at_line_start()
            || !slow.scanner.line_endings_are_clean()
        {
            return Self::scan(typed.bytes, last, false, false);
        }

        let rows = typed.rows.len() as u64;
        // To the scanner, a line of spaces is no record.
        let records = rows - slow_rows + slow.scanner.records();
        Self {
            raw_len: typed.bytes.len() as u64,
            last,
            scanner: CsvByteScanner::clean(&typed.bytes, typed.lines as u64, records),
            counter: RecordCounter {
                records: rows,
                ..slow.counter
            },
            typed: Some(typed),
            ..slow
        }
    }

    /// `at_file_start` strips a BOM; `in_header` means no record has been seen
    /// before this block, so the scanner has to expect the header row.
    fn scan(mut raw: Vec<u8>, last: bool, at_file_start: bool, in_header: bool) -> Self {
        let raw_len = raw.len() as u64;
        let mut scanner = if at_file_start {
            CsvByteScanner::new()
        } else {
            CsvByteScanner::resume(in_header)
        };
        scanner.push(&raw);
        if at_file_start && raw.starts_with(BOM) {
            raw.drain(..BOM.len());
        }

        let mut changed = None;
        let mut normalizer = None;
        if needs_normalization(&raw) {
            let mut text = Vec::with_capacity(raw.len());
            let normalizer = normalizer.insert(Normalizer::new());
            normalizer.push(&raw, &mut text);
            if last {
                normalizer.finish(&mut text);
            }
            changed = Some(text);
        }
        let decoded = replace_invalid_utf8(changed.as_deref().unwrap_or(&raw));
        let (raw, mut text) = match decoded.or(changed) {
            Some(text) => (Some(raw), text),
            None => (None, raw),
        };

        let mut counter = RecordCounter::new(at_file_start);
        // Match skip_utf8_bom in the in-memory reader. After normalization
        // a second mark is outside the byte offsets reported by csv.
        if at_file_start && text.starts_with(BOM) {
            text.drain(..BOM.len());
        }
        let plain = scanner.line_endings_are_clean()
            && memchr::memchr(b'"', &text).is_none()
            && !text.starts_with(BOM);
        if plain {
            counter.records = count_plain_records(&text);
        } else {
            counter.push(&text);
        }

        Self {
            raw,
            text,
            typed: None,
            raw_len,
            last,
            scanner,
            normalizer,
            counter,
        }
    }

    fn into_raw(self) -> Vec<u8> {
        match self.typed {
            Some(typed) => typed.bytes,
            None => self.raw.unwrap_or(self.text),
        }
    }

    /// Length of the block in the normalised file, which is the same as in the
    /// file for a row that is not slow.
    fn len(&self) -> u64 {
        let unchanged = self.typed.as_ref().map_or(0, |typed| {
            let slow = typed.slow.iter().map(|row| row.line.len());
            typed.bytes.len() - slow.sum::<usize>()
        });
        (unchanged + self.text.len()) as u64
    }

    /// What follows the first terminator byte of the last record. Only line
    /// endings are left there, and those are in the normalised file as well.
    fn blank_tail(&self) -> Option<&[u8]> {
        let bytes = match &self.typed {
            Some(typed) => &typed.bytes,
            None => &self.text,
        };
        let content = bytes
            .iter()
            .rposition(|&byte| byte != b'\n' && byte != b'\r')?;
        bytes.get(content + 2..)
    }

    /// Continues this block, whose end fell inside a record, with the bytes
    /// that follow it.
    fn append(&mut self, raw: &[u8], last: bool) {
        let normalizer = self.normalizer.get_or_insert_with(|| {
            // Skipped because it would not have changed the text, but its
            // state at the end of that text is needed now.
            let mut normalizer = Normalizer::new();
            normalizer.push(&self.text, &mut Vec::with_capacity(self.text.len()));
            normalizer
        });
        self.scanner.push(raw);
        let mut text = Vec::with_capacity(raw.len());
        normalizer.push(raw, &mut text);
        if last {
            normalizer.finish(&mut text);
        }
        let text = replace_invalid_utf8(&text).unwrap_or(text);
        self.counter.push(&text);
        self.text.extend_from_slice(&text);
        self.raw = None;
        self.raw_len += raw.len() as u64;
        self.last = last;
    }
}

/// Reader position in the normalised file, as `csv::Position` counts it.
#[derive(Clone, Copy)]
struct FilePosition {
    byte: u64,
    line: u64,
    record: u64,
}

/// A run of whole records with its place in the file.
struct ParseJob<T> {
    text: Vec<u8>,
    /// See [`Block::typed`].
    typed: Option<TypedRows<T>>,
    /// Where the records start in `text` (past the header row).
    offset: usize,
    base: FilePosition,
    /// The csv crate dates a record from the end of the one before it, which
    /// may be a line feed or some blank lines ahead of `base`.
    previous_end: FilePosition,
}

struct ParsedBlock<T> {
    rows: Vec<T>,
    row_numbers: Vec<u64>,
    // Reported after all row notices, and only if the whole scan succeeds.
    errors: NoticeContainer,
    notices: NoticeContainer,
    last_notice: u64,
    cutoff: u64,
}

impl<T> ParsedBlock<T> {
    fn new(cutoff: u64) -> Self {
        Self {
            rows: Vec::new(),
            row_numbers: Vec::new(),
            errors: NoticeContainer::new(),
            notices: NoticeContainer::new(),
            last_notice: 0,
            cutoff,
        }
    }

    fn push_notice(&mut self, row_number: u64, notice: ValidationNotice) {
        if row_number <= self.cutoff {
            self.last_notice = row_number;
            self.notices.push(notice);
        }
    }
}

/// What the header row determines.
struct Header<T> {
    names: Vec<String>,
    /// Trimmed names, the map serde deserializes with.
    record: csv::StringRecord,
    validator: RowValidator,
    has_errors: bool,
    /// How to read the rows in one pass, if that is possible.
    plan: Option<Plan<T>>,
}

impl<T: 'static> Header<T> {
    fn new(file_name: &str, fields: &csv::ByteRecord, notices: &mut NoticeContainer) -> Self {
        // Header checks and the row validator see the names untrimmed.
        let untrimmed: Vec<String> = fields
            .iter()
            .map(|field| String::from_utf8_lossy(field).into_owned())
            .collect();
        let mut header_notices = NoticeContainer::new();
        validate_headers(file_name, &untrimmed, &mut header_notices);
        let has_errors = header_notices
            .iter()
            .any(|notice| notice.severity == NoticeSeverity::Error);
        // The totals, as the notice itself may not have been stored.
        let is_clean = header_notices.severity_counts().0 == 0;
        notices.merge(header_notices);
        let names: Vec<String> = untrimmed
            .iter()
            .map(|name| name.trim().to_string())
            .collect();
        let mut record = csv::StringRecord::new();
        for name in &names {
            record.push_field(name);
        }
        let validator = RowValidator::new(file_name, untrimmed.clone());
        let plan = is_clean.then(|| Plan::for_table(&untrimmed, &validator));
        Self {
            names,
            record,
            validator,
            has_errors,
            plan: plan.flatten(),
        }
    }
}

fn block_reader<R: Read>(input: R) -> csv::Reader<R> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::None)
        .from_reader(input)
}

impl<T: DeserializeOwned + 'static> ParseJob<T> {
    /// `keep_error` decides, given the header names, which row errors are
    /// reported.
    fn parse(
        mut self,
        file_name: &str,
        header: &Header<T>,
        cutoff: u64,
        keep_error: impl Fn(&[String], &CsvParseError) -> bool,
    ) -> ParsedBlock<T> {
        let keep_error = |error: &CsvParseError| keep_error(&header.names, error);
        if let Some(typed) = self.typed.take() {
            match self.parse_slow_rows(typed, file_name, header, cutoff, keep_error) {
                Ok(parsed) => return parsed,
                Err(bytes) => self.text = Block::<T>::scan(bytes, true, false, false).text,
            }
        }
        let mut parsed = ParsedBlock::new(cutoff);
        let first_row = self.first_row();
        self.for_each_record(
            file_name,
            header,
            |index| first_row + index,
            |row_number, result, notices| {
                for notice in notices {
                    parsed.push_notice(row_number, notice);
                }
                match result {
                    Ok(row) => {
                        parsed.rows.push(row);
                        parsed.row_numbers.push(row_number);
                    }
                    Err(error) if keep_error(&error) => parsed.errors.push_with(
                        crate::notice::NOTICE_CODE_CSV_PARSE_ERROR,
                        NoticeSeverity::Error,
                        || ValidationNotice::from_csv_error(&error),
                    ),
                    Err(_) => {}
                }
            },
        );
        parsed
    }

    /// Row number of the first record. The header is row 1 and record 0.
    fn first_row(&self) -> u64 {
        self.base.record + 1
    }

    /// Puts the slow rows between the others. Gives the bytes of the block back
    /// if one of them has an error to report: its message quotes a position,
    /// which takes a reader that has seen all of the rows before.
    fn parse_slow_rows(
        &self,
        typed: TypedRows<T>,
        file_name: &str,
        header: &Header<T>,
        cutoff: u64,
        keep_error: impl Fn(&CsvParseError) -> bool,
    ) -> Result<ParsedBlock<T>, Vec<u8>> {
        let TypedRows {
            bytes,
            mut rows,
            slow,
            mixed_case,
            ..
        } = typed;
        let first_row = self.first_row();
        let last_row = self.base.record + rows.len() as u64;
        if last_row > MAX_ROW_NUMBER {
            return Err(bytes);
        }

        let mut parsed = ParsedBlock::new(cutoff);
        let mut unreadable = Vec::new();
        let mut has_error_to_report = false;
        let mut mixed_case = mixed_case.into_iter().peekable();
        let mut push_mixed_case = |parsed: &mut ParsedBlock<T>, before: u64| {
            while let Some(cell) =
                mixed_case.next_if(|cell| first_row + (cell.index as u64) < before)
            {
                let row_number = first_row + cell.index as u64;
                let value = String::from_utf8_lossy(&bytes[cell.value]);
                let field = &header.names[cell.column];
                let notice = || mixed_case_notice(file_name, field, row_number, &value);
                if row_number <= cutoff {
                    parsed.last_notice = row_number;
                    let severity = NoticeSeverity::Warning;
                    parsed
                        .notices
                        .push_with("mixed_case_recommended_field", severity, notice);
                }
            }
        };
        self.for_each_record(
            file_name,
            header,
            |index| first_row + slow[index as usize].index as u64,
            |row_number, result, notices| {
                push_mixed_case(&mut parsed, row_number);
                for notice in notices {
                    parsed.push_notice(row_number, notice);
                }
                match result {
                    Ok(row) => rows[(row_number - first_row) as usize] = row,
                    Err(error) => {
                        has_error_to_report |= keep_error(&error);
                        unreadable.push(row_number);
                    }
                }
            },
        );
        push_mixed_case(&mut parsed, u64::MAX);
        if has_error_to_report {
            return Err(bytes);
        }

        let is_readable = |row_number: &u64| unreadable.binary_search(row_number).is_err();
        if !unreadable.is_empty() {
            let mut row_numbers = first_row..;
            rows.retain(|_| row_numbers.next().as_ref().is_some_and(is_readable));
        }
        parsed.rows = rows;
        parsed.row_numbers = (first_row..=last_row).filter(is_readable).collect();
        Ok(parsed)
    }

    /// Reads the records of `text` with the general code. `row_number` tells
    /// the row of a record, counted from 0, and `take` gets what became of it.
    fn for_each_record(
        &self,
        file_name: &str,
        header: &Header<T>,
        row_number: impl Fn(u64) -> u64,
        mut take: impl FnMut(u64, Result<T, CsvParseError>, Vec<ValidationNotice>),
    ) {
        let text = &self.text[self.offset..];
        let guard = bom_guard(!text.starts_with(BOM));
        let shift = guard.len() as u64;
        let mut reader = block_reader(guard.chain(text));

        let mut record = csv::ByteRecord::new();
        let mut trimmed = csv::StringRecord::new();
        for index in 0.. {
            match reader.read_byte_record(&mut record) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    let error = map_csv_error(file_name, Some(&header.record), err);
                    take(row_number(index), Err(error), Vec::new());
                    break;
                }
            }
            let row_number = row_number(index);
            let (byte, line) = record
                .position()
                .map(|at| (at.byte(), at.line()))
                .unwrap_or_default();
            let mut position = csv::Position::new();
            if byte == 0 {
                position
                    .set_byte(self.previous_end.byte)
                    .set_line(self.previous_end.line);
            } else {
                position
                    .set_byte(self.base.byte + byte - shift)
                    .set_line(self.base.line + line - 1 - shift);
            }
            // `Position::record()` counts the header as 0.
            position.set_record(row_number - 1);
            record.set_position(Some(position));

            let result;
            let notices;
            (record, result, notices) = deserialize_validate_record(
                record,
                row_number,
                &header.record,
                file_name,
                &|record: &csv::StringRecord, row: u64| {
                    if header.has_errors {
                        Vec::new()
                    } else {
                        header.validator.validate_row(record, row)
                    }
                },
                &mut trimmed,
            );
            take(row_number, result, notices);
        }
    }
}

/// Collect parsed blocks in file order. Each read attempt owns its builder,
/// so a CSV error or a retry discards all provisional runs with the attempt.
pub(crate) trait TableBuilder<T>: Default {
    type Output;
    fn reserve(&mut self, _additional: usize, _bytes_read: u64, _file_bytes: u64) {}
    fn append(&mut self, rows: &mut Vec<T>, numbers: &mut Vec<u64>);
    fn finish(self, headers: Vec<String>) -> Self::Output;
    fn from_table(table: CsvTable<T>) -> Self::Output;
    #[cfg(not(target_arch = "wasm32"))]
    fn len(output: &Self::Output) -> usize;
}

impl<T> TableBuilder<T> for CsvTable<T> {
    type Output = Self;
    fn reserve(&mut self, additional: usize, bytes_read: u64, file_bytes: u64) {
        reserve_rows(
            &mut self.rows,
            additional,
            bytes_read,
            file_bytes,
            MAX_GROWTH,
        );
        reserve_rows(
            &mut self.row_numbers,
            additional,
            bytes_read,
            file_bytes,
            MAX_GROWTH,
        );
    }
    fn append(&mut self, rows: &mut Vec<T>, numbers: &mut Vec<u64>) {
        self.rows.append(rows);
        self.row_numbers.append(numbers);
    }
    fn finish(mut self, headers: Vec<String>) -> Self {
        self.headers = headers;
        self
    }
    fn from_table(table: Self) -> Self {
        table
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn len(output: &Self) -> usize {
        output.rows.len()
    }
}

/// A block can end in the middle of a trip or shape. Only the unfinished
/// run has to survive until the next block. Gaps from rejected rows also
/// start a new run, even when the id stays the same.
#[derive(Default)]
pub(crate) struct Runs<T, B> {
    builder: B,
    tail: Vec<T>,
    first: u64,
}

pub(crate) trait RunBuilder<T>: Default {
    type Packed: crate::PackedRows<Row = T>;
    fn id(row: &T) -> gtfs_guru_model::StringId;
    fn push(&mut self, rows: &[T], first: u64);
    fn complete(self) -> Self::Packed;
}

impl<T: Default + Clone, B: RunBuilder<T>> TableBuilder<T> for Runs<T, B> {
    type Output = crate::PackedTable<B::Packed>;

    fn append(&mut self, rows: &mut Vec<T>, numbers: &mut Vec<u64>) {
        debug_assert_eq!(rows.len(), numbers.len());
        let mut start = 0;
        while start < rows.len() {
            let id = B::id(&rows[start]);
            if let Some(last) = self.tail.last() {
                if B::id(last) != id || self.first + self.tail.len() as u64 != numbers[start] {
                    self.builder.push(&self.tail, self.first);
                    self.tail.clear();
                }
            }
            let mut end = start + 1;
            while end < rows.len()
                && B::id(&rows[end]) == id
                && numbers[end] == numbers[end - 1] + 1
            {
                end += 1;
            }
            if self.tail.is_empty() && end < rows.len() {
                self.builder.push(&rows[start..end], numbers[start]);
            } else {
                if self.tail.is_empty() {
                    self.first = numbers[start];
                }
                self.tail.extend_from_slice(&rows[start..end]);
            }
            start = end;
        }
    }

    fn finish(mut self, headers: Vec<String>) -> Self::Output {
        if !self.tail.is_empty() {
            self.builder.push(&self.tail, self.first);
        }
        crate::PackedTable::from_packed(headers, self.builder.complete())
    }
    fn from_table(table: CsvTable<T>) -> Self::Output {
        crate::PackedTable::pack(table)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn len(output: &Self::Output) -> usize {
        output.len()
    }
}

/// Loads a table from the blocks `produce` sends. `produce` runs on its own
/// thread and returns `Ok(false)` for a file that is not there; its errors
/// discard whatever was read before them. `keep_error` decides, given the
/// header names, which row errors are reported. A parse failure may require
/// one more call to `produce` with the same input to recover exact counts.
pub(crate) fn read_table<T, B: TableBuilder<T>, P>(
    file_name: &str,
    block_bytes: usize,
    notices: &mut NoticeContainer,
    pool: &StringPool,
    keep_error: impl Fn(&[String], &CsvParseError) -> bool + Sync,
    produce: P,
) -> Result<Option<B::Output>, GtfsInputError>
where
    T: DeserializeOwned + Send + 'static,
    P: Fn(BlockSender) -> Result<bool, GtfsInputError> + Sync,
{
    let batch_blocks = (rayon::current_num_threads() * 2).clamp(4, 32);
    let read = |cutoff| {
        let (tx, rx) = sync_channel::<RawBlock>(batch_blocks);
        let produce = &produce;
        std::thread::scope(|scope| {
            let producer = scope.spawn(move || produce(BlockSender { tx, block_bytes }));
            let mut table_notices = NoticeContainer::new();
            let result = consume::<T, B>(
                file_name,
                batch_blocks,
                rx,
                &mut table_notices,
                pool,
                &keep_error,
                cutoff,
            );
            let present = producer.join().expect("csv block producer panicked")?;
            Ok::<_, GtfsInputError>((present, result, table_notices))
        })
    };

    let (present, result, mut table_notices) = read(None)?;
    if !present {
        return Ok(None);
    }
    let table = match result {
        Ok(table) => table,
        Err(cutoff) => {
            // A lone CR can put the CSV reader arbitrarily far ahead of
            // Java. Only a later parse failure can invalidate those notices.
            // Re-read that rare case with the final cutoff instead of keeping
            // every provisional notice (or a count per row) in memory.
            let (true, Ok(table), retry_notices) = read(Some(cutoff))? else {
                return Err(GtfsInputError::Io {
                    path: file_name.into(),
                    source: io::Error::other("CSV input changed while reading"),
                });
            };
            table_notices = retry_notices;
            table
        }
    };
    notices.merge(table_notices);
    Ok(Some(table))
}

/// On failure Java omits notices after its last completed data record.
/// Return that record number if it invalidates a previous batch.
fn consume<T: DeserializeOwned + Send + 'static, B: TableBuilder<T>>(
    file_name: &str,
    batch_blocks: usize,
    rx: Receiver<RawBlock>,
    notices: &mut NoticeContainer,
    pool: &StringPool,
    keep_error: impl Fn(&[String], &CsvParseError) -> bool + Sync,
    retry_cutoff: Option<u64>,
) -> Result<B::Output, u64> {
    let ctx = ValidationContextState::capture();
    let mut table = B::default();
    let mut errors = NoticeContainer::new();
    let mut header: Option<Header<T>> = None;
    let mut header_notices = NoticeContainer::new();
    // Those not in use by a worker stay warm from block to block.
    let id_caches: Mutex<Vec<IdCache>> = Mutex::new(Vec::new());
    // A worker can hand back several MiB per block. Reuse these allocations
    // within this table only, with at most one buffer per batch position.
    let mut spare: Vec<Vec<T>> = (0..batch_blocks).map(|_| Vec::new()).collect();
    let mut last_notice = 0;
    let mut scanner = CsvByteScanner::new();
    let mut unfinished: Option<Block<T>> = None;
    let mut position = FilePosition {
        byte: 0,
        line: 1,
        record: 0,
    };
    let mut previous_end = position;
    let mut bytes_read = 0u64;

    let mut rest_of_first: Option<RawBlock> = None;
    while let Some(mut first) = rest_of_first.take().or_else(|| rx.recv().ok()) {
        if crate::is_cancelled() {
            break;
        }
        let file_bytes = first.file_bytes;
        let starts_file = bytes_read == 0 && unfinished.is_none();
        if starts_file {
            // How to read the rows is known when the header row has been read.
            rest_of_first = first.split_header();
        }
        let mut batch = vec![first];
        while rest_of_first.is_none() && batch.len() < batch_blocks {
            let Ok(block) = rx.try_recv() else { break };
            batch.push(block);
        }

        let plan = header.as_ref().and_then(|header| header.plan.as_ref());
        let reuse = plan.is_some();
        let scanned: Vec<Block<T>> = batch
            .into_par_iter()
            .zip(spare.par_iter_mut())
            .enumerate()
            .with_max_len(1)
            .map(|(index, (block, rows))| {
                let Some(plan) = plan else {
                    let at_file_start = starts_file && index == 0;
                    return Block::scan(block.bytes, block.last, at_file_start, at_file_start);
                };
                let idle = id_caches.lock().unwrap().pop();
                let mut ids = idle.unwrap_or_else(|| IdCache::new(pool, file_bytes));
                let block = Block::read(
                    plan,
                    block.bytes,
                    block.last,
                    &mut ids,
                    std::mem::take(rows),
                );
                id_caches.lock().unwrap().push(ids);
                block
            })
            .collect();

        // Fold the scans in file order and place every block in the file.
        let mut jobs: Vec<ParseJob<T>> = Vec::new();
        for next in scanned {
            let block = if let Some(mut block) = unfinished.take() {
                let last = next.last;
                block.append(&next.into_raw(), last);
                block
            } else if bytes_read > 0 && scanner.in_header() {
                // Nothing but blank lines so far: this block has the header.
                let last = next.last;
                Block::scan(next.into_raw(), last, false, true)
            } else {
                next
            };

            let already_failed = scanner.has_failed();
            let mut records = scanner.records();
            if !already_failed {
                records += block.scanner.records();
            }
            // Once Java has stopped reading, only the header and the rows it
            // got to matter. The csv crate can be behind it with those: to it,
            // a carriage return in a value ends the record, and a quote after
            // that starts one that goes on for lines.
            let is_missing_rows = |found: u64| found < records.max(1);
            let between_records = !block.counter.inside_record;
            let is_complete = if already_failed || block.scanner.has_failed() {
                between_records || !is_missing_rows(position.record + block.counter.records)
            } else {
                between_records && block.scanner.is_at_line_start()
            };
            if !is_complete && !block.last {
                unfinished = Some(block);
                continue;
            }

            let end = FilePosition {
                byte: position.byte + block.len(),
                line: position.line + block.scanner.lines(),
                record: position.record + block.counter.records,
            };
            let last_record_end = block.blank_tail().map(|tail| FilePosition {
                byte: end.byte - tail.len() as u64,
                line: end.line - memchr::memchr_iter(b'\n', tail).count() as u64,
                record: 0,
            });
            scanner.absorb(block.scanner);
            bytes_read += block.raw_len;
            if already_failed && !is_missing_rows(position.record) {
                // Only line endings are still checked.
                continue;
            }

            let mut job = ParseJob {
                text: block.text,
                typed: block.typed,
                offset: 0,
                base: position,
                previous_end,
            };
            if header.is_none() {
                let guard = bom_guard(position.byte == 0);
                let shift = guard.len() as u64;
                let mut reader = block_reader(guard.chain(job.text.as_slice()));
                let mut fields = csv::ByteRecord::new();
                if let Ok(true) = reader.read_byte_record(&mut fields) {
                    // Keep the header before row notices. An unterminated header
                    // may still hit the column limit when the scanner sees EOF.
                    let destination = if scanner.in_header() {
                        &mut header_notices
                    } else {
                        &mut *notices
                    };
                    header = Some(Header::new(file_name, &fields, destination));
                    let end = reader.position();
                    job.offset = (end.byte() - shift) as usize;
                    job.base = FilePosition {
                        byte: position.byte + end.byte() - shift,
                        line: position.line + end.line() - 1 - shift,
                        record: position.record + 1,
                    };
                    job.previous_end = job.base;
                }
            }

            position = end;
            previous_end = last_record_end.unwrap_or(previous_end);
            if header.is_some() {
                jobs.push(job);
            }
        }

        let Some(header) = &header else { continue };
        let failed = scanner.has_failed();
        let cutoff =
            retry_cutoff.unwrap_or_else(|| if failed { scanner.records() } else { u64::MAX });
        let parsed: Vec<ParsedBlock<T>> = jobs
            .into_par_iter()
            .with_max_len(1)
            .map(|job| {
                with_worker_context(pool, &ctx, || {
                    job.parse(file_name, header, cutoff, &keep_error)
                })
            })
            .collect();

        let rows: usize = parsed.iter().map(|block| block.rows.len()).sum();
        if !failed {
            table.reserve(rows, bytes_read, file_bytes);
        }
        for (mut block, spare) in parsed.into_iter().zip(&mut spare) {
            last_notice = last_notice.max(block.last_notice);
            notices.merge(block.notices);
            if failed {
                continue;
            }
            scanner
                .blanks()
                .locate_shapes(file_name, &mut block.row_numbers);
            table.append(&mut block.rows, &mut block.row_numbers);
            if reuse && block.rows.capacity() > spare.capacity() {
                block.rows.clear();
                *spare = block.rows;
            }
            errors.merge(block.errors);
        }
    }

    let completed = scanner.records();
    let scan = scanner.finish(true);
    let cutoff = if scan.parse_failed() {
        completed
    } else {
        u64::MAX
    };
    if last_notice > cutoff || retry_cutoff.is_some_and(|expected| cutoff != expected) {
        return Err(cutoff);
    }
    if bytes_read == 0 || (bytes_read == 3 && position.byte == 0) {
        notices.push_empty_table(file_name);
        return Ok(table.finish(Vec::new()));
    }
    let header = header
        .unwrap_or_else(|| Header::new(file_name, &csv::ByteRecord::new(), &mut header_notices));
    if !scan.header_failed() {
        notices.merge(header_notices);
    }
    if scan.parse_failed() {
        table = B::default();
    } else {
        notices.merge(errors);
    }
    scan.report(file_name, notices, header.has_errors);
    Ok(table.finish(header.names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv_scan::MAX_COLUMNS;
    use crate::input::read_table_in_memory;
    use crate::set_notice_group_limit;
    use gtfs_guru_model::{StopTime, Trip};
    use serde::Deserialize;
    use std::fmt::Debug;

    trait TestRow: Debug + DeserializeOwned + Send + 'static {
        const FILE: &'static str;
    }

    impl TestRow for StopTime {
        const FILE: &'static str = "stop_times.txt";
    }

    impl TestRow for Trip {
        const FILE: &'static str = "trips.txt";
    }

    impl TestRow for Row {
        const FILE: &'static str = "stop_times.txt";
    }

    /// There are no readers for these rows, so the general code gets them all.
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Row {
        trip_id: Option<String>,
        stop_sequence: Option<i32>,
        stop_headsign: Option<String>,
    }

    /// Everything a loaded table and its notices can differ in.
    fn describe<T: Debug>(table: &CsvTable<T>, notices: &NoticeContainer) -> String {
        let stored: Vec<_> = notices.iter().collect();
        format!(
            "{:?}\n{:?}\n{:?}\n{stored:#?}\n{:?}",
            table.headers,
            table.rows,
            table.row_numbers,
            notices.group_counts()
        )
    }

    fn read_in_blocks<T: TestRow>(data: &[u8], block_bytes: usize, pool: &StringPool) -> String {
        let mut notices = NoticeContainer::new();
        let table = read_table::<T, CsvTable<T>, _>(
            T::FILE,
            block_bytes,
            &mut notices,
            pool,
            |_, _| true,
            |blocks| {
                blocks.pump(data, data.len() as u64).expect("slice read");
                Ok(true)
            },
        )
        .expect("readable input")
        .expect("existing file");
        describe(&table, &notices)
    }

    /// What the reader for small tables gives.
    fn read_in_memory<T: TestRow>(data: &[u8], pool: &StringPool) -> String {
        let mut notices = NoticeContainer::new();
        let table: CsvTable<T> =
            read_table_in_memory(T::FILE, data, &mut notices, pool, |_, _| true)
                .expect("readable input");
        describe(&table, &notices)
    }

    /// How many notices of a kind are stored; the others are only counted.
    const LIMITS: [Option<usize>; 4] = [None, Some(0), Some(1), Some(3)];

    fn assert_same<T: TestRow>(data: &[u8], block_sizes: impl IntoIterator<Item = usize> + Clone) {
        for limit in LIMITS {
            assert_same_with_limit::<T>(limit, data, block_sizes.clone());
        }
    }

    fn assert_same_with_limit<T: TestRow>(
        limit: Option<usize>,
        data: &[u8],
        block_sizes: impl IntoIterator<Item = usize>,
    ) {
        let _limit = set_notice_group_limit(limit);
        // Gives a string the same id each time.
        let pool = StringPool::new();
        let expected = read_in_memory::<T>(data, &pool);
        for block_bytes in block_sizes {
            let actual = read_in_blocks::<T>(data, block_bytes, &pool);
            let difference = actual
                .lines()
                .zip(expected.lines())
                .find(|(actual, expected)| actual != expected);
            assert!(
                actual == expected,
                "blocks of {block_bytes} bytes, limit {limit:?}, input {:?}, \
                 first difference {difference:?}",
                String::from_utf8_lossy(data)
            );
        }
    }

    #[test]
    fn matches_the_in_memory_reader_wherever_the_cuts_fall() {
        let cases: &[&str] = &[
            "",
            "\u{feff}",
            "\n\n",
            "trip_id,stop_sequence\n",
            "trip_id,stop_sequence",
            "\u{feff}trip_id,stop_sequence\r\nT1,1\r\nT2,boom\r\nT3,3\r\n",
            "\u{feff}\u{feff}trip_id,stop_sequence\r\nT1,1\r\nT2,boom\r\nT3,3\r\n",
            // Blank lines before the header, between rows and at the end.
            "\n\r\n\ntrip_id,stop_sequence\n\n\nT1,x\n\r\n\nT2,y\n\n",
            // Quoted line feeds, and a quote that is never closed.
            "trip_id,stop_headsign\nT1,\"a\nb\n\nc\"\nT2,\"\n\"\nT3,x\n",
            "trip_id,stop_headsign\nT1,a\nT2,\"b\nT3,c\nT4,d\n",
            // An unescaped quote: rows before it keep their notices.
            "trip_id,stop_sequence\nT1,x\nT2,y\n\"T3\"z,1\nT4,q\r\r\nT5,w\n",
            // Carriage returns that end a record without a line feed.
            "trip_id,stop_sequence\nT1,1\rT2,x\nT3\r\"T4\nT5\" \"\nT6,y\n",
            // A BOM inside the file is data.
            "trip_id,stop_sequence\nT1,1\n\u{feff}T2,x\nT3,3\n",
            "\n\u{feff}\n",
            "trip_id\nT1\n\u{feff}\nT2\n\u{feff}\"a\nb\"\nT3\n",
            "trip_id,stop_sequence\n   \n , \nT1,1\n  ",
            "trip_id,trip_id\nT1,T1\nT2,T2\n",
        ];
        for case in cases {
            assert_same::<Row>(case.as_bytes(), 1..=case.len() + 1);
        }
        // Replacing invalid UTF-8 moves the errors in the rows behind it.
        let invalid = b"trip_id,stop_sequence\nT\xff,1\nT\xe2\x82 ,2\nT3,boom\n";
        assert_same::<Row>(invalid, 1..=invalid.len() + 1);
    }

    /// Which rows are reported when Java gives up on a table depends on the
    /// records it has completed, not on those the csv crate has. A row with a
    /// single value has a notice of its own.
    #[test]
    fn reports_the_same_rows_before_a_failure() {
        // Too wide by one value, which shows only at the end of the line.
        let wide = ",".repeat(MAX_COLUMNS);
        for before in [
            "",
            "T1\n",
            "T1\nT2\n",
            "T1\n  \nT2\n",
            "T1\rT2\nT3\n",
            "T1\r\"T2\nT3\nT4\n",
            "T1\r\"T2\nT3\nT4\nT5\nT6\n",
        ] {
            for failure in ["T8\"a\",\"a\"b", "\"T8\nT9\"x", &wide] {
                for after in ["", "\n", "\nT9\n", "\n\"T9\n"] {
                    let data = format!("trip_id,stop_sequence\n{before}{failure}{after}");
                    let block_sizes = [1, 2, 3, 5, 8, 13, 21, 34, 200, 1 << 16];
                    assert_same::<Row>(data.as_bytes(), block_sizes);
                }
            }
        }
        assert_same::<Row>(format!("{wide}\nT1\n").as_bytes(), [1, 100, 1 << 16]);
    }

    #[test]
    fn matches_the_in_memory_reader_on_generated_input() {
        const PIECES: &[&[u8]] = &[
            b"T1",
            b"7",
            b",",
            b",",
            b",",
            b"\n",
            b"\n",
            b"\n",
            b"\r\n",
            b"\r\n",
            b"\r",
            b" ",
            b"\"",
            b"\"",
            b"\"\"",
            b"\"a\nb\"",
            b"\"x, y\"",
            b"T2,1,name\n",
            b"T3,boom,\"n\"\n",
            "\u{e9}\u{1f68c}".as_bytes(),
            b"\xff",
            b"\xEF\xBB\xBF",
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        for case in 0..2000 {
            let mut data = Vec::new();
            if case % 8 != 0 {
                data.extend_from_slice(b"trip_id,stop_sequence,stop_headsign\n");
            }
            // Half of the inputs leave out the pieces that break a table.
            let pieces = if case % 2 == 0 {
                PIECES
            } else {
                &[
                    PIECES[0],
                    PIECES[1],
                    PIECES[2],
                    PIECES[5],
                    PIECES[8],
                    PIECES[11],
                    PIECES[17],
                    PIECES[18],
                    PIECES[19],
                    PIECES[20],
                    b"T4,2,\"a\nb \"\"c\"\"\"\r\n",
                ]
            };
            for _ in 0..next(60) {
                data.extend_from_slice(pieces[next(pieces.len())]);
            }
            let block_sizes = [1 + next(8), 1 + next(64), 1 << 16];
            assert_same_with_limit::<Row>(LIMITS[case / 2 % 4], &data, block_sizes);
        }
    }

    /// The header row and the plan for the rows behind it.
    fn read_header<T: TestRow>(data: &[u8]) -> Header<T> {
        let mut fields = csv::ByteRecord::new();
        let is_there = block_reader(data).read_byte_record(&mut fields);
        assert!(is_there.expect("readable input"));
        Header::new(T::FILE, &fields, &mut NoticeContainer::new())
    }

    /// Reads a table in a single block. Returns how many of its rows were left
    /// to the general code, or `None` if that got the whole block.
    fn slow_rows(data: &[u8]) -> Option<usize> {
        let mut first = RawBlock {
            bytes: data.to_vec(),
            last: true,
            file_bytes: data.len() as u64,
        };
        let rows = first.split_header().expect("rows behind the header row");
        let first = Block::<StopTime>::scan(first.bytes, false, true, true);
        let plan = read_header(&first.text).plan?;
        let mut ids = IdCache::new(&StringPool::new(), rows.file_bytes);
        let block: Block<StopTime> =
            Block::read(&plan, rows.bytes, rows.last, &mut ids, Vec::new());
        Some(block.typed?.slow.len())
    }

    /// Everything known to need care when the rows are read in one pass.
    #[test]
    fn leaves_what_is_odd_about_a_table_to_the_general_code() {
        const HEADER: &str = "trip_id,stop_id,stop_sequence,stop_headsign\n";
        const ROW: &str = "T1,S1,1,Main St\n";
        let too_wide = format!("{}\n", ",".repeat(MAX_COLUMNS));
        let of_rows = [
            // Quotes that hold the whole value, commas included.
            ("\"T1\",\"S1\",\"2\",\"Main St, North\"\n", Some(0)),
            ("T1,S1,2,\"\"\n", Some(0)),
            // Quotes in any other place.
            ("T1,S1,2,\"Main \"\"St\"\"\"\n", Some(1)),
            ("T1,S1,2,Main \"St\"\n", Some(1)),
            ("T1,S1,2, \"Main St\"\n", Some(1)),
            ("T1,S1,2,\"Main St\" \n", Some(1)),
            ("T1,S1,2,\"Main\nSt\"\n", None),
            ("T1,S1,2,\"Main St\n", None),
            ("T1,S1,2,\"Main\"St\n", None),
            // Lines without a value are skipped, unless they hold something.
            ("\n\r\n\n", Some(0)),
            ("  \n", Some(1)),
            (",,,\n", Some(1)),
            ("\"\"\n", Some(1)),
            // Rows of another length.
            ("T1,S1,2\n", Some(1)),
            ("T1,S1,2,Main St,\n", Some(1)),
            (too_wide.as_str(), None),
            // Line endings.
            ("T1,S1,2,Main St\r\n", Some(0)),
            ("T1,S1,2,Main St\r\r\n", None),
            ("T1,S1,2,Main\rSt\n", None),
            ("\r\r\n", None),
            // A byte order mark that is not at the start is part of a value.
            ("\u{feff}T2,S1,2,Main St\n", Some(1)),
            ("T1,S1,2,\u{feff}Main St\n", Some(0)),
            // Rows the general code does not read either.
            ("T1,S1,x,Main St\nT1,S1,,Main St\n", Some(2)),
        ];
        let mut cases = vec![(format!("{HEADER}{ROW}"), Some(0))];
        for (rows, slow) in of_rows {
            cases.push((format!("{HEADER}{ROW}{rows}{ROW}"), slow));
        }
        for (last_line, slow) in [
            ("T1,S1,2,Main St", Some(0)),
            ("T1,S1,2,\"Main St\"", Some(0)),
            ("T1,S1,x,Main St", None),
            ("T1,S1,2,Main St\r", None),
            ("  ", None),
            ("\r", None),
        ] {
            cases.push((format!("{HEADER}{ROW}{last_line}"), slow));
        }
        for (header, slow) in [
            // Forms of a header that change nothing.
            ("\u{feff}trip_id,stop_id,stop_sequence\r\n", Some(0)),
            ("\n\r\ntrip_id,stop_id,stop_sequence\n\n", Some(0)),
            ("\"trip_id\",\"stop_id\",\"stop_sequence\"\n", Some(0)),
            (" trip_id , stop_id,stop_sequence\n", Some(0)),
            // Names that are not known, or that the validator knows from
            // another table.
            ("trip_id,stop_id,stop_sequence,note\n", Some(0)),
            ("trip_id,stop_id,stop_sequence,route_type\n", None),
            // Names that are missing, wrong or there twice.
            ("trip_id,stop_id,note\n", None),
            ("trip_id,stop_sequence\n", None),
            ("Trip_id,stop_id,stop_sequence\n", None),
            ("trip_id,\" stop_id\",stop_sequence\n", None),
            ("trip_id,stop_id,stop_sequence,stop_id\n", None),
            ("trip_id,stop_id,stop_sequence,\n", None),
        ] {
            let columns = header.matches(',').count();
            let row = ["T1", "S1", "2", "4"][..=columns].join(",");
            cases.push((format!("{header}{row}\n{row}\n"), slow));
        }

        for (table, expected) in cases {
            assert_eq!(slow_rows(table.as_bytes()), expected, "{table:?}");
            // The message about the last row quotes its position.
            for ending in ["", "\nT1,S1,boom,x\n"] {
                let table = format!("{table}{ending}");
                // Half a line at a time, so that a block ends behind each one.
                let block_sizes = (1..table.len() + 8).step_by(7 + table.len() / 100);
                assert_same_with_limit::<StopTime>(None, table.as_bytes(), block_sizes);
            }
        }
    }

    /// A notice for every row, and a table that fails behind some of them: Java
    /// reports a row once it has read the one after it.
    #[test]
    fn reports_the_same_fast_rows_before_a_failure() {
        const HEADER: &str = "route_id,service_id,trip_id,trip_headsign\n";
        assert!(read_header::<Trip>(HEADER.as_bytes()).plan.is_some());
        for rows in 1..40 {
            let mut data = HEADER.to_string();
            for row in 0..rows {
                data.push_str(&format!("R1,W,T{row},MAIN STREET\n"));
            }
            data.push_str("R1,W,\"T\"x,MAIN STREET\nR1,W,T,MAIN STREET\n");
            assert_same::<Trip>(data.as_bytes(), [1, 100, 1 << 16]);
        }
    }

    #[test]
    fn numbers_fast_rows_up_to_the_most_a_table_may_have() {
        const ROWS: &[u8] = b"T1,S1,1\nT1,S2,2\n T1,S3,3\nT1,S4,4\n";
        let header = read_header::<StopTime>(b"trip_id,stop_id,stop_sequence\n");
        let plan = header.plan.as_ref().expect("a header without surprises");
        let pool = StringPool::new();
        let parse = |records: u64, in_one_pass: bool| {
            let mut ids = IdCache::new(&pool, 0);
            let block = match in_one_pass {
                true => Block::read(plan, ROWS.to_vec(), true, &mut ids, Vec::new()),
                false => Block::scan(ROWS.to_vec(), true, false, false),
            };
            assert_eq!(block.typed.is_some(), in_one_pass);
            let base = FilePosition {
                byte: 0,
                line: 1,
                record: records,
            };
            let job = ParseJob {
                text: block.text,
                typed: block.typed,
                offset: 0,
                base,
                previous_end: base,
            };
            let ctx = ValidationContextState::capture();
            let parsed = with_worker_context(&pool, &ctx, || {
                job.parse(StopTime::FILE, &header, u64::MAX, |_, _| true)
            });
            let table = CsvTable {
                rows: parsed.rows,
                row_numbers: parsed.row_numbers,
                ..CsvTable::default()
            };
            describe(&table, &parsed.notices)
        };
        for records in MAX_ROW_NUMBER - 5..MAX_ROW_NUMBER + 2 {
            assert_eq!(parse(records, true), parse(records, false), "{records}");
        }
    }

    #[test]
    fn lone_carriage_returns_keep_bounded_samples_and_exact_totals() {
        let header = "trip_id,stop_sequence\n";
        let rows = "A,x\rB\rC,y\n".repeat(2000);
        let mut data = format!("{header}{rows}");
        for failure in ["", "\"bad\"quote,2\n"] {
            data.push_str(failure);
            for limit in [Some(0), Some(1), Some(3)] {
                assert_same_with_limit::<Row>(limit, data.as_bytes(), [128, 4096]);
            }
        }
        let _limit = set_notice_group_limit(Some(2));
        let mut block = ParsedBlock::<Row>::new(u64::MAX);
        for row in 2..10_002 {
            block.push_notice(row, ValidationNotice::new("x", NoticeSeverity::Error, "x"));
        }
        assert_eq!(block.notices.len(), 2);
        assert_eq!(block.notices.total_len(), 10_000);
    }

    #[test]
    fn a_late_failure_replays_once_and_discards_provisional_notices() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _limit = set_notice_group_limit(Some(1));
        let header = "trip_id,stop_sequence\n";
        // More blocks than any batch. Every physical line has three CSV
        // records, each missing a column. Java sees just one.
        let rows = "A\rB\rC\n".repeat(256);
        let complete = format!("{header}{rows}");
        let broken = format!("{complete}\"bad\"quote,2\n");
        for (first, second, reads) in [
            (&complete, &complete, 1),
            (&broken, &broken, 2),
            (&broken, &complete, 2),
        ] {
            let calls = AtomicUsize::new(0);
            let mut notices = NoticeContainer::new();
            let pool = StringPool::new();
            let result = read_table::<Row, CsvTable<Row>, _>(
                Row::FILE,
                8,
                &mut notices,
                &pool,
                |_, _| true,
                |blocks| {
                    let text = if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                        first
                    } else {
                        second
                    };
                    blocks.pump(text.as_bytes(), text.len() as u64).unwrap();
                    Ok(true)
                },
            );
            assert_eq!(calls.load(Ordering::Relaxed), reads);
            if first == second {
                let table = result.unwrap().unwrap();
                assert_eq!(
                    describe(&table, &notices),
                    read_in_memory::<Row>(first.as_bytes(), &pool)
                );
            } else {
                assert!(matches!(result, Err(GtfsInputError::Io { .. })));
                assert_eq!(notices.total_len(), 0);
            }
        }
    }

    #[test]
    fn a_failed_read_discards_the_blocks_before_it() {
        struct Broken(&'static [u8]);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Err(io::Error::other("damaged"));
                }
                self.0.read(buf)
            }
        }
        let mut notices = NoticeContainer::new();
        let result = read_table::<Row, CsvTable<Row>, _>(
            Row::FILE,
            4,
            &mut notices,
            &StringPool::new(),
            |_, _| true,
            |blocks| {
                blocks
                    .pump(Broken(b"trip_id\nT1\nT2\nT3\n"), 17)
                    .map_err(|source| GtfsInputError::Io {
                        path: Row::FILE.into(),
                        source,
                    })?;
                Ok(true)
            },
        );
        assert!(matches!(result, Err(GtfsInputError::Io { .. })));
        assert!(notices.is_empty());
    }

    /// The producer waits for room in the channel, so it has to notice that
    /// nobody takes the blocks any more.
    #[test]
    fn a_cancelled_run_leaves_the_rest_of_a_file_unread() {
        let token = crate::CancellationToken::new();
        token.cancel();
        let _guard = crate::set_cancellation_token(Some(token));
        let data = [b"trip_id\n".as_slice(), &b"T1\n".repeat(10_000)].concat();
        let unread = Mutex::new(data.as_slice());
        let table = read_table::<Row, CsvTable<Row>, _>(
            "trips.txt",
            4,
            &mut NoticeContainer::new(),
            &StringPool::new(),
            |_, _| true,
            |blocks| {
                blocks
                    .pump(&mut *unread.lock().unwrap(), 0)
                    .expect("slice read");
                Ok(true)
            },
        )
        .expect("readable input")
        .expect("existing file");
        assert!(table.rows.is_empty());
        assert!(unread.into_inner().unwrap().len() > data.len() / 2);
    }

    #[test]
    fn packing_at_block_boundaries_preserves_runs_and_row_numbers() {
        use crate::trip_patterns::PatternBuilder;
        let pool = StringPool::new();
        let data = b"trip_id,stop_id,stop_sequence\nA,X,2\nA,Y,1\nA,Z,bad\nA,W,3\nB,V,1\nA,Q,4\n";
        for suffix in [b"".as_slice(), b"\"bad\"quote,2\n"] {
            let input = [data.as_slice(), suffix].concat();
            let expected = read_in_memory::<StopTime>(&input, &pool);
            for size in [1, 5, 11, 33, 1024] {
                let mut notices = NoticeContainer::new();
                let table = read_table::<StopTime, Runs<StopTime, PatternBuilder>, _>(
                    StopTime::FILE,
                    size,
                    &mut notices,
                    &pool,
                    |_, _| true,
                    |blocks| {
                        blocks.pump(input.as_slice(), input.len() as u64).unwrap();
                        Ok(true)
                    },
                )
                .unwrap()
                .unwrap();
                assert!(!table.is_written_out());
                assert_eq!(expected, describe(&table, &notices), "block size {size}");
            }
        }
    }

    #[test]
    fn deflated_blocks_keep_the_window_and_verify_the_complete_member() {
        use std::io::Write;
        let data = [b"a,b\n".as_slice(), &b"1234,5678\n".repeat(9000), b"1,2"].concat();
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&data).unwrap();
        let compressed = encoder.finish().unwrap();
        let crc = crc32fast::hash(&data);
        for checksum in [crc, crc ^ 1] {
            let (tx, rx) = sync_channel(1024);
            let mut charged = 0;
            let result = BlockSender {
                tx,
                block_bytes: 300,
            }
            .pump_deflated(compressed.as_slice(), checksum, data.len() as u64, |n| {
                charged += n;
                Ok(())
            });
            assert_eq!(charged, data.len() as u64);
            assert_eq!(result.is_ok(), checksum == crc);
            if result.is_ok() {
                let decoded: Vec<_> = rx.into_iter().flat_map(|b| b.bytes).collect();
                assert_eq!(decoded, data);
            }
        }
    }
}
