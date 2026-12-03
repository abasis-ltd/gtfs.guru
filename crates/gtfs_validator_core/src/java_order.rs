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
    let mut capacity = 16usize;
    let mut threshold = (capacity as f32 * 0.75) as usize;
    let mut size = 0usize;
    let mut buckets: Vec<Vec<T>> = vec![Vec::new(); capacity];

    for key in keys_in_insertion_order {
        let h = java_spread_hash(hash(key));
        let idx = (capacity - 1) & (h as usize);
        buckets[idx].push(*key);
        size += 1;
        if size > threshold {
            capacity *= 2;
            threshold = (capacity as f32 * 0.75) as usize;
            let mut new_buckets: Vec<Vec<T>> = vec![Vec::new(); capacity];
            for bucket in buckets {
                for entry in bucket {
                    let h = java_spread_hash(hash(&entry));
                    let idx = (capacity - 1) & (h as usize);
                    new_buckets[idx].push(entry);
                }
            }
            buckets = new_buckets;
        }
    }

    buckets.into_iter().flatten().collect()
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
}
