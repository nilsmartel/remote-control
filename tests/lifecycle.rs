//! Drives the server with fake phones over TLS.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use remote_control::__testing::{self, Options};
use remote_control::{Config, Host, Remote};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Server {
    host: Host,
    storage: TempDir,
}

impl Server {
    fn start(leave_timeout: Duration) -> Self {
        Self::start_with(leave_timeout, Duration::from_secs(3), 0)
    }

    fn start_with(leave_timeout: Duration, liveness_timeout: Duration, port: u16) -> Self {
        let storage = tempfile::tempdir().unwrap();
        let host = host_in(storage.path(), leave_timeout, liveness_timeout, port).unwrap();
        Self { host, storage }
    }

    fn port(&self) -> u16 {
        port(&self.host)
    }

    fn token(&self) -> &str {
        self.host.url().split_once('#').unwrap().1
    }

    /// A fake phone that has not said hello yet.
    async fn socket(&self) -> Socket {
        let cert = self.storage.path().join("certs/127.0.0.1/cert.pem");
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_file(cert).unwrap())
            .unwrap();
        // The server uses ring too. Deprecated only for lacking post-quantum key exchange.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let url = format!("wss://127.0.0.1:{}/ws", self.port());
        let connector = Connector::Rustls(Arc::new(tls));
        tokio_tungstenite::connect_async_tls_with_config(url, None, true, Some(connector))
            .await
            .unwrap()
            .0
    }

    /// A fake phone that has joined. Returns its session token.
    async fn join(&self, session: Option<&str>) -> (Socket, String) {
        let mut socket = self.socket().await;
        let hello = serde_json::json!({ "token": self.token(), "session": session });
        socket.send(Message::text(hello.to_string())).await.unwrap();
        let welcome = next_text(&mut socket).await;
        let welcome: serde_json::Value = serde_json::from_str(&welcome).unwrap();
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["html"], "<p>hi</p>");
        let session = welcome["session"].as_str().unwrap().to_owned();
        (socket, session)
    }

    async fn next(&mut self) -> Remote {
        tokio::time::timeout(Duration::from_secs(5), self.host.recv())
            .await
            .expect("an event within 5 s")
            .expect("the server is running")
    }

    /// Asserts that nothing arrives for a while.
    async fn quiet(&mut self, duration: Duration) {
        if let Ok(remote) = tokio::time::timeout(duration, self.host.recv()).await {
            panic!("unexpected {remote:?}");
        }
    }
}

fn host_in(
    storage: &Path,
    leave_timeout: Duration,
    liveness_timeout: Duration,
    port: u16,
) -> Result<Host, remote_control::Error> {
    __testing::host(
        Config {
            html: "<p>hi</p>".into(),
            port,
            address: Some(LOCALHOST),
            leave_timeout,
            ..Default::default()
        },
        Options {
            storage: storage.to_owned(),
            ping_interval: liveness_timeout / 3,
            liveness_timeout,
            hello_timeout: Duration::from_millis(500),
        },
    )
}

fn port(host: &Host) -> u16 {
    let rest = host.url().strip_prefix("https://127.0.0.1:").unwrap();
    rest.split_once('/').unwrap().0.parse().unwrap()
}

/// The next text message, skipping pings.
async fn next_text(socket: &mut Socket) -> String {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a message within 5 s")
            .expect("the socket is open")
            .unwrap();
        if let Message::Text(text) = message
            && text.as_str() != r#"{"type":"ping"}"#
        {
            return text.to_string();
        }
    }
}

