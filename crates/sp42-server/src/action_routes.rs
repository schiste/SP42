mod validated;

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use tracing::info;

use sp42_core::{
    ActionError, ActionExecutionHistoryReport, ActionExecutionLogEntry,
    ActionExecutionStatusReport, CitationConcernKind, DevAuthCapabilityReport, FlagState,
    PatrolRequest, RollbackRequest, SessionActionExecutionRequest, SessionActionExecutionResponse,
    SessionActionKind, TokenKind, UndoRequest, WikiPageSaveRequest, WikitextEditOutcome,
    WikitextEditor, WikitextEditorError, WikitextNodeLocator, WikitextPageRef, execute_fetch_token,
    execute_patrol, execute_rollback, execute_undo, execute_wiki_page_save,
    parse_action_response_summary, replace_exactly_once,
};
use sp42_types::HttpResponse;

pub(crate) use validated::validate_action_request;
use validated::{InlineTarget, PageEdit, SelectedText, ValidatedAction};

use crate::action_feedback::action_feedback_for_entry;
use crate::http_errors::forbidden_error;
use crate::runtime_adapters::BearerHttpClient;
use crate::session_runtime::{inspect_session, require_session_csrf, session_cookie_value};
use crate::state::{AppState, SessionSnapshot, StoredSession};
use crate::{capability_report_for_session, config_for_state_wiki, storage_routes};

const ACTION_HISTORY_LIMIT: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct ActionHistoryQuery {
    limit: Option<usize>,
}

pub(crate) async fn get_action_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<ActionExecutionStatusReport> {
    Json(
        inspect_session(
            &state,
            session_cookie_value(&headers),
            false,
            action_status_report,
        )
        .await
        .0,
    )
}

pub(crate) async fn get_action_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ActionHistoryQuery>,
) -> Json<ActionExecutionHistoryReport> {
    Json(
        inspect_session(&state, session_cookie_value(&headers), false, |current| {
            action_history_report(current, query.limit)
        })
        .await
        .0,
    )
}

pub(crate) async fn post_execute_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<SessionActionExecutionRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let session = require_session_csrf(&state, &headers).await?;
    let action = validate_action_request(&payload)?;
    let _reservation = state
        .operations
        .reserve_mutation(
            &session.session_id,
            crate::operation_locks::Mutation::Action(&payload),
        )
        .map_err(|error| action_error_response(&error))?;

    let capabilities =
        capability_report_for_session(&state, &session, &payload.wiki_id, false).await;
    authorize_action(payload.kind, &capabilities)?;
    let config = config_for_state_wiki(&state, &payload.wiki_id)?;
    let client =
        BearerHttpClient::new(state.http_client.clone(), session.access_token.clone()).on_denial(
            crate::session_runtime::revoke_grant(&session.capability_cache, &payload.wiki_id),
        );
    let executed_at_ms = state.clock.now_ms();
    info!(
        wiki_id = payload.wiki_id.as_str(),
        rev_id = payload.rev_id,
        kind = ?payload.kind,
        "executing session action"
    );
    let outcome = execute_session_action(
        &client,
        &config,
        action,
        state.wikitext_editor.as_ref(),
        executed_at_ms,
    )
    .await;

    match outcome {
        Ok(response) => {
            let result = handle_action_success(
                &state,
                &session,
                &headers,
                &payload,
                executed_at_ms,
                response,
            )
            .await?;
            Ok(result)
        }
        Err(error) => {
            Err(
                handle_action_failure(&state, &session, &headers, &payload, executed_at_ms, error)
                    .await,
            )
        }
    }
}

fn action_response_payload(
    payload: &SessionActionExecutionRequest,
    actor: String,
    outcome: &ActionOutcome,
) -> SessionActionExecutionResponse {
    SessionActionExecutionResponse {
        wiki_id: payload.wiki_id.clone(),
        kind: payload.kind,
        rev_id: payload.rev_id,
        accepted: outcome.accepted,
        actor: Some(actor),
        http_status: outcome.http_status,
        api_code: outcome.api_code.clone(),
        retryable: outcome.retryable,
        warnings: outcome.warnings.clone(),
        result: outcome.result.clone(),
        message: outcome.message(),
    }
}

async fn record_action_side_effects(
    state: &AppState,
    session: &SessionSnapshot,
    headers: &HeaderMap,
    payload: &SessionActionExecutionRequest,
    log_entry: &ActionExecutionLogEntry,
) -> Option<String> {
    record_action_execution(state, &session.session_id, log_entry.clone()).await;
    storage_routes::append_public_audit_entry(state, headers, session, payload, log_entry)
        .await
        .err()
}

