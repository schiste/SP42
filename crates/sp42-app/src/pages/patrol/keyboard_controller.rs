use super::queue_controller::VisibleQueue;
use leptos::prelude::*;
use sp42_core::SessionActionKind;

#[derive(Clone, Copy)]
pub(super) struct PatrolShortcuts {
    pub(super) submit_action: Callback<SessionActionKind>,
    pub(super) set_skip_trigger: WriteSignal<bool>,
    pub(super) selected_index: Memo<usize>,
    pub(super) queue: VisibleQueue,
    pub(super) set_selected_rev_id: WriteSignal<Option<u64>>,
    pub(super) set_show_backoffice: WriteSignal<bool>,
    pub(super) set_show_help: WriteSignal<bool>,
}

impl PatrolShortcuts {
    pub(super) fn handle(&self, event: &leptos::ev::KeyboardEvent) {
        if is_text_entry_event(event) {
            return;
        }

        match event.key().as_str() {
            "r" | "R" => self.submit_action.run(SessionActionKind::Rollback),
            "u" | "U" => self.submit_action.run(SessionActionKind::Undo),
            "p" | "P" => self.submit_action.run(SessionActionKind::Patrol),
            "s" | "S" => self.set_skip_trigger.set(true),
            key @ ("ArrowUp" | "ArrowDown") => {
                event.prevent_default();
                let idx = self.selected_index.get_untracked();
                let next = if key == "ArrowUp" {
                    idx.checked_sub(1)
                } else {
                    idx.checked_add(1)
                };
                let rev = self
                    .queue
                    .with_untracked(|items| items.get(next?).map(|item| item.event.rev_id));
                if let Some(rev_id) = rev {
                    self.set_selected_rev_id.set(Some(rev_id));
                }
            }
            "D" if event.ctrl_key() && event.shift_key() => {
                event.prevent_default();
                self.set_show_backoffice
                    .update(|visible| *visible = !*visible);
            }
            "?" => self.set_show_help.set(true),
            "Escape" => {
                self.set_show_help.set(false);
                self.set_show_backoffice.set(false);
            }
            _ => {}
        }
    }
}

fn is_text_entry_event(event: &leptos::ev::KeyboardEvent) -> bool {
    let tag = event
        .target()
        .and_then(|target| {
            use wasm_bindgen::JsCast;
            target.dyn_into::<web_sys::Element>().ok()
        })
        .map(|element| element.tag_name());
    matches!(tag.as_deref(), Some("INPUT" | "TEXTAREA"))
}
