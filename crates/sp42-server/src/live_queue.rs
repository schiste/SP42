use std::collections::{BTreeMap, HashSet};

use axum::http::HeaderMap;
use sp42_coordination::{CoordinationRoomSummary, CoordinationStateSummary};
use sp42_core::{
    ActionExecutionHistoryReport, ActionExecutionStatusReport, ContextInputs,
    DevAuthCapabilityReport, DevAuthSessionStatus, FlagState, LiftWingRequest,
    PublicStorageDocumentData, QueueHeuristicPolicy, QueuedEdit, WikiConfig,
    build_ranked_queue_with_policy, build_review_workbench, build_scoring_context,
    execute_liftwing_score, score_edit_with_context,
};
use sp42_live::{
    BacklogRuntime, BacklogRuntimeConfig, BacklogRuntimeStatus, DEFAULT_LIVE_OPERATOR_LIMIT,
    LiveIngestionSupervisorStatus, LiveOperatorActionPreflight, LiveOperatorBackendStatus,
    LiveOperatorHeuristicProvenance, LiveOperatorPhaseTiming, LiveOperatorPublicDocuments,
    LiveOperatorQuery, LiveOperatorTelemetry, RecentChangesQuery, StreamRuntimeStatus,
    build_live_operator_action_preflight, execute_recent_changes, filter_live_operator_queue,
};
use sp42_patrol::{
    LiveOperatorView, PatrolScenarioReportInputs, PatrolSessionDigestInputs, ShellStateInputs,
    build_patrol_scenario_report, build_patrol_session_digest, build_shell_state_model,
};
use sp42_reporting::{DebugSnapshot, DebugSnapshotInputs, build_debug_snapshot};

use crate::action_routes::{action_history_report, action_status_report};
use crate::revision_artifacts::selected_artifacts;
use crate::runtime_adapters::BearerHttpClient;
use crate::runtime_status::{
    ServerHealthStatus, capability_cache_status, lock_poll, persisted_stream_status,
    readiness_from_snapshot, runtime_storage_for,
};
use crate::session_runtime::{inspect_session, session_cookie_value, snapshot, snapshot_status};
use crate::state::supervisor_snapshot_for_wiki;
use crate::state::{AppState, IngestionSupervisorSnapshot, RevisionAccess};
use crate::storage_routes::LiveOperatorPublicContextState;
use crate::{capability_report_for_snapshot, live_operator_backend_status, resolved_wiki_config};

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct LiveViewFilterParams {
    #[serde(default)]
    pub(crate) selected_index: Option<usize>,
    #[serde(flatten)]
    query_pairs: BTreeMap<String, String>,
}

impl LiveViewFilterParams {
    pub(crate) fn query(&self) -> LiveOperatorQuery {
        LiveOperatorQuery::from_query_pairs(
            self.query_pairs
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
    }
}

pub(crate) struct LiveOperatorBootstrap {
    pub(crate) config: WikiConfig,
    pub(crate) session_count: usize,
    pub(crate) auth: DevAuthSessionStatus,
    pub(crate) action_status: ActionExecutionStatusReport,
    pub(crate) action_history: ActionExecutionHistoryReport,
    pub(crate) capabilities: DevAuthCapabilityReport,
    pub(crate) stream_status: StreamRuntimeStatus,
}

pub(crate) struct LiveQueueState {
    trusted_user_count: usize,
    pub(crate) query: LiveOperatorQuery,
    pub(crate) next_continue: Option<String>,
    pub(crate) backlog_status: BacklogRuntimeStatus,
    pub(crate) queue: Vec<QueuedEdit>,
    pub(crate) selected_index: Option<usize>,
}

pub(crate) struct SelectedReviewState {
    pub(crate) scoring_context: Option<sp42_core::ScoringContext>,
    pub(crate) selected_score: Option<sp42_core::CompositeScore>,
    pub(crate) diff: Option<sp42_core::StructuredDiff>,
    pub(crate) media_diff: Option<sp42_core::MediaDiffReport>,
    pub(crate) review_workbench: Option<sp42_core::ReviewWorkbench>,
    pub(crate) readiness: ServerHealthStatus,
    pub(crate) coordination_state: Option<CoordinationStateSummary>,
    pub(crate) coordination_room: Option<CoordinationRoomSummary>,
}

pub(crate) struct LiveOperatorProducts {
    pub(crate) scenario_report: sp42_patrol::PatrolScenarioReport,
    pub(crate) session_digest: sp42_patrol::PatrolSessionDigest,
    pub(crate) shell_state: sp42_patrol::ShellStateModel,
    pub(crate) backend: LiveOperatorBackendStatus,
    pub(crate) debug_snapshot: DebugSnapshot,
    pub(crate) action_preflight: LiveOperatorActionPreflight,
    pub(crate) heuristic_provenance: Vec<LiveOperatorHeuristicProvenance>,
    pub(crate) selected_heuristic_provenance: Option<LiveOperatorHeuristicProvenance>,
}

pub(crate) struct LiveOperatorProductContext<'a> {
    pub(crate) stream_status: &'a StreamRuntimeStatus,
    pub(crate) backlog_status: &'a BacklogRuntimeStatus,
    pub(crate) auth: &'a DevAuthSessionStatus,
    pub(crate) action_status: &'a ActionExecutionStatusReport,
    pub(crate) capabilities: &'a DevAuthCapabilityReport,
}

