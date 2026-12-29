use super::queue_controller::{EditQueue, VisibleQueue};
use super::revision_artifacts::{RevisionArtifactController, SelectedEdit, invalidate_after_write};
use std::collections::HashMap;

use crate::components::action_bar::action_available;
use crate::pages::concurrency::MutationSlot;
use crate::pages::{accepted_notice, refusal_detail};
use leptos::prelude::*;
use sp42_core::{QueuedEdit, SessionActionExecutionRequest, SessionActionKind};
use sp42_live::{LiveOperatorActionPreflight, build_live_operator_action_preflight};

use super::load_controller::{LoadMode, PatrolView};
use crate::platform::auth::execute_dev_auth_action;
use crate::platform::console;

pub(super) struct PatrolActionController {
    pub(super) preflight: Memo<Option<LiveOperatorActionPreflight>>,
    pub(super) submit_action: Callback<SessionActionKind>,
    pub(super) set_skip_trigger: WriteSignal<bool>,
    pub(super) action_pending: Memo<bool>,
    pub(super) action_status: ReadSignal<String>,
    pub(super) set_action_status: WriteSignal<String>,
}

#[derive(Clone, Copy)]
pub(super) struct PatrolActionControllerInput {
    pub(super) writes: MutationSlot,
    pub(super) artifacts: RevisionArtifactController,
    pub(super) view_data: ReadSignal<Option<PatrolView>>,
    pub(super) selected_edit: SelectedEdit,
    pub(super) review_note: ReadSignal<String>,
    pub(super) set_review_note: WriteSignal<String>,
    pub(super) group_rev_ids: ReadSignal<HashMap<u64, Vec<u64>>>,
    pub(super) queue: VisibleQueue,
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) set_all_edits: WriteSignal<EditQueue>,
    pub(super) selected_index: Memo<usize>,
    pub(super) set_selected_rev_id: WriteSignal<Option<u64>>,
    pub(super) reload_after_action: Action<LoadMode, ()>,
}

pub(super) fn create_patrol_action_controller(
    input: &PatrolActionControllerInput,
) -> PatrolActionController {
    let input = *input;
    let (skip_trigger, set_skip_trigger) = signal(false);
    let (action_status, set_action_status) = signal(String::new());

    let action_pending = Memo::new(move |_| input.writes.pending());
    let preflight = Memo::new(move |_| {
        input.view_data.with(|loaded| {
            loaded.as_ref().map(|view| {
                let selected = input.selected_rev_id.get();
                input.selected_edit.with(|edit| {
                    let Some(edit) = edit.as_ref().filter(|edit| {
                        Some(edit.event.rev_id) == selected && edit.event.wiki_id == view.wiki_id
                    }) else {
                        return LiveOperatorActionPreflight::default();
                    };
                    selected_preflight(&view.action_preflight, edit.event.rev_id, || {
                        build_live_operator_action_preflight(
                            Some(edit),
                            &view.capabilities,
                            &view.action_status,
                            None,
                        )
                    })
                })
            })
        })
    });
    let submit_action =
        Callback::new(move |kind| submit(&input, preflight, kind, set_action_status));
    install_skip_effect(
        skip_trigger,
        set_skip_trigger,
        input.selected_index,
        input.queue,
        input.set_selected_rev_id,
    );

    PatrolActionController {
        preflight,
        submit_action,
        set_skip_trigger,
        action_pending,
        action_status,
        set_action_status,
    }
}

// A matching server decision, including a denial, is authoritative. When the
// operator selects another edit, derive its preflight with the server policy.
fn selected_preflight(
    server: &LiveOperatorActionPreflight,
    revision: u64,
    for_selection: impl FnOnce() -> LiveOperatorActionPreflight,
) -> LiveOperatorActionPreflight {
    if server.selected_rev_id == Some(revision) {
        server.clone()
    } else {
        for_selection()
    }
}

fn submit(
    input: &PatrolActionControllerInput,
    preflight: Memo<Option<LiveOperatorActionPreflight>>,
    kind: SessionActionKind,
    set_action_status: WriteSignal<String>,
) {
    // Capture the displayed revision, group and draft in the input event itself.
    let Some(permit) = input.writes.claim() else {
        return;
    };
    let Some(wiki_id) = input
        .view_data
        .with_untracked(|loaded| loaded.as_ref().map(|view| view.wiki_id.clone()))
    else {
        set_action_status.set("Wait for the queue to load before taking an action.".into());
        return;
    };
    let Some(edit) = input
        .selected_edit
        .get_untracked()
        .filter(|edit| Some(edit.event.rev_id) == input.selected_rev_id.get_untracked())
    else {
        set_action_status.set("Select an edit before taking an action.".into());
        return;
    };
    if !preflight.with_untracked(|current| {
        current.as_ref().is_some_and(|decision| {
            decision.selected_rev_id == Some(edit.event.rev_id) && action_available(decision, kind)
        })
    }) {
        set_action_status.set(format!("{} is unavailable for this edit.", kind.label()));
        return;
    }
    let note = input.review_note.get_untracked();
    let request = build_action_request(wiki_id, &edit, kind, &note, &input.group_rev_ids);
    log_action_request(&request, &edit);

    let input = *input;
    wasm_bindgen_futures::spawn_local(async move {
        let _permit = permit;
        let result = execute_dev_auth_action(&request).await;
        if set_action_status.is_disposed() {
            return;
        }
        match result {
            Ok(response) if response.accepted => {
                set_action_status.set(accepted_notice(
                    format!("{} accepted for rev {}", kind.label(), request.rev_id),
                    &response.warnings,
                ));
                remove_accepted_edit(&input, &request, &note);
                input.reload_after_action.dispatch_local(LoadMode::Refresh);
            }
            Ok(response) => {
                set_action_status.set(format!(
                    "{} rejected: {}",
                    kind.label(),
                    refusal_detail(
                        response.message.as_deref(),
                        response.api_code.as_deref(),
                        &response.warnings
                    )
                ));
            }
            Err(error) => {
                // A 401 here re-gates to login via the global unauthorized
                // handler (platform/http.rs); no per-page session retry. Codex #90.
                set_action_status.set(format!("Action error: {error}"));
            }
        }
    });
}