/// History, feedback and the immediate receipt share the same excerpt. Omit
/// the entire excerpt when it would include a credential, even inside a
/// nested JSON object or a value cut short by the excerpt boundary.
fn action_response_preview(body: &[u8], credentials: &[&str]) -> String {
    const LIMIT: usize = 1_000;
    const REDACTED: &str = "[redacted]";
    // Four bytes per Unicode scalar, plus one scalar to detect truncation.
    let window = &body[..body.len().min(4 * (LIMIT + 1))];
    let text = String::from_utf8_lossy(window);
    let cutoff = text.char_indices().nth(LIMIT).map(|(index, _)| index);
    let preview = &text[..cutoff.unwrap_or(text.len())];
    let reflected = |value: &str| {
        let lower = value.to_ascii_lowercase();
        [
            "bearer ",
            "token=",
            "password=",
            "authorization:",
            "cookie:",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
            || credentials
                .iter()
                .any(|secret| !secret.is_empty() && value.contains(secret))
    };
    if reflected(&text) {
        return REDACTED.to_owned();
    }
    // Scan only string literals in the excerpt. Decode JSON escapes in keys
    // and values without building a second copy of the full response.
    let mut rest = text.as_ref();
    while let Some(start) = rest.find('"') {
        rest = &rest[start..];
        if text.len() - rest.len() >= preview.len() {
            break;
        }
        let mut strings = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let Some(Ok(value)) = strings.next() else {
            // A long literal can span the window. An unfinished escape may
            // conceal credentials, so omit that excerpt conservatively.
            if rest.contains('\\') {
                return REDACTED.to_owned();
            }
            break;
        };
        rest = &rest[strings.byte_offset()..];
        if reflected(&value) || (rest.trim_start().starts_with(':') && sensitive_key(&value)) {
            return REDACTED.to_owned();
        }
    }
    match cutoff {
        Some(_) => format!("{preview}..."),
        None => preview.to_owned(),
    }
}

fn sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "authorization",
        "password",
        "secret",
        "cookie",
        "csrf",
        "api_key",
        "api-key",
        "apikey",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

async fn handle_action_success(
    state: &AppState,
    session: &SessionSnapshot,
    headers: &HeaderMap,
    payload: &SessionActionExecutionRequest,
    executed_at_ms: i64,
    executed: ExecutedAction,
) -> Result<(StatusCode, Json<SessionActionExecutionResponse>), (StatusCode, Json<serde_json::Value>)>
{
    let preview = action_response_preview(
        &executed.http.body,
        &[
            &session.access_token,
            &session.csrf_token,
            &session.session_id,
        ],
    );
    let outcome = executed
        .outcome(payload.kind.label(), Some(preview))
        .map_err(|error| action_error_response(&error))?;
    let mut response_payload = action_response_payload(payload, session.username.clone(), &outcome);
    let log_entry = build_action_log_entry(executed_at_ms, payload, outcome);
    // Record a declined action locally without writing a public audit entry.
    let audit_warning = if log_entry.accepted {
        record_action_side_effects(state, session, headers, payload, &log_entry).await
    } else {
        record_action_execution(state, &session.session_id, log_entry).await;
        None
    };
    if let Some(warning) = audit_warning {
        response_payload
            .warnings
            .push(format!("public audit write failed: {warning}"));
    }

    Ok((StatusCode::OK, Json(response_payload)))
}

async fn handle_action_failure(
    state: &AppState,
    session: &SessionSnapshot,
    headers: &HeaderMap,
    payload: &SessionActionExecutionRequest,
    executed_at_ms: i64,
    error: ActionError,
) -> (StatusCode, Json<serde_json::Value>) {
    let (api_code, retryable, logged_http_status) = match &error {
        ActionError::Execution {
            code,
            http_status,
            retryable,
            ..
        } => (code.clone(), *retryable, *http_status),
    };
    let api_error = action_error_response(&error);
    let status = api_error.0.as_u16();
    let error_message = action_error_message(&api_error.1);
    let log_entry = build_action_log_entry(
        executed_at_ms,
        payload,
        ActionOutcome {
            accepted: false,
            http_status: logged_http_status.or(Some(status)),
            api_code,
            retryable,
            warnings: Vec::new(),
            result: None,
            response_preview: None,
            error: Some(error_message),
        },
    );
    let audit_warning =
        record_action_side_effects(state, session, headers, payload, &log_entry).await;
    if let Some(warning) = audit_warning {
        let mut body = api_error.1.0;
        body["audit_warning"] = serde_json::Value::String(warning);
        (api_error.0, Json(body))
    } else {
        api_error
    }
}

/// Keep local follow-up warnings separate from the upstream receipt and its preview.
#[derive(Debug)]
pub(crate) struct ExecutedAction {
    pub(crate) http: HttpResponse,
    patrol_warning: Option<&'static str>,
}

impl From<HttpResponse> for ExecutedAction {
    fn from(http: HttpResponse) -> Self {
        Self {
            http,
            patrol_warning: None,
        }
    }
}

impl ExecutedAction {
    pub(crate) fn outcome(
        &self,
        label: &str,
        response_preview: Option<String>,
    ) -> Result<ActionOutcome, ActionError> {
        let mut summary = parse_action_response_summary(&self.http, label)?;
        if let Some(message) = self.patrol_warning {
            summary.warnings.push(message.into());
        }
        let error = summary
            .nochange
            .then(|| "no change — the edit may have already been reverted".to_owned());
        if let Some(message) = &error {
            summary.warnings.push(message.clone());
        }
        Ok(ActionOutcome {
            accepted: !summary.nochange,
            http_status: Some(self.http.status),
            api_code: summary.api_code,
            retryable: summary.retryable,
            warnings: summary.warnings,
            result: summary.result,
            response_preview,
            error,
        })
    }
}

pub(crate) async fn execute_session_action(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    action: ValidatedAction<'_>,
    editor: &dyn WikitextEditor,
    executed_at_ms: i64,
) -> Result<ExecutedAction, ActionError> {
    match action {
        ValidatedAction::Rollback {
            title,
            user,
            summary,
        } => {
            let token = execute_fetch_token(client, config, TokenKind::Rollback).await?;
            execute_rollback(
                client,
                config,
                &RollbackRequest {
                    title: title.to_owned(),
                    user: user.to_owned(),
                    token,
                    summary: summary.map(str::to_owned),
                },
            )
            .await
            .map(ExecutedAction::from)
        }
        ValidatedAction::Patrol { first, rest } => {
            let token = execute_fetch_token(client, config, TokenKind::Patrol).await?;
            let mut request = PatrolRequest {
                rev_id: first,
                token,
            };
            let mut response = execute_patrol(client, config, &request).await?;
            // serial-io: Ordered mutations stop at the first error and return the final receipt.
            for &rev_id in rest {
                request.rev_id = rev_id;
                response = execute_patrol(client, config, &request).await?;
            }
            Ok(response.into())
        }
        ValidatedAction::Undo { page, after } => {
            let token = execute_fetch_token(client, config, TokenKind::Csrf).await?;
            execute_undo(
                client,
                config,
                &UndoRequest {
                    title: page.title.to_owned(),
                    undo_rev_id: page.rev_id,
                    undo_after_rev_id: after,
                    token,
                    summary: page.summary.map(str::to_owned),
                },
            )
            .await
            .map(ExecutedAction::from)
        }
        ValidatedAction::TagCitationNeeded { page, selected } => {
            execute_tag_citation_needed_action(client, config, page, selected, executed_at_ms).await
        }
        ValidatedAction::InlineEdit {
            page,
            target,
            replacement,
        } => execute_inline_edit_action(client, config, page, target, replacement, editor).await,
        ValidatedAction::FlagCitation {
            page,
            selected,
            kind,
            reason,
        } => {
            execute_flag_citation_action(
                client,
                config,
                page,
                selected,
                kind,
                reason,
                executed_at_ms,
            )
            .await
        }
    }
}

async fn execute_tag_citation_needed_action(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    page: PageEdit<'_>,
    selected_text: SelectedText<'_>,
    executed_at_ms: i64,
) -> Result<ExecutedAction, ActionError> {
    let token = execute_fetch_token(client, config, TokenKind::Csrf).await?;
    let selected_text =
        selected_text.for_execution("selected_text is required for citation tagging")?;
    let template = citation_needed_template(config)?;
    let date = crate::calendar::french_month(executed_at_ms);
    let page_text = crate::fetch_page_wikitext(client, config, page.title).await?;
    let updated_text = apply_citation_template(&page_text, selected_text, template, &date)?;
    let summary = page.summary.map_or_else(
        || format!("SP42: {{{{{template}|date={date}}}}}"),
        str::to_owned,
    );
    save_page_edit(
        client,
        config,
        page.title,
        page.rev_id,
        token,
        updated_text,
        summary,
    )
    .await
}

async fn execute_inline_edit_action(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    page: PageEdit<'_>,
    target: InlineTarget<'_>,
    replacement: &str,
    editor: &dyn WikitextEditor,
) -> Result<ExecutedAction, ActionError> {
    let token = execute_fetch_token(client, config, TokenKind::Csrf).await?;
    let updated_text = match target {
        InlineTarget::Node(locator) => {
            replace_node_or_refuse(
                config,
                page.title,
                page.rev_id,
                locator,
                replacement,
                editor,
            )
            .await?
        }
        InlineTarget::Literal(original) => {
            let original =
                original.for_execution("selected_text (original) is required for inline edit")?;
            let page_text = crate::fetch_page_wikitext(client, config, page.title).await?;
            replace_exactly_once(&page_text, original, replacement)?
        }
    };
    let summary = page.summary.unwrap_or("SP42: inline edit").to_owned();
    save_page_edit(
        client,
        config,
        page.title,
        page.rev_id,
        token,
        updated_text,
        summary,
    )
    .await
}

/// A successful HTTP exchange does not imply a new wiki revision. `MediaWiki`
/// signals no change by key presence, even when its value is an empty string.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum SaveOutcome {
    Unchanged {
        #[serde(rename = "nochange")]
        _marker: serde::de::IgnoredAny,
    },
    Saved {
        #[serde(rename = "newrevid")]
        _revision: std::num::NonZeroU64,
    },
}

