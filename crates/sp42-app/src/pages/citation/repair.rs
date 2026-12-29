//! Select the repair the operator can preview and apply.

use sp42_core::{BareUrlApplyRequest, BareUrlApplyResponse, BareUrlProposal};

use crate::platform::citation::apply_bare_url_proposal;

#[derive(Clone)]
pub(super) struct PreparedRepair {
    current_anchor: String,
    request: BareUrlApplyRequest,
}

impl PreparedRepair {
    pub(super) fn preview(&self) -> (String, String) {
        (
            self.current_anchor.clone(),
            self.request.replacement_wikitext.clone(),
        )
    }

    pub(super) async fn apply(&self) -> Result<BareUrlApplyResponse, String> {
        apply_bare_url_proposal(&self.request).await
    }
}

pub(super) enum Selection {
    Missing,
    Ambiguous,
    Unique(PreparedRepair),
}

pub(super) fn select(
    wiki_id: String,
    title: String,
    rev_id: u64,
    source_url: &str,
    proposals: Vec<BareUrlProposal>,
) -> Selection {
    let mut matching = proposals.into_iter().filter(|item| item.url == source_url);
    let Some(found) = matching.next() else {
        return Selection::Missing;
    };
    // Two references may cite the same URL with different locators. The
    // finding only identifies its URL, so never guess which locator to edit.
    if matching.next().is_some() {
        return Selection::Ambiguous;
    }
    Selection::Unique(PreparedRepair {
        current_anchor: found.current_anchor,
        request: BareUrlApplyRequest {
            wiki_id,
            title,
            rev_id,
            locator: found.locator,
            replacement_wikitext: found.replacement_wikitext,
            summary: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sp42_core::{WikitextNodeKind, WikitextNodeLocator};
    use wasm_bindgen_test::wasm_bindgen_test;

    fn proposal(url: &str, ordinal: usize) -> BareUrlProposal {
        BareUrlProposal {
            locator: WikitextNodeLocator {
                kind: WikitextNodeKind::Reference,
                ordinal,
                expected_text: url.into(),
            },
            url: url.into(),
            current_anchor: url.into(),
            replacement_wikitext: "replacement".into(),
        }
    }

    #[wasm_bindgen_test]
    fn repair_requires_one_matching_source_and_replays_its_locator() {
        let url = "https://example.org/a";
        let target = proposal(url, 4);
        let other = proposal("https://example.org/b", 2);
        let pick = |items| select("enwiki".into(), "Title".into(), 76, url, items);
        assert!(matches!(pick(vec![other.clone()]), Selection::Missing));
        assert!(matches!(
            pick(vec![target.clone(), proposal(url, 8)]),
            Selection::Ambiguous
        ));
        let Selection::Unique(repair) = pick(vec![other, target.clone()]) else {
            panic!("a unique matching proposal should be actionable")
        };
        assert_eq!(
            repair.preview(),
            (url.to_string(), "replacement".to_string())
        );
        assert_eq!(repair.request.rev_id, 76);
        assert_eq!(repair.request.locator, target.locator);
        assert_eq!(
            repair.request.replacement_wikitext,
            target.replacement_wikitext
        );
        assert!(repair.request.summary.is_none());
    }
}
