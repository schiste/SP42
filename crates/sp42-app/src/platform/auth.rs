use serde::Deserialize;
use sp42_core::{
    ActionExecutionHistoryReport, ActionExecutionStatusReport, DEV_AUTH_ACTION_HISTORY_PATH,
    DEV_AUTH_ACTION_STATUS_PATH, DEV_AUTH_BOOTSTRAP_SESSION_PATH, DEV_AUTH_SESSION_PATH,
    DevAuthBootstrapRequest, DevAuthSessionStatus, OAuthCallback, SessionActionExecutionRequest,
    SessionActionExecutionResponse, parse_action_execution_history, parse_action_execution_status,
    parse_callback_query, parse_dev_auth_status, prepare_oauth_launch, routes,
};
use sp42_types::Rng;

use super::config::{api_url, oauth_preview_config};
mod session_order;
pub(crate) use session_order::invalidate_session;
use session_order::{Probe, SessionChange};

#[cfg(target_arch = "wasm32")]
use super::{
    globals,
    http::{delete_bytes, get_bytes, post_json_bytes, session_bytes},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserAuthPreview {
    pub redirect_uri: String,
    pub authorization_url: Option<String>,
    pub dev_bridge_url: String,
    pub callback_preview: String,
    pub launch_state_preview: String,
    pub notes: Vec<String>,
}

#[must_use]
pub fn preview_browser_auth() -> BrowserAuthPreview {
    let mut preview = BrowserAuthPreview {
        redirect_uri: String::new(),
        authorization_url: None,
        dev_bridge_url: api_url(DEV_AUTH_BOOTSTRAP_SESSION_PATH),
        callback_preview: current_callback_preview(),
        launch_state_preview: "OAuth launch context unavailable.".to_string(),
        notes: build_notes(),
    };
    let config = match oauth_preview_config() {
        Ok(config) => config,
        Err(message) => {
            preview.notes.push(message.to_string());
            return preview;
        }
    };
    preview.redirect_uri = config.redirect_uri.to_string();
    match prepare_oauth_launch(&config, &mut PreviewRng::default()) {
        Ok(launch) => {
            preview.authorization_url = Some(launch.authorization_url.to_string());
            preview.launch_state_preview =
                format!("state=redacted, verifier_len={}", launch.verifier.len());
        }
        Err(_) => preview
            .notes
            .push("Could not prepare the OAuth preview.".to_string()),
    }
    preview
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DevAuthBootstrapStatus {
    pub bootstrap_ready: bool,
    pub oauth: sp42_core::LocalOAuthConfigStatus,
    pub session: DevAuthSessionStatus,
    pub source_path: Option<String>,
}

#[must_use]
pub fn preview_local_oauth_config_status() -> sp42_core::LocalOAuthConfigStatus {
    sp42_core::LocalOAuthConfigStatus::default()
}

#[must_use]
pub fn preview_dev_auth_session_status() -> DevAuthSessionStatus {
    DevAuthSessionStatus {
        authenticated: false,
        username: None,
        scopes: Vec::new(),
        expires_at_ms: None,
        token_present: false,
        bridge_mode: "browser-preview".to_string(),
        csrf_token: None,
        local_token_available: false,
    }
}

#[must_use]
pub fn preview_dev_auth_bootstrap_status() -> DevAuthBootstrapStatus {
    DevAuthBootstrapStatus {
        bootstrap_ready: false,
        oauth: preview_local_oauth_config_status(),
        session: preview_dev_auth_session_status(),
        source_path: None,
    }
}

fn build_notes() -> Vec<String> {
    let mut notes = vec![
        "Tokens must stay in memory only; no localStorage or persisted browser cache.".to_string(),
        "The localhost bridge installs a dev session from .env.wikimedia.local with an empty bootstrap payload; the server derives username, scopes, and expiry from the token and keeps the raw token server-side.".to_string(),
        "The browser client_id is used only to build OAuth URLs; the live token handoff stays on the localhost bridge.".to_string(),
    ];

    notes.insert(
        0,
        "The browser client_id is read from the build environment when available; otherwise a local-dev fallback is used for browser-side URL generation.".to_string(),
    );

    notes
}

/// Browser view of the real Wikimedia OAuth session (`GET /auth/session`,
/// server's `OAuthSessionView`). `FlagState` fields serialize as plain bools.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct AuthSession {
    pub authenticated: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub csrf_token: Option<String>,
    pub oauth_client_ready: bool,
    pub local_token_available: bool,
    #[serde(default = "default_login_path")]
    pub login_path: String,
    #[serde(default = "default_logout_path")]
    pub logout_path: String,
}

fn default_login_path() -> String {
    routes::AUTH_LOGIN_PATH.to_string()
}

fn default_logout_path() -> String {
    routes::AUTH_LOGOUT_PATH.to_string()
}

/// Fetch the current Wikimedia OAuth session and capture its CSRF token.
///
/// # Errors
///
/// Returns an error if the session changes during the lookup, the request fails,
/// or the server returns an invalid session.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_auth_session() -> Result<AuthSession, String> {
    let probe = Probe::start()?;
    let bytes = session_bytes(&api_url(routes::AUTH_SESSION_PATH)).await?;
    let session: AuthSession = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    probe.publish(if session.authenticated {
        session.csrf_token.as_deref()
    } else {
        None
    })?;
    Ok(session)
}

