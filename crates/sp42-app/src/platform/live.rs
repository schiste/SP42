use sp42_core::{ContentDiffReport, MediaDiffReport, RenderedHunkPreview, StructuredDiff, routes};
use sp42_patrol::LiveOperatorView;

use crate::components::filter_bar::PatrolFilterParams;

#[cfg(target_arch = "wasm32")]
use super::{config::api_url, http::get_bytes};

#[cfg(target_arch = "wasm32")]
pub async fn fetch_live_operator_view(
    wiki_id: &str,
    filters: &PatrolFilterParams,
) -> Result<LiveOperatorView, String> {
    let query_string = filters.to_query_string();
    let url = routes::operator_live_path_with_query(wiki_id, &query_string);
    let bytes = get_bytes(&api_url(&url), "fetch live operator view").await?;

    serde_json::from_slice(&bytes).map_err(|error| format!("parse live operator view: {error}"))
}

/// The active wiki's resolved default namespace allowlist (`GET /wikis/{id}`), so
/// the patrol filter UI shows the namespaces the server actually uses for an
/// unfiltered query — configured wikis differ from the universal default. Codex
/// review #90.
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

#[cfg(target_arch = "wasm32")]
pub async fn fetch_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<StructuredDiff>, String> {
    let url = routes::operator_diff_path(wiki_id, rev_id, old_rev_id);
    let bytes = get_bytes(&api_url(&url), "fetch diff").await?;
    serde_json::from_slice(&bytes).map_err(|error| format!("parse diff: {error}"))
}

#[cfg(target_arch = "wasm32")]
pub async fn fetch_content_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<ContentDiffReport>, String> {
    let url = routes::operator_content_diff_path(wiki_id, rev_id, old_rev_id);
    let bytes = get_bytes(&api_url(&url), "fetch content diff").await?;
    serde_json::from_slice(&bytes).map_err(|error| format!("parse content diff: {error}"))
}

#[cfg(target_arch = "wasm32")]
pub async fn fetch_media_diff(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<MediaDiffReport>, String> {
    let url = routes::operator_media_diff_path(wiki_id, rev_id, old_rev_id);
    let bytes = get_bytes(&api_url(&url), "fetch media diff").await?;
    serde_json::from_slice(&bytes).map_err(|error| format!("parse media diff: {error}"))
}

#[cfg(target_arch = "wasm32")]
pub async fn fetch_rendered_hunk(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
    hunk_index: usize,
) -> Result<Option<RenderedHunkPreview>, String> {
    let url = routes::operator_rendered_hunk_path(wiki_id, rev_id, old_rev_id, hunk_index);
    let bytes = get_bytes(&api_url(&url), "fetch rendered hunk").await?;
    serde_json::from_slice(&bytes).map_err(|error| format!("parse rendered hunk: {error}"))
}

#[cfg(test)]
mod tests {
    use super::parse_namespace_defaults;
    use wasm_bindgen_test::wasm_bindgen_test;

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
