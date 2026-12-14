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
//!
//! # Cargo features
//!
//! - `chromium-net` enables raw QUIC sessions and requires native ABI 1.
//! - `download-binaries` (default) enables the prebuilt Cronet library through
//!   `cheese-cronet-sys`. Disable default features to build Cronet from the
//!   pinned NaiveProxy submodule in a repository checkout.
//!
//! See the [build guide] for offline builds, supported targets, and Windows
//! MSVC linking flags.
//!
//! # Open an HTTP/2 CONNECT stream
//!
//! Start the engine with the proxy's TLS name and a dial callback for its
//! socket address. Check the CONNECT status before exchanging tunnel data.
//! The [`cheese-naive` crate] adds NaiveProxy authentication and padding to
//! this lower-level API.
//!
//! ```no_run
//! use std::{
//!     ffi::{CStr, CString},
//!     io,
//!     net::{SocketAddr, TcpStream},
//!     time::Duration,
//! };
//!
//! use cheese_cronet::{Engine, Stream};
//! use tokio::time::timeout;
//!
//! async fn tunnel(proxy: SocketAddr, authorization: &CStr) -> io::Result<Stream> {
//!     let engine = Engine::start("proxy.example", proxy.port(), None, move || {
//!         TcpStream::connect_timeout(&proxy, Duration::from_secs(5))
//!     })?;
//!     let url = CString::new(format!("https://proxy.example:{}/", proxy.port()))
//!         .map_err(io::Error::other)?;
//!     let mut stream = engine.connect(
//!         &url,
//!         &[
//!             (c"-connect-authority", c"origin.example:443"),
//!             (c"proxy-authorization", authorization),
//!         ],
//!     )?;
//!     let reply = timeout(Duration::from_secs(10), stream.reply()).await??;
//!     if reply.status != 200 {
//!         return Err(io::Error::other(format!("CONNECT returned {}", reply.status)));
//!     }
//!     Ok(stream)
//! }
//! ```
//!
//! [build guide]: https://github.com/mizu3ki/cheese-cronet#link-the-released-library
//! [`cheese-naive` crate]: https://docs.rs/cheese-naive

mod engine;
mod stream;

pub use engine::{Engine, QuicOptions, UdpCarrier};
pub use stream::{Reply, Stream};

#[cfg(feature = "chromium-net")]
pub mod quic;
