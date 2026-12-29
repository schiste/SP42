use std::collections::BTreeMap;
use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sp42_core::{
    ContentDiff, ContentDiffReport, QueuedEdit, RenderedHunkPreview, RenderedHunkSide,
    RevisionContent, WikiConfig, build_media_diff, collect_label_ids, diff_lines, parse_labels,
    parse_revision_contents, render_entity_diff_report, route_content_diff,
};
use tracing::warn;

use crate::cpu;
use crate::http_errors::{gateway_error, unauthorized_error};
use crate::state::{
    AppState, CachedEntity, CachedRenderedHunkPreview, CachedRevisionArtifacts, RevisionArtifacts,
};
use crate::wiki_reads::WikiQuery;
use crate::{access_token_for_request, config_for_state_wiki};

const REVISION_ARTIFACT_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const RENDERED_HUNK_CACHE_TTL_MS: i64 = 5 * 60 * 1000;

async fn shared_json<T: serde::Serialize + Send + Sync + 'static>(
    value: Option<Arc<T>>,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    cpu::run(move || Json(value.as_deref()).into_response())
        .await
        .map_err(cpu::internal_error)
}

pub(crate) async fn get_revision_diff(
    Path((wiki_id, rev_id, old_rev_id)): Path<(String, u64, u64)>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let access_token = access_token_for_request(&state, &headers)
        .await
        .ok_or_else(|| unauthorized_error("No authenticated Wikimedia session is active."))?;
    let config = config_for_state_wiki(&state, &wiki_id)?;
    let diff = fetch_revision_diff_by_ids(&state, &access_token, &config, rev_id, old_rev_id)
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": error})),
            )
        })?;
    shared_json(diff).await
}

pub(crate) async fn get_revision_content_diff(
    Path((wiki_id, rev_id, old_rev_id)): Path<(String, u64, u64)>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let access_token = access_token_for_request(&state, &headers)
        .await
        .ok_or_else(|| unauthorized_error("No authenticated Wikimedia session is active."))?;
    let config = config_for_state_wiki(&state, &wiki_id)?;
    let report =
        fetch_revision_content_diff_by_ids(&state, &access_token, &config, rev_id, old_rev_id)
            .await
            .map_err(|error| {
                (
                    StatusCode::BAD_GATEWAY,
                    Json(serde_json::json!({"error": error})),
                )
            })?;
    cpu::json(move || report).await
}

pub(crate) async fn get_revision_media_diff(
    Path((wiki_id, rev_id, old_rev_id)): Path<(String, u64, u64)>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let access_token = access_token_for_request(&state, &headers)
        .await
        .ok_or_else(|| unauthorized_error("No authenticated Wikimedia session is active."))?;
    let config = config_for_state_wiki(&state, &wiki_id)?;
    let report =
        fetch_revision_media_diff_by_ids(&state, &access_token, &config, rev_id, old_rev_id)
            .await
            .map_err(|error| {
                (
                    StatusCode::BAD_GATEWAY,
                    Json(serde_json::json!({"error": error})),
                )
            })?;
    shared_json(report).await
}

pub(crate) async fn get_rendered_hunk_preview(
    Path((wiki_id, rev_id, old_rev_id, hunk_index)): Path<(String, u64, u64, usize)>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let access_token = access_token_for_request(&state, &headers)
        .await
        .ok_or_else(|| unauthorized_error("No authenticated Wikimedia session is active."))?;
    let config = config_for_state_wiki(&state, &wiki_id)?;
    let preview = fetch_rendered_hunk_preview_by_ids(
        &state,
        &access_token,
        &config,
        rev_id,
        old_rev_id,
        hunk_index,
    )
    .await
    .map_err(gateway_error)?;
    shared_json(preview).await
}

