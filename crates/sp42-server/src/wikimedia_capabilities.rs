use reqwest::Client;
use serde::Deserialize;
use tracing::{debug, warn};

use sp42_core::{
    DevAuthActionTokenAvailability, DevAuthCapabilityReadiness, DevAuthCapabilityReport,
    DevAuthDerivedCapabilities, DevAuthEditCapabilities, DevAuthModerationCapabilities,
    DevAuthProbeAcceptance, LocalOAuthConfigStatus, WikiConfig,
};
use sp42_wiki::{
    WikiActionTokenAvailability, WikiCapabilityProfile, WikiCapabilityProfileInput,
    derive_wiki_capability_profile,
};

use crate::runtime_adapters::auth_json_scoped;

const PROFILE_URL: &str = "https://meta.wikimedia.org/w/rest.php/oauth2/resource/profile";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityProbeTargets {
    pub profile_url: String,
    pub api_url: Option<String>,
}

impl Default for CapabilityProbeTargets {
    fn default() -> Self {
        Self {
            profile_url: PROFILE_URL.to_string(),
            api_url: None,
        }
    }
}

#[derive(Clone, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
pub(crate) struct OAuthProfile {
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) grants: Vec<String>,
}

#[derive(Deserialize)]
struct UserInfoEnvelope {
    query: UserInfoQuery,
}

#[derive(Deserialize)]
struct UserInfoQuery {
    userinfo: UserInfoPayload,
}

#[derive(Deserialize)]
struct UserInfoPayload {
    name: String,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    rights: Vec<String>,
}

#[derive(Deserialize)]
struct TokenEnvelope {
    query: TokenQuery,
}

#[derive(Deserialize)]
struct TokenQuery {
    tokens: TokenPayload,
}

#[derive(Deserialize)]
struct TokenPayload {
    csrftoken: Option<String>,
    patroltoken: Option<String>,
    rollbacktoken: Option<String>,
}

pub async fn probe_with_targets(
    client: &Client,
    token: Option<&str>,
    oauth_status: &LocalOAuthConfigStatus,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    validated_profile: Option<OAuthProfile>,
) -> DevAuthCapabilityReport {
    probe(
        client,
        token,
        oauth_status,
        config,
        targets,
        validated_profile,
        &|| {},
    )
    .await
}

pub(crate) async fn probe_scoped(
    client: &Client,
    token: Option<&str>,
    oauth_status: &LocalOAuthConfigStatus,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    on_denial: &(dyn Fn() + Send + Sync),
) -> DevAuthCapabilityReport {
    probe(
        client,
        token,
        oauth_status,
        config,
        targets,
        None,
        on_denial,
    )
    .await
}

async fn probe(
    client: &Client,
    token: Option<&str>,
    oauth_status: &LocalOAuthConfigStatus,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    validated_profile: Option<OAuthProfile>,
    on_denial: &(dyn Fn() + Send + Sync),
) -> DevAuthCapabilityReport {
    let mut report = DevAuthCapabilityReport {
        wiki_id: config.wiki_id.clone(),
        ..DevAuthCapabilityReport::default()
    };

    let Some(token) = token.filter(|value| !value.trim().is_empty()) else {
        report.error =
            Some("WIKIMEDIA_ACCESS_TOKEN is missing from .env.wikimedia.local".to_string());
        report
            .notes
            .push("No local dev token is configured.".to_string());
        return report;
    };

    match fetch_report(client, token, config, targets, validated_profile, on_denial).await {
        Ok(mut fetched) => {
            fetched.notes.extend(base_notes(oauth_status));
            fetched
        }
        Err(error) => {
            warn!(
                wiki_id = config.wiki_id.as_str(),
                "wikimedia capability probe failed"
            );
            report.checked = true;
            report.error = Some(error);
            report.notes.extend(base_notes(oauth_status));
            report
        }
    }
}

