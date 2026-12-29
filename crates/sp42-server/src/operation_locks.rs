//! Per-process admission for overlapping requests. Only the short registration
//! and release operations hold the table lock. Each resource has its own FIFO.
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::{Arc, Mutex};

use sp42_core::{ActionError, BareUrlApplyRequest, SessionActionExecutionRequest};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[derive(Eq, Hash, PartialEq)]
enum Key {
    Open(String),
    Audit { wiki_id: String, title: String },
    Mutation(Vec<u8>),
}

// Hash once before locking. A hash collision still compares the full key.
#[derive(Eq, PartialEq)]
struct QueueKey {
    hash: u64,
    key: Key,
}

impl Hash for QueueKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

// The variant, session and every typed field are compared. Never log the key.
#[derive(serde::Serialize)]
pub(crate) enum Mutation<'a> {
    Action(&'a SessionActionExecutionRequest),
    Repair(&'a BareUrlApplyRequest),
}

#[derive(Default)]
struct Queue {
    lock: Arc<AsyncMutex<()>>,
    users: usize,
}

#[derive(Default)]
pub(crate) struct OperationLocks {
    hashes: RandomState,
    queues: Mutex<HashMap<Arc<QueueKey>, Queue>>,
}

pub(crate) struct Permit<'a> {
    owner: &'a OperationLocks,
    key: Arc<QueueKey>,
    guard: Option<OwnedMutexGuard<()>>,
}

impl OperationLocks {
    fn register(&self, key: Key) -> (Permit<'_>, Arc<AsyncMutex<()>>) {
        let key = Arc::new(QueueKey {
            hash: self.hashes.hash_one(&key),
            key,
        });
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

    pub(crate) fn reserve_mutation(
        &self,
        session_id: &str,
        mutation: Mutation<'_>,
    ) -> Result<Permit<'_>, ActionError> {
        let bytes =
            serde_json::to_vec(&(session_id, mutation)).map_err(|_| ActionError::Execution {
                message: "could not identify the requested action".into(),
                code: None,
                http_status: Some(500),
                retryable: false,
            })?;
        let (mut permit, lock) = self.register(Key::Mutation(bytes));
        permit.guard = Some(lock.try_lock_owned().map_err(|_| ActionError::Execution {
            message: "an identical action is already in progress".into(),
            code: Some("action-in-progress".into()),
            http_status: Some(409),
            retryable: false,
        })?);
        Ok(permit)
    }

    pub(crate) async fn lock_audit(&self, wiki_id: &str, title: &str) -> Permit<'_> {
        self.acquire(Key::Audit {
            wiki_id: wiki_id.into(),
            title: title.into(),
        })
        .await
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

    #[test]
    fn cached_hash_collisions_do_not_coalesce_distinct_mutations() {
        let key = |byte| super::QueueKey {
            hash: 7,
            key: super::Key::Mutation(vec![byte]),
        };
        let keys = std::collections::HashSet::from([key(1), key(2), key(1)]);
        assert_eq!(keys.len(), 2);
    }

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
