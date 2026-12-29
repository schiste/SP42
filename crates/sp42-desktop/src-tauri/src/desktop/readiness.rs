//! Wait on the spawned child's output pipe. Probing a shared TCP port would
//! also succeed if an unrelated process owned the intended address.
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

pub(crate) struct Startup(Option<Sender<()>>);

pub(crate) fn channel() -> (Startup, Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    (Startup(Some(tx)), rx)
}

impl Startup {
    pub(crate) fn observe(&mut self, line: &[u8]) -> bool {
        if line.trim_ascii() != b"SP42_SIDECAR_READY_V1" {
            return false;
        }
        if let Some(tx) = self.0.take()
            && tx.send(()).is_err()
        {
            eprintln!("Sidecar readiness arrived after startup was cancelled");
        }
        true
    }

    pub(crate) fn failed(&mut self) {
        self.0 = None;
    }
}

pub(crate) fn wait_for_sidecar(rx: &Receiver<()>, limit: Duration) -> io::Result<()> {
    rx.recv_timeout(limit).map_err(|error| match error {
        RecvTimeoutError::Disconnected => io::Error::other("Desktop sidecar failed before startup"),
        RecvTimeoutError::Timeout => {
            io::Error::new(io::ErrorKind::TimedOut, "Desktop sidecar startup timed out")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{Duration, channel, wait_for_sidecar};
    use std::io::ErrorKind;

    #[test]
    fn only_a_complete_child_marker_releases_the_waiter() {
        let (mut child, rx) = channel();
        assert!(!child.observe(b"log contains SP42_SIDECAR_READY_V1"));
        assert_eq!(
            wait_for_sidecar(&rx, Duration::ZERO).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
        std::thread::scope(|scope| {
            scope.spawn(move || assert!(child.observe(b"SP42_SIDECAR_READY_V1\r\n")));
            wait_for_sidecar(&rx, Duration::from_secs(2)).expect("ready");
        });
    }

    #[test]
    fn termination_and_pipe_failure_do_not_mark_the_child_ready() {
        let (mut child, rx) = channel();
        child.failed();
        assert!(wait_for_sidecar(&rx, Duration::ZERO).is_err());
        let (child, rx) = channel();
        drop(child);
        assert!(wait_for_sidecar(&rx, Duration::ZERO).is_err());
    }
}
