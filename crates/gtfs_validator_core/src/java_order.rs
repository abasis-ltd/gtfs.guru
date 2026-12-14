//! Reproduces the iteration order of the canonical validator's Java hash maps.
//!
//! Several canonical validators iterate a `java.util.HashMap` (for example
//! `GtfsStopTimeTableContainer.byTripIdAsMap()`), so the order of their
//! notices, and hence the capped sample a report keeps, follows Java's hash
//! layout rather than file order. These helpers replay that layout.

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
    let mut ordered = keys_in_insertion_order.to_vec();
    let mask = java_bucket_mask(ordered.len());
    // Each resize only splits a bin in two, retaining insertion order in
    // both halves. Stable sorting by the final bucket gives the same order
    // without building intermediate maps or resolving a key more than once.
    ordered.sort_by_cached_key(|key| java_spread_hash(hash(key)) & mask);
    ordered
}

fn java_bucket_mask(len: usize) -> u32 {
    let mut capacity = 16usize;
    while len > capacity - capacity / 4 {
        capacity *= 2;
    }
    (capacity - 1) as u32
}

/// Sort an unordered set of trip groups as if inserted at their first CSV row.
pub(crate) fn sort_trip_groups(
    groups: &mut [(gtfs_guru_model::StringId, &[usize])],
    pool: &crate::StringPool,
) {
    let mask = java_bucket_mask(groups.len());
    groups.sort_by_cached_key(|(id, indices)| {
        let hash = java_string_hash(&pool.resolve(*id));
        let first = indices.iter().copied().min();
        (java_spread_hash(hash) & mask, first)
    });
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
    fn splits_bins_only_after_the_threshold_and_preserves_ties() {
        let mut keys = vec![17, 1, 33, 65, 2, 3, 4, 5, 6, 7, 8, 9];
        assert_eq!(java_hashmap_iteration_order(&keys, |&k| k), keys);
        keys.push(10);
        assert_eq!(
            java_hashmap_iteration_order(&keys, |&k| k),
            [1, 33, 65, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17]
        );
        assert_eq!(java_bucket_mask(24), 31);
        assert_eq!(java_bucket_mask(25), 63);
    }

    /// Reference model: insert keys one at a time and redistribute every bin
    /// on each resize, as `java.util.HashMap` does.
    fn replay_resizes<T: Copy>(keys: &[T], hash: impl Fn(&T) -> i32) -> Vec<T> {
        let mut capacity = 16usize;
        let mut buckets: Vec<Vec<T>> = vec![Vec::new(); capacity];
        for (size, key) in keys.iter().enumerate() {
            buckets[java_spread_hash(hash(key)) as usize & (capacity - 1)].push(*key);
            if size + 1 > capacity * 3 / 4 {
                capacity *= 2;
                let mut grown: Vec<Vec<T>> = vec![Vec::new(); capacity];
                for entry in buckets.into_iter().flatten() {
                    grown[java_spread_hash(hash(&entry)) as usize & (capacity - 1)].push(entry);
                }
                buckets = grown;
            }
        }
        buckets.into_iter().flatten().collect()
    }

    #[test]
    fn single_sort_matches_replayed_resizes() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        // Sizes around each resize threshold, and hashes from fully spread to
        // three distinct values, so bins collide heavily.
        let sizes = (0..200).chain([767, 768, 769, 1536, 1537, 6144, 6145, 50_000]);
        for len in sizes {
            for distinct in [u64::from(u32::MAX), 1 << 20, 4096, 64, 3] {
                let keys: Vec<(usize, i32)> = (0..len)
                    .map(|i| (i, (next() % distinct) as u32 as i32))
                    .collect();
                assert_eq!(
                    java_hashmap_iteration_order(&keys, |key| key.1),
                    replay_resizes(&keys, |key| key.1),
                    "len={len} distinct={distinct}"
                );
            }
        }
    }

    #[test]
    fn trip_groups_match_replayed_resizes_by_first_row() {
        let pool = crate::StringPool::new();
        // 24 576 trips fill a 32 768-bucket table exactly to its resize threshold.
        let ids: Vec<_> = (0..24_576)
            .map(|i| pool.intern(&format!("trip_{}_{i}", (i * 7919) % 997)))
            .collect();
        // Row indices deliberately out of order inside each trip.
        let rows: Vec<Vec<usize>> = (0..ids.len())
            .map(|i| vec![3 * i + 2, 3 * i, 3 * i + 1])
            .collect();
        let in_file_order: Vec<_> = ids
            .iter()
            .copied()
            .zip(rows.iter().map(Vec::as_slice))
            .collect();
        let mut groups: Vec<_> = in_file_order.iter().rev().copied().collect();
        sort_trip_groups(&mut groups, &pool);
        let expected = replay_resizes(&in_file_order, |(id, _)| {
            java_string_hash(&pool.resolve(*id))
        });
        assert_eq!(groups, expected);
    }

    #[test]
    fn tied_trips_use_first_file_row_even_when_sequences_are_unsorted() {
        let pool = crate::StringPool::new();
        let a = pool.intern("a");
        let q = pool.intern("q");
        let b = pool.intern("b");
        let mut groups = [(a, &[3, 2][..]), (b, &[0][..]), (q, &[4, 1][..])];
        sort_trip_groups(&mut groups, &pool);
        assert_eq!(groups.map(|(id, _)| id), [q, a, b]);
    }
}
