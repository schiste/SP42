//! Route-level pages for the browser application.

pub(crate) mod article;
pub(crate) mod citation;
pub(crate) mod concurrency;
pub(crate) mod patrol;

use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LoadState<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InvalidStateTransitionError;

impl<T: Send + Sync + 'static> LoadState<T> {
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    fn start(&mut self) -> Result<(), InvalidStateTransitionError> {
        match self {
            Self::Loading => Err(InvalidStateTransitionError),
            Self::Idle | Self::Ready(_) | Self::Failed(_) => {
                *self = Self::Loading;
                Ok(())
            }
        }
    }

    fn complete(&mut self, result: Result<T, String>) -> Result<(), InvalidStateTransitionError> {
        match self {
            Self::Loading => {
                *self = match result {
                    Ok(value) => Self::Ready(value),
                    Err(message) => Self::Failed(message),
                };
                Ok(())
            }
            Self::Idle | Self::Ready(_) | Self::Failed(_) => Err(InvalidStateTransitionError),
        }
    }

    pub(crate) fn dispatch(state: RwSignal<Self>, action: Action<(), ()>) {
        // Claim the submission synchronously, including keyboard submits.
        let started = state.try_maybe_update(|current| {
            let accepted = current.start().is_ok();
            (accepted, accepted)
        });
        if started == Some(true) {
            action.dispatch_local(());
        }
    }

    pub(crate) fn resolve(state: RwSignal<Self>, result: Result<T, String>) {
        state.maybe_update(|current| current.complete(result).is_ok());
    }
}

// Upstream warning strings can include request or response details. Give
// operators the outcome and safe next step without echoing those strings.
pub(super) fn accepted_notice(success: String, warnings: &[String]) -> String {
    if warnings.is_empty() {
        return success;
    }
    let audit_failed = warnings
        .iter()
        .any(|w| w.starts_with("public audit write failed"));
    let patrol_failed = warnings.iter().any(|w| w.starts_with("auto-patrol failed"));
    let mut message = success;
    if audit_failed {
        message.push_str(" Warning: the public audit entry could not be saved.");
    }
    if patrol_failed {
        message.push_str(" Warning: automatic patrol failed. Check the revision.");
    }
    if !audit_failed && !patrol_failed {
        message.push_str(
            " Warning: the wiki returned a warning. Check the revision before continuing.",
        );
    }
    message
}

pub(super) fn refusal_detail(
    message: Option<&str>,
    code: Option<&str>,
    warnings: &[String],
) -> String {
    if message
        .into_iter()
        .chain(warnings.iter().map(String::as_str))
        .any(|text| text.trim().starts_with("no change"))
    {
        return "no change — the edit may have already been reverted".into();
    }
    code.and_then(crate::platform::http::public_code)
        .unwrap_or("the server did not confirm the change")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{InvalidStateTransitionError, LoadState};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn action_feedback_preserves_outcomes_without_private_warning_details() {
        assert_eq!(super::accepted_notice("saved".into(), &[]), "saved");
        let text = super::accepted_notice(
            "saved".into(),
            &["public audit write failed: private-canary".into()],
        );
        assert!(text.contains("saved") && text.contains("audit"));
        assert!(!text.contains("private-canary"));
        assert_eq!(
            super::refusal_detail(None, Some("editconflict"), &[]),
            "editconflict"
        );
        assert!(super::refusal_detail(Some(" "), None, &[]).contains("did not confirm"));
        assert!(super::refusal_detail(None, None, &["no change".into()]).contains("no change"));
    }

    #[wasm_bindgen_test]
    fn only_a_pending_load_can_resolve_and_retries_drop_old_results() {
        let mut state = LoadState::Idle;
        assert_eq!(state.complete(Ok(1)), Err(InvalidStateTransitionError));
        state.start().unwrap();
        assert_eq!(state.start(), Err(InvalidStateTransitionError));
        state.complete(Ok(2)).unwrap();
        assert_eq!(state, LoadState::Ready(2));
        assert_eq!(
            state.complete(Err("late".into())),
            Err(InvalidStateTransitionError)
        );
        assert_eq!(state, LoadState::Ready(2));
        state.start().unwrap();
        assert_eq!(state, LoadState::Loading);
        state.complete(Err("offline".into())).unwrap();
        assert_eq!(state, LoadState::Failed("offline".into()));
        state.start().unwrap();
        assert_eq!(state, LoadState::Loading);
    }
}
