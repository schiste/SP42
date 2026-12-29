use sp42_coordination::CoordinationSnapshot;
use sp42_reporting::ServerDebugSummary;

use super::{auth, coordination, debug, http, pwa};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserBootstrapSnapshot {
    pub pwa: pwa::PwaEnvironmentStatus,
    pub dev_auth_bootstrap: auth::DevAuthBootstrapStatus,
    pub coordination: CoordinationSnapshot,
    pub runtime: debug::RuntimeDebugStatus,
    pub server_debug: ServerDebugSummary,
    pub errors: Vec<String>,
}

#[cfg(target_arch = "wasm32")]
pub async fn collect_browser_bootstrap_snapshot() -> BrowserBootstrapSnapshot {
    // Keep all five operations inside the root read ticket. A failed endpoint
    // must not cancel independent diagnostics or change their display order.
    let (pwa, auth, coordination, runtime, server) = futures::join!(
        pwa::initialize_pwa(),
        auth::fetch_dev_auth_bootstrap_status(),
        coordination::fetch_coordination_snapshot(),
        debug::fetch_runtime_debug_status(),
        debug::fetch_server_debug_summary(),
    );
    assemble_snapshot(pwa, auth, coordination, runtime, server)
}

fn assemble_snapshot(
    pwa: pwa::PwaEnvironmentStatus,
    auth: Result<auth::DevAuthBootstrapStatus, String>,
    coordination: Result<CoordinationSnapshot, String>,
    runtime: Result<debug::RuntimeDebugStatus, String>,
    server: Result<ServerDebugSummary, String>,
) -> BrowserBootstrapSnapshot {
    let mut errors = Vec::new();

    let dev_auth_bootstrap = match auth {
        Ok(status) => status,
        Err(error) => {
            errors.push(format!("dev auth bootstrap: {error}"));
            auth::preview_dev_auth_bootstrap_status()
        }
    };

    let coordination = match coordination {
        Ok(snapshot) => snapshot,
        Err(error) => {
            errors.push(format!("coordination snapshot: {error}"));
            coordination::preview_coordination_snapshot()
        }
    };

    let runtime = match runtime {
        Ok(status) => status,
        Err(error) => {
            errors.push(format!("runtime debug: {error}"));
            debug::preview_runtime_debug_status()
        }
    };

    let server_debug = match server {
        Ok(summary) => summary,
        Err(error) => {
            errors.push(format!("server debug summary: {error}"));
            debug::preview_server_debug_summary()
        }
    };

    BrowserBootstrapSnapshot {
        pwa,
        dev_auth_bootstrap,
        coordination,
        runtime,
        server_debug,
        errors,
    }
}

const DEV_AUTH_BOOTSTRAP: &str = "__SP42_DEV_AUTH_BOOTSTRAP__";
const COORDINATION_ROOMS: &str = "__SP42_COORDINATION_ROOMS__";
const RUNTIME_STATUS: &str = "__SP42_RUNTIME_STATUS__";
const SERVER_DEBUG: &str = "__SP42_SERVER_DEBUG__";
const BOOTSTRAP_ERRORS: &str = "__SP42_BOOTSTRAP_ERRORS__";

/// Retire only session-dependent globals. PWA status belongs to the shell.
pub(crate) fn clear_session_status() {
    if let Some(window) = super::globals::browser_window() {
        clear_status_properties(window.as_ref());
    }
}

fn clear_status_properties(target: &js_sys::Object) {
    for name in [
        DEV_AUTH_BOOTSTRAP,
        COORDINATION_ROOMS,
        RUNTIME_STATUS,
        SERVER_DEBUG,
        BOOTSTRAP_ERRORS,
    ] {
        let key = name.into();
        // Non-configurable properties can still be writable.
        if !matches!(js_sys::Reflect::delete_property(target, &key), Ok(true))
            && !matches!(
                js_sys::Reflect::set(target, &key, &js_sys::Array::new()),
                Ok(true)
            )
        {
            super::console::warn("[SP42] Could not clear session diagnostics.");
        }
    }
}