fn save_outcome(response: &HttpResponse) -> Result<SaveOutcome, ActionError> {
    #[derive(serde::Deserialize)]
    struct Receipt {
        edit: Edit,
    }
    #[derive(serde::Deserialize)]
    struct Edit {
        result: String,
        #[serde(flatten)]
        outcome: SaveOutcome,
    }

    match serde_json::from_slice::<Receipt>(&response.body) {
        Ok(receipt) if receipt.edit.result == "Success" => Ok(receipt.edit.outcome),
        _ => Err(ActionError::Execution {
            message: "page save response did not confirm an edit outcome".to_string(),
            code: None,
            http_status: None,
            retryable: false,
        }),
    }
}

pub(crate) async fn save_page_edit(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    title: &str,
    rev_id: u64,
    token: String,
    text: String,
    summary: String,
) -> Result<ExecutedAction, ActionError> {
    let save_response = execute_wiki_page_save(
        client,
        config,
        &WikiPageSaveRequest {
            title: title.to_owned(),
            text,
            token,
            summary: Some(summary),
            baserevid: Some(rev_id),
            tags: Vec::new(),
            watchlist: None,
            create_only: FlagState::Disabled,
            minor: FlagState::Disabled,
        },
    )
    .await?;
    let patrol_warning = match save_outcome(&save_response)? {
        SaveOutcome::Saved { .. } => patrol_original_edit_if_possible(client, config, rev_id).await,
        SaveOutcome::Unchanged { .. } => None,
    };
    Ok(ExecutedAction {
        http: save_response,
        patrol_warning,
    })
}