/// Begin the Wikimedia OAuth login by navigating the browser to the server's
/// `/auth/login` endpoint, which redirects to meta.wikimedia.org. `next` is the
/// in-app location to return to after the callback completes.
#[cfg(target_arch = "wasm32")]
pub fn begin_login(login_path: &str, next: &str) {
    if let Err(message) = try_begin_login(login_path, next) {
        super::console::warn(message);
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn try_begin_login(login_path: &str, next: &str) -> Result<(), &'static str> {
    let encoded = String::from(js_sys::encode_uri_component(next));
    let target = api_url(&format!("{login_path}?next={encoded}"));
    globals::browser_window()
        .ok_or("Login needs a browser window.")?
        .location()
        .set_href(&target)
        .map_err(|_| "Could not open Wikimedia login. Try again.")
}

/// Local-dev onboarding: write the entered Wikimedia credentials into
/// `.env.wikimedia.local` via the local-only server endpoint. Returns the file
/// name written. Empty fields are ignored server-side; takes effect on restart.
///
/// # Errors
///
/// Returns an error if the request fails or the server does not confirm the save
/// with a nonempty file name.
#[cfg(target_arch = "wasm32")]
pub async fn save_local_credentials(
    access_token: &str,
    client_application_key: &str,
    client_application_secret: &str,
) -> Result<String, String> {
    let body = serde_json::json!({
        "access_token": access_token,
        "client_application_key": client_application_key,
        "client_application_secret": client_application_secret,
    })
    .to_string();
    let bytes = post_json_bytes(
        &api_url(routes::DEV_AUTH_LOCAL_CREDENTIALS_PATH),
        body,
        "save local Wikimedia credentials",
    )
    .await?;
    parse_credential_save(&bytes)
}

fn parse_credential_save(bytes: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct CredentialSave {
        saved: bool,
        file_name: String,
    }

    let unconfirmed = "The server did not confirm that the credentials were saved.";
    let result: CredentialSave = serde_json::from_slice(bytes).map_err(|_| unconfirmed)?;
    if !result.saved || result.file_name.trim().is_empty() {
        return Err(unconfirmed.to_string());
    }
    Ok(result.file_name)
}

/// Log out of the Wikimedia OAuth session (CSRF-guarded) and drop the token.
///
/// # Errors
///
/// Returns an error if another session change is pending or the logout request fails.
#[cfg(target_arch = "wasm32")]
pub async fn logout() -> Result<(), String> {
    let change = SessionChange::begin()?;
    post_json_bytes(
        &api_url(routes::AUTH_LOGOUT_PATH),
        "{}".to_string(),
        "log out of the Wikimedia session",
    )
    .await?;
    change.commit(None);
    Ok(())
}

/// Read the developer bridge session status.
///
/// # Errors
///
/// Returns an error on a conflicting session change, a failed request or an
/// invalid bridge session response.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_dev_auth_session_status() -> Result<DevAuthSessionStatus, String> {
    let probe = Probe::start()?;
    let bytes = get_bytes(
        &api_url(DEV_AUTH_SESSION_PATH),
        "fetch dev auth session status",
    )
    .await?;
    let status = parse_dev_auth_status(&bytes).map_err(|error| error.to_string())?;
    probe.supplement(status.csrf_token.as_deref())?;
    Ok(status)
}

