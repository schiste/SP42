use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sp42_core::{WikiConfig, build_ranked_queue};
use sp42_live::{
    BacklogRuntime, BacklogRuntimeConfig, BacklogRuntimeStatus, DEFAULT_LIVE_OPERATOR_LIMIT,
    LiveIngestionSupervisorStatus, RecentChangesBatch, StreamRuntimeStatus,
};
use sp42_types::StorageError;

use crate::resolved_wiki_config;
use crate::runtime_adapters::BearerHttpClient;
use crate::runtime_status::{lock_poll, persisted_stream_status, runtime_storage_for};
use crate::state::{AppState, IngestionSupervisorSnapshot};

pub(crate) async fn run_ingestion_supervisors(
    state: AppState,
    wiki_ids: Vec<String>,
    poll_interval_ms: u64,
) {
    let mut tasks = tokio::task::JoinSet::new();
    let mut wikis = HashMap::new();
    for wiki_id in wiki_ids {
        let handle = tasks.spawn(run_ingestion_supervisor_for_wiki(
            state.clone(),
            wiki_id.clone(),
            poll_interval_ms,
        ));
        wikis.insert(handle.id(), wiki_id);
    }

    // A worker exiting before shutdown must not leave a stale active queue.
    let stop = state.shutdown.listen();
    while let Some(result) = tasks.join_next_with_id().await {
        let (id, panicked) = match result {
            Ok(_) if stop.requested() => continue,
            Ok((id, ())) => (id, false),
            Err(error) => (error.id(), error.is_panic()),
        };
        let wiki_id = &wikis[&id];
        tracing::error!(wiki_id = %wiki_id, panicked, "ingestion worker exited, reverting to on-demand reads");
        let mut guard = state.ingestion_supervisor.write().await;
        let previous = guard.get(wiki_id);
        let inactive = supervisor_inactive_snapshot(
            wiki_id,
            poll_interval_ms,
            previous.map_or(0, |snapshot| snapshot.status.run_count),
            state.clock.now_ms(),
            previous.and_then(|snapshot| snapshot.status.last_success_at_ms),
            "Ingestion worker stopped.".into(),
            "Falling back to on-demand reads.".into(),
        );
        guard.insert(wiki_id.clone(), Arc::new(inactive));
    }
}

pub(crate) async fn run_ingestion_supervisor_for_wiki(
    state: AppState,
    wiki_id: String,
    poll_interval_ms: u64,
) {
    // Finish the current poll, including its checkpoint, before retiring.
    let mut stop = state.shutdown.listen();
    while !stop.requested() {
        let started_at_ms = state.clock.now_ms();
        let snapshot =
            supervisor_snapshot_iteration(&state, &wiki_id, poll_interval_ms, started_at_ms).await;
        let sleep_ms = poll_interval_ms.max(1_000);
        {
            let mut guard = state.ingestion_supervisor.write().await;
            guard.insert(wiki_id.clone(), Arc::new(snapshot));
        }
        tokio::select! {
            () = stop.wait() => break,
            () = tokio::time::sleep(Duration::from_millis(sleep_ms)) => (),
        }
    }
}

