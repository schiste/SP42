//! UI components for the browser application.

use leptos::prelude::{AnyView, Children};

pub(crate) mod action_bar;
pub(crate) mod context_header;
pub(crate) mod diff_viewer;
pub(crate) mod entity_diff_viewer;
pub(crate) mod filter_bar;
pub(crate) mod inspector_feed;
pub(crate) mod media_diff_gallery;
mod paging;
pub(crate) mod patrol_scenario_panel;
pub(crate) mod patrol_session_digest_panel;
pub(crate) mod queue_column;
pub(crate) mod rendered_highlight;
pub(crate) mod rendered_hunk_preview;
pub(crate) mod shell_state_panel;
pub(crate) mod status_badge;
pub(crate) mod style;

pub(crate) use inspector_feed::{InspectorFeed, inspector_entries_from_lines};
pub(crate) use paging::paged_rows;
pub(crate) use patrol_scenario_panel::PatrolScenarioPanel;
pub(crate) use patrol_session_digest_panel::PatrolSessionDigestPanel;
pub(crate) use shell_state_panel::ShellStatePanel;
pub(crate) use status_badge::{StatusBadge, Tone};

pub(crate) fn ui_children(render: impl FnOnce() -> AnyView + Send + 'static) -> Children {
    Box::new(render)
}

// Both diff layouts and rendered highlights use the same physical line boundaries.
fn split_text_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }

    text.split_inclusive('\n')
        .map(ToString::to_string)
        .collect::<Vec<_>>()
}

/// Native text fields may be deliberately empty. A missing/wrong event target
/// must not erase the current draft or clear an active tag filter.
pub(crate) fn on_text_input(update: impl Fn(String)) -> impl Fn(leptos::ev::Event) {
    use wasm_bindgen::JsCast;
    move |event| {
        if let Some(input) = event
            .target()
            .and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            update(input.value());
        }
    }
}
