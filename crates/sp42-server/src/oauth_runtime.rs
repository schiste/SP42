use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header::HOST};
use sp42_core::{
    DevAuthBootstrapRequest, OAuthClientConfig, OAuthTokenResponse, routes::AUTH_CALLBACK_PATH,
};

use crate::http_errors::invalid_payload;
use crate::local_env::LocalOAuthConfig;
use crate::state::{AppState, PendingOAuthLogin};

#[derive(serde::Deserialize)]
pub(crate) struct OAuthProfileResponse {
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) grants: Vec<String>,
}

pub(crate) fn internal_error(message: &str) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": message })),
    )
}

pub(crate) fn sanitize_redirect_target(
    next: Option<&str>,
    allowed_origins: &[HeaderValue],
) -> String {
    let Some(target) = next.map(str::trim).filter(|value| !value.is_empty()) else {
        return "/".to_string();
    };
    // Same-origin relative path: allow `/path`, reject protocol-relative `//host`.
    if target.starts_with('/') && !target.starts_with("//") {
        return target.to_string();
    }
    // Split frontend/API deployments send an absolute frontend-origin URL so the
    // callback returns to the SPA instead of the API host — including the desktop
    // Tauri webview, whose origin may be a non-HTTP scheme such as
    // `tauri://localhost`. Honor it only when its origin is in the configured
    // allow list — otherwise this would be an open redirect. Codex review #90.
    if let Ok(url) = url::Url::parse(target)
        && origin_is_allowed(&url, allowed_origins)
    {
        return target.to_string();
    }
    "/".to_string()
}

/// Whether `url`'s origin matches one of the server's configured allowed origins
/// (the same list used for CORS), via the shared origin primitive so HTTP(S) and
/// configured app schemes (e.g. `tauri://localhost`) match consistently.
fn origin_is_allowed(url: &url::Url, allowed_origins: &[HeaderValue]) -> bool {
    let Some(candidate) = sp42_core::origin_of_url(url) else {
        return false;
    };
    allowed_origins.iter().any(|origin| {
        origin
            .to_str()
            .ok()
            .and_then(sp42_core::origin_of)
            .is_some_and(|allowed| allowed == candidate)
    })
}

pub(crate) fn redirect_with_status(target: &str, key: &str, value: &str) -> String {
    let separator = if target.contains('?') { '&' } else { '?' };
    format!(
        "{target}{separator}{key}={}",
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
    )
}

pub(crate) fn public_base_url(
    headers: &HeaderMap,
    configured: Option<&str>,
) -> Result<String, String> {
    if let Some(base_url) = configured {
        return Ok(base_url.trim_end_matches('/').to_owned());
    }

    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "host header is required to build oauth redirect URI".to_string())?;
    if !is_local_host(host) {
        return Err(
            "non-local oauth redirects require SP42_PUBLIC_BASE_URL instead of trusting Host"
                .to_string(),
        );
    }
    let mut forwarded = headers.get_all("x-forwarded-proto").iter();
    let scheme = match (forwarded.next(), forwarded.next()) {
        (None, _) => "http",
        (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"http") => "http",
        (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"https") => "https",
        _ => return Err("invalid forwarded protocol for oauth redirect URI".to_string()),
    };
    Ok(format!("{scheme}://{host}"))
}

fn is_local_host(host: &str) -> bool {
    ["localhost", "127.0.0.1", "[::1]"]
        .into_iter()
        .any(|local| {
            host == local
                || host
                    .strip_prefix(local)
                    .and_then(|suffix| suffix.strip_prefix(':'))
                    .is_some_and(|port| {
                        port.bytes().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok()
                    })
        })
}

