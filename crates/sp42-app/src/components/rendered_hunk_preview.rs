use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use futures::future::{AbortHandle, abortable};
use leptos::prelude::*;
use sp42_core::RenderedHunkPreview;
use sp42_types::{Clock, cache::BoundedCache};

use super::rendered_highlight::RenderedHighlightPhrase;
use crate::platform::{live::fetch_rendered_hunk, runtime::BrowserClock};

const CLOSED_LIMIT: usize = 8;
const CLOSED_BYTES: usize = 2 * 1024 * 1024;
const TTL_MS: i64 = 5 * 60 * 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderedHunkContext {
    wiki_id: String,
    rev_id: u64,
    old_rev_id: u64,
}

impl RenderedHunkContext {
    pub(crate) fn new(wiki_id: String, rev_id: u64, old_rev_id: u64) -> Self {
        Self {
            wiki_id,
            rev_id,
            old_rev_id,
        }
    }
}

pub(super) type Phrases = Arc<[RenderedHighlightPhrase]>;

#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Default))]
pub(super) struct ReadyPreview {
    pub(super) report: RenderedHunkPreview,
    pub(super) highlights: OnceLock<(Phrases, Phrases)>,
    fetched: i64,
}

impl ReadyPreview {
    fn weight(&self) -> usize {
        let report = &self.report;
        size_of::<Self>()
            + report.before.section_label.capacity()
            + report.after.section_label.capacity()
            + report.before.html().len()
            + report.after.html().len()
            + report.warnings.capacity() * size_of::<String>()
            + report.warnings.iter().map(String::capacity).sum::<usize>()
            + self.highlights.get().map_or(0, |(left, right)| {
                left.iter()
                    .chain(right.iter())
                    .map(RenderedHighlightPhrase::weight)
                    .sum()
            })
    }