/// Replace one node-anchored target, mapping editor failures to `editor-*`
/// codes and ADR-0003 refusals (drift / out-of-range) to a 409-in-body
/// `ActionError` — shared by inline edits and bare-URL repair (PRD-0008).
pub(crate) async fn replace_node_or_refuse(
    config: &sp42_core::WikiConfig,
    title: &str,
    rev_id: u64,
    locator: &WikitextNodeLocator,
    replacement: &str,
    editor: &dyn WikitextEditor,
) -> Result<String, ActionError> {
    let page = WikitextPageRef {
        title: title.to_string(),
        rev_id,
    };
    let outcome = editor
        .replace_node(config, &page, locator, replacement)
        .await
        .map_err(|e| action_error_from_editor(&e))?;
    match outcome {
        WikitextEditOutcome::Applied { new_wikitext } => Ok(new_wikitext),
        WikitextEditOutcome::Refused(refusal) => Err(ActionError::Execution {
            message: refusal.message(),
            code: Some(refusal.code().to_string()),
            http_status: Some(409),
            retryable: false,
        }),
    }
}

pub(crate) fn action_error_from_editor(error: &WikitextEditorError) -> ActionError {
    let (code, http_status, retryable) = match error {
        WikitextEditorError::Unavailable { retryable, .. } => {
            ("editor-unavailable", Some(502), *retryable)
        }
        WikitextEditorError::MissingTarget { .. } => ("editor-missing-target", Some(404), false),
        WikitextEditorError::NotConfigured { .. } => ("editor-not-configured", Some(400), false),
        WikitextEditorError::Unsupported { .. } => ("editor-unsupported", Some(400), false),
    };
    ActionError::Execution {
        message: error.to_string(),
        code: Some(code.to_string()),
        http_status,
        retryable,
    }
}