/// A missing revision is a single result for both text and media.
pub(crate) async fn selected_artifacts(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    selected: Option<&QueuedEdit>,
) -> Result<Option<RevisionArtifacts>, String> {
    let Some(event) = selected.map(|item| &item.event) else {
        return Ok(None);
    };
    let Some(old_rev_id) = event.old_rev_id else {
        return Ok(None);
    };
    revision_artifacts_for_pair(state, access_token, config, event.rev_id, old_rev_id)
        .await
        .map(|pair| pair.map(|cached| cached.artifacts.clone()))
}

pub(crate) async fn fetch_revision_diff_by_ids(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<Arc<sp42_core::StructuredDiff>>, String> {
    revision_artifacts_for_pair(state, access_token, config, rev_id, old_rev_id)
        .await
        .map(|artifacts| artifacts.map(|cached| cached.artifacts.diff.clone()))
}

pub(crate) async fn fetch_revision_media_diff_by_ids(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<Arc<sp42_core::MediaDiffReport>>, String> {
    revision_artifacts_for_pair(state, access_token, config, rev_id, old_rev_id)
        .await
        .map(|artifacts| artifacts.and_then(|cached| cached.artifacts.media_diff.clone()))
}

pub(crate) async fn fetch_revision_content_diff_by_ids(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<ContentDiffReport>, String> {
    let Some(cached) =
        revision_artifacts_for_pair(state, access_token, config, rev_id, old_rev_id).await?
    else {
        return Ok(None);
    };
    let report = if let Some(entity) = &cached.entity {
        // Only concurrent content requests for this pair wait for the lookup.
        // Leave the pending diff intact on cancellation. Neither a cache lock
        // nor a worker permit is held across the network call.
        let report = entity
            .report
            .get_or_try_init(|| async {
                let diff = entity
                    .pending
                    .lock()
                    .await
                    .clone()
                    .expect("pending entity diff");
                let (diff, ids) = cpu::run(move || {
                    let ids = collect_label_ids(&diff);
                    (diff, ids)
                })
                .await?;
                let labels =
                    resolve_entity_labels(&state.http_client, access_token, config, &ids).await;
                let report = cpu::run(move || render_entity_diff_report(&diff, &labels)).await?;
                entity.pending.lock().await.take();
                Ok::<_, &'static str>(Arc::new(report))
            })
            .await?;
        let report = Arc::clone(report);
        cpu::run(move || ContentDiffReport::Entity {
            diff: (*report).clone(),
        })
        .await?
    } else {
        cpu::run(move || ContentDiffReport::Text {
            diff: (*cached.artifacts.diff).clone(),
        })
        .await?
    };
    Ok(Some(report))
}

pub(crate) async fn fetch_rendered_hunk_preview_by_ids(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
    hunk_index: usize,
) -> Result<Option<Arc<RenderedHunkPreview>>, String> {
    let cache_key = rendered_hunk_cache_key(&config.wiki_id, rev_id, old_rev_id, hunk_index);
    let now_ms = state.clock.now_ms();
    {
        let guard = state.rendered_hunks.read().await;
        if let Some(cached) = guard.get(&cache_key)
            && now_ms.saturating_sub(cached.fetched_at_ms) < RENDERED_HUNK_CACHE_TTL_MS
        {
            return Ok(Some(cached.preview.clone()));
        }
    }

    let Some(cached) =
        revision_artifacts_for_pair(state, access_token, config, rev_id, old_rev_id).await?
    else {
        return Ok(None);
    };
    let Some(hunk) = cached.artifacts.diff.hunks.get(hunk_index) else {
        return Ok(None);
    };

    let (before, after) = tokio::join!(
        render_revision_section_side(
            &state.http_client,
            access_token,
            config,
            old_rev_id,
            hunk.section.before.as_deref()
        ),
        render_revision_section_side(
            &state.http_client,
            access_token,
            config,
            rev_id,
            hunk.section.after.as_deref()
        ),
    );
    let (before, after) = (before?, after?);

    let mut warnings = Vec::new();
    if before.missing {
        warnings.push(format!(
            "Before revision section \"{}\" could not be rendered directly; the article structure may have changed.",
            before.section_label
        ));
    }
    if after.missing {
        warnings.push(format!(
            "After revision section \"{}\" could not be rendered directly; the article structure may have changed.",
            after.section_label
        ));
    }
    warnings.push(
        "Rendered preview is section-scoped and may omit cross-section references or context-sensitive template output."
            .to_string(),
    );

    let preview = Arc::new(RenderedHunkPreview {
        hunk_index,
        before,
        after,
        warnings,
    });

    let mut guard = state.rendered_hunks.write().await;
    guard.insert(
        cache_key,
        CachedRenderedHunkPreview {
            fetched_at_ms: now_ms,
            preview: preview.clone(),
        },
    );

    Ok(Some(preview))
}

async fn revision_artifacts_for_pair(
    state: &AppState,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<Arc<CachedRevisionArtifacts>>, String> {
    let cache_key = revision_artifact_cache_key(&config.wiki_id, rev_id, old_rev_id);
    let now_ms = state.clock.now_ms();
    {
        let guard = state.revision_artifacts.read().await;
        if let Some(cached) = guard.get(&cache_key)
            && now_ms.saturating_sub(cached.fetched_at_ms) < REVISION_ARTIFACT_CACHE_TTL_MS
        {
            return Ok(Some(Arc::clone(cached)));
        }
    }

    let Some((before, after)) =
        fetch_revision_content_pair(&state.http_client, access_token, config, rev_id, old_rev_id)
            .await?
    else {
        return Ok(None);
    };

    let config = config.clone();
    let cached =
        cpu::run(move || build_artifacts(&config, before.as_ref(), &after, now_ms)).await?;
    let old = state
        .revision_artifacts
        .write()
        .await
        .insert(cache_key, Arc::clone(&cached));
    drop(old);
    Ok(Some(cached))
}

fn build_artifacts(
    config: &WikiConfig,
    before: Option<&RevisionContent>,
    after: &RevisionContent,
    now_ms: i64,
) -> Arc<CachedRevisionArtifacts> {
    // Route on the revision's content model (ADR-0016 Decision 4). The text
    // diff is still computed for every pair — it stays the existing routes'
    // contract — while entity pairs additionally carry the structured diff.
    let before_content = before.map(|before| before.content.as_str());
    let (diff, entity) = match route_content_diff(
        after.content_model.as_deref(),
        before_content,
        &after.content,
    ) {
        ContentDiff::Text { diff } => (diff, None),
        ContentDiff::Entity { diff } => (
            diff_lines(before_content.unwrap_or_default(), &after.content),
            Some(diff),
        ),
    };
    // Media-reference extraction is a wikitext-only signal; the gate keys on
    // the content model itself, not on whether the entity parse succeeded —
    // malformed entity JSON must not fall through to wikitext extraction
    // (ADR-0016 Decision 5).
    let wikitext_signals =
        sp42_core::derive_content_model_capabilities(after.content_model.as_deref())
            .wikitext_signals;
    let media_diff = if wikitext_signals {
        let mut report = build_media_diff(before_content.unwrap_or_default(), &after.content);
        if report.has_changes() {
            populate_media_preview_urls(config, &mut report);
            Some(report)
        } else {
            None
        }
    } else {
        None
    };
    Arc::new(CachedRevisionArtifacts {
        fetched_at_ms: now_ms,
        artifacts: RevisionArtifacts {
            diff: Arc::new(diff),
            media_diff: media_diff.map(Arc::new),
        },
        entity: entity.map(|diff| CachedEntity {
            pending: tokio::sync::Mutex::new(Some(Arc::new(diff))),
            report: tokio::sync::OnceCell::new(),
        }),
    })
}

/// Fetch the revision pair for a diff. `before` is `None` only for a first
/// revision of **entity** content (`old_rev_id == 0`), which routes to the
/// all-added entity diff (ADR-0016 Decision 3); a first wikitext revision
/// keeps today's behavior (no artifacts), and a nonzero-but-missing parent
/// (deleted/suppressed) also stays `None` overall rather than being passed
/// off as a first revision.
async fn fetch_revision_content_pair(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    old_rev_id: u64,
) -> Result<Option<(Option<RevisionContent>, RevisionContent)>, String> {
    let requested: Vec<u64> = if old_rev_id == 0 {
        vec![rev_id]
    } else {
        vec![old_rev_id, rev_id]
    };
    let mut revisions = fetch_revision_contents(client, access_token, config, &requested).await?;
    let Some(after) = revisions.remove(&rev_id) else {
        return Ok(None);
    };
    if old_rev_id == 0 {
        let first_entity_revision =
            sp42_core::classify_content_model(after.content_model.as_deref())
                == sp42_core::ContentModelClass::WikibaseEntity;
        if first_entity_revision {
            return Ok(Some((None, after)));
        }
        return Ok(None);
    }
    let Some(before) = revisions.remove(&old_rev_id) else {
        return Ok(None);
    };

    Ok(Some((Some(before), after)))
}

/// Resolve labels for the ids an entity diff renders, best-effort: a failed
/// lookup renders raw `P…`/`Q…` ids rather than failing the diff.
async fn resolve_entity_labels(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    ids: &[String],
) -> BTreeMap<String, String> {
    // wbgetentities accepts at most 50 ids per call; one call covers any
    // reviewable diff, so ids beyond the cap simply render raw.
    let ids: Vec<&str> = ids.iter().take(50).map(String::as_str).collect();
    if ids.is_empty() {
        return BTreeMap::new();
    }
    let joined = ids.join("|");
    let body = client
        .query_bytes(
            access_token,
            config,
            &[
                ("action", "wbgetentities"),
                ("ids", joined.as_str()),
                ("props", "labels"),
                ("languages", "en"),
                ("format", "json"),
            ],
            "entity label lookup",
        )
        .await;
    let Ok(body) = body else {
        warn!("entity label lookup failed, rendering raw ids");
        return BTreeMap::new();
    };
    let Ok(Ok(labels)) = cpu::run(move || parse_labels(&body, "en")).await else {
        warn!("malformed entity labels, rendering raw ids");
        return BTreeMap::new();
    };
    labels.into_map()
}

fn revision_artifact_cache_key(wiki_id: &str, rev_id: u64, old_rev_id: u64) -> String {
    format!("{wiki_id}:{old_rev_id}:{rev_id}")
}

fn rendered_hunk_cache_key(
    wiki_id: &str,
    rev_id: u64,
    old_rev_id: u64,
    hunk_index: usize,
) -> String {
    format!("{wiki_id}:{old_rev_id}:{rev_id}:hunk:{hunk_index}")
}

async fn render_revision_section_side(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    section_label: Option<&str>,
) -> Result<RenderedHunkSide, String> {
    let label = section_label.unwrap_or("Lead").trim();
    if label.is_empty() || label == "Lead" {
        let html = fetch_rendered_section_html(client, access_token, config, rev_id, 0).await?;
        return Ok(RenderedHunkSide::sanitized("Lead", html, false));
    }

    let sections = fetch_revision_sections(client, access_token, config, rev_id).await?;
    let Some(section_index) = sections
        .into_iter()
        .find_map(|(candidate_label, index)| (candidate_label == label).then_some(index))
    else {
        return Ok(RenderedHunkSide::sanitized(label, String::new(), true));
    };

    let html =
        fetch_rendered_section_html(client, access_token, config, rev_id, section_index).await?;
    Ok(RenderedHunkSide::sanitized(label, html, false))
}

async fn fetch_revision_sections(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
) -> Result<Vec<(String, u32)>, String> {
    let oldid = rev_id.to_string();
    let body = client
        .query_bytes(
            access_token,
            config,
            &[
                ("action", "parse"),
                ("oldid", oldid.as_str()),
                ("prop", "sections"),
                ("format", "json"),
                ("formatversion", "2"),
            ],
            "section lookup",
        )
        .await?;

    cpu::run(move || crate::wiki_response::sections(&body)).await?
}

/// Fetch the rendered HTML of one revision section and **sanitize it before it
/// crosses the trust boundary** (ADR-0032).
///
/// The markup is authored by whoever made the revision and is rendered straight
/// into the review surface with `set_inner_html`, so the allowlist in
/// `sp42_fetch::sanitize_rendered_html` is applied here — at the edge, once —
///
/// so the browser, the CLI and the MCP surface all receive the same clean value
/// and no future caller can hand them untrusted markup.
async fn fetch_rendered_section_html(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    rev_id: u64,
    section_index: u32,
) -> Result<String, String> {
    let oldid = rev_id.to_string();
    let section = section_index.to_string();
    let body = client
        .query_bytes(
            access_token,
            config,
            &[
                ("action", "parse"),
                ("oldid", oldid.as_str()),
                ("prop", "text"),
                ("section", section.as_str()),
                ("format", "json"),
                ("formatversion", "2"),
            ],
            "rendered section",
        )
        .await?;

    cpu::run(move || crate::wiki_response::sanitized_html(&body)).await?
}

fn populate_media_preview_urls(config: &WikiConfig, report: &mut sp42_core::MediaDiffReport) {
    for entry in &mut report.entries {
        entry.page_url = build_file_page_url(config, &entry.file_name);
        entry.preview_url = build_file_preview_url(config, &entry.display_title);
    }
}

fn build_file_page_url(config: &WikiConfig, file_name: &str) -> Option<url::Url> {
    let mut url = wiki_origin_url(config);
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.push("wiki");
        segments.push(file_name);
    }
    Some(url)
}

fn build_file_preview_url(config: &WikiConfig, display_title: &str) -> Option<url::Url> {
    let mut url = wiki_origin_url(config);
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.push("wiki");
        segments.push("Special:Redirect");
        segments.push("file");
        segments.push(display_title);
    }
    url.query_pairs_mut().append_pair("width", "320");
    Some(url)
}

fn wiki_origin_url(config: &WikiConfig) -> url::Url {
    let mut url = config.api_url.clone();
    url.set_path("");
    url.set_query(None);
    url.set_fragment(None);
    url
}

async fn fetch_revision_contents(
    client: &impl WikiQuery,
    access_token: &str,
    config: &WikiConfig,
    revision_ids: &[u64],
) -> Result<BTreeMap<u64, RevisionContent>, String> {
    if revision_ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let revids = revision_ids
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("|");
    let body = client
        .query_bytes(
            access_token,
            config,
            &[
                ("action", "query"),
                ("prop", "revisions"),
                ("revids", revids.as_str()),
                ("rvprop", "ids|content|contentmodel"),
                ("rvslots", "main"),
                ("format", "json"),
                ("formatversion", "2"),
            ],
            "revision lookup",
        )
        .await?;

    cpu::run(move || parse_revision_contents(&body))
        .await?
        .map_err(|error| format!("revision lookup failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cached_diff_reads_share_data_and_preserve_wire_nulls() {
        let state = crate::tests::test_state();
        let config = state.wiki_registry.default_config();
        let after = RevisionContent {
            content_model: Some("wikitext".into()),
            content: "Café".repeat(1024),
        };
        let pair = build_artifacts(&config, None, &after, state.clock.now_ms());
        state.revision_artifacts.write().await.insert(
            revision_artifact_cache_key(&config.wiki_id, 2, 1),
            pair.clone(),
        );
        let diff = fetch_revision_diff_by_ids(&state, "fixture", &config, 2, 1)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&diff, &pair.artifacts.diff));
        let expected = serde_json::to_vec(diff.as_ref()).unwrap();
        let response = shared_json(Some(diff)).await.unwrap();
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        assert_eq!(body, expected);
        let empty = shared_json(pair.artifacts.media_diff.clone())
            .await
            .unwrap();
        assert_eq!(empty.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(empty.into_body(), 4).await.unwrap(),
            "null"
        );
    }
}
