use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use sp42_core::routes::{
    ACTION_HISTORY_PATH, ACTION_STATUS_PATH, OPERATOR_READINESS_PATH, OPERATOR_REPORT_PATH,
    OPERATOR_STORAGE_LAYOUT_PATH,
};
use sp42_core::{
    ActionExecutionHistoryReport, ActionExecutionLogEntry, ActionExecutionStatusReport,
    LocalOAuthSourceReport, SessionActionKind,
};
use sp42_types::{Clock, FileStorage, Storage, SystemClock};
use tower::util::ServiceExt;

use super::{OperatorStorageLayoutView, now_ms};
use crate::coordination::CoordinationRegistry;
use crate::coordination::CoordinationRoomInspection;
use crate::deployment::{DeploymentConfig, DeploymentMode};
use crate::endpoint_manifest::operator_endpoint_manifest;
use crate::local_env::LocalOAuthConfig;
use crate::routes::build_router;
use crate::runtime_status::{
    CapabilityCacheStatus, CapabilityProbeHint, DevAuthBootstrapStatus, OperatorReport,
    OperatorRuntimeInspection, RoomInspectionCollection, RuntimeDebugStatus, ServerHealthStatus,
};
use crate::session_runtime::{
    CSRF_HEADER_NAME, SESSION_COOKIE_NAME, install_session,
    session_cookie_header as runtime_session_cookie_header, to_status,
};
use crate::state::{AppState, StoredSession};
use crate::wikimedia_capabilities::CapabilityProbeTargets;
use futures::{SinkExt, StreamExt};
use sp42_wiki::WikiRegistry;
use tokio::net::TcpListener;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message as WebSocketMessage, client::IntoClientRequest, http::HeaderValue},
};

mod cache_revocation;

type TestWebSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

static TEST_TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn unique_test_temp_path(prefix: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        TEST_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

fn test_deployment_for_mode(mode: DeploymentMode) -> DeploymentConfig {
    DeploymentConfig {
        mode,
        public_base_url: None,
        liftwing_url: None,
        allowed_origins: Vec::new(),
    }
}

fn test_deployment() -> DeploymentConfig {
    test_deployment_for_mode(DeploymentMode::Local)
}

fn test_wiki_registry() -> WikiRegistry {
    WikiRegistry::embedded_default().expect("embedded wiki registry should load")
}

fn test_wikitext_editor() -> std::sync::Arc<dyn sp42_core::WikitextEditor> {
    std::sync::Arc::new(sp42_core::ScriptedWikitextEditor::new(
        Vec::new(),
        String::new(),
    ))
}

pub(crate) fn test_state() -> AppState {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    AppState {
        operations: Arc::default(),
        capability_cache: Arc::new(crate::state::SessionCache::local()),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::default(),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets::default(),
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    }
}

fn temp_local_env_file(contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("create isolated credential directory");
    let path = dir.path().join(".env.wikimedia.local");
    std::fs::write(&path, contents).expect("temp env file should write");
    (dir, path)
}

#[test]
fn credential_fixture_owns_its_whole_directory() {
    let path = {
        let (_directory, path) = temp_local_env_file("fixture");
        assert!(path.exists());
        path
    };
    assert!(!path.parent().unwrap().exists());
}

fn mock_recentchanges_response(continued: bool) -> serde_json::Value {
    serde_json::json!({
        "continue": { "rccontinue": if continued { "20260324010203|789" } else { "20260324010202|456" } },
        "query": {
            "recentchanges": [
                {
                    "type": "edit",
                    "title": if continued { "Live route sample page 2" } else { "Live route sample" },
                    "ns": 0,
                    "revid": if continued { 123_457 } else { 123_456 },
                    "old_revid": if continued { 123_456 } else { 123_455 },
                    "user": "192.0.2.44",
                    "timestamp": "2026-03-24T01:02:03Z",
                    "bot": false,
                    "minor": false,
                    "new": false,
                    "oldlen": 120,
                    "newlen": 80,
                    "comment": "sample edit",
                    "tags": ["mw-reverted"]
                }
            ]
        }
    })
}

fn mock_storage_page(title: &str) -> String {
    let (kind, document) = if title.ends_with("/Preferences") {
        (
            "preferences",
            serde_json::json!({
                "type": "preferences",
                "document": {
                    "preferred_wiki_id": "frwiki",
                    "queue_limit": 25,
                    "hide_minor": false,
                    "hide_bots": true,
                    "editor_types": ["anonymous", "temporary"],
                    "tag_filters": [],
                }
            }),
        )
    } else {
        (
            "personal-profile",
            serde_json::json!({
                "owner": "Schiste",
                "document": title
            }),
        )
    };
    format!(
        "== SP42 Document ==\nLoaded by the logical storage route.\n<!-- SP42:BEGIN -->\n<syntaxhighlight lang=\"json\">\n{{\n  \"project\": \"SP42\",\n  \"version\": 1,\n  \"title\": \"{title}\",\n  \"kind\": \"{kind}\",\n  \"site_wiki_id\": \"frwiki\",\n  \"realm\": \"PersonalUserSpace\",\n  \"data\": {document}\n}}\n</syntaxhighlight>\n<!-- SP42:END -->"
    )
}

fn mock_revisions_response(
    title: &str,
    include_second: bool,
    title_query: bool,
) -> serde_json::Value {
    serde_json::json!({
        "query": {
            "pages": [
                {
                    "pageid": 1,
                    "title": title,
                    "revisions": if title_query {
                        serde_json::json!([
                            {
                                "revid": 123_456,
                                "slots": { "main": { "content": mock_storage_page(title) } }
                            }
                        ])
                    } else if include_second {
                        serde_json::json!([
                            {
                                "revid": 123_456,
                                "slots": { "main": { "content": "After text with removal" } }
                            },
                            {
                                "revid": 123_457,
                                "slots": { "main": { "content": "Page 2 after text" } }
                            }
                        ])
                    } else {
                        serde_json::json!([
                            {
                                "revid": 123_455,
                                "slots": { "main": { "content": "Before text" } }
                            },
                            {
                                "revid": 123_456,
                                "slots": { "main": { "content": "After text with removal" } }
                            }
                        ])
                    }
                }
            ]
        }
    })
}

fn mock_api_response(params: &std::collections::HashMap<String, String>) -> serde_json::Value {
    match (
        params.get("meta"),
        params.get("type"),
        params.get("list"),
        params.get("prop"),
    ) {
        (Some(meta), None, _, _) if meta == "userinfo" => serde_json::json!({
            "query": {
                "userinfo": {
                    "name": "Schiste",
                    "groups": ["*", "user", "autoconfirmed", "autopatrolled"],
                    "rights": ["edit", "patrol", "rollback"]
                }
            }
        }),
        (Some(meta), Some(kind), _, _) if meta == "tokens" && kind == "patrol|rollback|csrf" => {
            serde_json::json!({
                "query": {
                    "tokens": {
                        "csrftoken": "csrf",
                        "patroltoken": "patrol",
                        "rollbacktoken": "rollback"
                    }
                }
            })
        }
        (_, _, Some(list), _) if list == "recentchanges" => {
            mock_recentchanges_response(params.contains_key("rccontinue"))
        }
        (_, _, _, Some(prop)) if prop == "revisions" => {
            let revids = params.get("revids").cloned().unwrap_or_default();
            let include_second = revids.contains("123457");
            let title = params.get("titles").cloned().unwrap_or_else(|| {
                if include_second {
                    "Live route sample page 2".to_string()
                } else {
                    "Live route sample".to_string()
                }
            });
            mock_revisions_response(&title, include_second, params.contains_key("titles"))
        }
        _ => serde_json::json!({ "error": "unexpected request" }),
    }
}

async fn mock_capability_server() -> (String, MockServer) {
    async fn profile() -> Json<serde_json::Value> {
        Json(serde_json::json!({
            "username": "Schiste",
            "grants": ["basic", "editpage", "patrol", "rollback"]
        }))
    }

    async fn api(
        axum::extract::Query(params): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >,
    ) -> Json<serde_json::Value> {
        Json(mock_api_response(&params))
    }

    let router = Router::new()
        .route("/oauth2/resource/profile", get(profile))
        .route("/w/api.php", get(api));

    spawn_test_server(router).await
}

/// Dropping the `JoinSet` aborts the listener even if an assertion panics.
pub(crate) struct MockServer(tokio::task::JoinSet<()>);

impl MockServer {
    pub(crate) fn start(listener: TcpListener, router: Router) -> Self {
        let mut tasks = tokio::task::JoinSet::new();
        let _task = tasks.spawn(async move {
            axum::serve(listener, router).await.expect("test listener");
        });
        Self(tasks)
    }

    async fn stop(mut self) {
        self.0.abort_all();
        if let Some(Err(error)) = self.0.join_next().await {
            assert!(error.is_cancelled(), "unexpected mock exit: {error}");
        }
    }
}

#[tokio::test]
async fn fixture_stop_releases_the_listener_before_runtime_exit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    MockServer::start(listener, Router::new()).stop().await;
    let _rebound = TcpListener::bind(address).await.unwrap();
}

async fn spawn_test_server(router: Router) -> (String, MockServer) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let addr = listener.local_addr().expect("listener address");
    (
        format!("http://{addr}"),
        MockServer::start(listener, router),
    )
}

fn session_cookie_header(session_id: &str) -> String {
    format!("sp42_dev_session={session_id}")
}

async fn connect_socket(base_url: &str, wiki_id: &str, session_id: Option<&str>) -> TestWebSocket {
    let ws_url = format!("{}/ws/{wiki_id}", base_url.replacen("http", "ws", 1));
    let mut request = ws_url
        .into_client_request()
        .expect("websocket request should build");
    if let Some(session_id) = session_id {
        request.headers_mut().insert(
            "Cookie",
            HeaderValue::from_str(&session_cookie_header(session_id))
                .expect("cookie header should be valid"),
        );
    }

    let (socket, _) = connect_async(request)
        .await
        .expect("websocket should connect");
    socket
}

async fn connect_session_socket(base_url: &str, wiki_id: &str, session_id: &str) -> TestWebSocket {
    connect_socket(base_url, wiki_id, Some(session_id)).await
}

async fn connect_anonymous_socket(base_url: &str, wiki_id: &str) -> TestWebSocket {
    connect_socket(base_url, wiki_id, None).await
}

async fn send_coordination_message(
    socket: &mut TestWebSocket,
    message: sp42_coordination::CoordinationMessage,
) {
    let payload = sp42_coordination::encode_message(&message).expect("message should encode");
    socket
        .send(WebSocketMessage::Binary(payload.into()))
        .await
        .expect("websocket send should succeed");
}

async fn recv_coordination_message(
    socket: &mut TestWebSocket,
) -> sp42_coordination::CoordinationMessage {
    loop {
        let frame = socket
            .next()
            .await
            .expect("websocket stream should stay open")
            .expect("websocket frame should be readable");

        match frame {
            WebSocketMessage::Binary(bytes) => {
                return sp42_coordination::decode_message(&bytes)
                    .expect("binary payload should decode");
            }
            WebSocketMessage::Text(text) => {
                return sp42_coordination::decode_message(text.as_str().as_bytes())
                    .expect("text payload should decode");
            }
            WebSocketMessage::Ping(_) | WebSocketMessage::Pong(_) | WebSocketMessage::Frame(_) => {}
            WebSocketMessage::Close(frame) => {
                panic!("websocket closed unexpectedly: {frame:?}");
            }
        }
    }
}

async fn expect_no_coordination_message(socket: &mut TestWebSocket) {
    let no_message =
        tokio::time::timeout(std::time::Duration::from_millis(75), socket.next()).await;
    assert!(
        no_message.is_err(),
        "expected no websocket replay for a fresh subscriber"
    );
}

fn test_session(username: &str, access_token: &str, created_at_ms: i64) -> StoredSession {
    StoredSession {
        username: username.to_string(),
        scopes: vec!["patrol".to_string()],
        access_token: access_token.to_string(),
        refresh_token: None,
        upstream_access_expires_at_ms: None,
        bridge_mode: "local-env-token".to_string(),
        csrf_token: "csrf-token".to_string(),
        created_at_ms,
        last_seen_at_ms: created_at_ms,
        capability_cache: Arc::default(),
        action_history: Vec::new(),
    }
}

#[test]
fn session_expiry_is_capped_by_upstream_token_deadline() {
    let created = 1_000_000;
    let mut session = test_session("Tester", "token", created);
    // upstream OAuth token expires in 5 min — well before the 30-min idle window
    let upstream = created + 5 * 60 * 1000;
    session.upstream_access_expires_at_ms = Some(upstream);

    // the session deadline is capped at the upstream token deadline
    assert_eq!(session.expires_at_ms(), upstream);
    // still valid just before the token expires
    assert!(!session.is_expired(created + 4 * 60 * 1000));
    // expired once the token deadline passes, despite idle/absolute remaining
    assert!(session.is_expired(created + 6 * 60 * 1000));
}

#[tokio::test]
async fn rejected_bridge_posts_do_not_extend_idle_lifetime() {
    use sp42_core::routes::{
        DEV_ACTION_EXECUTE_PATH, DEV_CITATION_BARE_URL_APPLY_PATH, DEV_CITATION_REVERIFY_PATH,
        DEV_CITATION_VERIFY_PAGE_PATH, DEV_REVIEW_OPEN_PATH,
    };
    let mut state = test_state();
    let created = 1_000_000;
    state.clock = Arc::new(sp42_types::FixedClock::new(created + 1_000));
    let mut session = test_session("Reviewer", "fixture", created);
    session.csrf_token = "another-session-token".into();
    state.sessions.write().await.insert("agent".into(), session);
    let router = build_router(state.clone());
    let cookie = session_cookie_header("agent");
    let page = serde_json::json!({"wiki_id":"frwiki","title":"Exemple","rev_id":42});
    let action = inline_edit_request(None, Some("word".into()), Some("updated".into()));
    for (path, body) in [
        (DEV_ACTION_EXECUTE_PATH, serde_json::json!(action)),
        (
            DEV_CITATION_BARE_URL_APPLY_PATH,
            serde_json::json!(bare_url_apply_payload(None)),
        ),
        (DEV_CITATION_VERIFY_PAGE_PATH, page),
        (
            DEV_CITATION_REVERIFY_PATH,
            serde_json::json!({"wiki_id":"frwiki","title":"Exemple","rev_id":42,"ref_id":"test"}),
        ),
        (
            DEV_REVIEW_OPEN_PATH,
            serde_json::json!({"wiki_id":"frwiki","target":"Exemple","rev_id":42}),
        ),
    ] {
        let (status, response) = post_review_json(router.clone(), &cookie, path, &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(response["error"], "Invalid CSRF token header.");
        assert_eq!(
            state.sessions.read().await["agent"].last_seen_at_ms,
            created,
            "{path}"
        );
    }
}

#[tokio::test]
async fn session_observe_touch_and_expire_use_the_same_upstream_deadline() {
    let mut state = test_state();
    let created = 1_000_000;
    let upstream = created + 300_000;
    state.clock = Arc::new(sp42_types::FixedClock::new(created));
    let mut session = test_session("Reviewer", "test-token", created);
    session.refresh_token = Some("refresh".into());
    session.upstream_access_expires_at_ms = Some(upstream);
    let id = install_session(&state, None, session)
        .await
        .expect("fresh token");
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::COOKIE,
        format!("{SESSION_COOKIE_NAME}={id}")
            .parse()
            .expect("cookie"),
    );
    state.clock = Arc::new(sp42_types::FixedClock::new(created + 1_000));
    let view = crate::session_runtime::auth_session_view(&state, &headers, false).await;
    assert!(view.refresh_available.is_enabled());
    assert_eq!(view.upstream_access_expires_at_ms, Some(upstream));
    let observed = crate::session_runtime::current_status(&state, &headers, false).await;
    assert_eq!(observed.expires_at_ms, Some(upstream));
    assert_eq!(state.sessions.read().await[&id].last_seen_at_ms, created);
    let touched = crate::session_runtime::current_status(&state, &headers, true).await;
    assert_eq!(touched.expires_at_ms, Some(upstream));
    assert_eq!(
        state.sessions.read().await[&id].last_seen_at_ms,
        created + 1_000
    );
    state.clock = Arc::new(sp42_types::FixedClock::new(upstream));
    let expired = crate::session_runtime::current_status(&state, &headers, true).await;
    assert!(!expired.authenticated);
    assert_eq!(expired.expires_at_ms, None);
    assert!(!state.sessions.read().await.contains_key(&id));
}

#[tokio::test]
async fn expiration_index_tracks_touches_counts_and_replaced_oauth_states() {
    use crate::session_runtime::{
        session_snapshot_and_count, store_pending_oauth_login, take_pending_oauth_login,
    };
    let mut state = test_state();
    let deadline = 30 * 60 * 1000;
    state.clock = Arc::new(sp42_types::FixedClock::new(1_000));
    state.sessions.write().await.extend([
        ("active".into(), test_session("A", "fixture", 0)),
        ("idle".into(), test_session("B", "fixture", 0)),
    ]);
    let (active, count) = session_snapshot_and_count(&state, Some("active".into()), true).await;
    assert_eq!(count, 2);
    assert_eq!(active.unwrap().expires_at_ms, deadline + 1_000);
    let pending = |expires_at_ms| crate::state::PendingOAuthLogin {
        wiki_id: "frwiki".into(),
        state: "one".into(),
        verifier: "v".into(),
        redirect_uri: String::new(),
        redirect_after_login: String::new(),
        expires_at_ms,
    };
    store_pending_oauth_login(&state, pending(deadline)).await;
    store_pending_oauth_login(&state, pending(deadline + 1_000)).await;
    state.clock = Arc::new(sp42_types::FixedClock::new(deadline));
    let (idle, count) = session_snapshot_and_count(&state, Some("idle".into()), true).await;
    assert!(idle.is_none());
    assert_eq!(count, 1);
    assert!(take_pending_oauth_login(&state, "one").await.is_some());
    assert!(take_pending_oauth_login(&state, "one").await.is_none());
    store_pending_oauth_login(&state, pending(deadline + 1_000)).await;
    state.clock = Arc::new(sp42_types::FixedClock::new(deadline + 1_000));
    assert!(take_pending_oauth_login(&state, "one").await.is_none());
    assert_eq!(session_snapshot_and_count(&state, None, false).await.1, 0);
}

#[tokio::test]
async fn expired_login_cannot_replace_an_active_local_session() {
    let mut state = test_state();
    let now = 1_000_000;
    state.clock = Arc::new(sp42_types::FixedClock::new(now));
    let session = test_session("Reviewer", "test-token", now);
    assert_eq!(session.expires_at_ms(), now + 30 * 60 * 1000);
    let prior = install_session(&state, None, session)
        .await
        .expect("fresh session");
    let mut expired = test_session("Reviewer", "expired", now);
    expired.upstream_access_expires_at_ms = Some(now);
    assert!(
        install_session(&state, Some(prior.clone()), expired)
            .await
            .is_err()
    );
    let sessions = state.sessions.read().await;
    assert_eq!(sessions.len(), 1);
    assert!(sessions.contains_key(&prior));
}

