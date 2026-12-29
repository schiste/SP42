use super::{io, progress, progress_failure};

#[test]
fn heartbeat_line_formats_minutes_and_seconds() {
    assert_eq!(
        super::heartbeat_line("Example", std::time::Duration::from_secs(75)),
        "verify-page: verifying \"Example\" via the bridge… 1m15s"
    );
    assert_eq!(
        super::heartbeat_line("Example", std::time::Duration::from_secs(4)),
        "verify-page: verifying \"Example\" via the bridge… 0m04s"
    );
}

#[test]
fn interactive_progress_clears_the_line_and_pipes_get_a_newline() {
    let mut bytes = Vec::new();
    progress(&mut bytes, true, "tick").expect("writable");
    progress(&mut bytes, true, "").expect("writable");
    progress(&mut bytes, false, "tick").expect("writable");
    assert_eq!(bytes, b"\r\x1b[2Ktick\r\x1b[2Ktick\n");
}

#[test]
fn a_broken_progress_stream_never_overrides_the_primary_result() {
    let mut empty: &mut [u8] = &mut [];
    let failure = progress(&mut empty, true, "tick").expect_err("no capacity");
    assert_eq!(failure.kind(), io::ErrorKind::WriteZero);
    assert_eq!(progress_failure(Ok("report"), &failure), Ok("report"));
    let error = progress_failure::<()>(Err("bridge failed".to_owned()), &failure).unwrap_err();
    assert!(error.starts_with("bridge failed (progress output failed:"));
}
