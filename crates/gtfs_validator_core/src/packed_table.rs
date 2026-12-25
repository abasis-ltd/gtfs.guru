//! Tables that keep their rows in a compact form.

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

use crate::CsvTable;

/// The compact form of the rows of a [`PackedTable`].
pub trait PackedRows: Sized {
    type Row;

    /// Packs the rows of a table. Rules may call this from the thread pool
    /// while others wait for the result, so it must not use the pool itself.
    fn pack(table: &CsvTable<Self::Row>) -> Self;

    /// The rows and their CSV row numbers in the order of the file.
    fn unpack(&self) -> (Vec<Self::Row>, Vec<u64>);

    fn row_count(&self) -> usize;
}

/// A [`CsvTable`] that keeps its rows in a compact form.
///
/// It reads and changes like the table it stands for: `rows`, `row_numbers`
/// and `row_number` are all there. The first use of one of them writes out
/// every row and keeps them, which takes many times the memory of the compact
/// form. Whatever goes over a whole large feed should use [`Self::packed`].
///
/// Changing the table drops the compact form; it is made again when asked for.
pub struct PackedTable<P: PackedRows> {
    /// Only looked at until there is a `table`.
    packed_headers: Vec<String>,
    packed: OnceLock<P>,
    table: OnceLock<CsvTable<P::Row>>,
}

impl<P: PackedRows> PackedTable<P> {
    /// Packs a table and lets go of its rows.
    pub fn pack(table: CsvTable<P::Row>) -> Self {
        let packed = P::pack(&table);
        Self::from_packed(table.headers, packed)
    }

    pub(crate) fn from_packed(headers: Vec<String>, packed: P) -> Self {
        Self {
            packed_headers: headers,
            packed: OnceLock::from(packed),
            table: OnceLock::new(),
        }
    }

    pub fn headers(&self) -> &[String] {
        self.table
            .get()
            .map_or(&self.packed_headers, |table| &table.headers)
    }

    /// Number of rows, whether they are written out or not.
    pub fn len(&self) -> usize {
        match (self.packed.get(), self.table.get()) {
            (Some(packed), _) => packed.row_count(),
            (None, Some(table)) => table.rows.len(),
            (None, None) => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn packed(&self) -> &P {
        self.packed.get_or_init(|| match self.table.get() {
            Some(table) => P::pack(table),
            None => P::pack(&CsvTable::default()),
        })
    }

    /// Whether every row is held as well, because something asked for them.
    pub fn is_written_out(&self) -> bool {
        self.table.get().is_some()
    }

    fn written_out(&self) -> &CsvTable<P::Row> {
        self.table.get_or_init(|| {
            let (rows, row_numbers) = self.packed.get().map(P::unpack).unwrap_or_default();
            CsvTable {
                headers: self.packed_headers.clone(),
                rows,
                row_numbers,
            }
        })
    }
}

impl<P: PackedRows> Default for PackedTable<P> {
    fn default() -> Self {
        Self {
            packed_headers: Vec::new(),
            packed: OnceLock::new(),
            table: OnceLock::new(),
        }
    }
}

impl<P: PackedRows> From<CsvTable<P::Row>> for PackedTable<P> {
    fn from(table: CsvTable<P::Row>) -> Self {
        Self {
            packed_headers: Vec::new(),
            packed: OnceLock::new(),
            table: OnceLock::from(table),
        }
    }
}

impl<P: PackedRows> Deref for PackedTable<P> {
    type Target = CsvTable<P::Row>;

    fn deref(&self) -> &Self::Target {
        self.written_out()
    }
}

impl<P: PackedRows> DerefMut for PackedTable<P> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.written_out();
        self.packed.take();
        self.table.get_mut().expect("written out above")
    }
}

impl<P: PackedRows + Clone> Clone for PackedTable<P>
where
    P::Row: Clone,
{
    fn clone(&self) -> Self {
        Self {
            packed_headers: self.packed_headers.clone(),
            packed: self.packed.clone(),
            table: self.table.clone(),
        }
    }
}

impl<P: PackedRows + fmt::Debug> fmt::Debug for PackedTable<P>
where
    P::Row: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackedTable")
            .field("headers", &self.headers())
            .field("packed", &self.packed)
            .field("table", &self.table)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts how often a row follows itself.
    #[derive(Debug, Clone, PartialEq)]
    struct Repeats(Vec<(u8, usize)>);

    impl PackedRows for Repeats {
        type Row = u8;

        fn pack(table: &CsvTable<u8>) -> Self {
            let runs = table.rows.chunk_by(|a, b| a == b);
            Self(runs.map(|run| (run[0], run.len())).collect())
        }

        fn unpack(&self) -> (Vec<u8>, Vec<u64>) {
            let rows: Vec<u8> = self
                .0
                .iter()
                .flat_map(|&(row, count)| std::iter::repeat_n(row, count))
                .collect();
            let numbers = (0..rows.len() as u64).map(|index| index + 2).collect();
            (rows, numbers)
        }

        fn row_count(&self) -> usize {
            self.0.iter().map(|(_, count)| count).sum()
        }
    }

    #[test]
    fn reads_like_the_table_and_writes_it_out_only_then() {
        let table = PackedTable::from_packed(vec!["a".into()], Repeats(vec![(7, 2), (8, 1)]));
        assert_eq!((table.len(), table.headers()), (3, &["a".to_string()][..]));
        assert!(!table.is_written_out());

        assert_eq!(table.rows, [7, 7, 8]);
        assert_eq!(table.row_number(2), 4);
        assert_eq!(table.headers, ["a"]);
        assert!(table.is_written_out());
        assert_eq!(table.clone().rows, [7, 7, 8]);
    }

    #[test]
    fn a_change_reaches_the_compact_form() {
        let mut table = PackedTable::from_packed(vec!["a".into()], Repeats(vec![(7, 2)]));
        table.rows.push(9);
        table.headers.push("b".into());
        assert_eq!(table.packed(), &Repeats(vec![(7, 2), (9, 1)]));
        assert_eq!((table.len(), table.headers().len()), (3, 2));
    }

    #[test]
    fn nothing_is_an_empty_table() {
        let table = PackedTable::<Repeats>::default();
        assert!(table.is_empty() && table.headers().is_empty());
        assert_eq!(table.packed(), &Repeats(Vec::new()));
        assert!(table.rows.is_empty());
    }
}