#[test]
fn active_session_cannot_extend_past_the_absolute_deadline() {
    let mut session = test_session("Reviewer", "test-token", 0);
    session.last_seen_at_ms = StoredSession::ABSOLUTE_TIMEOUT_MS - 1;
    assert_eq!(session.expires_at_ms(), StoredSession::ABSOLUTE_TIMEOUT_MS);
    assert!(session.is_expired(StoredSession::ABSOLUTE_TIMEOUT_MS));
}

fn assert_claim_actor(
    message: &sp42_coordination::CoordinationMessage,
    expected_actor: &str,
    expected_rev_id: u64,
) {
    let sp42_coordination::CoordinationMessage::EditClaim(claim) = message else {
        panic!("expected edit claim message, got {message:?}");
    };
    assert_eq!(claim.actor, expected_actor);
    assert_eq!(claim.rev_id, expected_rev_id);
}

fn assert_presence_actor(
    message: &sp42_coordination::CoordinationMessage,
    expected_actor: &str,
    expected_edit_count: u32,
) {
    let sp42_coordination::CoordinationMessage::PresenceHeartbeat(heartbeat) = message else {
        panic!("expected presence heartbeat message, got {message:?}");
    };
    assert_eq!(heartbeat.actor, expected_actor);
    assert_eq!(heartbeat.active_edit_count, expected_edit_count);
}

fn assert_action_actor(
    message: &sp42_coordination::CoordinationMessage,
    expected_actor: &str,
    expected_action: &sp42_core::Action,
) {
    let sp42_coordination::CoordinationMessage::ActionBroadcast(action) = message else {
        panic!("expected action broadcast message, got {message:?}");
    };
    assert_eq!(action.actor, expected_actor);
    assert_eq!(&action.action, expected_action);
}

fn assert_race_resolution_actor(
    message: &sp42_coordination::CoordinationMessage,
    expected_actor: &str,
    expected_rev_id: u64,
) {
    let sp42_coordination::CoordinationMessage::RaceResolution(resolution) = message else {
        panic!("expected race resolution message, got {message:?}");
    };
    assert_eq!(resolution.winning_actor, expected_actor);
    assert_eq!(resolution.rev_id, expected_rev_id);
}

async fn fetch_room_inspection(base_url: &str, wiki_id: &str) -> CoordinationRoomInspection {
    reqwest::Client::builder()
        .user_agent(sp42_core::branding::USER_AGENT)
        .build()
        .expect("reqwest client should build")
        .get(format!(
            "{base_url}/coordination/rooms/{wiki_id}/inspection"
        ))
        .send()
        .await
        .expect("inspection request should succeed")
        .error_for_status()
        .expect("inspection response should succeed")
        .json::<CoordinationRoomInspection>()
        .await
        .expect("inspection should parse")
}

#[test]
fn to_status_hides_token_value() {
    let status = to_status(
        Some(&StoredSession {
            username: "Example".to_string(),
            scopes: vec!["rollback".to_string()],
            access_token: "secret".to_string(),
            refresh_token: None,
            upstream_access_expires_at_ms: None,
            bridge_mode: "manual-dev-token".to_string(),
            csrf_token: "csrf-token".to_string(),
            created_at_ms: 0,
            last_seen_at_ms: 0,
            capability_cache: Arc::default(),
            action_history: Vec::new(),
        }),
        false,
        0,
    );

    assert!(status.authenticated);
    assert!(status.token_present);
    assert_eq!(status.username.as_deref(), Some("Example"));
}

#[tokio::test]
async fn put_session_is_disabled_for_single_user_local_token_path() {
    let router = build_router(test_state());
    let put_request = Request::builder()
        .method(Method::PUT)
        .uri("/dev/auth/session")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "username": "Example",
                "access_token": "secret-token",
                "scopes": ["rollback"],
                "expires_at_ms": 123
            })
            .to_string(),
        ))
        .expect("request should build");

    let put_response = router
        .clone()
        .oneshot(put_request)
        .await
        .expect("put request should succeed");
    assert_eq!(put_response.status(), StatusCode::METHOD_NOT_ALLOWED);

    let get_response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/dev/auth/session")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("get request should succeed");
    assert_eq!(get_response.status(), StatusCode::OK);

    let body = to_bytes(get_response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: sp42_core::DevAuthSessionStatus =
        serde_json::from_slice(&body).expect("status should parse");
    assert!(!status.authenticated);
    assert_eq!(status.bridge_mode, "inactive");
}

#[tokio::test]
async fn dev_session_delete_requires_csrf_for_cookie_session() {
    let state = test_state();
    let session_id = "session-delete";
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", created_at_ms),
    );
    let router = build_router(state.clone());
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");

    let missing_csrf = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/dev/auth/session")
                .header(axum::http::header::COOKIE, &cookie)
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("delete request should succeed");

    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);
    assert!(state.sessions.read().await.contains_key(session_id));

    let valid_csrf = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/dev/auth/session")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("delete request should succeed");

    assert_eq!(valid_csrf.status(), StatusCode::OK);
    assert!(!state.sessions.read().await.contains_key(session_id));
}

#[tokio::test]
async fn bootstrap_session_is_disabled_outside_local_mode() {
    let mut state = test_state();
    state.deployment = test_deployment_for_mode(DeploymentMode::Vps);
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/auth/session/bootstrap")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .expect("request should build"),
        )
        .await
        .expect("bootstrap request should succeed");

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("response should parse");
    assert!(
        payload
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|message| message.contains("SP42_DEPLOYMENT_MODE=local"))
    );
}

#[tokio::test]
async fn wiki_defaults_route_returns_resolved_namespaces() {
    // /wikis/{id} exposes the resolved default namespaces so the filter UI matches
    // server behavior; a derived wiki yields the shared patrol default. Codex #90.
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/wikis/dewiki")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("body should be json");
    assert_eq!(
        json["namespace_allowlist"],
        serde_json::json!([0, 2, 4, 6, 10, 14])
    );
}

#[tokio::test]
async fn operator_live_returns_401_without_a_session() {
    // With no session token, /operator/live must return 401 (not the assembly's
    // generic 502) so the wasm auth refresh re-gates to login. Codex review #90.
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/live/frwiki")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bare_url_proposals_route_is_registered_and_gated() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/bare-url-proposals")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("body should be json");
    assert_eq!(json["code"], "bare-url-repair-not-enabled");
}

