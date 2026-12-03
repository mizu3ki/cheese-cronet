//! NaiveProxy CONNECT client and server over HTTP/2 and HTTP/3.
//!
//! [`Client`] opens tunnels with Cronet. The caller provides a connected
//! socket through [`Carrier`] so it can choose how to reach the proxy, including
//! any detour. [`ClientConfig::server_name`] identifies the TLS peer and
//! [`Client::connect`] takes the final CONNECT authority.
//!
//! [`Server`] authenticates a request before invoking the caller's routing
//! callback. For HTTP/2, pass an accepted TLS stream with negotiated `h2` to
//! [`Server::serve_h2`]. For HTTP/3, give a bound UDP socket and server TLS
//! configuration to [`QuicServer::new`], then run [`QuicServer::serve`].
//!
//! # Linking
//!
//! Enable the `download-binaries` feature to link the pinned Release's static
//! Cronet library for the Cargo target. An unpacked matching bundle can be
//! supplied through `CHEESE_CRONET_LIB_DIR` in that mode. Builds with the
//! feature disabled use the pinned NaiveProxy source and its build tools.
//! Windows MSVC consumers set `-C target-feature=+crt-static`.
//!
//! # HTTP/2 client
//!
//! The dial callback reaches the proxy socket address. The proxy TLS name
//! and the tunnel destination are supplied independently.
//!
//! ```no_run
//! use std::{io, net::SocketAddr, sync::Arc, time::Duration};
//!
//! use cheese_naive::{BoxStream, Carrier, Client, ClientConfig, Credentials, Dial, DialOptions};
//! use tokio::{net::TcpStream, time::timeout};
//!
//! async fn tunnel(proxy: SocketAddr, credentials: Credentials) -> io::Result<BoxStream> {
//!     let dial: Dial<std::net::TcpStream> = Arc::new(move |options| {
//!         Box::pin(async move {
//!             let stream = timeout(options.socket_timeout, TcpStream::connect(proxy)).await??;
//!             stream.into_std()
//!         })
//!     });
//!     let client = Client::new(Carrier::Http2(dial), ClientConfig {
//!         server_name: "proxy.example".into(),
//!         port: proxy.port(),
//!         credentials,
//!         roots: None,
//!     })?;
//!     client.connect(
//!         &"origin.example:443".parse().unwrap(),
//!         DialOptions {
//!             socket_timeout: Duration::from_secs(5),
//!             handshake_timeout: Duration::from_secs(10),
//!             route_revision: None,
//!         },
//!     ).await
//! }
//! ```
//!
//! # HTTP/2 server
//!
//! Supply the routing decision in the callback, then pass each negotiated TLS
//! stream to the server. This example maps one permitted authority to a local
//! backend.
//!
//! ```no_run
//! use std::{io, net::SocketAddr};
//!
//! use cheese_naive::{BoxStream, ConnectError, Credentials, Server, TunnelStream};
//! use tokio::net::TcpStream;
//!
//! async fn serve(
//!     tls: impl TunnelStream,
//!     peer: SocketAddr,
//!     backend: SocketAddr,
//!     credentials: Credentials,
//! ) -> io::Result<()> {
//!     let server = Server::new(vec![credentials], move |request| async move {
//!         if request.target.as_str() != "origin.example:443" {
//!             return Err(ConnectError::Rejected);
//!         }
//!         let stream = TcpStream::connect(backend).await.map_err(ConnectError::Dial)?;
//!         Ok(Box::new(stream) as BoxStream)
//!     })?;
//!     server.serve_h2(tls, peer).await
//! }
//! ```

mod client;
mod padding;
mod quic;
mod server;

pub use cheese_cronet::{QuicOptions, UdpCarrier};
pub use client::{Carrier, Client, ClientConfig, Dial, DialOptions};
pub use quic::QuicServer;
pub use server::{ConnectError, ConnectRequest, Credentials, Server};

use hyper::{Uri, header::HeaderName, http::uri::Authority};
use tokio::io::{AsyncRead, AsyncWrite};

const PADDING: HeaderName = HeaderName::from_static("padding");

/// A bidirectional byte stream used by a NaiveProxy CONNECT tunnel.
pub trait TunnelStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> TunnelStream for T {}

/// An owned tunnel stream, such as a TCP socket or a routed connection.
pub type BoxStream = Box<dyn TunnelStream>;

fn valid_authority(authority: &Authority) -> bool {
    let host = authority.host();
    !host.is_empty()
        && !authority.as_str().contains('@')
        && authority.port_u16().is_some_and(|port| {
            port != 0
                || host.eq_ignore_ascii_case("sp.udp-over-tcp.arpa")
                || host.eq_ignore_ascii_case("sp.v2.udp-over-tcp.arpa")
        })
}

fn connect_authority(uri: &Uri) -> Option<Authority> {
    if uri.scheme().is_some() || uri.path_and_query().is_some() {
        return None;
    }
    uri.authority()
        .filter(|authority| valid_authority(authority))
        .cloned()
}
