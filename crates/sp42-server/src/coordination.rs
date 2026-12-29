use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::body::Bytes;
use tokio::sync::{RwLock, broadcast};

use sp42_coordination::{
    CodecError, CoordinationMessage, CoordinationRoomSummary, CoordinationSnapshot,
    CoordinationState, CoordinationStateSummary, decode_message, encode_message,
};
use sp42_types::{Clock, SystemClock};

const ROOM_CAPACITY: usize = 128;
const PRESENCE_STALE_AFTER_MS: i64 = 60_000;
const ROOM_IDLE_EVICT_AFTER_MS: i64 = 5 * 60_000;

#[derive(Clone)]
pub struct CoordinationRegistry {
    rooms: Arc<RwLock<HashMap<String, CoordinationRoomState>>>,
    next_room_sweep_ms: Arc<AtomicI64>,
    clock: Arc<dyn Clock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinationEnvelope {
    pub sender_id: u64,
    pub payload: Bytes,
}

impl CoordinationEnvelope {
    /// Keep the reduced message and the bytes relayed to peers in sync.
    /// A failed authenticated rewrite must never fall back to the original bytes.
    fn decode_as(&mut self, actor: Option<&str>) -> Result<CoordinationMessage, CodecError> {
        let mut message = decode_message(&self.payload)?;
        if let Some(actor) = actor {
            match &mut message {
                CoordinationMessage::ActionBroadcast(action) => actor.clone_into(&mut action.actor),
                CoordinationMessage::EditClaim(claim) => actor.clone_into(&mut claim.actor),
                CoordinationMessage::PresenceHeartbeat(presence) => {
                    actor.clone_into(&mut presence.actor);
                }
                CoordinationMessage::RaceResolution(resolution) => {
                    actor.clone_into(&mut resolution.winning_actor);
                }
                CoordinationMessage::ScoreDelta(_)
                | CoordinationMessage::FlaggedEdit(_)
                | CoordinationMessage::ReviewSignal(_) => {}
            }
            self.payload = encode_message(&message)?.into();
        }
        Ok(message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CoordinationRoomMetrics {
    pub last_activity_ms: Option<i64>,
    pub published_messages: u64,
    pub accepted_messages: u64,
    pub invalid_messages: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CoordinationRoomInspection {
    pub room: CoordinationRoomSummary,
    pub state: Option<CoordinationStateSummary>,
    pub metrics: CoordinationRoomMetrics,
}

#[derive(Debug, Clone)]
struct CoordinationRoomState {
    sender: broadcast::Sender<CoordinationEnvelope>,
    state: CoordinationState,
    presence_last_seen_ms: HashMap<String, i64>,
    next_presence_expiry_ms: i64,
    published_messages: u64,
    accepted_messages: u64,
    invalid_messages: u64,
    last_activity_ms: Arc<AtomicI64>,
}

// A receiver is the registration. Dropping it updates the sender's live
// count synchronously, including on cancellation while the room map is locked.
#[must_use]
pub(crate) struct RoomClient {
    receiver: broadcast::Receiver<CoordinationEnvelope>,
    last_activity_ms: Arc<AtomicI64>,
    clock: Arc<dyn Clock>,
}

impl RoomClient {
    pub(crate) async fn recv(
        &mut self,
    ) -> Result<CoordinationEnvelope, broadcast::error::RecvError> {
        self.receiver.recv().await
    }
}

impl Drop for RoomClient {
    fn drop(&mut self) {
        // Start the idle period when the connection ends, before releasing
        // the receiver. A concurrent publication may have a later timestamp.
        self.last_activity_ms
            .fetch_max(self.clock.now_ms(), Ordering::Relaxed);
    }
}

impl CoordinationRegistry {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            rooms: Arc::new(RwLock::new(HashMap::new())),
            next_room_sweep_ms: Arc::new(AtomicI64::new(i64::MIN)),
            clock,
        }
    }

    fn current_time_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Keyed operations must reject a stale room even between global sweeps.
    /// Full snapshots already visit every room and always expire all entries.
    fn prune_rooms(
        &self,
        rooms: &mut HashMap<String, CoordinationRoomState>,
        now: i64,
        selected: Option<&str>,
    ) {
        if let Some(id) = selected
            && now < self.next_room_sweep_ms.load(Ordering::Relaxed)
        {
            if rooms.get(id).is_some_and(|room| room_is_stale(room, now)) {
                rooms.remove(id);
            }
            return;
        }
        rooms.retain(|_, room| !room_is_stale(room, now));
        self.next_room_sweep_ms.store(
            now.saturating_add(PRESENCE_STALE_AFTER_MS),
            Ordering::Relaxed,
        );
    }

    pub async fn publish(&self, wiki_id: &str, envelope: CoordinationEnvelope) -> usize {
        self.publish_as(wiki_id, envelope, None).await
    }

    pub(crate) async fn publish_as(
        &self,
        wiki_id: &str,
        mut envelope: CoordinationEnvelope,
        actor: Option<&str>,
    ) -> usize {
        let decoded = envelope.decode_as(actor);
        if decoded.is_err() && actor.is_some() {
            tracing::warn!("failed to decode or rewrite authenticated coordination payload");
        }
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, Some(wiki_id));
        let room = rooms
            .entry(wiki_id.to_string())
            .or_insert_with(|| new_room_state(wiki_id, current_time_ms));
        let accepted = decoded.is_ok_and(|message| apply_to_room(room, message, current_time_ms));
        // Published counts all attempts, including malformed frames (SP42#146).
        room.published_messages = room.published_messages.saturating_add(1);
        room.last_activity_ms
            .fetch_max(current_time_ms, Ordering::Relaxed);
        if !accepted {
            room.invalid_messages = room.invalid_messages.saturating_add(1);
            return 0;
        }
        room.accepted_messages = room.accepted_messages.saturating_add(1);
        prune_stale_presence(room, current_time_ms);
        room.sender.send(envelope).unwrap_or(0)
    }

    pub(crate) async fn connect_client(&self, wiki_id: &str) -> RoomClient {
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, Some(wiki_id));
        let room = rooms
            .entry(wiki_id.to_string())
            .or_insert_with(|| new_room_state(wiki_id, current_time_ms));
        room.last_activity_ms
            .fetch_max(current_time_ms, Ordering::Relaxed);
        prune_stale_presence(room, current_time_ms);
        RoomClient {
            receiver: room.sender.subscribe(),
            last_activity_ms: room.last_activity_ms.clone(),
            clock: self.clock.clone(),
        }
    }

