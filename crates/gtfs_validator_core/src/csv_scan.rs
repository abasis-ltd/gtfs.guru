//! Byte-level checks the canonical validator makes while univocity reads a
//! CSV file, independent of how the csv crate splits records.
//!
//! * **Line endings** (canonical v9.0, `invalid_line_ending`): every line must
//!   end with LF or CRLF. A CR not followed by LF is reported as `CR`, two or
//!   more CRs before an LF as `CRCRLF`. Only the first offending line is
//!   reported. The notice does not invalidate the table.
//! * **Unescaped quotes** (canonical v9.0, `csv_parsing_failed`): univocity
//!   runs with `UnescapedQuoteHandling.RAISE_ERROR`, so a quote inside a
//!   quoted value that is neither doubled nor followed (after optional
//!   whitespace) by a delimiter or line end stops parsing. The table is then
//!   unparsable: Java drops every entity and keeps the notices of the rows
//!   before the failure, bar the last one. univocity reads one record ahead,
//!   so the exception arrives before that row is looked at. When the header
//!   check finds an error, Java reads no rows and reports nothing about them.
//! * **Column count** (`csv_parsing_failed`): headers and records can have
//!   up to 512 fields. Delimiters inside quoted values do not count.
//!
//! The parser state machine mirrors univocity's settings from
//! `CsvFile.createDefaultParserSettings()`: the line separator is `\n` alone,
//! so a CR is ordinary whitespace, and whitespace around fields is skipped.

use crate::csv_reader::CsvTable;
use crate::csv_validation::validate_headers;
use crate::notice::{NoticeSeverity, ValidationNotice, NOTICE_CODE_CSV_PARSE_ERROR};
use crate::NoticeContainer;

pub const NOTICE_CODE_INVALID_LINE_ENDING: &str = "invalid_line_ending";
pub(crate) const MAX_COLUMNS: usize = 512;

const LINE_ENDING_CR: &str = "CR";
const LINE_ENDING_CRCRLF: &str = "CRCRLF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteState {
    FieldStart,
    Unquoted,
    Quoted,
    /// Saw a `"` inside a quoted value: an escape or the closing quote.
    QuotedQuote,
    /// Whitespace after the closing quote, before the delimiter.
    AfterQuoted,
    /// Parsing stopped at an unescaped quote; nothing more to track.
    Failed,
}

/// Where univocity stopped on an unescaped quote, in its own coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnescapedQuote {
    /// UTF-16 code units read, the offending character included.
    pub char_index: u64,
    /// Index of the field within the record.
    pub column_index: u64,
    /// Line separators read before the offending character.
    pub line_index: u64,
    /// Data records completed before the failing one (header excluded).
    pub record: u64,
    /// The quoted value parsed up to the offending quote.
    pub parsed_content: String,
    /// First character after whitespace following a closing quote, if any.
    unexpected: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ColumnLimit {
    char_index: u64,
    line_index: u64,
    record: u64,
    in_header: bool,
}

/// Runs of blank lines, indexed by the next data record (zero based).
/// Even a file consisting entirely of newlines stores only one entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BlankLines(Vec<(u64, u64)>);

impl BlankLines {
    fn add(&mut self, record: u64, count: u64) {
        if let Some((at, total)) = self.0.last_mut() {
            if *at == record {
                *total += count;
                return;
            }
        }
        let previous = self.0.last().map_or(0, |entry| entry.1);
        self.0.push((record, previous + count));
    }

    /// Shape runs carry the original file line for each vertex. Apply
    /// offsets before packing, after filtering invalid records.
    pub(crate) fn locate_shapes(&self, file: &str, rows: &mut [u64]) {
        if self.0.is_empty() || file != "shapes.txt" {
            return;
        }
        for row in rows {
            let end = self.0.partition_point(|&(record, _)| record + 2 <= *row);
            if end > 0 {
                *row += self.0[end - 1].1;
            }
        }
    }
}

/// Incremental scanner; feed bytes in any chunking (BOM already stripped),
/// then call [`CsvByteScanner::finish`].
#[derive(Debug, Clone)]
pub struct CsvByteScanner {
    /// Bytes of a leading UTF-8 BOM matched so far; 3 once past the start.
    bom_matched: u8,
    // Line endings.
    pending_carriage_returns: u32,
    current_line: u64,
    invalid_line_ending: Option<(u64, &'static str)>,
    // Quotes.
    state: QuoteState,
    chars: u64,
    newlines: u64,
    column: u64,
    record: u64,
    blanks: BlankLines,
    line_has_content: bool,
    line_has_spaces: bool,
    space_rows: u64,
    in_header: bool,
    field: Vec<u8>,
    headers: Vec<String>,
    unescaped_quote: Option<UnescapedQuote>,
    column_limit: Option<ColumnLimit>,
}

impl Default for CsvByteScanner {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn is_ws(b: u8) -> bool {
    // univocity's whitespace test is `ch <= ' '`; with `\n` as the only line
    // separator a CR is whitespace too.
    b <= b' ' && b != b'\n'
}

/// Characters a UTF-8 byte starts, counted as Java does (UTF-16 units): one
/// per lead byte, two for a four-byte sequence.
#[inline]
fn utf16_units(b: u8) -> u64 {
    u64::from(b & 0xC0 != 0x80) + u64::from(b >= 0xF0)
}

impl CsvByteScanner {
    #[inline]
    fn push_field(&mut self, byte: u8) {
        if self.field.len() < MAX_FIELD_BYTES {
            self.field.push(byte);
        }
    }

