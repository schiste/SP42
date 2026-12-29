//! Route-level pages for the browser application.

pub(crate) mod article;
pub(crate) mod citation;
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

#[cfg(test)]
mod tests {
    use super::{InvalidStateTransitionError, LoadState};
    use wasm_bindgen_test::wasm_bindgen_test;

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