    pub async fn snapshot(&self) -> CoordinationSnapshot {
        self.snapshot_with_room(None).await.0
    }

    pub(crate) async fn snapshot_with_room(
        &self,
        selected: Option<&str>,
    ) -> (CoordinationSnapshot, Option<CoordinationStateSummary>) {
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, None);
        for room in rooms.values_mut() {
            prune_stale_presence(room, current_time_ms);
        }
        let mut selected_state = None;
        let mut summaries = Vec::with_capacity(rooms.len());
        for (wiki_id, room) in rooms.iter() {
            summaries.push(room_summary(wiki_id, room));
            if selected == Some(wiki_id.as_str()) {
                selected_state = Some(room.state.summary());
            }
        }
        drop(rooms);
        summaries.sort_by(|left, right| left.wiki_id.cmp(&right.wiki_id));

        (CoordinationSnapshot { rooms: summaries }, selected_state)
    }

    pub async fn room_state_summary(&self, wiki_id: &str) -> Option<CoordinationStateSummary> {
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, Some(wiki_id));
        if let Some(room) = rooms.get_mut(wiki_id) {
            prune_stale_presence(room, current_time_ms);
        }
        rooms.get(wiki_id).map(|room| room.state.summary())
    }

    pub async fn room_inspection(&self, wiki_id: &str) -> Option<CoordinationRoomInspection> {
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, Some(wiki_id));
        if let Some(room) = rooms.get_mut(wiki_id) {
            prune_stale_presence(room, current_time_ms);
        }
        rooms.get(wiki_id).map(|room| inspect_room(wiki_id, room))
    }

    pub async fn room_inspections(&self) -> Vec<CoordinationRoomInspection> {
        let mut rooms = self.rooms.write().await;
        let current_time_ms = self.current_time_ms();
        self.prune_rooms(&mut rooms, current_time_ms, None);
        for room in rooms.values_mut() {
            prune_stale_presence(room, current_time_ms);
        }
        let mut inspections = rooms
            .iter()
            .map(|(wiki_id, room)| inspect_room(wiki_id, room))
            .collect::<Vec<_>>();
        drop(rooms);
        inspections.sort_by(|left, right| left.room.wiki_id.cmp(&right.room.wiki_id));
        inspections
    }

    #[cfg(test)]
    pub async fn room_count(&self) -> usize {
        self.rooms.read().await.len()
    }

    #[cfg(test)]
    pub async fn set_presence_last_seen_for_test(
        &self,
        wiki_id: &str,
        actor: &str,
        last_seen_ms: i64,
    ) {
        let mut rooms = self.rooms.write().await;
        if let Some(room) = rooms.get_mut(wiki_id) {
            record_presence(room, actor.to_string(), last_seen_ms);
        }
    }
}

