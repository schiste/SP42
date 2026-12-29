//! Each read lane belongs to its Leptos owner. Replacing the ticket or
//! disposing the owner drops the currently registered HTTP read.
use futures::future::{AbortHandle, FutureExt, LocalBoxFuture, Shared, WeakShared, abortable};
use leptos::prelude::*;
use std::sync::Arc;

struct ActiveRead {
    identity: Arc<()>,
    abort: Option<AbortHandle>,
}

impl Drop for ActiveRead {
    fn drop(&mut self) {
        if let Some(handle) = &self.abort {
            handle.abort();
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ReadSlot(StoredValue<Option<ActiveRead>>);

pub(crate) struct ReadTicket {
    slot: ReadSlot,
    identity: Arc<()>,
}

impl ReadSlot {
    pub(crate) fn new() -> Self {
        Self(StoredValue::new(None))
    }

    pub(crate) fn begin(self) -> ReadTicket {
        self.cancel();
        let identity = Arc::new(());
        self.0.set_value(Some(ActiveRead {
            identity: identity.clone(),
            abort: None,
        }));
        ReadTicket {
            slot: self,
            identity,
        }
    }

    pub(crate) fn cancel(self) {
        self.0.try_set_value(None);
    }
}

impl ReadTicket {
    pub(crate) fn is_current(&self) -> bool {
        self.slot.0.try_with_value(|active| {
            active
                .as_ref()
                .is_some_and(|read| Arc::ptr_eq(&read.identity, &self.identity))
        }) == Some(true)
    }

    /// Call serially within one ticket. Login and write requests deliberately
    /// stay outside this method so a view change cannot cancel a mutation.
    pub(crate) async fn run<T>(&self, future: impl Future<Output = T>) -> Option<T> {
        if !self.is_current() {
            return None;
        }
        let (task, abort) = abortable(future);
        self.slot.0.update_value(|active| {
            if let Some(read) = active {
                read.abort = Some(abort);
            }
        });
        match task.await {
            Ok(value) if self.is_current() => Some(value),
            Ok(_) | Err(_) => None,
        }
    }
}

/// Keep only weak references. When the last interested view or read ticket is
/// cancelled, the underlying fetch and body reader should be dropped with it.
pub(crate) type PendingReads<K, T> =
    StoredValue<Vec<(K, WeakShared<LocalBoxFuture<'static, T>>)>, LocalStorage>;

pub(crate) fn join_read<K: Eq + 'static, T: Clone + 'static>(
    reads: PendingReads<K, T>,
    key: K,
    request: impl Future<Output = T> + 'static,
) -> Option<Shared<LocalBoxFuture<'static, T>>> {
    reads.try_update_value(|pending| {
        let mut matching = None;
        pending.retain(|(active, weak)| {
            let Some(read) = weak.upgrade() else {
                return false;
            };
            // Only successful values enter the caller's separate cache. Never
            // replay a finished error while another waiter is waking up.
            if read.peek().is_some() {
                return false;
            }
            if *active == key {
                matching = Some(read);
            }
            true
        });
        matching.unwrap_or_else(|| {
            let read = request.boxed_local().shared();
            if let Some(weak) = read.downgrade() {
                pending.push((key, weak));
            }
            read
        })
    })
}

/// A synchronous reservation shared by every mutation path for one surface.
#[derive(Clone, Copy)]
pub(crate) struct MutationSlot(RwSignal<bool>);

pub(crate) struct Permit(MutationSlot);

impl MutationSlot {
    pub(crate) fn new() -> Self {
        Self(RwSignal::new(false))
    }

    pub(crate) fn pending(self) -> bool {
        self.0.get()
    }

    pub(crate) fn pending_untracked(self) -> bool {
        self.0.get_untracked()
    }

    pub(crate) fn claim(self) -> Option<Permit> {
        let claimed = self.0.try_maybe_update(|busy| {
            let available = !*busy;
            *busy = true;
            (available, available)
        });
        (claimed == Some(true)).then_some(self).map(Permit)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.0.try_set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::{join_all, poll_fn};
    use std::task::Poll;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    async fn concurrent_waiters_share_one_read_and_never_replay_an_error() {
        let owner = Owner::new();
        let reads = owner.with(|| StoredValue::new_local(Vec::new()));
        let start = |id, value| join_read(reads, id, async move { value }).unwrap();
        let first = start(1, Err("offline"));
        let sibling = start(1, Ok(2));
        let other = start(2, Ok(3));
        assert!(first.ptr_eq(&sibling));
        assert!(!first.ptr_eq(&other));
        assert_eq!(first.await, Err("offline"));
        assert_eq!(start(1, Ok(4)).await, Ok(4));
        assert_eq!(sibling.await, Err("offline"));
        assert_eq!(other.await, Ok(3));
    }

    #[wasm_bindgen_test]
    fn pending_read_does_not_outlive_its_last_waiter() {
        let owner = Owner::new();
        let reads = owner.with(|| StoredValue::new_local(Vec::new()));
        let (sender, receiver) = futures::channel::oneshot::channel::<()>();
        let first = join_read(reads, 1, receiver).unwrap();
        let sibling = join_read(reads, 1, async { Ok(()) }).unwrap();
        drop(first);
        assert!(!sender.is_canceled());
        drop(sibling);
        assert!(sender.is_canceled());
    }

    #[wasm_bindgen_test]
    async fn ten_overlapping_mutations_only_send_once_then_release() {
        let owner = Owner::new();
        let slot = owner.with(MutationSlot::new);
        let requests = (0..10).map(|_| async {
            let Some(_permit) = slot.claim() else {
                return 0_u32;
            };
            let mut first = true;
            poll_fn(|cx| {
                if std::mem::take(&mut first) {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
            1
        });
        assert_eq!(join_all(requests).await.into_iter().sum::<u32>(), 1);
        assert!(slot.claim().is_some());
    }

    #[wasm_bindgen_test]
    async fn only_latest_of_ten_reads_can_publish_even_in_reverse_order() {
        let owner = Owner::new();
        let slot = owner.with(ReadSlot::new);
        let requests = (0..10).map(|id| (id, slot.begin())).collect::<Vec<_>>();
        let mut visible = Vec::new();
        for (id, request) in requests.into_iter().rev() {
            if let Some(value) = request.run(async { id }).await {
                visible.push(value);
            }
        }
        assert_eq!(visible, [9]);
        let request = slot.begin();
        let pending = request.run(std::future::pending::<()>());
        futures::pin_mut!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        slot.cancel();
        assert_eq!(pending.await, None);
    }
}