/// Read the bridge configuration and session available for local sign-in.
///
/// # Errors
///
/// Returns an error on a conflicting session change, a failed request or an
/// invalid bootstrap response.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_dev_auth_bootstrap_status() -> Result<DevAuthBootstrapStatus, String> {
    let probe = Probe::start()?;
    let bytes = get_bytes(
        &api_url(routes::DEV_AUTH_BOOTSTRAP_STATUS_PATH),
        "fetch dev auth bootstrap status",
    )
    .await?;
    let status = parse_bootstrap_status(&bytes)?;
    probe.supplement(status.session.csrf_token.as_deref())?;
    Ok(status)
}

/// Ask the bridge to use its configured local credentials and default scope.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn bootstrap_local_session() -> Result<DevAuthSessionStatus, String> {
    bootstrap_dev_auth_session(&DevAuthBootstrapRequest {
        username: String::new(),
        scopes: Vec::new(),
        expires_at_ms: None,
    })
    .await
}

/// Start a developer session with the supplied bridge settings.
///
/// # Errors
///
/// Returns an error if another session change is pending, the request cannot
/// be encoded or sent, or the bridge fails to return a valid session status.
#[cfg(target_arch = "wasm32")]
pub async fn bootstrap_dev_auth_session(
    request: &DevAuthBootstrapRequest,
) -> Result<DevAuthSessionStatus, String> {
    let change = SessionChange::begin()?;
    let body = serde_json::to_string(request).map_err(|error| error.to_string())?;
    let bytes = post_json_bytes(
        &api_url(DEV_AUTH_BOOTSTRAP_SESSION_PATH),
        body,
        "bootstrap dev auth session",
    )
    .await?;
    let status = parse_dev_auth_status(&bytes).map_err(|error| error.to_string())?;
    change.commit(status.csrf_token.as_deref());
    Ok(status)
}

/// Submit one action and return the bridge receipt.
///
/// # Errors
///
/// Returns an error if encoding, submitting or decoding the action fails. A
/// valid receipt can still describe a refused action.
#[cfg(target_arch = "wasm32")]
pub async fn execute_dev_auth_action(
    request: &SessionActionExecutionRequest,
) -> Result<SessionActionExecutionResponse, String> {
    let body = serde_json::to_string(request).map_err(|error| error.to_string())?;
    let bytes = post_json_bytes(
        &api_url(routes::DEV_ACTION_EXECUTE_PATH),
        body,
        "execute dev auth action",
    )
    .await?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

/// Read the bridge's current action execution status.
///
/// # Errors
///
/// Returns an error if the request fails or the status report cannot be parsed.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_dev_auth_action_status() -> Result<ActionExecutionStatusReport, String> {
    let bytes = get_bytes(
        &api_url(DEV_AUTH_ACTION_STATUS_PATH),
        "fetch dev auth action status",
    )
    .await?;
    parse_action_execution_status(&bytes).map_err(|error| error.to_string())
}

/// Request up to the specified number of recent actions, with a minimum limit of one.
///
/// # Errors
///
/// Returns an error if the request fails or the action history is malformed.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_dev_auth_action_history(
    limit: usize,
) -> Result<ActionExecutionHistoryReport, String> {
    let bytes = get_bytes(
        &api_url(&format!(
            "{DEV_AUTH_ACTION_HISTORY_PATH}?limit={}",
            limit.max(1)
        )),
        "fetch dev auth action history",
    )
    .await?;
    parse_action_execution_history(&bytes).map_err(|error| error.to_string())
}

/// Clear the developer session and return the updated session status.
///
/// # Errors
///
/// Returns an error if a session change is already pending, the clear request
/// fails or the returned session status is invalid.
#[cfg(target_arch = "wasm32")]
pub async fn clear_dev_auth_session() -> Result<DevAuthSessionStatus, String> {
    let change = SessionChange::begin()?;
    let bytes = delete_bytes(&api_url(DEV_AUTH_SESSION_PATH), "clear dev auth session").await?;
    let status = parse_dev_auth_status(&bytes).map_err(|error| error.to_string())?;
    change.commit(None);
    Ok(status)
}

