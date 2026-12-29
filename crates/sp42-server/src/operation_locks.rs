//! Per-process admission for overlapping requests. Only the short registration
//! and release operations hold the table lock. Each resource has its own FIFO.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[derive(Eq, Hash, PartialEq)]
enum Key {
    Open(String),
}

#[derive(Default)]
struct Queue {
    lock: Arc<AsyncMutex<()>>,
    users: usize,
}

#[derive(Default)]
pub(crate) struct OperationLocks {
    queues: Mutex<HashMap<Arc<Key>, Queue>>,
}

pub(crate) struct Permit<'a> {
    owner: &'a OperationLocks,
    key: Arc<Key>,
    guard: Option<OwnedMutexGuard<()>>,
}

impl OperationLocks {
    fn register(&self, key: Key) -> (Permit<'_>, Arc<AsyncMutex<()>>) {
        let key = Arc::new(key);
        let mut queues = self.queues.lock().expect("operation queue poisoned");
        let queue = queues.entry(key.clone()).or_default();
        queue.users += 1;
        (
            Permit {
                owner: self,
                key,
                guard: None,
            },
            queue.lock.clone(),
        )
    }

    async fn acquire(&self, key: Key) -> Permit<'_> {
        // Register the permit before awaiting so cancelling a waiter removes it.
        let (mut permit, lock) = self.register(key);
        permit.guard = Some(lock.lock_owned().await);
        permit
    }

    pub(crate) async fn lock_open(&self, canonical_key: String) -> Permit<'_> {
        self.acquire(Key::Open(canonical_key)).await
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        let mut queues = self.owner.queues.lock().expect("operation queue poisoned");
        if let Some(queue) = queues.get_mut(&self.key) {
            queue.users -= 1;
            if queue.users == 0 {
                queues.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OperationLocks;

    #[tokio::test]
    async fn cancelling_an_open_waiter_releases_its_registration() {
        let locks = OperationLocks::default();
        let held = locks.lock_open("one".into()).await;
        {
            let waiting = locks.lock_open("one".into());
            tokio::pin!(waiting);
            assert!(futures::poll!(&mut waiting).is_pending());
            let other = locks.lock_open("two".into());
            tokio::pin!(other);
            assert!(futures::poll!(&mut other).is_ready());
        }
        drop(held);
        assert!(locks.queues.lock().expect("queue").is_empty());
    }
}
