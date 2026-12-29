//! Byte offsets always refer to the unmodified UTF-8 input. ASCII folding
//! preserves them, so a failed scan never needs to lowercase the next suffix.

use std::collections::HashMap;

use super::InlineAnchorToken;

const REF_CLOSE: &str = "</ref>";

// Locate balanced pairs once, even when thousands of unclosed openers
// precede a valid inner construct. A run of N opening bytes consumes N/2
// closing pairs. Record overlapping starts too, e.g. the inner "{{" in
// "{{{cite ... }}". A closer run is paired from its left edge.
fn balanced_ends(text: &str, open: u8, close: u8, citations_only: bool) -> HashMap<usize, usize> {
    let mut ends = HashMap::new();
    if !text.as_bytes().windows(2).any(|pair| pair == [open, open]) {
        return ends;
    }
    let bytes = text.as_bytes();
    let mut stack = Vec::new();
    let mut end = bytes.len();
    while end > 0 {
        let c = bytes[end - 1];
        if c != open && c != close {
            end -= 1;
            continue;
        }
        let mut start = end - 1;
        while start > 0 && bytes[start - 1] == c {
            start -= 1;
        }
        let pairs = (end - start) / 2;
        if c == close {
            stack.extend((1..=pairs).rev().map(|n| start + n * 2));
        } else {
            for at in start..end - 1 {
                let depth = (end - at) / 2;
                if depth <= stack.len() && (!citations_only || is_citation(&text[at..])) {
                    ends.insert(at, stack[stack.len() - depth]);
                }
            }
            stack.truncate(stack.len().saturating_sub(pairs));
        }
        end = start;
    }
    ends
}

fn is_citation(folded: &str) -> bool {
    folded.starts_with("{{cite") || folded.starts_with("{{citation") || folded.starts_with("{{sfn")
}

// A successful match advances past its terminator. After a failed search
// the same terminator is absent from every remaining suffix.
fn next_end(rest: &str, terminator: &str, exhausted: &mut bool) -> Option<usize> {
    if *exhausted {
        return None;
    }
    let end = rest.find(terminator).map(|pos| pos + terminator.len());
    *exhausted = end.is_none();
    end
}

pub(super) fn tokenize_inline_anchors(text: &str) -> Vec<InlineAnchorToken> {
    let folded = text.to_ascii_lowercase();
    let templates = balanced_ends(&folded, b'{', b'}', false);
    let links = balanced_ends(&folded, b'[', b']', false);
    let mut no_self_close = false;
    let mut no_close = false;
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while cursor < text.len() {
        let rest = &folded[cursor..];
        let end = match rest.as_bytes()[0] {
            b'[' => links.get(&cursor).copied(),
            b'{' => templates.get(&cursor).copied(),
            b'<' if rest.starts_with("<ref") => next_end(rest, "/>", &mut no_self_close)
                .or_else(|| next_end(rest, REF_CLOSE, &mut no_close))
                .map(|len| cursor + len),
            _ => None,
        };
        let end = if let Some(end) = end {
            end
        } else {
            let mut chars = rest.chars();
            let ch = chars.next().expect("nonempty suffix");
            if !ch.is_alphanumeric() {
                cursor += ch.len_utf8();
                continue;
            }
            let tail: usize = chars
                .take_while(|c| c.is_alphanumeric() || matches!(c, '\'' | '’' | '-' | '_'))
                .map(char::len_utf8)
                .sum();
            cursor + ch.len_utf8() + tail
        };
        tokens.push(InlineAnchorToken {
            normalized: folded[cursor..end].to_owned(),
            start: cursor,
            end,
        });
        cursor = end;
    }
    tokens
}

pub(super) fn remove_reference_constructs(value: &str) -> String {
    let folded = value.to_ascii_lowercase();
    let templates = balanced_ends(&folded, b'{', b'}', true);
    let mut output = String::new();
    let mut copied = 0;
    let mut cursor = 0;
    let mut no_close = false;
    while let Some(relative) = folded[cursor..].find(['<', '{']) {
        let start = cursor + relative;
        let rest = &folded[start..];
        let end = if rest.starts_with("<ref") {
            next_end(rest, REF_CLOSE, &mut no_close).map(|len| start + len)
        } else {
            templates.get(&start).copied()
        };
        if let Some(end) = end {
            output.push_str(&value[copied..start]);
            copied = end;
            cursor = end;
        } else {
            cursor = start + 1;
        }
    }
    output.push_str(&value[copied..]);
    output
}

pub(super) fn remove_link_family(value: &str, predicate: fn(&str) -> bool) -> String {
    let mut output = String::new();
    let mut cursor = 0;
    let mut copied = 0;
    let mut close = 0;
    while let Some(relative) = value[cursor..].find("[[") {
        let start = cursor + relative;
        if close <= start {
            let Some(relative) = value[start..].find("]]") else {
                break;
            };
            close = start + relative + 2;
        }
        if predicate(&value[start..close]) {
            output.push_str(&value[copied..start]);
            copied = close;
            cursor = close;
        } else {
            cursor = start + 1;
        }
    }
    output.push_str(&value[copied..]);
    output
}