#[tokio::test]
async fn bare_url_apply_route_requires_a_session() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/bare-url-apply")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42,
                        "locator": {
                            "kind": "reference",
                            "ordinal": 0,
                            "expected_text": "https://example.org/article"
                        },
                        "replacement_wikitext": "{{cite web |url=https://example.org/article |title=T |access-date=2026-06-09}}"
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn verify_page_route_requires_a_session() {
    // verify-page spends SP42_INFERENCE_* credentials on a caller-chosen page, so
    // — unlike the credential-free proposal route — it must be session-gated. The
    // gate runs before any inference client is built: an unauthenticated POST is
    // rejected (401), not the 503 the inference-wiring step would yield when
    // inference is absent (ADR-0011 §5).
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/verify-page")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn verify_page_route_is_registered() {
    let state = test_state();
    let session_id = "verify-page-registered";
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", now_ms()),
    );
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/verify-page")
                .header("content-type", "application/json")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    // 503 (no inference configured) proves the route is registered and reached
    // the inference-wiring step — not a 404 or 405. The route exists and is routable.
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn verify_page_unknown_wiki_returns_400() {
    // Unknown wiki_id should be rejected as a config resolution problem (400)
    // before any model inference lookup, proving config-first ordering. Gated by a
    // session so we test config ordering, not the auth gate (ADR-0011 §5).
    let state = test_state();
    let session_id = "verify-page-unknown-wiki";
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", now_ms()),
    );
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/verify-page")
                .header("content-type", "application/json")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "unknown_wiki_id_12345",
                        "title": "Exemple",
                        "rev_id": 42
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    // 400 (config resolution failure) proves the route rejects unknown wikis
    // before attempting inference wiring — config-first ordering is maintained.
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn reverify_route_requires_a_session() {
    // Re-verify spends SP42_INFERENCE_* credentials the same way verify-page
    // does (PRD-0014), so it must be session-gated ahead of any inference wiring.
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/reverify")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42,
                        "ref_id": "cite_note-1"
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn reverify_route_is_registered() {
    let state = test_state();
    let session_id = "reverify-registered";
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", now_ms()),
    );
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/reverify")
                .header("content-type", "application/json")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42,
                        "ref_id": "cite_note-1"
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    // 503 (no inference configured) proves the route is registered and reached
    // the inference-wiring step — not a 404 or 405.
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn reverify_unknown_wiki_returns_400() {
    let state = test_state();
    let session_id = "reverify-unknown-wiki";
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", now_ms()),
    );
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/reverify")
                .header("content-type", "application/json")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "unknown_wiki_id_12345",
                        "title": "Exemple",
                        "rev_id": 42,
                        "ref_id": "cite_note-1"
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn reverify_rejects_empty_ref_id_before_inference_wiring() {
    // Cheap field validation happens before the (expensive, 503-when-absent)
    // inference wiring step — mirrors the ordering used throughout action_routes.
    let state = test_state();
    let session_id = "reverify-empty-ref-id";
    state.sessions.write().await.insert(
        session_id.to_string(),
        test_session("Example", "secret-token", now_ms()),
    );
    let cookie = format!("{SESSION_COOKIE_NAME}={session_id}");
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/citation/reverify")
                .header("content-type", "application/json")
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .body(Body::from(
                    serde_json::json!({
                        "wiki_id": "frwiki",
                        "title": "Exemple",
                        "rev_id": 42,
                        "ref_id": ""
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("request should complete");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

fn session_cookie_for_mode(mode: DeploymentMode) -> String {
    let mut state = test_state();
    state.deployment = test_deployment_for_mode(mode);
    runtime_session_cookie_header(&state, "session-cookie")
        .expect("session cookie header should build")
        .to_str()
        .expect("session cookie header should be text")
        .to_string()
}

#[test]
fn vps_session_cookie_is_cross_site_and_secure() {
    // cross-site split deployments need SameSite=None; Secure so the cookie is
    // sent on credentialed cross-site fetches after OAuth. Codex review #90.
    let cookie = session_cookie_for_mode(DeploymentMode::Vps);
    assert!(cookie.contains("SameSite=None"), "got: {cookie}");
    assert!(cookie.contains("; Secure"), "got: {cookie}");
}

#[test]
fn desktop_session_cookie_is_cross_site_and_secure() {
    // tauri://localhost webview → loopback sidecar is cross-site too.
    let cookie = session_cookie_for_mode(DeploymentMode::Desktop);
    assert!(cookie.contains("SameSite=None"), "got: {cookie}");
    assert!(cookie.contains("; Secure"), "got: {cookie}");
}

#[test]
fn local_session_cookie_is_lax_without_secure() {
    // localhost across ports is same-site, so Lax works and no Secure is needed
    // (plain http dev).
    let cookie = session_cookie_for_mode(DeploymentMode::Local);
    assert!(cookie.contains("SameSite=Lax"), "got: {cookie}");
    assert!(!cookie.contains("Secure"), "got: {cookie}");
}

#[test]
fn session_cookie_max_age_covers_absolute_timeout() {
    // The cookie must outlive the sliding idle window so active users past 30 min
    // are not bounced; it tracks the 8h absolute cap instead. Codex review #90.
    let cookie = session_cookie_for_mode(DeploymentMode::Local);
    assert!(
        cookie.contains(&format!("Max-Age={}", 8 * 60 * 60)),
        "got: {cookie}"
    );
}

#[test]
fn shared_local_access_token_is_gated_to_local_mode() {
    // The single gate: the shared env token may act as an identity only in local
    // mode. In vps/desktop it is invisible to every consumer (request fallback,
    // capability probe, and the availability/bootstrap flags). Codex review #90.
    let (_directory, env) = temp_local_env_file("WIKIMEDIA_ACCESS_TOKEN=secret-local-token\n");

    let mut local = test_state();
    local.deployment = test_deployment_for_mode(DeploymentMode::Local);
    local.local_oauth = LocalOAuthConfig::load_from_candidates([env.clone()])
        .expect("load local credential fixture");
    assert_eq!(
        local.shared_local_access_token(),
        Some("secret-local-token")
    );

    for mode in [DeploymentMode::Vps, DeploymentMode::Desktop] {
        let mut state = test_state();
        state.deployment = test_deployment_for_mode(mode);
        state.local_oauth = LocalOAuthConfig::load_from_candidates([env.clone()])
            .expect("load local credential fixture");
        assert_eq!(
            state.shared_local_access_token(),
            None,
            "{mode:?} must not expose the shared env token"
        );
    }
}

#[tokio::test]
async fn healthz_route_is_available() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/healthz")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("health request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: ServerHealthStatus =
        serde_json::from_slice(&body).expect("health status should parse");

    assert_eq!(status.project, sp42_core::branding::PROJECT_NAME);
    assert!(!status.ready_for_local_testing);
    assert!(
        status
            .readiness_issues
            .iter()
            .any(|issue| issue.contains("WIKIMEDIA_ACCESS_TOKEN"))
    );
    assert_eq!(
        status.capability_probe.endpoint,
        "/dev/auth/capabilities/frwiki"
    );
}

#[tokio::test]
async fn healthz_reports_ready_when_local_token_is_loaded() {
    let (_directory, local_env_path) = temp_local_env_file(
        "WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\nWIKIMEDIA_CLIENT_APPLICATION_SECRET=client-secret\nWIKIMEDIA_ACCESS_TOKEN=token-value\n",
    );
    let (profile_base, server) = mock_capability_server().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::load_from_candidates([local_env_path.clone()])
            .expect("load local credential fixture"),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime-healthz"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
            api_url: Some(format!("{profile_base}/w/api.php")),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/healthz")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("health request should succeed");

    server.stop().await;

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: ServerHealthStatus =
        serde_json::from_slice(&body).expect("health status should parse");

    assert!(status.ready_for_local_testing);
    assert!(status.bootstrap.bootstrap_ready);
    assert!(status.bootstrap.source_report.loaded_from_source);
    assert!(status.bootstrap.source_report.source_path.is_none());
    assert_eq!(
        status.bootstrap.source_report.file_name,
        ".env.wikimedia.local"
    );
    assert!(status.capability_probe.available);
}

#[tokio::test]
async fn bootstrap_status_route_is_available() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/dev/auth/bootstrap/status")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("bootstrap status request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: DevAuthBootstrapStatus =
        serde_json::from_slice(&body).expect("bootstrap status should parse");

    assert!(!status.bootstrap_ready);
    assert!(!status.oauth.access_token_present);
    assert!(status.source_path.is_none());
    assert!(!status.source_report.loaded_from_source);
    assert_eq!(status.source_report.file_name, ".env.wikimedia.local");
}

#[tokio::test]
async fn runtime_config_js_exposes_default_wiki() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/runtime-config.js")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("runtime config request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let script = String::from_utf8(body.to_vec()).expect("runtime config should be utf8");

    assert!(script.contains("window.__SP42_RUNTIME_CONFIG__"));
    assert!(script.contains("\"defaultWikiId\":\"frwiki\""));
}

#[test]
fn live_operator_backend_status_reflects_readiness() {
    let readiness = ServerHealthStatus {
        project: sp42_core::branding::PROJECT_NAME.to_string(),
        ready_for_local_testing: true,
        readiness_issues: vec!["capability cache cold".to_string()],
        uptime_ms: 42,
        session_count: 1,
        coordination_room_count: 2,
        auth: sp42_core::DevAuthSessionStatus {
            authenticated: true,
            username: Some("Tester".to_string()),
            scopes: vec!["basic".to_string()],
            expires_at_ms: Some(123),
            token_present: true,
            bridge_mode: "local-env-token".to_string(),
            csrf_token: None,
            local_token_available: true,
        },
        oauth: sp42_core::LocalOAuthConfigStatus {
            client_id_present: true,
            client_secret_present: true,
            access_token_present: true,
        },
        bootstrap: DevAuthBootstrapStatus {
            bootstrap_ready: true,
            oauth: sp42_core::LocalOAuthConfigStatus {
                client_id_present: true,
                client_secret_present: true,
                access_token_present: true,
            },
            session: sp42_core::DevAuthSessionStatus {
                authenticated: true,
                username: Some("Tester".to_string()),
                scopes: vec!["basic".to_string()],
                expires_at_ms: Some(123),
                token_present: true,
                bridge_mode: "local-env-token".to_string(),
                csrf_token: None,
                local_token_available: true,
            },
            source_path: Some(".env.wikimedia.local".to_string()),
            source_report: LocalOAuthSourceReport {
                file_name: ".env.wikimedia.local".to_string(),
                source_path: None,
                loaded_from_source: true,
            },
        },
        capability_probe: CapabilityProbeHint {
            wiki_id: "frwiki".to_string(),
            endpoint: "/dev/auth/capabilities/frwiki".to_string(),
            available: true,
        },
        capability_cache: CapabilityCacheStatus {
            present: true,
            fresh: true,
            age_ms: Some(7),
            wiki_id: Some("frwiki".to_string()),
        },
        operator_report_path: OPERATOR_REPORT_PATH.to_string(),
        coordination: sp42_coordination::CoordinationSnapshot::default(),
    };

    let backend = super::live_operator_backend_status(&readiness, &readiness.auth);

    assert!(backend.ready_for_local_testing.is_enabled());
    assert!(backend.bootstrap_ready.is_enabled());
    assert!(backend.source_report.loaded_from_source);
    assert!(backend.capability_cache_present.is_enabled());
    assert_eq!(backend.capability_cache_wiki_id.as_deref(), Some("frwiki"));
}

#[tokio::test]
async fn runtime_debug_route_is_available() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/debug/runtime")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("runtime debug request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let runtime: RuntimeDebugStatus =
        serde_json::from_slice(&body).expect("runtime debug should parse");

    assert_eq!(runtime.project, sp42_core::branding::PROJECT_NAME);
    assert!(runtime.uptime_ms < 10_000);
    assert_eq!(runtime.session_count, 0);
    assert_eq!(runtime.coordination_room_count, 0);
    assert_eq!(runtime.coordination.rooms.len(), 0);
    assert!(!runtime.capabilities.checked);
    assert!(!runtime.capability_cache.present);
    assert_eq!(runtime.operator_report_path, OPERATOR_REPORT_PATH);
}

#[tokio::test]
async fn operator_readiness_route_is_available() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(OPERATOR_READINESS_PATH)
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("operator readiness request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: ServerHealthStatus = serde_json::from_slice(&body).expect("readiness should parse");

    assert_eq!(status.project, sp42_core::branding::PROJECT_NAME);
    assert_eq!(status.session_count, 0);
    assert_eq!(status.coordination_room_count, 0);
    assert_eq!(status.operator_report_path, OPERATOR_REPORT_PATH);
    assert!(!status.capability_cache.present);
}

#[tokio::test]
async fn operator_report_route_is_available() {
    #[derive(Debug, Default)]
    struct SnapshotCounter(AtomicU64);
    impl Clock for SnapshotCounter {
        fn now_ms(&self) -> i64 {
            self.0.fetch_add(1, Ordering::SeqCst);
            1_000
        }
    }
    let mut state = test_state();
    let counter = Arc::new(SnapshotCounter::default());
    state.coordination = CoordinationRegistry::new(counter.clone());
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(OPERATOR_REPORT_PATH)
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("operator report request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let report: OperatorReport =
        serde_json::from_slice(&body).expect("operator report should parse");

    assert_eq!(counter.0.load(Ordering::SeqCst), 1, "one room snapshot");
    assert_eq!(report.readiness.uptime_ms, report.runtime.uptime_ms);
    assert_eq!(
        report.runtime.coordination,
        report.debug_summary.coordination
    );
    assert_eq!(report.readiness.auth, report.runtime.auth);
    assert_eq!(
        report.runtime.capabilities,
        report.debug_summary.capabilities
    );
    assert_eq!(report.project, sp42_core::branding::PROJECT_NAME);
    assert_eq!(
        report.endpoints.len(),
        operator_endpoint_manifest(test_state().default_wiki_id()).len()
    );
    assert_eq!(report.readiness.operator_report_path, OPERATOR_REPORT_PATH);
    assert_eq!(report.runtime.operator_report_path, OPERATOR_REPORT_PATH);
    assert_eq!(
        report.bootstrap.source_report.file_name,
        ".env.wikimedia.local"
    );
}

#[test]
fn operator_endpoint_manifest_contains_core_endpoints() {
    let endpoints = operator_endpoint_manifest(test_state().default_wiki_id());
    assert!(
        endpoints
            .iter()
            .any(|entry| entry.path == OPERATOR_READINESS_PATH)
    );
    assert!(
        endpoints
            .iter()
            .any(|entry| entry.path == OPERATOR_REPORT_PATH)
    );
    assert!(endpoints.iter().any(|entry| entry.path == "/healthz"));
    assert!(
        endpoints
            .iter()
            .any(|entry| entry.path == "/operator/storage/layout/{wiki_id}")
    );
    assert!(endpoints.iter().all(|entry| entry.available));
}

#[tokio::test]
async fn public_reads_overlap_before_team_selection_and_notes_keep_their_order() {
    let state = test_state();
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let titles = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = titles.clone();
    let app = Router::new().fallback(
        move |axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>| {
            let barrier = barrier.clone();
            let recorded = recorded.clone();
            async move {
                let count = {
                    let mut titles = recorded.lock().unwrap();
                    titles.push(query["titles"].clone());
                    titles.len()
                };
                if count <= 3 {
                    barrier.wait().await;
                }
                StatusCode::FORBIDDEN
            }
        },
    );
    let (url, _server) = spawn_test_server(app).await;
    let client =
        crate::runtime_adapters::BearerHttpClient::new(state.http_client.clone(), "fixture".into());
    let mut config = state.wiki_registry.default_config();
    config.api_url = format!("{url}/api").parse().unwrap();
    let auth = crate::session_runtime::snapshot_status(&state, None);
    let capabilities = sp42_core::DevAuthCapabilityReport {
        username: Some("Fixture".into()),
        ..sp42_core::DevAuthCapabilityReport::default()
    };
    let context = tokio::time::timeout(
        Duration::from_secs(3),
        crate::storage_routes::load_live_operator_public_context(
            &state,
            &HeaderMap::new(),
            &config.wiki_id,
            &auth,
            &capabilities,
            &client,
            &config,
        ),
    )
    .await
    .expect("all three document reads must overlap");
    let titles = titles.lock().unwrap();
    assert_eq!(titles.len(), 4);
    assert!(titles[3].contains("core"), "{titles:?}");
    assert_eq!(context.notes.len(), 4);
    for (note, label) in context.notes.iter().zip([
        "Preferences document",
        "Team registry",
        "Default rule set",
        "Active team document",
    ]) {
        assert!(note.starts_with(label), "{note}");
    }
}

#[tokio::test]
async fn public_documents_share_logical_names_only_for_the_allowed_subset() {
    use crate::{
        PublicStorageDocumentRouteKind as Public, StorageDocumentKindInput as Kind,
        StorageDocumentRealmInput as Realm, StorageRoute,
    };

    let state = test_state();
    let headers = HeaderMap::new();
    let query = crate::LogicalStorageDocumentQuery {
        username: Some("Reviewer".into()),
        slug: Some("  sample  ".into()),
        ..Default::default()
    };
    for (public, realm, kind) in [
        (Public::Preferences, Realm::Personal, Kind::Preferences),
        (Public::Registry, Realm::Shared, Kind::Registry),
        (Public::Team, Realm::Shared, Kind::Team),
        (Public::RuleSet, Realm::Shared, Kind::RuleSet),
        (Public::AuditPeriod, Realm::Shared, Kind::AuditPeriod),
    ] {
        let logical = crate::resolve_storage_document(
            &state,
            &headers,
            "frwiki",
            StorageRoute::Logical(&realm, &kind),
            &query,
        )
        .await
        .expect("logical document");
        let projected = crate::storage_routes::resolve_public_storage_document(
            &state, &headers, "frwiki", &public, &query,
        )
        .await
        .expect("public subset");
        assert_eq!(logical, projected);
    }
    for restricted in [
        "training_dataset",
        "index",
        "queue",
        "labels",
        "profile",
        "workspace",
    ] {
        assert!(serde_json::from_value::<Public>(serde_json::json!(restricted)).is_err());
    }
    let missing_slug = crate::PublicStorageDocumentQuery {
        slug: Some("   ".into()),
        ..query
    };
    let error = crate::storage_routes::resolve_public_storage_document(
        &state,
        &headers,
        "frwiki",
        &Public::Team,
        &missing_slug,
    )
    .await
    .expect_err("slug required");
    assert_eq!(error, "slug is required for shared `Team` documents");
}

#[test]
fn oauth_grants_match_and_callback_keeps_the_pending_redirect() {
    let (_directory, path) = temp_local_env_file("WIKIMEDIA_CLIENT_APPLICATION_KEY=fixture\n");
    let mut state = test_state();
    state.local_oauth = LocalOAuthConfig::load_from_candidates([path]).expect("fixture");
    let login = crate::oauth_runtime::oauth_client_config_for_request(
        &state,
        "https://login.example.org",
        "frwiki",
    )
    .expect("login");
    let pending = crate::state::PendingOAuthLogin {
        wiki_id: "frwiki".into(),
        state: "state".into(),
        verifier: "verifier".into(),
        redirect_uri: "https://callback.example.org/original".into(),
        redirect_after_login: "/".into(),
        expires_at_ms: 10,
    };
    let callback =
        crate::oauth_runtime::oauth_client_config_from_pending(&state, &pending).expect("callback");
    assert_eq!(login.scopes, ["basic", "editpage", "patrol", "rollback"]);
    assert_eq!(login.scopes, callback.scopes);
    assert_eq!(
        login.redirect_uri.path(),
        sp42_core::routes::AUTH_CALLBACK_PATH
    );
    assert_eq!(callback.redirect_uri.as_str(), pending.redirect_uri);
}

#[test]
fn public_base_url_accepts_loopback_host() {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        axum::http::HeaderValue::from_static("127.0.0.1:8788"),
    );

    let base = crate::oauth_runtime::public_base_url(&headers, None)
        .expect("loopback host should be accepted");

    assert_eq!(base, "http://127.0.0.1:8788");
}

#[test]
fn public_base_url_rejects_non_local_host_without_override() {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        axum::http::HeaderValue::from_static("example.org"),
    );

    let error = crate::oauth_runtime::public_base_url(&headers, None)
        .expect_err("non-local host should be rejected");

    assert!(error.contains("SP42_PUBLIC_BASE_URL"));
}

#[derive(Default)]
struct VersionedLedger {
    content: Option<String>,
    revision: u64,
    appends: usize,
    rejection: Option<&'static str>,
}

impl VersionedLedger {
    fn read(&self) -> serde_json::Value {
        let page = if let Some(content) = &self.content {
            serde_json::json!({"title":"Ledger","revisions":[{
                "revid":self.revision,"slots":{"main":{"content":content}}
            }]})
        } else {
            serde_json::json!({"title":"Ledger","missing":true})
        };
        serde_json::json!({"query":{"pages":[page]}})
    }

    fn write(&mut self, form: &str) -> serde_json::Value {
        let text = decoded_form_field(form, "text").expect("ledger body");
        if self.content.is_none() {
            assert_eq!(decoded_form_field(form, "createonly").as_deref(), Some("1"));
        } else {
            self.appends += 1;
            let base = decoded_form_field(form, "baserevid").expect("CAS base");
            assert_eq!(base, self.revision.to_string());
            if let Some(code) = self.rejection {
                return serde_json::json!({"error":{"code":code}});
            }
            if self.appends == 1 {
                // A competing server committed an independent entry after this reader loaded.
                let mut envelope =
                    sp42_core::parse_wiki_storage_payload_envelope(&text).expect("ledger");
                envelope.data["document"]["entries"][0]["rev_id"] = serde_json::json!(11);
                let body = serde_json::to_string(&envelope).expect("external ledger");
                self.content = Some(format!("<!-- SP42:BEGIN -->\n{body}\n<!-- SP42:END -->"));
                self.revision += 1;
                return serde_json::json!({"error":{"code":"editconflict"}});
            }
        }
        self.revision += 1;
        self.content = Some(text);
        serde_json::json!({"edit":{"result":"Success","newrevid":self.revision}})
    }
}

async fn append_test_audit(
    state: &AppState,
    session: &crate::state::SessionSnapshot,
    rev_id: u64,
) -> Result<(), String> {
    let mut payload = inline_edit_request(None, Some("word".into()), Some("updated".into()));
    payload.rev_id = rev_id;
    let entry = ActionExecutionLogEntry {
        executed_at_ms: 10,
        wiki_id: payload.wiki_id.clone(),
        kind: payload.kind,
        rev_id,
        title: payload.title.clone(),
        target_user: None,
        summary: None,
        accepted: true,
        http_status: Some(200),
        api_code: None,
        retryable: false,
        warnings: vec![],
        result: Some("saved".into()),
        response_preview: None,
        error: None,
    };
    crate::storage_routes::append_public_audit_entry(
        state,
        &HeaderMap::new(),
        session,
        &payload,
        &entry,
    )
    .await
}

#[tokio::test]
async fn ten_audit_appends_merge_an_external_conflict_and_reject_a_missing_base() {
    let ledger = Arc::new(std::sync::Mutex::new(VersionedLedger::default()));
    let shared = ledger.clone();
    let mock = Router::new().fallback(
        move |headers: HeaderMap, uri: axum::http::Uri, form: String| {
            let shared = shared.clone();
            async move {
                assert_eq!(
                    headers[axum::http::header::AUTHORIZATION],
                    "Bearer test-token"
                );
                let mut ledger = shared.lock().expect("ledger");
                Json(
                    if uri
                        .query()
                        .is_some_and(|query| query.contains("meta=tokens"))
                    {
                        serde_json::json!({"query":{"tokens":{"csrftoken":"fixture"}}})
                    } else if form.is_empty() {
                        ledger.read()
                    } else {
                        ledger.write(&form)
                    },
                )
            }
        },
    );
    let (base, server) = spawn_test_server(mock).await;
    let mut state = test_state();
    state.capability_targets.api_url = Some(format!("{base}/w/api.php"));
    let id = install_edit_session(&state).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::COOKIE,
        session_cookie_header(&id).parse().expect("cookie"),
    );
    headers.insert(CSRF_HEADER_NAME, "csrf-token".parse().expect("csrf"));
    let session = crate::session_runtime::require_session_csrf(&state, &headers)
        .await
        .expect("verified");
    state.sessions.write().await.clear();
    let context = crate::wiki_context_for_token(&state, "frwiki", session.access_token.clone())
        .expect("pinned");
    assert_eq!(
        crate::required_csrf_token(&context)
            .await
            .expect("authenticated"),
        "fixture"
    );
    let results =
        futures::future::join_all((1..=10).map(|rev| append_test_audit(&state, &session, rev)))
            .await;
    for result in results {
        result.expect("committed");
    }
    {
        let mut ledger = ledger.lock().expect("ledger");
        assert_eq!(ledger.appends, 11);
        let envelope =
            sp42_core::parse_wiki_storage_payload_envelope(ledger.content.as_ref().expect("saved"))
                .expect("ledger");
        let mut ids = envelope.data["document"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["rev_id"].as_u64().expect("revision"))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, (1..=11).collect::<Vec<_>>());
        ledger.revision = 0;
    }
    let error = append_test_audit(&state, &session, 12)
        .await
        .expect_err("missing base");
    assert!(error.contains("base revision"));
    assert_eq!(ledger.lock().expect("ledger").appends, 11);
    // Retry an explicit revision conflict twice. Any other rejection stops immediately.
    for (code, expected_writes) in [("editconflict", 3), ("maxlag", 1)] {
        let start = {
            let mut ledger = ledger.lock().expect("ledger");
            ledger.revision = 12;
            ledger.rejection = Some(code);
            ledger.appends
        };
        append_test_audit(&state, &session, 12)
            .await
            .expect_err("rejected");
        assert_eq!(
            ledger.lock().expect("ledger").appends - start,
            expected_writes
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn action_history_route_returns_recorded_entries() {
    let state = test_state();
    let session_id = "session-history".to_string();
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        session_id.clone(),
        StoredSession {
            username: "Example".to_string(),
            scopes: vec!["patrol".to_string()],
            access_token: "secret".to_string(),
            refresh_token: None,
            upstream_access_expires_at_ms: None,
            bridge_mode: "manual-dev-token".to_string(),
            csrf_token: "csrf-token".to_string(),
            created_at_ms,
            last_seen_at_ms: created_at_ms,
            capability_cache: Arc::default(),
            action_history: vec![
                ActionExecutionLogEntry {
                    executed_at_ms: 10,
                    wiki_id: "frwiki".to_string(),
                    kind: sp42_core::SessionActionKind::Rollback,
                    rev_id: 123_456,
                    title: Some("Example".to_string()),
                    target_user: Some("Bob".to_string()),
                    summary: Some("undo".to_string()),
                    accepted: true,
                    http_status: Some(200),
                    api_code: None,
                    retryable: false,
                    warnings: vec!["rollback warning".to_string()],
                    result: Some("rollback=true".to_string()),
                    response_preview: Some("{\"ok\":true}".to_string()),
                    error: None,
                },
                ActionExecutionLogEntry {
                    executed_at_ms: 11,
                    wiki_id: "frwiki".to_string(),
                    kind: sp42_core::SessionActionKind::Patrol,
                    rev_id: 123_457,
                    title: None,
                    target_user: None,
                    summary: None,
                    accepted: false,
                    http_status: Some(502),
                    api_code: Some("maxlag".to_string()),
                    retryable: true,
                    warnings: Vec::new(),
                    result: None,
                    response_preview: None,
                    error: Some("wiki action failed".to_string()),
                },
            ],
        },
    );

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("{ACTION_HISTORY_PATH}?limit=1"))
                .header("cookie", format!("sp42_dev_session={session_id}"))
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("history request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let history: ActionExecutionHistoryReport =
        serde_json::from_slice(&body).expect("history should parse");

    assert!(history.authenticated);
    assert_eq!(history.session_id.as_deref(), Some(session_id.as_str()));
    assert_eq!(history.entries.len(), 1);
    assert_eq!(history.entries[0].rev_id, 123_457);
    assert!(!history.entries[0].accepted);
}

#[tokio::test]
async fn action_status_route_returns_shell_feedback() {
    let state = test_state();
    let session_id = "session-status".to_string();
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        session_id.clone(),
        StoredSession {
            username: "Example".to_string(),
            scopes: vec!["rollback".to_string()],
            access_token: "secret".to_string(),
            refresh_token: None,
            upstream_access_expires_at_ms: None,
            bridge_mode: "manual-dev-token".to_string(),
            csrf_token: "csrf-token".to_string(),
            created_at_ms,
            last_seen_at_ms: created_at_ms,
            capability_cache: Arc::default(),
            action_history: vec![ActionExecutionLogEntry {
                executed_at_ms: 10,
                wiki_id: "frwiki".to_string(),
                kind: sp42_core::SessionActionKind::Patrol,
                rev_id: 444,
                title: None,
                target_user: None,
                summary: Some("patched".to_string()),
                accepted: true,
                http_status: Some(200),
                api_code: None,
                retryable: false,
                warnings: vec!["already patrolled".to_string()],
                result: Some("patrol=true".to_string()),
                response_preview: Some("{\"status\":\"ok\"}".to_string()),
                error: None,
            }],
        },
    );

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(ACTION_STATUS_PATH)
                .header("cookie", format!("sp42_dev_session={session_id}"))
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("status request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: ActionExecutionStatusReport =
        serde_json::from_slice(&body).expect("status should parse");

    assert!(status.authenticated);
    assert_eq!(status.total_actions, 1);
    assert_eq!(status.successful_actions, 1);
    assert_eq!(status.failed_actions, 0);
    assert_eq!(status.retryable_failures, 0);
    assert!(status.last_execution.is_some());
    assert!(
        status
            .shell_feedback
            .iter()
            .any(|line| line.contains("action(s) recorded"))
    );
    assert!(
        status
            .shell_feedback
            .iter()
            .any(|line| line.contains("Latest response excerpt"))
    );
    assert!(
        status
            .shell_feedback
            .iter()
            .any(|line| line.contains("patrol=true"))
    );
}

#[tokio::test]
async fn ten_probes_share_each_cold_read_and_retry_after_failed_refresh() {
    let calls = Arc::new(AtomicU64::new(0));
    let count = calls.clone();
    let app = Router::new()
        .route("/profile", get(move || {
            let call = count.fetch_add(1, Ordering::SeqCst);
            async move {
                if call == 1 {
                    return (StatusCode::BAD_REQUEST, Json(serde_json::Value::Null));
                }
                (StatusCode::OK, Json(serde_json::json!({
                    "username":"Schiste","grants":["basic","editpage","patrol","rollback"]
                })))
            }
        }))
        .route("/api", get(|axum::extract::Query(params): axum::extract::Query<HashMap<String,String>>| async move {
            Json(mock_api_response(&params))
        }));
    let (url, _server) = spawn_test_server(app).await;
    let mut state = test_state();
    state.capability_targets = CapabilityProbeTargets {
        profile_url: format!("{url}/profile"),
        api_url: Some(format!("{url}/api")),
    };
    let id = install_session(
        &state,
        None,
        test_session("Schiste", "private", state.clock.now_ms()),
    )
    .await
    .unwrap();
    let session =
        crate::session_runtime::session_snapshot_and_count(&state, Some(id.clone()), false)
            .await
            .0
            .unwrap();
    let probe = |force| crate::capability_report_for_session(&state, &session, "frwiki", force);
    let first = futures::future::join_all((0..10).map(|_| probe(false))).await;
    assert!(
        first
            .iter()
            .all(|report| report.capabilities.editing.can_edit)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let failed = futures::future::join_all((0..10).map(|_| probe(true))).await;
    assert!(failed.iter().all(|report| report.error.is_some()));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(probe(false).await.capabilities.editing.can_edit);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    state.sessions.write().await.remove(&id);
    assert!(probe(false).await.error.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn capability_route_uses_injected_targets() {
    let (_directory, local_env_path) = temp_local_env_file(
        "WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\nWIKIMEDIA_CLIENT_APPLICATION_SECRET=client-secret\nWIKIMEDIA_ACCESS_TOKEN=token-value\n",
    );
    let (profile_base, server) = mock_capability_server().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::load_from_candidates([local_env_path.clone()])
            .expect("load local credential fixture"),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime-capability"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
            api_url: Some(format!("{profile_base}/w/api.php")),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/dev/auth/capabilities/frwiki")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("capabilities request should succeed");

    server.stop().await;

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let report: sp42_core::DevAuthCapabilityReport =
        serde_json::from_slice(&body).expect("capability report should parse");

    assert!(report.checked);
    assert_eq!(report.wiki_id, "frwiki");
    assert!(report.capabilities.read.can_authenticate);
    assert!(report.capabilities.moderation.can_patrol);
    assert!(report.capabilities.moderation.can_rollback);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("Capability probe verified"))
    );
}

#[tokio::test]
async fn live_operator_route_returns_canonical_operator_contract() {
    let (_directory, local_env_path) = temp_local_env_file(
        "WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\nWIKIMEDIA_CLIENT_APPLICATION_SECRET=client-secret\nWIKIMEDIA_ACCESS_TOKEN=token-value\n",
    );
    let (profile_base, server) = mock_capability_server().await;
    let runtime_root = unique_test_temp_path("sp42-live-operator-runtime");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::load_from_candidates([local_env_path])
            .expect("load local credential fixture"),
        runtime_storage_root: runtime_root.clone(),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
            api_url: Some(format!("{profile_base}/w/api.php")),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/live/frwiki?limit=1")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("live operator request should succeed");

    server.stop().await;

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let view: sp42_patrol::LiveOperatorView =
        serde_json::from_slice(&body).expect("live operator view should parse");

    assert_eq!(view.wiki_id, "frwiki");
    assert_eq!(view.query.limit, 1);
    assert_eq!(view.queue.len(), 1);
    assert!(view.review_workbench.is_some());
    assert!(view.backlog_status.is_some());
    assert!(view.stream_status.is_some());
    assert!(view.diff.is_some());
    assert!(view.capabilities.checked);
    assert!(view.backend.bootstrap_ready.is_enabled());
    assert!(!view.telemetry.phase_timings.is_empty());
    assert_eq!(
        view.action_preflight.recommended_kind,
        Some(SessionActionKind::Patrol)
    );
    assert!(
        view.action_preflight
            .recommendations
            .iter()
            .any(|entry| entry.available && entry.recommended)
    );
    assert!(
        view.debug_snapshot
            .summary_lines
            .iter()
            .any(|line| line.contains("queue_depth"))
    );
    assert!(
        view.notes
            .iter()
            .any(|line| line.contains("Persistent backlog checkpoint"))
    );

    let _ = std::fs::remove_dir_all(runtime_root);
}

#[tokio::test]
async fn live_operator_route_surfaces_cached_backlog_state() {
    let (_directory, local_env_path) = temp_local_env_file(
        "WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\nWIKIMEDIA_CLIENT_APPLICATION_SECRET=client-secret\nWIKIMEDIA_ACCESS_TOKEN=token-value\n",
    );
    let (profile_base, server) = mock_capability_server().await;
    let runtime_root = unique_test_temp_path("sp42-live-operator-runtime-persist");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::load_from_candidates([local_env_path])
            .expect("load local credential fixture"),
        runtime_storage_root: runtime_root.clone(),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
            api_url: Some(format!("{profile_base}/w/api.php")),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };

    let router = build_router(state);
    let first = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/live/frwiki?limit=1")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("first live operator request should succeed");
    assert_eq!(first.status(), StatusCode::OK);
    let first_body = to_bytes(first.into_body(), usize::MAX)
        .await
        .expect("first response body should read");
    let first_view: sp42_patrol::LiveOperatorView =
        serde_json::from_slice(&first_body).expect("first live operator view should parse");

    let second = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/live/frwiki?limit=1&min_score=0")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("second live operator request should succeed");
    assert_eq!(second.status(), StatusCode::OK);

    server.stop().await;

    let second_body = to_bytes(second.into_body(), usize::MAX)
        .await
        .expect("second response body should read");
    let second_view: sp42_patrol::LiveOperatorView =
        serde_json::from_slice(&second_body).expect("second live operator view should parse");

    assert_eq!(first_view.queue[0].event.title, "Live route sample");
    assert_eq!(
        first_view
            .backlog_status
            .as_ref()
            .and_then(|status| status.next_continue.as_deref()),
        Some("20260324010202|456")
    );
    assert_eq!(second_view.queue[0].event.title, "Live route sample");
    assert_eq!(
        second_view
            .backlog_status
            .as_ref()
            .and_then(|status| status.next_continue.as_deref()),
        Some("20260324010202|456")
    );

    let _ = std::fs::remove_dir_all(runtime_root);
}

#[tokio::test]
async fn operator_runtime_failures_do_not_reveal_storage_paths() {
    let state = test_state();
    let file = state.runtime_storage_root.clone();
    std::fs::write(&file, "not a directory").expect("fixture");
    let result = crate::runtime_status::operator_runtime_inspection(&state, "frwiki").await;
    std::fs::remove_file(file).expect("remove fixture");
    assert_eq!(
        result.expect_err("bad checkpoint path"),
        "backlog runtime init failed"
    );
}

#[tokio::test]
async fn selected_missing_pair_is_read_once_alongside_risk() {
    let state = test_state();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let calls = Arc::new(AtomicU64::new(0));
    let count = calls.clone();
    let app = Router::new().fallback(move |request: axum::extract::Request| {
        let barrier = barrier.clone();
        let count = count.clone();
        async move {
            let index = count.fetch_add(1, Ordering::SeqCst);
            if index < 2 {
                barrier.wait().await;
            }
            if request.uri().path() == "/risk" {
                Json(serde_json::json!({"probability": 0.75}))
            } else {
                Json(serde_json::json!({"query":{"pages":[]}}))
            }
        }
    });
    let (url, _server) = spawn_test_server(app).await;
    let mut config = state.wiki_registry.default_config();
    config.liftwing_url = Some(format!("{url}/risk").parse().unwrap());
    config.api_url = format!("{url}/api").parse().unwrap();
    let event = sp42_live::StreamIngestor::from_config(&config)
        .ingest(include_str!(
            "../../../fixtures/frwiki_recentchange_edit.json"
        ))
        .unwrap()
        .unwrap();
    let queue = sp42_core::build_ranked_queue([event], &config.scoring).unwrap();
    let auth = crate::session_runtime::snapshot_status(&state, None);
    let _peer = state.coordination.connect_client(&config.wiki_id).await;
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        crate::live_queue::load_selected_review_state(
            &state,
            0,
            &config.wiki_id,
            &config,
            &crate::state::RevisionAccess::fixture(),
            &auth,
            queue.first(),
        ),
    )
    .await
    .expect("risk and diff must overlap")
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(result.scoring_context.unwrap().liftwing_risk, Some(0.75));
    assert!(result.diff.is_none() && result.media_diff.is_none());
    assert!(result.coordination_state.is_some());
    assert_eq!(
        result.coordination_room.as_ref(),
        result.readiness.coordination.rooms.first()
    );
}