async fn fetch_report(
    client: &Client,
    token: &str,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    validated_profile: Option<OAuthProfile>,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<DevAuthCapabilityReport, String> {
    debug!(
        wiki_id = config.wiki_id.as_str(),
        "probing wikimedia capabilities"
    );
    let profile = match validated_profile {
        Some(profile) => profile,
        None => fetch_profile(client, token, targets, on_denial).await?,
    };
    // Both responses must be observed even if userinfo fails first.
    let (userinfo, tokens) = tokio::join!(
        fetch_userinfo(client, token, config, targets, on_denial),
        fetch_action_tokens(client, token, config, targets, on_denial),
    );
    // Keep the userinfo error first even when token lookup finishes earlier.
    Ok(derive_report(config, profile, userinfo?, &tokens?))
}

async fn fetch_profile(
    client: &Client,
    token: &str,
    targets: &CapabilityProbeTargets,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<OAuthProfile, String> {
    auth_json_scoped(
        client.get(&targets.profile_url).bearer_auth(token),
        "profile probe",
        on_denial,
    )
    .await
}

async fn fetch_userinfo(
    client: &Client,
    token: &str,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<UserInfoPayload, String> {
    let endpoint = api_url(config, targets);
    let params = [
        ("action", "query"),
        ("meta", "userinfo"),
        ("uiprop", "rights|groups"),
        ("format", "json"),
        ("formatversion", "2"),
    ];
    let envelope: UserInfoEnvelope = auth_json_scoped(
        client.get(endpoint).bearer_auth(token).query(&params),
        "userinfo probe",
        on_denial,
    )
    .await?;
    Ok(envelope.query.userinfo)
}

async fn fetch_action_tokens(
    client: &Client,
    token: &str,
    config: &WikiConfig,
    targets: &CapabilityProbeTargets,
    on_denial: &(dyn Fn() + Send + Sync),
) -> Result<TokenPayload, String> {
    let endpoint = api_url(config, targets);
    let params = [
        ("action", "query"),
        ("meta", "tokens"),
        ("type", "patrol|rollback|csrf"),
        ("format", "json"),
        ("formatversion", "2"),
    ];
    let envelope: TokenEnvelope = auth_json_scoped(
        client.get(endpoint).bearer_auth(token).query(&params),
        "tokens probe",
        on_denial,
    )
    .await?;
    Ok(envelope.query.tokens)
}

fn api_url(config: &WikiConfig, targets: &CapabilityProbeTargets) -> String {
    targets
        .api_url
        .clone()
        .unwrap_or_else(|| config.api_url.to_string())
}

fn derive_report(
    config: &WikiConfig,
    profile: OAuthProfile,
    userinfo: UserInfoPayload,
    tokens: &TokenPayload,
) -> DevAuthCapabilityReport {
    let oauth_grants = sort_strings(profile.grants);
    let wiki_groups = sort_strings(userinfo.groups);
    let wiki_rights = sort_strings(userinfo.rights);

    let csrf_token_available = token_present(tokens.csrftoken.as_deref());
    let patrol_token_available = token_present(tokens.patroltoken.as_deref());
    let rollback_token_available = token_present(tokens.rollbacktoken.as_deref());
    let WikiCapabilityProfile {
        read,
        editing,
        moderation,
        mut notes,
    } = derive_wiki_capability_profile(&WikiCapabilityProfileInput {
        wiki_id: &config.wiki_id,
        oauth_grants: &oauth_grants,
        wiki_rights: &wiki_rights,
        tokens: WikiActionTokenAvailability {
            csrf_token_available,
            patrol_token_available,
            rollback_token_available,
        },
    });
    notes.push(format!(
        "Capability probe verified profile, userinfo, and token endpoints for {}.",
        config.wiki_id
    ));

    DevAuthCapabilityReport {
        checked: true,
        wiki_id: config.wiki_id.clone(),
        username: Some(profile.username).or(Some(userinfo.name)),
        oauth_grants,
        wiki_groups,
        wiki_rights,
        acceptance: DevAuthProbeAcceptance {
            profile_accepted: true,
            userinfo_accepted: true,
        },
        token_availability: DevAuthActionTokenAvailability {
            csrf_token_available,
            patrol_token_available,
            rollback_token_available,
        },
        capabilities: DevAuthDerivedCapabilities {
            read: DevAuthCapabilityReadiness {
                can_authenticate: read.can_authenticate,
                can_query_userinfo: read.can_query_userinfo,
                can_read_recent_changes: read.can_read_recent_changes,
            },
            editing: DevAuthEditCapabilities {
                can_edit: editing.can_edit,
                can_undo: editing.can_undo,
            },
            moderation: DevAuthModerationCapabilities {
                can_patrol: moderation.can_patrol,
                can_rollback: moderation.can_rollback,
            },
        },
        notes,
        error: None,
    }
}

fn base_notes(oauth_status: &LocalOAuthConfigStatus) -> Vec<String> {
    let mut notes = Vec::new();

    if !oauth_status.client_id_present {
        notes.push(
            "WIKIMEDIA_CLIENT_APPLICATION_KEY is not set in .env.wikimedia.local.".to_string(),
        );
    }
    if !oauth_status.client_secret_present {
        notes.push(
            "WIKIMEDIA_CLIENT_APPLICATION_SECRET is not set in .env.wikimedia.local.".to_string(),
        );
    }

    notes
}

fn sort_strings(values: Vec<String>) -> Vec<String> {
    let mut values = values;
    values.sort();
    values
}

fn token_present(value: Option<&str>) -> bool {
    value.is_some_and(|entry| !entry.is_empty() && entry != "+\\")
}

#[cfg(test)]
mod tests {
    use reqwest::Client;
    use serde::Deserialize;
    use sp42_core::LocalOAuthConfigStatus;
    use sp42_wiki::WikiRegistry;

    use super::{
        CapabilityProbeTargets, OAuthProfile, TokenPayload, UserInfoPayload, derive_report,
        probe_scoped, probe_with_targets,
    };

    fn default_wiki_config() -> sp42_core::WikiConfig {
        WikiRegistry::embedded_default()
            .expect("embedded wiki registry should load")
            .default_config()
    }

    #[tokio::test]
    async fn scoped_probes_observe_denials_even_when_another_error_is_reported() {
        use axum::{Router, extract::Query, http::StatusCode, routing::get};
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/profile", get(|| async { r#"{"username":"fixture"}"# }))
            .route("/expired", get(|| async { StatusCode::UNAUTHORIZED }))
            .route("/busy", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route(
                "/api",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    if params["meta"] == "userinfo" {
                        (StatusCode::SERVICE_UNAVAILABLE, "try later")
                    } else {
                        (StatusCode::OK, r#"{"error":{"code":"assertuserfailed"}}"#)
                    }
                }),
            );
        let _server = crate::tests::MockServer::start(listener, app);
        let client = Client::builder().no_proxy().build().unwrap();
        let status = LocalOAuthConfigStatus {
            client_id_present: true,
            client_secret_present: true,
            access_token_present: true,
        };
        let config = default_wiki_config();
        for (profile, api, expected, message) in [
            (
                "expired",
                "api",
                1,
                "profile probe returned HTTP 401 Unauthorized",
            ),
            (
                "profile",
                "api",
                1,
                "userinfo probe returned HTTP 503 Service Unavailable",
            ),
            (
                "profile",
                "busy",
                0,
                "userinfo probe returned HTTP 503 Service Unavailable",
            ),
        ] {
            let calls = AtomicUsize::new(0);
            let report = probe_scoped(
                &client,
                Some("fixture"),
                &status,
                &config,
                &CapabilityProbeTargets {
                    profile_url: format!("{base}/{profile}"),
                    api_url: Some(format!("{base}/{api}")),
                },
                &|| {
                    calls.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await;
            assert_eq!(report.error.as_deref(), Some(message));
            assert_eq!(calls.load(Ordering::SeqCst), expected);
        }
    }

    #[tokio::test]
    async fn auth_failures_do_not_reveal_endpoints_or_response_bodies() {
        use axum::{Router, http::StatusCode, routing::get};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("address");
        let app = Router::new()
            .route(
                "/error",
                get(|| async { (StatusCode::FORBIDDEN, "body-sentinel") }),
            )
            .route(
                "/invalid",
                get(|| async { r#"{"username":"fixture","grants":"body-sentinel"}"# }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        let client = Client::builder().no_proxy().build().expect("client");
        let status = LocalOAuthConfigStatus {
            client_id_present: true,
            client_secret_present: true,
            access_token_present: true,
        };
        let report = probe_with_targets(
            &client,
            Some("credential-sentinel"),
            &status,
            &default_wiki_config(),
            &CapabilityProbeTargets {
                profile_url: format!("http://{addr}/error?key=query-sentinel"),
                api_url: None,
            },
            None,
        )
        .await;
        assert!(report.checked);
        let message = report.error.as_deref().expect("probe failure");
        assert!(message.contains("profile probe") && message.contains("403"));
        assert!(
            !serde_json::to_string(&report)
                .expect("report")
                .contains("sentinel")
        );
        for endpoint in [
            format!("http://{addr}/invalid?key=query-sentinel"),
            "http://bad host/path-sentinel".to_string(),
        ] {
            let Err(error) = crate::oauth_runtime::fetch_oauth_profile(
                &client,
                "credential-sentinel",
                &endpoint,
            )
            .await
            else {
                panic!("expected profile failure")
            };
            assert!(error.contains("oauth profile fetch"));
            assert!(!error.contains("sentinel"));
        }
        server.abort();
    }

    #[tokio::test]
    async fn callback_profile_is_reused_and_api_reads_overlap_in_error_order() {
        use axum::{Router, http::StatusCode, routing::get};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let both = Arc::new(tokio::sync::Barrier::new(2));
        let app = Router::new()
            .route(
                "/profile",
                get(move || async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    r#"{"username":"fixture"}"#
                }),
            )
            .route(
                "/api",
                get(move || {
                    let both = both.clone();
                    async move {
                        both.wait().await;
                        StatusCode::FORBIDDEN
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = crate::tests::MockServer::start(listener, app);
        let targets = CapabilityProbeTargets {
            profile_url: format!("http://{addr}/profile"),
            api_url: Some(format!("http://{addr}/api")),
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let profile =
            crate::oauth_runtime::fetch_oauth_profile(&client, "fixture", &targets.profile_url)
                .await
                .unwrap();
        let report = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            probe_with_targets(
                &client,
                Some("fixture"),
                &LocalOAuthConfigStatus {
                    client_id_present: true,
                    client_secret_present: true,
                    access_token_present: true,
                },
                &default_wiki_config(),
                &targets,
                Some(profile),
            ),
        )
        .await
        .expect("userinfo and tokens must reach the barrier together");
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            report.error.as_deref(),
            Some("userinfo probe returned HTTP 403 Forbidden")
        );
    }

    #[test]
    fn derives_rollback_as_unavailable_without_wiki_right() {
        let config = default_wiki_config();
        let report = derive_report(
            &config,
            OAuthProfile {
                username: "Schiste".to_string(),
                grants: vec![
                    "basic".to_string(),
                    "editpage".to_string(),
                    "patrol".to_string(),
                    "rollback".to_string(),
                ],
            },
            UserInfoPayload {
                name: "Schiste".to_string(),
                groups: vec![
                    "*".to_string(),
                    "user".to_string(),
                    "autoconfirmed".to_string(),
                    "autopatrolled".to_string(),
                ],
                rights: vec!["edit".to_string(), "patrol".to_string()],
            },
            &TokenPayload {
                csrftoken: Some("csrf".to_string()),
                patroltoken: Some("patrol".to_string()),
                rollbacktoken: Some("rollback".to_string()),
            },
        );

        assert!(report.capabilities.editing.can_edit);
        assert!(report.capabilities.moderation.can_patrol);
        assert!(!report.capabilities.moderation.can_rollback);
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("rollback right"))
        );
    }

    #[tokio::test]
    async fn probe_with_targets_uses_custom_profile_endpoint() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use tokio::net::TcpListener;

        #[derive(Deserialize)]
        struct ApiQuery {
            meta: Option<String>,
            #[serde(rename = "type")]
            r#type: Option<String>,
        }

        async fn profile() -> Json<OAuthProfile> {
            Json(OAuthProfile {
                username: "Schiste".to_string(),
                grants: vec![
                    "basic".to_string(),
                    "editpage".to_string(),
                    "patrol".to_string(),
                    "rollback".to_string(),
                ],
            })
        }

        async fn api(Query(params): Query<ApiQuery>) -> Json<serde_json::Value> {
            let response = match (params.meta.as_deref(), params.r#type.as_deref()) {
                (Some("userinfo"), None) => serde_json::json!({
                    "query": {
                        "userinfo": {
                            "name": "Schiste",
                            "groups": ["*", "user", "autoconfirmed", "autopatrolled"],
                            "rights": ["edit", "patrol", "rollback"]
                        }
                    }
                }),
                (Some("tokens"), Some("patrol|rollback|csrf")) => {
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
                _ => serde_json::json!({ "error": "unexpected request" }),
            };

            Json(response)
        }

        let router = Router::new()
            .route("/oauth2/resource/profile", get(profile))
            .route("/w/api.php", get(api));

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener should bind");
        let addr = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .await
                .expect("mock capability server should run");
        });

        let config = default_wiki_config();
        let report = probe_with_targets(
            &Client::new(),
            Some("token"),
            &LocalOAuthConfigStatus {
                client_id_present: true,
                client_secret_present: true,
                access_token_present: true,
            },
            &config,
            &CapabilityProbeTargets {
                profile_url: format!("http://{addr}/oauth2/resource/profile"),
                api_url: Some(format!("http://{addr}/w/api.php")),
            },
            None,
        )
        .await;

        server.abort();

        assert!(report.checked);
        assert!(report.capabilities.read.can_authenticate);
        assert!(report.capabilities.read.can_query_userinfo);
        assert!(report.capabilities.editing.can_edit);
        assert!(report.capabilities.moderation.can_patrol);
        assert!(report.capabilities.moderation.can_rollback);
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("Capability probe verified"))
        );
        assert_eq!(report.wiki_id, "frwiki");
        assert_eq!(report.username.as_deref(), Some("Schiste"));
    }
}
