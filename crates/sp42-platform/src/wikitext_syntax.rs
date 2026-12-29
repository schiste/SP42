//! Shared wikitext conventions used by article inventories and diffs.

pub(crate) fn parse_section_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let prefix = trimmed.chars().take_while(|ch| *ch == '=').count();
    let suffix = trimmed.chars().rev().take_while(|ch| *ch == '=').count();
    if prefix < 2 || prefix != suffix {
        return None;
    }
    // A row of only equals signs has overlapping markers.
    let heading = trimmed.get(prefix..trimmed.len() - suffix)?.trim();
    (!heading.is_empty()).then(|| heading.to_owned())
}

/// Skip separators inside nested templates and links. Malformed closing
/// delimiters at depth zero must not suppress the rest of the parameters.
fn top_level_delimiters(text: &str, delimiter: u8) -> impl Iterator<Item = usize> {
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0;
    std::iter::from_fn(move || {
        while index < bytes.len() {
            let current = index;
            match &bytes[index..] {
                [b'{', b'{', ..] => brace_depth += 1,
                [b'}', b'}', ..] => brace_depth = brace_depth.saturating_sub(1),
                [b'[', b'[', ..] => bracket_depth += 1,
                [b']', b']', ..] => bracket_depth = bracket_depth.saturating_sub(1),
                _ => {
                    index += 1;
                    if bytes[current] == delimiter
                        && delimiter.is_ascii()
                        && brace_depth == 0
                        && bracket_depth == 0
                    {
                        return Some(current);
                    }
                    continue;
                }
            }
            index += 2;
        }
        None
    })
}

pub(crate) fn split_top_level_segments(text: &str, delimiter: u8) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    for index in top_level_delimiters(text, delimiter) {
        segments.push(&text[start..index]);
        start = index + 1;
    }
    segments.push(&text[start..]);
    segments
}

pub(crate) fn split_top_level_once(text: &str, delimiter: u8) -> Option<(&str, &str)> {
    let index = top_level_delimiters(text, delimiter).next()?;
    Some((&text[..index], &text[index + 1..]))
}

#[cfg(test)]
mod tests {
    use super::{parse_section_heading, split_top_level_once, split_top_level_segments};

    #[test]
    fn headings_require_nonoverlapping_matching_markers() {
        for line in ["====", "=========", "== ==", "=== title ==", "= item ="] {
            assert_eq!(parse_section_heading(line), None);
        }
        assert_eq!(
            parse_section_heading(" === été === ").as_deref(),
            Some("été")
        );
    }

    #[test]
    fn both_split_modes_ignore_nested_markup_and_keep_empty_segments() {
        let nested = "{{a|[[é|b=c]]|d=e}}";
        let text = format!("|{nested}=item=other||");
        assert_eq!(
            split_top_level_segments(&text, b'|'),
            ["", "{{a|[[é|b=c]]|d=e}}=item=other", "", ""]
        );
        assert_eq!(
            split_top_level_once(&text[1..], b'='),
            Some((nested, "item=other||"))
        );
        assert_eq!(split_top_level_segments("}}|[[x|y", b'|'), ["}}", "[[x|y"]);
    }
}