#[tokio::test]
async fn entity_labels_are_requested_once_by_content_only_with_raw_id_fallback() {
    use crate::revision_artifacts::{
        fetch_revision_content_diff_by_ids, fetch_revision_diff_by_ids,
        fetch_revision_media_diff_by_ids,
    };
    let state = test_state();
    let revisions = Arc::new(AtomicU64::new(0));
    let labels = Arc::new(AtomicU64::new(0));
    let reads = revisions.clone();
    let lookups = labels.clone();
    let app = Router::new().fallback(
        move |axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>| {
            let reads = reads.clone();
            let lookups = lookups.clone();
            async move {
                if query["action"] == "wbgetentities" {
                    assert_eq!(query["ids"], "P31");
                    assert_eq!(query["props"], "labels");
                    if lookups.fetch_add(1, Ordering::SeqCst) == 1 {
                        // A transient failure permits raw IDs and retry on the next request.
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::Value::Null),
                        );
                    }
                    return (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "entities":{"P31":{"labels":{"en":{"value":"instance of"}}}}
                        })),
                    );
                }
                reads.fetch_add(1, Ordering::SeqCst);
                let content = serde_json::json!({
                    "id":"Q42", "claims":{"P31":[{"mainsnak":{"snaktype":"novalue"}}]}
                });
                let revision = serde_json::json!({
                    "revid":query["revids"].parse::<u64>().unwrap(),
                    "slots":{"main":{"contentmodel":"wikibase-item","content":content.to_string()}}
                });
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "query":{"pages":[{"revisions":[revision]}]}
                    })),
                )
            }
        },
    );
    let (url, _server) = spawn_test_server(app).await;
    let mut config = state.wiki_registry.default_config();
    config.api_url = format!("{url}/api").parse().unwrap();
    assert!(
        fetch_revision_diff_by_ids(
            &state,
            &crate::state::RevisionAccess::fixture(),
            &config,
            1,
            0
        )
        .await
        .unwrap()
        .is_some()
    );
    assert!(
        fetch_revision_media_diff_by_ids(
            &state,
            &crate::state::RevisionAccess::fixture(),
            &config,
            1,
            0
        )
        .await
        .unwrap()
        .is_none()
    );
    assert_eq!(labels.load(Ordering::SeqCst), 0);
    let access = crate::state::RevisionAccess::fixture();
    let read = |rev| fetch_revision_content_diff_by_ids(&state, &access, &config, rev, 0);
    let (first, second) = tokio::join!(read(1), read(1));
    assert_eq!(first, second);
    let Some(sp42_core::ContentDiffReport::Entity { diff }) = first.unwrap() else {
        panic!("expected an entity report");
    };
    assert!(diff.sections[0].rows[0].text.contains("instance of"));
    assert_eq!(revisions.load(Ordering::SeqCst), 1);
    assert_eq!(labels.load(Ordering::SeqCst), 1);
    let Some(sp42_core::ContentDiffReport::Entity { diff }) = read(2).await.unwrap() else {
        panic!("failed label lookup must still return an entity report");
    };
    assert!(diff.sections[0].rows[0].text.contains("P31"));
    assert_eq!(labels.load(Ordering::SeqCst), 2);
    let Some(sp42_core::ContentDiffReport::Entity { diff }) = read(2).await.unwrap() else {
        panic!("the next request should retry failed enrichment");
    };
    assert!(diff.sections[0].rows[0].text.contains("instance of"));
    assert_eq!(labels.load(Ordering::SeqCst), 3);
    assert_eq!(revisions.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn revision_fills_are_per_login_and_purged_on_rotation_or_expiry() {
    let calls = Arc::new(AtomicU64::new(0));
    let observed = calls.clone();
    let app = Router::new().fallback(
        move |headers: HeaderMap,
              axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>| {
            let observed = observed.clone();
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                let token = headers.get("authorization").unwrap().to_str().unwrap();
                if token == "Bearer denied" {
                    return (StatusCode::FORBIDDEN, Json(serde_json::Value::Null));
                }
                let response = if query.contains_key("oldid") {
                    serde_json::json!({"parse":{"text":"visible"}})
                } else {
                    mock_api_response(&query)
                };
                (StatusCode::OK, Json(response))
            }
        },
    );
    let (url, _server) = spawn_test_server(app).await;
    let mut state = test_state();
    state.clock = Arc::new(sp42_types::FixedClock::new(0));
    state.capability_targets.api_url = Some(format!("{url}/api"));
    let first = install_session(&state, None, test_session("A", "ok", 0))
        .await
        .unwrap();
    let second = install_session(&state, None, test_session("B", "denied", 0))
        .await
        .unwrap();
    let headers = |id: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            session_cookie_header(id).parse().unwrap(),
        );
        headers
    };
    let hunk = |id: &str| {
        crate::revision_artifacts::get_rendered_hunk_preview(
            axum::extract::Path(("frwiki".into(), 123_456, 123_455, 0)),
            axum::extract::State(state.clone()),
            headers(id),
        )
    };
    let pair = |id: &str| {
        crate::revision_artifacts::get_revision_diff(
            axum::extract::Path(("frwiki".into(), 123_456, 123_455)),
            axum::extract::State(state.clone()),
            headers(id),
        )
    };
    let (hunks, pairs, denied) = tokio::join!(
        futures::future::join_all((0..10).map(|_| hunk(&first))),
        futures::future::join_all((0..10).map(|_| pair(&first))),
        futures::future::join_all((0..10).map(|_| hunk(&second))),
    );
    assert!(hunks.iter().chain(&pairs).all(Result::is_ok));
    assert!(denied.iter().all(Result::is_err));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        4,
        "one pair, two sides, one refusal"
    );
    assert!(hunk(&first).await.is_ok());
    assert!(hunk(&second).await.is_err());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        5,
        "only the failure is retried"
    );
    assert_eq!(state.revisions.pairs.entries.lock().unwrap().len(), 1);
    assert_eq!(state.revisions.hunks.entries.lock().unwrap().len(), 1);
    let next = install_session(&state, Some(first.clone()), test_session("A", "ok", 0))
        .await
        .unwrap();
    assert!(state.revisions.pairs.entries.lock().unwrap().is_empty());
    assert!(state.revisions.hunks.entries.lock().unwrap().is_empty());
    assert!(pair(&next).await.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    state.sessions.write().await.expire(30 * 60 * 1000);
    assert!(state.revisions.pairs.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejected_grant_fences_warm_entity_enrichment_for_all_waiters() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let started = gate.clone();
    let ready = release.clone();
    let app = Router::new().fallback(
        move |axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>| {
            let (started, ready) = (started.clone(), ready.clone());
            async move {
                if query["action"] == "wbgetentities" {
                    started.notify_one();
                    ready.notified().await;
                    return Json(serde_json::json!({"entities":{"P31":{"labels":{"en":{"value":"label"}}}}}));
                }
                let content = serde_json::json!({
                    "id":"Q42", "claims":{"P31":[{"mainsnak":{"snaktype":"novalue"}}]}
                });
                Json(serde_json::json!({
                    "query":{"pages":[{"revisions":[{
                        "revid":1,
                        "slots":{"main":{"contentmodel":"wikibase-item","content":content.to_string()}}
                    }]}]}
                }))
            }
        },
    );
    let (url, _server) = spawn_test_server(app).await;
    let state = test_state();
    let id = install_edit_session(&state).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::COOKIE,
        session_cookie_header(&id).parse().unwrap(),
    );
    // Resolve the same owner the live queue uses and prewarm just the text.
    let (_, access) = crate::live_queue::load_live_operator_bootstrap(&state, &headers, "frwiki")
        .await
        .unwrap();
    let config = wiki_config_for_backend(&url);
    crate::revision_artifacts::fetch_revision_diff_by_ids(&state, &access, &config, 1, 0)
        .await
        .unwrap()
        .unwrap();
    let lookups = futures::future::join_all((0..10).map(|_| {
        crate::revision_artifacts::fetch_revision_content_diff_by_ids(
            &state, &access, &config, 1, 0,
        )
    }));
    let revoke = async {
        gate.notified().await;
        access.owner.as_ref().unwrap().invalidate(&config.wiki_id);
        release.notify_one();
    };
    let (responses, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(lookups, revoke)
    })
    .await
    .unwrap();
    assert!(responses.iter().all(Result::is_err));
    assert!(state.revisions.pairs.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logout_fences_a_delayed_revision_fill() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let started = gate.clone();
    let ready = release.clone();
    let app = Router::new().fallback(move || {
        let (started, ready) = (started.clone(), ready.clone());
        async move {
            started.notify_one();
            ready.notified().await;
            Json(mock_revisions_response("Page", false, false))
        }
    });
    let (url, _server) = spawn_test_server(app).await;
    let state = test_state();
    let id = install_session(
        &state,
        None,
        test_session("A", "fixture", state.clock.now_ms()),
    )
    .await
    .unwrap();
    let session =
        crate::session_runtime::session_snapshot_and_count(&state, Some(id.clone()), true)
            .await
            .0;
    let config = wiki_config_for_backend(&url);
    let access =
        crate::state::RevisionAccess::resolve(&state, session.as_ref(), &config.wiki_id).unwrap();
    let request = crate::revision_artifacts::fetch_revision_diff_by_ids(
        &state, &access, &config, 123_456, 123_455,
    );
    let logout = async {
        gate.notified().await;
        state.sessions.write().await.remove(&id);
        release.notify_one();
    };
    let (response, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(request, logout)
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap_err(), "revision access expired");
    assert!(state.revisions.pairs.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rendered_hunk_requests_overlap_and_keep_revision_order() {
    let state = test_state();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let app = Router::new().fallback(
        move |axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>| {
            let barrier = barrier.clone();
            async move {
                if let Some(oldid) = query.get("oldid") {
                    barrier.wait().await;
                    Json(serde_json::json!({"parse":{"text":oldid}}))
                } else {
                    Json(mock_api_response(&query))
                }
            }
        },
    );
    let (url, _server) = spawn_test_server(app).await;
    let mut config = state.wiki_registry.default_config();
    config.api_url = format!("{url}/api").parse().unwrap();
    let preview = tokio::time::timeout(
        Duration::from_secs(3),
        crate::revision_artifacts::fetch_rendered_hunk_preview_by_ids(
            &state,
            &crate::state::RevisionAccess::fixture(),
            &config,
            123_456,
            123_455,
            0,
        ),
    )
    .await
    .expect("before and after must overlap")
    .unwrap()
    .unwrap();
    assert_eq!(preview.before.html(), "123455");
    assert_eq!(preview.after.html(), "123456");
}

#[tokio::test]
async fn selected_scoring_failure_is_not_an_absent_score() {
    let state = test_state();
    let mut config = state.wiki_registry.default_config();
    config.liftwing_url = None;
    let mut event = sp42_live::StreamIngestor::from_config(&config)
        .ingest(include_str!(
            "../../../fixtures/frwiki_recentchange_edit.json"
        ))
        .expect("valid event")
        .expect("unfiltered event");
    event.old_rev_id = None;
    let queue = sp42_core::build_ranked_queue([event], &config.scoring).expect("valid score");
    config.scoring.base_score = 10;
    config.scoring.max_score = 9;
    let headers = axum::http::HeaderMap::new();
    let auth = crate::session_runtime::current_status(&state, &headers, false).await;
    let result = crate::live_queue::load_selected_review_state(
        &state,
        0,
        &config.wiki_id,
        &config,
        &crate::state::RevisionAccess::fixture(),
        &auth,
        queue.first(),
    )
    .await;
    assert!(matches!(result, Err(error) if error.starts_with("selected edit scoring failed")));
}

#[tokio::test]
async fn operator_runtime_route_reports_persisted_checkpoints() {
    let state = test_state();
    let runtime_root = state.runtime_storage_root.clone();
    let storage = FileStorage::new(runtime_root.clone());
    storage
        .set(
            "recentchanges.rccontinue.frwiki".to_string(),
            b"20260324010202|456".to_vec(),
        )
        .await
        .expect("backlog checkpoint should persist");
    storage
        .set(
            "stream.last_event_id.frwiki".to_string(),
            b"event-99".to_vec(),
        )
        .await
        .expect("stream checkpoint should persist");

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/runtime/frwiki")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("runtime inspection request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let inspection: OperatorRuntimeInspection =
        serde_json::from_slice(&body).expect("runtime inspection should parse");

    assert_eq!(inspection.wiki_id, "frwiki");
    assert_eq!(
        inspection.backlog.next_continue.as_deref(),
        Some("20260324010202|456")
    );
    assert_eq!(inspection.stream_last_event_id.as_deref(), Some("event-99"));

    let _ = std::fs::remove_dir_all(runtime_root);
}

#[tokio::test]
async fn operator_storage_layout_route_returns_canonical_plan() {
    let router = build_router(test_state());
    let response = router
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!(
                        "{OPERATOR_STORAGE_LAYOUT_PATH}/frwiki?username=Schiste&shared_owner_username=Schiste"
                    ))
                    .body(Body::empty())
                    .expect("request should build"),
            )
            .await
            .expect("storage layout request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let view: OperatorStorageLayoutView =
        serde_json::from_slice(&body).expect("storage layout should parse");

    assert_eq!(view.plan.personal_root.title, "User:Schiste/SP42");
    assert_eq!(
        view.plan.shared_root.title,
        "User:Schiste/SP42/frwiki/Registry"
    );
    assert!(
        view.personal_index_page
            .contains("[[User:Schiste/SP42/Profile]]")
    );
    assert_eq!(view.sample_document_pages.len(), 3);
}

#[tokio::test]
async fn logical_storage_document_route_resolves_profile_page() {
    let (profile_base, server) = mock_capability_server().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::default(),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime-logical-storage-route"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            api_url: Some(format!("{profile_base}/w/api.php")),
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };
    let current_ms = state.clock.now_ms();
    let session_id = install_session(
        &state,
        None,
        StoredSession {
            username: "Schiste".to_string(),
            scopes: vec!["basic".to_string(), "patrol".to_string()],
            access_token: "token-value".to_string(),
            refresh_token: None,
            upstream_access_expires_at_ms: Some(current_ms + 60_000),
            bridge_mode: "oauth".to_string(),
            csrf_token: "csrf-token".to_string(),
            created_at_ms: current_ms,
            last_seen_at_ms: current_ms,
            capability_cache: Arc::default(),
            action_history: Vec::new(),
        },
    )
    .await
    .expect("install fresh session");

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/storage/logical/frwiki/personal/profile?username=Schiste")
                .header(
                    axum::http::header::COOKIE,
                    format!("{SESSION_COOKIE_NAME}={session_id}"),
                )
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("logical storage request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let view: crate::LogicalStorageDocumentView =
        serde_json::from_slice(&body).expect("logical storage view should parse");

    assert_eq!(view.document.title, "User:Schiste/SP42/Profile");
    assert_eq!(view.loaded.title, "User:Schiste/SP42/Profile");
    assert!(view.loaded.exists);

    server.stop().await;
}

#[tokio::test]
async fn public_storage_document_route_returns_typed_preferences() {
    let (profile_base, server) = mock_capability_server().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::default(),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime-public-storage-route"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            api_url: Some(format!("{profile_base}/w/api.php")),
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };
    let current_ms = state.clock.now_ms();
    let session_id = install_session(
        &state,
        None,
        StoredSession {
            username: "Schiste".to_string(),
            scopes: vec!["basic".to_string(), "patrol".to_string()],
            access_token: "token-value".to_string(),
            refresh_token: None,
            upstream_access_expires_at_ms: Some(current_ms + 60_000),
            bridge_mode: "oauth".to_string(),
            csrf_token: "csrf-token".to_string(),
            created_at_ms: current_ms,
            last_seen_at_ms: current_ms,
            capability_cache: Arc::default(),
            action_history: Vec::new(),
        },
    )
    .await
    .expect("install fresh session");

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/operator/storage/public/frwiki/preferences?username=Schiste")
                .header(
                    axum::http::header::COOKIE,
                    format!("{SESSION_COOKIE_NAME}={session_id}"),
                )
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("public storage request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let view: crate::PublicStorageDocumentView =
        serde_json::from_slice(&body).expect("public storage view should parse");

    assert_eq!(view.document.title, "User:Schiste/SP42/Preferences");
    assert_eq!(view.loaded.title, "User:Schiste/SP42/Preferences");
    assert!(matches!(
        view.payload,
        crate::PublicStorageDocumentData::Preferences(_)
    ));

    server.stop().await;
}

#[tokio::test]
async fn bootstrap_derives_username_and_scopes_from_validated_token() {
    let (_directory, local_env_path) = temp_local_env_file(
        "WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\nWIKIMEDIA_CLIENT_APPLICATION_SECRET=client-secret\nWIKIMEDIA_ACCESS_TOKEN=token-value\n",
    );
    let (profile_base, server) = mock_capability_server().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let state = AppState {
        operations: Arc::default(),
        capability_cache: Arc::default(),
        sessions: Arc::default(),
        pending_oauth_logins: Arc::default(),
        revisions: Arc::default(),
        http_client: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent(sp42_core::branding::USER_AGENT)
            .build()
            .expect("reqwest client should build"),
        local_oauth: LocalOAuthConfig::load_from_candidates([local_env_path])
            .expect("load local credential fixture"),
        runtime_storage_root: unique_test_temp_path("sp42-server-runtime-bootstrap"),
        ingestion_supervisor: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        capability_targets: CapabilityProbeTargets {
            profile_url: format!("{profile_base}/oauth2/resource/profile"),
            api_url: Some(format!("{profile_base}/w/api.php")),
        },
        clock: clock.clone(),
        coordination: CoordinationRegistry::new(clock),
        shutdown: crate::shutdown::Shutdown::default(),
        review_sessions: crate::review_routes::new_review_session_store(),
        deployment: test_deployment(),
        verification: None,
        wiki_registry: test_wiki_registry(),
        wikitext_editor: test_wikitext_editor(),
        next_client_id: Arc::new(AtomicU64::new(1)),
        started_at: Instant::now(),
    };

    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dev/auth/session/bootstrap")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "username": "",
                        "scopes": [],
                        "expires_at_ms": null
                    })
                    .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("bootstrap request should succeed");

    server.stop().await;

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let status: sp42_core::DevAuthSessionStatus =
        serde_json::from_slice(&body).expect("status should parse");

    assert!(status.authenticated);
    assert_eq!(status.username.as_deref(), Some("Schiste"));
    assert_eq!(
        status.scopes,
        vec![
            "basic".to_string(),
            "editpage".to_string(),
            "patrol".to_string(),
            "rollback".to_string()
        ]
    );
    assert_eq!(status.bridge_mode, "local-env-token");
    assert!(status.expires_at_ms.is_some());
}

