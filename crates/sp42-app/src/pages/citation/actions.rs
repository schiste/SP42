//! Map operator choices to citation wire requests.

use super::repair::ProposalReads;
use crate::pages::{
    InvalidStateTransitionError,
    concurrency::{MutationSlot, Permit},
};
use leptos::prelude::*;
use sp42_core::{
    CitationConcernKind, CitationFinding, ReverifyFindingRequest, SessionActionExecutionRequest,
    SessionActionKind,
};

/// Use the URL cited on the page even when verification fetched an archive.
pub(super) fn source_url(finding: &CitationFinding) -> String {
    finding
        .archive_of
        .as_ref()
        .unwrap_or(&finding.provenance.url)
        .to_string()
}

pub(super) fn reverify_request(
    wiki_id: &str,
    title: &str,
    finding: &CitationFinding,
) -> ReverifyFindingRequest {
    ReverifyFindingRequest {
        wiki_id: wiki_id.to_string(),
        title: title.to_string(),
        // Verify the latest revision. Positions may have shifted, so prefer the
        // original source URL and retain the ordinal for older servers.
        rev_id: 0,
        ref_id: finding.ref_id.clone(),
        source_url: Some(source_url(finding)),
        use_site_ordinal: Some(finding.use_site_ordinal),
    }
}

pub(super) enum ClaimAction {
    Edit {
        replacement: String,
    },
    Flag {
        kind: CitationConcernKind,
        reason: String,
    },
}

pub(super) fn claim_request(
    wiki_id: &str,
    title: &str,
    rev_id: u64,
    claim: String,
    action: ClaimAction,
) -> SessionActionExecutionRequest {
    let (kind, summary, replacement_text, concern_kind, reason) = match action {
        ClaimAction::Edit { replacement } => (
            SessionActionKind::InlineEdit,
            Some("SP42: inline edit".to_string()),
            Some(replacement),
            None,
            None,
        ),
        ClaimAction::Flag { kind, reason } => (
            SessionActionKind::FlagCitation,
            None,
            None,
            Some(kind),
            (!reason.trim().is_empty()).then_some(reason),
        ),
    };
    SessionActionExecutionRequest {
        wiki_id: wiki_id.to_string(),
        kind,
        rev_id,
        title: Some(title.to_string()),
        target_user: None,
        undo_after_rev_id: None,
        summary,
        selected_text: Some(claim),
        batch_rev_ids: None,
        replacement_text,
        node_locator: None,
        concern_kind,
        reason,
    }
}

/// Which of the four action-row controls is currently open. `None` of them
/// pre-selected — the row starts fully closed (PRD-0014 `DoD`: no default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenPanel {
    None,
    EditText,
    FixCitation,
    FlagCitation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Reverify,
    Edit,
    Flag,
    Repair,
}

impl Operation {
    fn allowed(self, panel: OpenPanel) -> bool {
        match self {
            Self::Reverify => true,
            Self::Edit => panel == OpenPanel::EditText,
            Self::Flag => panel == OpenPanel::FlagCitation,
            Self::Repair => panel == OpenPanel::FixCitation,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Reverify => "Re-verifying against the current article state...",
            Self::Edit => "Saving edit...",
            Self::Flag => "Flagging citation...",
            Self::Repair => "Applying bare-URL repair...",
        }
    }
}

pub(super) enum Command {
    Toggle(OpenPanel),
    Close,
    Notice(String),
    Start(Operation),
    Finish(Operation, Result<String, String>),
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Idle(OpenPanel, String),
    Working(OpenPanel, Operation),
}

