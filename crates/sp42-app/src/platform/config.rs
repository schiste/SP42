use sp42_core::OAuthClientConfig;
use url::Url;

const FALLBACK_DEFAULT_WIKI_ID: &str = "frwiki";

#[must_use]
pub fn api_url(path: &str) -> String {
    join_base_and_path(&configured_api_base_url(), path)
}

#[must_use]
pub fn configured_default_wiki_id() -> String {
    runtime_default_wiki_id()
        .or_else(build_default_wiki_id)
        .unwrap_or_else(|| FALLBACK_DEFAULT_WIKI_ID.to_string())
}

/// The wiki the workspace is pointed at: a `?wiki=<dbname>` URL override (set by
/// the wiki picker) when present, otherwise the configured default. Lets SP42
/// target any Wikimedia project the server can resolve (ADR-0014).
#[must_use]
pub fn selected_wiki_id() -> String {
    wiki_override_from_query().unwrap_or_else(configured_default_wiki_id)
}

/// Point the workspace at `wiki_id` by setting the `?wiki=` override and
/// reloading (the patrol surface binds its wiki at construction).
#[cfg(target_arch = "wasm32")]
pub fn request_wiki_switch(wiki_id: &str) {
    if let Err(message) = try_request_wiki_switch(wiki_id) {
        super::console::warn(message);
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn try_request_wiki_switch(wiki_id: &str) -> Result<(), &'static str> {
    let trimmed = wiki_id.trim();
    if trimmed.is_empty() {
        return Err("Enter a wiki ID before switching.");
    }
    let location = web_sys::window()
        .ok_or("Switching wikis needs a browser window.")?
        .location();
    let encoded = String::from(js_sys::encode_uri_component(trimmed));
    let hash = location
        .hash()
        .map_err(|_| "Could not read the current view. Try reloading.")?;
    location
        .set_href(&format!("/?wiki={encoded}{hash}"))
        .map_err(|_| "Could not switch wikis. Try again.")
}

#[cfg(target_arch = "wasm32")]
fn wiki_override_from_query() -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    query_param(&search, "wiki")
}

fn query_param(search: &str, key: &str) -> Option<String> {
    let search = search.strip_prefix('?').unwrap_or(search);
    for pair in search.split('&') {
        let mut parts = pair.splitn(2, '=');
        if parts.next() == Some(key) {
            return non_empty_string(parts.next().unwrap_or(""));
        }
    }
    None
}

/// Whether the server is running in `local` deployment mode (from runtime
/// config). The local-setup window and dev-token control only make sense — and
/// the server only permits the corresponding `/dev/auth/*` routes — in local
/// mode. Fails closed: an unknown/absent `deploymentMode` (e.g. a split or static
/// frontend that doesn't load `/runtime-config.js` from the API origin) is
/// treated as NON-local, so the gate never shows controls a vps/desktop server
/// would reject. Only an explicit `local` enables them. Codex review #90.
#[must_use]
pub fn is_local_deployment() -> bool {
    deployment_mode().as_deref() == Some("local")
}

#[cfg(target_arch = "wasm32")]
fn deployment_mode() -> Option<String> {
    runtime_config_string("deploymentMode")
}

/// Whether the API is served from a different origin than the frontend shell
/// (e.g. `apiBaseUrl` / `SP42_API_BASE_URL` points at another host). In that
/// case the OAuth callback runs on the API origin, so the login `next` must
/// carry an absolute frontend-origin URL to return the user to the SPA rather
/// than the backend. ADR-0014 / Codex review #90.
#[must_use]
pub fn is_split_origin_deployment() -> bool {
    let base = configured_api_base_url();
    if base.is_empty() {
        return false;
    }
    // Same origin when the configured API base resolves to the current frontend
    // origin; a different (cross-origin) base means a split deployment. Compare
    // parsed scheme://host[:port] origins — a prefix check would misclassify
    // e.g. :4173 vs :41730 or app.example.org vs app.example.org.evil. Codex #90.
    match frontend_origin() {
        // Shared origin primitive (`sp42_core::origins_match`) — never a string
        // prefix check. ADR-0013 / Codex review #90.
        Some(origin) => !sp42_core::origins_match(&base, &origin),
        // Frontend origin unknown: treat as split so `next` carries an absolute
        // origin; the server still validates it against its allow list.
        None => true,
    }
}

/// The current frontend shell origin (`scheme://host[:port]`), if available.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn frontend_origin() -> Option<String> {
    web_sys::window()?
        .location()
        .origin()
        .ok()
        .and_then(|origin| non_empty_string(&origin))
}

#[must_use]
pub fn configured_api_base_url() -> String {
    runtime_api_base_url()
        .or_else(build_api_base_url)
        .map(|value| normalize_base_url(&value))
        .unwrap_or_default()
}

#[must_use]
pub fn join_base_and_path(base_url: &str, path: &str) -> String {
    let normalized_base = normalize_base_url(base_url);
    let normalized_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };

    if normalized_base.is_empty() {
        normalized_path
    } else {
        format!("{normalized_base}{normalized_path}")
    }
}

#[must_use]
pub fn normalize_base_url(value: &str) -> String {
    value.trim().trim_end_matches('/').to_string()
}