#[tokio::test]
async fn bootstrap_rejects_caller_supplied_identity_scope_and_expiry() {
    let router = build_router(test_state());
    for payload in [
        serde_json::json!({
            "username": "Alice",
            "scopes": [],
            "expires_at_ms": null
        }),
        serde_json::json!({
            "username": "",
            "scopes": ["rollback"],
            "expires_at_ms": null
        }),
        serde_json::json!({
            "username": "",
            "scopes": [],
            "expires_at_ms": 42
        }),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/dev/auth/session/bootstrap")
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .expect("request should build"),
            )
            .await
            .expect("bootstrap request should succeed");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn coordination_snapshot_route_is_available() {
    let state = test_state();
    let _client = state.coordination.connect_client("frwiki").await;
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/coordination/rooms")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("coordination request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let snapshot: sp42_coordination::CoordinationSnapshot =
        serde_json::from_slice(&body).expect("snapshot should parse");

    assert_eq!(snapshot.rooms.len(), 1);
    assert_eq!(snapshot.rooms[0].wiki_id, "frwiki");
    assert_eq!(snapshot.rooms[0].connected_clients, 1);
    assert_eq!(snapshot.rooms[0].published_messages, 0);
}

#[tokio::test]
async fn coordination_inspections_route_is_available() {
    let state = test_state();
    let payload = sp42_coordination::encode_message(
        &sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            actor: "Alice".to_string(),
        }),
    )
    .expect("message should encode");
    state
        .coordination
        .publish(
            "frwiki",
            crate::coordination::CoordinationEnvelope {
                sender_id: 1,
                payload: payload.into(),
            },
        )
        .await;
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/coordination/inspections")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("inspection request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let inspections: RoomInspectionCollection =
        serde_json::from_slice(&body).expect("inspection collection should parse");

    assert_eq!(inspections.rooms.len(), 1);
    assert_eq!(inspections.rooms[0].room.wiki_id, "frwiki");
    assert_eq!(
        inspections.rooms[0]
            .state
            .as_ref()
            .map(|state| state.claims.len()),
        Some(1)
    );
}

#[tokio::test]
async fn coordination_room_state_route_is_available() {
    let state = test_state();
    let payload = sp42_coordination::encode_message(
        &sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            actor: "Alice".to_string(),
        }),
    )
    .expect("message should encode");
    state
        .coordination
        .publish(
            "frwiki",
            crate::coordination::CoordinationEnvelope {
                sender_id: 1,
                payload: payload.into(),
            },
        )
        .await;
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/coordination/rooms/frwiki")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("coordination room request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let summary: sp42_coordination::CoordinationStateSummary =
        serde_json::from_slice(&body).expect("room summary should parse");

    assert_eq!(summary.wiki_id, "frwiki");
    assert_eq!(summary.claims.len(), 1);
}

#[tokio::test]
async fn coordination_room_inspection_route_is_available() {
    let state = test_state();
    let payload = sp42_coordination::encode_message(
        &sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            actor: "Alice".to_string(),
        }),
    )
    .expect("message should encode");
    state
        .coordination
        .publish(
            "frwiki",
            crate::coordination::CoordinationEnvelope {
                sender_id: 1,
                payload: payload.into(),
            },
        )
        .await;
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/coordination/rooms/frwiki/inspection")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("room inspection request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let report: CoordinationRoomInspection =
        serde_json::from_slice(&body).expect("room inspection should parse");

    assert_eq!(report.room.wiki_id, "frwiki");
    assert_eq!(
        report.state.as_ref().map(|state| state.claims.len()),
        Some(1)
    );
    assert_eq!(report.metrics.accepted_messages, 1);
}

#[tokio::test]
async fn missing_coordination_room_inspection_returns_empty_bootstrap_model() {
    let router = build_router(test_state());
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/coordination/rooms/frwiki/inspection")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("room inspection request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let report: CoordinationRoomInspection =
        serde_json::from_slice(&body).expect("room inspection should parse");

    assert_eq!(report.room.wiki_id, "frwiki");
    assert_eq!(report.room.connected_clients, 0);
    assert_eq!(report.room.published_messages, 0);
    assert_eq!(
        report.state.as_ref().map(|state| state.wiki_id.as_str()),
        Some("frwiki")
    );
    assert_eq!(
        report.state.as_ref().map(|state| state.claims.len()),
        Some(0)
    );
    assert_eq!(report.metrics.accepted_messages, 0);
}

#[tokio::test]
async fn debug_summary_route_is_available() {
    let state = test_state();
    let _client = state.coordination.connect_client("frwiki").await;
    let router = build_router(state);
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/debug/summary")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("debug summary request should succeed");

    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let summary: sp42_reporting::ServerDebugSummary =
        serde_json::from_slice(&body).expect("summary should parse");

    assert_eq!(summary.project, sp42_core::branding::PROJECT_NAME);
    assert!(!summary.auth.authenticated);
    assert!(!summary.oauth.access_token_present);
    assert!(!summary.capabilities.checked);
    assert_eq!(summary.coordination.rooms.len(), 1);
}

#[tokio::test]
async fn multi_user_coordination_flow_round_trips_across_authenticated_clients() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
        (
            "session-c".to_string(),
            test_session("Carol", "token-c", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;
    let mut carol = connect_session_socket(&base_url, "frwiki", "session-c").await;

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            actor: "Mallory".to_string(),
        }),
    )
    .await;

    let bob_claim = recv_coordination_message(&mut bob).await;
    let carol_claim = recv_coordination_message(&mut carol).await;
    assert_eq!(bob_claim, carol_claim);
    assert_claim_actor(&bob_claim, "Alice", 123_456);

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::PresenceHeartbeat(
            sp42_coordination::PresenceHeartbeat {
                wiki_id: "frwiki".to_string(),
                actor: "Mallory".to_string(),
                active_edit_count: 2,
            },
        ),
    )
    .await;

    let alice_presence = recv_coordination_message(&mut alice).await;
    let carol_presence = recv_coordination_message(&mut carol).await;
    assert_eq!(alice_presence, carol_presence);
    assert_presence_actor(&alice_presence, "Bob", 2);

    send_coordination_message(
        &mut carol,
        sp42_coordination::CoordinationMessage::ActionBroadcast(
            sp42_coordination::ActionBroadcast {
                wiki_id: "frwiki".to_string(),
                rev_id: 123_456,
                action: sp42_core::Action::Warn,
                actor: "Mallory".to_string(),
            },
        ),
    )
    .await;

    let alice_action = recv_coordination_message(&mut alice).await;
    let bob_action = recv_coordination_message(&mut bob).await;
    assert_eq!(alice_action, bob_action);
    assert_action_actor(&alice_action, "Carol", &sp42_core::Action::Warn);

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::RaceResolution(sp42_coordination::RaceResolution {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            winning_actor: "Mallory".to_string(),
        }),
    )
    .await;

    let alice_resolution = recv_coordination_message(&mut alice).await;
    let carol_resolution = recv_coordination_message(&mut carol).await;
    assert_eq!(alice_resolution, carol_resolution);
    assert_race_resolution_actor(&alice_resolution, "Bob", 123_456);

    let inspection = fetch_room_inspection(&base_url, "frwiki").await;

    assert_eq!(inspection.room.connected_clients, 3);
    assert_eq!(inspection.room.claim_count, 1);
    assert_eq!(inspection.room.presence_count, 1);
    assert_eq!(inspection.room.recent_action_count, 1);
    assert_eq!(inspection.room.race_resolution_count, 1);
    assert_eq!(inspection.metrics.accepted_messages, 4);
    assert_eq!(inspection.metrics.invalid_messages, 0);
    let state = inspection.state.expect("room state should exist");
    assert_eq!(state.claims.len(), 1);
    // Final room state should reflect the winner after race resolution, not the initial claimer.
    assert_eq!(state.claims[0].actor, "Bob");
    assert_eq!(state.presence.len(), 1);
    assert_eq!(state.presence[0].actor, "Bob");
    assert_eq!(state.recent_actions.len(), 1);
    assert_eq!(state.recent_actions[0].actor, "Carol");
    assert_eq!(state.race_resolutions.len(), 1);
    assert_eq!(state.race_resolutions[0].winning_actor, "Bob");

    let _ = alice.close(None).await;
    let _ = bob.close(None).await;
    let _ = carol.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn anonymous_multi_user_flow_preserves_actor_and_clears_presence() {
    let state = test_state();
    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alpha = connect_anonymous_socket(&base_url, "frwiki").await;
    let mut beta = connect_anonymous_socket(&base_url, "frwiki").await;

    send_coordination_message(
        &mut alpha,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 900_001,
            actor: "AnonymousUser".to_string(),
        }),
    )
    .await;
    let beta_claim = recv_coordination_message(&mut beta).await;
    assert_claim_actor(&beta_claim, "AnonymousUser", 900_001);

    send_coordination_message(
        &mut alpha,
        sp42_coordination::CoordinationMessage::PresenceHeartbeat(
            sp42_coordination::PresenceHeartbeat {
                wiki_id: "frwiki".to_string(),
                actor: "AnonymousUser".to_string(),
                active_edit_count: 1,
            },
        ),
    )
    .await;
    let beta_presence = recv_coordination_message(&mut beta).await;
    assert_presence_actor(&beta_presence, "AnonymousUser", 1);

    send_coordination_message(
        &mut alpha,
        sp42_coordination::CoordinationMessage::PresenceHeartbeat(
            sp42_coordination::PresenceHeartbeat {
                wiki_id: "frwiki".to_string(),
                actor: "AnonymousUser".to_string(),
                active_edit_count: 0,
            },
        ),
    )
    .await;
    let beta_presence_clear = recv_coordination_message(&mut beta).await;
    assert_presence_actor(&beta_presence_clear, "AnonymousUser", 0);

    let inspection = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection.room.connected_clients, 2);
    assert_eq!(inspection.room.claim_count, 1);
    assert_eq!(inspection.room.presence_count, 0);
    assert_eq!(inspection.metrics.accepted_messages, 3);
    assert_eq!(inspection.metrics.invalid_messages, 0);
    let state = inspection.state.expect("room state should exist");
    assert_eq!(state.claims.len(), 1);
    assert_eq!(state.claims[0].actor, "AnonymousUser");
    assert!(state.presence.is_empty());

    let _ = alpha.close(None).await;
    let _ = beta.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn invalid_coordination_payload_is_counted_without_mutating_state() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;

    alice
        .send(WebSocketMessage::Binary(b"not-msgpack".to_vec().into()))
        .await
        .expect("invalid binary payload should send");
    // Fail-closed (SP42#146): the undecodable payload is dropped, never fanned out.
    // Bob must not receive it — an undecodable payload bypasses the authenticated
    // actor-rewrite, so relaying it verbatim would be a spoofing path.
    let no_relay = tokio::time::timeout(std::time::Duration::from_millis(75), bob.next()).await;
    assert!(
        no_relay.is_err(),
        "undecodable coordination payload must not be relayed to peers"
    );

    let inspection = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection.room.connected_clients, 2);
    assert_eq!(inspection.metrics.published_messages, 1);
    assert_eq!(inspection.metrics.accepted_messages, 0);
    assert_eq!(inspection.metrics.invalid_messages, 1);
    let state = inspection.state.expect("room state should exist");
    assert!(state.claims.is_empty());
    assert!(state.presence.is_empty());
    assert!(state.recent_actions.is_empty());

    let _ = alice.close(None).await;
    let _ = bob.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn coordination_room_persists_after_disconnect_and_reports_zero_clients() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        "session-a".to_string(),
        test_session("Alice", "token-a", created_at_ms),
    );

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 777_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let _ = alice.close(None).await;

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let inspection = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection.room.connected_clients, 0);
    assert_eq!(inspection.room.claim_count, 1);
    assert_eq!(inspection.metrics.published_messages, 1);
    assert_eq!(inspection.metrics.accepted_messages, 1);
    assert_eq!(inspection.metrics.invalid_messages, 0);
    let state = inspection.state.expect("room state should exist");
    assert_eq!(state.claims.len(), 1);
    assert_eq!(state.claims[0].actor, "Alice");

    server.stop().await;
}

