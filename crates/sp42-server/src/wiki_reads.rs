//! Read-only clients for public citation metadata and wiki revision queries.

use reqwest::StatusCode;
use sp42_core::{ActionError, WikiConfig, build_citoid_request};
use sp42_fetch::{AUTH_BODY_BYTES, DOCUMENT_BODY_BYTES, read_bounded};
use sp42_types::{HttpClient, HttpMethod, HttpRequest};
use std::time::Duration;
use tracing::warn;

use crate::runtime_adapters::{denied_status, observe_wiki_body};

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
        let Ok(response) = self.client.get(&url).send().await else {
            warn!("Citoid request failed, omitting metadata");
            return None;
        };
        let status = response.status();
        if !status.is_success() {
            warn!(status = status.as_u16(), "Citoid declined metadata request");
            return None;
        }
        let Ok(body) = read_bounded(response, AUTH_BODY_BYTES).await else {
            warn!("Citoid response read failed, omitting metadata");
            return None;
        };
        let metadata = sp42_core::parse_citoid_response(&body);
        if metadata.is_none() {
            warn!("Citoid returned no usable metadata");
        }
        metadata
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
        .map_err(|_| ActionError::Execution {
            message: "latest-revision lookup transport failed".into(),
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

const WIKIMEDIA_API_RETRY_ATTEMPTS: usize = 3;
const WIKIMEDIA_API_RETRY_DELAY_MS: u64 = 150;
/// Authenticated action API reads. Implementations own transport and retry policy.
pub(crate) trait WikiQuery {
    async fn query_bytes(
        &self,
        access_token: &str,
        config: &WikiConfig,
        query: &[(&str, &str)],
        label: &str,
    ) -> Result<Vec<u8>, String>;
}

/// Bind denial handling to the same login and wiki as the requested artifacts.
pub(crate) struct ScopedQuery<'a> {
    client: &'a reqwest::Client,
    on_denial: Box<dyn Fn() + Send + Sync>,
}

impl<'a> ScopedQuery<'a> {
    pub(crate) fn new(
        client: &'a reqwest::Client,
        on_denial: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            client,
            on_denial: Box::new(on_denial),
        }
    }
}

#[cfg(test)]
impl WikiQuery for reqwest::Client {
    async fn query_bytes(
        &self,
        access_token: &str,
        config: &WikiConfig,
        query: &[(&str, &str)],
        label: &str,
    ) -> Result<Vec<u8>, String> {
        ScopedQuery::new(self, || {})
            .query_bytes(access_token, config, query, label)
            .await
    }
}