impl Default for CoordinationRegistry {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock))
    }
}

fn new_room_state(wiki_id: &str, now_ms: i64) -> CoordinationRoomState {
    let (sender, _) = broadcast::channel(ROOM_CAPACITY);
    CoordinationRoomState {
        sender,
        state: CoordinationState::new(wiki_id),
        presence_last_seen_ms: HashMap::new(),
        next_presence_expiry_ms: i64::MAX,
        published_messages: 0,
        accepted_messages: 0,
        invalid_messages: 0,
        last_activity_ms: Arc::new(AtomicI64::new(now_ms)),
    }
}

fn inspect_room(wiki_id: &str, room: &CoordinationRoomState) -> CoordinationRoomInspection {
    let state = room.state.summary();
    CoordinationRoomInspection {
        room: room_summary(wiki_id, room),
        state: Some(state),
        metrics: CoordinationRoomMetrics {
            last_activity_ms: Some(room.last_activity_ms.load(Ordering::Relaxed)),
            published_messages: room.published_messages,
            accepted_messages: room.accepted_messages,
            invalid_messages: room.invalid_messages,
        },
    }
}

fn room_summary(wiki_id: &str, room: &CoordinationRoomState) -> CoordinationRoomSummary {
    CoordinationRoomSummary {
        wiki_id: wiki_id.to_string(),
        connected_clients: u32::try_from(room.sender.receiver_count()).unwrap_or(u32::MAX),
        published_messages: room.published_messages,
        claim_count: room.state.claim_count(),
        presence_count: room.state.presence_count(),
        flagged_edit_count: room.state.flagged_edit_count(),
        score_delta_count: room.state.score_delta_count(),
        race_resolution_count: room.state.race_resolution_count(),
        recent_action_count: room.state.recent_action_count(),
    }
}

fn apply_to_room(
    room: &mut CoordinationRoomState,
    message: CoordinationMessage,
    current_time_ms: i64,
) -> bool {
    let presence = match &message {
        CoordinationMessage::ReviewSignal(hint) if hint.session.wiki_id != hint.wiki_id => {
            return false;
        }
        CoordinationMessage::PresenceHeartbeat(heartbeat) => {
            Some((heartbeat.actor.clone(), heartbeat.active_edit_count))
        }
        _ => None,
    };
    // The reducer checks the outer wiki ID for every message, including stateless review hints.
    if !room.state.apply(message) {
        return false;
    }
    if let Some((actor, count)) = presence {
        if count == 0 {
            room.presence_last_seen_ms.remove(&actor);
        } else {
            record_presence(room, actor, current_time_ms);
        }
    }
    true
}

