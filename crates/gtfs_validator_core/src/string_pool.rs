use compact_str::CompactString;
use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use gtfs_guru_model::StringId;
use std::sync::atomic::{AtomicU32, Ordering};

use std::sync::Arc;

#[cfg(target_arch = "wasm32")]
type StringPoolHasher = rustc_hash::FxBuildHasher;
#[cfg(not(target_arch = "wasm32"))]
type StringPoolHasher = std::collections::hash_map::RandomState;

#[derive(Debug, Clone)]
pub struct StringPool {
    inner: Arc<StringPoolInner>,
}

#[derive(Debug)]
struct StringPoolInner {
    map: DashMap<CompactString, StringId, StringPoolHasher>,
    resolver: DashMap<u32, CompactString, StringPoolHasher>,
    next_id: AtomicU32,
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
                // Browser validation runs entirely on the user's device, so a
                // fast deterministic hasher is appropriate there. Native web
                // services retain RandomState's hash-flood resistance.
                map: DashMap::with_hasher(StringPoolHasher::default()),
                resolver: DashMap::with_hasher(StringPoolHasher::default()),
                next_id: AtomicU32::new(1),
            }),
        }
    }

    pub fn intern(&self, s: &str) -> StringId {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return StringId(0);
        }
        // CompactString supports lookup by borrowed str. Avoid constructing and
        // hashing an owned key for the overwhelmingly common cache-hit path.
        if let Some(id) = self.inner.map.get(trimmed) {
            return *id;
        }

        // Slow path: need to insert
        // Use entry API but handle the case where another thread inserted first
        let s_compact = CompactString::new(trimmed);
        match self.inner.map.entry(s_compact.clone()) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let id_val = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
                let id = StringId(id_val);
                // Insert into resolver FIRST, before map, to avoid race condition
                // where another thread sees the id in map but resolver is empty
                self.inner.resolver.insert(id_val, s_compact);
                entry.insert(id);
                id
            }
        }
    }

    /// Look up an existing ID without interning an external reference.
    pub fn lookup(&self, value: &str) -> Option<StringId> {
        self.inner.map.get(value).map(|id| *id)
    }

    /// Calls `f` with the string behind `id`, sparing the copy
    /// [`Self::resolve`] makes. `f` must not use the pool.
    pub(crate) fn with_resolved<R>(&self, id: StringId, f: impl FnOnce(&str) -> R) -> R {
        if id.0 != 0 {
            if let Some(value) = self.inner.resolver.get(&id.0) {
                return f(value.as_str());
            }
        }
        f("")
    }

    pub fn resolve(&self, id: StringId) -> String {
        if id.0 == 0 {
            return String::new();
        }
        self.inner
            .resolver
            .get(&id.0)
            .map(|s| s.as_str().to_string())
            .unwrap_or_default()
    }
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
    #[cfg(feature = "parallel")]
    fn test_string_pool_parallel() {
        let pool = StringPool::new();
        (0..1000).into_par_iter().for_each(|i| {
            let s = format!("string_{}", i % 10);
            let id = pool.intern(&s);
            assert_eq!(pool.resolve(id), s);
        });
    }
}