impl Phase {
    fn transition(&mut self, command: Command) -> Result<(), InvalidStateTransitionError> {
        use Command::{Close, Finish, Notice, Start, Toggle};
        *self = match (&*self, command) {
            (Self::Idle(panel, _), Toggle(target)) => Self::Idle(
                if *panel == target {
                    OpenPanel::None
                } else {
                    target
                },
                String::new(),
            ),
            (Self::Idle(_, _), Close) => Self::Idle(OpenPanel::None, String::new()),
            (Self::Idle(panel, _), Notice(message)) => Self::Idle(*panel, message),
            (Self::Idle(panel, _), Start(op)) if op.allowed(*panel) => Self::Working(*panel, op),
            (Self::Working(panel, active), Finish(op, result)) if *active == op => match result {
                Ok(message) => Self::Idle(OpenPanel::None, message),
                Err(message) => Self::Idle(*panel, message),
            },
            (Self::Idle(..), Start(_) | Finish(..))
            | (Self::Working(..), Toggle(_) | Close | Notice(_) | Start(_) | Finish(..)) => {
                return Err(InvalidStateTransitionError);
            }
        };
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Row {
    pub(super) proposals: ProposalReads,
    phase: RwSignal<Phase>,
    operations: MutationSlot,
    permit: StoredValue<Option<Permit>>,
}

impl Row {
    pub(super) fn new() -> Self {
        let permit = StoredValue::new(None);
        // Release while signals are still usable, before arena node teardown
        // takes the write lock. Dropping a permit updates the shared busy flag.
        on_cleanup(move || permit.set_value(None));
        Self {
            proposals: use_context::<ProposalReads>().unwrap_or_else(ProposalReads::new),
            phase: RwSignal::new(Phase::Idle(OpenPanel::None, String::new())),
            operations: use_context::<MutationSlot>().unwrap_or_else(MutationSlot::new),
            permit,
        }
    }

    pub(super) fn panel(self) -> OpenPanel {
        self.phase.with(|phase| match phase {
            Phase::Idle(panel, _) | Phase::Working(panel, _) => *panel,
        })
    }

    pub(super) fn status(self) -> String {
        self.phase.with(|phase| match phase {
            Phase::Idle(_, message) => message.clone(),
            Phase::Working(_, op) => op.label().to_string(),
        })
    }

    pub(super) fn working(self) -> bool {
        self.operations.pending()
    }

    pub(super) fn send(self, command: Command) -> bool {
        let finished = matches!(command, Command::Finish(..));
        let saved = matches!(
            &command,
            Command::Finish(Operation::Edit | Operation::Flag | Operation::Repair, Ok(_))
        );
        let permit = if matches!(command, Command::Start(_)) {
            let Some(permit) = self.operations.claim() else {
                return false;
            };
            Some(permit)
        } else {
            None
        };
        let changed = self.phase.try_maybe_update(|phase| {
            let accepted = phase.transition(command).is_ok();
            (accepted, accepted)
        }) == Some(true);
        if changed && saved {
            self.proposals.invalidate();
        }
        if changed && (finished || permit.is_some()) {
            self.permit.set_value(permit);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn only_accepted_writes_invalidate_open_sibling_repair_panels() {
        let owner = Owner::new();
        owner.with(|| {
            provide_context(ProposalReads::new());
            let writer = Row::new();
            let sibling = Row::new();
            assert!(writer.send(Command::Start(Operation::Reverify)));
            assert!(writer.send(Command::Finish(Operation::Reverify, Ok(String::new()))));
            assert!(sibling.proposals.current(0));
            for (panel, op, version) in [
                (OpenPanel::EditText, Operation::Edit, 0),
                (OpenPanel::FlagCitation, Operation::Flag, 1),
                (OpenPanel::FixCitation, Operation::Repair, 2),
            ] {
                assert!(writer.send(Command::Toggle(panel)));
                assert!(writer.send(Command::Start(op)));
                assert!(writer.send(Command::Finish(op, Err("retry".into()))));
                assert!(sibling.proposals.current(version));
                assert!(writer.send(Command::Start(op)));
                assert!(writer.send(Command::Finish(op, Ok(String::new()))));
                assert!(!sibling.proposals.current(version));
                assert!(sibling.proposals.current(version + 1));
            }
        });
    }

    #[wasm_bindgen_test]
    fn leaving_a_reverify_row_releases_the_shared_slot() {
        let page = Owner::new();
        page.with(|| {
            let operations = MutationSlot::new();
            provide_context(operations);
            let owner = Owner::new();
            let row = owner.with(Row::new);
            assert!(row.send(Command::Start(Operation::Reverify)));
            assert!(operations.pending_untracked());
            owner.cleanup();
            assert!(!operations.pending_untracked());
        });
    }

    #[wasm_bindgen_test]
    fn sibling_reverify_cannot_regroup_a_pending_editor() {
        let owner = Owner::new();
        owner.with(|| {
            provide_context(MutationSlot::new());
            let editor = Row::new();
            let sibling = Row::new();
            assert!(editor.send(Command::Toggle(OpenPanel::EditText)));
            assert!(editor.send(Command::Start(Operation::Edit)));
            assert!(!sibling.send(Command::Start(Operation::Reverify)));
            assert!(editor.send(Command::Finish(Operation::Edit, Err("retry".into()))));
            assert!(sibling.send(Command::Start(Operation::Reverify)));
            assert!(sibling.send(Command::Finish(Operation::Reverify, Ok("done".into()))));
        });
    }

    #[wasm_bindgen_test]
    fn row_blocks_switch_close_duplicate_and_wrong_completions_while_working() {
        let mut phase = Phase::Idle(OpenPanel::None, String::new());
        assert_eq!(
            phase.transition(Command::Start(Operation::Edit)),
            Err(InvalidStateTransitionError)
        );
        phase
            .transition(Command::Toggle(OpenPanel::EditText))
            .unwrap();
        phase.transition(Command::Start(Operation::Edit)).unwrap();
        for command in [
            Command::Start(Operation::Edit),
            Command::Start(Operation::Reverify),
            Command::Toggle(OpenPanel::FixCitation),
            Command::Close,
            Command::Finish(Operation::Repair, Ok("stale".into())),
        ] {
            assert_eq!(phase.transition(command), Err(InvalidStateTransitionError));
            assert_eq!(phase, Phase::Working(OpenPanel::EditText, Operation::Edit));
        }
        phase
            .transition(Command::Finish(Operation::Edit, Err("retry".into())))
            .unwrap();
        assert_eq!(phase, Phase::Idle(OpenPanel::EditText, "retry".into()));
        phase.transition(Command::Start(Operation::Edit)).unwrap();
        phase
            .transition(Command::Finish(Operation::Edit, Ok("saved".into())))
            .unwrap();
        assert_eq!(phase, Phase::Idle(OpenPanel::None, "saved".into()));
    }

    #[wasm_bindgen_test]
    fn edit_preserves_claim_and_replacement_verbatim() {
        let request = claim_request(
            "frwiki",
            "Title",
            37,
            "old ".into(),
            ClaimAction::Edit {
                replacement: " new ".into(),
            },
        );
        assert_eq!(request.kind, SessionActionKind::InlineEdit);
        assert_eq!(request.rev_id, 37);
        assert_eq!(request.selected_text.as_deref(), Some("old "));
        assert_eq!(request.replacement_text.as_deref(), Some(" new "));
        assert_eq!(request.summary.as_deref(), Some("SP42: inline edit"));
        assert!(request.concern_kind.is_none() && request.reason.is_none());
    }

    #[wasm_bindgen_test]
    fn flag_preserves_revision_and_concern_and_omits_blank_reasons() {
        for (reason, expected) in [(" ", None), (" check ", Some(" check "))] {
            let request = claim_request(
                "enwiki",
                "Title",
                42,
                "claim".into(),
                ClaimAction::Flag {
                    kind: CitationConcernKind::PartialSupport,
                    reason: reason.into(),
                },
            );
            assert_eq!(request.kind, SessionActionKind::FlagCitation);
            assert_eq!(request.rev_id, 42);
            assert_eq!(request.selected_text.as_deref(), Some("claim"));
            assert_eq!(
                request.concern_kind,
                Some(CitationConcernKind::PartialSupport)
            );
            assert_eq!(request.reason.as_deref(), expected);
            assert!(request.replacement_text.is_none() && request.summary.is_none());
        }
    }
}