// The preview only needs public OAuth metadata. The server owns the
// client secret and the token exchange.
pub(super) fn oauth_preview_config() -> Result<OAuthClientConfig, &'static str> {
    let client_id =
        option_env!("SP42_WIKIMEDIA_CLIENT_APPLICATION_KEY").unwrap_or("local-dev-client-id");
    let callback = option_env!("SP42_WIKIMEDIA_OAUTH_CALLBACK_URL")
        .unwrap_or("http://localhost:4173/oauth/callback");
    parse_oauth_preview_config(client_id, callback)
}

fn parse_oauth_preview_config(
    client_id: &str,
    callback: &str,
) -> Result<OAuthClientConfig, &'static str> {
    let invalid_callback =
        "Configure an HTTP or HTTPS callback URL without credentials or a fragment.";
    let redirect_uri = Url::parse(callback).map_err(|_| invalid_callback)?;
    if !matches!(redirect_uri.scheme(), "http" | "https")
        || !redirect_uri.username().is_empty()
        || redirect_uri.password().is_some()
        || redirect_uri.fragment().is_some()
    {
        return Err(invalid_callback);
    }
    Ok(OAuthClientConfig {
        client_id: client_id.to_string(),
        authorize_url: Url::parse("https://meta.wikimedia.org/w/rest.php/oauth2/authorize")
            .map_err(|_| "Invalid Wikimedia authorization URL.")?,
        token_url: Url::parse("https://meta.wikimedia.org/w/rest.php/oauth2/access_token")
            .map_err(|_| "Invalid Wikimedia token URL.")?,
        redirect_uri,
        scopes: vec![
            "basic".to_string(),
            "editpage".to_string(),
            "patrol".to_string(),
            "rollback".to_string(),
        ],
    })
}

fn build_api_base_url() -> Option<String> {
    option_env!("SP42_API_BASE_URL").and_then(non_empty_string)
}

fn build_default_wiki_id() -> Option<String> {
    option_env!("SP42_DEFAULT_WIKI_ID").and_then(non_empty_string)
}

fn non_empty_string(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(target_arch = "wasm32")]
fn runtime_api_base_url() -> Option<String> {
    runtime_api_base_url_from_window().or_else(runtime_api_base_url_from_meta)
}

#[cfg(target_arch = "wasm32")]
fn runtime_default_wiki_id() -> Option<String> {
    runtime_config_string("defaultWikiId").or_else(|| runtime_meta_content("sp42-default-wiki-id"))
}

#[cfg(target_arch = "wasm32")]
fn runtime_api_base_url_from_window() -> Option<String> {
    runtime_config_string("apiBaseUrl")
}

#[cfg(target_arch = "wasm32")]
fn runtime_config_string(field: &str) -> Option<String> {
    use wasm_bindgen::JsValue;

    let window = web_sys::window()?;
    let config =
        js_sys::Reflect::get(&window, &JsValue::from_str("__SP42_RUNTIME_CONFIG__")).ok()?;
    if config.is_undefined() || config.is_null() {
        return None;
    }

    js_sys::Reflect::get(&config, &JsValue::from_str(field))
        .ok()
        .and_then(|value| value.as_string())
        .and_then(|value| non_empty_string(&value))
}

#[cfg(target_arch = "wasm32")]
fn runtime_api_base_url_from_meta() -> Option<String> {
    runtime_meta_content("sp42-api-base-url")
}

#[cfg(target_arch = "wasm32")]
fn runtime_meta_content(name: &str) -> Option<String> {
    let document = web_sys::window()?.document()?;
    let selector = format!("meta[name=\"{name}\"]");
    let element = document.query_selector(&selector).ok()??;
    element
        .get_attribute("content")
        .and_then(|value| non_empty_string(&value))
}

#[cfg(test)]
mod tests {
    use super::{configured_default_wiki_id, join_base_and_path, normalize_base_url};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn preview_rejects_invalid_callbacks_without_echoing_input() {
        for callback in [
            "invalid-canary",
            "file:///canary",
            "https://user:canary@example.org/callback",
            "https://example.org/callback#canary",
        ] {
            let Err(message) = super::parse_oauth_preview_config("public-id", callback) else {
                panic!("unsafe callback accepted");
            };
            assert!(!message.contains("canary"));
        }
        let callback = "https://example.org/oauth/callback";
        let config = super::parse_oauth_preview_config("public-id", callback).unwrap();
        assert_eq!(config.redirect_uri.as_str(), callback);
    }

    // origin parsing/comparison is now tested in sp42_platform::origin.

    #[wasm_bindgen_test]
    fn joins_same_origin_paths() {
        assert_eq!(
            join_base_and_path("", "/operator/live/frwiki"),
            "/operator/live/frwiki"
        );
        assert_eq!(
            join_base_and_path("", "operator/live/frwiki"),
            "/operator/live/frwiki"
        );
    }

    #[wasm_bindgen_test]
    fn joins_absolute_base_url_without_double_slashes() {
        assert_eq!(
            join_base_and_path("https://sp42.example.org/", "/debug/runtime"),
            "https://sp42.example.org/debug/runtime"
        );
    }

    #[wasm_bindgen_test]
    fn normalizes_base_url() {
        assert_eq!(
            normalize_base_url(" https://sp42.example.org/// "),
            "https://sp42.example.org"
        );
    }

    #[wasm_bindgen_test]
    fn defaults_to_frwiki_when_no_runtime_or_build_value_is_available() {
        assert_eq!(configured_default_wiki_id(), "frwiki");
    }
}
