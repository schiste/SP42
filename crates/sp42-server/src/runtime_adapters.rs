use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rand::Rng as _;
use sp42_fetch::{AUTH_BODY_BYTES, DOCUMENT_BODY_BYTES, read_bounded};
use sp42_types::{HttpClient, HttpClientError, HttpMethod, HttpRequest, HttpResponse};
use tracing_subscriber::EnvFilter;

pub(crate) struct ServerRng;

impl sp42_types::Rng for ServerRng {
    fn next_u64(&mut self) -> u64 {
        rand::rng().random()
    }
}

pub(crate) fn build_http_client() -> io::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent(sp42_core::branding::USER_AGENT)
        // Use default redirect policy (limited to 10 redirects) for general-purpose clients
        // (e.g., wiki API calls). Untrusted source fetches go through `sp42_fetch`, which
        // attaches the SSRF resolver guard + caps (ADR-0015).
        .build()
        .map_err(|error| io::Error::other(format!("failed to build reqwest client: {error}")))
}

/// Errors cross the HTTP and logging boundaries. Neither a request URL, a
/// provider response nor serde's diagnostic text is safe to include there.
pub(crate) async fn auth_json<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
    stage: &'static str,
) -> Result<T, String> {
    auth_json_scoped(request, stage, &|| {}).await
}

pub(crate) async fn auth_json_scoped<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
    stage: &'static str,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<T, String> {
    let response = request.send().await.map_err(|error| {
        let reason = if error.is_timeout() {
            "timed out"
        } else if error.is_connect() {
            "connection failed"
        } else {
            "request failed"
        };
        format!("{stage}: {reason}")
    })?;
    let status = response.status();
    if !status.is_success() {
        if denied_status(status) {
            on_denial();
        }
        return Err(format!("{stage} returned HTTP {status}"));
    }
    let body = read_bounded(response, AUTH_BODY_BYTES)
        .await
        .map_err(|_| format!("{stage}: unreadable response (HTTP {status})"))?;
    if revoked_grant(&body) {
        on_denial();
    }
    serde_json::from_slice(&body).map_err(|_| format!("{stage}: invalid response (HTTP {status})"))
}

pub(crate) fn init_tracing() -> io::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("sp42_server=info,sp42_core=warn"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_ansi(false)
        .try_init()
        .map_err(io::Error::other)
}

#[derive(Clone)]
pub(crate) struct BearerHttpClient {
    client: reqwest::Client,
    access_token: String,
    on_denial: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl BearerHttpClient {
    pub(crate) fn new(client: reqwest::Client, access_token: String) -> Self {
        Self {
            client,
            access_token,
            on_denial: None,
        }
    }

    /// Observe typed denials before the storage and action adapters turn
    /// upstream errors into their different public response shapes.
    pub(crate) fn on_denial(mut self, callback: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_denial = Some(Arc::new(callback));
        self
    }
}

pub(crate) fn denied_status(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
    )
}