    pub fn new() -> Self {
        Self {
            bom_matched: 0,
            pending_carriage_returns: 0,
            current_line: 1,
            invalid_line_ending: None,
            state: QuoteState::FieldStart,
            chars: 0,
            newlines: 0,
            column: 0,
            record: 0,
            blanks: BlankLines::default(),
            line_has_content: false,
            line_has_spaces: false,
            space_rows: 0,
            in_header: true,
            field: Vec::new(),
            headers: Vec::new(),
            unescaped_quote: None,
            column_limit: None,
        }
    }

    /// A scanner for bytes that start a line somewhere inside a file, for
    /// scanning parts of it separately and joining them with
    /// [`Self::absorb`]. `in_header` when the header row is still to come.
    #[cfg(feature = "parallel")]
    pub(crate) fn resume(in_header: bool) -> Self {
        Self {
            bom_matched: 3,
            in_header,
            ..Self::new()
        }
    }

    /// What a [`Self::resume`]d scanner has after `bytes`, in which it would
    /// find `lines` line feeds, `records` whole records and nothing to report.
    #[cfg(feature = "parallel")]
    pub(crate) fn clean(bytes: &[u8], lines: u64, records: u64) -> Self {
        if lines + u64::from(!bytes.is_empty() && !bytes.ends_with(b"\n")) > records {
            let mut scanner = Self::resume(false);
            scanner.push(bytes);
            return scanner;
        }
        let chars = if bytes.is_ascii() {
            bytes.len() as u64
        } else {
            bytes.iter().map(|&byte| utf16_units(byte)).sum()
        };
        Self {
            current_line: 1 + lines,
            newlines: lines,
            record: records,
            chars,
            ..Self::resume(false)
        }
    }

    /// Joins the scan of the bytes that directly follow this one's, made by a
    /// [`Self::resume`]d scanner. This scan has to end at the start of a line.
    #[cfg(feature = "parallel")]
    pub(crate) fn absorb(&mut self, next: Self) {
        debug_assert_eq!(self.pending_carriage_returns, 0);
        if self.invalid_line_ending.is_none() {
            self.invalid_line_ending = next
                .invalid_line_ending
                .map(|(line, kind)| (self.current_line + line - 1, kind));
        }
        self.current_line += next.current_line - 1;
        self.pending_carriage_returns = next.pending_carriage_returns;
        if self.has_failed() {
            return;
        }
        debug_assert!(self.is_at_line_start());
        self.unescaped_quote = next.unescaped_quote.map(|quote| UnescapedQuote {
            char_index: self.chars + quote.char_index,
            line_index: self.newlines + quote.line_index,
            record: self.record + quote.record,
            ..quote
        });
        self.column_limit = next.column_limit.map(|limit| ColumnLimit {
            char_index: self.chars + limit.char_index,
            line_index: self.newlines + limit.line_index,
            record: self.record + limit.record,
            ..limit
        });
        self.state = next.state;
        self.chars += next.chars;
        self.newlines += next.newlines;
        self.column = next.column;
        let mut previous = 0;
        for (record, total) in next.blanks.0 {
            self.blanks
                .add(self.record + self.space_rows + record, total - previous);
            previous = total;
        }
        self.space_rows += next.space_rows;
        self.line_has_spaces = next.line_has_spaces;
        self.record += next.record;
        self.line_has_content = next.line_has_content;
        self.field = next.field;
        if self.in_header {
            self.in_header = next.in_header;
            self.headers = next.headers;
        }
    }

    #[cfg(feature = "parallel")]
    pub(crate) fn blanks(&self) -> &BlankLines {
        &self.blanks
    }

    /// Data records completed so far, or before the failure if there was one.
    #[cfg(feature = "parallel")]
    pub(crate) fn records(&self) -> u64 {
        self.record
    }

    /// Line feeds so far, whether or not there was a failure.
    #[cfg(feature = "parallel")]
    pub(crate) fn lines(&self) -> u64 {
        self.current_line - 1
    }

    #[cfg(feature = "parallel")]
    pub(crate) fn has_failed(&self) -> bool {
        self.state == QuoteState::Failed
    }

    #[cfg(feature = "parallel")]
    pub(crate) fn in_header(&self) -> bool {
        self.in_header
    }

    /// Between two lines, outside any quoted value.
    #[cfg(feature = "parallel")]
    pub(crate) fn is_at_line_start(&self) -> bool {
        self.state == QuoteState::FieldStart && self.column == 0 && !self.line_has_content
    }