pub(crate) fn oauth_client_config_for_request(
    state: &AppState,
    callback_base: &str,
    wiki_id: &str,
) -> Result<OAuthClientConfig, (StatusCode, Json<serde_json::Value>)> {
    let config =
        crate::resolved_wiki_config(state, wiki_id).map_err(|message| invalid_payload(&message))?;
    let client_id = state
        .local_oauth
        .client_id()
        .ok_or_else(|| invalid_payload("oauth client id is missing"))?
        .to_string();
    let redirect_uri = reqwest::Url::parse(&format!("{callback_base}{AUTH_CALLBACK_PATH}"))
        .map_err(|error| invalid_payload(&format!("oauth redirect URI was invalid: {error}")))?;

    Ok(OAuthClientConfig {
        client_id,
        authorize_url: config.oauth_authorize_url,
        token_url: config.oauth_token_url,
        redirect_uri,
        // Request the full action grants so OAuth-logged-in users can pass the
        // capability gates for editing/patrol/rollback, not just read (the
        // capability derivation needs editpage + rollback). Codex review #90.
        scopes: ["basic", "editpage", "patrol", "rollback"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    })
}

pub(crate) fn oauth_client_config_from_pending(
    state: &AppState,
    pending: &PendingOAuthLogin,
) -> Result<OAuthClientConfig, (StatusCode, Json<serde_json::Value>)> {
    let config = crate::resolved_wiki_config(state, &pending.wiki_id)
        .map_err(|message| invalid_payload(&message))?;
    let client_id = state
        .local_oauth
        .client_id()
        .ok_or_else(|| invalid_payload("oauth client id is missing"))?
        .to_string();
    let redirect_uri = reqwest::Url::parse(&pending.redirect_uri)
        .map_err(|error| invalid_payload(&format!("pending redirect URI was invalid: {error}")))?;

    Ok(OAuthClientConfig {
        client_id,
        authorize_url: config.oauth_authorize_url,
        token_url: config.oauth_token_url,
        redirect_uri,
        // Request the full action grants so OAuth-logged-in users can pass the
        // capability gates for editing/patrol/rollback, not just read (the
        // capability derivation needs editpage + rollback). Codex review #90.
        scopes: ["basic", "editpage", "patrol", "rollback"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    })
}

pub(crate) async fn exchange_authorization_code(
    client: &reqwest::Client,
    local_oauth: &LocalOAuthConfig,
    oauth_config: &OAuthClientConfig,
    code: &str,
    verifier: &str,
) -> Result<OAuthTokenResponse, String> {
    let client_secret = local_oauth
        .client_secret()
        .ok_or_else(|| "oauth client secret is missing".to_string())?;
    let request = client.post(oauth_config.token_url.clone()).form(&[
        ("grant_type", "authorization_code"),
        ("client_id", oauth_config.client_id.as_str()),
        ("client_secret", client_secret),
        ("redirect_uri", oauth_config.redirect_uri.as_ref()),
        ("code", code),
        ("code_verifier", verifier),
    ]);
    auth_json(request, "oauth token exchange").await
}

pub(crate) async fn fetch_oauth_profile(
    client: &reqwest::Client,
    access_token: &str,
    profile_url: &str,
) -> Result<OAuthProfileResponse, String> {
    auth_json(
        client.get(profile_url).bearer_auth(access_token),
        "oauth profile fetch",
    )
    .await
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

pub(crate) fn validate_bootstrap_payload(
    payload: &DevAuthBootstrapRequest,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if !payload.username.trim().is_empty() {
        return Err(invalid_payload(
            "username is derived from the local Wikimedia token; leave it blank",
        ));
    }
    if !payload.scopes.is_empty() {
        return Err(invalid_payload(
            "scopes are derived from the local Wikimedia token capabilities; leave them empty",
        ));
    }
    if payload.expires_at_ms.is_some() {
        return Err(invalid_payload(
            "expires_at_ms is derived server-side for the local token path; omit it",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HeaderMap, HeaderValue, public_base_url, sanitize_redirect_target};

    #[test]
    fn configured_base_wins_and_local_scheme_is_constrained() {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("localhost:8788"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            public_base_url(&headers, None).expect("local"),
            "https://localhost:8788"
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("ftp"));
        assert!(public_base_url(&headers, None).is_err());
        assert_eq!(
            public_base_url(&headers, Some("https://example.org/app")).expect("configured"),
            "https://example.org/app"
        );
        headers.remove("x-forwarded-proto");
        headers.insert(
            "host",
            HeaderValue::from_static("localhost:123@other.example"),
        );
        assert!(public_base_url(&headers, None).is_err());
        headers.insert("host", HeaderValue::from_static("[::1]:8788"));
        assert_eq!(
            public_base_url(&headers, None).expect("IPv6"),
            "http://[::1]:8788"
        );
    }

    fn origins() -> Vec<HeaderValue> {
        vec![HeaderValue::from_static("https://app.example.org")]
    }

    #[test]
    fn keeps_same_origin_relative_paths() {
        assert_eq!(
            sanitize_redirect_target(Some("/?wiki=dewiki#view=patrol"), &origins()),
            "/?wiki=dewiki#view=patrol"
        );
    }

    #[test]
    fn rejects_protocol_relative_and_missing_targets() {
        assert_eq!(
            sanitize_redirect_target(Some("//evil.example"), &origins()),
            "/"
        );
        assert_eq!(sanitize_redirect_target(Some("   "), &origins()), "/");
        assert_eq!(sanitize_redirect_target(None, &origins()), "/");
    }

    #[test]
    fn honors_absolute_url_on_allowed_frontend_origin() {
        assert_eq!(
            sanitize_redirect_target(Some("https://app.example.org/?wiki=dewiki"), &origins()),
            "https://app.example.org/?wiki=dewiki"
        );
    }

    #[test]
    fn rejects_absolute_url_off_allowed_origin() {
        // open-redirect guard: an origin not in the allow list falls back to "/"
        assert_eq!(
            sanitize_redirect_target(Some("https://evil.example/steal"), &origins()),
            "/"
        );
        // authority-less / dangerous schemes are rejected too
        assert_eq!(
            sanitize_redirect_target(Some("javascript:alert(1)"), &origins()),
            "/"
        );
    }

    #[test]
    fn honors_configured_non_http_app_origin() {
        // desktop Tauri webview: its `tauri://localhost` origin is a configured
        // allowed origin, so the callback must return there. Codex review #90.
        let allowed = vec![HeaderValue::from_static("tauri://localhost")];
        assert_eq!(
            sanitize_redirect_target(Some("tauri://localhost/?wiki=dewiki"), &allowed),
            "tauri://localhost/?wiki=dewiki"
        );
        // but a non-listed custom scheme is still rejected
        assert_eq!(
            sanitize_redirect_target(Some("tauri://localhost/x"), &origins()),
            "/"
        );
    }
}
