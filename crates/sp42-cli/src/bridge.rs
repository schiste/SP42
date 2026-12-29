//! Credentials belong to the origin that issued them. Public proposal reads
//! deliberately use a separate, unauthenticated client.
use reqwest::{
    Client, RequestBuilder, StatusCode,
    header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE},
};
use sp42_core::{
    DevAuthBootstrapRequest, DevAuthSessionStatus, build_dev_auth_bootstrap_request,
    parse_dev_auth_status, routes::CSRF_HEADER_NAME,
};

pub(super) struct BridgeSession {
    client: Client,
    base_url: String,
    cookie: HeaderValue,
    csrf: HeaderValue,
    pub(super) status: DevAuthSessionStatus,
}

impl BridgeSession {
    pub(super) fn post(&self, path: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base_url))
            .header(COOKIE, self.cookie.clone())
            .header(CSRF_HEADER_NAME, self.csrf.clone())
    }
}

pub(super) async fn bootstrap_bridge_session(base_url: &str) -> Result<BridgeSession, String> {
    let client = Client::builder()
        .user_agent(sp42_core::branding::USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("bridge client failed to build: {}", error.without_url()))?;
    let request = build_dev_auth_bootstrap_request(base_url, &DevAuthBootstrapRequest::default())
        .map_err(|error| error.to_string())?;
    let mut builder = client.post(request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .body(request.body)
        .send()
        .await
        .map_err(|error| format!("bridge request failed: {}", error.without_url()))?;
    let cookie = session_cookie(response.status(), response.headers())?;
    let bytes = sp42_fetch::read_bounded(response, sp42_fetch::AUTH_BODY_BYTES)
        .await
        .map_err(|error| format!("bridge response body could not be read: {error}"))?;
    session(client, base_url, cookie, &bytes)
}

/// Keep error responses small even when a bridge returns an HTML error page.
/// Never include a URL, request body or a serde error containing a private value.
pub(super) async fn decode<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, &'static str> {
    let limit = if response.status().is_success() {
        sp42_fetch::DOCUMENT_BODY_BYTES
    } else {
        sp42_fetch::AUTH_BODY_BYTES
    };
    let bytes = sp42_fetch::read_bounded(response, limit)
        .await
        .map_err(|_| "unreadable or oversized response")?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid response body")
}

fn session_cookie(status: StatusCode, headers: &HeaderMap) -> Result<HeaderValue, String> {
    if !status.is_success() {
        return Err(format!("bridge bootstrap failed: HTTP {status}"));
    }
    let cookie = headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next())
        .map(str::trim)
        .find(|pair| {
            pair.strip_prefix("sp42_dev_session=")
                .is_some_and(|id| !id.trim().is_empty())
        })
        .ok_or("bridge bootstrap did not set a session cookie")?;
    sensitive_header(cookie)
}

fn sensitive_header(value: &str) -> Result<HeaderValue, String> {
    let mut header = HeaderValue::from_str(value).map_err(|_| "invalid bridge credential")?;
    header.set_sensitive(true);
    Ok(header)
}

fn session(
    client: Client,
    base_url: &str,
    cookie: HeaderValue,
    body: &[u8],
) -> Result<BridgeSession, String> {
    let mut status = parse_dev_auth_status(body).map_err(|error| error.to_string())?;
    if !status.authenticated {
        return Err("bridge bootstrap did not produce an authenticated session".into());
    }
    let csrf = status
        .csrf_token
        .take()
        .filter(|value| !value.trim().is_empty())
        .ok_or("bridge bootstrap did not return a CSRF token")?;
    Ok(BridgeSession {
        client,
        base_url: base_url.trim_end_matches('/').to_owned(),
        cookie,
        csrf: sensitive_header(&csrf)?,
        status,
    })
}

#[cfg(test)]
mod tests;
