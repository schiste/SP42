use axum::body::Bytes;
use std::path::PathBuf;
use std::sync::LazyLock;

use axum::{
    Json,
    extract::{Path, State},
    http::{
        HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, PRAGMA},
    },
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use sp42_core::routes as route_contracts;

use crate::AppState;

pub(crate) async fn disable_response_caching(
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
    );
    response
        .headers_mut()
        .insert(PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

pub(crate) fn browser_app_dist_dir() -> &'static std::path::Path {
    crate::config::APP_DIST.as_path()
}

fn app_static_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sp42-app")
        .join("static")
}

fn ui_static_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sp42-ui")
        .join("static")
}

pub(crate) async fn browser_shell_unavailable() -> impl IntoResponse {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>SP42 frontend unavailable</title>
  </head>
  <body>
    <main>
      <h1>SP42 frontend build missing</h1>
      <p>Build the browser app first:</p>
      <p><code>./scripts/build-frontend.sh</code></p>
      <p>Or run live development from the repository root with <code>trunk serve</code>.</p>
    </main>
  </body>
</html>"#,
    )
}

async fn read_asset(
    dist: &std::path::Path,
    fallback: &std::path::Path,
) -> std::io::Result<Vec<u8>> {
    match tokio::fs::read(dist).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tokio::fs::read(fallback).await
        }
        result => result,
    }
}

async fn serve_asset(file_name: &str, content_type: &'static str) -> Response {
    let fallback = if file_name == "sw.js" {
        app_static_dir()
    } else {
        ui_static_dir()
    };
    let result = read_asset(
        &browser_app_dist_dir().join(file_name),
        &fallback.join(file_name),
    )
    .await;
    static_response(result, content_type)
}

pub(crate) async fn get_manifest_json() -> impl IntoResponse {
    serve_asset("manifest.json", "application/manifest+json").await
}

pub(crate) async fn get_runtime_config_js(State(state): State<AppState>) -> impl IntoResponse {
    let payload = serde_json::json!({
        "defaultWikiId": state.default_wiki_id(),
        "deploymentMode": state.deployment.mode.as_str(),
    });
    let serialized = serde_json::to_string(&payload).expect("runtime config should serialize");
    (
        [(
            CONTENT_TYPE,
            HeaderValue::from_static("application/javascript"),
        )],
        format!(
            "window.__SP42_RUNTIME_CONFIG__ = {{ ...(window.__SP42_RUNTIME_CONFIG__ || {{}}), ...{serialized} }};\n"
        ),
    )
}

/// The full list of resolvable Wikimedia `wiki_id`s (the embedded `SiteMatrix`
/// snapshot, ADR-0014), for the workspace wiki picker's filterable dropdown.
pub(crate) async fn get_wikis() -> impl IntoResponse {
    static WIKIS: LazyLock<Bytes> = LazyLock::new(|| {
        let ids = serde_json::json!({ "wiki_ids": sp42_wiki::known_wiki_ids() });
        Bytes::from(serde_json::to_vec(&ids).expect("wiki IDs serialize as JSON strings"))
    });
    ([(CONTENT_TYPE, "application/json")], Bytes::clone(&WIKIS))
}

/// The resolved default namespace allowlist for one wiki, so the patrol filter UI
/// shows the same namespaces the server uses for an unfiltered query — configured
/// wikis (e.g. enwiki `[0,1]`) differ from the universal default. Falls back to
/// the shared patrol default for an unknown id. Codex review #90.
pub(crate) async fn get_wiki_defaults(
    State(state): State<AppState>,
    Path(wiki_id): Path<String>,
) -> Json<serde_json::Value> {
    let namespace_allowlist = state.wiki_registry.resolve(&wiki_id).map_or_else(
        |_| sp42_core::DEFAULT_PATROL_NAMESPACES.to_vec(),
        |config| config.namespace_allowlist,
    );
    Json(serde_json::json!({ "namespace_allowlist": namespace_allowlist }))
}

pub(crate) async fn get_service_worker() -> impl IntoResponse {
    serve_asset("sw.js", "application/javascript").await
}

pub(crate) async fn get_offline_html() -> impl IntoResponse {
    serve_asset("offline.html", "text/html; charset=utf-8").await
}

pub(crate) async fn get_static_icon(Path(icon_name): Path<String>) -> impl IntoResponse {
    let candidate = ui_static_dir().join("icons").join(&icon_name);
    match tokio::fs::read(candidate).await {
        Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
            StatusCode::NOT_FOUND.into_response()
        }
        result => static_response(result, "image/svg+xml"),
    }
}

pub(crate) async fn get_favicon() -> impl IntoResponse {
    Redirect::temporary(route_contracts::SP42_ICON_192_PATH)
}

fn static_response(result: std::io::Result<Vec<u8>>, content_type: &'static str) -> Response {
    match result {
        Ok(bytes) => (
            StatusCode::OK,
            [(CONTENT_TYPE, HeaderValue::from_static(content_type))],
            bytes,
        )
            .into_response(),
        Err(error) => static_file_error(&error),
    }
}

fn static_file_error(error: &std::io::Error) -> Response {
    if error.kind() == std::io::ErrorKind::NotFound {
        return StatusCode::NOT_FOUND.into_response();
    }
    tracing::error!(kind = ?error.kind(), "failed to read static asset");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

#[cfg(test)]
mod tests {
    use super::{StatusCode, static_file_error};
    use std::io::{Error, ErrorKind};

    #[tokio::test]
    async fn only_missing_dist_files_use_the_source_fallback() {
        let root = tempfile::tempdir().unwrap();
        let dist = root.path().join("dist");
        let fallback = root.path().join("source");
        tokio::fs::write(&fallback, b"source").await.unwrap();
        assert_eq!(
            super::read_asset(&dist, &fallback).await.unwrap(),
            b"source"
        );
        tokio::fs::write(&dist, b"built").await.unwrap();
        assert_eq!(super::read_asset(&dist, &fallback).await.unwrap(), b"built");
        assert!(super::read_asset(root.path(), &fallback).await.is_err());
    }

    #[tokio::test]
    async fn wiki_list_keeps_json_type_and_bytes() {
        use axum::response::IntoResponse;
        let response = super::get_wikis().await.into_response();
        assert_eq!(response.headers()[super::CONTENT_TYPE], "application/json");
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let expected = serde_json::json!({"wiki_ids":sp42_wiki::known_wiki_ids()});
        assert_eq!(body, serde_json::to_vec(&expected).unwrap());
    }

    #[test]
    fn only_missing_assets_return_not_found() {
        assert_eq!(
            static_file_error(&Error::from(ErrorKind::NotFound)).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            static_file_error(&Error::from(ErrorKind::PermissionDenied)).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
