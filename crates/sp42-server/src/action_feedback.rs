//! Format one action for both session feedback and the public audit ledger.

use sp42_core::{ActionExecutionLogEntry, SessionActionKind};

pub(crate) fn action_feedback_for_entry(entry: &ActionExecutionLogEntry) -> String {
    let verb = match entry.kind {
        SessionActionKind::Rollback => "Rollback",
        SessionActionKind::Patrol => "Patrol",
        SessionActionKind::Undo => "Undo",
        SessionActionKind::TagCitationNeeded => "Citation needed",
        SessionActionKind::InlineEdit => "Inline edit",
        SessionActionKind::FlagCitation => "Flag citation",
    };
    let rationale = entry
        .summary
        .as_ref()
        .filter(|value| !value.trim().is_empty())
        .map(|value| format!(" rationale: {value}"))
        .unwrap_or_default();

    if entry.accepted {
        format!(
            "{verb} on {} rev {} accepted{}{}{}{}.",
            entry.wiki_id,
            entry.rev_id,
            entry
                .http_status
                .map(|status| format!(" with HTTP {status}"))
                .unwrap_or_default(),
            entry
                .result
                .as_ref()
                .map(|result| format!(" ({result})"))
                .unwrap_or_default(),
            entry
                .response_preview
                .as_ref()
                .map(|preview| format!(" {preview}"))
                .unwrap_or_default(),
            rationale,
        )
    } else {
        format!(
            "{verb} on {} rev {} failed{}{}{}.",
            entry.wiki_id,
            entry.rev_id,
            entry
                .api_code
                .as_ref()
                .map(|code| format!(" with code `{code}`"))
                .unwrap_or_default(),
            entry
                .error
                .as_ref()
                .map(|error| format!(": {error}"))
                .unwrap_or_default(),
            rationale,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{ActionExecutionLogEntry, SessionActionKind, action_feedback_for_entry};

    #[test]
    fn action_feedback_includes_rationale_summary() {
        let entry = ActionExecutionLogEntry {
            executed_at_ms: 1_710_000_000_000,
            wiki_id: "frwiki".to_string(),
            kind: SessionActionKind::Rollback,
            rev_id: 42,
            title: Some("Exemple".to_string()),
            target_user: Some("Example".to_string()),
            summary: Some("SP42 rationale: obvious-vandalism; rules=rule_set:default".to_string()),
            accepted: true,
            http_status: Some(200),
            api_code: None,
            retryable: false,
            warnings: Vec::new(),
            result: Some("Success".to_string()),
            response_preview: None,
            error: None,
        };

        let feedback = action_feedback_for_entry(&entry);

        assert!(feedback.contains("SP42 rationale: obvious-vandalism"));
    }
}
