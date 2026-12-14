use super::{
    Driver,
    driver::{Reply, closed, result},
    sys,
};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A raw bidirectional stream. One buffered write per stream bounds memory.
/// Shutdown closes only the write side. Dropping cancels an unfinished stream.
pub struct Stream {
    driver: Arc<Driver>,
    id: u32,
    read: Option<Reply<Vec<u8>>>,
    data: Vec<u8>,
    offset: usize,
    eof: bool,
    write: Option<Reply<()>>,
    dirty: bool,
    finishing: bool,
}
impl Stream {
    pub(super) fn new(driver: Arc<Driver>, id: u32) -> Self {
        Self {
            driver,
            id,
            read: None,
            data: Vec::new(),
            offset: 0,
            eof: false,
            write: None,
            dirty: false,
            finishing: false,
        }
    }
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(reply) = &mut self.write {
            let res = ready!(Pin::new(reply).poll(cx));
            self.write = None;
            res.map_err(|_| closed())??;
        }
        Poll::Ready(Ok(()))
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.driver.cancel(self.id);
    }
}
impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() == 0 || this.eof {
            return Poll::Ready(Ok(()));
        }
        if this.offset == this.data.len() {
            let id = this.id;
            let reply = this.read.get_or_insert_with(|| {
                let mut bytes = vec![0; 16384];
                this.driver.submit(move |h| {
                    let n = result(unsafe {
                        sys::cheese_quic_read(h, id, bytes.as_mut_ptr(), bytes.len())
                    })?;
                    bytes.truncate(n);
                    Ok(std::mem::take(&mut bytes))
                })
            });
            let res = ready!(Pin::new(reply).poll(cx));
            this.read = None;
            this.data = res.map_err(|_| closed())??;
            this.offset = 0;
            this.eof = this.data.is_empty();
        }
        let n = buf.remaining().min(this.data.len() - this.offset);
        buf.put_slice(&this.data[this.offset..this.offset + n]);
        this.offset += n;
        Poll::Ready(Ok(()))
    }
}
impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.finishing || self.driver.is_closed() {
            return Poll::Ready(Err(closed()));
        }
        ready!(self.drain(cx))?;
        let n = buf.len().min(16384);
        if n > 0 {
            self.dirty = true;
            let bytes = buf[..n].to_vec();
            let id = self.id;
            self.write = Some(self.driver.submit(move |h| {
                let sent =
                    result(unsafe { sys::cheese_quic_write(h, id, bytes.as_ptr(), bytes.len()) })?;
                if sent != bytes.len() {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                Ok(())
            }));
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        if self.dirty {
            self.dirty = false;
            let id = self.id;
            self.write = Some(
                self.driver
                    .submit(move |h| result(unsafe { sys::cheese_quic_flush(h, id) }).map(drop)),
            );
        }
        self.drain(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        if !self.finishing {
            self.finishing = true;
            let id = self.id;
            self.write = Some(
                self.driver
                    .submit(move |h| result(unsafe { sys::cheese_quic_finish(h, id) }).map(drop)),
            );
        }
        self.drain(cx)
    }
}
