use super::queue_controller::EditQueue;
use std::sync::{Arc, Mutex};

use leptos::prelude::*;
use send_wrapper::SendWrapper;
use sp42_core::{
    CompositeScore, EditEvent, EditorIdentity, FlagState, QueuedEdit, ScoringSignal,
    SignalContribution,
};

use crate::platform::console;
use crate::platform::eventstream::{EventStreamHandle, StreamEvent, start_eventstream};

pub(super) const MAX_QUEUE_EDITS: usize = 200;

pub(super) fn install_patrol_eventstream(
    active_wiki_id: String,
    all_edits: ReadSignal<EditQueue>,
    set_all_edits: WriteSignal<EditQueue>,
) {
    let eventstream_handle = Arc::new(Mutex::new(SendWrapper::new(None::<EventStreamHandle>)));
    let cleanup_eventstream_handle = Arc::clone(&eventstream_handle);
    on_cleanup(move || {
        if let Ok(mut handle) = cleanup_eventstream_handle.lock() {
            let _ = (**handle).take();
        }
    });

    Effect::new(move |started: Option<bool>| {
        if started.is_none() {
            match start_eventstream(&active_wiki_id, move |event: StreamEvent| {
                accept_event(event, all_edits, set_all_edits);
            }) {
                Ok(handle) => {
                    if let Ok(mut eventstream_handle) = eventstream_handle.lock() {
                        **eventstream_handle = Some(handle);
                    }
                }
                Err(error) => {
                    console::warn(&format!("[SP42] EventStreams unavailable: {error}"));
                }
            }
        }
        true
    });
}

fn accept_event(
    event: StreamEvent,
    all_edits: ReadSignal<EditQueue>,
    set_all_edits: WriteSignal<EditQueue>,
) {
    if all_edits.with_untracked(|edits| edits.iter().any(|edit| edit.event.rev_id == event.rev_id))
    {
        return;
    }
    let queued = stream_event_to_queued_edit(event);
    console::debug(&format!(
        "[SP42] SSE: rev {} \"{}\" by {} (score {})",
        queued.event.rev_id,
        queued.event.title,
        queued.event.performer.stable_label(),
        queued.score.total
    ));
    set_all_edits.update(|edits| {
        edits.insert(0, Arc::new(queued));
        edits.truncate(MAX_QUEUE_EDITS);
    });
}

fn stream_event_to_queued_edit(event: StreamEvent) -> QueuedEdit {
    // Seed the per-namespace default content model exactly like the server
    // ingestion paths (ADR-0016) — otherwise a live Wikidata edit is queued
    // as unknown/wikitext and mis-scored against the initial-load entries.
    let content_model =
        sp42_core::default_namespace_content_model_for_wiki(&event.wiki, event.namespace)
            .map(str::to_owned);
    // Entity content mirrors the scoring engine's gate (ADR-0016 Decision 5):
    // a uniform base with no signal contributions — the wikitext byte/identity
    // heuristics below misread entity JSON edits.
    let entity_content =
        sp42_core::derive_content_model_capabilities(content_model.as_deref()).entity_diff;
    let performer = EditorIdentity::from(event.user.as_str());

    let mut score = 0i32;
    let mut contributions = Vec::new();
    if entity_content {
        // No contributions: keep entity inserts chronological (PRD-0011 Q3).
    } else {
        apply_wikitext_quick_signals(&event, &performer, &mut score, &mut contributions);
    }

    let byte_delta = event.byte_delta();
    QueuedEdit {
        event: EditEvent {
            content_model,
            wiki_id: event.wiki,
            title: event.title,
            namespace: event.namespace,
            rev_id: event.rev_id,
            old_rev_id: event.old_rev_id,
            performer,
            timestamp_ms: event.timestamp_ms,
            is_bot: FlagState::from(event.bot),
            is_minor: FlagState::from(event.minor),
            is_new_page: FlagState::from(event.new_page),
            tags: Vec::new(),
            comment: event.comment,
            byte_delta,
            is_patrolled: FlagState::from(event.patrolled),
        },
        score: CompositeScore {
            total: score,
            contributions,
        },
    }
}