/// The configured "citation needed" template for `config`, or a refusal. Derived
/// and unconfigured wikis have no template, so tagging refuses rather than
/// inserting a wrong-language one — mirroring `bare_url_template` (#91).
fn citation_needed_template(config: &sp42_core::WikiConfig) -> Result<&str, ActionError> {
    config
        .templates
        .citation_needed
        .as_deref()
        .ok_or_else(|| ActionError::Execution {
            message: format!(
                "citation-needed tagging is not configured for wiki {}",
                config.wiki_id
            ),
            code: Some("citation-needed-not-enabled".to_string()),
            http_status: Some(400),
            retryable: false,
        })
}

fn apply_citation_template(
    page_text: &str,
    selected_text: &str,
    template: &str,
    date: &str,
) -> Result<String, ActionError> {
    let text_param = if selected_text.contains('=') {
        format!("1={selected_text}")
    } else {
        selected_text.to_string()
    };
    let tagged = format!("{{{{{template}|{text_param}|date={date}}}}}");
    replace_exactly_once(page_text, selected_text, &tagged)
}

/// Generalizes `execute_tag_citation_needed_action`/`apply_citation_template`
/// to PRD-0014's closed `CitationConcernKind` set. Only `PartialSupport`
/// (span-wrap) is wired to an anchor mechanism today — it's structurally
/// identical to `TagCitationNeeded`'s literal-fallback path. `FailedVerification`
/// (insert-after-`<ref>`) needs a new insert-at-position primitive this slice
/// doesn't yet ship (PRD-0014 Risks: "may close in a follow-on PR"), so it
/// refuses informatively rather than silently doing nothing.
async fn execute_flag_citation_action(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    page: PageEdit<'_>,
    selected_text: SelectedText<'_>,
    kind: CitationConcernKind,
    reason: Option<&str>,
    executed_at_ms: i64,
) -> Result<ExecutedAction, ActionError> {
    if kind == CitationConcernKind::FailedVerification {
        return Err(ActionError::Execution {
            message: format!(
                "flag citation ({}) needs an insert-after-<ref> anchor, not implemented yet; only partial-support flags ship in this release",
                kind.label()
            ),
            code: Some("citation-concern-anchor-not-implemented".to_string()),
            http_status: Some(501),
            retryable: false,
        });
    }

    let selected_text =
        selected_text.for_execution("selected_text is required for flag citation")?;
    let template = citation_concern_template(config, kind)?;
    let token = execute_fetch_token(client, config, TokenKind::Csrf).await?;
    let date = crate::calendar::french_month(executed_at_ms);
    let page_text = crate::fetch_page_wikitext(client, config, page.title).await?;
    let updated_text = apply_concern_template(&page_text, selected_text, template, &date, reason)?;
    let summary = page.summary.map_or_else(
        || format!("SP42: {{{{{template}|date={date}}}}} ({})", kind.label()),
        str::to_owned,
    );
    save_page_edit(
        client,
        config,
        page.title,
        page.rev_id,
        token,
        updated_text,
        summary,
    )
    .await
}

/// The configured maintenance template for `kind` on `config`, or a refusal.
/// Mirrors `citation_needed_template`/`bare_url_template`: a wiki with no
/// configured template for this concern kind refuses rather than inserting a
/// wrong-language one.
fn citation_concern_template(
    config: &sp42_core::WikiConfig,
    kind: CitationConcernKind,
) -> Result<&str, ActionError> {
    config
        .templates
        .citation_concerns
        .get(&kind)
        .map(String::as_str)
        .ok_or_else(|| ActionError::Execution {
            message: format!(
                "flag citation ({}) is not configured for wiki {}",
                kind.label(),
                config.wiki_id
            ),
            code: Some("citation-concern-not-enabled".to_string()),
            http_status: Some(400),
            retryable: false,
        })
}

/// Span-wraps `selected_text` in the verdict-appropriate concern template, with
/// an optional `reason=` parameter — both v1 templates support one, per
/// PRD-0014. Leaving `reason` blank omits the parameter rather than rendering
/// it empty.
fn apply_concern_template(
    page_text: &str,
    selected_text: &str,
    template: &str,
    date: &str,
    reason: Option<&str>,
) -> Result<String, ActionError> {
    let text_param = if selected_text.contains('=') {
        format!("1={selected_text}")
    } else {
        selected_text.to_string()
    };
    let reason_param = reason
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("|reason={value}"))
        .unwrap_or_default();
    let tagged = format!("{{{{{template}|{text_param}|date={date}{reason_param}}}}}");
    replace_exactly_once(page_text, selected_text, &tagged)
}

