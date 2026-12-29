use futures::executor::block_on;
use sp42_coordination::{CoordinationError, CoordinationRuntime};
use sp42_types::{LoopbackWebSocket, WebSocket, WebSocketError, WebSocketFrame};

#[test]
fn close_is_terminal_even_if_another_frame_is_buffered() {
    let tail = WebSocketFrame::Binary(vec![1, 2]);
    let socket = LoopbackWebSocket::with_incoming([WebSocketFrame::Close, tail.clone()]);
    let mut runtime = CoordinationRuntime::new("frwiki", socket);

    assert!(!runtime.status().stream_closed);
    assert_eq!(block_on(runtime.receive_message()).expect("close"), None);
    let closed = runtime.status();
    assert!(closed.stream_closed);
    assert!(
        block_on(runtime.drain_incoming(3))
            .expect("closed")
            .is_empty()
    );
    assert!(matches!(
        block_on(runtime.claim_edit("frwiki", 1, "Alice")),
        Err(CoordinationError::WebSocket(
            WebSocketError::Transport { .. }
        ))
    ));
    assert_eq!(runtime.status(), closed);
    let mut socket = runtime.into_inner();
    assert!(socket.sent_frames().is_empty());
    assert_eq!(
        block_on(socket.receive()).expect("tail untouched"),
        Some(tail)
    );
}

#[test]
fn eof_also_prevents_optimistic_changes() {
    let mut runtime = CoordinationRuntime::new("frwiki", LoopbackWebSocket::default());
    assert_eq!(block_on(runtime.receive_message()).expect("eof"), None);
    assert!(runtime.status().stream_closed);
    assert!(block_on(runtime.send_presence("frwiki", "Alice", 1)).is_err());
    assert_eq!(runtime.status().presence_count, 0);
    assert_eq!(runtime.status().outgoing_messages, 0);
    assert!(runtime.into_inner().sent_frames().is_empty());
}
