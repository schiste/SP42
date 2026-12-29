mod readiness;
mod sidecar;

use readiness::wait_for_sidecar;
use sidecar::{Generation, Sidecar};
use std::env;
use std::error::Error;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use sp42_core::branding::{PROJECT_NAME, USER_AGENT};
use tauri::webview::WebviewWindowBuilder;
use tauri::{App, AppHandle, Manager, RunEvent, WebviewUrl};
use tauri_plugin_shell::ShellExt;
use tauri_plugin_shell::process::{CommandChild, CommandEvent};

const DEFAULT_SIDECAR_BIND_ADDR: &str = "127.0.0.1:8788";
const SIDECAR_COMMAND: &str = "sp42-server";

type SetupResult<T> = Result<T, Box<dyn Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopBackendMode {
    Sidecar,
    Remote,
}

impl DesktopBackendMode {
    fn from_env() -> Result<Self, String> {
        let raw = env::var("SP42_DESKTOP_BACKEND_MODE")
            .or_else(|_| env::var("SP42_DESKTOP_BACKEND"))
            .unwrap_or_else(|_| "sidecar".to_string());

        match raw.trim() {
            "" | "sidecar" | "local" => Ok(Self::Sidecar),
            "remote" | "vps" => Ok(Self::Remote),
            _ => Err("SP42_DESKTOP_BACKEND_MODE must be sidecar or remote".to_string()),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Sidecar => "sidecar",
            Self::Remote => "remote",
        }
    }
}

#[derive(Debug, Clone)]
struct DesktopBackendConfig {
    mode: DesktopBackendMode,
    api_base_url: String,
    default_wiki_id: String,
    sidecar_bind_addr: String,
    runtime_dir: PathBuf,
}

impl DesktopBackendConfig {
    fn load(app: &AppHandle) -> SetupResult<Self> {
        let mode = DesktopBackendMode::from_env().map_err(setup_error)?;
        let sidecar_bind_addr = env::var("SP42_DESKTOP_SIDECAR_BIND_ADDR")
            .or_else(|_| env::var("SP42_BIND_ADDR"))
            .unwrap_or_else(|_| DEFAULT_SIDECAR_BIND_ADDR.to_string());
        let runtime_dir = match env::var_os("SP42_RUNTIME_DIR") {
            Some(path) => PathBuf::from(path),
            None => app.path().app_data_dir()?.join("runtime"),
        };
        let api_base_url = match mode {
            DesktopBackendMode::Sidecar => env::var("SP42_DESKTOP_BACKEND_URL")
                .unwrap_or_else(|_| format!("http://{sidecar_bind_addr}")),
            DesktopBackendMode::Remote => env::var("SP42_DESKTOP_REMOTE_BACKEND_URL")
                .or_else(|_| env::var("SP42_PUBLIC_BASE_URL"))
                .map_err(|_| {
                    setup_error(
                        "remote desktop mode requires SP42_DESKTOP_REMOTE_BACKEND_URL or SP42_PUBLIC_BASE_URL",
                    )
                })?,
        };
        let default_wiki_id = env::var("SP42_DEFAULT_WIKI_ID")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "frwiki".to_string());

        Ok(Self {
            mode,
            api_base_url: normalize_base_url(&api_base_url)?,
            default_wiki_id,
            sidecar_bind_addr,
            runtime_dir,
        })
    }
}

struct Process {
    child: CommandChild,
    monitor: tauri::async_runtime::JoinHandle<()>,
}

pub fn run() -> tauri::Result<()> {
    let context = tauri::generate_context!();
    let sidecar = Arc::new(Sidecar::default());
    let startup = Arc::clone(&sidecar);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .setup(move |app| {
            let config = DesktopBackendConfig::load(app.handle())?;
            let mut launch = None;
            if config.mode == DesktopBackendMode::Sidecar {
                let (generation, ready) = start_sidecar(app.handle(), &config, &startup)?;
                if let Err(error) = wait_for_sidecar(&ready, std::time::Duration::from_secs(30)) {
                    stop_sidecar(startup.take(&generation));
                    return Err(error.into());
                }
                launch = Some(generation);
            }
            let window = create_main_window(app, &config);
            if window.is_err()
                && let Some(generation) = launch
            {
                stop_sidecar(startup.take(&generation));
            }
            window
        })
        .build(context)?;

    app.run(move |_, event| {
        // An ExitRequested event can still be vetoed.
        stop_sidecar(sidecar.take_on_exit(matches!(event, RunEvent::Exit)));
    });
    Ok(())
}

