//! Keep the exact edit algorithm on bounded token sequences. Large revisions
//! still produce complete operations, even when the middle is all different.

use super::{DiffMode, StructuredDiff, collect_segments};
use similar::{ChangeTag, TextDiff};

const MAX_DETAIL_BYTES: usize = 512 * 1024;
const MAX_DETAIL_TOKENS: usize = 4096;
pub(super) const CONTEXT_LINES: usize = 3;

pub(super) fn compare(mode: DiffMode, before: &str, after: &str) -> StructuredDiff {
    if fits(mode, before, after) {
        let diff = detailed(mode, before, after);
        return collect_segments(mode, diff.iter_all_changes().map(|c| (c.tag(), c.value())));
    }

    let prefix = common_edge(mode, before, after, false);
    let (head, old) = before.split_at(prefix);
    let new = &after[prefix..];
    let suffix = common_edge(mode, old, new, true);
    let (old, tail) = old.split_at(old.len() - suffix);
    let new = &new[..new.len() - suffix];

    let mut changes = Vec::new();
    add_context(&mut changes, mode, head, true);
    if fits(mode, old, new) {
        let diff = detailed(mode, old, new);
        changes.extend(diff.iter_all_changes().map(|c| (c.tag(), c.value())));
    } else {
        if !old.is_empty() {
            changes.push((ChangeTag::Delete, old));
        }
        if !new.is_empty() {
            changes.push((ChangeTag::Insert, new));
        }
    }
    add_context(&mut changes, mode, tail, false);
    collect_segments(mode, changes)
}

fn fits(mode: DiffMode, old: &str, new: &str) -> bool {
    if old.len().saturating_add(new.len()) > MAX_DETAIL_BYTES {
        return false;
    }
    match mode {
        DiffMode::Lines => lines(old)
            .chain(lines(new))
            .nth(MAX_DETAIL_TOKENS)
            .is_none(),
        DiffMode::Chars => old
            .chars()
            .chain(new.chars())
            .nth(MAX_DETAIL_TOKENS)
            .is_none(),
    }
}

fn detailed<'a>(mode: DiffMode, old: &'a str, new: &'a str) -> TextDiff<'a, 'a, 'a, str> {
    match mode {
        DiffMode::Lines => TextDiff::from_lines(old, new),
        DiffMode::Chars => TextDiff::from_chars(old, new),
    }
}

fn common_edge(mode: DiffMode, old: &str, new: &str, reverse: bool) -> usize {
    match mode {
        DiffMode::Lines => {
            let mut left = lines(old);
            let mut right = lines(new);
            let mut bytes = 0;
            while let (Some(a), Some(b)) = if reverse {
                (left.next_back(), right.next_back())
            } else {
                (left.next(), right.next())
            } {
                if a != b {
                    break;
                }
                bytes += a.len();
            }
            bytes
        }
        DiffMode::Chars => {
            let common = if reverse {
                old.bytes()
                    .rev()
                    .zip(new.bytes().rev())
                    .take_while(|(a, b)| a == b)
                    .count()
            } else {
                old.bytes()
                    .zip(new.bytes())
                    .take_while(|(a, b)| a == b)
                    .count()
            };
            if reverse {
                old.len() - old.ceil_char_boundary(old.len() - common)
            } else {
                old.floor_char_boundary(common)
            }
        }
    }
}

// Compress the unchanged bulk while leaving individual lines at the boundary
// so hunk context cannot include an entire article for a one-line change.
fn add_context<'a>(
    changes: &mut Vec<(ChangeTag, &'a str)>,
    mode: DiffMode,
    text: &'a str,
    prefix: bool,
) {
    if text.is_empty() {
        return;
    }
    if mode == DiffMode::Chars {
        changes.push((ChangeTag::Equal, text));
        return;
    }
    let mut rest = lines(text);
    if prefix {
        let size: usize = rest.by_ref().rev().take(CONTEXT_LINES).map(str::len).sum();
        if !rest.0.is_empty() {
            changes.push((ChangeTag::Equal, rest.0));
        }
        changes.extend(lines(&text[text.len() - size..]).map(|line| (ChangeTag::Equal, line)));
    } else {
        changes.extend(
            rest.by_ref()
                .take(CONTEXT_LINES)
                .map(|line| (ChangeTag::Equal, line)),
        );
        if !rest.0.is_empty() {
            changes.push((ChangeTag::Equal, rest.0));
        }
    }
}

// Match similar's line tokens, including bare CR and CRLF, without creating
// a token array for the whole revision.
pub(super) struct Lines<'a>(&'a str);

pub(super) fn lines(text: &str) -> Lines<'_> {
    Lines(text)
}

impl<'a> Iterator for Lines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let end = self.0.find(['\r', '\n']).map_or(self.0.len(), |i| {
            i + if self.0[i..].starts_with("\r\n") {
                2
            } else {
                1
            }
        });
        let (line, rest) = self.0.split_at(end);
        self.0 = rest;
        Some(line)
    }
}

impl DoubleEndedIterator for Lines<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let body = self
            .0
            .strip_suffix("\r\n")
            .or_else(|| self.0.strip_suffix(['\n', '\r']))
            .unwrap_or(self.0);
        let start = body.rfind(['\r', '\n']).map_or(0, |i| i + 1);
        let (rest, line) = self.0.split_at(start);
        self.0 = rest;
        Some(line)
    }
}
