//! Optional progress on stderr while the bridge prepares a page report.
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

/// One heartbeat line for a long bridge wait (stderr; stdout stays clean).
fn heartbeat_line(title: &str, elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    format!(
        "verify-page: verifying \"{title}\" via the bridge… {}m{:02}s",
        secs / 60,
        secs % 60
    )
}

fn progress(output: &mut impl Write, interactive: bool, line: &str) -> io::Result<()> {
    if interactive {
        write!(output, "\r\x1b[2K{line}")?;
    } else {
        writeln!(output, "{line}")?;
    }
    output.flush()
}

/// Preserve a successful report even if the progress stream has gone away.
/// If both fail, the bridge error remains primary and retains the IO context.
fn progress_failure<T>(result: Result<T, String>, error: &io::Error) -> Result<T, String> {
    result.map_err(|reason| format!("{reason} (progress output failed: {error})"))
}

pub(super) async fn with_heartbeat<T>(
    title: &str,
    fut: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let started = Instant::now();
    tokio::pin!(fut);
    let mut output = io::stderr();
    let interactive = output.is_terminal();
    let period = if interactive { 1 } else { 15 };
    let mut ticker = tokio::time::interval(Duration::from_secs(period));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        tokio::select! {
            result = &mut fut => {
                if interactive && let Err(error) = progress(&mut output, true, "") {
                    return progress_failure(result, &error);
                }
                return result;
            }
            _ = ticker.tick() => {
                let line = heartbeat_line(title, started.elapsed());
                if let Err(error) = progress(&mut output, interactive, &line) {
                    // Stop ticking once stderr fails. Never restart a submitted request.
                    return progress_failure(fut.await, &error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
