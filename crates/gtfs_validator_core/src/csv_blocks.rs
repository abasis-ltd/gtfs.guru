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
//! Row numbers, notices, their order, and the positions quoted in parse errors
//! are the ones a single sequential reader produces.

use std::io::{self, Read};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use rayon::prelude::*;
use serde::de::DeserializeOwned;

use crate::csv_reader::{
    deserialize_validate_record, map_csv_error, with_worker_context, CsvParseError, CsvTable,
};
use crate::csv_scan::{notice_row, CsvByteScanner};
use crate::csv_univocity::{needs_normalization, Normalizer};
use crate::csv_validation::{validate_headers, RowValidator};
use crate::validation_context::ValidationContextState;
use crate::{GtfsInputError, NoticeContainer, NoticeSeverity, StringPool, ValidationNotice};

/// Size of the blocks handed to the pool, large enough to amortise the
/// per-block setup and small enough to keep every core busy.
pub(crate) const BLOCK_BYTES: usize = 1 << 20;

const BOM: &[u8] = b"\xEF\xBB\xBF";

struct RawBlock {
    bytes: Vec<u8>,
    /// The input ended with this block.
    last: bool,
    /// Declared size of the whole file, to size the table.
    file_bytes: u64,
}

/// The producer's end: cuts a reader into blocks and sends them.
pub(crate) struct BlockSender {
    tx: SyncSender<RawBlock>,
    block_bytes: usize,
}

