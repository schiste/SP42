use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures::{Sink, SinkExt, Stream, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};
use tracing::warn;

use crate::coordination::{CoordinationEnvelope, CoordinationRegistry, RoomClient};
use crate::shutdown::Listener;
use crate::state::AppState;

pub(crate) async fn handle(
    socket: WebSocket,
    wiki_id: String,
    actor: Option<String>,
    state: AppState,
    stop: Listener,
) {
    let (sender, receiver) = socket.split();
    let peer = Peer {
        client_id: state.next_client_id.fetch_add(1, Ordering::Relaxed),
        wiki_id: &wiki_id,
        actor: actor.as_deref(),
        registry: &state.coordination,
        ping_interval: Duration::from_secs(30),
        read_timeout: Duration::from_secs(90),
        write_timeout: Duration::from_secs(5),
    };
    peer.run(sender, receiver, stop).await;
}

struct Peer<'a> {
    client_id: u64,
    wiki_id: &'a str,
    actor: Option<&'a str>,
    registry: &'a CoordinationRegistry,
    ping_interval: Duration,
    read_timeout: Duration,
    write_timeout: Duration,
}

impl Peer<'_> {
    async fn run(
        &self,
        mut sender: impl Sink<Message> + Unpin,
        receiver: impl Stream<Item = Result<Message, axum::Error>> + Unpin,
        mut stop: Listener,
    ) {
        let mut client = tokio::select! {
            biased;
            () = stop.wait() => return,
            client = self.registry.connect_client(self.wiki_id) => client,
        };

        // End both halves together, even when a blocked writer's peer keeps
        // sending. A shutdown close frame has the same bound as other sends.
        tokio::select! {
            biased;
            () = stop.wait() => (),
            () = self.send_frames(&mut sender, &mut client) => return,
            () = self.receive_frames(receiver) => return,
        }
        self.send(&mut sender, Message::Close(None)).await;
    }

    async fn send(&self, sender: &mut (impl Sink<Message> + Unpin), message: Message) -> bool {
        match timeout(self.write_timeout, sender.send(message)).await {
            Ok(Ok(())) => return true,
            Ok(Err(_)) => warn!(
                wiki_id = self.wiki_id,
                client_id = self.client_id,
                "coordination socket send failed"
            ),
            Err(_) => warn!(
                wiki_id = self.wiki_id,
                client_id = self.client_id,
                "coordination socket send timed out"
            ),
        }
        false
    }

    async fn send_frames(
        &self,
        sender: &mut (impl Sink<Message> + Unpin),
        client: &mut RoomClient,
    ) {
        // Protocol pings let an idle browser remain connected without any
        // application messages. Never burst delayed pings after a slow write.
        let mut ping = interval_at(Instant::now() + self.ping_interval, self.ping_interval);
        ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let frame = tokio::select! {
                _ = ping.tick() => Message::Ping(axum::body::Bytes::new()),
                result = client.recv() => match result {
                    Ok(envelope) if envelope.sender_id == self.client_id => continue,
                    Ok(envelope) => Message::Binary(envelope.payload.into()),
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(wiki_id = self.wiki_id, client_id = self.client_id, skipped, "coordination subscriber lagged; resyncing to live");
                        continue;
                    }
                    Err(RecvError::Closed) => return,
                }
            };
            // serial-io: One socket writer preserves frame order and backpressure.
            if !self.send(sender, frame).await {
                return;
            }
        }
    }

    async fn receive_frames(
        &self,
        mut receiver: impl Stream<Item = Result<Message, axum::Error>> + Unpin,
    ) {
        loop {
            let payload = match timeout(self.read_timeout, receiver.next()).await {
                Ok(Some(Ok(Message::Binary(bytes)))) => bytes.to_vec(),
                Ok(Some(Ok(Message::Text(text)))) => text.as_str().as_bytes().to_vec(),
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                Ok(Some(Ok(Message::Close(_))) | None) => return,
                Ok(Some(Err(_))) => {
                    warn!(
                        wiki_id = self.wiki_id,
                        client_id = self.client_id,
                        "coordination socket read failed"
                    );
                    return;
                }
                Err(_) => {
                    warn!(
                        wiki_id = self.wiki_id,
                        client_id = self.client_id,
                        "coordination socket unresponsive"
                    );
                    return;
                }
            };
            self.registry
                .publish_as(
                    self.wiki_id,
                    CoordinationEnvelope {
                        sender_id: self.client_id,
                        payload,
                    },
                    self.actor,
                )
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shutdown::Shutdown;
    use futures::{sink, stream};

    fn peer(registry: &CoordinationRegistry) -> Peer<'_> {
        Peer {
            client_id: 1,
            wiki_id: "frwiki",
            actor: None,
            registry,
            ping_interval: Duration::from_millis(5),
            read_timeout: Duration::from_millis(60),
            write_timeout: Duration::from_millis(20),
        }
    }

    #[tokio::test]
    async fn silent_socket_expires_despite_outbound_pings() {
        let registry = CoordinationRegistry::default();
        let shutdown = Shutdown::default();
        let peer = peer(&registry);
        let (sender, mut sent) = futures::channel::mpsc::unbounded();
        timeout(
            Duration::from_secs(2),
            peer.run(sender, stream::pending(), shutdown.listen()),
        )
        .await
        .expect("silent peer expired");
        assert!(matches!(sent.next().await, Some(Message::Ping(_))));
        assert!(registry.snapshot().await.rooms.is_empty());
    }

    #[tokio::test]
    async fn blocked_socket_send_expires_before_read_deadline() {
        let registry = CoordinationRegistry::default();
        let shutdown = Shutdown::default();
        let mut peer = peer(&registry);
        peer.read_timeout = Duration::from_secs(30);
        let sender = sink::unfold((), |(), _| std::future::pending::<Result<(), ()>>());
        tokio::pin!(sender);
        timeout(
            Duration::from_secs(2),
            peer.run(sender, stream::pending(), shutdown.listen()),
        )
        .await
        .expect("blocked writer expired");
        assert!(registry.snapshot().await.rooms.is_empty());
    }
}
