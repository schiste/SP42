use futures::executor::block_on;
use sp42_coordination::{
    CoordinationError, CoordinationMessage, CoordinationRuntime, EditClaim, encode_message,
};
use sp42_platform::Action;
use sp42_types::{LoopbackWebSocket, WebSocketFrame};

#[test]
fn rejected_writes_neither_send_nor_commit() {
    let mut room = CoordinationRuntime::new("frwiki", LoopbackWebSocket::default());
    let initial = room.status();
    for result in [
        block_on(room.claim_edit("enwiki", 1, "Alice")),
        block_on(room.broadcast_action("enwiki", 1, Action::Rollback, "Alice")),
        block_on(room.send_score_delta("enwiki", 1, 2, "reason")),
        block_on(room.send_presence("enwiki", "Alice", 2)),
        block_on(room.flag_edit("enwiki", 1, 2, "reason")),
        block_on(room.resolve_race("enwiki", 1, "Alice")),
    ] {
        assert!(matches!(
            result,
            Err(CoordinationError::InvalidFrame { .. })
        ));
    }
    assert_eq!(room.status(), initial);
    block_on(room.claim_edit("frwiki", 1, "Alice")).expect("same room");
    assert_eq!(room.status().outgoing_messages, 1);
    assert_eq!(room.into_inner().sent_frames().len(), 1);
}

#[test]
fn rejected_read_is_reported_without_consuming_the_next_valid_frame() {
    let frames = ["enwiki", "frwiki"].map(|wiki| {
        let message = CoordinationMessage::EditClaim(EditClaim {
            wiki_id: wiki.into(),
            rev_id: 1,
            actor: "Alice".into(),
        });
        WebSocketFrame::Binary(encode_message(&message).expect("frame"))
    });
    let mut room = CoordinationRuntime::new("frwiki", LoopbackWebSocket::with_incoming(frames));
    let initial = room.status();
    assert!(matches!(
        block_on(room.receive_message()),
        Err(CoordinationError::InvalidFrame { .. })
    ));
    assert_eq!(room.status(), initial);
    assert!(
        block_on(room.receive_message())
            .expect("same room")
            .is_some()
    );
    assert_eq!(room.status().incoming_messages, 1);
    assert_eq!(room.status().claim_count, 1);
}
