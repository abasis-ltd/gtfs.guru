//! Reproduces the iteration order of the canonical validator's Java hash maps.
//!
//! Several canonical validators iterate a `java.util.HashMap` (for example
//! `GtfsStopTimeTableContainer.byTripIdAsMap()`), so the order of their
//! notices, and hence the capped sample a report keeps, follows Java's hash
//! layout rather than file order. These helpers replay that layout.

use std::cmp::Reverse;
use std::hash::Hash;

use rustc_hash::FxHashMap;

/// Order in which a `java.util.HashMap` created with Guava's
/// `Maps.newHashMapWithExpectedSize(12)` (initial table of 16 buckets, which is
/// also what `ArrayListMultimap.create()` and the canonical `ColumnDictionary`
/// use) iterates keys that were inserted in `keys_in_insertion_order`.
///
/// Bins are kept as insertion-ordered lists; Java only treeifies a bin once the
/// table has at least 64 buckets and the bin holds 8 or more keys, which needs
/// pathological hash collisions.
pub(crate) fn java_hashmap_iteration_order<T: Copy>(
    keys_in_insertion_order: &[T],
    hash: impl Fn(&T) -> i32,
) -> Vec<T> {
    // Java doubles the table whenever an insertion takes it past the load
    // factor. Doubling splits every bin in two and keeps the order within, so
    // the final layout is the keys in insertion order, binned once by the
    // final capacity.
    let capacity = java_table_capacity(keys_in_insertion_order.len());
    let mut order: Vec<(u32, u32)> = keys_in_insertion_order
        .iter()
        .enumerate()
        .map(|(index, key)| (java_bucket(hash(key), capacity), index as u32))
        .collect();
    order.sort_unstable();
    order
        .into_iter()
        .map(|(_, index)| keys_in_insertion_order[index as usize])
        .collect()
}

/// The groups `Collectors.groupingBy` makes of a stream of keys and values, in
/// the order its `java.util.HashMap` iterates them.
///
/// The collector fills the map with `computeIfAbsent`. In contrast to `put`,
/// which `java_hashmap_iteration_order` replays, this puts a new key at the
/// front of its bin, and it doubles a table that is past the load factor only
/// at the start of the next call. So the last element never makes it grow.
pub(crate) fn java_grouping_by<K: Copy + Eq + Hash, V>(
    elements: impl IntoIterator<Item = (K, V)>,
    hash: impl Fn(&K) -> i32,
) -> Vec<(K, Vec<V>)> {
    let mut positions: FxHashMap<K, usize> = FxHashMap::default();
    let mut groups: Vec<(K, Vec<V>)> = Vec::new();
    let mut keys_before_last = 0;
    for (key, value) in elements {
        keys_before_last = groups.len();
        let position = *positions.entry(key).or_insert(groups.len());
        if position == groups.len() {
            groups.push((key, Vec::new()));
        }
        groups[position].1.push(value);
    }

    let capacity = java_table_capacity(keys_before_last);
    let mut groups: Vec<_> = groups
        .into_iter()
        .enumerate()
        .map(|(position, group)| {
            let bucket = java_bucket(hash(&group.0), capacity);
            ((bucket, Reverse(position)), group)
        })
        .collect();
    groups.sort_unstable_by_key(|(place, _)| *place);
    groups.into_iter().map(|(_, group)| group).collect()
}

/// The number of buckets of a table that started with 16 and grew with its
/// keys, at a load factor of 0.75.
fn java_table_capacity(keys: usize) -> usize {
    let mut capacity = 16usize;
    while keys > capacity / 4 * 3 {
        capacity *= 2;
    }
    capacity
}

fn java_bucket(hash: i32, capacity: usize) -> u32 {
    (capacity - 1) as u32 & java_spread_hash(hash)
}

fn java_spread_hash(hash: i32) -> u32 {
    let h = hash as u32;
    h ^ (h >> 16)
}

/// `java.lang.String.hashCode()`.
pub(crate) fn java_string_hash(value: &str) -> i32 {
    let mut hash: i32 = 0;
    for code_unit in value.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(code_unit as i32);
    }
    hash
}