pub(crate) struct LiveOperatorFinalization {
    pub(crate) queue_state: LiveQueueState,
    pub(crate) bootstrap: LiveOperatorBootstrap,
    pub(crate) selected_review: SelectedReviewState,
    pub(crate) products: LiveOperatorProducts,
    pub(crate) public_documents: LiveOperatorPublicDocuments,
    pub(crate) telemetry: LiveOperatorTelemetry,
    pub(crate) notes: Vec<String>,
    pub(crate) ingestion_supervisor: Option<LiveIngestionSupervisorStatus>,
}

pub(crate) struct LiveOperatorAssembly {
    pub(crate) bootstrap: LiveOperatorBootstrap,
    pub(crate) public_context: LiveOperatorPublicContextState,
    pub(crate) queue_state: LiveQueueState,
    pub(crate) selected_review: SelectedReviewState,
    pub(crate) telemetry_phase_timings: Vec<LiveOperatorPhaseTiming>,
    pub(crate) ingestion_supervisor: Option<LiveIngestionSupervisorStatus>,
}

pub(crate) async fn load_live_operator_bootstrap(
    state: &AppState,
    headers: &HeaderMap,
    wiki_id: &str,
) -> Result<
    (LiveOperatorBootstrap, RevisionAccess),
    (axum::http::StatusCode, axum::Json<serde_json::Value>),
> {
    use crate::http_errors::{gateway_error, unauthorized_error};

    // Keep authorization, the bearer and both action views tied to one identity.
    let ((session, action_status, action_history), session_count) =
        inspect_session(state, session_cookie_value(headers), true, |current| {
            (
                current.map(|(id, stored)| snapshot(id.to_owned(), stored)),
                action_status_report(current),
                action_history_report(current, Some(10)),
            )
        })
        .await;
    let access = RevisionAccess::resolve(state, session.as_ref(), wiki_id)
        .ok_or_else(|| unauthorized_error("No authenticated Wikimedia session is active."))?;
    let config = resolved_wiki_config(state, wiki_id).map_err(gateway_error)?;
    let (capabilities, stream_status) = tokio::join!(
        capability_report_for_snapshot(state, session.as_ref(), wiki_id, false),
        persisted_stream_status(state, wiki_id),
    );
    Ok((
        LiveOperatorBootstrap {
            config,
            session_count,
            auth: snapshot_status(state, session),
            action_status,
            action_history,
            capabilities,
            stream_status: stream_status.map_err(gateway_error)?,
        },
        access,
    ))
}

fn apply_public_defaults_to_live_query(
    mut query: LiveOperatorQuery,
    context: &LiveOperatorPublicContextState,
) -> LiveOperatorQuery {
    if let Some(preferences) =
        context
            .preferences
            .as_ref()
            .and_then(|resolved| match &resolved.payload {
                PublicStorageDocumentData::Preferences(value) => Some(value),
                _ => None,
            })
    {
        if query.limit == DEFAULT_LIVE_OPERATOR_LIMIT {
            query.limit = preferences.queue_limit;
        }
        if !preferences.hide_bots {
            query.include_bots = FlagState::Enabled;
        }
        if preferences.hide_minor {
            query.include_minor = FlagState::Disabled;
        }
        if !preferences.editor_types.is_empty() {
            query.include_registered = FlagState::from(
                preferences
                    .editor_types
                    .iter()
                    .any(|value| value == "registered"),
            );
            query.include_anonymous = FlagState::from(
                preferences
                    .editor_types
                    .iter()
                    .any(|value| value == "anonymous"),
            );
            query.include_temporary = FlagState::from(
                preferences
                    .editor_types
                    .iter()
                    .any(|value| value == "temporary"),
            );
        }
        if query.tag_filter.is_none() {
            query.tag_filter = preferences.tag_filters.first().cloned();
        }
    }

    if let Some(rule_set) =
        context
            .active_rule_set
            .as_ref()
            .and_then(|resolved| match &resolved.payload {
                PublicStorageDocumentData::RuleSet(value) => Some(value),
                _ => None,
            })
    {
        if query.namespaces.is_empty() && !rule_set.namespace_allowlist.is_empty() {
            query.namespaces.clone_from(&rule_set.namespace_allowlist);
        }
        if rule_set.hide_minor {
            query.include_minor = FlagState::Disabled;
        }
        if rule_set.hide_bots {
            query.include_bots = FlagState::Disabled;
        }
        if query.tag_filter.is_none() {
            query.tag_filter = rule_set.tag_filters.first().cloned();
        }
        if query.min_score.is_none() {
            query.min_score = rule_set.min_score;
        }
    }

    query.normalized()
}

