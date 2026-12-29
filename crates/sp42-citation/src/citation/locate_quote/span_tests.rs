use super::{SourceLocator, SourceToken, lcs_match, locate_quote_fuzzy, tokenize_source};

// Bounded oracle for the original tie-breaking and span algorithm.
fn reference(quote_tokens: &[String], window: &[SourceToken]) -> Option<(usize, usize, usize)> {
    let rows = quote_tokens.len();
    let cols = window.len();
    assert!(cols <= 6 && rows <= 6);
    let mut table = vec![0usize; (rows + 1) * (cols + 1)];
    let at = |row: usize, col: usize| row * (cols + 1) + col;
    for row in 1..=rows {
        for col in 1..=cols {
            table[at(row, col)] = if quote_tokens[row - 1] == window[col - 1].cleaned {
                table[at(row - 1, col - 1)] + 1
            } else {
                table[at(row - 1, col)].max(table[at(row, col - 1)])
            };
        }
    }
    let matched = table[at(rows, cols)];
    if matched == 0 {
        return None;
    }
    // Backtrack for the window range that the match actually spans.
    let (mut row, mut col) = (rows, cols);
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    while row > 0 && col > 0 {
        if quote_tokens[row - 1] == window[col - 1].cleaned
            && table[at(row, col)] == table[at(row - 1, col - 1)] + 1
        {
            first = Some(col - 1);
            last = last.or(Some(col - 1));
            row -= 1;
            col -= 1;
        } else if table[at(row - 1, col)] >= table[at(row, col - 1)] {
            row -= 1;
        } else {
            col -= 1;
        }
    }
    Some((matched, first?, last?))
}

#[test]
fn rolling_row_preserves_duplicate_and_tie_spans() {
    let inputs: Vec<_> = (1_u32..128)
        .map(|bits| {
            (0..bits.ilog2())
                .map(|i| if bits & (1 << i) == 0 { "a" } else { "b" }.to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    let mut row = Vec::new();
    for input in &inputs {
        let tokens = tokenize_source(&input.join(" "));
        for quote in &inputs {
            assert_eq!(
                lcs_match(quote, &tokens, &mut row),
                reference(quote, &tokens)
            );
            assert_eq!(row.len(), tokens.len() + 1);
        }
    }
}

#[test]
fn anchor_budget_and_digit_check_still_reject_a_late_or_invented_match() {
    let quote = "elephants gather near the water every 2010";
    let source = format!("{}{}{}", "elephants ".repeat(50), "far ".repeat(20), quote);
    assert!(locate_quote_fuzzy(quote, &source).is_none());
    assert!(locate_quote_fuzzy(quote, &quote.replace("2010", "2011")).is_none());
}

#[test]
fn raw_matches_are_lazy_and_preparation_is_reused() {
    let source = SourceLocator::new("This is an exact quote");
    assert_eq!(source.exact("exact"), Some(11));
    assert!(source.normalized.get().is_none());
    assert_eq!(source.exact("EXACT"), Some(11));
    let first = source.normalized();
    assert!(source.tokens.get().is_none());
    assert!(source.fuzzy("this is an exact quote").is_some());
    assert!(std::ptr::eq(first, source.normalized()));
    assert!(source.tokens.get().is_some());
}
