//! Small in-memory caches shared by the browser and server. Callers supply
//! the full scope of each key, its retained weight, and the current time.

use std::collections::VecDeque;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry<K, V> {
    key: K,
    value: V,
    weight: usize,
    inserted_ms: i64,
}

impl<K, V> Entry<K, V> {
    fn fresh(&self, now_ms: i64, ttl_ms: i64) -> bool {
        now_ms
            .checked_sub(self.inserted_ms)
            .is_some_and(|age| (0..ttl_ms).contains(&age))
    }
}

/// A least-recently-used cache with independent count, weight and age limits.
/// Lookups scan a small deque so keys require only equality. Reads change
/// eviction order without extending the lifetime of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedCache<K, V> {
    entries: VecDeque<Entry<K, V>>,
    max_entries: usize,
    max_weight: usize,
    ttl_ms: i64,
}

impl<K: Eq, V> BoundedCache<K, V> {
    /// A zero capacity or nonpositive lifetime disables admission.
    #[must_use]
    pub fn new(max_entries: usize, max_weight: usize, ttl_ms: i64) -> Self {
        Self {
            entries: VecDeque::new(),
            max_entries,
            max_weight,
            ttl_ms,
        }
    }

    /// Promote a fresh hit. Discard a matching entry if it has expired or
    /// the clock has moved behind its insertion time.
    pub fn get(&mut self, key: &K, now_ms: i64) -> Option<&V> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(index)?;
        if !entry.fresh(now_ms, self.ttl_ms) {
            return None;
        }
        self.entries.push_back(entry);
        self.entries.back().map(|entry| &entry.value)
    }

    /// Read a fresh entry without promoting it or changing retained state.
    #[must_use]
    pub fn peek(&self, key: &K, now_ms: i64) -> Option<&V> {
        self.entries
            .iter()
            .find(|entry| &entry.key == key && entry.fresh(now_ms, self.ttl_ms))
            .map(|entry| &entry.value)
    }

    /// Sweep stale entries, replace this key, and evict least-recently-used
    /// entries until both budgets fit. Even a rejected replacement removes
    /// the previous value. Returns whether the new value was retained.
    pub fn insert(&mut self, key: K, value: V, weight: usize, now_ms: i64) -> bool {
        self.entries
            .retain(|entry| entry.key != key && entry.fresh(now_ms, self.ttl_ms));
        if self.max_entries == 0
            || self.max_weight == 0
            || self.ttl_ms <= 0
            || weight > self.max_weight
        {
            return false;
        }
        // Subtract first so even a usize::MAX budget cannot wrap on admission.
        let available = self.max_weight - weight;
        let mut used = self.weight();
        while self.len() >= self.max_entries || used > available {
            let Some(oldest) = self.entries.pop_front() else {
                return false;
            };
            used -= oldest.weight;
        }
        self.entries.push_back(Entry {
            key,
            value,
            weight,
            inserted_ms: now_ms,
        });
        true
    }

    /// Invalidate a key and return its retained value regardless of age.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        self.entries.remove(index).map(|entry| entry.value)
    }

    /// Keep matching entries in the same eviction order.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.entries.retain(|entry| keep(&entry.key, &entry.value));
    }

    /// Drop all retained entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Number of retained entries, including any awaiting an expiry sweep.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total caller-reported weight of all retained values.
    #[must_use]
    pub fn weight(&self) -> usize {
        self.entries.iter().map(|entry| entry.weight).sum()
    }
}