fn live_queue_policy_from_public_context(
    context: &LiveOperatorPublicContextState,
) -> QueueHeuristicPolicy {
    let mut trusted_usernames = Vec::new();
    let mut duplicate_cluster_boost = FlagState::Enabled;

    if let Some(rule_set) =
        context
            .active_rule_set
            .as_ref()
            .and_then(|resolved| match &resolved.payload {
                PublicStorageDocumentData::RuleSet(value) => Some(value),
                _ => None,
            })
    {
        trusted_usernames.extend(rule_set.trusted_users.iter().cloned());
        duplicate_cluster_boost = rule_set.duplicate_cluster_boost;
    }

    if let Some(team) = context
        .active_team
        .as_ref()
        .and_then(|resolved| match &resolved.payload {
            PublicStorageDocumentData::Team(value) => Some(value),
            _ => None,
        })
    {
        trusted_usernames.extend(team.trusted_users.iter().cloned());
    }

    trusted_usernames.sort();
    trusted_usernames.dedup();

    QueueHeuristicPolicy {
        trusted_usernames,
        duplicate_cluster_boost,
    }
}

fn queue_state_from_supervisor(
    wiki_id: &str,
    query: LiveOperatorQuery,
    snapshot: &IngestionSupervisorSnapshot,
    scoring_config: &sp42_core::ScoringConfig,
    public_context: &LiveOperatorPublicContextState,
) -> Result<LiveQueueState, String> {
    let events = snapshot.batch.events.iter().cloned();
    let policy = live_queue_policy_from_public_context(public_context);
    let rebuilt_queue = build_ranked_queue_with_policy(events, scoring_config, &policy)
        .map_err(|error| format!("queue build failed: {error}"))?;
    let queue = filter_live_operator_queue(rebuilt_queue, &query);
    Ok(LiveQueueState {
        trusted_user_count: policy.trusted_usernames.len(),
        query,
        next_continue: snapshot.batch.next_continue.clone(),
        backlog_status: snapshot.status.backlog_status.clone().unwrap_or_else(|| {
            BacklogRuntimeStatus {
                checkpoint_key: format!("recentchanges.rccontinue.{wiki_id}"),
                next_continue: None,
                last_batch_size: 0,
                total_events: 0,
                poll_count: 0,
            }
        }),
        selected_index: (!queue.is_empty()).then_some(0),
        queue,
    })
}

async fn queue_state_from_recentchanges(
    state: &AppState,
    wiki_id: &str,
    query: LiveOperatorQuery,
    config: &WikiConfig,
    client: &BearerHttpClient,
    public_context: &LiveOperatorPublicContextState,
) -> Result<LiveQueueState, String> {
    let runtime_config = BacklogRuntimeConfig {
        limit: query.limit,
        include_bots: query.include_bots.is_enabled(),
    };
    let key = format!("recentchanges.rccontinue.{wiki_id}");
    let (batch, backlog_status) = if query.can_use_supervisor_snapshot() {
        let storage = runtime_storage_for(state);
        let _lease = lock_poll(&storage, wiki_id)
            .await
            .map_err(|_| "backlog runtime init failed".to_owned())?;
        let mut runtime = BacklogRuntime::new(config.clone(), storage, runtime_config, key);
        runtime
            .initialize()
            .await
            .map_err(|_| "backlog runtime init failed".to_owned())?;
        let batch = runtime.poll(client).await.map_err(|error| match error {
            sp42_core::BacklogRuntimeError::Storage(_) => "backlog runtime apply failed".to_owned(),
            sp42_core::BacklogRuntimeError::RecentChanges(reason) => {
                format!("recentchanges fetch failed: {reason}")
            }
        })?;
        (batch, runtime.status())
    } else {
        // Filtered or explicitly paginated requests have their own continuation.
        // Never load, clear or advance the supervisor's authoritative cursor.
        let mut runtime = BacklogRuntime::new(
            config.clone(),
            sp42_types::MemoryStorage::default(),
            runtime_config,
            key,
        );
        let namespace_override = (!query.namespaces.is_empty()).then(|| query.namespaces.clone());
        let batch = execute_recent_changes(
            client,
            config,
            &RecentChangesQuery {
                limit: query.limit,
                rccontinue: query.rccontinue.clone(),
                include_bots: query.include_bots,
                unpatrolled_only: query.unpatrolled_only,
                include_minor: query.include_minor,
                include_anonymous: query.include_anonymous,
                include_new_pages: query.include_new_pages,
                tag_filter: query.tag_filter.clone(),
                namespace_override,
            },
        )
        .await
        .map_err(|error| format!("recentchanges fetch failed: {error}"))?;
        runtime
            .apply_batch(&batch)
            .await
            .map_err(|_| "backlog runtime apply failed".to_owned())?;
        (batch, runtime.status())
    };
    let policy = live_queue_policy_from_public_context(public_context);
    let queue = filter_live_operator_queue(
        build_ranked_queue_with_policy(batch.events, &config.scoring, &policy)
            .map_err(|error| format!("queue build failed: {error}"))?,
        &query,
    );

    Ok(LiveQueueState {
        trusted_user_count: policy.trusted_usernames.len(),
        query,
        next_continue: batch.next_continue,
        backlog_status,
        selected_index: (!queue.is_empty()).then_some(0),
        queue,
    })
}

