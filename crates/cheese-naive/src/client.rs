use std::{ffi::CString, future::Future, io, net::TcpStream, pin::Pin, sync::Arc, time::Duration};

use cheese_cronet::{Engine, QuicOptions, UdpCarrier};
use hyper::http::uri::Authority;
use tokio::{runtime::Handle, sync::Mutex};
use url::Host;

use crate::{BoxStream, Credentials, padding, valid_authority};

/// An async callback providing the socket that Cronet should use to reach the proxy.
///
/// Apply [`DialOptions::socket_timeout`] to any resolution and dialing performed
/// by the callback. Cronet can request another socket as it opens connections.
pub type Dial<T> =
    Arc<dyn Fn(DialOptions) -> Pin<Box<dyn Future<Output = io::Result<T>> + Send>> + Send + Sync>;

/// Carrier used between the client and its NaiveProxy server.
#[derive(Clone)]
pub enum Carrier {
    /// HTTP/2 through a connected TCP socket.
    Http2(Dial<TcpStream>),
    /// HTTP/3 through a connected UDP socket and its forwarding task.
    Http3(Dial<UdpCarrier>, QuicOptions),
}

/// Time limits and connection-pool identity supplied by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialOptions {
    /// Budget for establishing the lower connection.
    pub socket_timeout: Duration,
    /// Additional budget for the proxy handshake and CONNECT response.
    pub handshake_timeout: Duration,
    /// Change this value when the lower route changes to retire the old connection pool.
    pub route_revision: Option<u64>,
}

/// TLS identity, trust, and credentials for the proxy server.
pub struct ClientConfig {
    /// Name used for TLS and the proxy URL.
    pub server_name: String,
    /// Port presented to Cronet for the proxy connection.
    pub port: u16,
    /// Proxy authentication credentials.
    pub credentials: Credentials,
    /// Optional PEM trust roots.
    pub roots: Option<Arc<[u8]>>,
}

/// A NaiveProxy outbound that obtains its network sockets from the caller.
///
/// Tunnels with equal [`DialOptions`] reuse the current engine. Changing the
/// route revision opens a new engine for subsequent tunnels. Existing streams
/// keep an engine reference so they can finish on the route that opened them.
pub struct Client {
    lower: Carrier,
    config: ClientConfig,
    host: String,
    url: CString,
    authorization: CString,
    pool: Mutex<Option<(DialOptions, Arc<Engine>)>>,
}

impl Client {
    /// Creates an outbound; the underlying engine starts on first use.
    pub fn new(lower: Carrier, config: ClientConfig) -> io::Result<Self> {
        let host = match config.server_name.parse::<std::net::Ipv6Addr>() {
            Ok(ip) => Host::Ipv6(ip),
            Err(_) => Host::parse(&config.server_name).map_err(io::Error::other)?,
        };
        if config.port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zero NaiveProxy server port",
            ));
        }
        let url =
            CString::new(format!("https://{host}:{}/", config.port)).map_err(io::Error::other)?;
        let authorization =
            CString::new(config.credentials.authorization()).map_err(io::Error::other)?;
        Ok(Self {
            lower,
            config,
            url,
            authorization,
            host: host.to_string().trim_matches(['[', ']']).to_owned(),
            pool: Mutex::new(None),
        })
    }

    async fn engine(&self, options: DialOptions) -> io::Result<Arc<Engine>> {
        let mut pool = self.pool.lock().await;
        if let Some((previous, engine)) = pool.as_ref()
            && *previous == options
        {
            return Ok(engine.clone());
        }
        let runtime = Handle::current();
        let lower = self.lower.clone();
        let host = self.host.clone();
        let port = self.config.port;
        let roots = self.config.roots.clone();
        let engine = tokio::task::spawn_blocking(move || match lower {
            Carrier::Http2(dial) => Engine::start(&host, port, roots.as_deref(), move || {
                runtime.block_on(dial(options))
            }),
            Carrier::Http3(dial, quic) => {
                Engine::start_quic(&host, port, roots.as_deref(), quic, move || {
                    runtime.block_on(dial(options))
                })
            }
        })
        .await
        .map_err(io::Error::other)??;
        *pool = Some((options, engine.clone()));
        Ok(engine)
    }

    /// Opens a CONNECT tunnel. The caller may pass a UDP-over-TCP service authority.
    ///
    /// A successful result means the proxy accepted CONNECT. The socket and
    /// handshake budgets together bound the wait for its response headers.
    pub async fn connect(&self, target: &Authority, options: DialOptions) -> io::Result<BoxStream> {
        if !valid_authority(target) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Naive CONNECT authority",
            ));
        }
        let authority = CString::new(target.as_str()).map_err(io::Error::other)?;
        let engine = self.engine(options).await?;
        let padding = CString::new(padding::header(16, 32)).expect("ASCII padding");
        let mut headers = vec![
            (c"-connect-authority", authority.as_c_str()),
            (c"proxy-authorization", self.authorization.as_c_str()),
            (c"Padding", padding.as_c_str()),
        ];
        if matches!(self.lower, Carrier::Http3(..)) {
            headers.push((c"-force-quic", c"true"));
        }
        let mut tunnel = engine.connect(&self.url, &headers)?;
        let budget = options
            .socket_timeout
            .saturating_add(options.handshake_timeout);
        let reply = tokio::time::timeout(budget, tunnel.reply()).await??;
        match reply.status {
            200 => Ok(Box::new(padding::Padded::new(tunnel, reply.padding))),
            status => {
                let kind = match status {
                    401 | 403 | 407 => io::ErrorKind::PermissionDenied,
                    504 => io::ErrorKind::TimedOut,
                    _ => io::ErrorKind::ConnectionRefused,
                };
                Err(io::Error::new(
                    kind,
                    format!("Naive CONNECT returned status {status}"),
                ))
            }
        }
    }
}
