use std::collections::HashMap;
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
use crate::pages::concurrency::{MutationSlot, ReadSlot};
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

#[derive(Clone, Copy)]
pub(super) struct RevisionArtifactController {
    pub(super) load_reads: ReadSlot,
    prefetch_reads: ReadSlot,
    content_reads: ReadSlot,
    media_reads: ReadSlot,
    pub(super) content: RwSignal<Artifact<ContentDiffReport>>,
    pub(super) media: RwSignal<Artifact<MediaDiffReport>>,
    diff_cache: RwSignal<HashMap<RevisionPair, ContentDiffReport>>,
    media_cache: RwSignal<HashMap<RevisionPair, MediaDiffReport>>,
}

pub(super) enum DiffAction {
    Edit(EditAction),
    Tag(TagAction),
}

#[derive(Clone, Copy)]
pub(super) struct RevisionArtifactEffectsInput {
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) queue: Memo<Vec<QueuedEdit>>,
    pub(super) selected_edit: ReadSignal<Option<QueuedEdit>>,
    pub(super) set_selected_edit: WriteSignal<Option<QueuedEdit>>,
    pub(super) writes: MutationSlot,
    pub(super) set_all_edits: WriteSignal<Vec<QueuedEdit>>,
    pub(super) set_action_status: WriteSignal<String>,
    pub(super) artifacts: RevisionArtifactController,
}

pub(super) fn create_revision_artifact_controller() -> RevisionArtifactController {
    RevisionArtifactController {
        load_reads: ReadSlot::new(),
        prefetch_reads: ReadSlot::new(),
        content_reads: ReadSlot::new(),
        media_reads: ReadSlot::new(),
        content: RwSignal::new(Artifact::Empty),
        media: RwSignal::new(Artifact::Empty),
        diff_cache: RwSignal::new(HashMap::new()),
        media_cache: RwSignal::new(HashMap::new()),
    }
}

pub(in crate::pages::patrol) fn cache_initial_artifacts(
    view: &LiveOperatorView,
    artifacts: RevisionArtifactController,
) {
    let Some(edit) = view.selected_index.and_then(|index| view.queue.get(index)) else {
        return;
    };
    // Entity revisions require the content-model-aware endpoint (ADR-0016).
    if sp42_core::derive_content_model_capabilities(edit.event.content_model.as_deref()).entity_diff
    {
        return;
    }
    let key = RevisionPair::from(edit);
    if let Some(diff) = &view.diff {
        artifacts.diff_cache.update(|cache| {
            cache.insert(key.clone(), ContentDiffReport::Text { diff: diff.clone() });
        });
    }
    if let Some(report) = &view.media_diff {
        artifacts.media_cache.update(|cache| {
            cache.insert(key, report.clone());
        });
    }
}

pub(super) fn prefetch_queue_diffs(view: &LiveOperatorView, artifacts: RevisionArtifactController) {
    let read = artifacts.prefetch_reads.begin();
    let queue: Vec<_> = view.queue.iter().map(RevisionPair::from).collect();
    wasm_bindgen_futures::spawn_local(async move {
        for key in queue {
            if key.old == 0
                || artifacts
                    .diff_cache
                    .try_with_untracked(|cache| cache.contains_key(&key))
                    != Some(false)
            {
                continue;
            }
            let Some(result) = read
                .run(fetch_content_diff(&key.wiki, key.rev, key.old))
                .await
            else {
                return;
            };
            match result {
                Ok(Some(report)) => {
                    artifacts.diff_cache.try_update(|cache| {
                        cache.entry(key).or_insert(report);
                    });
                }
                Ok(None) => continue,
                Err(error) => console::debug(&format!(
                    "[SP42] Diff prefetch failed for rev {} (HTTP status {:?})",
                    key.rev,
                    crate::platform::http::diagnostic_status(&error)
                )),
            }
        }
    });
}

