//! Bounded-concurrency map — the one worker-pool primitive (ADR-0006 §4).
//!
//! [`map_with_concurrency`] runs an async operation over each input with at most
//! `limit` in flight at once, returning the results in **input order**. The panel
//! fan-out in [`crate::citation::verify`] uses it to call each model concurrently while
//! capping load on the inference endpoint.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use futures::stream::{self, StreamExt};

/// Map `f` over `items` with at most `limit` concurrent in-flight futures, returning
/// results in input order.
///
/// `limit` is floored to `1` (a value of `0` runs sequentially). An empty input yields
/// an empty output without ever calling `f`.
pub async fn map_with_concurrency<T, R, Fut, F>(
    items: impl IntoIterator<Item = T>,
    limit: usize,
    f: F,
) -> Vec<R>
where
    F: Fn(T, usize) -> Fut,
    Fut: Future<Output = R>,
{
    let mut completed = stream::iter(items.into_iter().enumerate())
        .map(move |(index, item)| {
            let job = f(item, index);
            async move { (index, job.await) }
        })
        .buffer_unordered(limit.max(1))
        .collect::<Vec<_>>()
        .await;
    completed.sort_unstable_by_key(|(index, _)| *index);
    completed.into_iter().map(|(_, result)| result).collect()
}

// Shared across the book and web lanes. Active requests additionally need
// space for their in-flight bodies, bounded by the combined slot count.
pub(super) const MAX_PREFETCH_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct BodyBudget(Arc<std::sync::atomic::AtomicUsize>);

impl BodyBudget {
    pub(super) fn reserve(&self, bytes: usize) -> bool {
        use std::sync::atomic::Ordering;
        self.0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes)
                    .filter(|total| *total <= MAX_PREFETCH_CACHE_BYTES)
            })
            .is_ok()
    }
}

// Only wait for a matching read. A cancelled initializer leaves an empty slot
// for the next caller. The outer map is never locked across a network await.
type Slot<T> = Arc<futures::lock::Mutex<Option<T>>>;

pub(super) struct PageLookups<T> {
    slots: Mutex<HashMap<String, Slot<T>>>,
}

impl<T> Default for PageLookups<T> {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
        }
    }
}

impl<T: Clone> PageLookups<T> {
    pub(super) async fn read(
        &self,
        key: String,
        load: impl Future<Output = T>,
        retain: impl FnOnce(&T) -> bool,
    ) -> T {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_default()
            .clone();
        let mut value = slot.lock().await;
        if let Some(result) = &*value {
            return result.clone();
        }
        let result = load.await;
        if retain(&result) {
            *value = Some(result.clone());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    use futures::executor::block_on;

    use super::map_with_concurrency;

    #[test]
    fn results_are_in_input_order() {
        let result = block_on(map_with_concurrency(
            vec![10, 20, 30],
            2,
            |item, index| async move { (index, item * item) },
        ));
        assert_eq!(result, vec![(0, 100), (1, 400), (2, 900)]);
    }

    #[test]
    fn stalled_first_item_does_not_hold_a_completed_slot() {
        let started = AtomicUsize::new(0);
        let work = map_with_concurrency(0..4, 2, |index, _| {
            let started = &started;
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                if index == 0 {
                    std::future::pending::<()>().await;
                }
            }
        });
        // Poll once, without sleeping or deadlocking if ordered buffering regresses.
        let mut work = std::pin::pin!(work);
        assert!(
            work.as_mut()
                .poll(&mut Context::from_waker(std::task::Waker::noop()))
                .is_pending()
        );
        assert_eq!(started.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn empty_input_never_calls_f() {
        let calls = AtomicUsize::new(0);
        let result: Vec<()> = block_on(map_with_concurrency(Vec::<u32>::new(), 4, |_item, _i| {
            calls.fetch_add(1, Ordering::SeqCst);
            async {}
        }));
        assert!(result.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn zero_limit_is_floored_to_one() {
        let result = block_on(map_with_concurrency(
            vec![1, 2, 3],
            0,
            |item, _i| async move { item + 1 },
        ));
        assert_eq!(result, vec![2, 3, 4]);
    }

    /// A future that returns `Pending` once (waking itself) before resolving, so several
    /// can be observed in flight simultaneously under a single-threaded executor.
    struct YieldOnce(bool);

    impl Future for YieldOnce {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                Poll::Ready(())
            } else {
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    #[test]
    fn concurrency_never_exceeds_the_limit() {
        let active = Mutex::new(0usize);
        let max_seen = Mutex::new(0usize);
        let result = block_on(map_with_concurrency(vec![(); 6], 2, |(), index| {
            let active = &active;
            let max_seen = &max_seen;
            async move {
                {
                    let mut a = active.lock().expect("lock");
                    *a += 1;
                    let mut m = max_seen.lock().expect("lock");
                    *m = (*m).max(*a);
                }
                YieldOnce(false).await;
                {
                    let mut a = active.lock().expect("lock");
                    *a -= 1;
                }
                index
            }
        }));
        assert_eq!(result, vec![0, 1, 2, 3, 4, 5]);
        assert!(
            *max_seen.lock().expect("lock") <= 2,
            "peak concurrency exceeded the limit"
        );
        assert_eq!(*active.lock().expect("lock"), 0);
    }
}