/// `java.lang.Long.hashCode()`.
pub(crate) fn java_long_hash(value: u64) -> i32 {
    let mixed = value ^ (value >> 32);
    (mixed as u32) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_hash_matches_java() {
        assert_eq!(java_string_hash(""), 0);
        assert_eq!(java_string_hash("a"), 97);
        assert_eq!(java_string_hash("trip1"), 110_629_036);
    }

    #[test]
    fn small_map_iterates_by_bucket_then_insertion() {
        // "b" (98) lands in bucket 2, "a" (97) in bucket 1, "q" (113) in
        // bucket 1 after "a": Java iterates a, q, b.
        let keys = ["b", "a", "q"];
        let order = java_hashmap_iteration_order(&keys, |key| java_string_hash(key));
        assert_eq!(order, vec!["a", "q", "b"]);
    }

    #[test]
    fn grouping_puts_new_keys_first_and_grows_late() {
        let keys_of = |ids: &[&'static str]| -> Vec<&str> {
            let elements = ids.iter().map(|id| (*id, ()));
            let groups = java_grouping_by(elements, |id| java_string_hash(id));
            groups.into_iter().map(|(id, _)| id).collect()
        };
        assert_eq!(keys_of(&["b", "a", "q", "b"]), ["q", "a", "b"]);

        let ids = [
            "S0", "S1", "S2", "S3", "S4", "S5", "S6", "S7", "S8", "S9", "S10", "S11", "S12", "S0",
        ];
        assert_eq!(
            keys_of(&ids[..13]),
            ["S3", "S4", "S11", "S5", "S10", "S6", "S7", "S12", "S8", "S9", "S0", "S1", "S2"]
        );
        // One more element, of a group that exists, makes the table grow.
        assert_eq!(
            keys_of(&ids),
            ["S3", "S4", "S5", "S6", "S7", "S8", "S9", "S11", "S10", "S12", "S0", "S1", "S2"]
        );
    }

    /// The table as Java grows it, one insertion at a time.
    fn replayed_order(keys: &[(u32, i32)]) -> Vec<(u32, i32)> {
        let bucket = |capacity: usize, hash: i32| (capacity - 1) & java_spread_hash(hash) as usize;
        let mut capacity = 16usize;
        let mut buckets: Vec<Vec<(u32, i32)>> = vec![Vec::new(); capacity];
        for (count, key) in keys.iter().enumerate() {
            buckets[bucket(capacity, key.1)].push(*key);
            if count + 1 > (capacity as f32 * 0.75) as usize {
                capacity *= 2;
                let mut grown = vec![Vec::new(); capacity];
                for entry in buckets.into_iter().flatten() {
                    grown[bucket(capacity, entry.1)].push(entry);
                }
                buckets = grown;
            }
        }
        buckets.into_iter().flatten().collect()
    }

    /// The same for the calls of the grouping collector, one per element.
    fn replayed_grouping(elements: &[(u32, i32)]) -> Vec<(u32, i32)> {
        let bucket = |capacity: usize, hash: i32| (capacity - 1) & java_spread_hash(hash) as usize;
        let mut capacity = 16usize;
        let mut buckets: Vec<Vec<(u32, i32)>> = vec![Vec::new(); capacity];
        let mut size = 0;
        for element in elements {
            if size > (capacity as f32 * 0.75) as usize {
                capacity *= 2;
                let mut grown = vec![Vec::new(); capacity];
                for entry in buckets.into_iter().flatten() {
                    grown[bucket(capacity, entry.1)].push(entry);
                }
                buckets = grown;
            }
            let bin = &mut buckets[bucket(capacity, element.1)];
            if !bin.contains(element) {
                bin.insert(0, *element);
                size += 1;
            }
        }
        buckets.into_iter().flatten().collect()
    }

    #[test]
    fn grouping_matches_growing_the_table() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for size in (0..200).chain([384, 385, 386, 1537, 5000]) {
            // Mostly new keys, then mostly known ones.
            for distinct in [size * 4 + 1, size / 3 + 1] {
                let elements: Vec<(u32, i32)> = (0..size)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        let id = (state % distinct) as u32;
                        // Few distinct hashes, to share bins.
                        (id, (id.wrapping_mul(0x9E37_79B9) % 997) as i32)
                    })
                    .collect();
                let with_values = elements.iter().map(|key| (*key, ()));
                let groups = java_grouping_by(with_values, |key| key.1);
                let keys: Vec<(u32, i32)> = groups.into_iter().map(|(key, _)| key).collect();
                assert_eq!(keys, replayed_grouping(&elements), "{size} elements");
            }
        }
    }

    #[test]
    fn binning_once_matches_growing_the_table() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        // Every size around the first resizes, then a few larger ones.
        for size in (0..200).chain([383, 384, 385, 1536, 1537, 5000]) {
            let keys: Vec<(u32, i32)> = (0..size)
                .map(|index| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    // Few distinct hashes for some sizes, to share bins.
                    let hash = if size % 3 == 0 { state % 50 } else { state };
                    (index, hash as i32)
                })
                .collect();
            assert_eq!(
                java_hashmap_iteration_order(&keys, |key| key.1),
                replayed_order(&keys),
                "{size} keys"
            );
        }
    }
}
