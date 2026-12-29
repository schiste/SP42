//! Read-only clients for public citation metadata and wiki revision queries.

use sp42_core::{ActionError, build_citoid_request};
use sp42_types::{HttpClient, HttpMethod, HttpRequest};

/// This public metadata service never receives an operator credential.
pub(crate) struct Citoid<'a> {
    client: &'a reqwest::Client,
    base_override: Option<&'a str>,
}

impl<'a> Citoid<'a> {
    pub(crate) fn new(client: &'a reqwest::Client) -> Self {
        Self {
            client,
            base_override: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn mock(client: &'a reqwest::Client, base: &'a str) -> Self {
        Self {
            client,
            base_override: Some(base),
        }
    }
}

pub(crate) trait CitoidLookup {
    async fn lookup(&self, source_url: &str) -> Option<serde_json::Map<String, serde_json::Value>>;
}

impl CitoidLookup for Citoid<'_> {
    // PRD-0008 treats unavailable metadata as a per-reference decline.
    async fn lookup(&self, source_url: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
        let canonical = build_citoid_request(source_url);
        let url = match self.base_override {
            None => canonical.url.to_string(),
            Some(base) => format!("{}{}", base.trim_end_matches('/'), canonical.url.path()),
        };
        let response = self.client.get(&url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.bytes().await.ok()?;
        sp42_core::parse_citoid_response(&body)
    }
}

/// Resolve a page's current revision id via the wiki action API (a public read).
/// Used when a verify-page request leaves `rev_id` at `0` ("latest").
pub(crate) async fn fetch_latest_revid(
    client: &(impl HttpClient + ?Sized),
    config: &sp42_core::WikiConfig,
    title: &str,
) -> Result<u64, ActionError> {
    let mut url = config.api_url.clone();
    url.query_pairs_mut()
        .append_pair("action", "query")
        .append_pair("prop", "revisions")
        .append_pair("titles", title)
        .append_pair("rvprop", "ids")
        .append_pair("rvlimit", "1")
        .append_pair("format", "json")
        .append_pair("formatversion", "2");

    let response = client
        .execute(HttpRequest {
            method: HttpMethod::Get,
            url,
            headers: std::collections::BTreeMap::new(),
            body: Vec::new(),
        })
        .await
        .map_err(|error| ActionError::Execution {
            message: format!("latest-revision lookup failed: {error}"),
            code: None,
            http_status: None,
            retryable: true,
        })?;

    if !(200..300).contains(&response.status) {
        return Err(ActionError::Execution {
            message: format!("latest-revision lookup HTTP {}", response.status),
            code: None,
            http_status: Some(response.status),
            retryable: response.status >= 500,
        });
    }

    crate::wiki_response::latest(&response.body, title)
}
