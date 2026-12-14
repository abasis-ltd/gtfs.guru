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