async fn patrol_original_edit_if_possible(
    client: &BearerHttpClient,
    config: &sp42_core::WikiConfig,
    rev_id: u64,
) -> Option<&'static str> {
    let (stage, error) = match execute_fetch_token(client, config, TokenKind::Patrol).await {
        Err(error) => ("token", error),
        Ok(token) => match execute_patrol(client, config, &PatrolRequest { rev_id, token }).await {
            Ok(_) => return None,
            Err(error) => ("patrol", error),
        },
    };
    let ActionError::Execution {
        http_status,
        retryable,
        ..
    } = error;
    tracing::warn!(
        wiki_id = %config.wiki_id,
        rev_id,
        stage,
        ?http_status,
        retryable,
        "auto-patrol failed after a confirmed save"
    );
    Some("auto-patrol failed, original revision patrol was not confirmed")
}

fn build_action_log_entry(
    executed_at_ms: i64,
    payload: &SessionActionExecutionRequest,
    outcome: ActionOutcome,
) -> ActionExecutionLogEntry {
    ActionExecutionLogEntry {
        executed_at_ms,
        wiki_id: payload.wiki_id.clone(),
        kind: payload.kind,
        rev_id: payload.rev_id,
        title: payload.title.clone(),
        target_user: payload.target_user.clone(),
        summary: payload.summary.clone(),
        accepted: outcome.accepted,
        http_status: outcome.http_status,
        api_code: outcome.api_code,
        retryable: outcome.retryable,
        warnings: outcome.warnings,
        result: outcome.result,
        response_preview: outcome.response_preview,
        error: outcome.error,
    }
}

pub(crate) struct ActionOutcome {
    pub(crate) accepted: bool,
    pub(crate) http_status: Option<u16>,
    pub(crate) api_code: Option<String>,
    pub(crate) retryable: bool,
    pub(crate) warnings: Vec<String>,
    pub(crate) result: Option<String>,
    response_preview: Option<String>,
    error: Option<String>,
}

impl ActionOutcome {
    pub(crate) fn message(&self) -> Option<String> {
        if let Some(message) = &self.error {
            return Some(message.clone());
        }
        let status = self.http_status?;
        Some(match &self.response_preview {
            Some(preview) => format!("MediaWiki HTTP {status} {preview}"),
            None => format!("MediaWiki HTTP {status}"),
        })
    }
}

async fn record_action_execution(
    state: &AppState,
    session_id: &str,
    entry: ActionExecutionLogEntry,
) {
    let mut sessions = state.sessions.write().await;
    sessions.inspect(Some(session_id), state.clock.now_ms(), |current| {
        if let Some((_, session)) = current {
            session.action_history.push(entry);
            if session.action_history.len() > ACTION_HISTORY_LIMIT {
                let overflow = session.action_history.len() - ACTION_HISTORY_LIMIT;
                session.action_history.drain(0..overflow);
            }
        }
    });
}

pub(crate) fn action_status_report(
    current: Option<(&str, &StoredSession)>,
) -> ActionExecutionStatusReport {
    let Some((id, session)) = current else {
        return ActionExecutionStatusReport {
            authenticated: false,
            session_id: None,
            username: None,
            total_actions: 0,
            successful_actions: 0,
            failed_actions: 0,
            retryable_failures: 0,
            last_execution: None,
            shell_feedback: vec!["No authenticated shell session is active.".to_string()],
        };
    };

    let history = &session.action_history;
    let total_actions = history.len();
    let successful_actions = history.iter().filter(|entry| entry.accepted).count();
    ActionExecutionStatusReport {
        authenticated: true,
        session_id: Some(id.to_owned()),
        username: Some(session.username.clone()),
        total_actions,
        successful_actions,
        failed_actions: total_actions - successful_actions,
        retryable_failures: history
            .iter()
            .filter(|entry| !entry.accepted && entry.retryable)
            .count(),
        last_execution: history.last().cloned(),
        shell_feedback: action_shell_feedback(total_actions, history.last()),
    }
}

pub(crate) fn action_history_report(
    current: Option<(&str, &StoredSession)>,
    limit: Option<usize>,
) -> ActionExecutionHistoryReport {
    let Some((id, session)) = current else {
        return ActionExecutionHistoryReport {
            authenticated: false,
            session_id: None,
            username: None,
            entries: Vec::new(),
        };
    };
    ActionExecutionHistoryReport {
        authenticated: true,
        session_id: Some(id.to_owned()),
        username: Some(session.username.clone()),
        entries: session
            .action_history
            .iter()
            .rev()
            .take(limit.unwrap_or(10).min(ACTION_HISTORY_LIMIT))
            .cloned()
            .collect(),
    }
}

