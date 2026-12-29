//! Each read lane belongs to its Leptos owner. Replacing the ticket or
//! disposing the owner drops the currently registered HTTP read.
use futures::future::{AbortHandle, abortable};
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
