//! Chromium net sessions for protocols that bootstrap with an HTTP/3 POST
//! and then use raw QUIC streams and datagrams on the same connection.
mod driver;
mod stream;
use cheese_cronet_sys::quic as sys;
use driver::{Driver, closed, result, wait};
use std::{
    ffi::CString,
    io,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
};
pub use stream::Stream;

/// A synchronous certificate policy. The leaf is first, followed by the
/// intermediates in DER. Verify the intended server identity before accepting.
pub type Verifier = Arc<dyn Fn(&[&[u8]]) -> bool + Send + Sync>;

/// A live connection. The last stream or session release schedules shutdown.
#[derive(Clone)]
pub struct Session(Arc<Driver>);

fn text(value: &str) -> io::Result<CString> {
    if value.contains(['\r', '\n']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    CString::new(value).map_err(|_| io::ErrorKind::InvalidInput.into())
}

impl Session {
    /// Transfer a bound UDP socket to Chromium. The given verifier is mandatory.
    pub async fn connect(
        socket: UdpSocket,
        peer: SocketAddr,
        host: &str,
        verify: Verifier,
    ) -> io::Result<Self> {
        let driver = Driver::start(socket, peer, host, verify)?;
        wait(driver.submit(|h| result(unsafe { sys::cheese_quic_ready(h) }))).await?;
        Ok(Self(driver))
    }

    /// Send the one bootstrap request and await its response status.
    pub async fn post(
        &self,
        authority: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> io::Result<u16> {
        let authority = text(authority)?;
        let path = text(path)?;
        let mut fields = Vec::new();
        for &(k, v) in headers {
            if k.is_empty()
                || !k
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            fields.push((text(k)?, text(v)?));
        }
        wait(self.0.submit(move |h| {
            let keys: Vec<_> = fields.iter().map(|(k, _)| k.as_ptr()).collect();
            let values: Vec<_> = fields.iter().map(|(_, v)| v.as_ptr()).collect();
            result(unsafe {
                sys::cheese_quic_post(
                    h,
                    authority.as_ptr(),
                    path.as_ptr(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    keys.len(),
                )
            })
        }))
        .await?;
        let code = wait(
            self.0
                .submit(|h| result(unsafe { sys::cheese_quic_status(h) })),
        )
        .await?;
        u16::try_from(code).map_err(io::Error::other)
    }

    /// Read a bootstrap response header. An absent field returns an empty string.
    pub async fn header(&self, name: &str) -> io::Result<String> {
        let key = text(name)?;
        wait(self.0.submit(move |h| {
            let mut bytes = vec![0; 4096];
            let len = result(unsafe {
                sys::cheese_quic_header(h, key.as_ptr(), bytes.as_mut_ptr(), bytes.len())
            })?;
            bytes.truncate(len);
            String::from_utf8(bytes).map_err(io::Error::other)
        }))
        .await
    }

    /// Open a raw bidirectional stream after the application accepts the response.
    pub async fn open(&self) -> io::Result<Stream> {
        let weak = Arc::downgrade(&self.0);
        wait(self.0.submit(move |h| {
            let id = unsafe { sys::cheese_quic_open(h) };
            if id < 0 {
                return Err(result(id as i32).unwrap_err());
            }
            Ok(Stream::new(weak.upgrade().ok_or_else(closed)?, id as u32))
        }))
        .await
    }
    /// Guaranteed datagram payload size, or zero if unavailable.
    pub async fn max_datagram(&self) -> io::Result<usize> {
        wait(
            self.0
                .submit(|h| result(unsafe { sys::cheese_quic_max_datagram(h) })),
        )
        .await
    }
    /// Queue one message without an HTTP Datagram context prefix.
    pub async fn send(&self, packet: &[u8]) -> io::Result<()> {
        let bytes = packet.to_vec();
        wait(self.0.submit(move |h| {
            result(unsafe { sys::cheese_quic_send(h, bytes.as_ptr(), bytes.len()) })
        }))
        .await?;
        Ok(())
    }
    /// Receive one complete QUIC DATAGRAM.
    pub async fn recv(&self) -> io::Result<Vec<u8>> {
        let mut buf = vec![0; 65536];
        wait(self.0.submit(move |h| {
            let n = result(unsafe { sys::cheese_quic_recv(h, buf.as_mut_ptr(), buf.len()) })?;
            buf.truncate(n);
            Ok(std::mem::take(&mut buf))
        }))
        .await
    }
    /// Terminate the connection and wake outstanding operations on carrier loss.
    pub fn abort(&self) {
        self.0.stop();
    }

    /// True after the IO sequence has reported a connection error.
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
    /// Wait for the worker to exit.
    pub async fn closed(&self) -> io::Error {
        wait(
            self.0
                .submit::<()>(|_| Err(io::ErrorKind::WouldBlock.into())),
        )
        .await
        .err()
        .unwrap_or_else(closed)
    }
}
