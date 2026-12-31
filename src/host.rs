use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::thread::JoinHandle;

use tokio::sync::{mpsc, oneshot};

use crate::qr::Qr;
use crate::server::{self, App, Timings};
use crate::session::{Remote, Sessions, random_token};
use crate::{Certificate, Config, Error, cert};

/// Settings that are not part of [`Config`].
#[derive(Default)]
pub(crate) struct Internal {
    /// Replaces the config folder derived from `app_name`.
    pub storage: Option<PathBuf>,
    pub timings: Timings,
}

/// A running server. Dropping it stops the server and frees the port.
///
/// Events queue up without limit until they are read, so read all waiting
/// events every frame.
pub struct Host {
    url: String,
    qr: Qr,
    events: mpsc::UnboundedReceiver<Remote>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Host {
    /// The address phones open, including the join token.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The QR code for [`Host::url`].
    pub fn qr(&self) -> &Qr {
        &self.qr
    }

    /// Never blocks. `None` means nothing is waiting right now.
    pub fn try_recv(&mut self) -> Option<Remote> {
        self.events.try_recv().ok()
    }

    /// Waits for the next event. Works in any async runtime.
    /// `None` means the server has stopped.
    pub async fn recv(&mut self) -> Option<Remote> {
        self.events.recv().await
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Dropping the sender ends the server, then its thread.
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host").field("url", &self.url).finish()
    }
}

pub(crate) fn start(config: Config, internal: Internal) -> Result<Host, Error> {
    let (hostname, cert, key) = match config.certificate {
        Certificate::Pem {
            hostname,
            cert,
            key,
        } => (hostname, cert, key),
        Certificate::SelfSigned => {
            let ip = match config.address {
                Some(ip) => ip,
                None => local_ip_address::local_ip().map_err(|_| Error::NoAddress)?,
            };
            let storage = match internal.storage {
                Some(storage) => storage,
                None => cert::storage(&config.app_name)?,
            };
            let (cert, key) = cert::load_or_generate(&storage, ip)?;
            let hostname = match ip {
                IpAddr::V4(ip) => ip.to_string(),
                IpAddr::V6(ip) => format!("[{ip}]"),
            };
            (hostname, cert, key)
        }
    };

    // Bind here, so errors such as "port in use" reach the caller.
    let any = match config.address {
        Some(IpAddr::V6(_)) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        _ => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    };
    let bind_error = |source| Error::Bind {
        port: config.port,
        source,
    };
    let listener = TcpListener::bind(SocketAddr::new(any, config.port)).map_err(bind_error)?;
    listener.set_nonblocking(true).map_err(bind_error)?;
    // Differs from `config.port` when that is 0.
    let port = listener.local_addr().map_err(bind_error)?.port();

    let join_token = random_token();
    let url = format!("https://{hostname}:{port}/#{join_token}");
    let (events_tx, events) = mpsc::unbounded_channel();
    let app = App {
        join_token,
        html: config.html,
        css: config.css,
        js: config.js,
        sessions: Sessions::new(events_tx, config.leave_timeout),
        timings: internal.timings,
    };

    let (stop, stop_rx) = oneshot::channel();
    let (ready_tx, ready) = std::sync::mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("remote-control".into())
        .spawn(move || server::run(listener, cert, key, app, stop_rx, ready_tx))
        .map_err(Error::Thread)?;
    let result = ready.recv().unwrap_or_else(|_| {
        Err(Error::Thread(io::Error::other(
            "the server thread stopped during setup",
        )))
    });
    if let Err(e) = result {
        let _ = thread.join();
        return Err(e);
    }

    Ok(Host {
        qr: Qr::new(&url),
        url,
        events,
        stop: Some(stop),
        thread: Some(thread),
    })
}