/// Allow one missed supervisor tick. A future timestamp cannot be fresh.
fn supervisor_fresh(status: &LiveIngestionSupervisorStatus, now: i64) -> bool {
    let budget = status.poll_interval_ms.max(1_000).saturating_mul(2);
    status.active
        && status
            .last_success_at_ms
            .and_then(|then| now.checked_sub(then))
            .and_then(|age| u64::try_from(age).ok())
            .is_some_and(|age| age < budget)
}

pub(crate) async fn load_live_queue_state(
    state: &AppState,
    wiki_id: &str,
    filters: &LiveViewFilterParams,
    config: &WikiConfig,
    client: &BearerHttpClient,
    public_context: &LiveOperatorPublicContextState,
) -> Result<(LiveQueueState, Option<LiveIngestionSupervisorStatus>), String> {
    let query = apply_public_defaults_to_live_query(filters.query(), public_context);
    let supervisor = supervisor_snapshot_for_wiki(state, wiki_id).await;
    let status = supervisor.as_ref().map(|snapshot| snapshot.status.clone());
    let queue = if query.can_use_supervisor_snapshot()
        && let Some(snapshot) = supervisor
        && supervisor_fresh(&snapshot.status, state.clock.now_ms())
    {
        queue_state_from_supervisor(wiki_id, query, &snapshot, &config.scoring, public_context)?
    } else {
        queue_state_from_recentchanges(state, wiki_id, query, config, client, public_context)
            .await?
    };
    Ok((queue, status))
}

async fn selected_liftwing_risk(
    state: &AppState,
    config: &WikiConfig,
    access_token: &str,
    selected: Option<&QueuedEdit>,
) -> Option<f32> {
    let item = selected?;
    // Entity content and unconfigured wikis intentionally omit this signal (ADR-0016).
    if config.liftwing_url.is_none()
        || !sp42_core::derive_content_model_capabilities(item.event.content_model.as_deref())
            .revertrisk_scoring
    {
        return None;
    }
    let rev_id = item.event.rev_id;
    if let Ok(risk) = execute_liftwing_score(
        &BearerHttpClient::new(state.http_client.clone(), access_token.to_string()),
        config,
        &LiftWingRequest { rev_id },
    )
    .await
    {
        Some(risk)
    } else {
        tracing::warn!(wiki_id = %config.wiki_id, rev_id, "LiftWing unavailable, omitting risk signal");
        None
    }
}