/// The quick wikitext-content signals for a live insert (anon/temporary
/// identity, large removals). Skipped entirely for entity content.
fn apply_wikitext_quick_signals(
    event: &StreamEvent,
    performer: &EditorIdentity,
    score: &mut i32,
    contributions: &mut Vec<SignalContribution>,
) {
    if performer.is_anonymous() {
        *score += 20;
        contributions.push(SignalContribution {
            signal: ScoringSignal::AnonymousUser,
            weight: 20,
            note: None,
        });
    }
    if performer.is_temporary() {
        *score += 20;
        contributions.push(SignalContribution {
            signal: ScoringSignal::TemporaryAccount,
            weight: 20,
            note: Some("temporary account".to_string()),
        });
    }
    if event.byte_delta() <= -500 {
        *score += 15;
        contributions.push(SignalContribution {
            signal: ScoringSignal::LargeContentRemoval,
            weight: 15,
            note: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::stream_event_to_queued_edit;
    use crate::platform::eventstream::StreamEvent;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn event(wiki: &str, namespace: i32) -> StreamEvent {
        StreamEvent {
            wiki: wiki.to_string(),
            title: "Q42".to_string(),
            namespace,
            rev_id: 1,
            old_rev_id: Some(0),
            user: "127.0.0.1".to_string(), // anon + large removal: both signals fire on wikitext
            bot: false,
            minor: false,
            new_page: false,
            patrolled: false,
            timestamp_ms: 0,
            comment: None,
            length_old: 2000,
            length_new: 100,
        }
    }

    #[wasm_bindgen_test]
    fn repeat_arrivals_do_not_publish_or_rebuild_the_queue() {
        use leptos::prelude::*;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let owner = Owner::new();
        owner.with(|| {
            let (edits, set_edits) = signal(super::EditQueue::new());
            let updates = Arc::new(AtomicUsize::new(0));
            let count = updates.clone();
            let head = Memo::new(move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                edits.with(|items| items.first().cloned())
            });
            assert!(head.get_untracked().is_none());
            let mut item = event("enwiki", 0);
            super::accept_event(item.clone(), edits, set_edits);
            let first = head.get_untracked().expect("first event");
            for _ in 0..200 {
                super::accept_event(item.clone(), edits, set_edits);
                assert!(Arc::ptr_eq(
                    &first,
                    &head.get_untracked().expect("retained")
                ));
            }
            assert_eq!(updates.load(Ordering::Relaxed), 2);
            for rev in 2..=201 {
                item.rev_id = rev;
                super::accept_event(item.clone(), edits, set_edits);
            }
            edits.with_untracked(|items| {
                assert_eq!(items.len(), super::MAX_QUEUE_EDITS);
                assert_eq!(items[0].event.rev_id, 201);
                assert_eq!(items[199].event.rev_id, 2);
            });
        });
    }

    #[wasm_bindgen_test]
    fn live_wikidata_insert_seeds_content_model_and_skips_wikitext_signals() {
        let queued = stream_event_to_queued_edit(event("wikidatawiki", 0));
        assert_eq!(queued.event.content_model.as_deref(), Some("wikibase-item"));
        // Mirrors the scoring engine's entity gate: uniform base, no signals.
        assert_eq!(queued.score.total, 0);
        assert!(queued.score.contributions.is_empty());

        // A Wikidata talk-page edit stays on the wikitext path.
        let talk = stream_event_to_queued_edit(event("wikidatawiki", 1));
        assert_eq!(talk.event.content_model, None);
        assert!(!talk.score.contributions.is_empty());
    }

    #[wasm_bindgen_test]
    fn live_editor_and_removal_signals_match_the_direction_of_the_edit() {
        use sp42_core::ScoringSignal;
        let mut edit = event("enwiki", 0);
        edit.user = "123".into();
        edit.length_new = edit.length_old + 501;
        let added = stream_event_to_queued_edit(edit.clone());
        assert!(added.event.performer.is_registered());
        assert!(added.score.contributions.is_empty());

        edit.user = "2001:db8::1".into();
        let address = stream_event_to_queued_edit(edit.clone());
        assert!(address.event.performer.is_anonymous());
        assert_eq!(address.score.total, 20);

        edit.user = "~2026-456".into();
        edit.length_new = edit.length_old - 500;
        let removed = stream_event_to_queued_edit(edit);
        assert!(removed.event.performer.is_temporary());
        assert_eq!(removed.score.contributions.len(), 2);
        assert_eq!(
            removed.score.contributions[0].signal,
            ScoringSignal::TemporaryAccount
        );
        assert_eq!(
            removed.score.contributions[1].signal,
            ScoringSignal::LargeContentRemoval
        );
    }

    #[wasm_bindgen_test]
    fn largest_negative_delta_still_counts_as_a_large_removal() {
        let mut edit = event("enwiki", 0);
        edit.length_old = 2_147_483_648;
        edit.length_new = 0;
        let queued = stream_event_to_queued_edit(edit);
        assert_eq!(queued.event.byte_delta, i32::MIN);
        assert_eq!(queued.score.total, 35);
    }

    #[wasm_bindgen_test]
    fn live_wikipedia_insert_keeps_the_quick_signals() {
        let queued = stream_event_to_queued_edit(event("enwiki", 0));
        assert_eq!(queued.event.content_model, None);
        assert_eq!(queued.score.total, 35, "anon + large removal");
        assert_eq!(queued.score.contributions.len(), 2);
    }
}
