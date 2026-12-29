//! Register each listener before handing work to another task. A watch
//! retains the stop request for work that starts during the drain.
use std::io;
use std::time::Duration;

use tokio::sync::watch;

#[derive(Clone, Default)]
pub(crate) struct Shutdown(watch::Sender<bool>);

pub(crate) struct Listener(watch::Receiver<bool>);

impl Listener {
    pub(crate) fn requested(&self) -> bool {
        *self.0.borrow()
    }

    pub(crate) async fn wait(&mut self) {
        if self.0.wait_for(|requested| *requested).await.is_err() {
            tracing::warn!("shutdown controller dropped");
        }
    }
}

impl Shutdown {
    pub(crate) fn listen(&self) -> Listener {
        Listener(self.0.subscribe())
    }

    pub(crate) async fn run(
        &self,
        server: impl Future<Output = io::Result<()>>,
        supervisors: impl Future<Output = ()>,
        signal: impl Future<Output = io::Result<()>>,
        grace: Duration,
    ) -> io::Result<()> {
        tokio::pin!(server, supervisors, signal);
        let mut polling = true;
        let (signal_result, server_result) = loop {
            tokio::select! {
                result = &mut signal => break (result, None),
                result = &mut server => break (Ok(()), Some(result)),
                // Optional workers may all stop while HTTP remains available.
                () = &mut supervisors, if polling => polling = false,
            }
        };
        self.0.send_replace(true);
        tokio::time::timeout(grace, async {
            let (result, ()) = tokio::join!(
                async {
                    match server_result {
                        Some(result) => result,
                        None => server.await,
                    }
                },
                async {
                    if polling {
                        supervisors.await;
                    }
                }
            );
            // HTTP has stopped admitting upgrades. Each upgraded socket
            // keeps its listener until the connection has been released.
            self.0.closed().await;
            result.and(signal_result)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "server drain deadline exceeded"))?
    }
}

// Install both listeners synchronously, before the desktop ready line.
pub(crate) fn termination_signal() -> io::Result<impl Future<Output = io::Result<()>>> {
    #[cfg(unix)]
    let (mut interrupt, mut terminate) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        )
    };
    #[cfg(windows)]
    let (mut interrupt, mut terminate) = (
        tokio::signal::windows::ctrl_c()?,
        tokio::signal::windows::ctrl_break()?,
    );
    Ok(async move {
        tokio::select! {
            result = interrupt.recv() => result,
            result = terminate.recv() => result,
        }
        .ok_or_else(|| io::Error::other("termination signal stream closed"))
    })
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use super::*;

    #[tokio::test]
    async fn shutdown_waits_for_upgrades_and_finishes_after_pollers_stop() {
        let shutdown = Shutdown::default();
        let mut http = shutdown.listen();
        let mut socket = shutdown.listen();
        let server = async move {
            http.wait().await;
            Ok(())
        };
        let run = shutdown.run(server, ready(()), ready(Ok(())), Duration::from_secs(2));
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => panic!("upgraded socket still alive: {result:?}"),
            () = socket.wait() => (),
        }
        assert!(shutdown.listen().requested(), "late upgrades must stop");
        assert!(futures::poll!(&mut run).is_pending());
        drop(socket);
        run.await.expect("drain");
    }

    #[tokio::test]
    async fn shutdown_reports_stalled_http_or_workers_and_signal_errors() {
        let grace = Duration::from_millis(10);
        let error = Shutdown::default()
            .run(pending(), ready(()), ready(Ok(())), grace)
            .await
            .expect_err("HTTP never drained");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let error = Shutdown::default()
            .run(ready(Ok(())), pending(), pending(), grace)
            .await
            .expect_err("worker never drained");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let shutdown = Shutdown::default();
        let mut http = shutdown.listen();
        let server = async move {
            http.wait().await;
            Ok(())
        };
        let error = shutdown
            .run(
                server,
                ready(()),
                ready(Err(io::ErrorKind::BrokenPipe.into())),
                grace,
            )
            .await
            .expect_err("signal failed");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }
}
