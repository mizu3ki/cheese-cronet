//! NaiveProxy CONNECT client and server over HTTP/2 and HTTP/3.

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
