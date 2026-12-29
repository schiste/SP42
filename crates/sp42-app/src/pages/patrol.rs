use leptos::prelude::*;
use sp42_ui::{WorkspaceGrid, WorkspaceGridProps};

use crate::components::filter_bar::FilterBar;
use crate::components::ui_children;
use crate::platform::config::selected_wiki_id;

mod action_controller;
mod eventstream_controller;
mod keyboard_controller;
mod load_controller;
mod queue_controller;
mod revision_artifacts;
mod view_components;

use action_controller::{PatrolActionControllerInput, create_patrol_action_controller};
use eventstream_controller::install_patrol_eventstream;
use keyboard_controller::PatrolShortcuts;
use load_controller::{PatrolLoadControllerInput, create_patrol_load_controller};
use queue_controller::{create_patrol_queue_controller, install_filter_selection_reset};
use revision_artifacts::{
    RevisionArtifactEffectsInput, create_revision_artifact_controller,
    install_revision_artifact_effects, selected_metadata,
};
use view_components::{
    ActionFooter, AuthRequiredView, BackofficeModal, DiffPane, HelpModal, QueuePane, SessionBar,
};

struct PatrolWorkspace {
    queue: queue_controller::PatrolQueueController,
    load: load_controller::PatrolLoadController,
    actions: action_controller::PatrolActionController,
    artifacts: revision_artifacts::RevisionArtifactController,
    submit_diff: Callback<(u64, revision_artifacts::DiffAction), bool>,
    selected_edit: revision_artifacts::SelectedEdit,
    selected_rev_id: ReadSignal<Option<u64>>,
    set_selected_rev_id: WriteSignal<Option<u64>>,
    review_note: ReadSignal<String>,
    set_review_note: WriteSignal<String>,
    namespace_fallback: ReadSignal<bool>,
    default_namespaces: ReadSignal<Vec<i32>>,
}

fn create_patrol_workspace() -> PatrolWorkspace {
    let active_wiki_id = selected_wiki_id();
    let (selected_rev_id, set_selected_rev_id) = signal(None::<u64>);
    let (review_note, set_review_note) = signal(String::new());
    let revision_artifacts = create_revision_artifact_controller();
    let queue_controller = create_patrol_queue_controller(selected_rev_id);
    let filters = queue_controller.filters;

    // The active wiki's resolved default namespaces, so the filter checkboxes show
    // what the server uses for an unfiltered query (configured wikis like enwiki
    // differ from the universal default). Seeded with the shared default, then
    // refined by a one-shot fetch on mount. Codex review #90.
    let (namespace_fallback, set_namespace_fallback) = signal(false);
    let (default_namespaces, set_default_namespaces) =
        signal(sp42_core::DEFAULT_PATROL_NAMESPACES.to_vec());
    {
        let wiki = active_wiki_id.clone();
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            match crate::platform::live::fetch_wiki_namespace_defaults(&wiki).await {
                Ok(namespaces) if !namespaces.is_empty() => set_default_namespaces.set(namespaces),
                Ok(_) | Err(_) => set_namespace_fallback.set(true),
            }
        });
    }
    let all_edits = queue_controller.all_edits;
    let set_all_edits = queue_controller.set_all_edits;
    let group_rev_ids = queue_controller.group_rev_ids;
    let queue_signal = queue_controller.queue;
    let selected_index = queue_controller.selected_index;

    let selected_edit = selected_metadata(selected_rev_id, queue_signal);

    let load_controller = create_patrol_load_controller(PatrolLoadControllerInput {
        active_wiki_id: active_wiki_id.clone(),
        filters,
        queue: queue_signal,
        selected_index,
        selected_rev_id,
        set_selected_rev_id,
        all_edits,
        set_all_edits,
        artifacts: revision_artifacts,
    });
    let view_data = load_controller.view_data;
    let writes = super::concurrency::MutationSlot::new();
    let action_controller = create_patrol_action_controller(&PatrolActionControllerInput {
        writes,
        artifacts: revision_artifacts,
        view_data,
        selected_edit,
        review_note,
        set_review_note,
        group_rev_ids,
        queue: queue_signal,
        selected_rev_id,
        set_all_edits,
        selected_index,
        set_selected_rev_id,
        reload_after_action: load_controller.load_action,
    });
    install_filter_selection_reset(filters, queue_signal, set_selected_rev_id);

    let submit_diff = install_revision_artifact_effects(RevisionArtifactEffectsInput {
        writes,
        selected_rev_id,
        selected_edit,
        set_all_edits,
        set_action_status: action_controller.set_action_status,
        artifacts: revision_artifacts,
    });

    install_patrol_eventstream(active_wiki_id, all_edits, set_all_edits);
    PatrolWorkspace {
        queue: queue_controller,
        load: load_controller,
        actions: action_controller,
        artifacts: revision_artifacts,
        submit_diff,
        selected_edit,
        selected_rev_id,
        set_selected_rev_id,
        review_note,
        set_review_note,
        namespace_fallback,
        default_namespaces,
    }
}