impl BlockSender {
    /// Reads `reader` to its end. `file_bytes` is only a hint. Stops early,
    /// without an error, when the consumer has gone away.
    pub(crate) fn pump<R: Read>(self, mut reader: R, file_bytes: u64) -> io::Result<()> {
        let mut block: Vec<u8> = Vec::new();
        loop {
            block.reserve_exact(self.block_bytes);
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

struct Block {
    /// The bytes as read, kept only when `text` differs from them.
    raw: Option<Vec<u8>>,
    /// The normalised bytes the csv crate gets.
    text: Vec<u8>,
    raw_len: u64,
    last: bool,
    scanner: CsvByteScanner,
    /// Unset while the scan has not needed them; see [`Block::append`].
    normalizer: Option<Normalizer>,
    counter: RecordCounter,
}

impl Block {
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

        let (raw, text, normalizer) = if needs_normalization(&raw) {
            let mut text = Vec::with_capacity(raw.len());
            let mut normalizer = Normalizer::new();
            normalizer.push(&raw, &mut text);
            if last {
                normalizer.finish(&mut text);
            }
            (Some(raw), text, Some(normalizer))
        } else {
            (None, raw, None)
        };

        let mut counter = RecordCounter::new(at_file_start);
        // A second BOM at the start of the file is for the counter to judge.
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
            raw_len,
            last,
            scanner,
            normalizer,
            counter,
        }
    }

    fn into_raw(self) -> Vec<u8> {
        self.raw.unwrap_or(self.text)
    }

    /// Whether the next block can be read on its own. Once the scanner has
    /// failed no later record counts, so where they start no longer matters,
    /// unless it is the header row that is still unfinished.
    fn is_complete(&self) -> bool {
        let between_records = !self.counter.inside_record;
        self.last
            || (self.scanner.has_failed() && (between_records || !self.scanner.in_header()))
            || (self.scanner.is_at_line_start() && between_records)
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
        let start = self.text.len();
        normalizer.push(raw, &mut self.text);
        if last {
            normalizer.finish(&mut self.text);
        }
        self.counter.push(&self.text[start..]);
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
struct ParseJob {
    text: Vec<u8>,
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
    errors: Vec<CsvParseError>,
    notices: Vec<ValidationNotice>,
    /// Number of the last row, parsable or not.
    last_row: Option<u64>,
}

/// What the header row determines.
struct Header {
    names: Vec<String>,
    /// Trimmed names, the map serde deserializes with.
    record: csv::StringRecord,
    validator: RowValidator,
    has_errors: bool,
}

impl Header {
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
        notices.merge(header_notices);
        let names: Vec<String> = untrimmed
            .iter()
            .map(|name| name.trim().to_string())
            .collect();
        let mut record = csv::StringRecord::new();
        for name in &names {
            record.push_field(name);
        }
        Self {
            names,
            record,
            validator: RowValidator::new(file_name, untrimmed),
            has_errors,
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

impl ParseJob {
    fn parse<T: DeserializeOwned>(&self, file_name: &str, header: &Header) -> ParsedBlock<T> {
        let text = &self.text[self.offset..];
        let guard = bom_guard(!text.starts_with(BOM));
        let shift = guard.len() as u64;
        let mut reader = block_reader(guard.chain(text));

        let mut parsed = ParsedBlock {
            rows: Vec::new(),
            row_numbers: Vec::new(),
            errors: Vec::new(),
            notices: Vec::new(),
            last_row: None,
        };
        let mut record = csv::ByteRecord::new();
        let mut trimmed = csv::StringRecord::new();
        loop {
            match reader.read_byte_record(&mut record) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    parsed
                        .errors
                        .push(map_csv_error(file_name, Some(&header.record), err));
                    break;
                }
            }
            let (byte, line, index) = record
                .position()
                .map(|at| (at.byte(), at.line(), at.record()))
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
            position.set_record(self.base.record + index);
            // `Position::record()` counts the header as 0, so this is the
            // 1-based row number, whatever the line terminator.
            let row_number = position.record() + 1;
            parsed.last_row = Some(row_number);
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
            parsed.notices.extend(notices);
            match result {
                Ok(row) => {
                    parsed.rows.push(row);
                    parsed.row_numbers.push(row_number);
                }
                Err(err) => parsed.errors.push(err),
            }
        }
        parsed
    }
}

/// See [`reserve_rows`].
const MAX_GROWTH: f64 = 4.0;

/// Grows `rows` to the expected size of the table instead of doubling it: for
/// tens of millions of rows the spare half, and the old copy that is alive
/// while it is being moved, outweigh the table itself.
///
/// The size of a zip member is whatever the archive says, so it only steers
/// the estimate: no step reserves more than `MAX_GROWTH` times the rows that
/// were really read. The steps are fractions of the expected size, so the last
/// move happens a quarter of the way in, while two copies are still small.
fn reserve_rows<T>(rows: &mut Vec<T>, additional: usize, bytes_read: u64, file_bytes: u64) {
    if rows.capacity() - rows.len() >= additional {
        return;
    }
    let needed = rows.len() + additional;
    let mut expected = needed as f64 * (file_bytes as f64 / bytes_read.max(1) as f64) * 1.125;
    while expected > needed as f64 * MAX_GROWTH {
        expected /= MAX_GROWTH;
    }
    let target = expected as usize;
    if target > needed {
        // Falls back to ordinary growth if the memory is not there.
        let _ = rows.try_reserve_exact(target - rows.len());
    }
}

/// Loads a table from the blocks `produce` sends. `produce` runs on its own
/// thread and returns `Ok(false)` for a file that is not there; its errors
/// discard whatever was read before them. `keep_error` decides, given the
/// header names, which row errors are reported.
pub(crate) fn read_table<T, P>(
    file_name: &str,
    block_bytes: usize,
    notices: &mut NoticeContainer,
    pool: &StringPool,
    keep_error: impl Fn(&[String], &CsvParseError) -> bool,
    produce: P,
) -> Result<Option<CsvTable<T>>, GtfsInputError>
where
    T: DeserializeOwned + Send,
    P: FnOnce(BlockSender) -> Result<bool, GtfsInputError> + Send,
{
    let batch_blocks = (rayon::current_num_threads() * 2).clamp(4, 32);
    let (tx, rx) = sync_channel::<RawBlock>(batch_blocks);
    std::thread::scope(|scope| {
        let producer = scope.spawn(move || produce(BlockSender { tx, block_bytes }));
        let mut table_notices = NoticeContainer::new();
        let table = consume::<T>(
            file_name,
            batch_blocks,
            rx,
            &mut table_notices,
            pool,
            keep_error,
        );
        if !producer.join().expect("csv block producer panicked")? {
            return Ok(None);
        }
        notices.merge(table_notices);
        Ok(Some(table))
    })
}

fn consume<T: DeserializeOwned + Send>(
    file_name: &str,
    batch_blocks: usize,
    rx: Receiver<RawBlock>,
    notices: &mut NoticeContainer,
    pool: &StringPool,
    keep_error: impl Fn(&[String], &CsvParseError) -> bool,
) -> CsvTable<T> {
    let ctx = ValidationContextState::capture();
    let mut table = CsvTable::<T>::default();
    let mut errors: Vec<CsvParseError> = Vec::new();
    let mut header: Option<Header> = None;
    // Notices of the last row read. Whether Java gets to report them depends
    // on the record after it, which may be in the next batch.
    let mut held: Vec<ValidationNotice> = Vec::new();
    let mut last_row: Option<u64> = None;

    let mut scanner: Option<CsvByteScanner> = None;
    let mut unfinished: Option<Block> = None;
    let mut position = FilePosition {
        byte: 0,
        line: 1,
        record: 0,
    };
    let mut previous_end = position;
    let mut bytes_read = 0u64;

    while let Ok(first) = rx.recv() {
        if crate::is_cancelled() {
            break;
        }
        let file_bytes = first.file_bytes;
        let mut batch = vec![first];
        while batch.len() < batch_blocks {
            let Ok(block) = rx.try_recv() else { break };
            batch.push(block);
        }

        let starts_file = scanner.is_none() && unfinished.is_none();
        let scanned: Vec<Block> = batch
            .into_par_iter()
            .enumerate()
            .with_max_len(1)
            .map(|(index, block)| {
                let at_file_start = starts_file && index == 0;
                Block::scan(block.bytes, block.last, at_file_start, at_file_start)
            })
            .collect();

        // Fold the scans in file order and place every block in the file.
        let mut jobs: Vec<ParseJob> = Vec::new();
        for next in scanned {
            let block = if let Some(mut block) = unfinished.take() {
                let last = next.last;
                block.append(&next.into_raw(), last);
                block
            } else if scanner.as_ref().is_some_and(CsvByteScanner::in_header) {
                // Nothing but blank lines so far: this block has the header.
                let last = next.last;
                Block::scan(next.into_raw(), last, false, true)
            } else {
                next
            };
            if !block.is_complete() {
                unfinished = Some(block);
                continue;
            }

            let already_failed = scanner.as_ref().is_some_and(CsvByteScanner::has_failed);
            match &mut scanner {
                Some(scanner) => scanner.absorb(block.scanner),
                None => scanner = Some(block.scanner),
            }
            bytes_read += block.raw_len;
            if already_failed {
                // Java stopped reading; only line endings are still checked.
                continue;
            }

            let mut job = ParseJob {
                text: block.text,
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
                    header = Some(Header::new(file_name, &fields, notices));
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

            // Everything after the last record's terminator byte.
            let content = job
                .text
                .iter()
                .rposition(|&byte| byte != b'\n' && byte != b'\r')
                .map(|last| last + 1);
            if let Some(content) = content.filter(|&end| end < job.text.len()) {
                let end = &job.text[..=content];
                previous_end = FilePosition {
                    byte: position.byte + end.len() as u64,
                    line: position.line + memchr::memchr_iter(b'\n', end).count() as u64,
                    record: 0,
                };
            }
            position.byte += job.text.len() as u64;
            position.line += memchr::memchr_iter(b'\n', &job.text).count() as u64;
            position.record += block.counter.records;
            if header.is_some() {
                jobs.push(job);
            }
        }

        let Some(header) = &header else { continue };
        let parsed: Vec<ParsedBlock<T>> = jobs
            .into_par_iter()
            .with_max_len(1)
            .map(|job| with_worker_context(pool, &ctx, || job.parse(file_name, header)))
            .collect();

        // A failure in this batch hides the rows around it; the batches before
        // it only held earlier rows.
        let failure = scanner
            .as_ref()
            .filter(|scanner| scanner.has_failed())
            .map(|scanner| scanner.clone().finish(false));
        last_row = parsed
            .iter()
            .rev()
            .find_map(|block| block.last_row)
            .or(last_row);
        let mut report = |notice: ValidationNotice, held: &mut Vec<ValidationNotice>| {
            if let Some(scan) = &failure {
                if scan.keeps(&notice) {
                    notices.push(notice);
                }
            } else if last_row.is_some() && notice_row(&notice) == last_row {
                held.push(notice);
            } else {
                notices.push(notice);
            }
        };
        for notice in std::mem::take(&mut held) {
            report(notice, &mut held);
        }
        let rows: usize = parsed.iter().map(|block| block.rows.len()).sum();
        if failure.is_none() {
            reserve_rows(&mut table.rows, rows, bytes_read, file_bytes);
            reserve_rows(&mut table.row_numbers, rows, bytes_read, file_bytes);
        }
        for mut block in parsed {
            for notice in block.notices {
                report(notice, &mut held);
            }
            if failure.is_some() {
                continue;
            }
            table.rows.append(&mut block.rows);
            table.row_numbers.append(&mut block.row_numbers);
            errors.extend(
                block
                    .errors
                    .into_iter()
                    .filter(|error| keep_error(&header.names, error)),
            );
        }
    }

    for notice in held {
        notices.push(notice);
    }
    let empty = bytes_read == 0 || (bytes_read == 3 && position.byte == 0);
    if empty {
        notices.push_empty_table(file_name);
        return table;
    }
    let header = header.unwrap_or_else(|| Header::new(file_name, &csv::ByteRecord::new(), notices));
    table.headers = header.names;
    let scan = scanner.unwrap_or_default().finish(true);
    if !scan.parse_failed() {
        for error in &errors {
            notices.push_csv_error(error);
        }
    }
    scan.apply(file_name, &mut table, notices);
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv_univocity::NormalizingReader;
    use serde::Deserialize;

    const FILE: &str = "stop_times.txt";

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Row {
        trip_id: Option<String>,
        stop_sequence: Option<i32>,
        stop_headsign: Option<String>,
    }

    /// Everything a loaded table and its notices can differ in.
    fn describe(table: &CsvTable<Row>, notices: &NoticeContainer) -> String {
        let notices: Vec<_> = notices.iter().collect();
        format!(
            "{:?}\n{:?}\n{:?}\n{notices:#?}",
            table.headers, table.rows, table.row_numbers
        )
    }

    fn read_in_blocks(data: &[u8], block_bytes: usize) -> String {
        let mut notices = NoticeContainer::new();
        let table = read_table::<Row, _>(
            FILE,
            block_bytes,
            &mut notices,
            &StringPool::new(),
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

    /// The table a single csv reader over the whole file gives.
    fn read_sequentially(data: &[u8]) -> String {
        let mut notices = NoticeContainer::new();
        let mut table = CsvTable::default();
        let body = data.strip_prefix(BOM).unwrap_or(data);
        if body.is_empty() {
            notices.push_empty_table(FILE);
            return describe(&table, &notices);
        }
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(true)
            .flexible(true)
            .trim(csv::Trim::None)
            .from_reader(NormalizingReader::new(body));
        let fields = reader.byte_headers().expect("headers").clone();
        let header = Header::new(FILE, &fields, &mut notices);
        let scan = crate::csv_scan::scan(data);
        let mut errors = Vec::new();
        for record in reader.into_byte_records() {
            let record = record.expect("slice read");
            let row_number = record.position().expect("position").record() + 1;
            let (_, row, row_notices) = deserialize_validate_record::<Row, _>(
                record,
                row_number,
                &header.record,
                FILE,
                &|record: &csv::StringRecord, row| {
                    if header.has_errors {
                        Vec::new()
                    } else {
                        header.validator.validate_row(record, row)
                    }
                },
                &mut csv::StringRecord::new(),
            );
            for notice in row_notices {
                if scan.keeps(&notice) {
                    notices.push(notice);
                }
            }
            match row {
                Ok(row) => {
                    table.rows.push(row);
                    table.row_numbers.push(row_number);
                }
                Err(err) => errors.push(err),
            }
        }
        table.headers = header.names;
        if !scan.parse_failed() {
            for error in &errors {
                notices.push_csv_error(error);
            }
        }
        scan.apply(FILE, &mut table, &mut notices);
        describe(&table, &notices)
    }

    fn assert_same(data: &[u8], block_sizes: impl IntoIterator<Item = usize>) {
        let expected = read_sequentially(data);
        for block_bytes in block_sizes {
            let actual = read_in_blocks(data, block_bytes);
            let difference = actual
                .lines()
                .zip(expected.lines())
                .find(|(actual, expected)| actual != expected);
            assert!(
                actual == expected,
                "blocks of {block_bytes} bytes, input {:?}, first difference {difference:?}",
                String::from_utf8_lossy(data)
            );
        }
    }

    /// The scanner numbers the record it failed on as univocity does, but the
    /// csv crate also ends a record at a lone CR and counts a line of nothing
    /// but whitespace. With one of those ahead of the failure, which notices
    /// of the last few rows survive depends on what was already reported.
    fn failure_row_is_ambiguous(data: &[u8]) -> bool {
        let lone_cr =
            (0..data.len()).any(|at| data[at] == b'\r' && data.get(at + 1) != Some(&b'\n'));
        let blank_line = data
            .split(|&byte| byte == b'\n')
            .any(|line| line.contains(&b' ') && line.iter().all(|&byte| byte <= b' '));
        (lone_cr || blank_line) && crate::csv_scan::scan(data).parse_failed()
    }

    #[test]
    fn matches_a_sequential_read_wherever_the_cuts_fall() {
        let cases: &[&str] = &[
            "",
            "\u{feff}",
            "\n\n",
            "trip_id,stop_sequence\n",
            "trip_id,stop_sequence",
            "\u{feff}trip_id,stop_sequence\r\nT1,1\r\nT2,boom\r\nT3,3\r\n",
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
            assert_same(case.as_bytes(), 1..=case.len() + 1);
        }
    }

    #[test]
    fn matches_a_sequential_read_on_generated_input() {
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
        let mut ambiguous = 0;
        for case in 0..3000 {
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
            if failure_row_is_ambiguous(&data) {
                ambiguous += 1;
                continue;
            }
            assert_same(&data, [1 + next(8), 1 + next(64), 1 << 16]);
        }
        assert!(ambiguous < 1000, "{ambiguous} inputs skipped");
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
        let result = read_table::<Row, _>(
            FILE,
            4,
            &mut notices,
            &StringPool::new(),
            |_, _| true,
            |blocks| {
                blocks
                    .pump(Broken(b"trip_id\nT1\nT2\nT3\n"), 17)
                    .map_err(|source| GtfsInputError::Io {
                        path: FILE.into(),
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
        let mut unread = data.as_slice();
        let table = read_table::<Row, _>(
            FILE,
            4,
            &mut NoticeContainer::new(),
            &StringPool::new(),
            |_, _| true,
            |blocks| {
                blocks.pump(&mut unread, 0).expect("slice read");
                Ok(true)
            },
        )
        .expect("readable input")
        .expect("existing file");
        assert!(table.rows.is_empty());
        assert!(unread.len() > data.len() / 2);
    }

    #[test]
    fn reserves_the_expected_size_but_only_in_proportion_to_rows_read() {
        // A third of the file read: the rest is reserved in one step.
        let mut rows: Vec<u64> = Vec::new();
        reserve_rows(&mut rows, 1000, 10_000, 30_000);
        assert!((3000..4000).contains(&rows.capacity()));

        // An archive that claims 4 GiB gets no more than the rows read earn.
        let mut rows: Vec<u64> = Vec::new();
        reserve_rows(&mut rows, 1000, 10_000, 4 << 30);
        assert!(rows.capacity() <= 4000);

        // The step before the last one stops at a quarter of the file.
        let mut rows: Vec<u64> = Vec::new();
        reserve_rows(&mut rows, 1000, 10_000, 80_000);
        assert!((2000..3000).contains(&rows.capacity()));
    }
}
