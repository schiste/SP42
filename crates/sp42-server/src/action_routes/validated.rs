//! Borrow required values once at the HTTP boundary. Retain the wire request
//! for logging, but never use its optional fields to decide how to execute.

use axum::{Json, http::StatusCode};
use sp42_core::{
    ActionError, CitationConcernKind, SessionActionExecutionRequest, SessionActionKind,
    WikitextNodeLocator,
};

use crate::http_errors::invalid_payload;

type ValidationError = (StatusCode, Json<serde_json::Value>);

#[cfg_attr(test, derive(Debug))]
pub(crate) enum ValidatedAction<'a> {
    Rollback {
        title: &'a str,
        user: &'a str,
        summary: Option<&'a str>,
    },
    Patrol {
        first: u64,
        rest: &'a [u64],
    },
    Undo {
        page: PageEdit<'a>,
        after: u64,
    },
    TagCitationNeeded {
        page: PageEdit<'a>,
        selected: SelectedText<'a>,
    },
    InlineEdit {
        page: PageEdit<'a>,
        target: InlineTarget<'a>,
        replacement: &'a str,
    },
    FlagCitation {
        page: PageEdit<'a>,
        selected: SelectedText<'a>,
        kind: CitationConcernKind,
        reason: Option<&'a str>,
    },
}

#[cfg_attr(test, derive(Debug))]
pub(crate) struct PageEdit<'a> {
    pub(super) title: &'a str,
    pub(super) rev_id: u64,
    pub(super) summary: Option<&'a str>,
}

#[cfg_attr(test, derive(Debug))]
pub(crate) enum InlineTarget<'a> {
    Node(&'a WikitextNodeLocator),
    Literal(SelectedText<'a>),
}

// Empty and missing fields are HTTP input errors. Whitespace-only text has
// historically been a logged execution failure, subject to earlier action gates.
#[cfg_attr(test, derive(Debug))]
pub(crate) enum SelectedText<'a> {
    NonBlank(&'a str),
    Whitespace,
}

impl<'a> SelectedText<'a> {
    pub(super) fn for_execution(self, message: &str) -> Result<&'a str, ActionError> {
        match self {
            Self::NonBlank(text) => Ok(text),
            Self::Whitespace => Err(ActionError::Execution {
                message: message.to_owned(),
                code: Some("invalid-input".to_string()),
                http_status: None,
                retryable: false,
            }),
        }
    }
}

fn selected_text<'a>(
    payload: &'a SessionActionExecutionRequest,
    message: &str,
) -> Result<SelectedText<'a>, ValidationError> {
    match payload.selected_text.as_deref() {
        None | Some("") => Err(invalid_payload(message)),
        Some(text) if text.trim().is_empty() => Ok(SelectedText::Whitespace),
        // Whitespace around a literal is part of the exact match.
        Some(text) => Ok(SelectedText::NonBlank(text)),
    }
}

fn inline_target(
    payload: &SessionActionExecutionRequest,
) -> Result<(InlineTarget<'_>, &str), ValidationError> {
    let replacement = payload.replacement_text.as_deref();
    if let Some(locator) = &payload.node_locator {
        if locator.expected_text.trim().is_empty() {
            return Err(invalid_payload(
                "node_locator.expected_text must not be empty",
            ));
        }
        let replacement = replacement.ok_or_else(|| {
            invalid_payload("replacement_text is required for node-anchored inline edit")
        })?;
        Ok((InlineTarget::Node(locator), replacement))
    } else {
        let original = selected_text(
            payload,
            "selected_text or node_locator is required for inline edit",
        )?;
        // A missing replacement on the legacy literal path means deletion.
        Ok((InlineTarget::Literal(original), replacement.unwrap_or("")))
    }
}

pub(crate) fn validate_action_request(
    payload: &SessionActionExecutionRequest,
) -> Result<ValidatedAction<'_>, ValidationError> {
    if payload.wiki_id.trim().is_empty() {
        return Err(invalid_payload("wiki_id is required"));
    }
    if payload.rev_id == 0 {
        return Err(invalid_payload("rev_id must be non-zero"));
    }

    let title = |message: &str| {
        payload
            .title
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid_payload(message))
    };
    let page = |message: &str| -> Result<_, ValidationError> {
        Ok(PageEdit {
            title: title(message)?,
            rev_id: payload.rev_id,
            summary: payload.summary.as_deref(),
        })
    };
    match payload.kind {
        SessionActionKind::Rollback => Ok(ValidatedAction::Rollback {
            title: title("title is required for rollback")?,
            user: payload
                .target_user
                .as_deref()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| invalid_payload("target_user is required for rollback"))?,
            summary: payload.summary.as_deref(),
        }),
        SessionActionKind::Patrol => {
            // Validate every revision before the first patrol can be written.
            let ids = payload
                .batch_rev_ids
                .as_deref()
                .unwrap_or_else(|| std::slice::from_ref(&payload.rev_id));
            let Some((&first, rest)) = ids.split_first() else {
                return Err(invalid_payload(
                    "batch_rev_ids must be non-empty when present",
                ));
            };
            if ids.contains(&0) {
                return Err(invalid_payload(
                    "batch_rev_ids must contain only non-zero revision IDs",
                ));
            }
            Ok(ValidatedAction::Patrol { first, rest })
        }
        SessionActionKind::Undo => {
            let page = page("title is required for undo")?;
            let Some(after) = payload.undo_after_rev_id else {
                return Err(invalid_payload("undo_after_rev_id is required for undo"));
            };
            if after == 0 || after >= page.rev_id {
                return Err(invalid_payload(
                    "undo_after_rev_id must be non-zero and older than rev_id",
                ));
            }
            Ok(ValidatedAction::Undo { page, after })
        }
        SessionActionKind::TagCitationNeeded => {
            let page = page("title is required for citation tagging")?;
            let selected =
                selected_text(payload, "selected_text is required for citation tagging")?;
            if payload.node_locator.is_some() {
                return Err(invalid_payload(
                    "node_locator is not supported for citation tagging",
                ));
            }
            Ok(ValidatedAction::TagCitationNeeded { page, selected })
        }
        SessionActionKind::InlineEdit => {
            let page = page("title is required for inline edit")?;
            let (target, replacement) = inline_target(payload)?;
            Ok(ValidatedAction::InlineEdit {
                page,
                target,
                replacement,
            })
        }
        SessionActionKind::FlagCitation => {
            let page = page("title is required for flag citation")?;
            let selected = selected_text(payload, "selected_text is required for flag citation")?;
            let kind = payload
                .concern_kind
                .ok_or_else(|| invalid_payload("concern_kind is required for flag citation"))?;
            if payload.node_locator.is_some() {
                return Err(invalid_payload(
                    "node_locator is not supported for flag citation",
                ));
            }
            Ok(ValidatedAction::FlagCitation {
                page,
                selected,
                kind,
                reason: payload.reason.as_deref(),
            })
        }
    }
}
