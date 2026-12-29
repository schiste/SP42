//! Select the repair the operator can preview and apply.

use sp42_core::{BareUrlApplyRequest, BareUrlApplyResponse, BareUrlProposal};

use crate::pages::InvalidStateTransitionError;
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

#[derive(Clone)]
pub(super) enum RepairState {
    Loading,
    Missing,
    Failed(String),
    Ready(PreparedRepair),
    Applying(PreparedRepair),
    Applied,
}

impl RepairState {
    pub(super) fn loaded(
        &mut self,
        result: Result<Selection, String>,
    ) -> Result<(), InvalidStateTransitionError> {
        if !matches!(self, Self::Loading) {
            return Err(InvalidStateTransitionError);
        }
        *self = match result {
            Ok(Selection::Unique(repair)) => Self::Ready(repair),
            Ok(Selection::Missing) => Self::Missing,
            Ok(Selection::Ambiguous) => Self::Failed(
                "Fix citation: this page has more than one reference to the same \
                 bare URL, so SP42 can't tell which one this finding points to. \
                 Repair it from the CLI, which targets the reference by locator."
                    .to_string(),
            ),
            Err(error) => Self::Failed(format!("Fix citation: {error}")),
        };
        Ok(())
    }

    pub(super) fn start(
        &mut self,
        claim_row: impl FnOnce() -> bool,
    ) -> Result<PreparedRepair, InvalidStateTransitionError> {
        let Self::Ready(repair) = self else {
            return Err(InvalidStateTransitionError);
        };
        if !claim_row() {
            return Err(InvalidStateTransitionError);
        }
        let request = repair.clone();
        *self = Self::Applying(repair.clone());
        Ok(request)
    }

    pub(super) fn finish(&mut self, accepted: bool) -> Result<(), InvalidStateTransitionError> {
        let Self::Applying(repair) = self else {
            return Err(InvalidStateTransitionError);
        };
        *self = if accepted {
            Self::Applied
        } else {
            Self::Ready(repair.clone())
        };
        Ok(())
    }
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
    fn repair_retries_refusal_and_never_replays_an_accepted_proposal() {
        let url = "https://example.org/a";
        let pick = select(
            "enwiki".into(),
            "Title".into(),
            76,
            url,
            vec![proposal(url, 4)],
        );
        let mut state = RepairState::Loading;
        assert!(state.start(|| true).is_err());
        state.loaded(Ok(pick)).unwrap();
        assert!(state.loaded(Ok(Selection::Missing)).is_err());
        assert!(state.start(|| false).is_err());
        let first = state.start(|| true).unwrap();
        assert!(state.start(|| true).is_err());
        state.finish(false).unwrap();
        assert_eq!(state.start(|| true).unwrap().request, first.request);
        state.finish(true).unwrap();
        assert!(state.start(|| true).is_err());
        assert!(state.finish(false).is_err());
        assert!(matches!(state, RepairState::Applied));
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