pub(crate) async fn load_selected_review_state(
    state: &AppState,
    session_count: usize,
    wiki_id: &str,
    config: &WikiConfig,
    access: &RevisionAccess,
    auth: &DevAuthSessionStatus,
    selected: Option<&QueuedEdit>,
) -> Result<SelectedReviewState, String> {
    let mut scoring_context = selected.map(|_| {
        build_scoring_context(&ContextInputs {
            talk_page_wikitext: None,
            liftwing_probability: None,
        })
    });
    let (liftwing_risk, artifacts, (coordination, coordination_state)) = tokio::join!(
        selected_liftwing_risk(state, config, &access.token, selected),
        selected_artifacts(state, access, config, selected),
        state.coordination.snapshot_with_room(Some(wiki_id)),
    );
    let cache = capability_cache_status(state, state.default_wiki_id());
    if let Some(probability) = liftwing_risk
        && let Some(context) = &mut scoring_context
    {
        context.liftwing_risk = Some(probability);
    }
    // Diff hints are wikitext-only signals (ADR-0016 Decision 5).
    let wikitext_signals = selected.is_none_or(|item| {
        sp42_core::derive_content_model_capabilities(item.event.content_model.as_deref())
            .wikitext_signals
    });
    let (diff, media_diff, hints) = if let Some(pair) = artifacts? {
        let parameters = config.scoring.signal_parameters.clone();
        crate::cpu::run(move || {
            let hints = wikitext_signals
                .then(|| sp42_core::diff_engine::analyze_diff_for_scoring(&pair.diff, &parameters));
            (
                Some((*pair.diff).clone()),
                pair.media_diff.as_deref().cloned(),
                hints,
            )
        })
        .await?
    } else {
        (None, None, None)
    };
    if let Some(hints) = hints
        && let Some(context) = &mut scoring_context
    {
        context.link_addition_only = FlagState::from(hints.link_addition_only());
        context.reference_addition_only = FlagState::from(hints.reference_addition_only());
        context.category_addition_only = FlagState::from(hints.category_addition_only());
        context.interwiki_addition_only = FlagState::from(hints.interwiki_addition_only());
        context.mass_blanking_detected = FlagState::from(hints.mass_blanking_detected());
        context.inserted_profanity_detected = FlagState::from(hints.inserted_profanity_detected());
        context.repeated_character_noise_detected =
            FlagState::from(hints.repeated_character_noise_detected());
    }
    let selected_score = selected
        .zip(scoring_context.as_ref())
        .map(|(item, context)| score_edit_with_context(&item.event, &config.scoring, context))
        .transpose()
        .map_err(|error| format!("selected edit scoring failed: {error}"))?;
    let readiness =
        readiness_from_snapshot(state, auth.clone(), session_count, cache, coordination);
    let coordination_room = readiness
        .coordination
        .rooms
        .iter()
        .find(|room| room.wiki_id == wiki_id)
        .cloned();
    let review_workbench = selected.and_then(|item| {
        if let Ok(workbench) = build_review_workbench(
            config,
            item,
            "SP42_REDACTED_TOKEN",
            auth.username.as_deref().unwrap_or("SP42"),
            Some("Generated from live operator state"),
        ) {
            Some(workbench)
        } else {
            tracing::warn!(
                wiki_id,
                rev_id = item.event.rev_id,
                "review workbench unavailable, omitting preview"
            );
            None
        }
    });

    Ok(SelectedReviewState {
        scoring_context,
        selected_score,
        diff,
        media_diff,
        review_workbench,
        readiness,
        coordination_state,
        coordination_room,
    })
}

pub(crate) fn build_live_operator_notes(
    state: &LiveQueueState,
    scoring_context: Option<&sp42_core::ScoringContext>,
    diff: Option<&sp42_core::StructuredDiff>,
    review_workbench: Option<&sp42_core::ReviewWorkbench>,
    public_context: &LiveOperatorPublicContextState,
) -> Vec<String> {
    let LiveQueueState {
        query,
        backlog_status,
        queue,
        ..
    } = state;
    let mut notes =
        vec!["Queue and selected review are built from live recent changes.".to_string()];
    notes.push(format!(
        "Applied filters: limit={} include_bots={} unpatrolled_only={} include_minor={} namespaces={} min_score={} rccontinue={}",
        query.limit,
        query.include_bots,
        query.unpatrolled_only,
        query.include_minor,
        if query.namespaces.is_empty() {
            "default".to_string()
        } else {
            query
                .namespaces
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        },
        query
            .min_score
            .map_or_else(|| "none".to_string(), |value| value.to_string()),
        query.rccontinue.as_deref().unwrap_or("none"),
    ));
    if review_workbench.is_some() {
        notes.push(
            "Safe review workbench previews are attached with a redacted token placeholder."
                .to_string(),
        );
    }
    notes.push(format!(
        "Persistent backlog checkpoint={}{} next_continue={} total_events={} poll_count={}",
        backlog_status.checkpoint_key,
        if query.can_use_supervisor_snapshot() {
            ""
        } else {
            " unchanged by this request. Filtered batch"
        },
        backlog_status.next_continue.as_deref().unwrap_or("none"),
        backlog_status.total_events,
        backlog_status.poll_count
    ));
    if scoring_context.is_none() {
        notes.push("LiftWing score is unavailable for the selected edit right now.".to_string());
    }
    if diff.is_none() {
        notes.push("Live diff could not be loaded for the selected edit.".to_string());
    }
    if queue.is_empty() {
        notes.push("No edits matched the current live filter set.".to_string());
    }
    let trusted_user_count = state.trusted_user_count;
    if trusted_user_count > 0 {
        notes.push(format!(
            "Trusted-user suppression is active for {trusted_user_count} public usernames."
        ));
    }
    if let Some(rule_set) = public_context
        .active_rule_set
        .as_ref()
        .and_then(|resolved| match &resolved.payload {
            PublicStorageDocumentData::RuleSet(value) => Some(value),
            _ => None,
        })
    {
        notes.push(format!(
            "Active public rule set `{}` was applied to the live queue.",
            rule_set.slug
        ));
    }
    notes
}