#[tokio::test]
async fn reconnecting_client_resubscribes_and_room_state_persists() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 880_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let bob_claim = recv_coordination_message(&mut bob).await;
    assert_claim_actor(&bob_claim, "Alice", 880_001);

    let _ = bob.close(None).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let inspection_after_disconnect = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection_after_disconnect.room.connected_clients, 1);
    let disconnected_state = inspection_after_disconnect
        .state
        .expect("room state should persist after disconnect");
    assert_eq!(disconnected_state.claims.len(), 1);
    assert_eq!(disconnected_state.claims[0].actor, "Alice");

    let mut bob_reconnected = connect_session_socket(&base_url, "frwiki", "session-b").await;
    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::PresenceHeartbeat(
            sp42_coordination::PresenceHeartbeat {
                wiki_id: "frwiki".to_string(),
                actor: "Mallory".to_string(),
                active_edit_count: 3,
            },
        ),
    )
    .await;
    let bob_presence = recv_coordination_message(&mut bob_reconnected).await;
    assert_presence_actor(&bob_presence, "Alice", 3);

    let inspection_after_reconnect = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection_after_reconnect.room.connected_clients, 2);
    assert_eq!(inspection_after_reconnect.room.claim_count, 1);
    assert_eq!(inspection_after_reconnect.room.presence_count, 1);
    assert_eq!(inspection_after_reconnect.metrics.accepted_messages, 2);
    let reconnected_state = inspection_after_reconnect
        .state
        .expect("room state should exist after reconnect");
    assert_eq!(reconnected_state.claims[0].actor, "Alice");
    assert_eq!(reconnected_state.presence[0].actor, "Alice");

    let _ = alice.close(None).await;
    let _ = bob_reconnected.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn competing_claims_follow_last_writer_until_race_resolution() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
        (
            "session-c".to_string(),
            test_session("Carol", "token-c", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;
    let mut carol = connect_session_socket(&base_url, "frwiki", "session-c").await;

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 990_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let bob_claim = recv_coordination_message(&mut bob).await;
    let carol_claim = recv_coordination_message(&mut carol).await;
    assert_eq!(bob_claim, carol_claim);
    assert_claim_actor(&bob_claim, "Alice", 990_001);

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 990_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let alice_claim = recv_coordination_message(&mut alice).await;
    let carol_conflict_claim = recv_coordination_message(&mut carol).await;
    assert_eq!(alice_claim, carol_conflict_claim);
    assert_claim_actor(&alice_claim, "Bob", 990_001);

    let inspection_before_resolution = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection_before_resolution.room.claim_count, 1);
    let state_before_resolution = inspection_before_resolution
        .state
        .expect("state should exist before race resolution");
    assert_eq!(state_before_resolution.claims.len(), 1);
    assert_eq!(state_before_resolution.claims[0].actor, "Bob");
    assert_eq!(inspection_before_resolution.metrics.accepted_messages, 2);

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::RaceResolution(sp42_coordination::RaceResolution {
            wiki_id: "frwiki".to_string(),
            rev_id: 990_001,
            winning_actor: "Mallory".to_string(),
        }),
    )
    .await;
    let bob_resolution = recv_coordination_message(&mut bob).await;
    let carol_resolution = recv_coordination_message(&mut carol).await;
    assert_eq!(bob_resolution, carol_resolution);
    assert_race_resolution_actor(&bob_resolution, "Alice", 990_001);

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 990_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let alice_post_resolution_claim = recv_coordination_message(&mut alice).await;
    let carol_post_resolution_claim = recv_coordination_message(&mut carol).await;
    assert_eq!(alice_post_resolution_claim, carol_post_resolution_claim);
    assert_claim_actor(&alice_post_resolution_claim, "Bob", 990_001);

    let inspection_after_resolution = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection_after_resolution.room.claim_count, 1);
    assert_eq!(inspection_after_resolution.room.race_resolution_count, 1);
    assert_eq!(inspection_after_resolution.metrics.accepted_messages, 4);
    let state_after_resolution = inspection_after_resolution
        .state
        .expect("state should exist after race resolution");
    assert_eq!(state_after_resolution.claims.len(), 1);
    assert_eq!(state_after_resolution.claims[0].actor, "Alice");
    assert_eq!(state_after_resolution.race_resolutions.len(), 1);
    assert_eq!(
        state_after_resolution.race_resolutions[0].winning_actor,
        "Alice"
    );

    let _ = alice.close(None).await;
    let _ = bob.close(None).await;
    let _ = carol.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn stale_presence_is_pruned_from_room_state_reports() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state.clone())).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::PresenceHeartbeat(
            sp42_coordination::PresenceHeartbeat {
                wiki_id: "frwiki".to_string(),
                actor: "Mallory".to_string(),
                active_edit_count: 2,
            },
        ),
    )
    .await;
    let bob_presence = recv_coordination_message(&mut bob).await;
    assert_presence_actor(&bob_presence, "Alice", 2);

    state
        .coordination
        .set_presence_last_seen_for_test("frwiki", "Alice", now_ms() - 60_001)
        .await;

    let inspection = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(inspection.room.connected_clients, 2);
    assert_eq!(inspection.room.presence_count, 0);
    let state = inspection.state.expect("room state should exist");
    assert!(state.presence.is_empty());

    let _ = alice.close(None).await;
    let _ = bob.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn fresh_client_recovers_race_resolved_state_via_room_inspection() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
        (
            "session-c".to_string(),
            test_session("Carol", "token-c", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;
    let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::EditClaim(sp42_coordination::EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 991_001,
            actor: "Mallory".to_string(),
        }),
    )
    .await;
    let alice_claim = recv_coordination_message(&mut alice).await;
    assert_claim_actor(&alice_claim, "Bob", 991_001);

    send_coordination_message(
        &mut alice,
        sp42_coordination::CoordinationMessage::RaceResolution(sp42_coordination::RaceResolution {
            wiki_id: "frwiki".to_string(),
            rev_id: 991_001,
            winning_actor: "Mallory".to_string(),
        }),
    )
    .await;
    let bob_resolution = recv_coordination_message(&mut bob).await;
    assert_race_resolution_actor(&bob_resolution, "Alice", 991_001);

    let mut carol = connect_session_socket(&base_url, "frwiki", "session-c").await;
    expect_no_coordination_message(&mut carol).await;

    let recovered = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(recovered.room.connected_clients, 3);
    assert_eq!(recovered.room.claim_count, 1);
    assert_eq!(recovered.room.race_resolution_count, 1);
    let recovered_state = recovered.state.expect("room state should exist");
    assert_eq!(recovered_state.claims.len(), 1);
    assert_eq!(recovered_state.claims[0].actor, "Alice");
    assert_eq!(recovered_state.race_resolutions.len(), 1);
    assert_eq!(recovered_state.race_resolutions[0].winning_actor, "Alice");

    send_coordination_message(
        &mut bob,
        sp42_coordination::CoordinationMessage::ActionBroadcast(
            sp42_coordination::ActionBroadcast {
                wiki_id: "frwiki".to_string(),
                rev_id: 991_001,
                action: sp42_core::Action::MarkPatrolled,
                actor: "Mallory".to_string(),
            },
        ),
    )
    .await;
    let alice_action = recv_coordination_message(&mut alice).await;
    let carol_action = recv_coordination_message(&mut carol).await;
    assert_eq!(alice_action, carol_action);
    assert_action_actor(&carol_action, "Bob", &sp42_core::Action::MarkPatrolled);

    let _ = alice.close(None).await;
    let _ = bob.close(None).await;
    let _ = carol.close(None).await;
    server.stop().await;
}

#[tokio::test]
async fn reconnect_storm_keeps_room_counts_and_live_delivery_consistent() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.extend([
        (
            "session-a".to_string(),
            test_session("Alice", "token-a", created_at_ms),
        ),
        (
            "session-b".to_string(),
            test_session("Bob", "token-b", created_at_ms),
        ),
        (
            "session-c".to_string(),
            test_session("Carol", "token-c", created_at_ms),
        ),
    ]);

    let (base_url, server) = spawn_test_server(build_router(state)).await;
    let mut alice = connect_session_socket(&base_url, "frwiki", "session-a").await;

    for cycle in 0..3u64 {
        let mut bob = connect_session_socket(&base_url, "frwiki", "session-b").await;
        let mut carol = connect_session_socket(&base_url, "frwiki", "session-c").await;

        send_coordination_message(
            &mut alice,
            sp42_coordination::CoordinationMessage::PresenceHeartbeat(
                sp42_coordination::PresenceHeartbeat {
                    wiki_id: "frwiki".to_string(),
                    actor: "Mallory".to_string(),
                    active_edit_count: u32::try_from(cycle + 1).expect("cycle fits in u32"),
                },
            ),
        )
        .await;

        let bob_presence = recv_coordination_message(&mut bob).await;
        let carol_presence = recv_coordination_message(&mut carol).await;
        assert_eq!(bob_presence, carol_presence);
        assert_presence_actor(
            &bob_presence,
            "Alice",
            u32::try_from(cycle + 1).expect("cycle fits in u32"),
        );

        let inspection = fetch_room_inspection(&base_url, "frwiki").await;
        assert_eq!(inspection.room.connected_clients, 3);
        assert_eq!(inspection.room.presence_count, 1);

        let _ = bob.close(None).await;
        let _ = carol.close(None).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let inspection_after_disconnect = fetch_room_inspection(&base_url, "frwiki").await;
        assert_eq!(inspection_after_disconnect.room.connected_clients, 1);
        assert_eq!(inspection_after_disconnect.room.presence_count, 1);
    }

    let final_inspection = fetch_room_inspection(&base_url, "frwiki").await;
    assert_eq!(final_inspection.room.connected_clients, 1);
    assert_eq!(final_inspection.room.presence_count, 1);
    assert_eq!(final_inspection.metrics.accepted_messages, 3);
    let final_state = final_inspection.state.expect("room state should exist");
    assert_eq!(final_state.presence.len(), 1);
    assert_eq!(final_state.presence[0].actor, "Alice");
    assert_eq!(final_state.presence[0].active_edit_count, 3);

    let _ = alice.close(None).await;
    server.stop().await;
}

// Test helpers for validation and inline edit
fn capability_report_allowing_edit() -> sp42_core::DevAuthCapabilityReport {
    sp42_core::DevAuthCapabilityReport {
        checked: true,
        wiki_id: "frwiki".to_string(),
        capabilities: sp42_core::DevAuthDerivedCapabilities {
            editing: sp42_core::DevAuthEditCapabilities {
                can_edit: true,
                can_undo: true,
            },
            ..Default::default()
        },
        ..Default::default()
    }
}

fn inline_edit_request(
    node_locator: Option<sp42_core::WikitextNodeLocator>,
    selected_text: Option<String>,
    replacement_text: Option<String>,
) -> sp42_core::SessionActionExecutionRequest {
    sp42_core::SessionActionExecutionRequest {
        wiki_id: "frwiki".to_string(),
        kind: sp42_core::SessionActionKind::InlineEdit,
        rev_id: 42,
        title: Some("Exemple".to_string()),
        target_user: None,
        undo_after_rev_id: None,
        summary: None,
        selected_text,
        batch_rev_ids: None,
        replacement_text,
        node_locator,
        concern_kind: None,
        reason: None,
    }
}

fn template_locator() -> sp42_core::WikitextNodeLocator {
    sp42_core::WikitextNodeLocator {
        kind: sp42_core::WikitextNodeKind::Template,
        ordinal: 0,
        expected_text: "{{cite web|url=https://example.org/a|title=Example A}}".to_string(),
    }
}

#[test]
fn validate_accepts_inline_edit_with_node_locator() {
    let payload = inline_edit_request(
        Some(template_locator()),
        None,
        Some("{{lang|fr|x}}".to_string()),
    );
    assert!(crate::action_routes::validate_action_request(&payload).is_ok());
}

#[test]
fn action_preflight_rejects_empty_or_missing_literal_selections() {
    let mut payload = inline_edit_request(None, None, Some("text".to_string()));
    payload.concern_kind = Some(sp42_core::CitationConcernKind::PartialSupport);
    for kind in [
        SessionActionKind::InlineEdit,
        SessionActionKind::TagCitationNeeded,
        SessionActionKind::FlagCitation,
    ] {
        payload.kind = kind;
        for selected in [None, Some(String::new())] {
            payload.selected_text = selected;
            let (status, body) = crate::action_routes::validate_action_request(&payload)
                .expect_err("literal actions require a nonempty selection");
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                body.0["error"]
                    .as_str()
                    .expect("error")
                    .contains("selected_text")
            );
        }
    }
}

#[tokio::test]
async fn whitespace_only_selection_remains_a_logged_execution_error() {
    let backend = spawn_mock_wiki_backend("unused").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = sp42_core::ScriptedWikitextEditor::default();
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let mut payload =
        inline_edit_request(None, Some("  \n  ".to_string()), Some("text".to_string()));
    payload.concern_kind = Some(sp42_core::CitationConcernKind::PartialSupport);
    for (kind, message, requests) in [
        (
            SessionActionKind::InlineEdit,
            "selected_text (original) is required for inline edit",
            1,
        ),
        (
            SessionActionKind::TagCitationNeeded,
            "selected_text is required for citation tagging",
            2,
        ),
        (
            SessionActionKind::FlagCitation,
            "selected_text is required for flag citation",
            2,
        ),
    ] {
        payload.kind = kind;
        let action =
            crate::action_routes::validate_action_request(&payload).expect("nonempty selection");
        let error =
            crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
                .await
                .expect_err("whitespace is rejected during execution");
        let (status, body) = crate::action_routes::action_error_response(&error);
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            body.0,
            serde_json::json!({
                "error": format!("wiki action failed: {message}"),
                "code": "invalid-input",
                "http_status": null,
                "retryable": false,
            })
        );
        // Inline edits and tags fetch a token first. Flags check the anchor first.
        assert_eq!(backend.total_requests.load(Ordering::SeqCst), requests);
    }
    payload.concern_kind = Some(sp42_core::CitationConcernKind::FailedVerification);
    let action =
        crate::action_routes::validate_action_request(&payload).expect("nonempty selection");
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("the unsupported anchor takes precedence");
    let (status, body) = crate::action_routes::action_error_response(&error);
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body.0["code"], "citation-concern-anchor-not-implemented");
}

#[test]
fn action_permissions_are_checked_independently_of_payload_shape() {
    let report = capability_report_allowing_edit();
    for kind in [SessionActionKind::Rollback, SessionActionKind::Patrol] {
        let (status, _) = crate::action_routes::authorize_action(kind, &report)
            .expect_err("editing permissions do not authorize moderation");
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    for kind in [
        SessionActionKind::InlineEdit,
        SessionActionKind::TagCitationNeeded,
        SessionActionKind::FlagCitation,
        SessionActionKind::Undo,
    ] {
        assert!(crate::action_routes::authorize_action(kind, &report).is_ok());
    }
}

#[test]
fn validate_rejects_an_invalid_undo_range() {
    let mut payload = inline_edit_request(None, None, None);
    payload.kind = sp42_core::SessionActionKind::Undo;
    for after in [
        None,
        Some(0),
        Some(payload.rev_id),
        Some(payload.rev_id + 1),
    ] {
        payload.undo_after_rev_id = after;
        let (status, _) = crate::action_routes::validate_action_request(&payload)
            .expect_err("undo requires a positive, strictly earlier revision");
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    payload.undo_after_rev_id = Some(payload.rev_id - 1);
    assert!(crate::action_routes::validate_action_request(&payload).is_ok());
}

#[test]
fn validate_rejects_empty_or_partly_invalid_patrol_batches() {
    let mut payload = inline_edit_request(None, None, None);
    payload.kind = sp42_core::SessionActionKind::Patrol;
    payload.batch_rev_ids = Some(vec![]);

    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("an empty patrol batch must be rejected");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("batch_rev_ids")
    );

    payload.batch_rev_ids = Some(vec![41, 42, 0]);
    let (status, _) = crate::action_routes::validate_action_request(&payload)
        .expect_err("even an invalid final ID must fail preflight");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    payload.batch_rev_ids = Some(vec![41, 42]);
    assert!(crate::action_routes::validate_action_request(&payload).is_ok());

    // A missing batch (None) still falls back to the single rev_id.
    payload.batch_rev_ids = None;
    assert!(crate::action_routes::validate_action_request(&payload).is_ok());
}

#[test]
fn validate_rejects_inline_edit_without_selected_text_or_locator() {
    let payload = inline_edit_request(None, None, Some("x".to_string()));
    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("missing target must be rejected");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("selected_text or node_locator")
    );
}

#[test]
fn validate_rejects_node_locator_with_empty_expected_text() {
    let mut locator = template_locator();
    locator.expected_text = "   ".to_string();
    let payload = inline_edit_request(Some(locator), None, Some("x".to_string()));
    let (status, _body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("empty expected_text must be rejected");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
}

#[test]
fn validate_rejects_node_locator_without_replacement_text() {
    let payload = inline_edit_request(Some(template_locator()), None, None);
    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("missing replacement_text must be rejected");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("replacement_text")
    );
}

#[test]
fn validate_rejects_node_locator_for_citation_tagging() {
    let mut payload = inline_edit_request(
        Some(template_locator()),
        Some("une phrase".to_string()),
        None,
    );
    payload.kind = sp42_core::SessionActionKind::TagCitationNeeded;
    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("citation tagging must reject locators");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("not supported")
    );
}

// Mock wiki backend for testing node-anchored inline edits
struct MockWikiBackend {
    _listener: crate::tests::MockServer,
    base_url: String,
    edit_bodies: Arc<std::sync::Mutex<Vec<String>>>,
    total_requests: Arc<std::sync::atomic::AtomicUsize>,
}

async fn spawn_mock_wiki_backend(page_wikitext: &'static str) -> MockWikiBackend {
    spawn_wiki_with_save_reply(
        page_wikitext,
        serde_json::json!({
            "edit": { "result": "Success", "pageid": 1, "title": "Exemple", "newrevid": 4243 }
        }),
    )
    .await
}

