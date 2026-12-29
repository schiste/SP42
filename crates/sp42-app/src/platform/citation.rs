use sp42_core::{
    BareUrlApplyRequest, BareUrlApplyResponse, BareUrlDeclined, BareUrlProposal,
    BareUrlProposalsRequest, BareUrlProposalsResponse, PageVerificationReport,
    ReverifyFindingRequest, ReverifyFindingResponse, routes,
};

#[cfg(target_arch = "wasm32")]
use super::{
    config::api_url,
    http::{post_json_bytes, post_query_bytes},
};
#[cfg(target_arch = "wasm32")]
use sp42_core::PageVerificationRequest;

/// Verify every URL-bearing citation on a revision and return the page report.
///
/// The `/dev/citation/verify-page` route is session+CSRF gated; `post_query_bytes`
/// already attaches the remembered CSRF token and includes credentials, so the
/// call rides the app's established bridge session.
///
/// # Errors
///
/// Returns an error if the verification request cannot be encoded, the server
/// rejects the request, or the page report cannot be read or decoded.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_page_report(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
) -> Result<PageVerificationReport, String> {
    let request = PageVerificationRequest {
        wiki_id: wiki_id.to_string(),
        title: title.to_string(),
        rev_id,
    };
    let body = serde_json::to_string(&request)
        .map_err(|error| format!("encode verify-page request: {error}"))?;
    let bytes = post_query_bytes(
        &api_url(routes::DEV_CITATION_VERIFY_PAGE_PATH),
        body,
        "verify page citations",
    )
    .await?;

    serde_json::from_slice(&bytes).map_err(|error| format!("parse page report: {error}"))
}

/// Re-verify one finding in place (PRD-0014): operator-triggered only, never
/// called automatically. `/dev/citation/reverify` is session+CSRF gated,
/// matching `fetch_page_report`.
///
/// # Errors
///
/// Returns `Err` when the request fails to encode, the network call fails,
/// or the response fails to parse (including a non-2xx error body).
#[cfg(target_arch = "wasm32")]
pub async fn reverify_finding(
    request: &ReverifyFindingRequest,
) -> Result<ReverifyFindingResponse, String> {
    let body = serde_json::to_string(request)
        .map_err(|error| format!("encode reverify request: {error}"))?;
    let bytes = post_query_bytes(
        &api_url(routes::DEV_CITATION_REVERIFY_PATH),
        body,
        "re-verify citation finding",
    )
    .await?;

    serde_json::from_slice(&bytes).map_err(|error| format!("parse reverify response: {error}"))
}

/// Bare-URL repair proposals for a page (PRD-0008): read-only, not session-gated.
/// The Citations tab's "Fix citation" action filters these down to the one
/// proposal (if any) whose bare URL matches the finding's source.
///
/// # Errors
///
/// Returns `Err` when the request fails to encode, the network call fails,
/// or the response fails to parse (including a non-2xx error body).
#[cfg(target_arch = "wasm32")]
pub async fn fetch_bare_url_proposals(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
) -> Result<BareUrlProposalsResponse, String> {
    fetch_proposal_page(wiki_id, title, rev_id).await
}

// The repair panel only consumes proposals. Check each decline with the wire
// type, then discard it immediately. A Vec of zero-sized checks allocates no
// backing storage, even when every reference declined.
#[derive(serde::Deserialize)]
#[serde(from = "BareUrlDeclined")]
struct CheckedDecline;

impl From<BareUrlDeclined> for CheckedDecline {
    fn from(_: BareUrlDeclined) -> Self {
        Self
    }
}

#[derive(serde::Deserialize)]
struct RepairPage {
    proposals: Vec<BareUrlProposal>,
    #[serde(default, rename = "declined")]
    _declined: Vec<CheckedDecline>,
}

pub(crate) async fn fetch_repair_proposals(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
) -> Result<Vec<BareUrlProposal>, String> {
    fetch_proposal_page::<RepairPage>(wiki_id, title, rev_id)
        .await
        .map(|page| page.proposals)
}

async fn fetch_proposal_page<T: serde::de::DeserializeOwned>(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
) -> Result<T, String> {
    let request = BareUrlProposalsRequest {
        wiki_id: wiki_id.to_string(),
        title: title.to_string(),
        rev_id,
    };
    let body = serde_json::to_string(&request)
        .map_err(|error| format!("encode bare-url proposals request: {error}"))?;
    let bytes = post_query_bytes(
        &api_url(routes::DEV_CITATION_BARE_URL_PROPOSALS_PATH),
        body,
        "fetch bare-URL repair proposals",
    )
    .await?;

    serde_json::from_slice(&bytes).map_err(|error| format!("parse bare-url proposals: {error}"))
}

/// Apply one bare-URL repair proposal verbatim (PRD-0008), session+CSRF gated.
///
/// # Errors
///
/// Returns `Err` when the request fails to encode, the network call fails,
/// or the response fails to parse (including a non-2xx error body).
#[cfg(target_arch = "wasm32")]
pub async fn apply_bare_url_proposal(
    request: &BareUrlApplyRequest,
) -> Result<BareUrlApplyResponse, String> {
    let body = serde_json::to_string(request)
        .map_err(|error| format!("encode bare-url apply request: {error}"))?;
    let bytes = post_json_bytes(
        &api_url(routes::DEV_CITATION_BARE_URL_APPLY_PATH),
        body,
        "apply bare-URL repair",
    )
    .await?;

    serde_json::from_slice(&bytes)
        .map_err(|error| format!("parse bare-url apply response: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn repair_projection_preserves_decline_validation_and_proposals() {
        let response = BareUrlProposalsResponse {
            proposals: vec![BareUrlProposal {
                locator: sp42_core::WikitextNodeLocator {
                    kind: sp42_core::WikitextNodeKind::Reference,
                    ordinal: 3,
                    expected_text: "old".into(),
                },
                url: "https://example.org".into(),
                current_anchor: "old".into(),
                replacement_wikitext: "new".into(),
            }],
            declined: vec![BareUrlDeclined {
                ordinal: 1,
                url: "https://example.org/missing".into(),
                reason: sp42_core::BareUrlDeclineReason::MetadataUnavailable,
            }],
        };
        let json = serde_json::to_string(&response).unwrap();
        let checked = serde_json::from_str::<RepairPage>(&json).unwrap();
        assert_eq!(checked.proposals, response.proposals);
        assert!(serde_json::from_str::<RepairPage>(r#"{"proposals":[]}"#).is_ok());
        let invalid = json.replace("metadata-unavailable", "unknown-reason");
        assert!(serde_json::from_str::<RepairPage>(&invalid).is_err());
    }
}
