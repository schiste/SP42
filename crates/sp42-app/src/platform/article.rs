use sp42_core::{ArticleInventory, routes};

#[cfg(target_arch = "wasm32")]
use super::http::get_json;

/// Load the current inventory for an article on the selected wiki.
///
/// # Errors
///
/// Returns an error if the request fails or the response is not a valid article inventory.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_article_inventory(
    wiki_id: &str,
    title: &str,
) -> Result<ArticleInventory, String> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("title", title)
        .finish();
    let url = routes::with_optional_query(routes::operator_article_path(wiki_id), &query);
    get_json(
        &url,
        "fetch article inventory",
        Some("parse article inventory"),
    )
    .await
}
