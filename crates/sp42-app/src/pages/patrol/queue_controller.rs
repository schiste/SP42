use std::collections::HashMap;
use std::sync::Arc;

use leptos::prelude::*;
use sp42_core::QueuedEdit;
use sp42_live::live_operator_query_matches;

use crate::platform::console;
use crate::platform::live::PatrolFilterParams;

pub(super) type EditQueue = Vec<Arc<QueuedEdit>>;
pub(super) type VisibleQueue = Memo<EditQueue>;

pub(super) struct PatrolQueueController {
    pub(super) filters: ReadSignal<PatrolFilterParams>,
    pub(super) set_filters: WriteSignal<PatrolFilterParams>,
    pub(super) all_edits: ReadSignal<EditQueue>,
    pub(super) set_all_edits: WriteSignal<EditQueue>,
    pub(super) group_rev_ids: ReadSignal<HashMap<u64, Vec<u64>>>,
    pub(super) queue: VisibleQueue,
    pub(super) selected_index: Memo<usize>,
}

pub(super) fn create_patrol_queue_controller(
    selected_rev_id: ReadSignal<Option<u64>>,
) -> PatrolQueueController {
    let (filters, set_filters) = signal(PatrolFilterParams::default());
    let (all_edits, set_all_edits) = signal(EditQueue::new());
    let (group_rev_ids, set_group_rev_ids) = signal(HashMap::<u64, Vec<u64>>::new());

    let queue = Memo::new(move |_: Option<&EditQueue>| {
        let current_filters = filters.get();
        let limit = current_filters.query.limit as usize;
        let (visible, rev_map) = all_edits.with(|edits| {
            let matching = edits
                .iter()
                .filter(|item| live_operator_query_matches(item, &current_filters.query));
            if current_filters.group_edits {
                group_edits(matching, limit)
            } else {
                (matching.take(limit).cloned().collect(), HashMap::new())
            }
        });
        set_group_rev_ids.set(rev_map);
        visible
    });

    let selected_index = Memo::new(move |_| {
        let rev = selected_rev_id.get();
        queue.with(|items| {
            rev.and_then(|r| items.iter().position(|edit| edit.event.rev_id == r))
                .unwrap_or(0)
        })
    });

    PatrolQueueController {
        filters,
        set_filters,
        all_edits,
        set_all_edits,
        group_rev_ids,
        queue,
        selected_index,
    }
}

pub(super) fn install_filter_selection_reset(
    filters: ReadSignal<PatrolFilterParams>,
    queue: VisibleQueue,
    set_selected_rev_id: WriteSignal<Option<u64>>,
) {
    Effect::new(move |prev_filters: Option<PatrolFilterParams>| {
        let current = filters.get();
        if prev_filters.as_ref() != Some(&current) {
            let (count, first_rev) = queue
                .with_untracked(|items| (items.len(), items.first().map(|edit| edit.event.rev_id)));
            let message = format!(
                "[SP42] filters changed → {} visible edits{}",
                count,
                first_rev.map_or_else(String::new, |rev_id| format!(", selecting rev {rev_id}"))
            );
            if count == 0 {
                console::debug(&message);
            } else {
                console::info(&message);
            }
            set_selected_rev_id.set(first_rev);
        }
        current
    });
}

// Borrow every matching member when computing groups, then clone only
// the visible representatives. Batch actions still get every revision ID.
fn group_edits<'a>(
    edits: impl Iterator<Item = &'a Arc<QueuedEdit>>,
    limit: usize,
) -> (EditQueue, HashMap<u64, Vec<u64>>) {
    let mut positions = HashMap::new();
    let mut groups: Vec<Vec<&Arc<QueuedEdit>>> = Vec::new();
    for item in edits {
        let key = (
            item.event.title.as_str(),
            item.event.performer.stable_label(),
        );
        let index = *positions.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(item);
    }

    let mut grouped = Vec::new();
    let mut rev_map = HashMap::new();
    for mut members in groups {
        if members.len() == 1 {
            if grouped.len() < limit {
                grouped.push(members[0].clone());
            }
            continue;
        }

        members.sort_by_key(|edit| edit.event.rev_id);
        let all_revs = members
            .iter()
            .map(|edit| edit.event.rev_id)
            .collect::<Vec<_>>();
        let (newest, earlier) = members.split_last().expect("non-empty group");
        rev_map.insert(newest.event.rev_id, all_revs);
        if grouped.len() >= limit {
            continue;
        }
        let oldest_old = members.first().and_then(|edit| edit.event.old_rev_id);
        let max_score = earlier
            .iter()
            .fold(newest.score.total, |best, edit| best.max(edit.score.total));
        let total_delta = members.iter().map(|edit| edit.event.byte_delta).sum();

        let mut merged = (**newest).as_ref().clone();
        merged.event.old_rev_id = oldest_old;
        merged.event.byte_delta = total_delta;
        merged.score.total = max_score;

        grouped.push(Arc::new(merged));
    }

    (grouped, rev_map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::queue_column::test_edit;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn grouping_preserves_order_and_handles_delimiters_and_noncontiguous_members() {
        let mut edits = vec![test_edit(3), test_edit(4), test_edit(2)];
        for index in [0, 2] {
            let item = Arc::make_mut(&mut edits[index]);
            item.event.title = "Article|X".into();
            item.event.performer = "Y".into();
            item.event.byte_delta = -2;
        }
        let other = Arc::make_mut(&mut edits[1]);
        other.event.title = "Article".into();
        other.event.performer = "X|Y".into();
        Arc::make_mut(&mut edits[2]).score.total = 90;

        let (groups, ids) = group_edits(edits.iter(), 2);
        assert_eq!(groups.len(), 2);
        assert_eq!(ids[&3], [2, 3]);
        assert_eq!(groups[0].event.rev_id, 3);
        assert_eq!(groups[0].event.old_rev_id, Some(1));
        assert_eq!(groups[0].event.byte_delta, -4);
        assert_eq!(groups[0].score.total, 90);
        assert!(Arc::ptr_eq(&groups[1], &edits[1]));
        assert_eq!(group_edits(edits.iter(), 1).0.len(), 1);
    }
}