async fn spawn_wiki_with_save_reply(
    page_wikitext: &'static str,
    save_reply: serde_json::Value,
) -> MockWikiBackend {
    spawn_wiki_with_patrol_result(page_wikitext, save_reply, None).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatrolFailure {
    Token,
    Request,
}

async fn spawn_wiki_with_patrol_result(
    page_wikitext: &'static str,
    save_reply: serde_json::Value,
    failure: Option<PatrolFailure>,
) -> MockWikiBackend {
    let edit_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let total_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorded = edit_bodies.clone();
    let request_counter = total_requests.clone();
    let handler = move |request: axum::extract::Request| {
        let recorded = recorded.clone();
        let save_reply = save_reply.clone();
        let request_counter = request_counter.clone();
        async move {
            request_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let query = request.uri().query().unwrap_or_default().to_string();
            let body_bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
                .await
                .expect("mock body should read");
            let body = String::from_utf8_lossy(&body_bytes).to_string();
            let json = if (failure == Some(PatrolFailure::Token) && query.contains("type=patrol"))
                || (failure == Some(PatrolFailure::Request) && body.contains("action=patrol"))
            {
                serde_json::json!({"error":{"code":"denied","info":"private-upstream-detail"}})
            } else if query.contains("meta=tokens") {
                serde_json::json!({
                    "batchcomplete": true,
                    "query": { "tokens": {
                        "csrftoken": "test-csrf-token+\\",
                        "patroltoken": "test-patrol-token+\\"
                    } }
                })
            } else if query.contains("prop=revisions") {
                serde_json::json!({
                    "batchcomplete": true,
                    "query": { "pages": [ { "title": "Exemple", "revisions": [
                        { "slots": { "main": { "content": page_wikitext } } }
                    ] } ] }
                })
            } else if body.contains("action=edit") {
                recorded
                    .lock()
                    .expect("mock edit log should lock")
                    .push(body);
                save_reply
            } else if body.contains("action=patrol") {
                serde_json::json!({ "patrol": { "rcid": 7, "ns": 0, "title": "Exemple" } })
            } else {
                serde_json::json!({ "error": { "code": "unmocked", "info": format!("query={query} body={body}") } })
            };
            axum::Json(json)
        }
    };
    let app = axum::Router::new().fallback(handler);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mock wiki backend should bind");
    let addr = listener
        .local_addr()
        .expect("mock wiki backend should expose addr");
    MockWikiBackend {
        _listener: crate::tests::MockServer::start(listener, app),
        base_url: format!("http://{addr}"),
        edit_bodies,
        total_requests,
    }
}

fn wiki_config_for_backend(base_url: &str) -> sp42_core::WikiConfig {
    let mut config = test_wiki_registry().default_config();
    config.api_url = format!("{base_url}/w/api.php")
        .parse()
        .expect("mock api url should parse");
    config
}

async fn install_edit_session(state: &AppState) -> String {
    let now = state.clock.now_ms();
    let session = test_session("Reviewer", "test-token", now);
    session.capability_cache.insert(
        "frwiki".into(),
        crate::state::CachedCapabilityReport {
            fetched_at_ms: now,
            report: capability_report_allowing_edit(),
        },
    );
    install_session(state, None, session)
        .await
        .expect("fresh session")
}

#[tokio::test]
async fn ten_identical_submissions_execute_one_save_and_reject_nine_duplicates() {
    use sp42_core::routes::{DEV_ACTION_EXECUTE_PATH, DEV_CITATION_BARE_URL_APPLY_PATH};
    let inline = inline_edit_request(None, Some("word".into()), Some("updated".into()));
    for (path, body) in [
        (DEV_ACTION_EXECUTE_PATH, serde_json::json!(&inline)),
        (
            DEV_CITATION_BARE_URL_APPLY_PATH,
            serde_json::json!(bare_url_apply_payload(None)),
        ),
    ] {
        let backend = spawn_mock_wiki_backend("A word B").await;
        let mut state = test_state();
        state.capability_targets.api_url = Some(format!("{}/w/api.php", backend.base_url));
        let mut config = state.wiki_registry.default_config();
        config.templates.bare_url_citation = Some("cite web".into());
        state.wiki_registry =
            WikiRegistry::from_configs([config], None, "fixture".into()).expect("registry");
        state.wikitext_editor = Arc::new(bare_url_test_editor("https://example.org/article"));
        let session = install_edit_session(&state).await;
        let cookie = session_cookie_header(&session);
        let router = build_router(state.clone());
        // All requests are polled on the same task while the first awaits loopback I/O.
        let results = futures::future::join_all(
            (0..10).map(|_| post_review_json(router.clone(), &cookie, path, &body)),
        )
        .await;
        let mut accepted = 0;
        for (status, response) in results {
            if status == StatusCode::OK {
                assert_eq!(response["accepted"], true);
                accepted += 1;
            } else {
                assert_eq!(status, StatusCode::CONFLICT);
                assert_eq!(response["code"], "action-in-progress");
                assert_eq!(response["retryable"], false);
            }
        }
        assert_eq!(accepted, 1);
        assert_eq!(backend.edit_bodies.lock().expect("edits").len(), 1);
        let sessions = state.sessions.read().await;
        assert_eq!(
            sessions[&session].action_history.len(),
            usize::from(path == DEV_ACTION_EXECUTE_PATH)
        );
    }
}

#[tokio::test]
async fn cancelled_mutation_releases_exact_session_and_payload_key() {
    use crate::operation_locks::{Mutation, OperationLocks};
    let locks = OperationLocks::default();
    let payload = inline_edit_request(None, Some("word".into()), Some("updated".into()));
    let mut other = payload.clone();
    other.summary = Some("different".into());
    {
        let pending = async {
            let _reservation = locks
                .reserve_mutation("one", Mutation::Action(&payload))
                .expect("first");
            std::future::pending::<()>().await;
        };
        tokio::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        assert!(
            locks
                .reserve_mutation("one", Mutation::Action(&payload))
                .is_err()
        );
        assert!(
            locks
                .reserve_mutation("two", Mutation::Action(&payload))
                .is_ok()
        );
        assert!(
            locks
                .reserve_mutation("one", Mutation::Action(&other))
                .is_ok()
        );
    }
    assert!(
        locks
            .reserve_mutation("one", Mutation::Action(&payload))
            .is_ok()
    );
}

async fn execute_inline_edit_with_history(
    backend: &MockWikiBackend,
) -> (
    sp42_core::SessionActionExecutionResponse,
    sp42_core::ActionExecutionLogEntry,
) {
    let mut state = test_state();
    state.capability_targets.api_url = Some(format!("{}/w/api.php", backend.base_url));
    let id = install_edit_session(&state).await;
    let payload = inline_edit_request(None, Some("word".into()), Some("word".into()));
    let response = build_router(state.clone())
        .oneshot(
            Request::post(sp42_core::routes::DEV_ACTION_EXECUTE_PATH)
                .header(
                    axum::http::header::COOKIE,
                    format!("{SESSION_COOKIE_NAME}={id}"),
                )
                .header(CSRF_HEADER_NAME, "csrf-token")
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&payload).expect("serialize action"),
                ))
                .expect("request"),
        )
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response");
    let result: sp42_core::SessionActionExecutionResponse =
        serde_json::from_slice(&bytes).expect("action response");
    let sessions = state.sessions.read().await;
    let history = &sessions[&id].action_history;
    assert_eq!(history.len(), 1);
    (result, history[0].clone())
}

#[tokio::test]
async fn failed_auto_patrol_warns_without_undoing_a_confirmed_save() {
    for failure in [PatrolFailure::Token, PatrolFailure::Request] {
        let backend = spawn_wiki_with_patrol_result(
            "A word B",
            serde_json::json!({"edit":{"result":"Success","newrevid":43}}),
            Some(failure),
        )
        .await;
        let (result, entry) = execute_inline_edit_with_history(&backend).await;
        assert!(result.accepted && entry.accepted);
        assert!(
            result
                .warnings
                .iter()
                .any(|message| message.starts_with("auto-patrol failed"))
        );
        assert!(
            result
                .warnings
                .iter()
                .all(|message| !message.contains("private-upstream-detail"))
        );
        assert!(
            entry
                .warnings
                .iter()
                .any(|message| message.starts_with("auto-patrol failed"))
        );
    }
}

#[tokio::test]
async fn unchanged_inline_edit_records_local_history_without_patrol_or_public_audit() {
    let backend = spawn_wiki_with_save_reply(
        "A word B",
        serde_json::json!({"edit":{"result":"Success","nochange":""}}),
    )
    .await;
    let (result, entry) = execute_inline_edit_with_history(&backend).await;
    assert!(!result.accepted);
    assert_eq!(
        result.warnings,
        ["no change — the edit may have already been reverted"]
    );
    assert!(!entry.accepted);
    assert_eq!(entry.warnings, result.warnings);
    assert_eq!(entry.error, result.message);
    // CSRF, page read, save. No patrol token, patrol or public audit calls.
    assert_eq!(backend.total_requests.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn bare_url_apply_patrols_only_a_confirmed_save() {
    for (reply, expected_requests, ok) in [
        (
            serde_json::json!({"edit":{"result":"Success","newrevid":43}}),
            4,
            true,
        ),
        (
            serde_json::json!({"edit":{"result":"Success","nochange":true}}),
            2,
            true,
        ),
        (serde_json::json!({"edit":{"result":"Success"}}), 2, false),
        (
            serde_json::json!({"edit":{"result":"Failure","newrevid":43}}),
            2,
            false,
        ),
        (
            serde_json::json!({"edit":{"result":"Success","newrevid":0}}),
            2,
            false,
        ),
        (
            serde_json::json!({"error":{"code":"editconflict"}}),
            2,
            false,
        ),
    ] {
        let backend = spawn_wiki_with_save_reply("unused page text", reply).await;
        let mut config = wiki_config_for_backend(&backend.base_url);
        config.templates.bare_url_citation = Some("cite web".to_string());
        let client = crate::runtime_adapters::BearerHttpClient::new(
            reqwest::Client::new(),
            "test-access-token".to_string(),
        );
        let result = crate::citation_routes::execute_bare_url_apply(
            &client,
            &config,
            &bare_url_apply_payload(None),
            &bare_url_test_editor("https://example.org/article"),
        )
        .await;
        if let Ok(receipt) = &result {
            let outcome = receipt.outcome("bare-url-repair", None).expect("outcome");
            assert_eq!(outcome.accepted, expected_requests == 4);
            if outcome.accepted {
                assert_eq!(outcome.message().as_deref(), Some("MediaWiki HTTP 200"));
                assert!(outcome.warnings.is_empty());
            } else {
                assert_eq!(
                    outcome.warnings,
                    ["no change — the edit may have already been reverted"]
                );
                assert_eq!(outcome.message().as_ref(), outcome.warnings.first());
            }
        }
        assert_eq!(result.is_ok(), ok);
        assert_eq!(
            backend.total_requests.load(Ordering::SeqCst),
            expected_requests
        );
    }
}

#[tokio::test]
async fn literal_inline_edit_preserves_target_spaces_and_omitted_replacement_deletes() {
    let backend = spawn_mock_wiki_backend("A word B").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = inline_edit_request(None, Some(" word ".to_string()), None);
    let action = crate::action_routes::validate_action_request(&payload).expect("literal deletion");
    crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect("delete the exact span including its spaces");
    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1);
    assert_eq!(decoded_form_field(&edits[0], "text").as_deref(), Some("AB"));
}

#[tokio::test]
async fn node_inline_edit_takes_precedence_and_allows_explicit_empty_replacement() {
    let backend = spawn_mock_wiki_backend("literal").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let locator = template_locator();
    let editor = sp42_core::ScriptedWikitextEditor::new(
        vec![sp42_core::ScriptedWikitextNode {
            kind: sp42_core::WikitextNodeKind::Template,
            anchor_text: locator.expected_text.clone(),
        }],
        "node removed".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = inline_edit_request(
        Some(locator),
        Some("literal".to_string()),
        Some(String::new()),
    );
    let action = crate::action_routes::validate_action_request(&payload).expect("node deletion");
    crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect("delete the specified node");
    assert_eq!(editor.invocations()[0].payload, "");
    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1);
    assert_eq!(
        decoded_form_field(&edits[0], "text").as_deref(),
        Some("node removed")
    );
}

#[tokio::test]
async fn inline_edit_with_locator_saves_editor_output() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = sp42_core::ScriptedWikitextEditor::new(
        vec![sp42_core::ScriptedWikitextNode {
            kind: sp42_core::WikitextNodeKind::Template,
            anchor_text: "{{cite web|url=https://example.org/a|title=Example A}}".to_string(),
        }],
        "NEWPAGEWIKITEXT".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = inline_edit_request(
        Some(template_locator()),
        None,
        Some("{{cite web|url=https://example.org/b|title=Example B}}".to_string()),
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid inline edit");
    let response =
        crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
            .await
            .expect("node-anchored inline edit should succeed");

    assert_eq!(response.http.status, 200);
    let invocations = editor.invocations();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].operation, "replace_node");
    assert_eq!(
        invocations[0].payload,
        "{{cite web|url=https://example.org/b|title=Example B}}"
    );
    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1, "exactly one save must reach the wiki");
    assert!(
        edits[0].contains("NEWPAGEWIKITEXT"),
        "save must carry the editor output: {}",
        edits[0]
    );
    assert!(
        edits[0].contains("baserevid=42"),
        "save must stay baserevid-guarded: {}",
        edits[0]
    );
}

#[tokio::test]
async fn inline_edit_with_drifted_locator_refuses_without_saving() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = sp42_core::ScriptedWikitextEditor::new(
        vec![sp42_core::ScriptedWikitextNode {
            kind: sp42_core::WikitextNodeKind::Template,
            anchor_text: "{{cite web|url=https://example.org/DIFFERENT|title=Drifted}}".to_string(),
        }],
        "NEVERUSED".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = inline_edit_request(Some(template_locator()), None, Some("x".to_string()));

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid inline edit");
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("drifted locator must refuse");

    let sp42_core::ActionError::Execution {
        code,
        http_status,
        retryable,
        ..
    } = error;
    assert_eq!(code.as_deref(), Some("node-drift"));
    assert_eq!(http_status, Some(409));
    assert!(!retryable);
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty(),
        "a refused edit must never reach the wiki"
    );
}

#[tokio::test]
async fn inline_edit_without_locator_refuses_ambiguous_literal_target() {
    let backend = spawn_mock_wiki_backend("le mot, le mot, deux fois").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = inline_edit_request(
        None,
        Some("le mot".to_string()),
        Some("la phrase".to_string()),
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid inline edit");
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("ambiguous literal target must refuse");

    let sp42_core::ActionError::Execution { code, .. } = error;
    assert_eq!(code.as_deref(), Some("text-ambiguous"));
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty()
    );
}

fn bare_url_apply_payload(summary: Option<&str>) -> sp42_core::BareUrlApplyRequest {
    sp42_core::BareUrlApplyRequest {
        wiki_id: "frwiki".to_string(),
        title: "Exemple".to_string(),
        rev_id: 42,
        locator: sp42_core::WikitextNodeLocator {
            kind: sp42_core::WikitextNodeKind::Reference,
            ordinal: 0,
            expected_text: "https://example.org/article".to_string(),
        },
        replacement_wikitext:
            "{{cite web |url=https://example.org/article |title=Headline |access-date=2026-06-09}}"
                .to_string(),
        summary: summary.map(ToString::to_string),
    }
}

fn bare_url_test_editor(anchor: &str) -> sp42_core::ScriptedWikitextEditor {
    sp42_core::ScriptedWikitextEditor::new(
        vec![sp42_core::ScriptedWikitextNode {
            kind: sp42_core::WikitextNodeKind::Reference,
            anchor_text: anchor.to_string(),
        }],
        "NEWPAGEWIKITEXT".to_string(),
    )
}

#[tokio::test]
async fn bare_url_apply_saves_exact_replacement_with_baserevid() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.bare_url_citation = Some("cite web".to_string());
    let editor = bare_url_test_editor("https://example.org/article");
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = bare_url_apply_payload(None);

    let response =
        crate::citation_routes::execute_bare_url_apply(&client, &config, &payload, &editor)
            .await
            .expect("bare-url apply should succeed");

    assert_eq!(response.http.status, 200);
    let invocations = editor.invocations();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].operation, "replace_node");
    assert_eq!(
        invocations[0].payload, payload.replacement_wikitext,
        "the proposed replacement must be replayed verbatim"
    );
    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1, "exactly one save must reach the wiki");
    assert!(
        edits[0].contains("NEWPAGEWIKITEXT"),
        "save must carry the editor output: {}",
        edits[0]
    );
    assert!(
        edits[0].contains("baserevid=42"),
        "save must stay baserevid-guarded: {}",
        edits[0]
    );
    assert!(
        edits[0].contains("bare-URL+repair"),
        "default summary should be applied: {}",
        edits[0]
    );
}

fn flag_citation_request(
    concern_kind: Option<sp42_core::CitationConcernKind>,
    selected_text: Option<String>,
    reason: Option<String>,
) -> sp42_core::SessionActionExecutionRequest {
    sp42_core::SessionActionExecutionRequest {
        wiki_id: "frwiki".to_string(),
        kind: sp42_core::SessionActionKind::FlagCitation,
        rev_id: 42,
        title: Some("Exemple".to_string()),
        target_user: None,
        undo_after_rev_id: None,
        summary: None,
        selected_text,
        batch_rev_ids: None,
        replacement_text: None,
        node_locator: None,
        concern_kind,
        reason,
    }
}

/// Decodes a single `application/x-www-form-urlencoded` field from a captured
/// mock-wiki edit body, so assertions can inspect real wikitext content
/// (braces, `%`, spaces) instead of its percent-encoded form.
fn decoded_form_field(body: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(body.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

#[test]
fn template_and_audit_months_agree_at_utc_boundaries() {
    for (timestamp, expected_key, expected_label) in [
        (-1, "1969-12", "décembre 1969"),
        (0, "1970-01", "janvier 1970"),
        (951_868_799_999, "2000-02", "février 2000"),
        (951_868_800_000, "2000-03", "mars 2000"),
    ] {
        assert_eq!(crate::calendar::month_key(timestamp), expected_key);
        assert_eq!(crate::calendar::french_month(timestamp), expected_label);
    }
}

#[tokio::test]
async fn flag_citation_partial_support_saves_wrapped_template_with_baserevid() {
    let backend = spawn_mock_wiki_backend("The article claims 6% growth in Q1.").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.citation_concerns.insert(
        sp42_core::CitationConcernKind::PartialSupport,
        "Failed verification span".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = flag_citation_request(
        Some(sp42_core::CitationConcernKind::PartialSupport),
        Some("6% growth in Q1".to_string()),
        Some("source says 7%".to_string()),
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid citation flag");
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let response = crate::action_routes::execute_session_action(
        &client,
        &config,
        action,
        &editor,
        951_782_400_000,
    )
    .await
    .expect("configured partial-support flag should succeed");

    assert_eq!(response.http.status, 200);
    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1, "exactly one save must reach the wiki");
    assert!(
        edits[0].contains("baserevid=42"),
        "save must stay baserevid-guarded: {}",
        edits[0]
    );
    let text = decoded_form_field(&edits[0], "text").expect("edit body should carry page text");
    assert_eq!(
        text,
        "The article claims {{Failed verification span|6% growth in Q1|date=février 2000|reason=source says 7%}}."
    );
}

#[tokio::test]
async fn flag_citation_refuses_when_wiki_has_no_configured_template() {
    let backend = spawn_mock_wiki_backend("The article claims 6% growth.").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = flag_citation_request(
        Some(sp42_core::CitationConcernKind::PartialSupport),
        Some("6% growth".to_string()),
        None,
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid citation flag");
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("unconfigured wiki must refuse rather than insert a wrong-language template");

    let sp42_core::ActionError::Execution { code, .. } = error;
    assert_eq!(code.as_deref(), Some("citation-concern-not-enabled"));
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty(),
        "a refused flag must never reach the wiki"
    );
}

#[tokio::test]
async fn flag_citation_failed_verification_refuses_as_not_yet_implemented() {
    let backend = spawn_mock_wiki_backend("The article claims 6% growth.").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    // Even if a wiki configured a template for it, the insert-after-<ref>
    // anchor doesn't exist yet — this must refuse regardless of config.
    config.templates.citation_concerns.insert(
        sp42_core::CitationConcernKind::FailedVerification,
        "Failed verification".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = flag_citation_request(
        Some(sp42_core::CitationConcernKind::FailedVerification),
        Some("6% growth".to_string()),
        None,
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid citation flag");
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("not-supported flag anchor is not implemented yet");

    let sp42_core::ActionError::Execution {
        code, http_status, ..
    } = error;
    assert_eq!(
        code.as_deref(),
        Some("citation-concern-anchor-not-implemented")
    );
    assert_eq!(http_status, Some(501));
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty(),
        "an unimplemented anchor must never reach the wiki"
    );
}

#[tokio::test]
async fn flag_citation_refuses_ambiguous_claim_text() {
    let backend = spawn_mock_wiki_backend("le mot, le mot, deux fois.").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.citation_concerns.insert(
        sp42_core::CitationConcernKind::PartialSupport,
        "Failed verification span".to_string(),
    );
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = flag_citation_request(
        Some(sp42_core::CitationConcernKind::PartialSupport),
        Some("le mot".to_string()),
        None,
    );

    let action =
        crate::action_routes::validate_action_request(&payload).expect("valid citation flag");
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), String::new());
    let error = crate::action_routes::execute_session_action(&client, &config, action, &editor, 0)
        .await
        .expect_err("ambiguous claim text must refuse rather than guess");

    let sp42_core::ActionError::Execution { code, .. } = error;
    assert_eq!(code.as_deref(), Some("text-ambiguous"));
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty()
    );
}

#[test]
fn validate_flag_citation_requires_concern_kind() {
    let payload = flag_citation_request(None, Some("une phrase".to_string()), None);
    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("flag citation without concern_kind must be rejected");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("concern_kind")
    );
}

