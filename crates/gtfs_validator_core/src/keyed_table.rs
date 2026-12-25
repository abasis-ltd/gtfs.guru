//! Tables whose rows are found by their id.

use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

use gtfs_guru_model::{Route, Stop, StringId, Trip};
use rustc_hash::FxHashMap;

use crate::CsvTable;

/// A row other rows refer to by an id.
pub trait KeyedRow {
    fn key(&self) -> StringId;
}

impl KeyedRow for Route {
    fn key(&self) -> StringId {
        self.route_id
    }
}

impl KeyedRow for Stop {
    fn key(&self) -> StringId {
        self.stop_id
    }
}

impl KeyedRow for Trip {
    fn key(&self) -> StringId {
        self.trip_id
    }
}

/// A [`CsvTable`] that finds its rows by id.
///
/// The index is made when a row is first looked for, and again after a
/// change. All rules share it: a map in each of them takes more memory than
/// the table.
#[derive(Debug, Clone)]
pub struct KeyedTable<T> {
    table: CsvTable<T>,
    index: OnceLock<RowIndex>,
}

#[derive(Debug, Clone)]
struct RowIndex {
    /// By id, the position of its first row plus one.
    first: Vec<u32>,
    /// Position of the last row of every id that has several.
    last: FxHashMap<StringId, u32>,
}

impl<T: KeyedRow> KeyedTable<T> {
    /// The first row with this id. No row has the blank one.
    pub fn by_id(&self, id: StringId) -> Option<&T> {
        self.position(id).map(|position| &self.table.rows[position])
    }

    /// Where the first row with this id is.
    pub fn position(&self, id: StringId) -> Option<usize> {
        let first = *self.index().first.get(id.0 as usize)?;
        (first as usize).checked_sub(1)
    }

    /// Where the last row with this id is.
    pub fn last_position(&self, id: StringId) -> Option<usize> {
        match self.index().last.get(&id) {
            Some(&last) => Some(last as usize),
            None => self.position(id),
        }
    }

    /// Whether an id is on more than one row.
    pub fn has_repeated_ids(&self) -> bool {
        !self.index().last.is_empty()
    }

    fn index(&self) -> &RowIndex {
        // Not on the thread pool: the rules that wait for this block it.
        self.index.get_or_init(|| {
            let ids = || self.table.rows.iter().map(KeyedRow::key);
            let size = ids().map(|id| id.0 as usize + 1).max().unwrap_or(0);
            let mut index = RowIndex {
                first: vec![0; size],
                last: FxHashMap::default(),
            };
            for (position, id) in (0..).zip(ids()).filter(|(_, id)| id.0 != 0) {
                let first = &mut index.first[id.0 as usize];
                if *first == 0 {
                    *first = position + 1;
                } else {
                    index.last.insert(id, position);
                }
            }
            index
        })
    }
}

impl<T> Default for KeyedTable<T> {
    fn default() -> Self {
        CsvTable::default().into()
    }
}

impl<T> From<CsvTable<T>> for KeyedTable<T> {
    fn from(table: CsvTable<T>) -> Self {
        Self {
            table,
            index: OnceLock::new(),
        }
    }
}

impl<T> Deref for KeyedTable<T> {
    type Target = CsvTable<T>;

    fn deref(&self) -> &CsvTable<T> {
        &self.table
    }
}

impl<T> DerefMut for KeyedTable<T> {
    fn deref_mut(&mut self) -> &mut CsvTable<T> {
        self.index.take();
        &mut self.table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(id: u32) -> Route {
        Route {
            route_id: StringId(id),
            ..Default::default()
        }
    }

    #[test]
    fn finds_first_and_last_rows_after_changes_too() {
        let mut routes: KeyedTable<Route> = CsvTable {
            rows: vec![route(5), route(0), route(3), route(5), route(5)],
            ..Default::default()
        }
        .into();
        let find = |routes: &KeyedTable<Route>, id| {
            let id = StringId(id);
            (routes.position(id), routes.last_position(id))
        };
        assert_eq!(find(&routes, 5), (Some(0), Some(4)));
        assert_eq!(find(&routes, 3), (Some(2), Some(2)));
        assert_eq!(find(&routes, 0), (None, None));
        assert_eq!(find(&routes, 4), (None, None));
        assert_eq!(find(&routes, 9), (None, None));
        assert!(routes.has_repeated_ids());

        routes.rows.truncate(3);
        routes.rows[0].route_id = StringId(9);
        assert_eq!(find(&routes, 5), (None, None));
        assert_eq!(
            routes.by_id(StringId(9)).map(|route| route.route_id.0),
            Some(9)
        );
        assert!(!routes.has_repeated_ids());
    }
}
