//! One child per launch. A monitor can outlive a stop and subsequent launch,
//! even when the OS has already reused the child's PID.
use std::error::Error;
use std::io;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct Generation(Arc<()>);

pub(crate) struct Sidecar<C>(Mutex<Option<(Generation, C)>>);

impl<C> Default for Sidecar<C> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<C> Sidecar<C> {
    // Reserve the slot before spawning so a second launch cannot orphan a child.
    pub(crate) fn start(
        &self,
        spawn: impl FnOnce(Generation) -> Result<C, Box<dyn Error>>,
    ) -> Result<Generation, Box<dyn Error>> {
        let mut slot = self
            .0
            .lock()
            .map_err(|_| io::Error::other("desktop sidecar state lock is poisoned"))?;
        if slot.is_some() {
            return Err(io::Error::other("desktop sidecar is already running").into());
        }
        let generation = Generation(Arc::new(()));
        let child = spawn(generation.clone())?;
        *slot = Some((generation.clone(), child));
        Ok(generation)
    }

    // Release the lock before dropping the pipe or waiting for a kill.
    pub(crate) fn take(&self, generation: &Generation) -> Option<C> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|(current, _)| Arc::ptr_eq(&current.0, &generation.0))
            .map(|(_, child)| child)
    }

    pub(crate) fn take_on_exit(&self, final_exit: bool) -> Option<C> {
        if !final_exit {
            return None;
        }
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .map(|(_, child)| child)
    }
}

#[cfg(test)]
#[path = "sidecar_tests.rs"]
mod tests;