pub(crate) async fn supervisor_snapshot_iteration(
    state: &AppState,
    wiki_id: &str,
    poll_interval_ms: u64,
    started_at_ms: i64,
) -> IngestionSupervisorSnapshot {
    let (previous_run_count, previous_success) = {
        let guard = state.ingestion_supervisor.read().await;
        guard.get(wiki_id).map_or((0, None), |snapshot| {
            (
                snapshot.status.run_count,
                snapshot.status.last_success_at_ms,
            )
        })
    };

    // Deliberately the raw token, not `shared_local_access_token`: this is the
    // server's own background poll of *public* recentchanges (no per-user data,
    // no writes), not a request acting on a user's behalf, so it is not gated to
    // local mode. All identity-bearing paths go through the gated accessor.
    let Some(access_token) = state.local_oauth.access_token().map(ToString::to_string) else {
        return supervisor_inactive_snapshot(
            wiki_id,
            poll_interval_ms,
            previous_run_count,
            started_at_ms,
            previous_success,
            "No local Wikimedia access token is available.".to_string(),
            "Supervisor is idle until a local token is configured.".to_string(),
        );
    };

    let config = match resolved_wiki_config(state, wiki_id) {
        Ok(config) => config,
        Err(error) => {
            return supervisor_inactive_snapshot(
                wiki_id,
                poll_interval_ms,
                previous_run_count,
                started_at_ms,
                previous_success,
                error,
                "Supervisor could not resolve wiki configuration.".to_string(),
            );
        }
    };

    // Capture before the request so a concurrent denial also fences a late success.
    let grant = state.capability_cache.grant(wiki_id, state.clock.now_ms());
    let poll_result = perform_supervisor_poll(state, wiki_id, &config, access_token).await;

    match poll_result {
        Ok((batch, backlog_status, stream_status)) => {
            let mut notes = vec![format!(
                "Supervisor polled {} edits.",
                backlog_status.last_batch_size
            )];
            if stream_status.last_event_id.is_none() && backlog_status.next_continue.is_some() {
                notes.push(
                    "Stream checkpoint is empty; backlog checkpoint is currently authoritative."
                        .to_string(),
                );
            }
            IngestionSupervisorSnapshot {
                grant: Some(grant),
                status: LiveIngestionSupervisorStatus {
                    wiki_id: wiki_id.to_string(),
                    active: true,
                    poll_interval_ms,
                    run_count: previous_run_count.saturating_add(1),
                    latest_queue_depth: batch.events.len(),
                    last_started_at_ms: Some(started_at_ms),
                    last_success_at_ms: Some(state.clock.now_ms()),
                    last_error: None,
                    stream_status: Some(stream_status),
                    backlog_status: Some(backlog_status),
                    notes,
                },
                batch,
            }
        }
        Err(error) => supervisor_inactive_snapshot(
            wiki_id,
            poll_interval_ms,
            previous_run_count,
            started_at_ms,
            previous_success,
            match error {
                sp42_core::BacklogRuntimeError::RecentChanges(_) => {
                    "Recent changes poll failed.".into()
                }
                sp42_core::BacklogRuntimeError::Storage(_) => {
                    "Ingestion checkpoint or queue processing failed.".into()
                }
            },
            "Supervisor poll failed; request path will continue to fall back.".to_string(),
        ),
    }
}

pub(crate) fn supervisor_inactive_snapshot(
    wiki_id: &str,
    poll_interval_ms: u64,
    previous_run_count: u64,
    started_at_ms: i64,
    previous_success: Option<i64>,
    error: String,
    note: String,
) -> IngestionSupervisorSnapshot {
    IngestionSupervisorSnapshot {
        grant: None,
        status: LiveIngestionSupervisorStatus {
            wiki_id: wiki_id.to_string(),
            active: false,
            poll_interval_ms,
            run_count: previous_run_count.saturating_add(1),
            latest_queue_depth: 0,
            last_started_at_ms: Some(started_at_ms),
            last_success_at_ms: previous_success,
            last_error: Some(error),
            stream_status: None,
            backlog_status: None,
            notes: vec![note],
        },
        batch: RecentChangesBatch {
            events: Vec::new(),
            next_continue: None,
        },
    }
}

pub(crate) async fn perform_supervisor_poll(
    state: &AppState,
    wiki_id: &str,
    config: &WikiConfig,
    access_token: String,
) -> Result<
    (
        RecentChangesBatch,
        BacklogRuntimeStatus,
        StreamRuntimeStatus,
    ),
    sp42_core::BacklogRuntimeError,
