#![forbid(unsafe_code)]

//! Live patrol ingestion, backlog polling, queue filtering, and operator contracts.
//!
//! Shell crates own HTTP routing, browser rendering, and runtime orchestration.
//! This crate owns deterministic live-domain behavior shared across those shells.

pub mod backlog_runtime;
pub mod live_operator;
pub mod recent_changes;
pub mod stream_ingestor;
pub mod stream_runtime;
mod timestamp;

pub use backlog_runtime::{BacklogRuntime, BacklogRuntimeConfig, BacklogRuntimeStatus};
pub use live_operator::{
    DEFAULT_LIVE_OPERATOR_LIMIT, LiveIngestionSupervisorStatus, LiveOperatorActionPreflight,
    LiveOperatorActionRecommendation, LiveOperatorBackendStatus, LiveOperatorHeuristicProvenance,
    LiveOperatorPhaseTiming, LiveOperatorPublicDocuments, LiveOperatorQuery,
    LiveOperatorRetryClass, LiveOperatorTelemetry, MAX_LIVE_OPERATOR_LIMIT,
    build_live_operator_action_preflight, classify_retry, filter_live_operator_queue,
    live_operator_query_matches,
};
pub use recent_changes::{
    RecentChangesBatch, RecentChangesQuery, build_recent_changes_request, execute_recent_changes,
    parse_recent_changes_response,
};
pub use stream_ingestor::StreamIngestor;
pub use stream_runtime::{StreamRuntime, StreamRuntimeStatus};

// A missing previous length denotes a new page. The streaming adapter
// separately handles an omitted length observation.
fn compute_byte_delta(new_length: i32, old_length: Option<i32>) -> i32 {
    new_length.saturating_sub(old_length.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn deltas_preserve_direction_and_saturate_at_both_limits() {
        use super::compute_byte_delta;
        assert_eq!(compute_byte_delta(60, None), 60);
        assert_eq!(compute_byte_delta(20, Some(40)), -20);
        assert_eq!(compute_byte_delta(i32::MAX, Some(-1)), i32::MAX);
        assert_eq!(compute_byte_delta(i32::MIN, Some(1)), i32::MIN);
    }
}

#[cfg(test)]
pub(crate) mod test_fixtures {
    use sp42_platform::WikiConfig;

    pub(crate) fn fixture_wiki_config() -> WikiConfig {
        sp42_wiki::test_fixtures::frwiki_config()
    }
}