    fn fresh(&self, now: i64) -> bool {
        now.checked_sub(self.fetched)
            .is_some_and(|age| (0..TTL_MS).contains(&age))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Preview {
    Loading(Arc<()>),
    Ready(Arc<ReadyPreview>),
    Failed(String),
}

// Own cancellation with the viewer, not with the click handler's scope.
#[derive(Default)]
struct PendingPreviews(HashMap<usize, AbortHandle>);

impl Drop for PendingPreviews {
    fn drop(&mut self) {
        for handle in self.0.values() {
            handle.abort();
        }
    }
}

// One controller per viewer, bound to one wiki and revision pair. A closed
// hunk must never displace a visible preview or retain a failed response.
#[derive(Clone, Copy)]
pub(crate) struct RenderedHunkPreviewController {
    context: StoredValue<RenderedHunkContext>,
    pending: StoredValue<PendingPreviews>,
    open: RwSignal<HashMap<usize, Preview>>,
    closed: StoredValue<BoundedCache<usize, Arc<ReadyPreview>>>,
}

pub(crate) fn create_rendered_hunk_preview_controller(
    context: RenderedHunkContext,
) -> RenderedHunkPreviewController {
    RenderedHunkPreviewController {
        context: StoredValue::new(context),
        pending: StoredValue::new(PendingPreviews::default()),
        open: RwSignal::new(HashMap::new()),
        closed: StoredValue::new(BoundedCache::new(CLOSED_LIMIT, CLOSED_BYTES, TTL_MS)),
    }
}

impl RenderedHunkPreviewController {
    pub(super) fn expanded(self, hunk_index: usize) -> Memo<bool> {
        Memo::new(move |_| self.open.with(|items| items.contains_key(&hunk_index)))
    }

    pub(super) fn visible_preview(self, hunk_index: usize) -> Memo<Option<Preview>> {
        Memo::new(move |_| self.open.with(|items| items.get(&hunk_index).cloned()))
    }

    fn close(self, index: usize, now: i64) {
        self.pending.update_value(|reads| {
            if let Some(handle) = reads.0.remove(&index) {
                handle.abort();
            }
        });
        if let Some(Some(Preview::Ready(data))) = self.open.try_update(|items| items.remove(&index))
            && data.fresh(now)
        {
            let bytes = data.weight();
            self.closed.update_value(|cache| {
                cache.insert(index, data, bytes, now);
            });
        }
    }

    fn open(self, index: usize, now: i64) -> Option<Arc<()>> {
        // Reopening never renews the report's original freshness deadline.
        let hit = self
            .closed
            .try_update_value(|cache| {
                cache.get(&index, now)?;
                cache.remove(&index)
            })
            .flatten()
            .filter(|data| data.fresh(now));
        let (state, ticket) = if let Some(data) = hit {
            (Preview::Ready(data), None)
        } else {
            let ticket = Arc::new(());
            (Preview::Loading(ticket.clone()), Some(ticket))
        };
        self.open.update(|items| {
            items.insert(index, state);
        });
        ticket
    }

    fn finish(
        self,
        index: usize,
        ticket: &Arc<()>,
        response: Result<Option<RenderedHunkPreview>, String>,
        now: i64,
    ) {
        // A closed and reopened hunk can have another request at the same index.
        if self.open.try_with_untracked(|items| {
            matches!(items.get(&index), Some(Preview::Loading(current)) if Arc::ptr_eq(ticket, current))
        }) != Some(true) {
            return;
        }
        self.pending.update_value(|reads| {
            reads.0.remove(&index);
        });
        let state = match response {
            Ok(Some(report)) => Preview::Ready(Arc::new(ReadyPreview {
                report,
                highlights: OnceLock::new(),
                fetched: now,
            })),
            Ok(None) => Preview::Failed("No rendered preview is available for this hunk.".into()),
            Err(error) => Preview::Failed(error),
        };
        self.open.update(|items| {
            items.insert(index, state);
        });
    }

    pub(crate) fn toggle(self, hunk_index: usize) {
        let now = BrowserClock.now_ms();
        if self
            .open
            .with_untracked(|items| items.contains_key(&hunk_index))
        {
            self.close(hunk_index, now);
            return;
        }
        let Some(ticket) = self.open(hunk_index, now) else {
            return;
        };
        let context = self.context.get_value();
        let (task, abort) = abortable(async move {
            fetch_rendered_hunk(
                &context.wiki_id,
                context.rev_id,
                context.old_rev_id,
                hunk_index,
            )
            .await
        });
        self.pending.update_value(|reads| {
            reads.0.insert(hunk_index, abort);
        });
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(response) = task.await {
                self.finish(hunk_index, &ticket, response, BrowserClock.now_ms());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wasm_bindgen_test::wasm_bindgen_test;

    fn viewer(wiki: &str) -> RenderedHunkPreviewController {
        create_rendered_hunk_preview_controller(RenderedHunkContext::new(wiki.into(), 10, 9))
    }

    fn complete(previews: RenderedHunkPreviewController, index: usize) {
        let ticket = previews.open(index, 10).expect("cold");
        previews.finish(index, &ticket, Ok(Some(Default::default())), 11);
    }

    #[wasm_bindgen_test]
    async fn leaving_the_diff_cancels_pending_hunks_and_releases_closed_data() {
        let owner = Owner::new();
        let previews = owner.with(|| viewer("enwiki"));
        complete(previews, 1);
        previews.close(1, 12);
        let weak = previews
            .closed
            .with_value(|cache| Arc::downgrade(cache.peek(&1, 12).expect("retained")));
        let ticket = previews.open(2, 12).expect("request");
        let (task, handle) = abortable(std::future::pending::<()>());
        previews.pending.update_value(|reads| {
            reads.0.insert(2, handle);
        });
        drop(owner);
        assert!(task.await.is_err());
        assert!(weak.upgrade().is_none());
        previews.finish(2, &ticket, Ok(Some(Default::default())), 13);
        assert!(previews.open.is_disposed());
        assert!(previews.closed.is_disposed());
    }

    #[wasm_bindgen_test]
    fn closing_aborts_the_request_and_rejects_late_answers_for_the_same_index() {
        let owner = Owner::new();
        owner.with(|| {
            let previews = viewer("frwiki");
            let first = previews.open(0, 10).expect("request");
            let (handle, _) = AbortHandle::new_pair();
            previews.pending.update_value(|reads| {
                reads.0.insert(0, handle.clone());
            });
            previews.close(0, 11);
            assert!(handle.is_aborted());
            let next = previews.open(0, 12).expect("retry");
            previews.finish(0, &first, Ok(Some(Default::default())), 13);
            assert!(matches!(
                previews.visible_preview(0).get_untracked(),
                Some(Preview::Loading(_))
            ));
            previews.finish(0, &next, Err("offline".into()), 14);
            assert!(matches!(
                previews.visible_preview(0).get_untracked(),
                Some(Preview::Failed(_))
            ));
            previews.close(0, 15);
            assert!(previews.closed.with_value(|cache| cache.is_empty()));
            assert!(previews.open(0, 16).is_some());
        });
    }

    #[wasm_bindgen_test]
    fn reopening_reuses_only_fresh_entries_within_one_viewer() {
        let owner = Owner::new();
        owner.with(|| {
            let previews = viewer("frwiki");
            complete(previews, 1);
            previews.close(1, 12);
            assert!(viewer("enwiki").open(1, 13).is_some());
            assert!(previews.open(1, 13).is_none());
            previews.close(1, 14);
            assert!(previews.open(1, 11 + TTL_MS).is_some());
            complete(previews, 2);
            previews.close(2, 12);
            assert!(previews.open(2, 1).is_some());
            complete(previews, 3);
            previews.close(3, 20);
            assert!(previews.open(3, 19).is_some());
        });
    }

    #[wasm_bindgen_test]
    fn visible_siblings_survive_closed_preview_eviction_and_oversize_results() {
        let owner = Owner::new();
        owner.with(|| {
            let previews = viewer("enwiki");
            let current = previews.visible_preview(0);
            let count = Arc::new(AtomicUsize::new(0));
            let draws = count.clone();
            let rendered = Memo::new(move |_| {
                if matches!(current.get(), Some(Preview::Ready(_))) {
                    draws.fetch_add(1, Ordering::Relaxed);
                }
            });
            rendered.get_untracked();
            assert_eq!(count.load(Ordering::Relaxed), 0);
            complete(previews, 0);
            rendered.get_untracked();
            for index in 1..=20 {
                complete(previews, index);
                previews.close(index, 12);
                rendered.get_untracked();
            }
            assert_eq!(count.load(Ordering::Relaxed), 1);
            assert_eq!(
                previews.closed.with_value(|cache| cache.len()),
                CLOSED_LIMIT
            );
            let ticket = previews.open(21, 12).expect("request");
            let report = RenderedHunkPreview {
                warnings: vec![String::with_capacity(CLOSED_BYTES)],
                ..Default::default()
            };
            previews.finish(21, &ticket, Ok(Some(report)), 13);
            assert!(matches!(
                previews.visible_preview(21).get_untracked(),
                Some(Preview::Ready(_))
            ));
            previews.close(21, 14);
            assert!(previews.open(21, 15).is_some());
            assert!(matches!(current.get_untracked(), Some(Preview::Ready(_))));
            assert!(
                previews
                    .closed
                    .with_value(|cache| cache.weight() <= CLOSED_BYTES)
            );
        });
    }
}
