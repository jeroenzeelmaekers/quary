//! Reaching a server and signing in to it, with a socket in between and somebody else at its end.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

use quary_core::connection::{TlsMode, TlsSettings};

use super::tests::{FULL_SIGN_IN, MYSQL_HELLO, bytes, error};
use super::*;

/// Somebody else's idea of a server on a Unix socket, which is removed with it.
struct Pretender {
    socket: PathBuf,
    heard: JoinHandle<Vec<u8>>,
}

impl Pretender {
    fn new(serve: impl FnOnce(UnixStream) -> Vec<u8> + Send + 'static) -> Pretender {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let socket = std::env::temp_dir().join(format!("quary-{}-{number}.sock", std::process::id()));
        let listener = UnixListener::bind(&socket).unwrap();
        let heard = std::thread::spawn(move || serve(listener.accept().unwrap().0));
        Pretender { socket, heard }
    }

    /// Says `says` whatever it hears, and hears until the client is gone.
    fn saying(says: Vec<u8>) -> Pretender {
        Pretender::new(move |mut client| {
            let _ = client.write_all(&says).and_then(|()| client.shutdown(Shutdown::Write));
            let mut heard = Vec::new();
            let _ = client.read_to_end(&mut heard);
            heard
        })
    }

    fn heard(self) -> Vec<u8> {
        std::fs::remove_file(&self.socket).unwrap();
        self.heard.join().unwrap()
    }
}

const SECRET: &[u8] = b"generated-secret";

fn options(endpoint: Endpoint, mode: TlsMode) -> Options {
    let settings = TlsSettings {
        mode,
        ..TlsSettings::default()
    };
    Options {
        endpoint,
        address: None,
        user: "quary".to_owned(),
        password: Password::new(std::str::from_utf8(SECRET).unwrap()),
        database: None,
        tls: Tls::new(&settings, false).unwrap(),
        timeout: Duration::from_secs(10),
    }
}

/// The greeting of a server whose TLS somebody on the way took out, and its wish for the password.
fn stripped_of_tls() -> Vec<u8> {
    let hello = MYSQL_HELLO.replacen("7a7100ffff", "7a7100fff7", 1);
    assert_ne!(hello, MYSQL_HELLO);
    bytes(&[hello.as_str(), FULL_SIGN_IN].concat())
}

#[test]
fn a_tunnel_never_carries_a_password_that_others_could_read() {
    let through = |socket: PathBuf| Endpoint::Tunnel {
        socket,
        host: "db.example.com".to_owned(),
    };
    for (endpoint, mode, is_sent) in [
        (&through as &dyn Fn(PathBuf) -> Endpoint, TlsMode::Disable, false),
        (&through, TlsMode::Prefer, false),
        (&Endpoint::Unix, TlsMode::Disable, true),
    ] {
        let server = Pretender::saying(stripped_of_tls());
        let refused = error(connect(&options(endpoint(server.socket.clone()), mode)));
        let heard = server.heard();
        assert!(heard.windows(5).any(|part| part == b"quary"), "it began to sign in");
        assert_eq!(
            heard.windows(SECRET.len()).any(|part| part == SECRET),
            is_sent,
            "{mode:?}"
        );
        assert_eq!(matches!(refused, WireError::Refused(_)), !is_sent, "{refused}");
    }
    let server = Pretender::saying(stripped_of_tls());
    let refused = error(connect(&options(through(server.socket.clone()), TlsMode::Require)));
    assert!(refused.to_string().contains("does not accept TLS"), "{refused}");
    assert!(server.heard().is_empty());
}

#[test]
fn a_certificate_has_to_name_the_host_behind_a_tunnel() {
    let tunnel = Endpoint::Tunnel {
        socket: PathBuf::from("tunnel.sock"),
        host: "db.example.com".to_owned(),
    };
    assert_eq!(tunnel.certificate_name(), "db.example.com");
    assert_eq!(
        Endpoint::Unix(PathBuf::from("mysql.sock")).certificate_name(),
        "localhost"
    );
}

#[test]
fn signing_in_ends_at_its_deadline_however_busy_the_server_looks() {
    let server = Pretender::new(|mut client| {
        for byte in bytes(MYSQL_HELLO) {
            if client.write_all(&[byte]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Vec::new()
    });
    let slow = Options {
        timeout: Duration::from_millis(500),
        ..options(Endpoint::Unix(server.socket.clone()), TlsMode::Disable)
    };
    let started = Instant::now();
    let late = error(connect(&slow));
    assert_eq!(late.to_string(), "the server did not answer in time");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    server.heard();
}

#[test]
fn signing_in_can_be_ended_from_another_thread() {
    let server = Pretender::new(|mut client| {
        let mut heard = Vec::new();
        let _ = client.read_to_end(&mut heard);
        heard
    });
    let options = Options {
        timeout: Duration::from_secs(60),
        ..options(Endpoint::Unix(server.socket.clone()), TlsMode::Disable)
    };
    let started = Instant::now();
    let ended = connect_stoppable(&options, |closer| {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            closer.close();
        });
    });
    assert!(error(ended).is_fatal());
    assert!(started.elapsed() < Duration::from_secs(30));
    server.heard();
}