    /// Every carriage return so far was part of a CRLF.
    #[cfg(feature = "parallel")]
    pub(crate) fn line_endings_are_clean(&self) -> bool {
        self.invalid_line_ending.is_none() && self.pending_carriage_returns == 0
    }

    pub fn push(&mut self, input: &[u8]) {
        const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
        let mut input = input;
        while self.bom_matched < 3 {
            let Some((&b, rest)) = input.split_first() else {
                return;
            };
            if b == BOM[self.bom_matched as usize] {
                self.bom_matched += 1;
                input = rest;
            } else {
                self.bom_matched = 3;
            }
        }
        let mut i = 0;
        while i < input.len() {
            // Most bytes sit in the middle of a bare value, where only a
            // delimiter or a line ending can change anything but the counter.
            if self.state == QuoteState::Unquoted
                && !self.in_header
                && self.pending_carriage_returns == 0
            {
                let start = i;
                while i < input.len() && !matches!(input[i], b',' | b'\n' | b'\r') {
                    self.chars += utf16_units(input[i]);
                    i += 1;
                }
                if i > start {
                    continue;
                }
            }
            let b = input[i];
            i += 1;
            self.inspect_line_ending(b);
            if self.state != QuoteState::Failed {
                self.inspect_quote(b);
            } else if let Some(quote) = &mut self.unescaped_quote {
                // A code point can straddle two input buffers.
                let bytes = &mut quote.unexpected;
                if !bytes.is_empty()
                    && bytes.len() < 4
                    && bytes[0].leading_ones() as usize > bytes.len()
                    && b & 0xc0 == 0x80
                {
                    bytes.push(b);
                }
            }
        }
    }

    /// Ends the input. `reached_eof` is false when reading stopped early, in
    /// which case trailing CRs are not judged (Java only checks them at EOF).
    pub fn finish(mut self, reached_eof: bool) -> ScanReport {
        if reached_eof && self.pending_carriage_returns > 0 {
            self.mark_invalid_line_ending(LINE_ENDING_CR);
        }
        if reached_eof && self.state != QuoteState::Failed && self.line_has_content {
            self.check_column_limit(self.newlines + 1);
        }
        if self.in_header && self.column_limit.is_none() {
            self.end_header_field();
        }
        ScanReport {
            blanks: self.blanks,
            invalid_line_ending: self.invalid_line_ending,
            unescaped_quote: self.unescaped_quote,
            column_limit: self.column_limit,
            headers: self.headers,
            in_header: self.in_header,
        }
    }

    fn mark_invalid_line_ending(&mut self, kind: &'static str) {
        if self.invalid_line_ending.is_none() {
            self.invalid_line_ending = Some((self.current_line, kind));
        }
    }

    #[inline]
    fn inspect_line_ending(&mut self, b: u8) {
        match b {
            b'\r' => self.pending_carriage_returns += 1,
            b'\n' => {
                if self.pending_carriage_returns > 1 {
                    self.mark_invalid_line_ending(LINE_ENDING_CRCRLF);
                }
                self.pending_carriage_returns = 0;
                self.current_line += 1;
            }
            _ => {
                if self.pending_carriage_returns > 0 {
                    self.mark_invalid_line_ending(LINE_ENDING_CR);
                    self.pending_carriage_returns = 0;
                }
            }
        }
    }

    #[inline]
    fn inspect_quote(&mut self, b: u8) {
        self.chars += utf16_units(b);
        match self.state {
            QuoteState::FieldStart => {
                if b == b'\n' {
                    self.end_line();
                } else if is_ws(b) {
                    self.line_has_spaces |= b != b'\r';
                } else if b == b'"' {
                    self.line_has_content = true;
                    self.field.clear();
                    self.state = QuoteState::Quoted;
                } else if b == b',' {
                    self.line_has_content = true;
                    self.end_field();
                } else {
                    self.line_has_content = true;
                    self.field.clear();
                    self.push_field(b);
                    self.state = QuoteState::Unquoted;
                }
            }
            QuoteState::Unquoted => {
                if b == b',' {
                    self.end_field();
                } else if b == b'\n' {
                    self.end_line();
                } else if self.in_header {
                    self.push_field(b);
                }
            }
            QuoteState::Quoted => {
                if b == b'"' {
                    self.state = QuoteState::QuotedQuote;
                } else {
                    if b == b'\n' {
                        self.newlines += 1;
                    }
                    self.push_field(b);
                }
            }
            QuoteState::QuotedQuote => {
                if b == b'"' {
                    self.push_field(b'"');
                    self.state = QuoteState::Quoted;
                } else if b == b',' {
                    self.end_field();
                } else if b == b'\n' {
                    self.end_line();
                } else if is_ws(b) {
                    self.state = QuoteState::AfterQuoted;
                } else {
                    self.fail(b);
                }
            }
            QuoteState::AfterQuoted => {
                if b == b',' {
                    self.end_field();
                } else if b == b'\n' {
                    self.end_line();
                } else if !is_ws(b) {
                    self.fail(b);
                }
            }
            QuoteState::Failed => {}
        }
    }