#[cfg(target_arch = "wasm32")]
fn current_callback_preview() -> String {
    let Ok(Some(search)) = globals::browser_location_search() else {
        return "OAuth callback query not available yet.".to_string();
    };
    if search.is_empty() {
        return "OAuth callback query not present in the current URL.".to_string();
    }

    callback_preview(&search)
}

#[must_use]
pub fn callback_preview(search: &str) -> String {
    // All callback values, including provider error descriptions, are untrusted.
    match parse_callback_query(search) {
        Ok(OAuthCallback::AuthorizationCode { .. }) => "OAuth callback detected.",
        Ok(OAuthCallback::AuthorizationError { .. }) => "OAuth authorization failed.",
        Err(_) => "Invalid OAuth callback.",
    }
    .to_string()
}

#[must_use]
pub fn bootstrap_status_lines(status: &DevAuthBootstrapStatus) -> Vec<String> {
    vec![
        format!("bootstrap_ready={}", status.bootstrap_ready),
        format!("client_id_present={}", status.oauth.client_id_present),
        format!(
            "client_secret_present={}",
            status.oauth.client_secret_present
        ),
        format!("access_token_present={}", status.oauth.access_token_present),
        format!("authenticated={}", status.session.authenticated),
        format!(
            "local_token_available={}",
            status.session.local_token_available
        ),
        format!("bootstrap_source_loaded={}", status.source_path.is_some()),
        format!(
            "source_path={}",
            status.source_path.as_deref().unwrap_or("not configured")
        ),
    ]
}

#[must_use]
pub fn dev_auth_session_lines(status: &DevAuthSessionStatus) -> Vec<String> {
    vec![
        format!("authenticated={}", status.authenticated),
        format!(
            "username={}",
            status.username.as_deref().unwrap_or("anonymous")
        ),
        format!("token_present={}", status.token_present),
        format!("bridge_mode={}", status.bridge_mode),
        format!("local_token_available={}", status.local_token_available),
    ]
}

fn parse_bootstrap_status(bytes: &[u8]) -> Result<DevAuthBootstrapStatus, String> {
    parse_json_object(bytes)
}

pub(super) fn parse_json_object<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let status = read_object(&mut decoder).map_err(|error| error.to_string())?;
    decoder.end().map_err(|error| error.to_string())?;
    Ok(status)
}

// Derived structs also accept positional arrays. These endpoints require
// objects, including the bootstrap object nested in runtime diagnostics.
pub(super) fn read_object<'de, D, T>(decoder: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;
        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("a JSON object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    decoder.deserialize_map(Object(std::marker::PhantomData))
}

#[derive(Debug, Default)]
struct PreviewRng {
    next: u64,
}