#[test]
fn validate_rejects_node_locator_for_flag_citation() {
    let mut payload = flag_citation_request(
        Some(sp42_core::CitationConcernKind::PartialSupport),
        Some("une phrase".to_string()),
        None,
    );
    payload.node_locator = Some(template_locator());
    let (status, body) = crate::action_routes::validate_action_request(&payload)
        .expect_err("flag citation must reject locators");
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(
        body.0["error"]
            .as_str()
            .expect("error body should carry a message")
            .contains("not supported")
    );
}

#[tokio::test]
async fn bare_url_apply_operator_summary_wins() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.bare_url_citation = Some("cite web".to_string());
    let editor = bare_url_test_editor("https://example.org/article");
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = bare_url_apply_payload(Some("fixed ref per talk"));

    crate::citation_routes::execute_bare_url_apply(&client, &config, &payload, &editor)
        .await
        .expect("bare-url apply should succeed");

    let edits = backend
        .edit_bodies
        .lock()
        .expect("mock edit log should lock");
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0].contains("fixed+ref+per+talk"),
        "operator note must win over the default summary: {}",
        edits[0]
    );
    assert!(
        !edits[0].contains("bare-URL+repair"),
        "default must not also apply: {}",
        edits[0]
    );
}

#[tokio::test]
async fn bare_url_apply_drift_refuses_with_zero_writes() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.bare_url_citation = Some("cite web".to_string());
    let editor = bare_url_test_editor("https://example.org/SOMETHING-ELSE");
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = bare_url_apply_payload(None);

    let error = crate::citation_routes::execute_bare_url_apply(&client, &config, &payload, &editor)
        .await
        .expect_err("drifted anchor must refuse");

    let sp42_core::ActionError::Execution {
        code,
        http_status,
        retryable,
        ..
    } = error;
    assert_eq!(code.as_deref(), Some("node-drift"));
    assert_eq!(http_status, Some(409));
    assert!(!retryable);
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty(),
        "a refused apply must never reach the wiki"
    );
}

#[tokio::test]
async fn bare_url_apply_out_of_range_refuses_with_zero_writes() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let mut config = wiki_config_for_backend(&backend.base_url);
    config.templates.bare_url_citation = Some("cite web".to_string());
    let editor = sp42_core::ScriptedWikitextEditor::new(Vec::new(), "NEVERUSED".to_string());
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = bare_url_apply_payload(None);

    let error = crate::citation_routes::execute_bare_url_apply(&client, &config, &payload, &editor)
        .await
        .expect_err("missing ordinal must refuse");

    let sp42_core::ActionError::Execution {
        code, http_status, ..
    } = error;
    assert_eq!(code.as_deref(), Some("node-out-of-range"));
    assert_eq!(http_status, Some(409));
    assert!(
        backend
            .edit_bodies
            .lock()
            .expect("mock edit log should lock")
            .is_empty(),
        "a refused apply must never reach the wiki"
    );
}

#[tokio::test]
async fn bare_url_apply_gate_refuses_with_zero_writes() {
    let backend = spawn_mock_wiki_backend("unused page text").await;
    let config = wiki_config_for_backend(&backend.base_url);
    let editor = bare_url_test_editor("https://example.org/article");
    let client = crate::runtime_adapters::BearerHttpClient::new(
        reqwest::Client::new(),
        "test-access-token".to_string(),
    );
    let payload = bare_url_apply_payload(None);

    let error = crate::citation_routes::execute_bare_url_apply(&client, &config, &payload, &editor)
        .await
        .expect_err("unconfigured wiki must refuse");

    let sp42_core::ActionError::Execution { code, .. } = error;
    assert_eq!(code.as_deref(), Some("bare-url-repair-not-enabled"));
    assert!(
        editor.invocations().is_empty(),
        "gate refusal must not touch the editor"
    );
    assert_eq!(
        backend
            .total_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "gate refusal must not reach the wiki at all"
    );
}

#[test]
fn editor_errors_map_to_action_error_codes() {
    let error = sp42_core::WikitextEditorError::NotConfigured {
        wiki_id: "frwiki".to_string(),
    };
    let mapped = crate::action_routes::action_error_from_editor(&error);
    let sp42_core::ActionError::Execution {
        code,
        http_status,
        retryable,
        ..
    } = mapped;
    assert_eq!(code.as_deref(), Some("editor-not-configured"));
    assert_eq!(
        http_status,
        Some(400),
        "configuration gaps surface as client error (400)"
    );
    assert!(!retryable);

    let error = sp42_core::WikitextEditorError::Unavailable {
        message: "down".to_string(),
        retryable: true,
    };
    let mapped = crate::action_routes::action_error_from_editor(&error);
    let sp42_core::ActionError::Execution {
        code,
        http_status,
        retryable,
        ..
    } = mapped;
    assert_eq!(code.as_deref(), Some("editor-unavailable"));
    assert_eq!(
        http_status,
        Some(502),
        "upstream unavailability surfaces as 502"
    );
    assert!(retryable);
}

#[test]
fn action_error_response_preserves_carried_status() {
    let drift = sp42_core::ActionError::Execution {
        message: "anchor drifted".to_string(),
        code: Some("node-drift".to_string()),
        http_status: Some(409),
        retryable: false,
    };
    assert_eq!(
        crate::action_routes::action_error_response(&drift).0,
        axum::http::StatusCode::CONFLICT
    );

    let missing = sp42_core::ActionError::Execution {
        message: "page gone".to_string(),
        code: Some("editor-missing-target".to_string()),
        http_status: Some(404),
        retryable: false,
    };
    assert_eq!(
        crate::action_routes::action_error_response(&missing).0,
        axum::http::StatusCode::NOT_FOUND
    );

    let not_configured = sp42_core::ActionError::Execution {
        message: "not configured".to_string(),
        code: Some("editor-not-configured".to_string()),
        http_status: Some(501),
        retryable: false,
    };
    assert_eq!(
        crate::action_routes::action_error_response(&not_configured).0,
        axum::http::StatusCode::NOT_IMPLEMENTED
    );

    let no_status = sp42_core::ActionError::Execution {
        message: "backend down".to_string(),
        code: Some("editor-unavailable".to_string()),
        http_status: None,
        retryable: true,
    };
    assert_eq!(
        crate::action_routes::action_error_response(&no_status).0,
        axum::http::StatusCode::BAD_GATEWAY
    );
}

/// POST a JSON body to a review route with the bridge cookie + CSRF header
/// and return the status plus parsed JSON body.
async fn post_review_json(
    router: Router,
    cookie: &str,
    path: &str,
    body: &serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(axum::http::header::COOKIE, cookie)
                .header(CSRF_HEADER_NAME, "csrf-token")
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("request should build"),
        )
        .await
        .expect("review request should succeed");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("review response body should read");
    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, value)
}

#[tokio::test]
async fn review_routes_require_an_authenticated_bridge_session() {
    let state = test_state();
    let router = build_router(state);

    let response = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(sp42_core::routes::DEV_REVIEW_POLL_PATH)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({"wiki_id": "frwiki", "title": "Exemple", "wait_ms": 1})
                        .to_string(),
                ))
                .expect("request should build"),
        )
        .await
        .expect("poll request should succeed");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// A router with an installed bridge session, ready for review requests.
async fn review_test_router() -> (Router, String) {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        "review-agent".to_string(),
        test_session("Reviewer", "secret-token", created_at_ms),
    );
    (
        build_router(state),
        format!("{SESSION_COOKIE_NAME}=review-agent"),
    )
}

#[tokio::test]
async fn review_open_pins_explicit_revision_before_url_revision_without_fetching_latest() {
    let (router, cookie) = review_test_router().await;
    for (explicit, expected) in [(0, 37), (42, 42)] {
        let body = serde_json::json!({
            "wiki_id":"frwiki",
            "target":"https://fr.wikipedia.org/w/index.php?title=Exemple&oldid=37",
            "rev_id":explicit,
        });
        let (status, response) = post_review_json(
            router.clone(),
            &cookie,
            sp42_core::routes::DEV_REVIEW_OPEN_PATH,
            &body,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response["session"]["title"], "Exemple");
        assert_eq!(response["session"]["rev_id"], expected);
    }
}

#[tokio::test]
async fn ten_review_opens_queue_by_canonical_title_before_resolving_latest() {
    use sp42_core::routes::DEV_REVIEW_OPEN_PATH;
    use tokio::sync::Notify;

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let request_started = started.clone();
    let resume = release.clone();
    let mock = Router::new().fallback(move || {
        let request_started = request_started.clone();
        let resume = resume.clone();
        async move {
            request_started.notify_one();
            resume.notified().await;
            Json(serde_json::json!({"query":{"pages":[{"revisions":[{"revid":42}]}]}}))
        }
    });
    let (base, server) = spawn_test_server(mock).await;
    let mut state = test_state();
    state.capability_targets.api_url = Some(format!("{base}/w/api.php"));
    state.sessions.write().await.insert(
        "agent".into(),
        test_session("Reviewer", "fixture", now_ms()),
    );
    let router = build_router(state.clone());
    let cookie = session_cookie_header("agent");
    let latest = serde_json::json!({"wiki_id":"frwiki","target":"Page_name","rev_id":0});
    let first = post_review_json(router.clone(), &cookie, DEV_REVIEW_OPEN_PATH, &latest);
    tokio::pin!(first);
    tokio::select! {
        () = started.notified() => (),
        result = &mut first => panic!("latest open finished prematurely: {:?}", result.0),
    }
    let opens = (1..=9)
        .map(|rev_id| serde_json::json!({"wiki_id":"frwiki","target":"Page name","rev_id":rev_id}))
        .collect::<Vec<_>>();
    let rest = futures::future::join_all(
        opens
            .iter()
            .map(|body| post_review_json(router.clone(), &cookie, DEV_REVIEW_OPEN_PATH, body)),
    );
    tokio::pin!(rest);
    assert!(futures::poll!(&mut rest).is_pending());
    assert!(state.review_sessions.read().await.is_empty());
    release.notify_one();
    assert_eq!(first.await.1["session"]["rev_id"], 42);
    for (status, _) in rest.await {
        assert_eq!(status, StatusCode::OK);
    }
    let sessions = state.review_sessions.read().await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions.values().next().expect("opened").session.rev_id, 9);
    server.stop().await;
}

#[tokio::test]
async fn review_session_loop_delivers_operator_feedback_to_the_agent() {
    let (router, cookie) = review_test_router().await;

    // Open on a pasted URL: the title unwraps and the pinned rev is recorded.
    let (status, open) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "target": "https://fr.wikipedia.org/wiki/Exemple",
            "rev_id": 42,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open["session"]["title"], "Exemple");
    assert_eq!(open["session"]["rev_id"], 42);
    assert_eq!(open["session"]["status"], "open");
    assert_eq!(open["contract_version"], 1);

    // No feedback yet: a bounded poll reports waiting.
    let poll_body = serde_json::json!({"wiki_id": "frwiki", "title": "Exemple", "wait_ms": 1});
    let (status, poll) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &poll_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "waiting");

    // The operator queues an anchored prompt and ends the session in one action.
    let (status, queued) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_PROMPTS_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "prompts": [{
                "kind": "text",
                "prompt": "this quote is not in the source",
                "anchor": {"block_ordinal": 3, "ref_id": "cite_ref-a_1-0", "selected_text": "quote"},
            }],
            "end_session": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(queued["queued"], 1);

    // Feedback queued before the end still delivers, flagged as the final batch.
    let (status, poll) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &poll_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "feedback");
    assert_eq!(poll["session_ended"], true);
    assert_eq!(poll["ended_by"], "operator");
    assert_eq!(poll["prompts"][0]["anchor"]["block_ordinal"], 3);

    // A later poll reports the operator end with reopen etiquette.
    let (status, poll) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &poll_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "ended");
    assert!(
        poll["next_step"]
            .as_str()
            .expect("next_step should be a string")
            .contains("do not reopen"),
    );
}

#[tokio::test]
async fn review_mutations_ring_the_coordination_room() {
    let state = test_state();
    state.sessions.write().await.insert(
        "review-agent".to_string(),
        test_session("Reviewer", "secret-token", now_ms()),
    );
    // A panel is listening on the wiki's room before the agent acts.
    let mut room = state.coordination.connect_client("frwiki").await;
    let router = build_router(state);
    let cookie = format!("{SESSION_COOKIE_NAME}=review-agent");

    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let envelope = tokio::time::timeout(Duration::from_secs(5), room.recv())
        .await
        .expect("open should ring the room promptly")
        .expect("room channel should stay open");
    assert_eq!(envelope.sender_id, crate::review_routes::SERVER_SENDER_ID);
    let message =
        sp42_coordination::decode_message(&envelope.payload).expect("signal should decode");
    let sp42_coordination::CoordinationMessage::ReviewSignal(signal) = message else {
        panic!("expected a review signal, got {message:?}");
    };
    assert_eq!(signal.wiki_id, "frwiki");
    assert_eq!(signal.session.title, "Exemple");
    assert_eq!(signal.session.rev_id, 42);

    // Queueing feedback rings again, carrying the pending count so a panel
    // can badge without a round-trip.
    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_PROMPTS_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "prompts": [{"kind": "message", "prompt": "check the lede"}],
            "end_session": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let envelope = tokio::time::timeout(Duration::from_secs(5), room.recv())
        .await
        .expect("queue should ring the room promptly")
        .expect("room channel should stay open");
    let message =
        sp42_coordination::decode_message(&envelope.payload).expect("signal should decode");
    let sp42_coordination::CoordinationMessage::ReviewSignal(signal) = message else {
        panic!("expected a review signal, got {message:?}");
    };
    assert_eq!(signal.session.pending_prompts, 1);

    // Draining the feedback rings once more so the panel's badge does not
    // sit on the stale pending count.
    let (status, poll) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "title": "Exemple", "wait_ms": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "feedback");
    let envelope = tokio::time::timeout(Duration::from_secs(5), room.recv())
        .await
        .expect("a drained poll should ring the room promptly")
        .expect("room channel should stay open");
    let message =
        sp42_coordination::decode_message(&envelope.payload).expect("signal should decode");
    let sp42_coordination::CoordinationMessage::ReviewSignal(signal) = message else {
        panic!("expected a review signal, got {message:?}");
    };
    assert_eq!(signal.session.pending_prompts, 0);
    assert_eq!(signal.session.status, sp42_core::ReviewSessionStatus::Open);
}

#[tokio::test]
async fn review_queue_refuses_an_ended_session_and_replies_surface_in_open() {
    let (router, cookie) = review_test_router().await;

    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The agent posts a summary; the operator surface must be able to read
    // it back (an invisible reply would be write-only).
    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_REPLY_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "text": "opened — start with the lede",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, open) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open["chat"][0]["role"], "agent");
    assert_eq!(open["chat"][0]["text"], "opened — start with the lede");

    // The operator ends the session; a later plain queue must not silently
    // flip it back to feedback around the reopen gate.
    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_PROMPTS_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "prompts": [],
            "end_session": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, refused) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_PROMPTS_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "prompts": [{"kind": "message", "prompt": "too late"}],
            "end_session": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "review-session-ended");

    // A nonblocking poll (explicit wait_ms: 0) reports the end immediately.
    let (status, poll) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "title": "Exemple", "wait_ms": 0}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "ended");
}

#[tokio::test]
async fn review_findings_attach_and_overlay_the_next_open() {
    let (router, cookie) = review_test_router().await;

    // Attaching to a page with no session refuses.
    let marker = serde_json::json!({
        "ref_id": "cite_ref-a_1-0",
        "verdict": "not_supported",
        "claim": "Cats bark.",
    });
    let attach_body = serde_json::json!({
        "wiki_id": "frwiki",
        "title": "Exemple",
        "rev_id": 42,
        "findings": [marker],
    });
    let (status, refused) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_FINDINGS_PATH,
        &attach_body,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(refused["code"], "review-session-not-found");

    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A report produced against another revision must not overlay this one.
    let mut stale = attach_body.clone();
    stale["rev_id"] = serde_json::json!(41);
    let (status, refused) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_FINDINGS_PATH,
        &stale,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "review-findings-revision-mismatch");

    let (status, attached) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_FINDINGS_PATH,
        &attach_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(attached["attached"], 1);
    assert_eq!(attached["session"]["findings"], 1);

    // The next open carries the overlay. The scripted editor exposes no
    // blocks, so the marker surfaces as unanchored rather than dropping;
    // block-level joins are covered by the platform unit tests.
    let (status, open) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open["unanchored_findings"][0]["ref_id"], "cite_ref-a_1-0");
    assert_eq!(open["unanchored_findings"][0]["verdict"], "not_supported");
    assert!(
        open["next_step"]
            .as_str()
            .expect("next_step should be a string")
            .contains("1 verification finding"),
    );
}

#[tokio::test]
async fn review_reopen_gate_requires_explicit_reopen_after_operator_end() {
    let (router, cookie) = review_test_router().await;

    // Open, then let the operator end the session with no further feedback.
    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "target": "Exemple", "rev_id": 42}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_PROMPTS_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "title": "Exemple",
            "prompts": [],
            "end_session": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A plain reopen refuses; an explicit reopen resumes.
    let open_body = serde_json::json!({
        "wiki_id": "frwiki",
        "target": "Exemple",
        "rev_id": 42,
    });
    let (status, refused) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &open_body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "review-session-operator-ended");

    let (status, reopened) = post_review_json(
        router.clone(),
        &cookie,
        sp42_core::routes::DEV_REVIEW_OPEN_PATH,
        &serde_json::json!({
            "wiki_id": "frwiki",
            "target": "Exemple",
            "rev_id": 42,
            "reopen": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reopened["session"]["status"], "open");

    // The listing shows the resumed session.
    let response = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(sp42_core::routes::DEV_REVIEW_SESSIONS_PATH)
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("sessions request should succeed");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("sessions body should read");
    let sessions: serde_json::Value =
        serde_json::from_slice(&bytes).expect("sessions body should parse");
    assert_eq!(sessions["sessions"][0]["title"], "Exemple");
}

#[tokio::test]
async fn review_poll_reports_missing_for_an_unopened_page() {
    let state = test_state();
    let created_at_ms = now_ms();
    state.sessions.write().await.insert(
        "review-agent".to_string(),
        test_session("Reviewer", "secret-token", created_at_ms),
    );
    let router = build_router(state);
    let cookie = format!("{SESSION_COOKIE_NAME}=review-agent");

    let (status, poll) = post_review_json(
        router,
        &cookie,
        sp42_core::routes::DEV_REVIEW_POLL_PATH,
        &serde_json::json!({"wiki_id": "frwiki", "title": "Nowhere", "wait_ms": 1}),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll["status"], "missing");
}
