use std::collections::{HashMap, HashSet};

use futures::future::{AbortHandle, abortable};
use leptos::prelude::*;
use sp42_core::RenderedHunkPreview;

use crate::platform::live::fetch_rendered_hunk;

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

#[derive(Clone)]
pub(super) enum Preview {
    Loading,
    Ready(RenderedHunkPreview),
    Failed(String),
}

impl Preview {
    fn can_start(previous: Option<&Self>) -> bool {
        match previous {
            None | Some(Self::Failed(_)) => true,
            Some(Self::Loading | Self::Ready(_)) => false,
        }
    }

    fn from_response(response: Result<Option<RenderedHunkPreview>, String>) -> Self {
        match response {
            Ok(Some(preview)) => Self::Ready(preview),
            Ok(None) => Self::Failed("No rendered preview is available for this hunk.".to_string()),
            Err(error) => Self::Failed(error),
        }
    }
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

#[derive(Clone, Copy)]
pub(crate) struct RenderedHunkPreviewController {
    pending: StoredValue<PendingPreviews>,
    expanded: RwSignal<HashSet<usize>>,
    previews: RwSignal<HashMap<usize, Preview>>,
}

pub(crate) fn create_rendered_hunk_preview_controller() -> RenderedHunkPreviewController {
    RenderedHunkPreviewController {
        pending: StoredValue::new(PendingPreviews::default()),
        expanded: RwSignal::new(HashSet::new()),
        previews: RwSignal::new(HashMap::new()),
    }
}

impl RenderedHunkPreviewController {
    pub(crate) fn is_expanded(self, hunk_index: usize) -> bool {
        self.expanded.with(|items| items.contains(&hunk_index))
    }

    pub(super) fn state(self, hunk_index: usize) -> Option<Preview> {
        self.previews.with(|items| items.get(&hunk_index).cloned())
    }

    pub(crate) fn toggle(self, context: RenderedHunkContext, hunk_index: usize) {
        if self
            .expanded
            .with_untracked(|items| items.contains(&hunk_index))
        {
            self.expanded.update(|items| {
                items.remove(&hunk_index);
            });
            return;
        }
        self.expanded.update(|items| {
            items.insert(hunk_index);
        });
        if !self
            .previews
            .with_untracked(|items| Preview::can_start(items.get(&hunk_index)))
        {
            return;
        }
        self.previews.update(|items| {
            items.insert(hunk_index, Preview::Loading);
        });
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
            let Ok(response) = task.await else {
                return;
            };
            self.pending
                .try_update_value(|reads| reads.0.remove(&hunk_index));
            self.previews.try_update(|items| {
                items.insert(hunk_index, Preview::from_response(response));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingPreviews, Preview};
    use futures::future::abortable;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    async fn leaving_the_diff_cancels_pending_hunks() {
        let mut pending = PendingPreviews::default();
        let (task, handle) = abortable(std::future::pending::<()>());
        pending.0.insert(0, handle);
        drop(pending);
        assert!(task.await.is_err());
    }

    #[wasm_bindgen_test]
    fn previews_retry_only_after_failure() {
        assert!(Preview::can_start(None));
        assert!(!Preview::can_start(Some(&Preview::Loading)));
        for result in [Ok(None), Err("offline".to_string())] {
            let state = Preview::from_response(result);
            assert!(matches!(state, Preview::Failed(_)));
            assert!(Preview::can_start(Some(&state)));
        }
    }
}