#[must_use]
pub fn bootstrap_status_sections(
    snapshot: &BrowserBootstrapSnapshot,
) -> Vec<(&'static str, Vec<String>)> {
    // These are window globals. Keep the error count and configuration
    // presence flags, but omit raw browser errors and local filesystem paths.
    let mut pwa_lines = pwa::pwa_status_lines(&snapshot.pwa);
    pwa_lines.retain(|line| !line.starts_with("  error: "));
    let mut auth_lines = auth::bootstrap_status_lines(&snapshot.dev_auth_bootstrap);
    auth_lines.retain(|line| !line.starts_with("source_path="));

    let mut sections = vec![
        ("__SP42_PWA_STATUS__", pwa_lines),
        (DEV_AUTH_BOOTSTRAP, auth_lines),
        (
            COORDINATION_ROOMS,
            coordination::coordination_snapshot_lines(&snapshot.coordination),
        ),
        (
            RUNTIME_STATUS,
            debug::runtime_debug_status_lines(&snapshot.runtime),
        ),
        (
            SERVER_DEBUG,
            debug::server_debug_summary_lines(&snapshot.server_debug),
        ),
    ];

    if !snapshot.errors.is_empty() {
        let diagnostics = snapshot
            .errors
            .iter()
            .map(|error| public_bootstrap_error(error))
            .collect();
        sections.push((BOOTSTRAP_ERRORS, diagnostics));
    }

    sections
}

fn public_bootstrap_error(error: &str) -> String {
    let operation = match error.split_once(": ") {
        Some((
            name @ ("dev auth bootstrap"
            | "coordination snapshot"
            | "runtime debug"
            | "server debug summary"),
            _,
        )) => name,
        _ => "bootstrap",
    };
    match http::diagnostic_status(error) {
        Some(status) => format!("{operation}: HTTP {status}"),
        None => format!("{operation}: unavailable"),
    }
}

#[must_use]
pub fn bootstrap_error_lines(error: &str) -> Vec<String> {
    vec![format!("error={}", public_bootstrap_error(error))]
}

#[cfg(test)]
mod tests {
    use super::{BrowserBootstrapSnapshot, bootstrap_error_lines, bootstrap_status_sections};
    use sp42_coordination::CoordinationSnapshot;
    use sp42_core::{
        DevAuthActionTokenAvailability, DevAuthCapabilityReport, DevAuthProbeAcceptance,
        DevAuthSessionStatus, LocalOAuthConfigStatus,
    };
    use sp42_reporting::ServerDebugSummary;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn retiring_a_session_removes_diagnostics_without_touching_shell_configuration() {
        let target = js_sys::Object::new();
        let private = [
            "__SP42_DEV_AUTH_BOOTSTRAP__",
            "__SP42_COORDINATION_ROOMS__",
            "__SP42_RUNTIME_STATUS__",
            "__SP42_SERVER_DEBUG__",
            "__SP42_BOOTSTRAP_ERRORS__",
        ];
        let public = ["__SP42_PWA_STATUS__", "__SP42_RUNTIME_CONFIG__"];
        for key in private.into_iter().chain(public) {
            assert!(js_sys::Reflect::set(&target, &key.into(), &"old".into()).unwrap());
        }
        super::clear_status_properties(&target);
        for key in private {
            assert!(!js_sys::Reflect::has(&target, &key.into()).unwrap());
        }
        for key in public {
            assert!(js_sys::Reflect::has(&target, &key.into()).unwrap());
        }
    }

    #[wasm_bindgen_test]
    fn diagnostic_failures_keep_endpoint_order_and_successful_siblings() {
        let mut runtime = super::debug::preview_runtime_debug_status();
        runtime.uptime_ms = 123;
        let snapshot = super::assemble_snapshot(
            super::pwa::preview_pwa_environment(),
            Err("A".into()),
            Err("B".into()),
            Ok(runtime),
            Err("D".into()),
        );
        assert_eq!(snapshot.runtime.uptime_ms, 123);
        assert_eq!(
            snapshot.errors,
            [
                "dev auth bootstrap: A",
                "coordination snapshot: B",
                "server debug summary: D",
            ]
        );
    }

    #[wasm_bindgen_test]
    fn bootstrap_error_lines_prefix_error() {
        assert_eq!(
            bootstrap_error_lines("localhost unavailable"),
            vec!["error=bootstrap: unavailable".to_string()]
        );
    }

