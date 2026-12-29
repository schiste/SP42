//! Exercise revocation between polls as well as between independent requests.
use super::*;
use crate::session_runtime::session_snapshot_and_count;

#[tokio::test]
async fn late_probe_waiter_cannot_reuse_success_after_logout() {
    let (base, _server) = mock_capability_server().await;
    let mut state = test_state();
    state.capability_targets = CapabilityProbeTargets {
        profile_url: format!("{base}/oauth2/resource/profile"),
        api_url: Some(format!("{base}/w/api.php")),
    };
    let id = install_edit_session(&state).await;
    let session = session_snapshot_and_count(&state, Some(id.clone()), false)
        .await
        .0
        .unwrap();
    let leader = crate::capability_report_for_session(&state, &session, "frwiki", true);
    let follower = crate::capability_report_for_session(&state, &session, "frwiki", false);
    tokio::pin!(leader, follower);
    // Both futures join the same probe before the loopback server can reply.
    assert!(futures::poll!(&mut leader).is_pending());
    assert!(futures::poll!(&mut follower).is_pending());
    assert!(leader.await.capabilities.editing.can_edit);

    state.sessions.write().await.remove(&id);
    let late = follower.await;
    assert!(
        !late.capabilities.editing.can_edit,
        "logged-out waiter inherited the completed grant"
    );
    assert!(late.error.is_some());
}

#[derive(Clone, Copy)]
enum Denial {
    Profile,
    Tokens,
    OtherPair,
    Labels,
}

fn wiki_response(
    query: &HashMap<String, String>,
    reads: &AtomicU64,
) -> (StatusCode, Json<serde_json::Value>) {
    // The probe reports the first error, but must also observe the
    // simultaneous rejection from the token endpoint.
    match query.get("meta").map(String::as_str) {
        Some("userinfo") => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::Value::Null),
            );
        }
        Some("tokens") => return (StatusCode::FORBIDDEN, Json(serde_json::Value::Null)),
        _ => {}
    }
    let response = if query["action"] == "wbgetentities" {
        serde_json::json!({"error":{"code":"permissiondenied"}})
    } else if query["action"] == "parse" {
        serde_json::json!({"parse":{"text":"visible"}})
    } else if query["revids"] == "1" {
        let content = serde_json::json!({
            "id": "Q42", "claims": {"P31": [{"mainsnak": {"snaktype": "novalue"}}]}
        });
        serde_json::json!({
            "query":{"pages":[{"revisions":[{
                "revid":1,
                "slots":{"main":{"contentmodel":"wikibase-item","content":content.to_string()}}
            }]}]}
        })
    } else if query["revids"].contains("123457") {
        serde_json::json!({"error":{"code":"readapidenied"}})
    } else {
        reads.fetch_add(1, Ordering::SeqCst);
        mock_api_response(query)
    };
    (StatusCode::OK, Json(response))
}

fn backend(denial: Denial, reads: Arc<AtomicU64>) -> Router {
    use axum::extract::Query;
    let profile = move || async move {
        if matches!(denial, Denial::Profile) {
            return (StatusCode::UNAUTHORIZED, Json(serde_json::Value::Null));
        }
        let profile = serde_json::json!({
            "username": "Reviewer", "grants": ["basic", "editpage"]
        });
        (StatusCode::OK, Json(profile))
    };
    let api = move |Query(query): Query<HashMap<String, String>>| {
        let reads = reads.clone();
        async move { wiki_response(&query, &reads) }
    };
    Router::new()
        .route("/profile", get(profile))
        .route("/w/api.php", get(api))
}

async fn check_revocation(denial: Denial) {
    use crate::revision_artifacts::{
        fetch_rendered_hunk_preview_by_ids, fetch_revision_content_diff_by_ids,
        fetch_revision_diff_by_ids,
    };
    use crate::state::RevisionAccess;
    let reads = Arc::new(AtomicU64::new(0));
    let (base, _server) = spawn_test_server(backend(denial, reads.clone())).await;
    let mut state = test_state();
    let mut config = wiki_config_for_backend(&base);
    config.wiki_id = "frwiki".into();
    let mut other = config.clone();
    other.wiki_id = "enwiki".into();
    state.capability_targets = CapabilityProbeTargets {
        profile_url: format!("{base}/profile"),
        api_url: Some(config.api_url.to_string()),
    };
    let id = install_edit_session(&state).await;
    let session = session_snapshot_and_count(&state, Some(id), false)
        .await
        .0
        .unwrap();
    let access = |wiki: &str| RevisionAccess::resolve(&state, Some(&session), wiki).unwrap();
    let original = access(&config.wiki_id);
    let sibling = access(&other.wiki_id);
    let preview =
        fetch_rendered_hunk_preview_by_ids(&state, &original, &config, 123_456, 123_455, 0)
            .await
            .unwrap()
            .expect("warm the pair and hunk");
    let warm = fetch_revision_diff_by_ids(&state, &sibling, &other, 123_456, 123_455)
        .await
        .unwrap()
        .expect("warm the other wiki");
    assert_eq!(reads.load(Ordering::SeqCst), 2);

    match denial {
        Denial::Profile | Denial::Tokens => {
            let report =
                crate::capability_report_for_session(&state, &session, &config.wiki_id, true).await;
            assert!(report.error.is_some());
            assert!(!report.capabilities.editing.can_edit);
        }
        Denial::OtherPair => {
            let other_pair =
                fetch_revision_diff_by_ids(&state, &original, &config, 123_457, 123_456).await;
            assert!(other_pair.is_err());
        }
        Denial::Labels => {
            let entity = fetch_revision_content_diff_by_ids(&state, &original, &config, 1, 0).await;
            assert!(entity.is_err(), "permission errors must not return raw IDs");
        }
    }

    assert!(
        session
            .capability_cache
            .get(&config.wiki_id, state.clock.now_ms())
            .is_none()
    );
    assert!(original.check(&state).await.is_err());
    let retained = fetch_revision_diff_by_ids(&state, &sibling, &other, 123_456, 123_455)
        .await
        .unwrap()
        .expect("unrelated grant remains valid");
    assert!(Arc::ptr_eq(&warm, &retained));
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    // A fresh request must consult the provider again before showing this content.
    let renewed = access(&config.wiki_id);
    let replacement =
        fetch_rendered_hunk_preview_by_ids(&state, &renewed, &config, 123_456, 123_455, 0)
            .await
            .unwrap()
            .expect("re-read the authorized revision");
    assert!(!Arc::ptr_eq(&preview, &replacement));
    assert_eq!(reads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn forced_profile_denial_revokes_warm_content_for_only_one_wiki() {
    Box::pin(check_revocation(Denial::Profile)).await;
}

#[tokio::test]
async fn simultaneous_userinfo_failure_cannot_mask_forced_token_denial() {
    Box::pin(check_revocation(Denial::Tokens)).await;
}

#[tokio::test]
async fn api_denial_on_another_pair_invalidates_warm_pair_and_hunk() {
    Box::pin(check_revocation(Denial::OtherPair)).await;
}

#[tokio::test]
async fn label_permission_denial_revokes_access_instead_of_returning_cached_content() {
    Box::pin(check_revocation(Denial::Labels)).await;
}