    fn fail(&mut self, b: u8) {
        self.unescaped_quote = Some(UnescapedQuote {
            unexpected: if self.state == QuoteState::AfterQuoted {
                vec![b]
            } else {
                Vec::new()
            },
            char_index: self.chars,
            column_index: self.column,
            line_index: self.newlines,
            record: self.record,
            parsed_content: String::from_utf8_lossy(&self.field).into_owned(),
        });
        self.state = QuoteState::Failed;
        self.field = Vec::new();
    }

    fn end_header_field(&mut self) {
        if self.in_header && (self.line_has_content || !self.headers.is_empty()) {
            // The input reader strips one BOM before normalization. The csv
            // reader then skips a second one at byte zero. Keep the header
            // check in reaches_failure consistent with that reader, or an
            // unreadable table can be mistaken for a valid empty table.
            let field = if self.headers.is_empty() && self.state == QuoteState::Unquoted {
                self.field
                    .strip_prefix(b"\xEF\xBB\xBF")
                    .unwrap_or(&self.field)
            } else {
                &self.field
            };
            let value = String::from_utf8_lossy(field);
            self.headers
                .push(value.trim_matches(|c: char| c <= ' ').to_string());
        }
        self.field.clear();
    }

    fn end_field(&mut self) {
        if self.check_column_limit(self.newlines) {
            return;
        }
        if self.in_header {
            self.end_header_field();
        }
        self.field.clear();
        self.column += 1;
        self.state = QuoteState::FieldStart;
    }

    fn end_line(&mut self) {
        self.newlines += 1;
        if self.check_column_limit(self.newlines) {
            return;
        }
        // A space-only first record is a header with an empty column
        // name. A later parse failure must not hide that header error.
        self.line_has_content |= self.in_header && self.line_has_spaces;
        if self.line_has_content {
            if self.in_header {
                self.end_header_field();
                self.in_header = false;
            } else {
                self.record += 1;
            }
        } else if self.line_has_spaces {
            // csv_univocity keeps whitespace-only rows for empty_row.
            self.space_rows += 1;
        } else {
            self.blanks.add(self.record + self.space_rows, 1);
        }
        self.line_has_spaces = false;
        self.field.clear();
        self.column = 0;
        self.line_has_content = false;
        self.state = QuoteState::FieldStart;
    }

    fn check_column_limit(&mut self, line_index: u64) -> bool {
        if self.column < MAX_COLUMNS as u64 {
            return false;
        }
        self.column_limit = Some(ColumnLimit {
            char_index: self.chars,
            line_index,
            record: self.record,
            in_header: self.in_header,
        });
        self.state = QuoteState::Failed;
        self.field.clear();
        true
    }
}

/// What a scan found in one file.
#[derive(Debug, Default, Clone)]
pub struct ScanReport {
    blanks: BlankLines,
    /// 1-based line number and kind (`CR` or `CRCRLF`) of the first bad line
    /// ending.
    pub invalid_line_ending: Option<(u64, &'static str)>,
    pub unescaped_quote: Option<UnescapedQuote>,
    column_limit: Option<ColumnLimit>,
    /// Header names as univocity reports them in its error message.
    headers: Vec<String>,
    /// The scan ended before the header row did.
    in_header: bool,
}

/// Scans a whole buffer. A UTF-8 BOM at the start is skipped.
pub fn scan(data: &[u8]) -> ScanReport {
    let mut scanner = CsvByteScanner::new();
    scanner.push(data);
    scanner.finish(true)
}

/// `Read` adapter that scans the bytes passing through it, for the streaming
/// loaders that never hold a whole file.
pub struct ScanningReader<'a, R> {
    inner: R,
    scanner: &'a mut CsvByteScanner,
    reached_eof: &'a mut bool,
}

impl<'a, R> ScanningReader<'a, R> {
    pub fn new(inner: R, scanner: &'a mut CsvByteScanner, reached_eof: &'a mut bool) -> Self {
        Self {
            inner,
            scanner,
            reached_eof,
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: std::io::Read> std::io::Read for ScanningReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buf)?;
        if count == 0 && !buf.is_empty() {
            *self.reached_eof = true;
        }
        self.scanner.push(&buf[..count]);
        Ok(count)
    }
}

impl ScanReport {
    /// True when univocity would have stopped reading the file.
    pub fn parse_failed(&self) -> bool {
        self.unescaped_quote.is_some() || self.column_limit.is_some()
    }

    pub(crate) fn header_failed(&self) -> bool {
        self.in_header && self.parse_failed()
    }

    /// Row number (as stored in `CsvTable::row_numbers`) of the first record
    /// Java never got to validate, if parsing stopped: the one before the
    /// record it failed on, which univocity was still reading ahead of.
    fn first_unvalidated_row(&self) -> Option<u64> {
        self.unescaped_quote
            .as_ref()
            .map(|quote| quote.record)
            .or_else(|| self.column_limit.as_ref().map(|limit| limit.record))
            .map(|failed_record| failed_record + 1)
    }