impl WikiQuery for ScopedQuery<'_> {
    async fn query_bytes(
        &self,
        access_token: &str,
        config: &WikiConfig,
        query: &[(&str, &str)],
        label: &str,
    ) -> Result<Vec<u8>, String> {
        let mut last_error = None;

        // serial-io: Retry only failed reads after backoff and stop at first success.
        for attempt in 1..=WIKIMEDIA_API_RETRY_ATTEMPTS {
            let response = self
                .client
                .get(config.api_url.clone())
                .bearer_auth(access_token)
                .query(query)
                .send()
                .await;

            match response {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        let unreadable = || {
                            format!(
                                "{label} body failed after HTTP {} on attempt {attempt}/{WIKIMEDIA_API_RETRY_ATTEMPTS}",
                                status.as_u16()
                            )
                        };
                        let body = read_bounded(response, DOCUMENT_BODY_BYTES)
                            .await
                            .map_err(|_| unreadable())?;
                        return observe_wiki_body(body, self.on_denial.as_ref())
                            .await
                            .map_err(|_| unreadable());
                    }
                    if denied_status(status) {
                        (self.on_denial)();
                    }

                    let retryable = matches!(
                        status,
                        StatusCode::TOO_MANY_REQUESTS
                            | StatusCode::BAD_GATEWAY
                            | StatusCode::SERVICE_UNAVAILABLE
                            | StatusCode::GATEWAY_TIMEOUT
                    );
                    let message = format!(
                        "{label} failed with HTTP {} on attempt {attempt}/{WIKIMEDIA_API_RETRY_ATTEMPTS}",
                        status.as_u16()
                    );
                    if retryable && attempt < WIKIMEDIA_API_RETRY_ATTEMPTS {
                        warn!(
                            label,
                            attempt,
                            status = status.as_u16(),
                            "retrying wikimedia api request"
                        );
                        tokio::time::sleep(Duration::from_millis(WIKIMEDIA_API_RETRY_DELAY_MS))
                            .await;
                        last_error = Some(message);
                        continue;
                    }
                    return Err(message);
                }
                Err(error) => {
                    let reason = if error.is_timeout() {
                        "timeout"
                    } else if error.is_connect() {
                        "connection"
                    } else {
                        "request"
                    };
                    let message = format!(
                        "{label} transport failed on attempt {attempt}/{WIKIMEDIA_API_RETRY_ATTEMPTS}: {reason}"
                    );
                    if attempt < WIKIMEDIA_API_RETRY_ATTEMPTS {
                        warn!(
                            label,
                            attempt, reason, "retrying wikimedia api transport failure"
                        );
                        tokio::time::sleep(Duration::from_millis(WIKIMEDIA_API_RETRY_DELAY_MS))
                            .await;
                        last_error = Some(message);
                        continue;
                    }
                    return Err(message);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| format!("{label} failed without a response")))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;

    use super::{Citoid, CitoidLookup, ScopedQuery, WikiQuery};

    #[tokio::test]
    async fn scoped_reads_observe_http_and_api_denials_without_rewriting_receipts() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let denied = r#"{"error":{"code":"readapidenied"}}"#;
        let transient = r#"{"error":{"code":"maxlag"}}"#;
        let app = Router::new()
            .route("/expired", get(|| async { StatusCode::UNAUTHORIZED }))
            .route("/refused", get(|| async { StatusCode::FORBIDDEN }))
            .route("/denied", get(move || async move { denied }))
            .route("/retry", get(move || async move { transient }));
        let _server = crate::tests::MockServer::start(listener, app);
        let client = crate::runtime_adapters::build_http_client().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let query = ScopedQuery::new(&client, move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let mut config = sp42_wiki::WikiRegistry::embedded_default()
            .unwrap()
            .default_config();
        for (path, status) in [("expired", 401), ("refused", 403)] {
            config.api_url = format!("{base}/{path}").parse().unwrap();
            let error = query
                .query_bytes("fixture", &config, &[], "lookup")
                .await
                .unwrap_err();
            assert_eq!(
                error,
                format!("lookup failed with HTTP {status} on attempt 1/3")
            );
            assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        }
        for (path, body, expected) in [("denied", denied, 1), ("retry", transient, 0)] {
            config.api_url = format!("{base}/{path}").parse().unwrap();
            let bytes = query
                .query_bytes("fixture", &config, &[], "lookup")
                .await
                .unwrap();
            assert_eq!(bytes, body.as_bytes());
            assert_eq!(calls.swap(0, Ordering::SeqCst), expected);
        }
    }

    #[tokio::test]
    async fn query_failures_hide_response_bodies_and_request_urls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let routes =
            Router::new().fallback(|| async { (StatusCode::FORBIDDEN, "private-response") });
        let server = tokio::spawn(async move { axum::serve(listener, routes).await });
        let client = crate::runtime_adapters::build_http_client().expect("pool");
        let mut config = sp42_wiki::WikiRegistry::embedded_default()
            .expect("registry")
            .default_config();
        config.api_url = format!("{base}/private-url").parse().expect("local URL");
        let error = client
            .query_bytes("fixture", &config, &[], "lookup")
            .await
            .expect_err("rejected");
        assert_eq!(error, "lookup failed with HTTP 403 on attempt 1/3");
        server.abort();
        assert!(server.await.expect_err("cancelled").is_cancelled());

        // Unsupported scheme produces a deterministic transport error without a network call.
        config.api_url = "file:///private-url".parse().expect("file URL");
        let error = client
            .query_bytes("fixture", &config, &[], "lookup")
            .await
            .expect_err("transport");
        assert!(error.starts_with("lookup transport failed on attempt 3/3"));
        assert!(!error.contains("private-url"));
    }

    #[tokio::test]
    async fn anonymous_lookup_and_authenticated_retries_share_only_the_pool() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let calls = Arc::new(AtomicUsize::new(0));
        let attempts = calls.clone();
        let routes = Router::new()
            .route(
                "/api",
                get(move |headers: HeaderMap| async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        != Some("Bearer fixture")
                    {
                        return (StatusCode::UNAUTHORIZED, "missing");
                    }
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::SERVICE_UNAVAILABLE, "try again")
                    } else {
                        (StatusCode::OK, "ready")
                    }
                }),
            )
            .fallback(|headers: HeaderMap| async move {
                if headers.contains_key("authorization") {
                    return (StatusCode::BAD_REQUEST, "");
                }
                (
                    StatusCode::OK,
                    include_str!("../../../fixtures/citoid/basic.json"),
                )
            });
        let server = tokio::spawn(async move { axum::serve(listener, routes).await });
        let client = crate::runtime_adapters::build_http_client().expect("pool");
        let mut config = sp42_wiki::WikiRegistry::embedded_default()
            .expect("registry")
            .default_config();
        config.api_url = format!("{base}/api").parse().expect("local URL");
        let body = ScopedQuery::new(&client, || panic!("503 should only retry"))
            .query_bytes("fixture", &config, &[("action", "query")], "test")
            .await;
        let object = Citoid::mock(&client, &base)
            .lookup("https://example.org/item")
            .await;
        server.abort();
        assert_eq!(body.expect("one retry"), b"ready");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(
            object.is_some(),
            "anonymous lookup must not forward the wiki credential"
        );
    }
}
