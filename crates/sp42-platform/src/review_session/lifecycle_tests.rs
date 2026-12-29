use super::{
    ReopenRefused, ReviewEndedBy, ReviewFeedbackTake, ReviewPrompt, ReviewPromptKind,
    ReviewSession, ReviewSessionStatus, SessionEnded,
};

fn pending_session() -> ReviewSession {
    let mut session = ReviewSession::open("frwiki", "Exemple", 42, 1);
    let prompt = ReviewPrompt {
        kind: ReviewPromptKind::Message,
        prompt: "Check the date".into(),
        anchor: None,
    };
    session.queue_prompts(vec![prompt], false, 2).expect("open");
    session
}

#[test]
fn malformed_end_is_conservative_at_every_boundary() {
    let mut session = pending_session();
    session.status = ReviewSessionStatus::Ended;
    let by = ReviewEndedBy::Operator;
    assert_eq!(session.gate_reopen(false), Err(ReopenRefused));
    assert_eq!(session.snapshot().ended_by, Some(by));
    assert_eq!(
        session.queue_prompts(vec![], false, 3),
        Err(SessionEnded { ended_by: by })
    );
    session.end(ReviewEndedBy::Agent, 4);
    assert_eq!(session.updated_at_ms, 2);
    assert!(matches!(
        session.take_feedback(5),
        ReviewFeedbackTake::Feedback { session_ended: true, ended_by: Some(actor), prompts }
            if actor == by && prompts.len() == 1
    ));
    assert_eq!(
        session.take_feedback(6),
        ReviewFeedbackTake::Ended { ended_by: by }
    );
    assert_eq!(session.gate_reopen(true), Ok(()));
    session.resume(43, 7);
    assert_eq!(session.status, ReviewSessionStatus::Open);
    assert_eq!(session.ended_by, None);
}

#[test]
fn terminal_actor_survives_stale_feedback_status() {
    let mut session = pending_session();
    session.ended_by = Some(ReviewEndedBy::Operator);
    assert_eq!(session.snapshot().status, ReviewSessionStatus::Ended);
    assert_eq!(session.gate_reopen(false), Err(ReopenRefused));
    assert!(session.queue_prompts(vec![], true, 3).is_err());
    session.gate_reopen(true).expect("explicit reopen");
    session.resume(42, 4);
    assert_eq!(session.snapshot().status, ReviewSessionStatus::Feedback);
    assert_eq!(session.snapshot().pending_prompts, 1);
}