/// The close code the server sends, skipping everything else.
async fn close_code(socket: &mut Socket) -> Option<u16> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a message within 5 s");
        match message {
            Some(Ok(Message::Close(frame))) => return frame.map(|f| f.code.into()),
            Some(Ok(_)) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn two_phones_get_different_ids() {
    let mut server = Server::start(Duration::from_secs(30));
    let (mut a, _) = server.join(None).await;
    let Remote::Connected(first) = server.next().await else {
        panic!()
    };
    let (mut b, _) = server.join(None).await;
    let Remote::Connected(second) = server.next().await else {
        panic!()
    };
    assert_ne!(first, second);
    assert_eq!(first.to_string(), "1");

    a.send(Message::text("from a")).await.unwrap();
    assert_eq!(server.next().await, Remote::Event(first, "from a".into()));
    b.send(Message::text("from b")).await.unwrap();
    assert_eq!(server.next().await, Remote::Event(second, "from b".into()));
}

#[tokio::test]
async fn reconnecting_keeps_the_id() {
    let mut server = Server::start(Duration::from_millis(300));
    let (mut socket, session) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    socket.close(None).await.unwrap();
    assert_eq!(server.next().await, Remote::Disconnected(id));

    let (_socket, again) = server.join(Some(&session)).await;
    assert_eq!(again, session);
    assert_eq!(server.next().await, Remote::Connected(id));
    server.quiet(Duration::from_millis(600)).await;
}

#[tokio::test]
async fn leaving_is_final() {
    let mut server = Server::start(Duration::from_millis(200));
    let (mut socket, session) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    socket.close(None).await.unwrap();
    assert_eq!(server.next().await, Remote::Disconnected(id));
    assert_eq!(server.next().await, Remote::Left(id));
    server.quiet(Duration::from_millis(400)).await;

    let (_socket, new_session) = server.join(Some(&session)).await;
    assert_ne!(new_session, session);
    let Remote::Connected(new_id) = server.next().await else {
        panic!()
    };
    assert_ne!(new_id, id);
}

#[tokio::test]
async fn a_newer_connection_replaces_the_old_one() {
    let mut server = Server::start(Duration::from_millis(200));
    let (mut old, session) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    let (mut new, _) = server.join(Some(&session)).await;
    assert_eq!(server.next().await, Remote::Disconnected(id));
    assert_eq!(server.next().await, Remote::Connected(id));

    assert_eq!(close_code(&mut old).await, Some(4001));
    drop(old);
    new.send(Message::text("new")).await.unwrap();
    assert_eq!(server.next().await, Remote::Event(id, "new".into()));
    // No Disconnected or Left caused by the old socket.
    server.quiet(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_silent_phone_is_disconnected() {
    let liveness = Duration::from_millis(600);
    let mut server = Server::start_with(Duration::from_secs(30), liveness, 0);
    // Not reading means pings are never answered.
    let (_socket, _) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    let start = std::time::Instant::now();
    assert_eq!(server.next().await, Remote::Disconnected(id));
    let elapsed = start.elapsed();
    assert!(elapsed >= liveness, "{elapsed:?}");
    assert!(elapsed < liveness * 3, "{elapsed:?}");
}

#[tokio::test]
async fn a_responsive_phone_stays_connected() {
    let liveness = Duration::from_millis(600);
    let mut server = Server::start_with(Duration::from_secs(30), liveness, 0);
    let (mut socket, _) = server.join(None).await;
    let Remote::Connected(_) = server.next().await else {
        panic!()
    };
    // Reading answers the server's Ping frames.
    let reader = tokio::spawn(async move { while socket.next().await.is_some() {} });
    server.quiet(liveness * 3).await;
    reader.abort();
}

#[tokio::test]
async fn a_wrong_token_is_rejected() {
    let mut server = Server::start(Duration::from_secs(30));
    let mut socket = server.socket().await;
    let hello = r#"{"token":"wrong","session":null}"#;
    socket.send(Message::text(hello)).await.unwrap();
    assert_eq!(close_code(&mut socket).await, Some(4003));

    let mut socket = server.socket().await;
    socket.send(Message::text("not json")).await.unwrap();
    assert_eq!(close_code(&mut socket).await, Some(4003));
    server.quiet(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_missing_hello_is_closed() {
    let mut server = Server::start(Duration::from_secs(30));
    let mut socket = server.socket().await;
    // The test hello timeout is 500 ms.
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(_)) = socket.next().await {}
    });
    closed.await.expect("closed after the hello timeout");
    server.quiet(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn many_messages_arrive_in_order() {
    let mut server = Server::start(Duration::from_secs(30));
    let (mut socket, _) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    for i in 0..10_000 {
        socket.feed(Message::text(i.to_string())).await.unwrap();
    }
    socket.flush().await.unwrap();
    for i in 0..10_000 {
        assert_eq!(server.next().await, Remote::Event(id, i.to_string()));
    }
}

#[tokio::test]
async fn large_messages_are_accepted_up_to_64_kib() {
    let mut server = Server::start(Duration::from_secs(30));
    let (mut socket, _) = server.join(None).await;
    let Remote::Connected(id) = server.next().await else {
        panic!()
    };
    let large = "x".repeat(64 * 1024);
    socket.send(Message::text(large.clone())).await.unwrap();
    assert_eq!(server.next().await, Remote::Event(id, large));
    socket.send(Message::binary(vec![1, 2, 3])).await.unwrap();
    socket.send(Message::text("after")).await.unwrap();
    assert_eq!(server.next().await, Remote::Event(id, "after".into()));
}

#[tokio::test]
async fn dropping_the_host_frees_the_port() {
    let server = Server::start(Duration::from_secs(30));
    let (_socket, _) = server.join(None).await;
    let port = server.port();
    let storage = server.storage;
    drop(server.host);

    let host = host_in(
        storage.path(),
        Duration::from_secs(30),
        Duration::from_secs(3),
        port,
    )
    .expect("the port is free again");
    assert_eq!(self::port(&host), port);
}

#[tokio::test]
async fn a_used_port_is_an_error() {
    let server = Server::start(Duration::from_secs(30));
    let storage = tempfile::tempdir().unwrap();
    let result = host_in(
        storage.path(),
        Duration::from_secs(30),
        Duration::from_secs(3),
        server.port(),
    );
    assert!(matches!(result, Err(remote_control::Error::Bind { .. })));
}

#[test]
fn the_certificate_is_reused() {
    let storage = tempfile::tempdir().unwrap();
    let cert = storage.path().join("certs/127.0.0.1/cert.pem");
    let start = || host_in(storage.path(), Duration::ZERO, Duration::from_secs(3), 0);
    drop(start().unwrap());
    let first = std::fs::read_to_string(&cert).unwrap();
    drop(start().unwrap());
    assert_eq!(std::fs::read_to_string(&cert).unwrap(), first);
}

#[test]
fn an_invalid_pem_is_an_error() {
    let result = remote_control::host(Config {
        port: 0,
        certificate: remote_control::Certificate::Pem {
            hostname: "game.example".into(),
            cert: "not a certificate".into(),
            key: "not a key".into(),
        },
        ..Default::default()
    });
    assert!(matches!(result, Err(remote_control::Error::Certificate(_))));
}

#[test]
fn recv_works_without_a_runtime() {
    let mut server = Server::start(Duration::from_secs(30));
    let phone = std::thread::scope(|scope| {
        let server = &server;
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async { server.join(None).await.1 })
            })
            .join()
            .unwrap()
    });
    assert!(!phone.is_empty());
    assert!(matches!(
        block_on(server.host.recv()),
        Some(Remote::Connected(_))
    ));
}

/// A minimal executor, to show that `recv` needs no tokio runtime.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::park();
    }
}
