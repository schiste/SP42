//! Exercise startup and shutdown against the real child process.
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct Sidecar {
    child: Child,
    _directory: tempfile::TempDir,
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if self.child.try_wait().expect("child status").is_none() {
            self.child.kill().expect("stop child");
        }
        self.child.wait().expect("reap child");
    }
}

fn start(address: &str) -> Option<Sidecar> {
    let directory = tempfile::tempdir().expect("fixture directory");
    // Prevent discovery of a developer's real credentials by the poller.
    std::fs::write(directory.path().join(".env.wikimedia.local"), "").expect("empty credentials");
    let child = Command::new(env!("CARGO_BIN_EXE_sp42-server"))
        .env_clear()
        .current_dir(directory.path())
        .env("SP42_DEPLOYMENT_MODE", "desktop")
        .env("SP42_SIDECAR_READY", "stdout-v1")
        .env("SP42_BIND_ADDR", address)
        .env("RUST_LOG", "off")
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn sidecar");
    let mut sidecar = Sidecar {
        child,
        _directory: directory,
    };
    let output = sidecar.child.stdout.take().expect("child stdout");
    let (writer, reader) = mpsc::channel();
    let pipe = std::thread::spawn(move || {
        let ready = BufReader::new(output)
            .lines()
            .map_while(Result::ok)
            .any(|line| line == "SP42_SIDECAR_READY_V1");
        writer.send(ready).expect("return startup result");
    });
    let outcome = reader.recv_timeout(Duration::from_secs(15));
    let ready = matches!(outcome, Ok(true)).then_some(sidecar);
    pipe.join().expect("child output reader");
    outcome.expect("sidecar must announce startup or exit");
    ready
}

#[test]
fn desktop_reports_ready_only_after_successful_bind() {
    let occupied = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    let address = occupied.local_addr().expect("occupied address").to_string();
    assert!(start(&address).is_none());
    assert!(start("127.0.0.1:0").is_some());
}

#[cfg(unix)]
#[test]
fn shutdown_signals_close_upgrades_and_drain_an_accepted_request() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;

    use tokio_tungstenite::tungstenite::{Message, client};

    let limit = Duration::from_secs(5);
    for signal in ["-INT", "-TERM"] {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut sidecar = start(&address.to_string()).expect("ready");
        let connect = || {
            let stream = TcpStream::connect_timeout(&address, limit).unwrap();
            stream.set_read_timeout(Some(limit)).unwrap();
            stream.set_write_timeout(Some(limit)).unwrap();
            stream
        };

        let (mut socket, _) = client(format!("ws://{address}/ws/frwiki"), connect()).unwrap();
        socket.send(Message::Ping(Vec::new().into())).unwrap();
        assert!(matches!(socket.read().unwrap(), Message::Pong(_)));

        // Wait until HTTP has accepted the request but hold back the body.
        let mut http = connect();
        write!(http, "POST /dev/auth/session/bootstrap HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n").unwrap();
        let mut interim = [0; 25];
        http.read_exact(&mut interim).unwrap();
        assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");

        assert!(
            Command::new("kill")
                .arg(signal)
                .arg(sidecar.child.id().to_string())
                .status()
                .unwrap()
                .success()
        );
        assert!(matches!(socket.read().unwrap(), Message::Close(_)));
        assert!(sidecar.child.try_wait().unwrap().is_none());

        // The accepted request still gets its ordinary desktop-mode refusal.
        http.write_all(b"{}").unwrap();
        let mut response = String::new();
        http.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 403 "), "{response}");
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = sidecar.child.try_wait().unwrap() {
                assert!(status.success(), "{signal}: {status}");
                break;
            }
            assert!(Instant::now() < deadline, "drain timed out for {signal}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