fn action_shell_feedback(
    total_actions: usize,
    last_execution: Option<&ActionExecutionLogEntry>,
) -> Vec<String> {
    let mut feedback = Vec::new();
    feedback.push(format!(
        "{total_actions} action(s) recorded in this shell session."
    ));

    if let Some(last) = last_execution {
        feedback.push(action_feedback_for_entry(last));
        if let Some(preview) = &last.response_preview {
            feedback.push(format!("Latest response excerpt: {preview}"));
        }
        if let Some(code) = &last.api_code {
            feedback.push(format!("Latest API code: {code}"));
        }
    } else {
        feedback.push("No actions have been executed yet.".to_string());
    }

    feedback
}

pub(crate) fn authorize_action(
    kind: SessionActionKind,
    report: &DevAuthCapabilityReport,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let capabilities = &report.capabilities;
    let (allowed, permission) = match kind {
        SessionActionKind::Rollback => (capabilities.moderation.can_rollback, "rollback"),
        SessionActionKind::Patrol => (capabilities.moderation.can_patrol, "patrol"),
        SessionActionKind::Undo => (capabilities.editing.can_undo, "undo"),
        SessionActionKind::TagCitationNeeded
        | SessionActionKind::InlineEdit
        | SessionActionKind::FlagCitation => return authorize_edit(report),
    };
    require_capability(allowed, permission)
}

pub(crate) fn authorize_edit(
    report: &DevAuthCapabilityReport,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    require_capability(report.capabilities.editing.can_edit, "edit")
}

fn require_capability(
    allowed: bool,
    permission: &str,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if !allowed {
        return Err(forbidden_error(&format!(
            "The authenticated session does not currently have {permission} capability on this wiki."
        )));
    }
    Ok(())
}

pub(crate) fn action_error_response(error: &ActionError) -> (StatusCode, Json<serde_json::Value>) {
    let (message, code, http_status, retryable) = match error {
        ActionError::Execution {
            message,
            code,
            http_status,
            retryable,
        } => (message.clone(), code.clone(), *http_status, *retryable),
    };
    (
        match http_status {
            Some(status) => StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            None => StatusCode::BAD_GATEWAY,
        },
        Json(serde_json::json!({
            "error": format!("wiki action failed: {message}"),
            "code": code,
            "http_status": http_status,
            "retryable": retryable,
        })),
    )
}

