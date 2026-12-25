//! Sets of interned strings.

use gtfs_guru_model::StringId;

/// A set of ids from the string pool.
///
/// Ids of a pool lie close together. One bit for each of them takes less room
/// and time than a hash set when most rows of a table have to be looked at.
#[derive(Debug, Default)]
pub(crate) struct IdSet {
    /// As long as the largest id in the set needs.
    words: Vec<u64>,
}

impl IdSet {
    /// Returns whether the id is new to the set.
    pub(crate) fn insert(&mut self, id: StringId) -> bool {
        let (word, bit) = place(id);
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        let is_new = self.words[word] & bit == 0;
        self.words[word] |= bit;
        is_new
    }

    pub(crate) fn contains(&self, id: StringId) -> bool {
        let (word, bit) = place(id);
        self.words.get(word).is_some_and(|word| word & bit != 0)
    }
}

fn place(id: StringId) -> (usize, u64) {
    (id.0 as usize / 64, 1 << (id.0 % 64))
}

impl FromIterator<StringId> for IdSet {
    fn from_iter<I: IntoIterator<Item = StringId>>(ids: I) -> Self {
        let mut set = Self::default();
        for id in ids {
            set.insert(id);
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_what_was_inserted() {
        let ids = [200, 0, 63, 64, 63, 1];
        let mut set = IdSet::default();
        let new = ids.map(|id| set.insert(StringId(id)));
        assert_eq!(new, [true, true, true, true, false, true]);
        let collected: IdSet = ids.map(StringId).into_iter().collect();
        for id in 0..1000 {
            assert_eq!(set.contains(StringId(id)), ids.contains(&id), "{id}");
            assert_eq!(collected.contains(StringId(id)), ids.contains(&id), "{id}");
        }
    }
}