    /// Whether a row-level notice survives: Java reports nothing for the rows
    /// from [`Self::first_unvalidated_row`] on.
    pub fn keeps(&self, notice: &ValidationNotice) -> bool {
        if self
            .column_limit
            .as_ref()
            .is_some_and(|limit| limit.in_header)
        {
            return false;
        }
        let Some(first_unvalidated) = self.first_unvalidated_row() else {
            return true;
        };
        notice_row(notice).map_or(true, |row| row < first_unvalidated)
    }

    /// Whether Java gets as far as the place where parsing failed. It checks
    /// the header first, and reads no rows when there is an error in it.
    fn reaches_failure(&self, file_name: &str) -> bool {
        if self.in_header {
            return true;
        }
        let mut header_notices = NoticeContainer::with_group_limit(Some(1));
        validate_headers(file_name, &self.headers, &mut header_notices);
        let has_header_errors = header_notices
            .iter()
            .any(|notice| notice.severity == NoticeSeverity::Error);
        !has_header_errors
    }

    /// Adds the scan's notices and, when parsing failed, drops the entities as
    /// Java does for a table with unparsable rows.
    pub fn apply<T>(
        &self,
        file_name: &str,
        table: &mut CsvTable<T>,
        notices: &mut NoticeContainer,
    ) {
        let rejected = self.parse_failed() && !self.reaches_failure(file_name);
        self.apply_with_header(file_name, table, notices, rejected);
    }

    /// Loaders already checked the actual parsed header. Use that result:
    /// a second BOM before a quoted name can change how the byte scanner
    /// sees the first field. Keep raw counters for univocity error offsets.
    pub(crate) fn apply_with_header<T>(
        &self,
        file_name: &str,
        table: &mut CsvTable<T>,
        notices: &mut NoticeContainer,
        has_header_errors: bool,
    ) {
        if self.parse_failed() {
            table.rows.clear();
            table.row_numbers.clear();
        } else {
            self.blanks.locate_shapes(file_name, &mut table.row_numbers);
        }
        self.report(file_name, notices, has_header_errors);
    }

