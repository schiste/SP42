//! Coalesce only active work. A result (including an error) belongs to its
//! existing waiters, and admission to a persistent cache is a separate step.
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

pub(crate) struct Flights<K, V> {
    slots: Mutex<HashMap<K, Registration<V>>>,
}

struct Registration<V> {
    slot: Arc<Slot<V>>,
    waiters: usize,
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
        let slot = if let Some(current) = slots.get_mut(&key)
            && !current.slot.value.initialized()
            && (!force || current.slot.forced)
        {
            current.waiters += 1;
            Arc::clone(&current.slot)
        } else {
            let slot = Arc::new(Slot {
                forced: force,
                value: OnceCell::new(),
            });
            slots.insert(
                key.clone(),
                Registration {
                    slot: Arc::clone(&slot),
                    waiters: 1,
                },
            );
            slot
        };
        Ticket {
            owner: self,
            key,
            slot,
        }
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
            .is_some_and(|current| Arc::ptr_eq(&current.slot, &self.slot))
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
        // A ticket's Arc is released after Drop unlocks the registry. Count
        // live waiters here so two cancellations cannot both defer cleanup.
        if let Some(current) = slots.get_mut(&self.key)
            && Arc::ptr_eq(&current.slot, &self.slot)
        {
            current.waiters -= 1;
            if current.waiters == 0 {
                slots.remove(&self.key);
            }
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

    #[tokio::test]
    async fn simultaneous_cancellations_release_the_key_before_slot_destruction() {
        let flights = Flights::<u8, ()>::default();
        let first = flights.enter(1, false);
        let second = flights.enter(1, false);
        // Keep the allocation alive to reproduce the interval between a
        // cancelling ticket unlocking the registry and dropping its Arc.
        let prior = Arc::clone(&first.slot);
        assert!(Arc::ptr_eq(&prior, &second.slot));
        let mut leader = Box::pin(async move { first.result(std::future::pending()).await });
        let mut follower = Box::pin(async move { second.result(std::future::pending()).await });
        assert!(futures::poll!(&mut leader).is_pending());
        assert!(futures::poll!(&mut follower).is_pending());
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                drop(leader);
            });
            barrier.wait();
            drop(follower);
        });
        assert!(flights.slots.lock().unwrap().is_empty());
        let replacement = flights.enter(1, false);
        assert!(!Arc::ptr_eq(&prior, &replacement.slot));
        assert!(replacement.commit(|| ()));
    }

    #[test]
    fn refreshed_and_invalidated_probes_fence_late_writes() {
        let flights = Flights::<u8, ()>::default();
        let regular = flights.enter(1, false);
        let fresh = flights.enter(1, true);
        let joined = flights.enter(1, true);
        assert!(!regular.commit(|| panic!("superseded")));
        drop(regular);
        assert!(fresh.commit(|| ()));
        flights.invalidate_matching(|key| *key == 1, || ());
        assert!(!joined.commit(|| panic!("invalidated")));
    }
}