impl Rng for PreviewRng {
    fn next_u64(&mut self) -> u64 {
        let value = self.next;
        self.next = self.next.saturating_add(1);
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DevAuthBootstrapStatus, bootstrap_status_lines, callback_preview, oauth_preview_config,
        preview_browser_auth,
    };
    use sp42_core::{DevAuthSessionStatus, LocalOAuthConfigStatus};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn session_requires_boolean_flags_but_accepts_guests() {
        let guest = serde_json::json!({
            "authenticated":false, "oauth_client_ready":true, "local_token_available":false
        });
        let session: super::AuthSession = serde_json::from_value(guest.clone()).unwrap();
        assert!(!session.authenticated);
        assert!(session.username.is_none());
        for key in [
            "authenticated",
            "oauth_client_ready",
            "local_token_available",
        ] {
            let mut invalid = guest.clone();
            invalid.as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<super::AuthSession>(invalid.clone()).is_err());
            invalid[key] = "false".into();
            assert!(serde_json::from_value::<super::AuthSession>(invalid).is_err());
        }
    }

    #[wasm_bindgen_test]
    fn credential_save_requires_an_explicit_confirmation_and_file_name() {
        for invalid in [
            "{}",
            r#"{"saved":false,"file_name":"local"}"#,
            r#"{"saved":true,"file_name":" "}"#,
            r#"{"saved":true}"#,
            r#"{"saved":"true","file_name":"local"}"#,
        ] {
            assert!(super::parse_credential_save(invalid.as_bytes()).is_err());
        }
        let response =
            br#"{"saved":true,"file_name":"local","restart_required":true,"saved_keys":[]}"#;
        assert_eq!(super::parse_credential_save(response).unwrap(), "local");
    }

    #[wasm_bindgen_test]
    fn preview_contains_redirect_uri() {
        let preview = preview_browser_auth();

        assert_eq!(
            preview.redirect_uri,
            oauth_preview_config().unwrap().redirect_uri.as_str()
        );
        assert!(preview.authorization_url.is_some());
        assert_eq!(preview.dev_bridge_url, "/dev/auth/session/bootstrap");
        assert!(!preview.callback_preview.is_empty());
        assert!(preview.launch_state_preview.contains("verifier_len="));
        // Four notes: the client_id-fallback note is inserted at index 0 by
        // `build_notes`, so the vector is 3 + 1. This assertion predates that
        // insert and never ran; see ADR-0034.
        assert_eq!(preview.notes.len(), 4);
    }

    #[wasm_bindgen_test]
    fn callback_preview_does_not_echo_input() {
        assert_eq!(
            callback_preview("?code=x&state=state-canary"),
            "OAuth callback detected."
        );
        assert_eq!(
            callback_preview(
                "?error=error-canary&state=state-canary&error_description=detail-canary"
            ),
            "OAuth authorization failed."
        );
        assert_eq!(
            callback_preview("?code=code-canary"),
            "Invalid OAuth callback."
        );
    }

    #[wasm_bindgen_test]
    fn bootstrap_status_lines_include_the_core_fields() {
        let lines = bootstrap_status_lines(&DevAuthBootstrapStatus {
            bootstrap_ready: true,
            oauth: LocalOAuthConfigStatus {
                client_id_present: true,
                client_secret_present: false,
                access_token_present: true,
            },
            session: DevAuthSessionStatus {
                authenticated: true,
                username: Some("Tester".to_string()),
                scopes: vec!["rollback".to_string()],
                expires_at_ms: None,
                token_present: true,
                bridge_mode: "local".to_string(),
                csrf_token: None,
                local_token_available: true,
            },
            source_path: Some(".env.wikimedia.local".to_string()),
        });

        assert!(
            lines
                .iter()
                .any(|line| line.contains("bootstrap_ready=true"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("client_id_present=true"))
        );
        assert!(lines.iter().any(|line| line.contains("authenticated=true")));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("source_path=.env.wikimedia.local"))
        );
    }

    #[wasm_bindgen_test]
    fn parse_bootstrap_status_accepts_the_server_shape() {
        let mut value = serde_json::json!({
            "bootstrap_ready": true,
            "oauth": {
                "client_id_present": true,
                "client_secret_present": true,
                "access_token_present": true
            },
            "session": {
                "authenticated": true,
                "username": "Schiste",
                "scopes": ["basic", "editpage", "patrol"],
                "expires_at_ms": 123,
                "token_present": true,
                "bridge_mode": "local-env-token",
                "local_token_available": true
            },
            "source_path": ".env.wikimedia.local"
        });
        let mut bytes = serde_json::to_vec(&value).expect("fixture should serialize");
        let status = super::parse_bootstrap_status(&bytes).expect("bootstrap status should parse");
        bytes.push(b'1');
        assert!(super::parse_bootstrap_status(&bytes).is_err());
        value["source_path"] = serde_json::json!(true);
        assert!(super::parse_bootstrap_status(value.to_string().as_bytes()).is_err());
        let sequence = serde_json::json!([true, value["oauth"], value["session"], null]);
        assert!(super::parse_bootstrap_status(sequence.to_string().as_bytes()).is_err());

        assert!(status.bootstrap_ready);
        assert_eq!(status.session.username.as_deref(), Some("Schiste"));
        assert_eq!(status.source_path.as_deref(), Some(".env.wikimedia.local"));
    }

    #[wasm_bindgen_test]
    fn parse_bootstrap_status_rejects_invalid_objects() {
        let value = serde_json::json!({
            "bootstrap_ready": true,
            "oauth": {},
            "session": {},
            "source_path": null
        });
        let err = super::parse_bootstrap_status(value.to_string().as_bytes())
            .expect_err("payload should be rejected");

        assert!(err.contains("client_id_present") || err.contains("authenticated"));
    }
}