fn install_skip_effect(
    skip_trigger: ReadSignal<bool>,
    set_skip_trigger: WriteSignal<bool>,
    selected_index: Memo<usize>,
    queue: VisibleQueue,
    set_selected_rev_id: WriteSignal<Option<u64>>,
) {
    Effect::new(move |_| {
        if skip_trigger.get() {
            set_skip_trigger.set(false);
            let idx = selected_index.get();
            let next =
                queue.with_untracked(|items| items.get(idx + 1).map(|edit| edit.event.rev_id));
            if let Some(rev_id) = next {
                set_selected_rev_id.set(Some(rev_id));
            }
        }
    });
}

fn build_action_request(
    wiki_id: String,
    edit: &QueuedEdit,
    kind: SessionActionKind,
    review_note: &str,
    group_rev_ids: &ReadSignal<HashMap<u64, Vec<u64>>>,
) -> SessionActionExecutionRequest {
    SessionActionExecutionRequest {
        wiki_id,
        kind,
        rev_id: edit.event.rev_id,
        title: Some(edit.event.title.clone()),
        target_user: Some(edit.event.performer.stable_label().to_owned()),
        undo_after_rev_id: edit.event.old_rev_id,
        summary: Some(action_summary(review_note)),
        selected_text: None,
        batch_rev_ids: group_rev_ids
            .with_untracked(|groups| groups.get(&edit.event.rev_id).cloned()),
        replacement_text: None,
        node_locator: None,
        concern_kind: None,
        reason: None,
    }
}

fn action_summary(note: &str) -> String {
    if note.is_empty() {
        "SP42".to_string()
    } else {
        format!("SP42: {note}")
    }
}

fn log_action_request(request: &SessionActionExecutionRequest, edit: &QueuedEdit) {
    let batch_count = request.batch_rev_ids.as_ref().map_or(1, Vec::len);
    console::info(&format!(
        "[SP42] action {} on rev {} (batch={})",
        request.kind.label(),
        edit.event.rev_id,
        batch_count
    ));
}

fn remove_accepted_edit(
    input: &PatrolActionControllerInput,
    request: &SessionActionExecutionRequest,
    submitted_note: &str,
) {
    let acted_rev = request.rev_id;
    let next_rev = input.queue.with_untracked(|current_queue| {
        current_queue
            .iter()
            .skip_while(|candidate| candidate.event.rev_id != acted_rev)
            .nth(1)
            .or_else(|| {
                current_queue
                    .iter()
                    .rev()
                    .skip_while(|candidate| candidate.event.rev_id != acted_rev)
                    .nth(1)
            })
            .map(|candidate| candidate.event.rev_id)
    });

    let submitted = request
        .batch_rev_ids
        .as_deref()
        .unwrap_or(std::slice::from_ref(&acted_rev));
    input.set_all_edits.update(|edits| {
        edits.retain(|candidate| !submitted.contains(&candidate.event.rev_id));
    });
    if input.selected_rev_id.get_untracked() == Some(acted_rev) {
        input.set_selected_rev_id.set(next_rev);
        input
            .set_review_note
            .update(|note| clear_submitted_note(note, submitted_note));
    }
    invalidate_after_write(
        input.selected_edit,
        input.artifacts,
        &request.wiki_id,
        submitted,
    );
}

fn clear_submitted_note(note: &mut String, submitted: &str) {
    if note == submitted {
        note.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn the_active_revision_controls_toolbar_and_keyboard_permissions() {
        let denied = LiveOperatorActionPreflight {
            selected_rev_id: Some(12),
            ..Default::default()
        };
        let approved = || LiveOperatorActionPreflight {
            selected_rev_id: Some(13),
            recommendations: vec![sp42_live::LiveOperatorActionRecommendation {
                kind: SessionActionKind::Patrol,
                request: None,
                available: true,
                recommended: true,
                retry_class: sp42_live::LiveOperatorRetryClass::NotNeeded,
                reasons: vec![],
            }],
            ..Default::default()
        };
        let current = selected_preflight(&denied, 12, approved);
        assert!(!action_available(&current, SessionActionKind::Patrol));
        let next = selected_preflight(&denied, 13, approved);
        assert!(action_available(&next, SessionActionKind::Patrol));
        let back = selected_preflight(&next, 12, || denied);
        assert!(!action_available(&back, SessionActionKind::Patrol));
    }

    #[wasm_bindgen_test]
    fn only_a_matching_submitted_draft_is_cleared() {
        let mut note = String::from("new draft");
        clear_submitted_note(&mut note, "old draft");
        assert_eq!(note, "new draft");
        clear_submitted_note(&mut note, "new draft");
        assert!(note.is_empty());
    }
}
