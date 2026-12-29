//! Map operator choices to citation wire requests.

use sp42_core::{
    CitationConcernKind, CitationFinding, ReverifyFindingRequest, SessionActionExecutionRequest,
    SessionActionKind,
};

/// Use the URL cited on the page even when verification fetched an archive.
pub(super) fn source_url(finding: &CitationFinding) -> String {
    finding
        .archive_of
        .as_ref()
        .unwrap_or(&finding.provenance.url)
        .to_string()
}

pub(super) fn reverify_request(
    wiki_id: &str,
    title: &str,
    finding: &CitationFinding,
) -> ReverifyFindingRequest {
    ReverifyFindingRequest {
        wiki_id: wiki_id.to_string(),
        title: title.to_string(),
        // Verify the latest revision. Positions may have shifted, so prefer the
        // original source URL and retain the ordinal for older servers.
        rev_id: 0,
        ref_id: finding.ref_id.clone(),
        source_url: Some(source_url(finding)),
        use_site_ordinal: Some(finding.use_site_ordinal),
    }
}

pub(super) enum ClaimAction {
    Edit {
        replacement: String,
    },
    Flag {
        kind: CitationConcernKind,
        reason: String,
    },
}

pub(super) fn claim_request(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
    claim: String,
    action: ClaimAction,
) -> SessionActionExecutionRequest {
    let (kind, summary, replacement_text, concern_kind, reason) = match action {
        ClaimAction::Edit { replacement } => (
            SessionActionKind::InlineEdit,
            Some("SP42: inline edit".to_string()),
            Some(replacement),
            None,
            None,
        ),
        ClaimAction::Flag { kind, reason } => (
            SessionActionKind::FlagCitation,
            None,
            None,
            Some(kind),
            (!reason.trim().is_empty()).then_some(reason),
        ),
    };
    SessionActionExecutionRequest {
        wiki_id: wiki_id.to_string(),
        kind,
        rev_id,
        title: Some(title.to_string()),
        target_user: None,
        undo_after_rev_id: None,
        summary,
        selected_text: Some(claim),
        batch_rev_ids: None,
        replacement_text,
        node_locator: None,
        concern_kind,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn edit_preserves_claim_and_replacement_verbatim() {
        let request = claim_request(
            "frwiki",
            "Title",
            37,
            "old ".into(),
            ClaimAction::Edit {
                replacement: " new ".into(),
            },
        );
        assert_eq!(request.kind, SessionActionKind::InlineEdit);
        assert_eq!(request.rev_id, 37);
        assert_eq!(request.selected_text.as_deref(), Some("old "));
        assert_eq!(request.replacement_text.as_deref(), Some(" new "));
        assert_eq!(request.summary.as_deref(), Some("SP42: inline edit"));
        assert!(request.concern_kind.is_none() && request.reason.is_none());
    }

    #[wasm_bindgen_test]
    fn flag_preserves_revision_and_concern_and_omits_blank_reasons() {
        for (reason, expected) in [(" ", None), (" check ", Some(" check "))] {
            let request = claim_request(
                "enwiki",
                "Title",
                42,
                "claim".into(),
                ClaimAction::Flag {
                    kind: CitationConcernKind::PartialSupport,
                    reason: reason.into(),
                },
            );
            assert_eq!(request.kind, SessionActionKind::FlagCitation);
            assert_eq!(request.rev_id, 42);
            assert_eq!(request.selected_text.as_deref(), Some("claim"));
            assert_eq!(
                request.concern_kind,
                Some(CitationConcernKind::PartialSupport)
            );
            assert_eq!(request.reason.as_deref(), expected);
            assert!(request.replacement_text.is_none() && request.summary.is_none());
        }
    }
}