    pub(crate) fn report(
        &self,
        file_name: &str,
        notices: &mut NoticeContainer,
        has_header_errors: bool,
    ) {
        if self.parse_failed() && (self.in_header || !has_header_errors) {
            // Univocity has no header names until the entire header parses.
            let headers = if self.in_header {
                &[][..]
            } else {
                self.headers.as_slice()
            };
            if let Some(quote) = &self.unescaped_quote {
                notices.push(unescaped_quote_notice(file_name, quote, headers));
            }
            if let Some(limit) = &self.column_limit {
                let state = parser_state(
                    limit.line_index,
                    (MAX_COLUMNS + 1) as u64,
                    limit.record,
                    limit.char_index,
                    headers,
                );
                let message = format!("java.lang.ArrayIndexOutOfBoundsException - Index {MAX_COLUMNS} out of bounds for length {MAX_COLUMNS}\n{}\n{state}", parser_configuration(file_name));
                notices.push(parse_error_notice(
                    file_name,
                    limit.char_index,
                    (MAX_COLUMNS + 1) as u64,
                    limit.line_index,
                    message,
                    "",
                ));
            }
        }

        if let Some((row, kind)) = self.invalid_line_ending {
            notices.push(invalid_line_ending_notice(file_name, row, kind));
        }
    }
}

/// The CSV row a row-level notice is about. Some rules store it in the notice
/// itself and some only in its context.
fn notice_row(notice: &ValidationNotice) -> Option<u64> {
    notice.row.or_else(|| {
        notice
            .context
            .get("csvRowNumber")
            .and_then(|value| value.as_u64())
    })
}

pub fn invalid_line_ending_notice(
    file_name: &str,
    row_number: u64,
    kind: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        NOTICE_CODE_INVALID_LINE_ENDING,
        NoticeSeverity::Error,
        "line ending is neither LF nor CRLF",
    );
    notice.insert_context_field("filename", file_name);
    notice.insert_context_field("lineEnding", kind);
    notice.insert_context_field("rowNumber", row_number);
    notice.field_order = vec!["filename".into(), "lineEnding".into(), "rowNumber".into()];
    notice
}

/// Bytes of a field kept for `parsedContent` and header names. univocity
/// never holds more than `maxCharsPerColumn` (4096) characters, at most four
/// UTF-8 bytes each; capping here keeps a single huge quoted value (allowed
/// for `areas.txt`, or just malformed) from growing the buffer without bound.
const MAX_FIELD_BYTES: usize = 4096 * 4;

/// `areas.txt` lifts univocity's column limit (`maxCharsPerColumn = -1`);
/// every other table keeps the 4096 default.
fn max_chars_per_column(file_name: &str) -> i64 {
    if file_name.eq_ignore_ascii_case("areas.txt") {
        -1
    } else {
        4096
    }
}

fn parser_configuration(file_name: &str) -> String {
    format!("Parser Configuration: CsvParserSettings:\n\tAuto configuration enabled=true\n\tAuto-closing enabled=true\n\tAutodetect column delimiter=false\n\tAutodetect quotes=false\n\tColumn reordering enabled=true\n\tDelimiters for detection=null\n\tEmpty value=null\n\tEscape unquoted values=false\n\tHeader extraction enabled=true\n\tHeaders=null\n\tIgnore leading whitespaces=true\n\tIgnore leading whitespaces in quotes=false\n\tIgnore trailing whitespaces=true\n\tIgnore trailing whitespaces in quotes=false\n\tInput buffer size=1048576\n\tInput reading on separate thread=false\n\tKeep escape sequences=false\n\tKeep quotes=false\n\tLength of content displayed on error=-1\n\tLine separator detection enabled=false\n\tMaximum number of characters per column={max_chars}\n\tMaximum number of columns=512\n\tNormalize escaped line separators=true\n\tNull value=null\n\tNumber of records to read=all\n\tProcessor=none\n\tRestricting data in exceptions=false\n\tRowProcessor error handler=null\n\tSelected fields=none\n\tSkip bits as whitespace=true\n\tSkip empty lines=true\n\tUnescaped quote handling=RAISE_ERRORFormat configuration:\n\tCsvFormat:\n\t\tComment character=#\n\t\tField delimiter=,\n\t\tLine separator (normalized)=\\n\n\t\tLine separator sequence=\\n\n\t\tQuote character=\"\n\t\tQuote escape character=\"\n\t\tQuote escape escape character=null", max_chars = max_chars_per_column(file_name))
}

fn parser_state(line: u64, column: u64, record: u64, chars: u64, headers: &[String]) -> String {
    let mut state = format!("Internal state when error was thrown: line={line}, column={column}, record={record}, charIndex={chars}");
    if !headers.is_empty() {
        state.push_str(&format!(", headers=[{}]", headers.join(", ")));
    }
    state
}

fn unescaped_quote_notice(
    file_name: &str,
    quote: &UnescapedQuote,
    headers: &[String],
) -> ValidationNotice {
    let mut state = parser_state(
        quote.line_index,
        quote.column_index,
        quote.record,
        quote.char_index,
        headers,
    );
    state.push_str(&format!(", content parsed={}", quote.parsed_content));
    let reason = if quote.unexpected.is_empty() {
        "Unescaped quote character '\"' inside quoted value of CSV field. To allow unescaped quotes, set 'parseUnescapedQuotes' to 'true' in the CSV parser settings. Cannot parse CSV input.".to_owned()
    } else {
        format!("Unexpected character '{}' following quoted value of CSV field. Expecting ','. Cannot parse CSV input.",String::from_utf8_lossy(&quote.unexpected))
    };
    let message = format!(
        "com.univocity.parsers.common.TextParsingException - {reason}\n{state}\n{}\n{state}",
        parser_configuration(file_name),
    );
    parse_error_notice(
        file_name,
        quote.char_index,
        quote.column_index,
        quote.line_index,
        message,
        &quote.parsed_content,
    )
}

fn parse_error_notice(
    file_name: &str,
    char_index: u64,
    column_index: u64,
    line_index: u64,
    message: String,
    parsed_content: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        NOTICE_CODE_CSV_PARSE_ERROR,
        NoticeSeverity::Error,
        message.clone(),
    );
    notice.insert_context_field("charIndex", char_index);
    notice.insert_context_field("columnIndex", column_index);
    notice.insert_context_field("filename", file_name);
    notice.insert_context_field("lineIndex", line_index);
    notice.insert_context_field("message", message);
    notice.insert_context_field("parsedContent", parsed_content);
    notice.field_order = vec![
        "charIndex".into(),
        "columnIndex".into(),
        "filename".into(),
        "lineIndex".into(),
        "message".into(),
        "parsedContent".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_limit_counts_fields_in_headers_and_rows_across_chunks() {
        let allowed = vec![r#""a,b""#; MAX_COLUMNS].join(",");
        let overflow = format!("{allowed},last");
        assert!(!scan(allowed.as_bytes()).parse_failed());

        for suffix in ["", "\n"] {
            for prefix in ["", "stop_id\nvalue\n"] {
                let data = format!("{prefix}{overflow}{suffix}");
                let mut scanner = CsvByteScanner::new();
                for chunk in data.as_bytes().chunks(13) {
                    scanner.push(chunk);
                }
                let scan = scanner.finish(true);
                let limit = scan.column_limit.as_ref().unwrap();
                assert_eq!(limit.in_header, prefix.is_empty());
                assert_eq!(limit.line_index, if prefix.is_empty() { 1 } else { 3 });
                assert_eq!(limit.char_index, data.len() as u64);

                let mut table = CsvTable {
                    headers: vec!["name".into()],
                    rows: vec!["value"],
                    row_numbers: vec![2],
                };
                let mut notices = NoticeContainer::new();
                scan.apply("stops.txt", &mut table, &mut notices);
                assert!(table.rows.is_empty());
                let notice = notices.iter().next().unwrap();
                assert_eq!(notice.code, NOTICE_CODE_CSV_PARSE_ERROR);
                assert_eq!(notice.context["columnIndex"], (MAX_COLUMNS + 1) as u64);
                let message = notice.context["message"].as_str().unwrap();
                assert!(message.starts_with("java.lang.ArrayIndexOutOfBoundsException - Index 512 out of bounds for length 512"));
                assert_eq!(message.contains("headers=["), !prefix.is_empty());
                if !prefix.is_empty() {
                    assert!(message.ends_with("headers=[stop_id]"));
                }
            }
        }
    }

    fn ending(data: &str) -> Option<(u64, &'static str)> {
        scan(data.as_bytes()).invalid_line_ending
    }

    #[test]
    fn identifies_character_after_whitespace_across_buffers() {
        let data = "name\n\"stop\" Еnd".as_bytes();
        for split in 0..=data.len() {
            let mut scanner = CsvByteScanner::new();
            scanner.push(&data[..split]);
            scanner.push(&data[split..]);
            let error = scanner.finish(true).unescaped_quote.unwrap();
            let notice = unescaped_quote_notice("stops.txt", &error, &[]);
            assert!(notice.context["message"]
                .as_str()
                .unwrap()
                .contains("Unexpected character 'Е' following quoted value"));
        }
    }

    #[test]
    fn shape_line_numbers_skip_blank_runs_and_rejected_rows() {
        let scan = scan(b"header\r\n1\r\n\r\n\r\n2\r\n3\r\n\r\n4");
        let mut rows = [2, 4, 5];
        scan.blanks.locate_shapes("shapes.txt", &mut rows);
        assert_eq!(rows, [2, 6, 8]);
        assert_eq!(scan.blanks.0.len(), 2);
    }

    #[test]
    fn accepts_lf_and_crlf() {
        assert_eq!(ending("a,b\n1,2\n"), None);
        assert_eq!(ending("a,b\r\n1,2\r\n"), None);
        assert_eq!(ending("a,b\r\n1,2"), None);
    }

    #[test]
    fn reports_first_cr_line_ending() {
        assert_eq!(ending("a,b\n1,2\r3,4\r5,6\n"), Some((2, "CR")));
        assert_eq!(ending("a,b\r1,2\r"), Some((1, "CR")));
        assert_eq!(ending("a,b\n1,2\r"), Some((2, "CR")));
        assert_eq!(ending("a,b\n1,\r2\n"), Some((2, "CR")));
    }

    #[test]
    fn reports_crcrlf() {
        assert_eq!(ending("a,b\n1,2\n3,4\r\r\n"), Some((3, "CRCRLF")));
        assert_eq!(ending("a,b\r\r\r\n"), Some((1, "CRCRLF")));
    }

    #[test]
    fn trailing_cr_is_only_judged_at_eof() {
        let mut scanner = CsvByteScanner::new();
        scanner.push(b"a,b\n1,2\r");
        assert_eq!(scanner.finish(false).invalid_line_ending, None);
    }

    #[test]
    fn huge_quoted_value_keeps_a_bounded_buffer() {
        let mut data = b"stop_id,stop_name\ns1,\"".to_vec();
        data.extend(std::iter::repeat_n(b'x', 1_000_000));
        data.extend_from_slice(b"\" y\n");
        let report = scan(&data);
        let quote = report
            .unescaped_quote
            .expect("stray byte after closing quote");
        assert_eq!(quote.parsed_content.len(), MAX_FIELD_BYTES);
    }

    #[test]
    fn chunking_does_not_matter() {
        let data = b"stop_id,stop_name\ns1,\"Main \"Street\" Stop\"\r\r\n";
        let whole = scan(data);
        let mut scanner = CsvByteScanner::new();
        for byte in data {
            scanner.push(std::slice::from_ref(byte));
        }
        let chunked = scanner.finish(true);
        assert_eq!(whole.unescaped_quote, chunked.unescaped_quote);
        assert_eq!(whole.invalid_line_ending, chunked.invalid_line_ending);
    }

    fn quote(data: &str) -> Option<UnescapedQuote> {
        scan(data.as_bytes()).unescaped_quote
    }

    const HEADER: &str = "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station,stop_timezone\nstop1,First Stop,40.7128,-74.0060,0,,\n";

    /// The scan of the bytes behind it goes on from these numbers.
    #[cfg(feature = "parallel")]
    #[test]
    fn a_clean_scan_is_the_scan_of_bytes_with_nothing_to_report() {
        for (text, lines, records) in [
            ("", 0, 0),
            ("1,2\n", 1, 1),
            ("1,\"2, 3\"\r\n\n4,\u{e9}\u{1f68c}\n", 3, 2),
        ] {
            let mut scanner = CsvByteScanner::resume(false);
            scanner.push(text.as_bytes());
            let clean = CsvByteScanner::clean(text.as_bytes(), lines, records);
            assert_eq!(format!("{clean:?}"), format!("{scanner:?}"));
            assert_eq!(clean.lines(), lines);
        }
    }

    #[test]
    fn locates_unescaped_quote_like_univocity() {
        // Positions taken from the canonical v9.0.1 jar on the same input.
        let data = format!("{HEADER}stop2,\"Main \"Street\" Stop\",40.7138,-74.0050,0,,\n");
        let found = quote(&data).expect("unescaped quote");
        assert_eq!(found.column_index, 1);
        assert_eq!(found.line_index, 2);
        assert_eq!(found.record, 1);
        assert_eq!(found.parsed_content, "Main ");
        assert_eq!(
            found.char_index,
            (HEADER.len() + "stop2,\"Main \"S".len()) as u64
        );

        let data = format!("{HEADER}stop2,\"Main Street\" x,40.7138,-74.0050,0,,\n");
        let found = quote(&data).expect("stray byte after closing quote");
        assert_eq!(found.parsed_content, "Main Street");
        assert_eq!(
            found.char_index,
            (HEADER.len() + "stop2,\"Main Street\" x".len()) as u64
        );
    }

    #[test]
    fn accepts_well_formed_quotes() {
        assert_eq!(
            quote(&format!("{HEADER}s,\"Main \"\"Street\"\" Stop\",1\n")),
            None
        );
        assert_eq!(quote(&format!("{HEADER}s,\"Main Street\"   ,1\n")), None);
        assert_eq!(quote(&format!("{HEADER}s,Main \"Street\" Stop,1\n")), None);
        assert_eq!(quote(&format!("{HEADER}s,\"multi\nline\",1\r\n")), None);
        assert_eq!(quote(&format!("{HEADER}s,\"quoted\"\r\n")), None);
    }

    #[test]
    fn headers_are_collected_for_the_message() {
        let report = scan(b"\xEF\xBB\xBF a , \"b\" ,c\n1,\"x\"y,3\n");
        assert_eq!(report.headers, vec!["a", "b", "c"]);
        let quote = report.unescaped_quote.expect("quote");
        assert_eq!(quote.record, 0);
        assert_eq!(quote.line_index, 1);
    }

    #[test]
    fn a_broken_row_behind_a_rejected_header_is_not_reported() {
        let codes = |data: &str| -> Vec<String> {
            let mut table = CsvTable::<u32> {
                headers: Vec::new(),
                rows: vec![1],
                row_numbers: vec![2],
            };
            let mut notices = NoticeContainer::new();
            scan(data.as_bytes()).apply("levels.txt", &mut table, &mut notices);
            assert!(table.rows.is_empty());
            notices.iter().map(|notice| notice.code.clone()).collect()
        };

        // Checked against the canonical v9.0.1 jar.
        let too_wide = format!("{}\n", ["x"; MAX_COLUMNS + 1].join(","));
        for broken in ["1,\"Main \"Street\"\"\n", too_wide.as_str()] {
            // A column is missing, comes twice, or has no name.
            for header in [
                "  ",
                "id,level_index",
                "level_id,level_index,level_id",
                "level_id,level_index,",
            ] {
                let only_rows = format!("{header}\n{broken}");
                assert!(codes(&only_rows).is_empty(), "{header}");
                // The line endings are checked all the same.
                let bad_ending = format!("{header}\n1,2\n{broken}1,2\r\r\n");
                assert_eq!(codes(&bad_ending), [NOTICE_CODE_INVALID_LINE_ENDING]);
            }
            let good_header = format!("level_id,level_index\n{broken}");
            assert_eq!(codes(&good_header), [NOTICE_CODE_CSV_PARSE_ERROR]);
            let double_bom = format!("\u{feff}\u{feff}{good_header}");
            assert_eq!(codes(&double_bom), [NOTICE_CODE_CSV_PARSE_ERROR]);
            // Here the header itself cannot be read.
            assert_eq!(codes(broken), [NOTICE_CODE_CSV_PARSE_ERROR]);
        }
    }

    #[test]
    fn apply_drops_entities_and_later_row_notices() {
        let report =
            scan(format!("{HEADER}stop2,b,1\nstop3,\"Main \"Street\"\",1\nstop4,x,1\n").as_bytes());
        let mut table = CsvTable::<u32> {
            headers: vec!["stop_id".into()],
            rows: vec![1, 2, 3, 4],
            row_numbers: vec![2, 3, 4, 5],
        };
        // Checked against the canonical v9.0.1 jar: it validates every row
        // before the failing one (row 4 here) except the last.
        for (row, kept) in [(2, true), (3, false), (4, false), (5, false)] {
            let in_context = ValidationNotice::new("x", NoticeSeverity::Warning, "x")
                .with_context_field("csvRowNumber", row);
            let in_location = ValidationNotice::new("x", NoticeSeverity::Warning, "x")
                .with_location("stops.txt", "stop_name", row);
            assert_eq!(report.keeps(&in_context), kept, "row {row}");
            assert_eq!(report.keeps(&in_location), kept, "row {row}");
        }

        let mut notices = NoticeContainer::new();
        report.apply("stops.txt", &mut table, &mut notices);
        assert!(table.rows.is_empty());
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, NOTICE_CODE_CSV_PARSE_ERROR);
        assert!(notice
            .message
            .contains("headers=[stop_id, stop_name, stop_lat"));
        assert!(notice
            .message
            .contains("Maximum number of characters per column=4096"));
    }
}
