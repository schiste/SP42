use std::collections::HashMap;
use std::io;
use std::time::Duration;

use async_trait::async_trait;
use rand::Rng as _;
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
        return Err(format!("{stage} returned HTTP {status}"));
    }
    let body = response
        .text()
        .await
        .map_err(|_| format!("{stage}: unreadable response (HTTP {status})"))?;
    serde_json::from_str(&body).map_err(|_| format!("{stage}: invalid response (HTTP {status})"))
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
}

impl BearerHttpClient {
    pub(crate) fn new(client: reqwest::Client, access_token: String) -> Self {
        Self {
            client,
            access_token,
        }
    }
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
        let mut headers = HashMap::new();
        for (key, value) in response.headers() {
            if let Ok(value) = value.to_str() {
                headers.insert(key.to_string(), value.to_string());
            }
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| HttpClientError::InvalidResponse {
                message: format!("unreadable wiki response (HTTP {status})"),
            })?;

        Ok(HttpResponse {
            status,
            headers: headers.into_iter().collect(),
            body: body.to_vec(),
        })
    }
}
