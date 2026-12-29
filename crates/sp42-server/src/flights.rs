//! Coalesce only active work. A result (including an error) belongs to its
//! existing waiters, and admission to a persistent cache is a separate step.
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

pub(crate) struct Flights<K, V> {
    slots: Mutex<HashMap<K, Arc<Slot<V>>>>,
}

struct Slot<V> {
    forced: bool,
    value: OnceCell<V>,
}

impl<K, V> Default for Flights<K, V> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
        }
    }
}

pub(crate) struct Ticket<'a, K: Eq + Hash, V> {
    owner: &'a Flights<K, V>,
    key: K,
    slot: Arc<Slot<V>>,
}

impl<K: Eq + Hash + Clone, V> Flights<K, V> {
    pub(crate) fn enter(&self, key: K, force: bool) -> Ticket<'_, K, V> {
        let mut slots = self.slots.lock().expect("flight registry");
        // A refresh supersedes a regular probe, while simultaneous explicit
        // refreshes share the same fresh read.
        let slot = if let Some(slot) = slots.get(&key)
            && !slot.value.initialized()
            && (!force || slot.forced)
        {
            Arc::clone(slot)
        } else {
            let slot = Arc::new(Slot {
                forced: force,
                value: OnceCell::new(),
            });
            slots.insert(key.clone(), Arc::clone(&slot));
            slot
        };
        Ticket {
            owner: self,
            key,
            slot,
        }
    }

    pub(crate) fn invalidate(&self, key: &K, evict: impl FnOnce()) {
        let mut slots = self.slots.lock().expect("flight registry");
        slots.remove(key);
        evict();
    }

    pub(crate) fn invalidate_matching(&self, matches: impl Fn(&K) -> bool, evict: impl FnOnce()) {
        let mut slots = self.slots.lock().expect("flight registry");
        slots.retain(|key, _| !matches(key));
        evict();
    }

    pub(crate) fn clear(&self) {
        self.slots.lock().expect("flight registry").clear();
    }
}

impl<K: Eq + Hash, V: Clone> Ticket<'_, K, V> {
    pub(crate) fn forced(&self) -> bool {
        self.slot.forced
    }

    /// The next waiter takes over if the initializer is cancelled.
    pub(crate) async fn result(&self, work: impl Future<Output = V>) -> V {
        self.slot.value.get_or_init(|| work).await.clone()
    }

    /// Commit only if this generation has not been superseded or invalidated.
    pub(crate) fn commit(&self, save: impl FnOnce()) -> bool {
        let slots = self.owner.slots.lock().expect("flight registry");
        if !slots
            .get(&self.key)
            .is_some_and(|slot| Arc::ptr_eq(slot, &self.slot))
        {
            return false;
        }
        save();
        true
    }
}

impl<K: Eq + Hash, V> Drop for Ticket<'_, K, V> {
    fn drop(&mut self) {
        let mut slots = self.owner.slots.lock().expect("flight registry");
        // The registry and this ticket are the only possible remaining owners.
        if (self.slot.value.initialized() || Arc::strong_count(&self.slot) == 2)
            && slots
                .get(&self.key)
                .is_some_and(|slot| Arc::ptr_eq(slot, &self.slot))
        {
            slots.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_releases_or_hands_over_and_failure_is_shared_only_with_waiters() {
        let flights = Flights::<u8, Result<(), &str>>::default();
        let other = flights.enter(1, false);
        {
            let leader = flights.enter(1, false);
            let work = leader.result(std::future::pending());
            tokio::pin!(work);
            assert!(futures::poll!(&mut work).is_pending());
        }
        let follower = flights.enter(1, false);
        assert_eq!(
            other.result(async { Err("upstream") }).await,
            Err("upstream")
        );
        assert_eq!(follower.result(async { Ok(()) }).await, Err("upstream"));
        assert_eq!(
            flights.enter(1, false).result(async { Ok(()) }).await,
            Ok(())
        );
        drop(flights.enter(2, false));
        assert!(flights.slots.lock().unwrap().is_empty());
    }

    #[test]
    fn refreshed_and_invalidated_probes_fence_late_writes() {
        let flights = Flights::<u8, ()>::default();
        let regular = flights.enter(1, false);
        let fresh = flights.enter(1, true);
        let joined = flights.enter(1, true);
        assert!(!regular.commit(|| panic!("superseded")));
        assert!(fresh.commit(|| ()));
        flights.invalidate(&1, || ());
        assert!(!joined.commit(|| panic!("invalidated")));
    }
}
