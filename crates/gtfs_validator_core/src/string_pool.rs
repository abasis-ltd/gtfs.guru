//! The strings of a feed, each kept once and passed around as a number.

use std::fmt;
use std::hash::BuildHasher;
use std::sync::{Arc, RwLock};

use gtfs_guru_model::StringId;
use hashbrown::hash_table::{Entry, HashTable};

// Browser validation runs entirely on the user's device, so a fast
// deterministic hasher is appropriate there. Native web services retain
// RandomState's hash-flood resistance.
#[cfg(target_arch = "wasm32")]
type StringPoolHasher = rustc_hash::FxBuildHasher;
#[cfg(not(target_arch = "wasm32"))]
type StringPoolHasher = std::collections::hash_map::RandomState;

/// Threads can add strings to different shards at the same time. A build
/// without threads has one, so that ids count the strings as they come in.
const SHARDS: usize = if cfg!(feature = "parallel") { 64 } else { 1 };

const POISONED: &str = "adding a string does not panic";

#[derive(Clone)]
pub struct StringPool {
    inner: Arc<StringPoolInner>,
}

struct StringPoolInner {
    hasher: StringPoolHasher,
    shards: [RwLock<Shard>; SHARDS],
}

/// Strings back to back in one text. That spares each of them a block of
/// memory of its own, and a second copy as the key of a map.
#[derive(Default)]
struct Shard {
    text: String,
    /// Where every string ends in `text`.
    ends: Vec<u32>,
    /// Positions in `ends`, by the hash of the string.
    table: HashTable<u32>,
}

impl Shard {
    fn get(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)?;
        Some(string_at(&self.text, &self.ends, index, end))
    }

    fn find(&self, hash: u64, value: &str) -> Option<u32> {
        let is_value = |&index: &u32| self.get(index as usize) == Some(value);
        self.table.find(hash, is_value).copied()
    }

    fn insert(&mut self, hash: u64, value: &str, hasher: &StringPoolHasher) -> u32 {
        let Self { text, ends, table } = self;
        let get = |&index: &u32| {
            let index = index as usize;
            string_at(text, ends, index, ends[index])
        };
        match table.entry(
            hash,
            |index| get(index) == value,
            |index| hasher.hash_one(get(index)),
        ) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let index = ends.len() as u32;
                text.push_str(value);
                ends.push(u32::try_from(text.len()).expect("less than 4 GiB of text in a shard"));
                entry.insert(index);
                index
            }
        }
    }
}

fn string_at<'a>(text: &'a str, ends: &[u32], index: usize, end: u32) -> &'a str {
    let start = index.checked_sub(1).map_or(0, |previous| ends[previous]);
    &text[start as usize..end as usize]
}

impl fmt::Debug for StringPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StringPool").finish_non_exhaustive()
    }
}

impl Default for StringPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StringPool {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(StringPoolInner {
                hasher: StringPoolHasher::default(),
                shards: std::array::from_fn(|_| RwLock::default()),
            }),
        }
    }

    pub fn intern(&self, s: &str) -> StringId {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return StringId(0);
        }
        let (hash, shard) = self.place(trimmed);
        let lock = &self.inner.shards[shard];
        // Nearly every string is there already, and readers do not wait for
        // each other.
        let known = lock.read().expect(POISONED).find(hash, trimmed);
        let index = known.unwrap_or_else(|| {
            let mut strings = lock.write().expect(POISONED);
            strings.insert(hash, trimmed, &self.inner.hasher)
        });
        string_id(shard, index)
    }

    /// Look up an existing ID without interning an external reference.
    pub fn lookup(&self, value: &str) -> Option<StringId> {
        let (hash, shard) = self.place(value);
        let strings = self.inner.shards[shard].read().expect(POISONED);
        Some(string_id(shard, strings.find(hash, value)?))
    }

    /// The hash of a string and the shard it belongs to.
    fn place(&self, value: &str) -> (u64, usize) {
        let hash = self.inner.hasher.hash_one(value);
        // The table of a shard goes by the lowest and the highest bits.
        (hash, (hash >> 32) as usize % SHARDS)
    }

    /// Calls `f` with the string behind `id`, sparing the copy
    /// [`Self::resolve`] makes. `f` must not use the pool.
    pub(crate) fn with_resolved<R>(&self, id: StringId, f: impl FnOnce(&str) -> R) -> R {
        let Some(place) = (id.0 as usize).checked_sub(1) else {
            return f("");
        };
        let strings = self.inner.shards[place % SHARDS].read().expect(POISONED);
        f(strings.get(place / SHARDS).unwrap_or(""))
    }

    pub fn resolve(&self, id: StringId) -> String {
        self.with_resolved(id, str::to_owned)
    }
}

fn string_id(shard: usize, index: u32) -> StringId {
    let id = u64::from(index) * SHARDS as u64 + shard as u64 + 1;
    StringId(u32::try_from(id).expect("less than four billion strings"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "parallel")]
    use rayon::prelude::*;

    #[test]
    fn test_string_pool_basic() {
        let pool = StringPool::new();
        let id1 = pool.intern("test");
        let id2 = pool.intern("test");
        let id3 = pool.intern("other");

        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        assert_eq!(pool.resolve(id1), "test");
        assert_eq!(pool.resolve(id3), "other");
        assert_eq!(pool.resolve(StringId(0)), "");
    }

    #[test]
    fn finds_every_string_it_was_given() {
        let pool = StringPool::new();
        let text = |number: usize| "é-".repeat(number % 40) + &number.to_string();
        let ids: Vec<StringId> = (0..20_000)
            .map(|number| pool.intern(&text(number)))
            .collect();
        for (number, &id) in ids.iter().enumerate() {
            let text = text(number);
            assert_eq!(pool.resolve(id), text);
            assert_eq!(pool.lookup(&text), Some(id));
            assert_eq!(pool.intern(&format!(" {text}\t")), id);
        }
        let mut distinct = ids;
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 20_000);
        // Tables are indexed by id.
        assert!(distinct[0].0 > 0 && distinct[19_999].0 < 40_000);
    }

    #[test]
    fn unknown_strings_and_ids_are_not_added() {
        let pool = StringPool::new();
        assert_eq!(pool.intern(" "), StringId(0));
        let id = pool.intern("known");
        for value in ["", " ", "unknown", " known"] {
            assert_eq!(pool.lookup(value), None);
        }
        assert_eq!(pool.lookup("known"), Some(id));
        assert_eq!(pool.resolve(StringId(id.0 + SHARDS as u32)), "");
        assert_eq!(pool.resolve(StringId(u32::MAX)), "");
    }

    #[test]
    #[cfg(feature = "parallel")]
    fn test_string_pool_parallel() {
        let pool = StringPool::new();
        let ids: Vec<StringId> = (0..100_000)
            .into_par_iter()
            .map(|i| {
                let s = format!("string_{}", i % 5_000);
                let id = pool.intern(&s);
                assert_eq!(pool.resolve(id), s);
                id
            })
            .collect();
        assert!((5_000..ids.len()).all(|i| ids[i] == ids[i - 5_000]));
    }
}
