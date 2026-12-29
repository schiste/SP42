//! Select the repair the operator can preview and apply.

use leptos::prelude::*;
use sp42_core::{BareUrlApplyRequest, BareUrlApplyResponse, BareUrlProposal};
use std::sync::Arc;

use crate::pages::InvalidStateTransitionError;
use crate::pages::concurrency::{PendingReads, join_read};
use crate::platform::citation::{apply_bare_url_proposal, fetch_bare_url_proposals};

type Proposals = Arc<Vec<BareUrlProposal>>;

/// One instance per rendered page report (fixed wiki and title). A reverified
/// row can have a different action revision from its siblings.
#[derive(Clone, Copy)]
pub(super) struct ProposalReads {
    generation: RwSignal<u64>,
    pending: PendingReads<u64, Result<Proposals, String>>,
    ready: StoredValue<Vec<(u64, Proposals)>>,
}

impl ProposalReads {
    pub(super) fn new() -> Self {
        Self {
            generation: RwSignal::new(0),
            pending: StoredValue::new_local(Vec::new()),
            ready: StoredValue::new(Vec::new()),
        }
    }

    pub(super) fn generation(self) -> u64 {
        self.generation.get()
    }

    pub(super) fn current(self, version: u64) -> bool {
        self.generation.try_get_untracked() == Some(version)
    }

    pub(super) fn invalidate(self) {
        self.pending.update_value(Vec::clear);
        self.ready.update_value(Vec::clear);
        self.generation.try_update(|version| *version += 1);
    }

    async fn load(
        self,
        version: u64,
        rev_id: u64,
        request: impl Future<Output = Result<Vec<BareUrlProposal>, String>> + 'static,
    ) -> Option<Result<Proposals, String>> {
        if !self.current(version) {
            return None;
        }
        if let Some(items) = self.ready.with_value(|cache| {
            cache
                .iter()
                .find(|(rev, _)| *rev == rev_id)
                .map(|(_, items)| items.clone())
        }) {
            return Some(Ok(items));
        }
        let result = join_read(
            self.pending,
            rev_id,
            async move { request.await.map(Arc::new) },
        )?
        .await;
        if !self.current(version) {
            return None;
        }
        if let Ok(items) = &result {
            self.ready.update_value(|cache| {
                if !cache.iter().any(|(rev, _)| *rev == rev_id) {
                    cache.push((rev_id, items.clone()));
                }
            });
        }
        Some(result)
    }

    pub(super) async fn for_source(
        self,
        version: u64,
        wiki_id: String,
        title: String,
        rev_id: u64,
        source_url: &str,
    ) -> Option<Result<Selection, String>> {
        let wiki = wiki_id.clone();
        let page = title.clone();
        let proposals = self
            .load(version, rev_id, async move {
                fetch_bare_url_proposals(&wiki, &page, rev_id)
                    .await
                    .map(|response| response.proposals)
            })
            .await?;
        Some(proposals.map(|items| select(wiki_id, title, rev_id, source_url, &items)))
    }
}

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

fn select(
    wiki_id: String,
    title: String,
    rev_id: u64,
    source_url: &str,
    proposals: &[BareUrlProposal],
) -> Selection {
    let mut matching = proposals.iter().filter(|item| item.url == source_url);
    let Some(found) = matching.next() else {
        return Selection::Missing;
    };
    // Two references may cite the same URL with different locators. The
    // finding only identifies its URL, so never guess which locator to edit.
    if matching.next().is_some() {
        return Selection::Ambiguous;
    }
    Selection::Unique(PreparedRepair {
        current_anchor: found.current_anchor.clone(),
        request: BareUrlApplyRequest {
            wiki_id,
            title,
            rev_id,
            locator: found.locator.clone(),
            replacement_wikitext: found.replacement_wikitext.clone(),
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
    async fn sibling_proposal_reads_share_pending_and_ready_values_only_for_their_revision() {
        let owner = Owner::new();
        let reads = owner.with(ProposalReads::new);
        let (send, receive) = futures::channel::oneshot::channel();
        let first = reads.load(0, 7, async { Ok(receive.await.unwrap()) });
        let sibling = reads.load(0, 7, async { panic!("duplicate request") });
        futures::pin_mut!(first, sibling);
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut sibling).is_pending());
        let target = proposal("https://example.org/a", 4);
        send.send(vec![target.clone()]).unwrap();
        let data = first.await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&data, &sibling.await.unwrap().unwrap()));
        let cached = reads
            .load(0, 7, async { panic!("already loaded") })
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&data, &cached));
        let other = reads
            .load(0, 8, async { Ok(Vec::new()) })
            .await
            .unwrap()
            .unwrap();
        assert!(other.is_empty());
        assert_eq!(data.as_slice(), &[target]);
    }

    #[wasm_bindgen_test]
    async fn failed_proposal_reads_retry_and_a_save_discards_late_completions() {
        let owner = Owner::new();
        let reads = owner.with(ProposalReads::new);
        assert!(
            reads
                .load(0, 7, async { Err("offline".into()) })
                .await
                .unwrap()
                .is_err()
        );
        let (send, receive) = futures::channel::oneshot::channel();
        let retry = reads.load(0, 7, async { Ok(receive.await.unwrap()) });
        futures::pin_mut!(retry);
        assert!(futures::poll!(&mut retry).is_pending());
        reads.invalidate();
        let fresh = reads
            .load(1, 7, async { Ok(Vec::new()) })
            .await
            .unwrap()
            .unwrap();
        send.send(vec![proposal("stale", 1)]).unwrap();
        assert!(retry.await.is_none());
        let cached = reads
            .load(1, 7, async { panic!("already loaded") })
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&fresh, &cached));
        reads.invalidate();
        assert!(
            reads
                .load(2, 7, async { Err("offline".into()) })
                .await
                .unwrap()
                .is_err()
        );
    }

    #[wasm_bindgen_test]
    fn repair_retries_refusal_and_never_replays_an_accepted_proposal() {
        let url = "https://example.org/a";
        let pick = select(
            "enwiki".into(),
            "Title".into(),
            76,
            url,
            &[proposal(url, 4)],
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
        let pick = |items: Vec<_>| select("enwiki".into(), "Title".into(), 76, url, &items);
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
