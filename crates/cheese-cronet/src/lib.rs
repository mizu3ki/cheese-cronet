//! Async ownership of embedded Cronet engines and bidirectional streams.
//!
//! Start an [`Engine`] with a dialer for a connected TCP socket or a
//! [`UdpCarrier`]. Cronet owns the socket returned by a successful dial and
//! handles the HTTP/2 or HTTP/3 connection. The caller selects the route to the
//! peer and supplies the TLS host name and any custom trust roots.
//!
//! [`Engine::connect`] starts a native CONNECT stream. Wait for [`Stream::reply`]
//! to see the proxy status, then use the stream's Tokio I/O traits for tunnel
//! data. Each stream's callback state holds an engine reference. Dropping a
//! live stream requests cancellation and leaves that state alive until native
//! cleanup. The last engine reference hands shutdown to a worker so the native
//! network thread can finish its callbacks.

mod engine;
mod stream;

pub use engine::{Engine, QuicOptions, UdpCarrier};
pub use stream::{Reply, Stream};
