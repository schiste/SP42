use super::eventstream_controller::MAX_QUEUE_EDITS;
use leptos::prelude::*;
use sp42_core::QueuedEdit;
use sp42_patrol::LiveOperatorView;
use std::collections::HashSet;

use super::revision_artifacts::{
    RevisionArtifactController, cache_initial_artifacts, prefetch_queue_diffs, rev_id_from_hash,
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

pub(super) struct PatrolLoadController {
    pub(super) view_data: ReadSignal<Option<LiveOperatorView>>,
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
    pub(super) queue: Memo<Vec<QueuedEdit>>,
    pub(super) selected_index: Memo<usize>,
    pub(super) selected_rev_id: ReadSignal<Option<u64>>,
    pub(super) set_selected_rev_id: WriteSignal<Option<u64>>,
    pub(super) all_edits: ReadSignal<Vec<QueuedEdit>>,
    pub(super) set_all_edits: WriteSignal<Vec<QueuedEdit>>,
    pub(super) artifacts: RevisionArtifactController,
}

#[derive(Clone, Copy)]
struct ApplyLoadedViewContext {
    set_view_data: WriteSignal<Option<LiveOperatorView>>,
    set_load_error: WriteSignal<Option<String>>,
    set_next_continue: WriteSignal<Option<String>>,
    queue: Memo<Vec<QueuedEdit>>,
    selected_rev_id: ReadSignal<Option<u64>>,
    set_selected_rev_id: WriteSignal<Option<u64>>,
    all_edits: ReadSignal<Vec<QueuedEdit>>,
    set_all_edits: WriteSignal<Vec<QueuedEdit>>,
    artifacts: RevisionArtifactController,
}

pub(super) fn create_patrol_load_controller(
    input: PatrolLoadControllerInput,
) -> PatrolLoadController {
    let (view_data, set_view_data) = signal(None::<LiveOperatorView>);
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
    view: LiveOperatorView,
    context: ApplyLoadedViewContext,
    mode: LoadMode,
    selection: Option<u64>,
    before: &HashSet<u64>,
) {
    context.set_load_error.set(None);
    context.set_next_continue.set(view.next_continue.clone());
    cache_initial_artifacts(&view, context.artifacts);
    if mode == LoadMode::Replace {
        console::info(&format!(
            "[SP42] server load: {} edits, diff={}",
            view.queue.len(),
            view.diff.is_some()
        ));
        let merged = context.all_edits.with_untracked(|current| {
            merge_arrivals(before, current, &view.queue, |edit| edit.event.rev_id)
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
    }
    // Grouping may change the old revision. Prefetch the exact pairs the
    // foreground will request, excluding hidden and already removed rows.
    let selected = context.selected_rev_id.get_untracked();
    context.queue.with_untracked(|queue| {
        prefetch_queue_diffs(queue, selected, context.artifacts);
    });
    context.set_view_data.set(Some(view));
}

// Keep events that arrived during the read, prefer authoritative rows for
// duplicate revisions, and never resurrect a revision removed by a write.
fn merge_arrivals<T: Clone>(
    before: &HashSet<u64>,
    current: &[T],
    incoming: &[T],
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
        .chain(incoming.iter().filter(|item| {
            let rev = revision(item);
            !before.contains(&rev) || present.contains(&rev)
        }))
        .take(MAX_QUEUE_EDITS)
        .cloned()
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
            merge_arrivals(&before, &[4, 3, 2], &[3, 2, 1], |n| *n),
            [4, 3, 2]
        );
        let many: Vec<u64> = (0..300).collect();
        assert_eq!(
            merge_arrivals(&HashSet::new(), &many, &[], |n| *n).len(),
            MAX_QUEUE_EDITS
        );
    }
}