fn build_live_operator_heuristic_provenance(
    queue: &[QueuedEdit],
    public_context: &LiveOperatorPublicContextState,
) -> Vec<LiveOperatorHeuristicProvenance> {
    let trusted = trusted_sources(public_context);
    let rule_sources = applied_rule_sources(public_context);
    queue
        .iter()
        .map(|item| {
            let matched_trusted_sources = matched_trusted_sources(&item.event.performer, &trusted);
            let applied_rule_sources = rule_sources.clone();
            let duplicate_cluster_size = duplicate_cluster_size_for_item(item);
            let obvious_vandalism = FlagState::from(has_signal(
                item,
                &sp42_core::ScoringSignal::ObviousVandalism,
            ));
            let mut notes = item
                .score
                .contributions
                .iter()
                .map(|entry| match &entry.note {
                    Some(note) => format!("{}: {}", entry.signal, note),
                    None => entry.signal.to_string(),
                })
                .collect::<Vec<_>>();
            if !matched_trusted_sources.is_empty() {
                notes.push(format!(
                    "trusted-user suppression matched {}",
                    matched_trusted_sources.join(", ")
                ));
            }

            LiveOperatorHeuristicProvenance {
                rev_id: item.event.rev_id,
                performer: item.event.performer.stable_label().to_string(),
                resolved_team_slug: active_team_slug_from_context(public_context),
                resolved_team_document_title: active_team_document_title(public_context),
                resolved_rule_set_slug: active_rule_set_slug_from_context(public_context),
                resolved_rule_set_document_title: active_rule_set_document_title(public_context),
                applied_rule_sources,
                matched_trusted_sources,
                duplicate_cluster_size,
                obvious_vandalism,
                notes,
            }
        })
        .collect()
}

fn active_team_slug_from_context(context: &LiveOperatorPublicContextState) -> Option<String> {
    context
        .active_team
        .as_ref()
        .and_then(|resolved| match &resolved.payload {
            PublicStorageDocumentData::Team(value) => Some(value.slug.clone()),
            _ => None,
        })
}

fn active_team_document_title(context: &LiveOperatorPublicContextState) -> Option<String> {
    context
        .active_team
        .as_ref()
        .map(|resolved| resolved.document.title.clone())
}

fn active_rule_set_slug_from_context(context: &LiveOperatorPublicContextState) -> Option<String> {
    context
        .active_rule_set
        .as_ref()
        .and_then(|resolved| match &resolved.payload {
            PublicStorageDocumentData::RuleSet(value) => Some(value.slug.clone()),
            _ => None,
        })
}

fn active_rule_set_document_title(context: &LiveOperatorPublicContextState) -> Option<String> {
    context
        .active_rule_set
        .as_ref()
        .map(|resolved| resolved.document.title.clone())
}

fn applied_rule_sources(public_context: &LiveOperatorPublicContextState) -> Vec<String> {
    let mut sources = Vec::new();
    if let Some(rule_set) = public_context
        .active_rule_set
        .as_ref()
        .and_then(|resolved| match &resolved.payload {
            PublicStorageDocumentData::RuleSet(value) => Some(value),
            _ => None,
        })
    {
        sources.push(format!("rule_set:{}", rule_set.slug));
    }
    sources
}

struct TrustedSource<'a> {
    name: String,
    users: HashSet<&'a str>,
}

fn trusted_sources(context: &LiveOperatorPublicContextState) -> Vec<TrustedSource<'_>> {
    let mut sources = Vec::new();
    if let Some(resolved) = &context.active_team
        && let PublicStorageDocumentData::Team(team) = &resolved.payload
    {
        sources.push(TrustedSource {
            name: format!("team:{}", team.slug),
            users: team.trusted_users.iter().map(String::as_str).collect(),
        });
    }
    if let Some(resolved) = &context.active_rule_set
        && let PublicStorageDocumentData::RuleSet(rule_set) = &resolved.payload
    {
        sources.push(TrustedSource {
            name: format!("rule_set:{}", rule_set.slug),
            users: rule_set.trusted_users.iter().map(String::as_str).collect(),
        });
    }
    sources
}

