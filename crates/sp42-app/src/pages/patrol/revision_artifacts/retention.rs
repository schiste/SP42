//! Workspace-local reuse of immutable revision reports. The currently
//! displayed result lives separately and never competes for admission.
use leptos::prelude::*;
use sp42_core::{ContentDiffReport, DiffSegment, MediaDiffReport};
use sp42_types::{Clock, cache::BoundedCache};

use super::RevisionPair;
use crate::platform::runtime::BrowserClock;

const PAIRS: usize = 16;
const TTL_MS: i64 = 5 * 60 * 1_000;

pub(super) trait Report: Clone + Send + Sync + 'static {
    const LIMIT: usize;
    fn heap_bytes(&self) -> usize;
}

// Count owned buffers and spare vector capacity directly. Avoid serializing
// a second copy, especially for rejected oversized documents.
fn allocated<T>(items: &Vec<T>, nested: impl Fn(&T) -> usize) -> usize {
    items.capacity() * size_of::<T>() + items.iter().map(nested).sum::<usize>()
}

fn segments_bytes(segments: &Vec<DiffSegment>) -> usize {
    allocated(segments, |segment| {
        segment.text.capacity() + allocated(&segment.inline_highlights, |span| span.text.capacity())
    })
}

impl Report for ContentDiffReport {
    const LIMIT: usize = 8 * 1024 * 1024;
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Text { diff } => {
                segments_bytes(&diff.segments)
                    + allocated(&diff.hunks, |hunk| {
                        hunk.section.before.as_ref().map_or(0, String::capacity)
                            + hunk.section.after.as_ref().map_or(0, String::capacity)
                            + allocated(&hunk.markers, |_| 0)
                            + allocated(&hunk.notes, String::capacity)
                            + segments_bytes(&hunk.segments)
                    })
            }
            Self::Entity { diff } => allocated(&diff.sections, |section| {
                section.title.capacity() + allocated(&section.rows, |row| row.text.capacity())
            }),
        }
    }
}

impl Report for MediaDiffReport {
    const LIMIT: usize = 2 * 1024 * 1024;
    fn heap_bytes(&self) -> usize {
        allocated(&self.notes, String::capacity)
            + allocated(&self.entries, |entry| {
                entry.file_name.capacity()
                    + entry.display_title.capacity()
                    + allocated(&entry.before_signatures, String::capacity)
                    + allocated(&entry.after_signatures, String::capacity)
                    + entry
                        .preview_url
                        .as_ref()
                        .map_or(0, |url| url.as_str().len())
                    + entry.page_url.as_ref().map_or(0, |url| url.as_str().len())
            })
    }
}

pub(super) type Reports<T> = StoredValue<BoundedCache<RevisionPair, T>>;

pub(super) fn reports<T: Report>() -> Reports<T> {
    StoredValue::new(BoundedCache::new(PAIRS, T::LIMIT, TTL_MS))
}

pub(super) fn lookup<T: Report>(cache: Reports<T>, key: &RevisionPair) -> Option<T> {
    cache
        .try_update_value(|items| items.get(key, BrowserClock.now_ms()).cloned())
        .flatten()
}

pub(super) fn weight<T: Report>(key: &RevisionPair, data: &T) -> usize {
    size_of::<(RevisionPair, T)>() + key.wiki.capacity() + data.heap_bytes()
}

pub(super) fn store<T: Report>(cache: Reports<T>, key: RevisionPair, data: T) {
    let bytes = weight(&key, &data);
    cache.try_update_value(|items| {
        items.insert(key, data, bytes, BrowserClock.now_ms());
    });
}

// Never duplicate an oversized foreground result just to reject the copy.
pub(super) fn store_visible<T: Report>(cache: Reports<T>, key: RevisionPair, data: &T) {
    let bytes = weight(&key, data);
    cache.try_update_value(|items| {
        if bytes <= T::LIMIT {
            items.insert(key, data.clone(), bytes, BrowserClock.now_ms());
        } else {
            items.remove(&key);
        }
    });
}
