//! The report is one fixed fan-out. A serialized client cannot cross this barrier.
use std::collections::BTreeMap;
use std::io::Write;
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
mod fixtures;

fn report(status: &'static str, declared: usize) -> Output {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let bridge = std::thread::spawn(move || {
        let mut requests = BTreeMap::new();
        for _ in 0..9 {
            let (reader, headers) = fixtures::read_request(&listener);
            assert!(headers[0].starts_with("get "));
            let path = headers[0].split_whitespace().nth(1).unwrap().to_owned();
            assert!(requests.insert(path, reader.into_inner()).is_none());
        }
        let health = requests.remove("/healthz").unwrap();
        // Complete the first endpoint last, so arrival order cannot select the error.
        for mut socket in requests.into_values().chain([health]) {
            write!(
                socket,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {declared}\r\n\r\n{{}}"
            )
            .unwrap();
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_sp42-cli"))
        .args([
            "preview",
            "server-report",
            "--bridge-base-url",
            &base_url,
            "--format",
            "json",
        ])
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // wait_with_output closes the child's stdin, masking a dependency on EOF.
    // Keep the pipe open until the report exits or the deadline expires.
    let deadline = Instant::now() + Duration::from_secs(10);
    let timed_out = loop {
        if child.try_wait().unwrap().is_some() {
            break false;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break true;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let output = child.wait_with_output().unwrap();
    let served = bridge.join();
    assert!(!timed_out, "server-report stalled with stdin open");
    served.unwrap();
    output
}

#[test]
fn report_overlaps_all_nine_unique_reads() {
    let output = report("200 OK", 2);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.len(), 9);
    assert!(report.contains_key("healthz"));
}

#[test]
fn report_preserves_endpoint_error_priority() {
    let output = report("503 Unavailable", 2);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("server endpoint /healthz request failed")
    );
}

#[test]
fn report_refuses_large_declared_bodies_without_waiting_for_payloads() {
    let output = report("200 OK", 33 * 1024 * 1024);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(
        "server endpoint /healthz payload was invalid: unreadable or oversized response"
    ));
}
