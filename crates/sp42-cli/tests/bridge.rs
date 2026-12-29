//! Exercise the real network runtime and authenticated CLI command using a
//! loopback-only fake bridge. No Wikimedia credentials or writes are involved.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::time::{Duration, Instant};

fn exchange(listener: &TcpListener, bootstrap: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "missing bridge request");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&socket);
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push(line.trim_end().to_ascii_lowercase());
    }
    let size = headers
        .iter()
        .find_map(|h| h.strip_prefix("content-length: "))
        .unwrap();
    let mut bytes = vec![0; size.parse().unwrap()];
    reader.read_exact(&mut bytes).unwrap();
    let (cookie, body) = if bootstrap {
        assert!(headers[0].starts_with("post /dev/auth/session/bootstrap "));
        ("Set-Cookie: sp42_dev_session=fixture-id; HttpOnly\r\n",
         r#"{"authenticated":true,"token_present":true,"bridge_mode":"local","csrf_token":"fixture-csrf"}"#.to_owned())
    } else {
        assert!(headers[0].starts_with("post /dev/actions/execute "));
        assert!(
            headers
                .iter()
                .any(|h| h == "cookie: sp42_dev_session=fixture-id")
        );
        assert!(
            headers
                .iter()
                .any(|h| h == "x-sp42-csrf-token: fixture-csrf")
        );
        let request: sp42_core::SessionActionExecutionRequest =
            serde_json::from_slice(&bytes).unwrap();
        ("", serde_json::json!({"accepted":true,"wiki_id":request.wiki_id,"rev_id":request.rev_id,"kind":request.kind}).to_string())
    };
    write!(socket, "HTTP/1.1 200 OK\r\n{cookie}Content-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{body}", body.len()).unwrap();
}

#[test]
fn action_execution_uses_the_bootstrap_cookie_and_csrf_header() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let bridge = std::thread::spawn(move || {
        exchange(&listener, true);
        exchange(&listener, false);
    });
    let output = Command::new(env!("CARGO_BIN_EXE_sp42-cli"))
        .args(["preview", "action-execute", "--bridge-base-url", &base_url])
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    bridge.join().unwrap();
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("fixture-"));
    }
}
