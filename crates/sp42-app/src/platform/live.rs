use sp42_core::{ContentDiffReport, MediaDiffReport, RenderedHunkPreview, StructuredDiff, routes};
use sp42_live::LiveOperatorQuery;
use sp42_patrol::LiveOperatorView;

#[cfg(target_arch = "wasm32")]
use super::{
    config::api_url,
    http::{get_bytes, get_json},
};

/// Filter parameters sent as query string to `/operator/live/{wiki_id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatrolFilterParams {
    pub query: LiveOperatorQuery,
    pub selected_index: Option<usize>,
    pub group_edits: bool,
}

impl PatrolFilterParams {
    #[must_use]
    pub fn to_query_string(&self) -> String {
        let query = self.query.to_query_string();
        match self.selected_index {
            Some(index) => format!("{query}&selected_index={index}"),
            None => query,
        }
    }
}

/// Fetch the live queue with the requested filters and selection.
///
/// # Errors
///
/// Returns an error if the request fails or the operator view cannot be decoded.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_live_operator_view(
    wiki_id: &str,
    filters: &PatrolFilterParams,
) -> Result<LiveOperatorView, String> {
    let query_string = filters.to_query_string();
    let url = routes::operator_live_path_with_query(wiki_id, &query_string);
    get_json(
        &url,
        "fetch live operator view",
        Some("parse live operator view"),
    )
    .await
}

/// The active wiki's resolved default namespace allowlist (`GET /wikis/{id}`), so
/// the patrol filter UI shows the namespaces the server actually uses for an
/// unfiltered query — configured wikis differ from the universal default. Codex
/// review #90.
///
/// # Errors
///
/// Returns an error if the request fails or the namespace list is missing or malformed.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_wiki_namespace_defaults(wiki_id: &str) -> Result<Vec<i32>, String> {
    let bytes = get_bytes(
        &api_url(&routes::wiki_defaults_path(wiki_id)),
        "fetch wiki namespace defaults",
    )
    .await?;
    parse_namespace_defaults(&bytes)
}

fn parse_namespace_defaults(bytes: &[u8]) -> Result<Vec<i32>, String> {
    #[derive(serde::Deserialize)]
    struct WikiDefaults {
        namespace_allowlist: Vec<i32>,
    }
    serde_json::from_slice::<WikiDefaults>(bytes)
        .map(|defaults| defaults.namespace_allowlist)
        .map_err(|error| format!("parse wiki namespace defaults: {error}"))
}

/// Fetch the text diff for a revision pair, if available.
///
/// # Errors
///
/// Returns an error on request failure or a malformed diff response.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<StructuredDiff>, String> {
    let url = routes::operator_diff_path(wiki_id, rev_id, old_rev_id);
    get_json(&url, "fetch diff", Some("parse diff")).await
}

/// Fetch a content-specific comparison, if available.
///
/// # Errors
///
/// Returns an error if the request fails or the comparison cannot be decoded.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_content_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<ContentDiffReport>, String> {
    let url = routes::operator_content_diff_path(wiki_id, rev_id, old_rev_id);
    get_json(&url, "fetch content diff", Some("parse content diff")).await
}

/// Fetch the media changes for a revision pair, if available.
///
/// # Errors
///
/// Returns an error if the request fails or the media report is malformed.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_media_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<MediaDiffReport>, String> {
    let url = routes::operator_media_diff_path(wiki_id, rev_id, old_rev_id);
    get_json(&url, "fetch media diff", Some("parse media diff")).await
}

/// Fetch a rendered preview of one hunk, if available.
///
/// # Errors
///
/// Returns an error if the request fails or the preview cannot be decoded.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_rendered_hunk(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
    hunk_index: usize,
) -> Result<Option<RenderedHunkPreview>, String> {
    let url = routes::operator_rendered_hunk_path(wiki_id, rev_id, old_rev_id, hunk_index);
    get_json(&url, "fetch rendered hunk", Some("parse rendered hunk")).await
}

#[cfg(test)]
mod tests {
    use super::{PatrolFilterParams, parse_namespace_defaults};
    use sp42_core::FlagState;
    use sp42_live::LiveOperatorQuery;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn default_query_string_contains_limit() {
        let params = PatrolFilterParams::default();
        let qs = params.to_query_string();
        assert!(qs.contains("limit=15"));
        assert!(!qs.contains("include_bots"));
        assert!(qs.contains("unpatrolled_only=true"));
        assert!(!qs.contains("include_minor"));
        assert!(qs.contains("include_registered=false"));
        assert!(!qs.contains("include_anonymous"));
        assert!(!qs.contains("include_temporary"));
        assert!(!qs.contains("include_new_pages"));
        assert!(!qs.contains("tag_filter"));
        assert!(!qs.contains("selected_index"));
    }

    #[wasm_bindgen_test]
    fn query_preserves_selection_and_does_not_splice_tag_text() {
        let mut params = PatrolFilterParams::default();
        params.query.tag_filter = Some("a&selected_index=8+#".into());
        params.query.include_registered = FlagState::Enabled;
        params.query.unpatrolled_only = FlagState::Disabled;
        params.selected_index = Some(2);
        let wire = params.to_query_string();
        assert!(wire.contains("tag_filter=a%26selected_index%3D8%2B%23&selected_index=2"));
        assert!(wire.contains("include_registered=true"));
        assert!(wire.contains("unpatrolled_only=false"));
    }

    #[wasm_bindgen_test]
    fn query_string_includes_all_set_params() {
        let params = PatrolFilterParams {
            query: LiveOperatorQuery {
                limit: 50,
                include_bots: FlagState::Enabled,
                include_minor: FlagState::Disabled,
                include_registered: FlagState::Disabled,
                include_anonymous: FlagState::Disabled,
                include_temporary: FlagState::Disabled,
                include_new_pages: FlagState::Disabled,
                namespaces: vec![0, 2],
                min_score: Some(30),
                tag_filter: Some("mw-reverted".to_string()),
                rccontinue: Some("20260325|abc".to_string()),
                ..LiveOperatorQuery::default()
            },
            selected_index: Some(3),
            group_edits: false,
        };
        let qs = params.to_query_string();
        assert!(qs.contains("limit=50"));
        assert!(qs.contains("include_bots=true"));
        assert!(qs.contains("unpatrolled_only=true"));
        assert!(qs.contains("include_minor=false"));
        assert!(qs.contains("include_registered=false"));
        assert!(qs.contains("include_anonymous=false"));
        assert!(qs.contains("include_temporary=false"));
        assert!(qs.contains("include_new_pages=false"));
        assert!(qs.contains("namespaces=0,2"));
        assert!(qs.contains("min_score=30"));
        assert!(qs.contains("tag_filter=mw-reverted"));
        assert!(qs.contains("rccontinue=20260325|abc"));
        assert!(qs.contains("selected_index=3"));
    }

    #[wasm_bindgen_test]
    fn namespace_defaults_accept_only_complete_lists() {
        assert_eq!(
            parse_namespace_defaults(br#"{"namespace_allowlist":[0,1,-1]}"#).unwrap(),
            [0, 1, -1]
        );
        for malformed in [
            "{}",
            r#"{"namespace_allowlist":[0,"1"]}"#,
            r#"{"namespace_allowlist":[0,2147483648]}"#,
        ] {
            assert!(parse_namespace_defaults(malformed.as_bytes()).is_err());
        }
    }
}