    #[wasm_bindgen_test]
    fn bootstrap_sections_include_error_section_when_present() {
        let snapshot = BrowserBootstrapSnapshot {
            pwa: super::pwa::PwaEnvironmentStatus {
                secure_context: true,
                online: true,
                service_worker_supported: true,
                service_worker_controlled: true,
                manifest_href: Some("/manifest.json".to_string()),
                registration_scope: Some("/".to_string()),
                waiting_worker: false,
                active_worker: true,
                active_cache: Some("sp42-shell-v5".to_string()),
                install_prompt_available: false,
                shell_mode: super::pwa::PwaShellMode::BrowserTab,
                browser_context: super::pwa::PwaBrowserContext {
                    display_mode_standalone: false,
                    ios_device: false,
                    browser_label: Some("Chromium".to_string()),
                },
                errors: vec!["private-canary".to_string()],
            },
            dev_auth_bootstrap: super::auth::DevAuthBootstrapStatus {
                bootstrap_ready: true,
                oauth: LocalOAuthConfigStatus::default(),
                session: DevAuthSessionStatus {
                    authenticated: false,
                    username: None,
                    scopes: vec![],
                    expires_at_ms: None,
                    token_present: false,
                    bridge_mode: "browser-preview".to_string(),
                    csrf_token: None,
                    local_token_available: false,
                },
                source_path: Some("private-canary".to_string()),
            },
            coordination: CoordinationSnapshot::default(),
            runtime: super::debug::RuntimeDebugStatus {
                project: "SP42".to_string(),
                uptime_ms: 1,
                auth: DevAuthSessionStatus {
                    authenticated: false,
                    username: None,
                    scopes: vec![],
                    expires_at_ms: None,
                    token_present: false,
                    bridge_mode: "browser-preview".to_string(),
                    csrf_token: None,
                    local_token_available: false,
                },
                oauth: LocalOAuthConfigStatus::default(),
                bootstrap: super::auth::DevAuthBootstrapStatus {
                    bootstrap_ready: true,
                    oauth: LocalOAuthConfigStatus::default(),
                    session: DevAuthSessionStatus {
                        authenticated: false,
                        username: None,
                        scopes: vec![],
                        expires_at_ms: None,
                        token_present: false,
                        bridge_mode: "browser-preview".to_string(),
                        csrf_token: None,
                        local_token_available: false,
                    },
                    source_path: None,
                },
                coordination: CoordinationSnapshot::default(),
            },
            server_debug: ServerDebugSummary {
                project: "SP42".to_string(),
                auth: DevAuthSessionStatus {
                    authenticated: false,
                    username: None,
                    scopes: vec![],
                    expires_at_ms: None,
                    token_present: false,
                    bridge_mode: "browser-preview".to_string(),
                    csrf_token: None,
                    local_token_available: false,
                },
                oauth: LocalOAuthConfigStatus::default(),
                capabilities: DevAuthCapabilityReport {
                    checked: false,
                    wiki_id: "frwiki".to_string(),
                    username: None,
                    oauth_grants: vec![],
                    wiki_groups: vec![],
                    wiki_rights: vec![],
                    acceptance: DevAuthProbeAcceptance {
                        profile_accepted: false,
                        userinfo_accepted: false,
                    },
                    token_availability: DevAuthActionTokenAvailability {
                        csrf_token_available: false,
                        patrol_token_available: false,
                        rollback_token_available: false,
                    },
                    capabilities: sp42_core::DevAuthDerivedCapabilities::default(),
                    notes: vec![],
                    error: None,
                },
                coordination: CoordinationSnapshot::default(),
            },
            errors: vec![
                "runtime debug: fetch runtime debug status: HTTP 403: private-canary".to_string(),
                "private-canary: transport error".to_string(),
            ],
        };

        let sections = bootstrap_status_sections(&snapshot);

        assert!(
            sections
                .iter()
                .all(|(_, lines)| lines.iter().all(|line| !line.contains("private-canary")))
        );
        let section = |name: &str| &sections.iter().find(|(key, _)| *key == name).unwrap().1;
        assert!(
            section("__SP42_PWA_STATUS__")
                .iter()
                .any(|line| line == "errors=1")
        );
        assert_eq!(
            section("__SP42_BOOTSTRAP_ERRORS__").as_slice(),
            ["runtime debug: HTTP 403", "bootstrap: unavailable"]
        );
    }
}
