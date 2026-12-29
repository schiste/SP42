use super::eventstream_controller::MAX_QUEUE_EDITS;
use super::queue_controller::{EditQueue, VisibleQueue};
use leptos::prelude::*;
use sp42_core::{ActionExecutionLogEntry, ActionExecutionStatusReport, DevAuthCapabilityReport};
use sp42_live::LiveOperatorActionPreflight;
use sp42_patrol::{LiveOperatorView, PatrolScenarioReport, ShellStateModel};
use std::collections::HashSet;

use super::revision_artifacts::{
    InitialArtifacts, RevisionArtifactController, prefetch_queue_diffs, rev_id_from_hash,
};
use crate::platform::auth::bootstrap_local_session;
use crate::platform::console;
use crate::platform::live::{PatrolFilterParams, fetch_live_operator_view};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoadMode {
    Replace,
    // Preserve local edits and live arrivals after an accepted write.
    Refresh,
}

// The wire view also contains the queue, diffs, debug snapshots and reports.
// Keep one owner for each rendered artifact and drop unused data after validation.
pub(super) struct PatrolView {
    pub(super) wiki_id: String,
    pub(super) queue_count: usize,
    pub(super) username: Option<String>,
    pub(super) bridge_mode: String,
    pub(super) local_token_available: bool,
    pub(super) capabilities: DevAuthCapabilityReport,
    pub(super) action_status: ActionExecutionStatusReport,
    pub(super) action_preflight: LiveOperatorActionPreflight,
    pub(super) backoffice: Backoffice,
}

#[derive(Clone)]
pub(super) struct Backoffice {
    pub(super) scenario_report: PatrolScenarioReport,
    pub(super) shell_state: ShellStateModel,
    pub(super) history_entries: Vec<ActionExecutionLogEntry>,
}

pub(super) struct PatrolLoadController {
    pub(super) view_data: ReadSignal<Option<PatrolView>>,
    pub(super) load_error: ReadSignal<Option<String>>,
    pub(super) next_continue: ReadSignal<Option<String>>,
    pub(super) bootstrap_attempted: ReadSignal<bool>,
    pub(super) bootstrap_error: ReadSignal<Option<String>>,
    pub(super) set_bootstrap_attempted: WriteSignal<bool>,
    pub(super) load_action: Action<LoadMode, ()>,
}

pub(super) struct PatrolLoadControllerInput {
    pub(super) active_wiki_id: String,
    pub(super) filters: ReadSignal<PatrolFilterParams>,
    pub(super) queue: VisibleQueue,
    pub(super) selected_index: Memo<usize>,
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) set_selected_rev_id: WriteSignal<Option<u64>>,
    pub(super) all_edits: ReadSignal<EditQueue>,
    pub(super) set_all_edits: WriteSignal<EditQueue>,
    pub(super) artifacts: RevisionArtifactController,
}

#[derive(Clone, Copy)]
struct ApplyLoadedViewContext {
    set_view_data: WriteSignal<Option<PatrolView>>,
    set_load_error: WriteSignal<Option<String>>,
    set_next_continue: WriteSignal<Option<String>>,
    queue: VisibleQueue,
    selected_rev_id: ReadSignal<Option<u64>>,
    set_selected_rev_id: WriteSignal<Option<u64>>,
    all_edits: ReadSignal<EditQueue>,
    set_all_edits: WriteSignal<EditQueue>,
    artifacts: RevisionArtifactController,
}

pub(super) fn create_patrol_load_controller(
    input: PatrolLoadControllerInput,
) -> PatrolLoadController {
    let (view_data, set_view_data) = signal(None::<PatrolView>);
    let (load_error, set_load_error) = signal(None::<String>);
    let (next_continue, set_next_continue) = signal(None::<String>);
    let (bootstrap_attempted, set_bootstrap_attempted) = signal(false);
    let (bootstrap_error, set_bootstrap_error) = signal(None::<String>);

    let apply_context = ApplyLoadedViewContext {
        set_view_data,
        set_load_error,
        set_next_continue,
        queue: input.queue,
        selected_rev_id: input.selected_rev_id,
        set_selected_rev_id: input.set_selected_rev_id,
        all_edits: input.all_edits,
        set_all_edits: input.set_all_edits,
        artifacts: input.artifacts,
    };

    let load_wiki_id = input.active_wiki_id.clone();
    let reads = input.artifacts.load_reads;
    let load_action = Action::new_local(move |mode: &LoadMode| {
        let ticket = reads.begin();
        let mode = *mode;
        let wiki_id = load_wiki_id.clone();
        let mut filters = input.filters.get_untracked();
        filters.selected_index = Some(input.selected_index.get_untracked());
        let selection = input.selected_rev_id.get_untracked();
        let before = input.all_edits.with_untracked(|edits| {
            edits
                .iter()
                .map(|edit| edit.event.rev_id)
                .collect::<HashSet<_>>()
        });
        async move {
            let Some(result) = ticket
                .run(fetch_live_operator_view(&wiki_id, &filters))
                .await
            else {
                return;
            };
            let mut view = match result {
                Ok(view) => view,
                Err(error) => {
                    apply_context.set_load_error.set(Some(error));
                    return;
                }
            };
            if view.auth.username.is_none() && !bootstrap_attempted.get_untracked() {
                set_bootstrap_attempted.set(true);
                // Let an already submitted login finish, even if this read is replaced.
                let result = bootstrap_local_session().await;
                if !ticket.is_current() {
                    return;
                }
                match result {
                    Ok(status) if status.authenticated => {
                        set_bootstrap_error.set(None);
                        let Some(result) = ticket.run(fetch_live_operator_view(&wiki_id, &filters)).await else {
                            return;
                        };
                        match result {
                            Ok(authenticated) => view = authenticated,
                            Err(error) => {
                                apply_context.set_load_error.set(Some(error));
                                return;
                            }
                        }
                    }
                    Ok(_) => set_bootstrap_error.set(Some(
                        "Bootstrap succeeded but session not authenticated. Check .env.wikimedia.local token.".to_string(),
                    )),
                    Err(error) => set_bootstrap_error.set(Some(format!("Bootstrap failed: {error}"))),
                }
            }
            apply_loaded_view(view, apply_context, mode, selection, &before);
        }
    });

    Effect::new(move |ran: Option<bool>| {
        if ran.is_none() {
            load_action.dispatch_local(LoadMode::Replace);
        }
        true
    });

    PatrolLoadController {
        view_data,
        load_error,
        next_continue,
        bootstrap_attempted,
        bootstrap_error,
        set_bootstrap_attempted,
        load_action,
    }
}

