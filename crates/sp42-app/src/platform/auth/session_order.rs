//! Order CSRF publication independently of network completion. A background
//! status fetch may seed an empty slot, never replace an authoritative probe.
use std::cell::Cell;

use crate::platform::http::{csrf_token_header_value, remember_csrf_token};

thread_local! {
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static CHANGING: Cell<bool> = const { Cell::new(false) };
}

fn advance() {
    GENERATION.set(GENERATION.get().wrapping_add(1));
}

/// Retire the token and fence all existing probes and writes. The server
/// may still complete an in-flight write after this workspace has gone away.
pub(crate) fn invalidate_session() {
    advance();
    remember_csrf_token(None);
}

pub(super) struct Probe(u64);

impl Probe {
    pub(super) fn start() -> Result<Self, String> {
        if CHANGING.get() {
            return Err("Session change in progress".into());
        }
        Ok(Self(GENERATION.get()))
    }

    fn check(&self) -> Result<(), String> {
        if self.0 != GENERATION.get() {
            return Err("Session changed during lookup".into());
        }
        Ok(())
    }

    pub(super) fn publish(self, token: Option<&str>) -> Result<(), String> {
        self.check()?;
        // An authoritative anonymous result must fence an outstanding
        // supplemental read even if the token slot was already empty.
        if token.is_none() || csrf_token_header_value().as_deref() != token {
            advance();
            remember_csrf_token(token);
        }
        Ok(())
    }

    pub(super) fn supplement(self, token: Option<&str>) -> Result<(), String> {
        self.check()?;
        if csrf_token_header_value().is_none() {
            remember_csrf_token(token);
        }
        Ok(())
    }
}

pub(super) struct SessionChange(u64);

impl SessionChange {
    pub(super) fn begin() -> Result<Self, String> {
        if CHANGING.replace(true) {
            return Err("Session change already in progress".into());
        }
        advance();
        Ok(Self(GENERATION.get()))
    }

    pub(super) fn commit(self, token: Option<&str>) {
        if self.0 == GENERATION.get() {
            remember_csrf_token(token);
        }
    }
}

impl Drop for SessionChange {
    fn drop(&mut self) {
        CHANGING.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn ten_stale_probes_cannot_restore_logged_out_credentials() {
        let stale: Vec<_> = (0..10).map(|_| Probe::start().expect("idle")).collect();
        let logout = SessionChange::begin().expect("logout");
        for _ in 0..10 {
            assert!(SessionChange::begin().is_err());
            assert!(Probe::start().is_err());
        }
        logout.commit(None);
        for probe in stale.into_iter().rev() {
            assert!(probe.publish(Some("stale")).is_err());
        }
        assert_eq!(csrf_token_header_value(), None);
    }

    #[wasm_bindgen_test]
    fn retired_workspaces_reject_late_reads_and_token_installation() {
        invalidate_session();
        let stale = Probe::start().unwrap();
        Probe::start().unwrap().publish(None).unwrap();
        assert!(stale.supplement(Some("old")).is_err());
        let background = Probe::start().unwrap();
        let write = SessionChange::begin().unwrap();
        invalidate_session();
        write.commit(Some("old"));
        assert!(background.publish(Some("old")).is_err());
        assert_eq!(csrf_token_header_value(), None);
        Probe::start().unwrap().publish(Some("new")).unwrap();
        assert_eq!(csrf_token_header_value().as_deref(), Some("new"));
        invalidate_session();
    }

    #[wasm_bindgen_test]
    fn status_never_replaces_primary_and_failed_write_releases_the_slot() {
        let background = Probe::start().expect("status");
        Probe::start()
            .expect("session")
            .publish(Some("primary"))
            .expect("current");
        assert!(background.supplement(Some("old")).is_err());
        Probe::start()
            .expect("later status")
            .supplement(None)
            .expect("same session");
        drop(SessionChange::begin().expect("failed write"));
        assert_eq!(csrf_token_header_value().as_deref(), Some("primary"));
        SessionChange::begin().expect("retry").commit(None);
    }
}