fn revoked_grant(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Receipt {
        error: ApiError,
    }
    #[derive(serde::Deserialize)]
    struct ApiError {
        code: String,
    }

    // Skip a second JSON parse for ordinary documents. An ASCII error key
    // could also contain Unicode escapes, so let serde check those as well.
    if let Ok(text) = std::str::from_utf8(body)
        && !text.contains(r#""error""#)
        && !text.contains(r"\u00")
    {
        return false;
    }

    // Only the API error code is authoritative. A page may mention these
    // words in its content or in a warning without revoking any grants.
    serde_json::from_slice::<Receipt>(body).is_ok_and(|receipt| {
        matches!(
            receipt.error.code.as_str(),
            "permissiondenied"
                | "badaccess"
                | "badaccess-groups"
                | "readapidenied"
                | "writeapidenied"
                | "assertuserfailed"
                | "assertnameduserfailed"
                | "notloggedin"
                | "mustbeloggedin"
                | "blocked"
                | "autoblocked"
                | "globalblocked"
                | "mwoauth-invalid-authorization"
                | "mwoauth-insufficient-rights"
                | "patroldisabled"
                | "cantpatrol"
                | "cantrollback"
                | "noedit"
        )
    })
}

/// Return the original bytes so each consumer retains its own error contract.
/// Inspect large revision bodies on the same bounded pool as their decoders.
pub(crate) async fn observe_wiki_body(
    body: Vec<u8>,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<Vec<u8>, &'static str> {
    let large = body.len() > 64 * 1024;
    let inspect = move || {
        let denied = revoked_grant(&body);
        (body, denied)
    };
    let (body, denied) = if large {
        crate::cpu::run(inspect).await?
    } else {
        inspect()
    };
    if denied {
        on_denial();
    }
    Ok(body)
}

#[async_trait]
impl HttpClient for BearerHttpClient {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpClientError> {
        let mut builder = match request.method {
            HttpMethod::Get => self.client.get(request.url),
            HttpMethod::Post => self.client.post(request.url),
            HttpMethod::Put => self.client.put(request.url),
            HttpMethod::Patch => self.client.patch(request.url),
            HttpMethod::Delete => self.client.delete(request.url),
        }
        .bearer_auth(&self.access_token);

        for (key, value) in request.headers {
            builder = builder.header(&key, &value);
        }

        let response = if request.body.is_empty() {
            builder.send().await
        } else {
            builder.body(request.body).send().await
        }
        .map_err(|error| HttpClientError::Transport {
            message: if error.is_timeout() {
                "wiki request timed out"
            } else if error.is_connect() {
                "wiki connection failed"
            } else {
                "wiki request failed"
            }
            .into(),
        })?;

        let status = response.status().as_u16();
        let denied = denied_status(response.status());
        if denied && let Some(callback) = &self.on_denial {
            // Even an unreadable denial retires the grant.
            callback();
        }
        let mut headers = BTreeMap::new();
        for (key, value) in response.headers() {
            if let Ok(value) = value.to_str() {
                headers.insert(key.to_string(), value.to_string());
            }
        }
        let unreadable = || HttpClientError::InvalidResponse {
            message: format!("unreadable wiki response (HTTP {status})"),
        };
        let mut body = read_bounded(response, DOCUMENT_BODY_BYTES)
            .await
            .map_err(|_| unreadable())?;

        if !denied && let Some(callback) = &self.on_denial {
            body = observe_wiki_body(body, callback.as_ref())
                .await
                .map_err(|_| unreadable())?;
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiki_reads::{Citoid, CitoidLookup, WikiQuery};
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::routing::{get, post};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn only_permission_errors_retire_cached_grants() {
        for code in [
            "permissiondenied",
            "blocked",
            "assertuserfailed",
            "writeapidenied",
        ] {
            let body = serde_json::json!({"error":{"code":code}});
            assert!(revoked_grant(body.to_string().as_bytes()));
        }
        for body in [
            r#"{"edit":{"result":"Success"}}"#,
            r#"{"error":{"code":"editconflict"}}"#,
            r#"{"warnings":{"code":"blocked"}}"#,
            r#"{"query":{"error":{"code":"blocked"}}}"#,
            "permissiondenied",
            r#"{"error":{"code":"maxlag"}}"#,
        ] {
            assert!(!revoked_grant(body.as_bytes()));
        }
        assert!(revoked_grant(br#"{"\u0065rror":{"code":"readapidenied"}}"#));
    }

    #[tokio::test]
    async fn large_body_observation_preserves_bytes_and_checks_the_whole_envelope() {
        let calls = AtomicUsize::new(0);
        let observe = || {
            calls.fetch_add(1, Ordering::SeqCst);
        };
        let mut bytes = vec![b' '; 96 * 1024];
        bytes.extend_from_slice(br#"{"error":{"code":"readapidenied"}}"#);
        let returned = observe_wiki_body(bytes.clone(), &observe).await.unwrap();
        assert_eq!(returned, bytes);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn denial_invalidates_only_the_originating_session_and_wiki() {
        use crate::state::{CachedCapabilityReport, SessionCache};
        use sp42_core::DevAuthCapabilityReport;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Router::new()
            .route(
                "/denied",
                post(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/revoked",
                post(|| async { r#"{"error":{"code":"permissiondenied"}}"# }),
            );
        let server = crate::tests::MockServer::start(listener, routes);
        let seed = |wiki: &str| DevAuthCapabilityReport {
            checked: true,
            wiki_id: wiki.into(),
            ..DevAuthCapabilityReport::default()
        };
        for path in ["denied", "revoked"] {
            let first = SessionCache::seeded(seed("enwiki"), 10);
            let sibling = SessionCache::seeded(seed("enwiki"), 10);
            first.insert(
                "frwiki".into(),
                CachedCapabilityReport {
                    fetched_at_ms: 10,
                    report: seed("frwiki"),
                },
            );
            let client = BearerHttpClient::new(build_http_client().unwrap(), "test".into())
                .on_denial(crate::session_runtime::revoke_grant(&first, "enwiki"));
            assert!(first.get("enwiki", 11).is_some());
            let response = client
                .execute(HttpRequest {
                    url: format!("{base}/{path}").parse().unwrap(),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                })
                .await
                .unwrap();
            assert_eq!(response.status, if path == "denied" { 403 } else { 200 });
            assert!(first.get("enwiki", 11).is_none());
            assert!(first.get("frwiki", 11).is_some());
            assert!(sibling.get("enwiki", 11).is_some());
        }
        drop(server);
    }

    #[tokio::test]
    async fn oversized_auth_and_metadata_are_rejected_without_provider_details() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Router::new().fallback(|| async {
            let metadata = include_str!("../../../fixtures/citoid/basic.json");
            format!(
                "{metadata}{}",
                " ".repeat(usize::try_from(AUTH_BODY_BYTES).unwrap())
            )
        });
        let _server = crate::tests::MockServer::start(listener, routes);
        let client = build_http_client().unwrap();
        let error =
            auth_json::<serde_json::Value>(client.get(format!("{base}/private")), "profile")
                .await
                .expect_err("oversized valid JSON");
        assert_eq!(error, "profile: unreadable response (HTTP 200 OK)");
        assert!(
            Citoid::mock(&client, &base)
                .lookup("https://example.org/item")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn oversized_wiki_receipts_are_rejected_once_even_after_post() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let attempts = Arc::new(AtomicUsize::new(0));
        let calls = attempts.clone();
        let oversized = move || {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                let pending = futures::stream::pending::<Result<Bytes, std::io::Error>>();
                (
                    [("content-length", (DOCUMENT_BODY_BYTES + 1).to_string())],
                    Body::from_stream(pending),
                )
            }
        };
        let routes = Router::new()
            .route("/read", get(oversized.clone()))
            .route("/write", post(oversized));
        let _server = crate::tests::MockServer::start(listener, routes);
        let client = build_http_client().unwrap();
        let mut config = sp42_wiki::WikiRegistry::embedded_default()
            .unwrap()
            .default_config();
        config.api_url = format!("{base}/read").parse().unwrap();
        let error = client
            .query_bytes("fixture", &config, &[], "lookup")
            .await
            .expect_err("oversize");
        assert_eq!(error, "lookup body failed after HTTP 200 on attempt 1/3");
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let write = BearerHttpClient::new(client, "private".into());
        let error = write
            .execute(HttpRequest {
                url: format!("{base}/write").parse().unwrap(),
                method: HttpMethod::Post,
                headers: BTreeMap::new(),
                body: b"mutation".to_vec(),
            })
            .await
            .expect_err("oversized receipt");
        assert_eq!(
            error,
            HttpClientError::InvalidResponse {
                message: "unreadable wiki response (HTTP 200)".into(),
            }
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }
}
