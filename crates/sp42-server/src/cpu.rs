//! Bound CPU work across requests without blocking Tokio's I/O workers.
use std::sync::{Arc, LazyLock};

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use tokio::sync::Semaphore;

static WORKERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    let count = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    Arc::new(Semaphore::new(count.min(4)))
});

pub(crate) async fn run<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, &'static str> {
    run_with(Arc::clone(&WORKERS), work).await
}

async fn run_with<T: Send + 'static>(
    permits: Arc<Semaphore>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, &'static str> {
    let permit = permits
        .acquire_owned()
        .await
        .map_err(|_| "worker pool closed")?;
    tokio::task::spawn_blocking(move || {
        // A cancelled request cannot cancel an already running blocking task.
        let _permit = permit;
        work()
    })
    .await
    .map_err(|error| {
        tracing::error!(panicked = error.is_panic(), "CPU worker failed");
        "document processing failed"
    })
}

pub(crate) fn internal_error(message: &'static str) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error":message})),
    )
}

/// Let Axum encode inside the worker, preserving the route's JSON response.
pub(crate) async fn json<T: Serialize>(
    build: impl FnOnce() -> T + Send + 'static,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    run(move || Json(build()).into_response())
        .await
        .map_err(internal_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn cancellation_keeps_slot_until_worker_finishes_and_executor_stays_responsive() {
        let permits = Arc::new(Semaphore::new(1));
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, waiting) = std::sync::mpsc::channel();
        let task = tokio::spawn(run_with(permits.clone(), move || {
            started.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        ready.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let next = run_with(permits.clone(), || 42);
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        let independent = json(|| "ready").await.unwrap();
        assert_eq!(independent.status(), StatusCode::OK);
        assert_eq!(permits.available_permits(), 0);
        release.send(()).unwrap();
        assert_eq!(next.await.unwrap(), 42);
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test]
    async fn worker_json_matches_axum_including_nulls_and_escaped_text() {
        for value in [None, Some("é\n\"<&".repeat(75_000))] {
            let expected = Json(&value).into_response();
            let response = json(move || value).await.unwrap();
            assert_eq!(response.status(), expected.status());
            assert_eq!(response.headers(), expected.headers());
            let bytes = |response: Response| axum::body::to_bytes(response.into_body(), 1_000_000);
            assert_eq!(
                bytes(response).await.unwrap(),
                bytes(expected).await.unwrap()
            );
        }
    }
}
