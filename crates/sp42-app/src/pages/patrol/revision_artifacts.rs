use super::queue_controller::{EditQueue, VisibleQueue};
mod retention;
use crate::platform::runtime::BrowserClock;
use retention::{Report, Reports, lookup, reports, store, store_visible};
use sp42_types::Clock;
use std::sync::Arc;

use crate::pages::{accepted_notice, refusal_detail};
use leptos::prelude::*;
use sp42_core::{
    ContentDiffReport, MediaDiffReport, QueuedEdit, SessionActionExecutionRequest,
    SessionActionKind,
};
use sp42_patrol::LiveOperatorView;

use crate::components::diff_viewer::{EditAction, TagAction};
use crate::pages::InvalidStateTransitionError;
use crate::pages::concurrency::{MutationSlot, PendingReads, ReadSlot, ReadTicket, join_read};
use crate::platform::auth::execute_dev_auth_action;
use crate::platform::console;
use crate::platform::live::{fetch_content_diff, fetch_media_diff};

#[derive(Clone, Debug)]
pub(super) enum Artifact<T> {
    Empty,
    Loading(Arc<()>),
    Ready(T),
    Failed(String),
}

impl<T> Artifact<T> {
    // Each selection, including a retry of the same revision, owns one completion.
    fn finish(
        &mut self,
        ticket: &Arc<()>,
        result: Result<Option<T>, String>,
    ) -> Result<(), InvalidStateTransitionError> {
        if !matches!(self, Self::Loading(active) if Arc::ptr_eq(active, ticket)) {
            return Err(InvalidStateTransitionError);
        }
        *self = match result {
            Ok(Some(value)) => Self::Ready(value),
            Ok(None) => Self::Empty,
            Err(error) => Self::Failed(error),
        };
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct RevisionPair {
    wiki: String,
    rev: u64,
    old: u64,
}

impl From<&QueuedEdit> for RevisionPair {
    fn from(item: &QueuedEdit) -> Self {
        Self {
            wiki: item.event.wiki_id.clone(),
            rev: item.event.rev_id,
            old: item.event.old_rev_id.unwrap_or(0),
        }
    }
}

type DiffResult = Result<Option<ContentDiffReport>, String>;

#[derive(Clone, Copy)]
pub(super) struct RevisionArtifactController {
    pub(super) load_reads: ReadSlot,
    prefetch_reads: ReadSlot,
    content_reads: ReadSlot,
    pending_diffs: PendingReads<RevisionPair, DiffResult>,
    media_reads: ReadSlot,
    pub(super) content: RwSignal<Artifact<ContentDiffReport>>,
    pub(super) media: RwSignal<Artifact<MediaDiffReport>>,
    active: StoredValue<Option<RevisionPair>>,
    diff_cache: Reports<ContentDiffReport>,
    media_cache: Reports<MediaDiffReport>,
}

pub(super) enum DiffAction {
    Edit(EditAction),
    Tag(TagAction),
}

pub(super) type SelectedEdit = Memo<Option<Arc<QueuedEdit>>>;

#[derive(Clone, Copy)]
pub(super) struct RevisionArtifactEffectsInput {
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) selected_edit: SelectedEdit,
    pub(super) writes: MutationSlot,
    pub(super) set_all_edits: WriteSignal<EditQueue>,
    pub(super) set_action_status: WriteSignal<String>,
    pub(super) artifacts: RevisionArtifactController,
}

pub(super) fn create_revision_artifact_controller() -> RevisionArtifactController {
    RevisionArtifactController {
        load_reads: ReadSlot::new(),
        prefetch_reads: ReadSlot::new(),
        content_reads: ReadSlot::new(),
        pending_diffs: StoredValue::new_local(Vec::new()),
        media_reads: ReadSlot::new(),
        content: RwSignal::new(Artifact::Empty),
        media: RwSignal::new(Artifact::Empty),
        active: StoredValue::new(None),
        diff_cache: reports(),
        media_cache: reports(),
    }
}

pub(super) struct InitialArtifacts {
    key: RevisionPair,
    diff: Option<ContentDiffReport>,
    media: Option<MediaDiffReport>,
}

impl InitialArtifacts {
    pub(super) fn take(view: &mut LiveOperatorView) -> Option<Self> {
        let edit = view.queue.get(view.selected_index?)?;
        // Entity revisions require the content-model-aware endpoint (ADR-0016).
        if sp42_core::derive_content_model_capabilities(edit.event.content_model.as_deref())
            .entity_diff
        {
            return None;
        }
        Some(Self {
            key: RevisionPair::from(edit),
            diff: view
                .diff
                .take()
                .map(|diff| ContentDiffReport::Text { diff }),
            media: view.media_diff.take(),
        })
    }

