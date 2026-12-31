#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

mod cert;
mod host;
mod qr;
mod server;
mod session;

use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

pub use host::Host;
pub use qr::Qr;
pub use session::{Remote, RemoteId};

/// Starts the server and returns once it is listening.
///
/// The server runs on its own thread until the returned [`Host`] is dropped.
pub fn host(config: Config) -> Result<Host, Error> {
    host::start(config, host::Internal::default())
}

/// Settings for [`host`].
///
/// Use `..Default::default()` for the fields you do not need.
#[derive(Debug, Clone)]
pub struct Config {
    /// Names the folder where the self-signed certificate is saved.
    pub app_name: String,
    /// Shown on the phone after it has joined. A fragment placed inside `<body>`.
    ///
    /// `<script>` tags in here do not run. Put scripts in [`Config::js`].
    pub html: String,
    /// Styles for [`Config::html`].
    pub css: String,
    /// Runs on the phone after it has joined. Call `RemoteControl.sendData(data)`
    /// to send a message to the game.
    pub js: String,
    /// Fixed, so the certificate exception and stored session stay valid.
    pub port: u16,
    /// Address to put in the QR code. `None` detects it.
    pub address: Option<IpAddr>,
    /// The TLS certificate to use.
    pub certificate: Certificate,
    /// How long a disconnected phone may take to come back before [`Remote::Left`].
    pub leave_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            app_name: "remote-control".into(),
            html: String::new(),
            css: String::new(),
            js: String::new(),
            port: 8443,
            address: None,
            certificate: Certificate::SelfSigned,
            leave_timeout: Duration::from_secs(30),
        }
    }
}

/// The certificate used for HTTPS.
///
/// Browsers only share motion data with HTTPS pages.
#[derive(Debug, Clone, Default)]
pub enum Certificate {
    /// Generated once per IP address and reused between runs.
    #[default]
    SelfSigned,
    /// Your own certificate. `hostname` is used in the QR code and must
    /// resolve to this computer's local IP address.
    Pem {
        /// The domain name in the QR code.
        hostname: String,
        /// The certificate chain, PEM encoded.
        cert: String,
        /// The private key, PEM encoded.
        key: String,
    },
}

/// Why [`host`] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The port could not be bound, usually because it is already in use.
    #[error("could not listen on port {port}: {source}")]
    Bind {
        /// The port from [`Config::port`].
        port: u16,
        /// The underlying error.
        source: io::Error,
    },
    /// This computer's local network address could not be detected.
    #[error("could not find this computer's local network address, set Config::address")]
    NoAddress,
    /// The certificate could not be generated or loaded.
    #[error("certificate problem: {0}")]
    Certificate(String),
    /// The certificate folder could not be read or written.
    #[error("could not access {}: {source}", path.display())]
    Storage {
        /// The file or folder.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// The server thread could not be started.
    #[error("could not start the server thread: {0}")]
    Thread(io::Error),
}

/// Not part of the public API. Used by this crate's tests.
#[doc(hidden)]
pub mod __testing {
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::{Config, Error, Host};

    /// Internal settings that tests can shorten.
    pub struct Options {
        /// Replaces the user's config folder.
        pub storage: PathBuf,
        /// How often the server pings.
        pub ping_interval: Duration,
        /// Silence after which a phone counts as disconnected.
        pub liveness_timeout: Duration,
        /// How long a new socket may take to send hello.
        pub hello_timeout: Duration,
    }

    /// Like [`crate::host`], with internal settings.
    pub fn host(config: Config, options: Options) -> Result<Host, Error> {
        crate::host::start(
            config,
            crate::host::Internal {
                storage: Some(options.storage),
                timings: crate::server::Timings {
                    ping_interval: options.ping_interval,
                    liveness_timeout: options.liveness_timeout,
                    hello_timeout: options.hello_timeout,
                },
            },
        )
    }
}
