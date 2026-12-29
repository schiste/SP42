use super::*;

fn assert_reconstruction(diff: &StructuredDiff, old: &str, new: &str) {
    for (excluded, expected) in [
        (DiffSegmentKind::Insert, old),
        (DiffSegmentKind::Delete, new),
    ] {
        let mut next_line = 1;
        let mut actual = String::new();
        for segment in diff.segments.iter().filter(|s| s.kind != excluded) {
            actual.push_str(&segment.text);
            if diff.mode == DiffMode::Lines {
                let span = if excluded == DiffSegmentKind::Insert {
                    &segment.before
                } else {
                    &segment.after
                };
                let span = span.as_ref().unwrap();
                assert_eq!(span.start_line, next_line);
                assert_eq!(span.line_count, segment.text.tokenize_lines().len());
                next_line += span.line_count;
            } else {
                assert!(segment.before.is_none() && segment.after.is_none());
            }
            if !segment.inline_highlights.is_empty() {
                let text: String = segment
                    .inline_highlights
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect();
                assert_eq!(text, segment.text);
            }
        }
        assert_eq!(actual, expected);
    }
    assert_eq!(
        diff.stats.deleted_char_count + diff.stats.equal_char_count,
        old.chars().count()
    );
    assert_eq!(
        diff.stats.inserted_char_count + diff.stats.equal_char_count,
        new.chars().count()
    );
}

#[test]
fn large_dissimilar_revisions_keep_full_spans_and_hunks() {
    let old = "old α\r\nanother\r".repeat(12_000);
    let new = "new β\n".repeat(13_000);
    let diff = diff_lines(&old, &new);
    assert_reconstruction(&diff, &old, &new);
    assert_eq!(diff.segments.len(), 2);
    assert_eq!(diff.hunks.len(), 1);
    assert_eq!(diff.hunks[0].before.as_ref().unwrap().line_count, 24_000);
    assert_eq!(diff.hunks[0].after.as_ref().unwrap().line_count, 13_000);
    assert!(diff.segments.iter().all(|s| s.inline_highlights.is_empty()));
}

#[test]
fn large_common_edges_keep_local_context_and_section_labels() {
    let prefix = "== École ==\r\nbody\rbefore\n".repeat(4000);
    let suffix = "future\n".repeat(4000);
    let old = format!("{prefix}old line\r\n{suffix}");
    let new = format!("{prefix}new line\r\n{suffix}");
    let diff = diff_lines(&old, &new);
    assert_reconstruction(&diff, &old, &new);
    let hunk = &diff.hunks[0];
    assert_eq!(hunk.before.as_ref().unwrap().start_line, 12_001);
    assert_eq!(hunk.after.as_ref().unwrap().start_line, 12_001);
    assert_eq!(hunk.section.before.as_deref(), Some("École"));
    assert_eq!(hunk.segments.len(), 8);
    assert!(
        hunk.segments
            .iter()
            .any(|s| !s.inline_highlights.is_empty())
    );
}

#[test]
fn large_character_replacements_keep_utf8_edges_and_empty_sides() {
    let old = format!("headÉ{}À\n", "a".repeat(15_000));
    let new = format!("headÈ{}Ā\n", "b".repeat(15_000));
    let diff = diff_chars(&old, &new);
    assert_reconstruction(&diff, &old, &new);
    assert_eq!(diff.segments.len(), 4);
    assert_eq!(diff.stats.equal_char_count, 5);
    for (left, right) in [(old.as_str(), ""), ("", new.as_str()), (&old, &old)] {
        assert_reconstruction(&diff_chars(left, right), left, right);
    }
}

#[test]
fn optional_inline_detail_stays_bounded_without_duplicating_whitespace() {
    for size in [300, 10_000] {
        let old = "α ".repeat(size);
        let new = "β ".repeat(size);
        let diff = diff_lines(&old, &new);
        assert!(diff.segments.iter().all(|s| s.inline_highlights.is_empty()));
        assert_reconstruction(&diff, &old, &new);
    }
    let old = "longword1    longword2";
    let new = "longword2    longword1";
    assert_reconstruction(&diff_lines(old, new), old, new);
}

#[test]
fn mixed_case_markup_and_malformed_suffixes_keep_inner_matches() {
    let unclosed = "π<ReF>é{{CiTe|".repeat(6000);
    let text = format!("{unclosed}{{{{SFN|{{{{inner}}}}}}}}tail");
    assert_eq!(
        remove_reference_constructs(&text),
        format!("{unclosed}tail")
    );
    assert_eq!(
        remove_reference_constructs("名<rEF>é</rEf>{{{cITation|u}}尾"),
        "名{尾"
    );
    let links = "[[bad ".repeat(6000);
    assert_eq!(
        remove_link_family(&format!("{links}[[EN:Paris]]"), is_interwiki_link),
        links
    );
    assert_eq!(remove_link_family(&links, is_category_link), links);
    let anchors = tokenize_inline_anchors("☃[[A|[[B]]]] {{x|{{y}}}} <rEF>É</ReF>");
    assert_eq!(anchors.len(), 3);
    assert_eq!(anchors[2].normalized, "<ref>É</ref>");
}

#[test]
fn move_index_counts_source_duplicates_and_uses_the_first_available_target() {
    assert!(is_probable_move_match("one one one", "one two"));
    assert!(!is_probable_move_match("one two", "one one one"));
    let source = diff_lines("one one\none\n", "").hunks.remove(0);
    let target = diff_lines("", "one\ntwo\n").hunks.remove(0);
    let mut hunks = [target.clone(), source.clone(), source, target];
    annotate_moves(&mut hunks);
    assert_eq!(
        hunks.map(|h| h.move_group),
        [Some(1), Some(1), Some(2), Some(2)]
    );
}