    pub(super) fn apply(
        self,
        artifacts: RevisionArtifactController,
        selected: Option<&QueuedEdit>,
    ) {
        // Hand the actual selection directly to the viewer. A report that
        // exceeds the retention budget still displays without a second GET.
        if selected.is_some_and(|edit| RevisionPair::from(edit) == self.key)
            && !artifacts
                .active
                .with_value(|active| active.as_ref() == Some(&self.key))
        {
            activate(artifacts, &self.key, self.diff, self.media);
            return;
        }
        if let Some(diff) = self.diff {
            store(artifacts.diff_cache, self.key.clone(), diff);
        }
        if let Some(media) = self.media {
            store(artifacts.media_cache, self.key, media);
        }
    }
}

const PREFETCH_LIMIT: usize = 8;

fn prefetch_candidates(
    pairs: impl Iterator<Item = RevisionPair>,
    selected: Option<&RevisionPair>,
    cached: impl Fn(&RevisionPair) -> bool,
) -> Vec<RevisionPair> {
    let mut keys = Vec::new();
    for key in pairs {
        if key.old == 0 || Some(&key) == selected || cached(&key) || keys.contains(&key) {
            continue;
        }
        keys.push(key);
        if keys.len() == PREFETCH_LIMIT {
            break;
        }
    }
    keys
}

fn content_request(
    artifacts: RevisionArtifactController,
    key: RevisionPair,
) -> Option<impl Future<Output = DiffResult>> {
    join_read(artifacts.pending_diffs, key.clone(), async move {
        fetch_content_diff(&key.wiki, key.rev, key.old).await
    })
}

// Two workers draw from the same queue. Either can refill its slot first,
// without allocating a scheduler for this small, fixed concurrency bound.
async fn prefetch_batch<T>(queue: &[T], fetch: impl AsyncFn(&T)) {
    let remaining = std::cell::Cell::new(queue);
    let worker = || async {
        // serial-io: Each worker picks one fresh key after the prior request completes.
        while let Some((key, rest)) = remaining.get().split_first() {
            remaining.set(rest);
            fetch(key).await;
        }
    };
    futures::join!(worker(), worker());
}

pub(super) fn prefetch_queue_diffs(
    queue: &[Arc<QueuedEdit>],
    selected_rev: Option<u64>,
    artifacts: RevisionArtifactController,
) {
    let read = artifacts.prefetch_reads.begin();
    let selected = queue
        .iter()
        .find(|edit| Some(edit.event.rev_id) == selected_rev)
        .map(|item| RevisionPair::from(item.as_ref()));
    let now = BrowserClock.now_ms();
    let keys = artifacts.diff_cache.with_value(|cache| {
        prefetch_candidates(
            queue.iter().map(|item| RevisionPair::from(item.as_ref())),
            selected.as_ref(),
            |key| cache.peek(key, now).is_some(),
        )
    });
    wasm_bindgen_futures::spawn_local(async move {
        // One cancellable batch. Registering per worker would overwrite the
        // other worker's abort handle whenever a new request started.
        read.run(prefetch_batch(&keys, async |key| {
            if !read.is_current()
                || artifacts
                    .diff_cache
                    .with_value(|cache| cache.peek(key, BrowserClock.now_ms()).is_some())
            {
                return;
            }
            let Some(request) = content_request(artifacts, key.clone()) else {
                return;
            };
            match request.await {
                Ok(Some(report)) => publish_prefetch(&read, artifacts.diff_cache, key, report),
                Ok(None) => {}
                Err(error) => console::debug(&format!(
                    "[SP42] Diff prefetch failed for rev {} (HTTP status {:?})",
                    key.rev,
                    crate::platform::http::diagnostic_status(&error)
                )),
            }
        }))
        .await;
    });
}

// A shared request can finish for a different consumer after cancellation.
// Check the batch ticket again at publication, and prefer any foreground fill.
fn publish_prefetch(
    read: &ReadTicket,
    cache: Reports<ContentDiffReport>,
    key: &RevisionPair,
    report: ContentDiffReport,
) {
    if read.is_current()
        && cache.with_value(|items| items.peek(key, BrowserClock.now_ms()).is_none())
    {
        store(cache, key.clone(), report);
    }
}

pub(super) fn install_revision_artifact_effects(
    input: RevisionArtifactEffectsInput,
) -> Callback<(u64, DiffAction), bool> {
    install_selected_diff_effect(input.selected_edit, input.artifacts);
    Callback::new(move |(source, action)| submit_diff(input, source, action))
}

/// Read `rev=N` from the URL hash fragment.
pub(in crate::pages::patrol) fn rev_id_from_hash() -> Option<u64> {
    #[cfg(target_arch = "wasm32")]
    {
        let hash = web_sys::window()?.location().hash().ok()?;
        let hash = hash.trim_start_matches('#');
        for part in hash.split('&') {
            if let Some(val) = part.strip_prefix("rev=") {
                return val.parse().ok();
            }
        }
        None
    }
}

pub(super) fn selected_metadata(
    selected_rev_id: ReadSignal<Option<u64>>,
    queue: VisibleQueue,
) -> SelectedEdit {
    Memo::new(move |_| {
        let rev_id = selected_rev_id.get()?;
        queue.with(|items| {
            items
                .iter()
                .find(|item| item.event.rev_id == rev_id)
                .cloned()
        })
    })
}

fn selected_pair(selected: SelectedEdit) -> Memo<Option<RevisionPair>> {
    Memo::new(move |_| selected.with(|edit| edit.as_deref().map(RevisionPair::from)))
}

// Score and group metadata can change while the editor is open. Only a
// different revision pair should replace the editor's content.
fn install_selected_diff_effect(selected: SelectedEdit, artifacts: RevisionArtifactController) {
    let pair = selected_pair(selected);
    Effect::new(move |_| {
        let next = pair.get();
        if artifacts.active.with_value(|current| current == &next) {
            return;
        }
        if let Some(key) = next {
            activate(artifacts, &key, None, None);
        } else {
            clear_selection(artifacts);
        }
    });
}

fn clear_selection(artifacts: RevisionArtifactController) {
    artifacts.active.set_value(None);
    artifacts.content_reads.cancel();
    artifacts.media_reads.cancel();
    artifacts.content.set(Artifact::Empty);
    artifacts.media.set(Artifact::Empty);
}

fn activate(
    artifacts: RevisionArtifactController,
    key: &RevisionPair,
    diff: Option<ContentDiffReport>,
    media: Option<MediaDiffReport>,
) {
    set_hash_rev(key.rev);
    artifacts.active.set_value(Some(key.clone()));
    select_content(artifacts, key, diff);
    select_media(artifacts, key, media);
}

fn select_content(
    artifacts: RevisionArtifactController,
    key: &RevisionPair,
    initial: Option<ContentDiffReport>,
) {
    let read = artifacts.content_reads.begin();
    if let Some(diff) = initial {
        store_visible(artifacts.diff_cache, key.clone(), &diff);
        artifacts.content.set(Artifact::Ready(diff));
        return;
    }
    if let Some(diff) = lookup(artifacts.diff_cache, key) {
        artifacts.content.set(Artifact::Ready(diff));
        return;
    }
    let key = key.clone();
    let Some(request) = content_request(artifacts, key.clone()) else {
        return;
    };
    let ticket = Arc::new(());
    artifacts.content.set(Artifact::Loading(ticket.clone()));
    wasm_bindgen_futures::spawn_local(async move {
        let Some(result) = read.run(request).await else {
            return;
        };
        finish_selected(
            artifacts.content,
            artifacts.diff_cache,
            key,
            &ticket,
            result,
        );
    });
}

fn select_media(
    artifacts: RevisionArtifactController,
    key: &RevisionPair,
    initial: Option<MediaDiffReport>,
) {
    let read = artifacts.media_reads.begin();
    if let Some(media) = initial {
        store_visible(artifacts.media_cache, key.clone(), &media);
        artifacts.media.set(Artifact::Ready(media));
        return;
    }
    if let Some(media) = lookup(artifacts.media_cache, key) {
        artifacts.media.set(Artifact::Ready(media));
        return;
    }
    if key.old == 0 {
        artifacts.media.set(Artifact::Empty);
        return;
    }
    let key = key.clone();
    let ticket = Arc::new(());
    artifacts.media.set(Artifact::Loading(ticket.clone()));
    wasm_bindgen_futures::spawn_local(async move {
        let Some(result) = read
            .run(fetch_media_diff(&key.wiki, key.rev, key.old))
            .await
        else {
            return;
        };
        finish_selected(artifacts.media, artifacts.media_cache, key, &ticket, result);
    });
}

fn finish_selected<T: Report>(
    state: RwSignal<Artifact<T>>,
    cache: Reports<T>,
    key: RevisionPair,
    ticket: &Arc<()>,
    result: Result<Option<T>, String>,
) {
    // A superseded response cannot publish to either the view or its cache.
    state.try_update(|slot| {
        if slot.finish(ticket, result).is_ok()
            && let Artifact::Ready(data) = slot
        {
            store_visible(cache, key, data);
        }
    });
}

fn submit_diff(input: RevisionArtifactEffectsInput, source: u64, action: DiffAction) -> bool {
    let set_status = input.set_action_status;
    let Some(permit) = input.writes.claim() else {
        set_status.set("Wait for the current action to finish before submitting another.".into());
        return false;
    };
    let Some(edit) = input.selected_edit.get_untracked().filter(|edit| {
        edit.event.rev_id == source && input.selected_rev_id.get_untracked() == Some(source)
    }) else {
        set_status.set("The selected revision changed. Nothing was submitted.".into());
        return false;
    };
    let (kind, summary, text, replacement, pending) = match action {
        DiffAction::Edit(edit) => (
            SessionActionKind::InlineEdit,
            "SP42: inline edit",
            edit.original_text,
            Some(edit.new_text),
            "Saving inline edit...",
        ),
        DiffAction::Tag(tag) => (
            SessionActionKind::TagCitationNeeded,
            "SP42: added {{refnec}}",
            tag.text,
            None,
            "Adding citation needed...",
        ),
    };
    let request = SessionActionExecutionRequest {
        wiki_id: edit.event.wiki_id.clone(),
        kind,
        rev_id: source,
        title: Some(edit.event.title.clone()),
        target_user: None,
        undo_after_rev_id: None,
        summary: Some(summary.to_string()),
        selected_text: Some(text),
        batch_rev_ids: None,
        replacement_text: replacement,
        node_locator: None,
        concern_kind: None,
        reason: None,
    };
    set_status.set(pending.to_string());
    wasm_bindgen_futures::spawn_local(async move {
        let _permit = permit;
        let result = execute_dev_auth_action(&request).await;
        if set_status.is_disposed() {
            return;
        }
        let tag = matches!(kind, SessionActionKind::TagCitationNeeded);
        match result {
            Ok(response) if response.accepted => {
                let label = if tag { "Citation needed tag" } else { "Edit" };
                set_status.set(accepted_notice(
                    format!("{label} saved on rev {source}"),
                    &response.warnings,
                ));
                if tag {
                    input
                        .set_all_edits
                        .update(|edits| edits.retain(|edit| edit.event.rev_id != source));
                }
                invalidate_after_write(
                    input.selected_edit,
                    input.artifacts,
                    &request.wiki_id,
                    &[source],
                );
            }
            Ok(response) => {
                let label = if tag { "Citation needed" } else { "Edit" };
                set_status.set(format!(
                    "{label} rejected: {}",
                    refusal_detail(
                        response.message.as_deref(),
                        response.api_code.as_deref(),
                        &response.warnings
                    )
                ));
            }
            Err(error) => {
                let label = if tag { "Citation" } else { "Edit" };
                set_status.set(format!("{label} error: {error}"));
            }
        }
    });
    true
}

pub(super) fn invalidate_after_write(
    selected_edit: SelectedEdit,
    artifacts: RevisionArtifactController,
    wiki: &str,
    revisions: &[u64],
) {
    let affected = |pair: &RevisionPair| {
        pair.wiki == wiki && (revisions.contains(&pair.rev) || revisions.contains(&pair.old))
    };
    artifacts.load_reads.cancel();
    artifacts.prefetch_reads.cancel();
    // A replacement may start before the aborted future is dropped.
    artifacts
        .pending_diffs
        .update_value(|reads| reads.retain(|(pair, _)| !affected(pair)));
    artifacts
        .diff_cache
        .update_value(|cache| cache.retain(|key, _| !affected(key)));
    artifacts
        .media_cache
        .update_value(|cache| cache.retain(|key, _| !affected(key)));

    if let Some(active) = artifacts.active.get_value().filter(affected) {
        clear_selection(artifacts);
        // Inline edits keep their source selected. An action that removed
        // it must leave the new selection to the normal pair effect.
        if selected_edit
            .with_untracked(|item| item.as_deref().map(RevisionPair::from))
            .as_ref()
            == Some(&active)
        {
            activate(artifacts, &active, None, None);
        }
    }
}

/// Update the URL hash to reflect the selected revision.
fn set_hash_rev(rev_id: u64) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window()
            && window
                .location()
                .set_hash(&format!("rev={rev_id}"))
                .is_err()
        {
            console::warn("[SP42] Revision selected, but the address bar could not be updated.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Artifact, create_revision_artifact_controller, invalidate_after_write};
    use leptos::prelude::*;
    use sp42_types::cache::BoundedCache;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn editor_depends_on_revision_pair_not_arrivals_or_metadata() {
        use crate::components::queue_column::test_edit;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let owner = Owner::new();
        owner.with(|| {
            let (selected, select) = signal(Some(7));
            let edits = RwSignal::new(vec![test_edit(7)]);
            let metadata = super::selected_metadata(selected, Memo::new(move |_| edits.get()));
            let pair = super::selected_pair(metadata);
            let renders = Arc::new(AtomicUsize::new(0));
            let count = renders.clone();
            let editor = Memo::new(move |_| {
                let key = pair.get();
                count.fetch_add(1, Ordering::Relaxed);
                key
            });
            let initial = editor.get_untracked();
            edits.update(|items| items.insert(0, test_edit(8)));
            assert_eq!(editor.get_untracked(), initial);
            edits.update(|items| Arc::make_mut(&mut items[1]).score.total = 75);
            assert_eq!(metadata.get_untracked().expect("metadata").score.total, 75);
            assert_eq!(editor.get_untracked(), initial);
            assert_eq!(renders.load(Ordering::Relaxed), 1);
            edits.update(|items| Arc::make_mut(&mut items[1]).event.old_rev_id = Some(2));
            assert_ne!(editor.get_untracked(), initial);
            select.set(Some(8));
            assert_eq!(editor.get_untracked().expect("new selection").rev, 8);
            select.set(None);
            assert!(editor.get_untracked().is_none());
            assert_eq!(renders.load(Ordering::Relaxed), 4);
        });
    }

    #[wasm_bindgen_test]
    fn prefetch_selects_distinct_complete_visible_pairs_within_budget() {
        let key = |wiki: &str, rev, old| super::RevisionPair {
            wiki: wiki.into(),
            rev,
            old,
        };
        let selected = key("enwiki", 12, 11);
        let candidates = super::prefetch_candidates(
            [
                selected.clone(),
                key("enwiki", 10, 0),
                key("enwiki", 11, 10),
                key("enwiki", 12, 9),
                key("enwiki", 12, 9),
                key("frwiki", 12, 11),
            ]
            .into_iter()
            .chain((20..50).map(|rev| key("enwiki", rev, rev - 1))),
            Some(&selected),
            |pair| pair.rev == 11,
        );
        assert_eq!(candidates.len(), super::PREFETCH_LIMIT);
        assert_eq!(candidates[0], key("enwiki", 12, 9));
        assert_eq!(candidates[1], key("frwiki", 12, 11));
        assert_eq!(candidates[2].rev, 20);
    }

    #[wasm_bindgen_test]
    async fn two_prefetch_workers_refill_and_cancel_together() {
        use std::{cell::RefCell, future::pending, rc::Rc};
        let owner = Owner::new();
        let slot = owner.with(super::ReadSlot::new);
        let ticket = slot.begin();
        let started = RefCell::new(Vec::new());
        let alive = Rc::new(());
        let batch = ticket.run(super::prefetch_batch(&[1, 2, 3, 4], async |key| {
            let _guard = alive.clone();
            started.borrow_mut().push(*key);
            if *key != 2 {
                pending::<()>().await;
            }
        }));
        futures::pin_mut!(batch);
        assert!(futures::poll!(&mut batch).is_pending());
        assert_eq!(*started.borrow(), [1, 2, 3]);
        assert_eq!(Rc::strong_count(&alive), 3);
        slot.cancel();
        assert_eq!(batch.await, None);
        assert_eq!(Rc::strong_count(&alive), 1);
    }

    fn pair(wiki: &str, rev: u64) -> super::RevisionPair {
        super::RevisionPair {
            wiki: wiki.into(),
            rev,
            old: rev - 1,
        }
    }

    fn content() -> super::ContentDiffReport {
        super::ContentDiffReport::Entity {
            diff: sp42_core::EntityDiffReport::default(),
        }
    }

    #[wasm_bindgen_test]
    fn accepted_batch_purges_both_caches_and_fences_old_foreground_and_prefetch() {
        let owner = Owner::new();
        owner.with(|| {
            let artifacts = create_revision_artifact_controller();
            let load = artifacts.load_reads.begin();
            let prefetch = artifacts.prefetch_reads.begin();
            let media = artifacts.media_reads.begin();
            let selected = Memo::new(move |_| None);
            let key = pair("enwiki", 10);
            let other = pair("frwiki", 10);
            let first = super::content_request(artifacts, key.clone()).expect("prefetch");
            let foreground = super::content_request(artifacts, key.clone()).expect("joined read");
            assert_eq!(artifacts.pending_diffs.with_value(Vec::len), 1);
            let other_wiki =
                super::content_request(artifacts, other.clone()).expect("independent read");
            assert_eq!(artifacts.pending_diffs.with_value(Vec::len), 2);
            for item in [
                key.clone(),
                pair("enwiki", 11),
                pair("enwiki", 15),
                other.clone(),
            ] {
                super::store(artifacts.diff_cache, item.clone(), content());
                super::store(
                    artifacts.media_cache,
                    item,
                    super::MediaDiffReport::default(),
                );
            }
            let ticket = Arc::new(());
            artifacts.active.set_value(Some(key.clone()));
            artifacts.content.set(Artifact::Loading(ticket.clone()));
            invalidate_after_write(selected, artifacts, "enwiki", &[10, 15]);
            assert_eq!(artifacts.pending_diffs.with_value(Vec::len), 1);
            drop((first, foreground, other_wiki));
            assert!(!load.is_current());
            assert!(!prefetch.is_current());
            assert!(!media.is_current());
            super::publish_prefetch(&prefetch, artifacts.diff_cache, &key, content());
            super::finish_selected(
                artifacts.content,
                artifacts.diff_cache,
                key.clone(),
                &ticket,
                Ok(Some(content())),
            );
            assert!(matches!(artifacts.content.get_untracked(), Artifact::Empty));
            assert!(matches!(artifacts.media.get_untracked(), Artifact::Empty));
            assert_eq!(artifacts.diff_cache.with_value(BoundedCache::len), 1);
            assert_eq!(artifacts.media_cache.with_value(BoundedCache::len), 1);
            assert!(super::lookup(artifacts.diff_cache, &other).is_some());
            assert!(super::lookup(artifacts.media_cache, &other).is_some());
            assert!(super::lookup(artifacts.diff_cache, &key).is_none());
            assert!(super::lookup(artifacts.media_cache, &key).is_none());
            let replacement = artifacts.prefetch_reads.begin();
            super::publish_prefetch(&replacement, artifacts.diff_cache, &key, content());
            assert!(super::lookup(artifacts.diff_cache, &key).is_some());
        });
    }

    #[wasm_bindgen_test]
    fn disposing_the_workspace_releases_all_artifacts_and_cannot_repopulate_the_next_owner() {
        let owner = Owner::new();
        let artifacts = owner.with(create_revision_artifact_controller);
        let key = pair("enwiki", 10);
        let prefetch = artifacts.prefetch_reads.begin();
        super::store(artifacts.diff_cache, key.clone(), content());
        super::store(
            artifacts.media_cache,
            key.clone(),
            super::MediaDiffReport::default(),
        );
        let request = super::content_request(artifacts, key.clone()).expect("active");
        drop(owner);
        assert!(artifacts.diff_cache.is_disposed());
        assert!(artifacts.media_cache.is_disposed());
        assert!(artifacts.pending_diffs.is_disposed());
        assert!(!prefetch.is_current());
        let next = Owner::new();
        next.with(|| {
            let fresh = create_revision_artifact_controller();
            super::publish_prefetch(&prefetch, artifacts.diff_cache, &key, content());
            assert!(fresh.diff_cache.with_value(BoundedCache::is_empty));
            assert!(fresh.media_cache.with_value(BoundedCache::is_empty));
            assert!(fresh.pending_diffs.with_value(Vec::is_empty));
        });
        drop(request);
    }

    #[wasm_bindgen_test]
    fn oversized_active_result_displays_even_when_initial_cache_admission_fails() {
        use super::{MediaDiffReport, Report};
        use crate::components::queue_column::test_edit;
        let owner = Owner::new();
        owner.with(|| {
            let artifacts = create_revision_artifact_controller();
            let edit = test_edit(10);
            let initial = super::InitialArtifacts {
                key: pair("enwiki", 10),
                diff: Some(content()),
                media: Some(MediaDiffReport {
                    notes: vec![String::with_capacity(MediaDiffReport::LIMIT)],
                    ..Default::default()
                }),
            };
            initial.apply(artifacts, Some(edit.as_ref()));
            assert!(artifacts.media_cache.with_value(BoundedCache::is_empty));
            assert!(
                artifacts
                    .media
                    .with_untracked(|state| matches!(state, Artifact::Ready(_)))
            );
            for rev in 10..110 {
                super::store(artifacts.diff_cache, pair("enwiki", rev), content());
                super::store(
                    artifacts.media_cache,
                    pair("enwiki", rev),
                    MediaDiffReport {
                        notes: vec![String::with_capacity(256 * 1024)],
                        ..Default::default()
                    },
                );
            }
            assert_eq!(artifacts.diff_cache.with_value(BoundedCache::len), 16);
            artifacts.media_cache.with_value(|cache| {
                assert!(cache.len() < 8);
                assert!(cache.weight() <= MediaDiffReport::LIMIT);
            });
        });
    }

    #[wasm_bindgen_test]
    fn only_the_current_pending_request_can_complete_once() {
        let old = Arc::new(());
        let active = Arc::new(());
        let mut slot = Artifact::Loading(active.clone());
        assert!(slot.finish(&old, Ok(Some(1))).is_err());
        assert!(slot.finish(&active, Ok(Some(2))).is_ok());
        assert!(slot.finish(&active, Err("late".to_string())).is_err());
        assert!(matches!(slot, Artifact::Ready(2)));
    }

    #[wasm_bindgen_test]
    fn missing_failed_and_cleared_are_distinct() {
        let ticket = Arc::new(());
        let mut slot = Artifact::<u64>::Loading(ticket.clone());
        slot.finish(&ticket, Ok(None)).expect("empty");
        assert!(matches!(slot, Artifact::Empty));
        assert!(slot.finish(&ticket, Ok(Some(42))).is_err());
        slot = Artifact::Loading(ticket.clone());
        slot.finish(&ticket, Err("offline".to_string()))
            .expect("failure");
        assert!(matches!(slot, Artifact::Failed(_)));
    }
}