fn record_presence(room: &mut CoordinationRoomState, actor: String, now: i64) {
    room.presence_last_seen_ms.insert(actor, now);
    room.next_presence_expiry_ms = room
        .next_presence_expiry_ms
        .min(now.saturating_add(PRESENCE_STALE_AFTER_MS));
}

fn prune_stale_presence(room: &mut CoordinationRoomState, now: i64) {
    if now < room.next_presence_expiry_ms {
        return;
    }
    let mut next = i64::MAX;
    room.presence_last_seen_ms.retain(|actor, last| {
        if now.saturating_sub(*last) >= PRESENCE_STALE_AFTER_MS {
            room.state.remove_presence(actor);
            false
        } else {
            next = next.min(last.saturating_add(PRESENCE_STALE_AFTER_MS));
            true
        }
    });
    room.next_presence_expiry_ms = next;
}

fn room_is_stale(room: &CoordinationRoomState, current_time_ms: i64) -> bool {
    if room.sender.receiver_count() != 0 {
        return false;
    }

    // Empty rooms are removed on the very next access. Keep rooms with
    // history available for inspection throughout the idle period.
    room.published_messages == 0
        || current_time_ms.saturating_sub(room.last_activity_ms.load(Ordering::Relaxed))
            >= ROOM_IDLE_EVICT_AFTER_MS
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use sp42_coordination::{CoordinationMessage, EditClaim, encode_message};
    use sp42_types::Clock;

    use super::{CoordinationEnvelope, CoordinationRegistry, ROOM_IDLE_EVICT_AFTER_MS};

    #[derive(Debug)]
    struct TestClock {
        now_ms: AtomicI64,
    }

    impl TestClock {
        fn new(now_ms: i64) -> Self {
            Self {
                now_ms: AtomicI64::new(now_ms),
            }
        }

        fn set_now_ms(&self, now_ms: i64) {
            self.now_ms.store(now_ms, Ordering::Relaxed);
        }
    }

    impl Clock for TestClock {
        fn now_ms(&self) -> i64 {
            self.now_ms.load(Ordering::Relaxed)
        }
    }

    #[tokio::test]
    async fn publishes_to_all_subscribers_in_room() {
        let registry = CoordinationRegistry::default();
        let mut receiver = registry.connect_client("frwiki").await;
        let mut second = registry.connect_client("frwiki").await;

        // Relay same-room anonymous payloads verbatim.
        let payload = encode_message(&CoordinationMessage::EditClaim(EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 4242,
            actor: "Alice".to_string(),
        }))
        .expect("message should encode");
        let delivered = registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 7,
                    payload: payload.clone().into(),
                },
            )
            .await;
        let envelope = receiver.recv().await.expect("message should be delivered");

        assert_eq!(delivered, 2);
        let other = second.recv().await.expect("second subscriber");
        assert_eq!(envelope.payload.as_ptr(), other.payload.as_ptr());
        assert_eq!(envelope.sender_id, 7);
        assert_eq!(envelope.payload, payload);
    }

    #[tokio::test]
    async fn drops_undecodable_payload_without_relaying() {
        // Fail-closed (SP42#146): an undecodable payload is counted but never fanned
        // out, so it cannot bypass the authenticated actor-rewrite.
        let registry = CoordinationRegistry::default();
        let mut receiver = registry.connect_client("frwiki").await;

        let delivered = registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 3,
                    payload: axum::body::Bytes::from_static(b"not-msgpack"),
                },
            )
            .await;

        assert_eq!(delivered, 0, "undecodable payload must not be relayed");
        assert!(
            matches!(
                receiver.receiver.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ),
            "subscriber must receive nothing"
        );

        let inspection = registry
            .room_inspection("frwiki")
            .await
            .expect("inspection should exist");
        assert_eq!(inspection.metrics.invalid_messages, 1);
        assert_eq!(inspection.metrics.accepted_messages, 0);
    }

    #[tokio::test]
    async fn rejects_mismatched_room_and_nested_review_without_relay_or_presence() {
        let registry = CoordinationRegistry::default();
        let mut receiver = registry.connect_client("frwiki").await;
        let heartbeat =
            CoordinationMessage::PresenceHeartbeat(sp42_coordination::PresenceHeartbeat {
                wiki_id: "enwiki".into(),
                actor: "spoof".into(),
                active_edit_count: 1,
            });
        let review = CoordinationMessage::ReviewSignal(sp42_coordination::ReviewSignal {
            wiki_id: "frwiki".into(),
            session: sp42_core::ReviewSession::open("enwiki", "Example", 42, 1000).snapshot(),
        });
        for message in [heartbeat, review] {
            let envelope = CoordinationEnvelope {
                sender_id: 7,
                payload: encode_message(&message)
                    .expect("message should encode")
                    .into(),
            };
            assert_eq!(
                registry.publish_as("frwiki", envelope, Some("Alice")).await,
                0
            );
        }
        assert!(matches!(
            receiver.receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        let inspection = registry.room_inspection("frwiki").await.expect("room");
        assert_eq!(inspection.metrics.published_messages, 2);
        assert_eq!(inspection.metrics.invalid_messages, 2);
        assert_eq!(inspection.metrics.accepted_messages, 0);
        assert_eq!(inspection.room.presence_count, 0);
        assert!(
            registry.rooms.read().await["frwiki"]
                .presence_last_seen_ms
                .is_empty()
        );
    }

    #[tokio::test]
    async fn isolates_rooms() {
        let registry = CoordinationRegistry::default();
        let _fr = registry.connect_client("frwiki").await;
        let _en = registry.connect_client("enwiki").await;

        assert_eq!(registry.room_count().await, 2);
    }

    #[tokio::test]
    async fn reports_room_snapshot() {
        let registry = CoordinationRegistry::default();
        let _client = registry.connect_client("frwiki").await;
        registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 9,
                    payload: vec![7, 8].into(),
                },
            )
            .await;

        let snapshot = registry.snapshot().await;

        assert_eq!(snapshot.rooms.len(), 1);
        assert_eq!(snapshot.rooms[0].wiki_id, "frwiki");
        assert_eq!(snapshot.rooms[0].connected_clients, 1);
        assert_eq!(snapshot.rooms[0].published_messages, 1);
    }

    #[tokio::test]
    async fn tracks_decoded_room_state() {
        let registry = CoordinationRegistry::default();
        let payload = encode_message(&CoordinationMessage::EditClaim(EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 123_456,
            actor: "Alice".to_string(),
        }))
        .expect("message should encode");

        registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 1,
                    payload: payload.into(),
                },
            )
            .await;

        let summary = registry
            .room_state_summary("frwiki")
            .await
            .expect("room summary should exist");

        assert_eq!(summary.claims.len(), 1);
        assert_eq!(summary.claims[0].actor, "Alice");

        let _other = registry.connect_client("dewiki").await;
        let (snapshot, selected) = registry.snapshot_with_room(Some("dewiki")).await;
        assert_eq!(snapshot.rooms.len(), 2);
        assert_eq!(snapshot.rooms[0].wiki_id, "dewiki");
        assert_eq!(snapshot.rooms[0].claim_count, 0);
        assert_eq!(snapshot.rooms[1].claim_count, summary.claims.len());
        let selected = selected.expect("selected room details");
        assert_eq!(selected.wiki_id, "dewiki");
        assert!(selected.claims.is_empty());
        assert_eq!(snapshot, registry.snapshot().await);
    }

    #[tokio::test]
    async fn records_invalid_payloads_and_last_activity() {
        let registry = CoordinationRegistry::default();
        let _client = registry.connect_client("frwiki").await;
        registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 1,
                    payload: axum::body::Bytes::from_static(b"not-msgpack"),
                },
            )
            .await;

        let inspection = registry
            .room_inspection("frwiki")
            .await
            .expect("inspection should exist");

        assert_eq!(inspection.room.connected_clients, 1);
        assert_eq!(inspection.metrics.published_messages, 1);
        assert_eq!(inspection.metrics.accepted_messages, 0);
        assert_eq!(inspection.metrics.invalid_messages, 1);
        assert!(inspection.metrics.last_activity_ms.is_some());
    }

    #[tokio::test]
    async fn prunes_empty_rooms_after_disconnect() {
        let registry = CoordinationRegistry::default();
        drop(registry.connect_client("frwiki").await);
        assert!(registry.snapshot().await.rooms.is_empty());

        assert_eq!(registry.room_count().await, 0);
    }

    #[tokio::test]
    async fn cancellation_releases_only_its_registration_even_under_contention() {
        let registry = CoordinationRegistry::default();
        let other = registry.connect_client("frwiki").await;
        let mut client = registry.connect_client("frwiki").await;
        let rooms = registry.rooms.write().await;
        let task = tokio::spawn(async move { client.recv().await });
        task.abort();
        assert!(task.await.expect_err("aborted").is_cancelled());
        assert_eq!(rooms["frwiki"].sender.receiver_count(), 1);
        drop(rooms);
        assert_eq!(registry.snapshot().await.rooms[0].connected_clients, 1);
        drop(other);
        assert!(registry.snapshot().await.rooms.is_empty());
    }

    #[tokio::test]
    async fn renewed_presence_survives_the_original_deadline_only() {
        let clock = Arc::new(TestClock::new(0));
        let registry = CoordinationRegistry::new(clock.clone());
        let heartbeat = CoordinationEnvelope {
            sender_id: 1,
            payload: encode_message(&CoordinationMessage::PresenceHeartbeat(
                sp42_coordination::PresenceHeartbeat {
                    wiki_id: "frwiki".into(),
                    actor: "Alice".into(),
                    active_edit_count: 1,
                },
            ))
            .unwrap()
            .into(),
        };
        registry.publish("frwiki", heartbeat.clone()).await;
        clock.set_now_ms(1000);
        registry.publish("frwiki", heartbeat).await;
        clock.set_now_ms(super::PRESENCE_STALE_AFTER_MS);
        assert_eq!(registry.snapshot().await.rooms[0].presence_count, 1);
        clock.set_now_ms(super::PRESENCE_STALE_AFTER_MS + 1000);
        assert_eq!(registry.snapshot().await.rooms[0].presence_count, 0);
    }

    #[tokio::test]
    async fn evicts_idle_rooms_with_no_connected_clients() {
        let clock = Arc::new(TestClock::new(10_000));
        let registry = CoordinationRegistry::new(clock.clone());
        let payload = encode_message(&CoordinationMessage::EditClaim(EditClaim {
            wiki_id: "frwiki".to_string(),
            rev_id: 7,
            actor: "Alice".to_string(),
        }))
        .expect("message should encode");

        let client = registry.connect_client("frwiki").await;
        registry
            .publish(
                "frwiki",
                CoordinationEnvelope {
                    sender_id: 1,
                    payload: payload.into(),
                },
            )
            .await;
        let disconnected_at = 10_000 + ROOM_IDLE_EVICT_AFTER_MS + 1;
        clock.set_now_ms(disconnected_at);
        drop(client);
        assert_eq!(registry.snapshot().await.rooms[0].connected_clients, 0);
        clock.set_now_ms(disconnected_at + ROOM_IDLE_EVICT_AFTER_MS - 1);
        assert!(registry.room_inspection("frwiki").await.is_some());
        // The global sweep just ran. The keyed read still expires the room.
        clock.set_now_ms(disconnected_at + ROOM_IDLE_EVICT_AFTER_MS);
        assert!(registry.room_inspection("frwiki").await.is_none());

        let snapshot = registry.snapshot().await;

        assert!(snapshot.rooms.is_empty());
        assert_eq!(registry.room_count().await, 0);
    }
}