fn apply_loaded_view(
    mut view: LiveOperatorView,
    context: ApplyLoadedViewContext,
    mode: LoadMode,
    selection: Option<u64>,
    before: &HashSet<u64>,
) {
    context.set_load_error.set(None);
    let queue_count = view.queue.len();
    let has_diff = view.diff.is_some();
    context.set_next_continue.set(view.next_continue.take());
    // A post-write refresh updates status only. Its server selection may
    // still reference an accepted edit that is gone from the local queue.
    if mode == LoadMode::Replace {
        let initial = InitialArtifacts::take(&mut view);
        console::info(&format!(
            "[SP42] server load: {queue_count} edits, diff={has_diff}"
        ));
        let merged = context.all_edits.with_untracked(|current| {
            merge_arrivals(
                before,
                current,
                view.queue.into_iter().map(std::sync::Arc::new).collect(),
                |edit| edit.event.rev_id,
            )
        });
        let current = context.selected_rev_id.get_untracked();
        let preferred = if current != selection {
            current
        } else {
            rev_id_from_hash().or(current)
        };
        let next = preferred
            .filter(|rev| merged.iter().any(|edit| edit.event.rev_id == *rev))
            .or_else(|| merged.first().map(|edit| edit.event.rev_id));
        context.set_all_edits.set(merged);
        context.set_selected_rev_id.set(next);
        if let Some(initial) = initial {
            let selected = context.queue.with_untracked(|queue| {
                queue
                    .iter()
                    .find(|edit| Some(edit.event.rev_id) == next)
                    .cloned()
            });
            initial.apply(context.artifacts, selected.as_deref());
        }
    }
    // Grouping may change the old revision. Prefetch the exact pairs the
    // foreground will request, excluding hidden and already removed rows.
    let selected = context.selected_rev_id.get_untracked();
    context.queue.with_untracked(|queue| {
        prefetch_queue_diffs(queue, selected, context.artifacts);
    });
    context.set_view_data.set(Some(PatrolView {
        wiki_id: view.wiki_id,
        queue_count,
        username: view.auth.username,
        bridge_mode: view.auth.bridge_mode,
        local_token_available: view.auth.local_token_available,
        capabilities: view.capabilities,
        action_status: view.action_status,
        action_preflight: view.action_preflight,
        backoffice: Backoffice {
            scenario_report: view.scenario_report,
            shell_state: view.shell_state,
            history_entries: view.action_history.entries,
        },
    }));
}

// Keep events that arrived during the read, prefer authoritative rows for
// duplicate revisions, and never resurrect a revision removed by a write.
fn merge_arrivals<T: Clone>(
    before: &HashSet<u64>,
    current: &[T],
    incoming: Vec<T>,
    revision: impl Fn(&T) -> u64,
) -> Vec<T> {
    let present: HashSet<_> = current.iter().map(&revision).collect();
    let server: HashSet<_> = incoming.iter().map(&revision).collect();
    current
        .iter()
        .filter(|item| {
            let rev = revision(item);
            !before.contains(&rev) && !server.contains(&rev)
        })
        .cloned()
        .chain(incoming.into_iter().filter(|item| {
            let rev = revision(item);
            !before.contains(&rev) || present.contains(&rev)
        }))
        .take(MAX_QUEUE_EDITS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn refresh_keeps_new_events_once_and_does_not_restore_accepted_edits() {
        let before = HashSet::from([1, 2]);
        assert_eq!(
            merge_arrivals(&before, &[4, 3, 2], vec![3, 2, 1], |n| *n),
            [4, 3, 2]
        );
        let many: Vec<u64> = (0..300).collect();
        assert_eq!(
            merge_arrivals(&HashSet::new(), &many, vec![], |n| *n).len(),
            MAX_QUEUE_EDITS
        );
    }
}