fn matched_trusted_sources(
    performer: &sp42_core::EditorIdentity,
    sources: &[TrustedSource<'_>],
) -> Vec<String> {
    let sp42_core::EditorIdentity::Registered { username } = performer else {
        return Vec::new();
    };
    sources
        .iter()
        .filter(|source| source.users.contains(username.as_str()))
        .map(|source| source.name.clone())
        .collect()
}

fn duplicate_cluster_size_for_item(item: &QueuedEdit) -> Option<u32> {
    item.score
        .contributions
        .iter()
        .find(|entry| matches!(entry.signal, sp42_core::ScoringSignal::DuplicatePattern))
        .and_then(|entry| entry.note.as_deref())
        .and_then(|note| note.rsplit(' ').next())
        .and_then(|value| value.parse::<u32>().ok())
}

fn has_signal(item: &QueuedEdit, signal: &sp42_core::ScoringSignal) -> bool {
    item.score
        .contributions
        .iter()
        .any(|entry| &entry.signal == signal)
}

fn action_reason_note(
    item: &QueuedEdit,
    provenance: Option<&LiveOperatorHeuristicProvenance>,
) -> Option<String> {
    let mut parts = Vec::new();
    if has_signal(item, &sp42_core::ScoringSignal::ObviousVandalism) {
        parts.push("obvious-vandalism".to_string());
    }
    if let Some(cluster_size) = provenance.and_then(|entry| entry.duplicate_cluster_size) {
        parts.push(format!("duplicate-cluster={cluster_size}"));
    }
    if let Some(provenance) = provenance {
        if !provenance.matched_trusted_sources.is_empty() {
            parts.push(format!(
                "trusted-source={}",
                provenance.matched_trusted_sources.join("+")
            ));
        }
        if !provenance.applied_rule_sources.is_empty() {
            parts.push(format!(
                "rules={}",
                provenance.applied_rule_sources.join("+")
            ));
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("SP42 rationale: {}", parts.join("; ")))
    }
}

pub(crate) fn build_live_operator_products(
    wiki_id: &str,
    queue: &[QueuedEdit],
    selected: Option<&QueuedEdit>,
    selected_review: &SelectedReviewState,
    public_context: &LiveOperatorPublicContextState,
    context: &LiveOperatorProductContext<'_>,
) -> LiveOperatorProducts {
    let scenario_report = build_patrol_scenario_report(&PatrolScenarioReportInputs {
        queue,
        selected,
        scoring_context: selected_review.scoring_context.as_ref(),
        diff: selected_review.diff.as_ref(),
        review_workbench: selected_review.review_workbench.as_ref(),
        stream_status: Some(context.stream_status),
        backlog_status: Some(context.backlog_status),
        coordination: selected_review.coordination_state.as_ref(),
        wiki_id_hint: Some(wiki_id),
    });
    let session_digest = build_patrol_session_digest(&PatrolSessionDigestInputs {
        report: &scenario_report,
        review_workbench: selected_review.review_workbench.as_ref(),
    });
    let shell_state = build_shell_state_model(&ShellStateInputs {
        report: &scenario_report,
        review_workbench: selected_review.review_workbench.as_ref(),
    });
    let backend = live_operator_backend_status(&selected_review.readiness, context.auth);
    let debug_snapshot = build_debug_snapshot(&DebugSnapshotInputs {
        queue,
        selected,
        scoring_context: selected_review.scoring_context.as_ref(),
        diff: selected_review.diff.as_ref(),
        review_workbench: selected_review.review_workbench.as_ref(),
        stream_status: Some(context.stream_status),
        backlog_status: Some(context.backlog_status),
        coordination: selected_review.coordination_state.as_ref(),
    });
    let heuristic_provenance = build_live_operator_heuristic_provenance(queue, public_context);
    let selected_heuristic_provenance = selected.and_then(|item| {
        heuristic_provenance
            .iter()
            .find(|entry| entry.rev_id == item.event.rev_id)
            .cloned()
    });
    let selected_note =
        selected.and_then(|item| action_reason_note(item, selected_heuristic_provenance.as_ref()));
    let action_preflight = build_live_operator_action_preflight(
        selected,
        context.capabilities,
        context.action_status,
        selected_note.as_deref(),
    );

    LiveOperatorProducts {
        scenario_report,
        session_digest,
        shell_state,
        backend,
        debug_snapshot,
        action_preflight,
        heuristic_provenance,
        selected_heuristic_provenance,
    }
}

pub(crate) fn finalize_live_operator_view(
    state: &AppState,
    wiki_id: &str,
    finalized: LiveOperatorFinalization,
) -> LiveOperatorView {
    let LiveOperatorFinalization {
        queue_state,
        bootstrap,
        selected_review,
        products,
        public_documents,
        telemetry,
        notes,
        ingestion_supervisor,
    } = finalized;

    LiveOperatorView {
        project: sp42_core::branding::PROJECT_NAME.to_string(),
        fetched_at_ms: state.clock.now_ms(),
        wiki_id: wiki_id.to_string(),
        query: queue_state.query,
        queue: queue_state.queue,
        selected_index: queue_state.selected_index,
        scoring_context: selected_review.scoring_context,
        diff: selected_review.diff,
        media_diff: selected_review.media_diff,
        review_workbench: selected_review.review_workbench,
        stream_status: Some(bootstrap.stream_status),
        backlog_status: Some(queue_state.backlog_status),
        scenario_report: products.scenario_report,
        session_digest: products.session_digest,
        shell_state: products.shell_state,
        capabilities: bootstrap.capabilities,
        auth: bootstrap.auth,
        backend: products.backend,
        action_status: bootstrap.action_status,
        action_history: bootstrap.action_history,
        action_preflight: products.action_preflight,
        public_documents,
        heuristic_provenance: products.heuristic_provenance,
        selected_heuristic_provenance: products.selected_heuristic_provenance,
        ingestion_supervisor,
        coordination_room: selected_review.coordination_room,
        coordination_state: selected_review.coordination_state,
        debug_snapshot: products.debug_snapshot,
        telemetry,
        notes,
        next_continue: queue_state.next_continue,
    }
}

#[cfg(test)]
mod tests {
    use super::{LiveOperatorPublicContextState, LiveOperatorQuery, queue_state_from_supervisor};

    #[test]
    fn supervisor_rejects_missing_stale_and_future_success_times() {
        let mut status = crate::ingestion_supervisor::supervisor_inactive_snapshot(
            "frwiki",
            1000,
            0,
            0,
            None,
            String::new(),
            String::new(),
        )
        .status;
        status.active = true;
        assert!(!super::supervisor_fresh(&status, 10));
        status.last_success_at_ms = Some(10);
        assert!(!super::supervisor_fresh(&status, 9));
        assert!(super::supervisor_fresh(&status, 2009));
        assert!(!super::supervisor_fresh(&status, 2010));
        status.active = false;
        assert!(!super::supervisor_fresh(&status, 10));
    }

    #[test]
    fn trust_provenance_preserves_source_order_and_exact_registration() {
        use super::{TrustedSource, matched_trusted_sources};
        let sources = ["team:one", "rule_set:two"].map(|name| TrustedSource {
            name: name.into(),
            users: std::collections::HashSet::from(["Alice", "Alice", "~Alice"]),
        });
        assert_eq!(
            matched_trusted_sources(&"Alice".into(), &sources),
            ["team:one", "rule_set:two"]
        );
        assert!(matched_trusted_sources(&"alice".into(), &sources).is_empty());
        assert!(matched_trusted_sources(&"~Alice".into(), &sources).is_empty());
    }

    #[test]
    fn live_filters_round_trip_through_the_http_extractor() {
        for registered in [true, false] {
            for unpatrolled in [true, false] {
                let query = LiveOperatorQuery {
                    include_registered: registered.into(),
                    unpatrolled_only: unpatrolled.into(),
                    namespaces: vec![0, 2],
                    tag_filter: Some("édition + &min_score=99#%2C".into()),
                    rccontinue: Some("123|a+%7C&selected_index=8".into()),
                    ..LiveOperatorQuery::default()
                };
                let uri = format!(
                    "/operator/live/frwiki?{}&selected_index=3",
                    query.to_query_string()
                )
                .parse()
                .expect("URI");
                let params =
                    axum::extract::Query::<super::LiveViewFilterParams>::try_from_uri(&uri)
                        .expect("filter query");
                assert_eq!(params.selected_index, Some(3));
                assert_eq!(params.query(), query);
            }
        }
    }

    #[test]
    fn inconsistent_scoring_does_not_appear_as_an_empty_supervisor_queue() {
        let config = sp42_wiki::WikiRegistry::embedded_default()
            .expect("wiki registry")
            .default_config();
        let event = sp42_live::StreamIngestor::from_config(&config)
            .ingest(include_str!(
                "../../../fixtures/frwiki_recentchange_edit.json"
            ))
            .expect("valid event")
            .expect("unfiltered event");
        let mut snapshot = crate::ingestion_supervisor::supervisor_inactive_snapshot(
            &config.wiki_id,
            1000,
            0,
            0,
            None,
            String::new(),
            String::new(),
        );
        snapshot.status.active = true;
        snapshot.batch.events.push(event);
        snapshot.batch.next_continue = Some("rc-42".into());
        let ranked = queue_state_from_supervisor(
            &config.wiki_id,
            LiveOperatorQuery::default(),
            &snapshot,
            &config.scoring,
            &LiveOperatorPublicContextState::default(),
        )
        .expect("valid scoring");
        assert_eq!(ranked.next_continue.as_deref(), Some("rc-42"));
        assert_eq!(ranked.selected_index, Some(0));
        assert_eq!(ranked.queue.len(), 1);
        assert_eq!(ranked.queue[0].event, snapshot.batch.events[0]);
        let mut scoring = config.scoring;
        scoring.base_score = 10;
        scoring.max_score = 9;
        let result = queue_state_from_supervisor(
            &config.wiki_id,
            LiveOperatorQuery::default(),
            &snapshot,
            &scoring,
            &LiveOperatorPublicContextState::default(),
        );
        assert!(matches!(result, Err(error) if error.contains("queue build failed")));
    }
}
