//! Exercise the real child process. A busy port must never look ready.
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn announced_ready(address: &str) -> bool {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sp42-server"))
        .env_clear()
        .env("SP42_DEPLOYMENT_MODE", "desktop")
        .env("SP42_SIDECAR_READY", "stdout-v1")
        .env("SP42_BIND_ADDR", address)
        .env("RUST_LOG", "off")
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn sidecar");
    let output = child.stdout.take().expect("child stdout");
    let (writer, reader) = mpsc::channel();
    let pipe = std::thread::spawn(move || {
        let ready = BufReader::new(output)
            .lines()
            .map_while(Result::ok)
            .any(|line| line == "SP42_SIDECAR_READY_V1");
        writer.send(ready).expect("return startup result");
    });
    let outcome = reader.recv_timeout(Duration::from_secs(15));
    if child.try_wait().expect("child status").is_none() {
        child.kill().expect("stop child");
    }
    child.wait().expect("reap child");
    pipe.join().expect("child output reader");
    outcome.expect("sidecar must announce startup or exit")
}

#[test]
fn desktop_reports_ready_only_after_successful_bind() {
    let occupied = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    let address = occupied.local_addr().expect("occupied address").to_string();
    assert!(!announced_ready(&address));
    assert!(announced_ready("127.0.0.1:0"));
}