fn action_error_message(body: &Json<serde_json::Value>) -> String {
    body.0
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map_or_else(|| "wiki action failed".to_string(), ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::{
        apply_citation_template, apply_concern_template, citation_concern_template,
        citation_needed_template,
    };
    use sp42_core::{ActionError, CitationConcernKind};

    #[test]
    fn response_preview_redacts_credentials_before_history_and_feedback() {
        for receipt in [
            r#"{"edit":{"csrfToken":"private"}}"#,
            r#"{"edit":[{"access_to\u006ben":"private"}]}"#,
            r#"{"headers":{"Authorization":"private"}}"#,
            r#"{"info":"bEaReR private"}"#,
            r#"{"info":"reflect-\u006de"}"#,
        ] {
            assert_eq!(
                super::action_response_preview(receipt.as_bytes(), &["reflect-me"]),
                "[redacted]"
            );
        }
        let receipt = format!(r#"{{"refresh_token":"{}"}}"#, "x".repeat(10_000));
        assert_eq!(
            super::action_response_preview(receipt.as_bytes(), &[]),
            "[redacted]"
        );
    }

    #[test]
    fn response_preview_preserves_ordinary_receipts_and_utf8_boundaries() {
        let receipt = r#"{"edit":{"result":"Success","title":"Cookie \u0026 token"}}"#;
        assert_eq!(
            super::action_response_preview(receipt.as_bytes(), &[]),
            receipt
        );
        let exact = "🦊".repeat(1_000);
        assert_eq!(super::action_response_preview(exact.as_bytes(), &[]), exact);
        let long = format!("{exact}{}", "a".repeat(10_000));
        assert_eq!(
            super::action_response_preview(long.as_bytes(), &[]),
            format!("{exact}...")
        );
    }

    #[test]
    fn citation_needed_template_refuses_when_unconfigured() {
        // a derived wiki has no citation template (#91)
        let config = sp42_wiki::derive_wiki_config("dewiki").expect("dewiki should derive");
        let ActionError::Execution {
            code, http_status, ..
        } = citation_needed_template(&config).expect_err("derived wiki has no template");
        assert_eq!(code.as_deref(), Some("citation-needed-not-enabled"));
        assert_eq!(http_status, Some(400));
    }

    #[test]
    fn citation_needed_template_returns_configured_value() {
        let mut config = sp42_wiki::derive_wiki_config("dewiki").expect("dewiki should derive");
        config.templates.citation_needed = Some("Belege fehlen".to_string());
        assert_eq!(
            citation_needed_template(&config).expect("configured template"),
            "Belege fehlen"
        );
    }

    #[test]
    fn apply_citation_template_tags_unique_selected_text() {
        let updated = apply_citation_template(
            "Une phrase sans source.",
            "phrase sans source",
            "Référence nécessaire",
            "juin 2026",
        )
        .expect("unique selected text should tag");
        assert_eq!(
            updated,
            "Une {{Référence nécessaire|phrase sans source|date=juin 2026}}."
        );
    }

    #[test]
    fn apply_citation_template_refuses_ambiguous_selected_text() {
        let error = apply_citation_template(
            "mot répété, mot répété.",
            "mot répété",
            "Référence nécessaire",
            "juin 2026",
        )
        .expect_err("ambiguous selected text should refuse");
        let ActionError::Execution { code, .. } = error;
        assert_eq!(code.as_deref(), Some("text-ambiguous"));
    }

    #[test]
    fn apply_citation_template_refuses_missing_selected_text() {
        let error = apply_citation_template(
            "Une phrase sans source.",
            "texte absent",
            "Référence nécessaire",
            "juin 2026",
        )
        .expect_err("missing selected text should refuse");
        let ActionError::Execution { code, .. } = error;
        assert_eq!(code.as_deref(), Some("text-not-found"));
    }

    #[test]
    fn citation_concern_template_refuses_when_unconfigured() {
        // a derived wiki has no citation_concerns configured (mirrors #91)
        let config = sp42_wiki::derive_wiki_config("dewiki").expect("dewiki should derive");
        let ActionError::Execution {
            code, http_status, ..
        } = citation_concern_template(&config, CitationConcernKind::PartialSupport)
            .expect_err("derived wiki has no configured concern template");
        assert_eq!(code.as_deref(), Some("citation-concern-not-enabled"));
        assert_eq!(http_status, Some(400));
    }

    #[test]
    fn citation_concern_template_returns_configured_value() {
        let mut config = sp42_wiki::derive_wiki_config("dewiki").expect("dewiki should derive");
        config.templates.citation_concerns.insert(
            CitationConcernKind::PartialSupport,
            "Failed verification span".to_string(),
        );
        assert_eq!(
            citation_concern_template(&config, CitationConcernKind::PartialSupport)
                .expect("configured template"),
            "Failed verification span"
        );
    }

    #[test]
    fn citation_concern_template_gates_each_kind_independently() {
        let mut config = sp42_wiki::derive_wiki_config("dewiki").expect("dewiki should derive");
        config.templates.citation_concerns.insert(
            CitationConcernKind::PartialSupport,
            "Failed verification span".to_string(),
        );
        // PartialSupport is configured, FailedVerification is not.
        assert!(citation_concern_template(&config, CitationConcernKind::PartialSupport).is_ok());
        let ActionError::Execution { code, .. } =
            citation_concern_template(&config, CitationConcernKind::FailedVerification)
                .expect_err("FailedVerification has no configured template");
        assert_eq!(code.as_deref(), Some("citation-concern-not-enabled"));
    }

    #[test]
    fn apply_concern_template_wraps_unique_selected_text_without_reason() {
        let updated = apply_concern_template(
            "The source says 7% but the article claims 6%.",
            "the article claims 6%",
            "Failed verification span",
            "June 2026",
            None,
        )
        .expect("unique selected text should tag");
        assert_eq!(
            updated,
            "The source says 7% but {{Failed verification span|the article claims 6%|date=June 2026}}."
        );
    }

    #[test]
    fn apply_concern_template_threads_reason_when_present() {
        let updated = apply_concern_template(
            "The article claims 6%.",
            "The article claims 6%",
            "Failed verification span",
            "June 2026",
            Some("source says 7%, not 6%"),
        )
        .expect("unique selected text should tag");
        assert_eq!(
            updated,
            "{{Failed verification span|The article claims 6%|date=June 2026|reason=source says 7%, not 6%}}."
        );
    }

    #[test]
    fn apply_concern_template_omits_reason_when_blank() {
        let updated = apply_concern_template(
            "The article claims 6%.",
            "The article claims 6%",
            "Failed verification span",
            "June 2026",
            Some("   "),
        )
        .expect("blank reason should be omitted, not rendered empty");
        assert!(!updated.contains("reason="));
    }

    #[test]
    fn apply_concern_template_refuses_ambiguous_selected_text() {
        let error = apply_concern_template(
            "repeated text, repeated text.",
            "repeated text",
            "Failed verification span",
            "June 2026",
            None,
        )
        .expect_err("ambiguous selected text should refuse");
        let ActionError::Execution { code, .. } = error;
        assert_eq!(code.as_deref(), Some("text-ambiguous"));
    }
}
