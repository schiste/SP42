use super::StreamRuntime;
use crate::test_fixtures::fixture_wiki_config;
use async_trait::async_trait;
use futures::{FutureExt, executor::block_on};
use sp42_types::{MemoryStorage, ReplayEventSource, ServerSentEvent, Storage, StorageError};
use std::sync::atomic::{AtomicUsize, Ordering};

const SAMPLE: &str = include_str!("../../../../fixtures/frwiki_recentchange_edit.json");

fn event(id: &str, data: &str) -> ServerSentEvent {
    ServerSentEvent {
        event_type: Some("message".to_owned()),
        id: Some(id.to_owned()),
        data: data.to_owned(),
        retry_ms: None,
    }
}

fn runtime(
    events: impl IntoIterator<Item = ServerSentEvent>,
) -> StreamRuntime<ReplayEventSource, MemoryStorage> {
    StreamRuntime::from_config(
        &fixture_wiki_config(),
        ReplayEventSource::new(events),
        MemoryStorage::default(),
    )
}

#[test]
fn malformed_drain_preserves_the_prefix_for_smaller_reads() {
    let filtered = SAMPLE.replace("frwiki", "enwiki");
    let mut stream = runtime([
        event("before", SAMPLE),
        event("filter", &filtered),
        event("first", SAMPLE),
        event("second", &SAMPLE.replace("123456", "123457")),
        event("bad", "{"),
        event("third", &SAMPLE.replace("123456", "123458")),
    ]);
    block_on(stream.next_actionable_event()).expect("first checkpoint");
    let status = stream.status();
    assert!(block_on(stream.drain_actionable_events(3)).is_err());
    assert_eq!(stream.status(), status);
    assert_eq!(
        block_on(stream.load_checkpoint()).expect("read").as_deref(),
        Some("before")
    );
    assert!(
        block_on(stream.drain_actionable_events(0))
            .expect("zero")
            .is_empty()
    );
    assert_eq!(stream.status(), status);
    let first = block_on(stream.next_actionable_event())
        .expect("retry")
        .expect("first");
    assert_eq!(first.rev_id, 123_456);
    assert_eq!(stream.last_event_id(), Some("first"));
    assert_eq!(stream.status().filtered_events, 1);
    let rest = block_on(stream.drain_actionable_events(3)).expect("retry");
    assert_eq!(
        rest.iter().map(|edit| edit.rev_id).collect::<Vec<_>>(),
        [123_457, 123_458]
    );
    assert_eq!(stream.status().delivered_events, 4);
    assert_eq!(stream.last_event_id(), Some("third"));
}

#[test]
fn replayed_filters_cannot_rewind_an_already_delivered_edit_at_eof() {
    let filtered = SAMPLE.replace("frwiki", "enwiki");
    for split in [true, false] {
        let mut stream = runtime([
            event("f1", &filtered),
            event("f2", &filtered),
            event("a", SAMPLE),
            event("bad", "{"),
            event("f1", &filtered),
            event("f2", &filtered),
            event("a", SAMPLE),
        ]);
        assert!(block_on(stream.drain_actionable_events(2)).is_err());
        block_on(stream.reconnect_from_checkpoint()).expect("reconnect");
        if split {
            assert!(
                block_on(stream.next_actionable_event())
                    .expect("retry")
                    .is_some()
            );
        }
        let rest = block_on(stream.drain_actionable_events(2)).expect("to eof");
        assert_eq!(rest.len(), usize::from(!split));
        assert_eq!(stream.status().filtered_events, 2);
        assert_eq!(stream.status().delivered_events, 1);
        assert_eq!(stream.last_event_id(), Some("a"));
        assert_eq!(
            block_on(stream.load_checkpoint()).expect("read").as_deref(),
            Some("a")
        );
    }
}

#[test]
fn explicit_reconnect_accepts_replay_or_continuation() {
    for rewind in [false, true] {
        let mut events = vec![
            event("before", SAMPLE),
            event("a", SAMPLE),
            event("bad", "{"),
        ];
        if rewind {
            events.push(event("a", SAMPLE));
        }
        events.push(event("b", &SAMPLE.replace("123456", "123457")));
        let mut stream = runtime(events);
        block_on(stream.next_actionable_event()).expect("initial");
        assert!(block_on(stream.drain_actionable_events(2)).is_err());
        block_on(stream.reconnect_from_checkpoint()).expect("reconnect");
        assert_eq!(stream.event_source.last_reconnect_id(), Some("before"));
        let first = block_on(stream.next_actionable_event())
            .expect("retry")
            .expect("a");
        assert_eq!(first.rev_id, 123_456);
        let rest = block_on(stream.drain_actionable_events(5)).expect("rest");
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].rev_id, 123_457);
        assert_eq!(stream.last_event_id(), Some("b"));
        assert_eq!(stream.status().delivered_events, 3);
    }
}

#[derive(Default)]
struct Checkpoint {
    attempts: AtomicUsize,
    inner: MemoryStorage,
}

#[async_trait]
impl Storage for Checkpoint {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.get(key).await
    }

    async fn set(&self, key: String, value: Vec<u8>) -> Result<(), StorageError> {
        match self.attempts.fetch_add(1, Ordering::SeqCst) {
            0 => futures::future::pending().await,
            1 => Err(StorageError::Operation {
                message: "offline".into(),
            }),
            _ => self.inner.set(key, value).await,
        }
    }

    async fn remove(&self, key: &str) -> Result<(), StorageError> {
        self.inner.remove(key).await
    }
}

#[test]
fn cancellation_and_failed_checkpoint_keep_the_batch_until_a_single_successful_write() {
    let source = ReplayEventSource::new([event("a", SAMPLE), event("b", SAMPLE)]);
    let mut stream =
        StreamRuntime::from_config(&fixture_wiki_config(), source, Checkpoint::default());
    let before = stream.status();
    assert!(stream.drain_actionable_events(2).now_or_never().is_none());
    assert_eq!(stream.status(), before);
    assert!(block_on(stream.drain_actionable_events(2)).is_err());
    assert_eq!(stream.status(), before);
    assert_eq!(block_on(stream.load_checkpoint()).expect("read"), None);
    let events = block_on(stream.drain_actionable_events(2)).expect("persist");
    assert_eq!(events.len(), 2);
    assert_eq!(stream.storage.attempts.load(Ordering::SeqCst), 3);
    assert_eq!(stream.last_event_id(), Some("b"));
    assert_eq!(stream.status().delivered_events, 2);
}