#[component]
pub fn PatrolSurface() -> impl IntoView {
    let workspace = create_patrol_workspace();
    let (show_help, set_show_help) = signal(false);
    let (show_backoffice, set_show_backoffice) = signal(false);
    let view_data = workspace.load.view_data;
    let queue_signal = workspace.queue.queue;
    let selected_index = workspace.queue.selected_index;
    let queue_len = Memo::new(move |_| queue_signal.with(Vec::len));
    let has_selection = Memo::new(move |_| selected_index.get() < queue_len.get());
    let shortcuts = PatrolShortcuts {
        submit_action: workspace.actions.submit_action,
        set_skip_trigger: workspace.actions.set_skip_trigger,
        selected_index,
        queue: queue_signal,
        set_selected_rev_id: workspace.set_selected_rev_id,
        set_show_backoffice,
        set_show_help,
    };

    // Refreshes replace the view, but only an auth transition should remount the grid.
    let guest = Memo::new(move |_| {
        view_data.with(|loaded| {
            loaded
                .as_ref()
                .filter(|view| view.username.is_none())
                .map(|view| (view.bridge_mode.clone(), view.local_token_available))
        })
    });
    view! {
        {move || {
            if let Some((bridge_mode, has_token)) = guest.get() {
                return view! {
                    <AuthRequiredView
                        bridge_mode=bridge_mode
                        has_token=has_token
                        bootstrap_attempted=workspace.load.bootstrap_attempted
                        bootstrap_error=workspace.load.bootstrap_error
                        set_bootstrap_attempted=workspace.load.set_bootstrap_attempted
                        load_action=workspace.load.load_action
                    />
                }.into_any();
            }

            WorkspaceGrid(
                WorkspaceGridProps::new(ui_children(move || view! {

                    <HelpModal show_help=show_help set_show_help=set_show_help />

                    <BackofficeModal
                        show_backoffice=show_backoffice
                        set_show_backoffice=set_show_backoffice
                        view_data=view_data
                    />

                    <SessionBar
                        queue_len=queue_len
                        load_action=workspace.load.load_action
                        namespace_fallback=workspace.namespace_fallback
                        view_data=view_data
                        load_error=workspace.load.load_error
                        action_status=workspace.actions.action_status
                        set_show_help=set_show_help
                    />

                    <FilterBar
                        filters=workspace.queue.filters
                        set_filters=workspace.queue.set_filters
                        next_continue=workspace.load.next_continue
                        default_namespaces=workspace.default_namespaces
                    />

                    <QueuePane
                        queue=queue_signal
                        selected_rev_id=workspace.selected_rev_id
                        set_selected_rev_id=workspace.set_selected_rev_id
                        group_rev_ids=workspace.queue.group_rev_ids
                        load_error=workspace.load.load_error
                        load_action=workspace.load.load_action
                    />

                    <DiffPane
                        selected_edit=workspace.selected_edit
                        content=workspace.artifacts.content
                        media=workspace.artifacts.media
                        submit_diff=workspace.submit_diff
                    />

                    <ActionFooter
                        preflight=workspace.actions.preflight
                        queue=queue_signal
                        review_note=workspace.review_note
                        set_review_note=workspace.set_review_note
                        has_selection=has_selection
                        action_pending=workspace.actions.action_pending
                        submit_action=workspace.actions.submit_action
                        set_skip_trigger=workspace.actions.set_skip_trigger
                    />
                }.into_any()))
                .on_keydown(move |event| shortcuts.handle(&event))
            )
            .into_any()
        }}
    }
}