> {
    let client = BearerHttpClient::new(state.http_client.clone(), access_token).on_denial(
        crate::session_runtime::revoke_grant(&state.capability_cache, wiki_id),
    );
    let storage = runtime_storage_for(state);
    let lease = lock_poll(&storage, wiki_id).await?;
    let mut backlog_runtime = BacklogRuntime::new(
        config.clone(),
        storage,
        BacklogRuntimeConfig {
            limit: DEFAULT_LIVE_OPERATOR_LIMIT,
            include_bots: false,
        },
        format!("recentchanges.rccontinue.{wiki_id}"),
    );
    backlog_runtime.initialize().await?;
    let mut batch = backlog_runtime.poll(&client).await?;
    drop(lease);
    let backlog_status = backlog_runtime.status();
    let stream_status = persisted_stream_status(state, wiki_id)
        .await
        .map_err(|message| {
            sp42_core::BacklogRuntimeError::Storage(StorageError::Operation { message })
        })?;
    let queue = build_ranked_queue(batch.events, &config.scoring).map_err(|error| {
        sp42_core::BacklogRuntimeError::Storage(StorageError::Operation {
            message: error.to_string(),
        })
    })?;
    batch.events = queue.into_iter().map(|item| item.event).collect();
    Ok((batch, backlog_status, stream_status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn denial_hides_previous_queue_before_the_next_poll_finishes() {
        use crate::state::supervisor_snapshot_for_wiki;

        let state = crate::tests::test_state();
        let wiki = "frwiki";
        let now = state.clock.now_ms();
        let mut snapshot = supervisor_inactive_snapshot(
            wiki,
            1_000,
            0,
            now,
            Some(now),
            String::new(),
            String::new(),
        );
        snapshot.grant = Some(state.capability_cache.grant(wiki, now));
        snapshot.status.active = true;
        snapshot.status.last_error = None;
        state
            .ingestion_supervisor
            .write()
            .await
            .insert(wiki.into(), Arc::new(snapshot));

        crate::session_runtime::revoke_grant(&state.capability_cache, "enwiki")();
        assert!(supervisor_snapshot_for_wiki(&state, wiki).await.is_some());
        crate::session_runtime::revoke_grant(&state.capability_cache, wiki)();
        assert!(supervisor_snapshot_for_wiki(&state, wiki).await.is_none());
        // A new grant cannot revive a snapshot produced with the old one.
        assert!(state.capability_cache.grant(wiki, now).active());
        assert!(supervisor_snapshot_for_wiki(&state, wiki).await.is_none());
    }

    #[tokio::test]
    async fn runtime_inspection_uses_supervisor_cursor_when_backlog_is_missing() {
        let state = crate::tests::test_state();
        let mut snapshot = supervisor_inactive_snapshot(
            "frwiki",
            1000,
            0,
            0,
            None,
            "idle".into(),
            "fixture".into(),
        );
        snapshot.batch.next_continue = Some("rc-42".into());
        state
            .ingestion_supervisor
            .write()
            .await
            .insert("frwiki".into(), Arc::new(snapshot));
        let inspection = crate::runtime_status::operator_runtime_inspection(&state, "frwiki")
            .await
            .expect("inspection");
        assert_eq!(inspection.backlog.next_continue.as_deref(), Some("rc-42"));
        assert_eq!(inspection.notes[0], "fixture");
        assert_eq!(inspection.stream_last_event_id, None);
    }

    #[tokio::test]
    async fn shutdown_wakes_sleeping_supervisors_without_reporting_failure() {
        let state = crate::tests::test_state();
        let workers = run_ingestion_supervisors(state.clone(), vec!["frwiki".into()], 60_000);
        let signal = async {
            while !state
                .ingestion_supervisor
                .read()
                .await
                .contains_key("frwiki")
            {
                tokio::task::yield_now().await;
            }
            Ok(())
        };
        let mut http = state.shutdown.listen();
        let server = async move {
            http.wait().await;
            Ok(())
        };
        tokio::time::timeout(
            Duration::from_secs(3),
            state
                .shutdown
                .run(server, workers, signal, Duration::from_secs(1)),
        )
        .await
        .expect("first poll")
        .expect("drain");
        assert_eq!(
            state.ingestion_supervisor.read().await["frwiki"]
                .status
                .run_count,
            1
        );
    }
}