pub(super) fn install_revision_artifact_effects(
    input: RevisionArtifactEffectsInput,
) -> Callback<(u64, DiffAction), bool> {
    install_selected_diff_effect(
        input.selected_rev_id,
        input.queue,
        input.set_selected_edit,
        input.artifacts,
    );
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

fn install_selected_diff_effect(
    selected_rev_id: ReadSignal<Option<u64>>,
    queue: Memo<Vec<QueuedEdit>>,
    set_selected_edit: WriteSignal<Option<QueuedEdit>>,
    artifacts: RevisionArtifactController,
) {
    Effect::new(move |previous: Option<Option<RevisionPair>>| {
        let rev_id = selected_rev_id.get();
        let edit = queue.with(|items| {
            items
                .iter()
                .find(|item| Some(item.event.rev_id) == rev_id)
                .cloned()
        });
        let key = edit.as_ref().map(RevisionPair::from);
        set_selected_edit.set(edit);
        if previous.as_ref() == Some(&key) {
            return key;
        }
        let Some(key) = key else {
            artifacts.content_reads.cancel();
            artifacts.media_reads.cancel();
            artifacts.content.set(Artifact::Empty);
            artifacts.media.set(Artifact::Empty);
            return None;
        };
        set_hash_rev(key.rev);
        select_content(artifacts, &key);
        select_media(artifacts, &key);
        Some(key)
    });
}

fn select_content(artifacts: RevisionArtifactController, key: &RevisionPair) {
    let read = artifacts.content_reads.begin();
    if let Some(diff) = artifacts
        .diff_cache
        .with_untracked(|cache| cache.get(key).cloned())
    {
        artifacts.content.set(Artifact::Ready(diff));
        return;
    }
    let key = key.clone();
    let ticket = Arc::new(());
    artifacts.content.set(Artifact::Loading(ticket.clone()));
    wasm_bindgen_futures::spawn_local(async move {
        let Some(result) = read
            .run(fetch_content_diff(&key.wiki, key.rev, key.old))
            .await
        else {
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

fn select_media(artifacts: RevisionArtifactController, key: &RevisionPair) {
    let read = artifacts.media_reads.begin();
    if let Some(media) = artifacts
        .media_cache
        .with_untracked(|cache| cache.get(key).cloned())
    {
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

fn finish_selected<T: Clone + Send + Sync + 'static>(
    state: RwSignal<Artifact<T>>,
    cache: RwSignal<HashMap<RevisionPair, T>>,
    key: RevisionPair,
    ticket: &Arc<()>,
    result: Result<Option<T>, String>,
) {
    // A superseded response cannot publish to either the view or its cache.
    state.try_update(|slot| {
        if slot.finish(ticket, result).is_ok()
            && let Artifact::Ready(data) = slot
        {
            cache.try_update(|items| {
                items.insert(key, data.clone());
            });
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
        wiki_id: edit.event.wiki_id,
        kind,
        rev_id: source,
        title: Some(edit.event.title),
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
                invalidate_current_diff(input.selected_edit, input.artifacts, source);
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

fn invalidate_current_diff(
    selected_edit: ReadSignal<Option<QueuedEdit>>,
    artifacts: RevisionArtifactController,
    rev_id: u64,
) {
    // A prior queue load may include a stale initial diff as well as a
    // separate prefetch. Retire both producers before evicting their data.
    artifacts.load_reads.cancel();
    artifacts.prefetch_reads.cancel();
    artifacts
        .diff_cache
        .try_update(|cache| cache.retain(|key, _| key.rev != rev_id));
    if let Some(Some(item)) = selected_edit.try_get_untracked()
        && item.event.rev_id == rev_id
    {
        select_content(artifacts, &RevisionPair::from(&item));
    }
}

/// Update the URL hash to reflect the selected revision.
fn set_hash_rev(rev_id: u64) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            if window
                .location()
                .set_hash(&format!("rev={rev_id}"))
                .is_err()
            {
                console::warn(
                    "[SP42] Revision selected, but the address bar could not be updated.",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Artifact, create_revision_artifact_controller, invalidate_current_diff};
    use leptos::prelude::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn invalidation_retires_both_paths_that_can_repopulate_a_diff() {
        let owner = Owner::new();
        owner.with(|| {
            let artifacts = create_revision_artifact_controller();
            let load = artifacts.load_reads.begin();
            let prefetch = artifacts.prefetch_reads.begin();
            let (selected, _) = signal(None);
            invalidate_current_diff(selected, artifacts, 10);
            assert!(!load.is_current());
            assert!(!prefetch.is_current());
            assert!(artifacts.prefetch_reads.begin().is_current());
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