fn start_sidecar(
    app: &AppHandle,
    config: &DesktopBackendConfig,
    sidecar: &Arc<Sidecar<Process>>,
) -> SetupResult<(Generation, std::sync::mpsc::Receiver<()>)> {
    std::fs::create_dir_all(&config.runtime_dir)?;

    let command = app
        .shell()
        .sidecar(SIDECAR_COMMAND)?
        .env("SP42_DEPLOYMENT_MODE", "desktop")
        .env("SP42_SIDECAR_READY", "stdout-v1")
        .env("SP42_BIND_ADDR", &config.sidecar_bind_addr)
        .env("SP42_PUBLIC_BASE_URL", &config.api_base_url)
        .env("SP42_RUNTIME_DIR", &config.runtime_dir)
        .env(
            "SP42_ALLOWED_ORIGINS",
            "tauri://localhost,http://tauri.localhost,https://tauri.localhost",
        );
    let (startup, ready) = readiness::channel();
    let generation = sidecar.start(|generation| {
        let (rx, child) = command.spawn()?;
        let monitor = tauri::async_runtime::spawn(monitor_sidecar(
            rx,
            startup,
            Arc::downgrade(sidecar),
            generation,
        ));
        Ok(Process { child, monitor })
    })?;
    Ok((generation, ready))
}

async fn monitor_sidecar(
    mut rx: tauri::async_runtime::Receiver<CommandEvent>,
    mut startup: readiness::Startup,
    sidecar: Weak<Sidecar<Process>>,
    generation: Generation,
) {
    while let Some(event) = rx.recv().await {
        match event {
            CommandEvent::Stdout(bytes) if startup.observe(&bytes) => {}
            CommandEvent::Stdout(bytes) | CommandEvent::Stderr(bytes) => {
                eprintln!(
                    "[sp42-server] {}",
                    String::from_utf8_lossy(&bytes).trim_end()
                );
            }
            CommandEvent::Error(_) => {
                startup.failed();
                eprintln!("Desktop sidecar output failed");
            }
            CommandEvent::Terminated(status) => {
                // Retire before waking setup so it cannot kill a reaped child.
                if let Some(sidecar) = sidecar.upgrade() {
                    drop(sidecar.take(&generation));
                }
                startup.failed();
                eprintln!("[sp42-server] sidecar terminated: {status:?}");
                break;
            }
            _ => {}
        }
    }
}

fn stop_sidecar(process: Option<Process>) {
    if let Some(Process { child, monitor }) = process {
        if child.kill().is_err() {
            eprintln!("Could not stop the desktop sidecar");
        }
        monitor.abort();
    }
}

fn create_main_window(app: &App, config: &DesktopBackendConfig) -> SetupResult<()> {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title(PROJECT_NAME)
        .inner_size(1440.0, 960.0)
        .min_inner_size(960.0, 720.0)
        .user_agent(USER_AGENT)
        .initialization_script(runtime_config_script(config)?)
        .build()?;
    Ok(())
}

fn runtime_config_script(config: &DesktopBackendConfig) -> SetupResult<String> {
    let api_base_url = serde_json::to_string(&config.api_base_url)?;
    let default_wiki_id = serde_json::to_string(&config.default_wiki_id)?;
    let backend_mode = serde_json::to_string(config.mode.as_str())?;
    Ok(format!(
        r#"
(() => {{
  const current = window.__SP42_RUNTIME_CONFIG__ || {{}};
  window.__SP42_RUNTIME_CONFIG__ = {{
    ...current,
    apiBaseUrl: {api_base_url},
    defaultWikiId: {default_wiki_id},
    deploymentMode: "desktop",
    desktopBackendMode: {backend_mode}
  }};
}})();
"#
    ))
}

// This value is injected into the webview and passed to the sidecar.
fn normalize_base_url(value: &str) -> SetupResult<String> {
    let invalid = || {
        setup_error(
            "Desktop backend URL must be an absolute HTTP or HTTPS URL without credentials, query, or fragment",
        )
    };
    let url = tauri::Url::parse(value.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn setup_error(message: impl Into<String>) -> Box<dyn Error> {
    Box::new(io::Error::other(message.into()))
}

#[cfg(test)]
mod tests {
    use super::{DesktopBackendMode, SIDECAR_COMMAND, normalize_base_url};

    #[test]
    fn backend_mode_labels_are_stable() {
        assert_eq!(DesktopBackendMode::Sidecar.as_str(), "sidecar");
        assert_eq!(DesktopBackendMode::Remote.as_str(), "remote");
    }

    #[test]
    fn normalizes_api_base_url() {
        assert_eq!(
            normalize_base_url(" https://sp42.example.org/// ").unwrap(),
            "https://sp42.example.org"
        );
    }

    #[test]
    fn preserves_base_paths_and_loopback_ports() {
        for base in [
            "https://example.org/api/v1",
            "http://127.0.0.1:8788",
            "http://[::1]:8788",
        ] {
            assert_eq!(normalize_base_url(&format!("{base}/")).unwrap(), base);
        }
    }

    #[test]
    fn rejects_private_or_invalid_urls_without_echoing_them() {
        for value in [
            "",
            "/private-canary",
            "file:///private-canary",
            "https://private-canary@example.org",
            "https://user:private-canary@example.org",
            "https://example.org/?private-canary",
            "https://example.org/#private-canary",
        ] {
            let error = normalize_base_url(value).unwrap_err();
            assert!(!error.to_string().contains("private-canary"));
        }
    }

    #[test]
    fn sidecar_command_matches_packaged_executable_name() {
        assert_eq!(SIDECAR_COMMAND, "sp42-server");
        assert!(!SIDECAR_COMMAND.contains('/'));
        assert!(!SIDECAR_COMMAND.contains('\\'));
    }
}
