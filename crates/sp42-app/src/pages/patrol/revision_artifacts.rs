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
    pub(super) content: RwSignal<Artifact<ContentDiffReport>>,
    pub(super) media: RwSignal<Artifact<MediaDiffReport>>,
    diff_cache: RwSignal<HashMap<RevisionPair, ContentDiffReport>>,
    media_cache: RwSignal<HashMap<RevisionPair, MediaDiffReport>>,
    edit_action: ReadSignal<Option<EditAction>>,
    pub(in crate::pages::patrol) set_edit_action: WriteSignal<Option<EditAction>>,
    tag_action: ReadSignal<Option<TagAction>>,
    pub(in crate::pages::patrol) set_tag_action: WriteSignal<Option<TagAction>>,
}

pub(super) struct RevisionArtifactEffectsInput {
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) queue: Memo<Vec<QueuedEdit>>,
    pub(super) selected_edit: ReadSignal<Option<QueuedEdit>>,
    pub(super) set_selected_edit: WriteSignal<Option<QueuedEdit>>,
    pub(super) all_edits: ReadSignal<Vec<QueuedEdit>>,
    pub(super) set_all_edits: WriteSignal<Vec<QueuedEdit>>,
    pub(super) set_action_status: WriteSignal<String>,
    pub(super) artifacts: RevisionArtifactController,
}

pub(super) fn create_revision_artifact_controller() -> RevisionArtifactController {
    let (edit_action, set_edit_action) = signal(None::<EditAction>);
    let (tag_action, set_tag_action) = signal(None::<TagAction>);

    RevisionArtifactController {
        content: RwSignal::new(Artifact::Empty),
        media: RwSignal::new(Artifact::Empty),
        diff_cache: RwSignal::new(HashMap::new()),
        media_cache: RwSignal::new(HashMap::new()),
        edit_action,
        set_edit_action,
        tag_action,
        set_tag_action,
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
            match fetch_content_diff(&key.wiki, key.rev, key.old).await {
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

pub(super) fn install_revision_artifact_effects(input: RevisionArtifactEffectsInput) {
    let RevisionArtifactEffectsInput {
        selected_rev_id,
        queue,
        selected_edit,
        set_selected_edit,
        all_edits,
        set_all_edits,
        set_action_status,
        artifacts,
    } = input;

    install_selected_diff_effect(selected_rev_id, queue, set_selected_edit, artifacts);
    install_inline_edit_effect(selected_edit, set_action_status, artifacts);
    install_tag_action_effect(
        selected_edit,
        all_edits,
        set_all_edits,
        set_action_status,
        artifacts,
    );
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
        let result = fetch_content_diff(&key.wiki, key.rev, key.old).await;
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
        let result = fetch_media_diff(&key.wiki, key.rev, key.old).await;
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

fn install_inline_edit_effect(
    selected_edit: ReadSignal<Option<QueuedEdit>>,
    set_action_status: WriteSignal<String>,
    artifacts: RevisionArtifactController,
) {
    Effect::new(move |_| {
        let Some(action) = artifacts.edit_action.get() else {
            return;
        };
        artifacts.set_edit_action.set(None);
        let Some(edit) = selected_edit.get_untracked() else {
            set_action_status.set("No selected revision. Nothing was submitted.".into());
            return;
        };
        let request = SessionActionExecutionRequest {
            wiki_id: edit.event.wiki_id.clone(),
            kind: SessionActionKind::InlineEdit,
            rev_id: edit.event.rev_id,
            title: Some(edit.event.title.clone()),
            target_user: None,
            undo_after_rev_id: None,
            summary: Some("SP42: inline edit".to_string()),
            selected_text: Some(action.original_text),
            batch_rev_ids: None,
            replacement_text: Some(action.new_text),
            node_locator: None,
            concern_kind: None,
            reason: None,
        };
        console::info(&format!("[SP42] inline edit on rev {}", request.rev_id));
        set_action_status.set("Saving inline edit...".to_string());
        wasm_bindgen_futures::spawn_local(async move {
            match execute_dev_auth_action(&request).await {
                Ok(response) if response.accepted => {
                    set_action_status.set(accepted_notice(
                        format!("Edit saved on rev {}", request.rev_id),
                        &response.warnings,
                    ));
                    invalidate_current_diff(selected_edit, artifacts, request.rev_id);
                }
                Ok(response) => set_action_status.set(format!(
                    "Edit rejected: {}",
                    refusal_detail(
                        response.message.as_deref(),
                        response.api_code.as_deref(),
                        &response.warnings
                    )
                )),
                Err(error) => set_action_status.set(format!("Edit error: {error}")),
            }
        });
    });
}

fn install_tag_action_effect(
    selected_edit: ReadSignal<Option<QueuedEdit>>,
    all_edits: ReadSignal<Vec<QueuedEdit>>,
    set_all_edits: WriteSignal<Vec<QueuedEdit>>,
    set_action_status: WriteSignal<String>,
    artifacts: RevisionArtifactController,
) {
    Effect::new(move |_| {
        let Some(action) = artifacts.tag_action.get() else {
            return;
        };
        artifacts.set_tag_action.set(None);

        let Some(edit) = selected_edit.get_untracked() else {
            set_action_status.set("No selected revision. Nothing was submitted.".into());
            return;
        };

        let request = SessionActionExecutionRequest {
            wiki_id: edit.event.wiki_id.clone(),
            kind: SessionActionKind::TagCitationNeeded,
            rev_id: edit.event.rev_id,
            title: Some(edit.event.title.clone()),
            target_user: None,
            undo_after_rev_id: None,
            summary: Some("SP42: added {{refnec}}".to_string()),
            selected_text: Some(action.text),
            batch_rev_ids: None,
            replacement_text: None,
            node_locator: None,
            concern_kind: None,
            reason: None,
        };

        set_action_status.set("Adding citation needed...".to_string());
        wasm_bindgen_futures::spawn_local(async move {
            match execute_dev_auth_action(&request).await {
                Ok(response) if response.accepted => {
                    set_action_status.set(accepted_notice(
                        format!("Citation needed tag saved on rev {}", request.rev_id),
                        &response.warnings,
                    ));
                    let mut edits = all_edits.get_untracked();
                    if let Some(pos) = edits
                        .iter()
                        .position(|edit| edit.event.rev_id == request.rev_id)
                    {
                        edits.remove(pos);
                        set_all_edits.set(edits);
                    }
                    invalidate_current_diff(selected_edit, artifacts, request.rev_id);
                }
                Ok(response) => {
                    set_action_status.set(format!(
                        "Citation needed rejected: {}",
                        refusal_detail(
                            response.message.as_deref(),
                            response.api_code.as_deref(),
                            &response.warnings
                        )
                    ));
                }
                Err(error) => {
                    set_action_status.set(format!("Citation error: {error}"));
                }
            }
        });
    });
}

fn invalidate_current_diff(
    selected_edit: ReadSignal<Option<QueuedEdit>>,
    artifacts: RevisionArtifactController,
    rev_id: u64,
) {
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
    use super::{Arc, Artifact};
    use wasm_bindgen_test::wasm_bindgen_test;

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
