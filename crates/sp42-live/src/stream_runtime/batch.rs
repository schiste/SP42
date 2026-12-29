//! Pending edits stay owned by the runtime until the checkpoint write succeeds.

use std::collections::{HashSet, VecDeque};

use sp42_platform::EditEvent;

#[derive(Clone, Copy)]
pub(super) enum Boundary {
    Limit(usize),
    Exhausted,
}

// Compress any run of filtered events into its count and last known cursor.
#[derive(Clone, Debug, Default)]
struct Filtered {
    count: u64,
    cursor: Option<String>,
}

#[derive(Debug)]
struct StagedEdit {
    before: Filtered,
    id: Option<String>,
    edit: EditEvent,
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum ReplayKey {
    Edit(Option<String>, u64),
    Filtered(String),
}

#[derive(Debug, Default)]
pub(super) struct PendingBatch {
    edits: VecDeque<StagedEdit>,
    trailing: Filtered,
    replay: HashSet<ReplayKey>,
    before_replay: Filtered,
}

impl PendingBatch {
    pub(super) fn len(&self) -> usize {
        self.edits.len()
    }

    // Some sources rewind and some continue from their in-memory queue.
    // Suppress a replay only for edits already staged at this reconnect.
    pub(super) fn on_reconnect(&mut self) {
        self.replay.clear();
        for item in &self.edits {
            self.replay
                .insert(ReplayKey::Edit(item.id.clone(), item.edit.rev_id));
            if let Some(cursor) = &item.before.cursor {
                self.replay.insert(ReplayKey::Filtered(cursor.clone()));
            }
        }
        if let Some(cursor) = &self.trailing.cursor {
            self.replay.insert(ReplayKey::Filtered(cursor.clone()));
        }
        self.before_replay = self.trailing.clone();
    }

    pub(super) fn stage(&mut self, id: Option<String>, edit: Option<EditEvent>) {
        if !self.replay.is_empty() {
            let key = match &edit {
                Some(edit) => Some(ReplayKey::Edit(id.clone(), edit.rev_id)),
                None => id.clone().map(ReplayKey::Filtered),
            };
            if key.is_some_and(|key| self.replay.remove(&key)) {
                // Reaching a known edit or the end of a known filtered run
                // also replays the preceding filters. Keeping them would
                // commit a cursor older than the edit we just recognized.
                self.trailing.clone_from(&self.before_replay);
                return;
            }
        }
        if let Some(edit) = edit {
            self.before_replay = Filtered::default();
            self.edits.push_back(StagedEdit {
                before: std::mem::take(&mut self.trailing),
                id,
                edit,
            });
        } else {
            self.trailing.count = self.trailing.count.saturating_add(1);
            if id.is_some() {
                self.trailing.cursor = id;
            }
        }
    }

    pub(super) fn cursor(&self, boundary: Boundary) -> Option<&str> {
        let count = match boundary {
            Boundary::Limit(count) => count,
            Boundary::Exhausted => {
                if self.trailing.cursor.is_some() {
                    return self.trailing.cursor.as_deref();
                }
                self.len()
            }
        };
        self.edits
            .range(..count)
            .rev()
            .find_map(|item| item.id.as_deref().or(item.before.cursor.as_deref()))
    }

    pub(super) fn commit(&mut self, boundary: Boundary) -> (Vec<EditEvent>, u64) {
        let (count, mut filtered) = match boundary {
            Boundary::Limit(count) => (count, 0),
            Boundary::Exhausted => {
                self.before_replay = Filtered::default();
                (self.len(), std::mem::take(&mut self.trailing).count)
            }
        };
        let edits = self
            .edits
            .drain(..count)
            .map(|item| {
                filtered = filtered.saturating_add(item.before.count);
                item.edit
            })
            .collect();
        (edits, filtered)
    }
}
