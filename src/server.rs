use std::net::TcpListener;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum_server::accept::NoDelayAcceptor;
use axum_server::tls_rustls::{RustlsAcceptor, RustlsConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, timeout};

use crate::Error;
use crate::session::{Accepted, CLOSE_REJECTED, Sessions};

/// Largest message a phone may send.
const MAX_MESSAGE_SIZE: usize = 64 * 1024;

static PAGE: LazyLock<String> =
    LazyLock::new(|| include_str!("page.html").replace("/* page.js */", include_str!("page.js")));

/// Internal timings, shortened in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timings {
    pub ping_interval: Duration,
    pub liveness_timeout: Duration,
    pub hello_timeout: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(1),
            liveness_timeout: Duration::from_secs(3),
            hello_timeout: Duration::from_secs(5),
        }
    }
}

/// Shared by all requests.
pub(crate) struct App {
    pub join_token: String,
    pub html: String,
    pub css: String,
    pub js: String,
    pub sessions: Arc<Sessions>,
    pub timings: Timings,
}

/// Runs the server on the current thread until `stop` resolves or its sender
/// is dropped. Reports whether setup succeeded through `ready`.
pub(crate) fn run(
    listener: TcpListener,
    cert: String,
    key: String,
    app: App,
    stop: oneshot::Receiver<()>,
    ready: SyncSender<Result<(), Error>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = ready.send(Err(Error::Thread(e)));
            return;
        }
    };
    // Dropping the runtime afterwards ends every connection and timer.
    runtime.block_on(async move {
        let tls = match RustlsConfig::from_pem(cert.into_bytes(), key.into_bytes()).await {
            Ok(tls) => tls,
            Err(e) => {
                let _ = ready.send(Err(Error::Certificate(e.to_string())));
                return;
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let server = match axum_server::from_tcp(listener) {
            Ok(server) => server,
            Err(source) => {
                let _ = ready.send(Err(Error::Bind { port, source }));
                return;
            }
        };
        let router = Router::new()
            .route("/", get(page))
            .route("/ws", any(upgrade))
            .with_state(Arc::new(app));
        let server = server
            .acceptor(RustlsAcceptor::new(tls).acceptor(NoDelayAcceptor::new()))
            .serve(router.into_make_service());
        let _ = ready.send(Ok(()));
        tokio::select! {
            result = server => {
                if let Err(e) = result {
                    tracing::error!("remote-control server stopped: {e}");
                }
            }
            _ = stop => {}
        }
    });
}

async fn page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        PAGE.as_str(),
    )
        .into_response()
}

async fn upgrade(State(app): State<Arc<App>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(MAX_MESSAGE_SIZE)
        .max_frame_size(MAX_MESSAGE_SIZE)
        .on_upgrade(move |socket| handle_socket(socket, app))
}

#[derive(Deserialize)]
struct Hello {
    token: String,
    session: Option<String>,
}

#[derive(Serialize)]
struct Welcome<'a> {
    r#type: &'static str,
    session: &'a str,
    html: &'a str,
    css: &'a str,
    js: &'a str,
}

async fn handle_socket(mut socket: WebSocket, app: Arc<App>) {
    let Ok(Some(hello)) = timeout(app.timings.hello_timeout, read_hello(&mut socket)).await else {
        return;
    };
    let hello = match serde_json::from_str::<Hello>(&hello) {
        Ok(hello) if hello.token == app.join_token => hello,
        _ => {
            close(&mut socket, CLOSE_REJECTED).await;
            return;
        }
    };

    let Accepted {
        token,
        generation,
        close: mut replaced,
    } = app.sessions.connect(hello.session.as_deref());
    let welcome = serde_json::to_string(&Welcome {
        r#type: "welcome",
        session: &token,
        html: &app.html,
        css: &app.css,
        js: &app.js,
    })
    .expect("welcome serializes");

    if socket.send(Message::Text(welcome.into())).await.is_ok() {
        serve(&mut socket, &app, &token, generation, &mut replaced).await;
    }
    app.sessions.disconnect(&token, generation);
}

/// The first text message, which must be the hello.
async fn read_hello(socket: &mut WebSocket) -> Option<String> {
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            Message::Text(text) => return Some(text.to_string()),
            Message::Close(_) => return None,
            _ => {}
        }
    }
    None
}

/// Passes messages on until the socket closes, goes quiet or is replaced.
async fn serve(
    socket: &mut WebSocket,
    app: &App,
    token: &str,
    generation: u64,
    replaced: &mut oneshot::Receiver<u16>,
) {
    let timings = app.timings;
    let mut ping = tokio::time::interval_at(
        Instant::now() + timings.ping_interval,
        timings.ping_interval,
    );
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_seen = Instant::now();

    loop {
        tokio::select! {
            message = socket.recv() => {
                // Any frame is a sign of life.
                last_seen = Instant::now();
                match message {
                    Some(Ok(Message::Text(text))) => {
                        app.sessions.event(token, generation, text.to_string());
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                    // Binary messages are ignored.
                    Some(Ok(_)) => {}
                }
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > timings.liveness_timeout {
                    return;
                }
                // The text ping lets the page notice a dead server. The Ping
                // frame is answered by the browser and lets us notice a dead phone.
                let text = Message::Text(r#"{"type":"ping"}"#.into());
                if socket.send(text).await.is_err()
                    || socket.send(Message::Ping(Default::default())).await.is_err()
                {
                    return;
                }
            }
            code = &mut *replaced => {
                if let Ok(code) = code {
                    close(socket, code).await;
                }
                return;
            }
        }
    }
}

async fn close(socket: &mut WebSocket, code: u16) {
    let frame = CloseFrame {
        code,
        reason: Default::default(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}
