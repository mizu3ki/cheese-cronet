use std::{
    ffi::{CStr, c_char},
    future::poll_fn,
    io,
    pin::Pin,
    ptr::NonNull,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};

use cheese_cronet_sys as sys;
use futures_util::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::Engine;

const BUFFER: usize = 16 * 1024;

/// Response to an HTTP/2 or HTTP/3 CONNECT request.
#[derive(Clone, Copy)]
pub struct Reply {
    /// Proxy HTTP status, or zero if Cronet reports an unexpected protocol or
    /// the response has no parseable status.
    pub status: u16,
    /// The proxy acknowledged the Naive padding header.
    pub padding: bool,
}

struct State {
    inner: Mutex<Inner>,
    reply: AtomicWaker,
    read: AtomicWaker,
    write: AtomicWaker,
    _engine: Arc<Engine>,
}

struct Inner {
    reply: Option<Reply>,
    terminal: Option<i32>,
    abandoned: bool,
    read_buffer: Box<[u8; BUFFER]>,
    read_pending: bool,
    read_offset: usize,
    read_count: usize,
    read_eof: bool,
    write_buffer: Vec<u8>,
    write_pending: bool,
    write_ended: bool,
}

/// A CONNECT stream with independent read and write buffers.
pub struct Stream {
    raw: NonNull<sys::Stream>,
    state: Arc<State>,
}

// The native read, write, cancel and destroy entry points enqueue network-thread work.
// Rust poll methods and Drop have exclusive access to the handle.
unsafe impl Send for Stream {}

impl Engine {
    /// Starts a CONNECT request with the supplied headers.
    ///
    /// Success means the native stream accepted the request. Use [`Stream::reply`]
    /// to check the HTTP status before writing tunnel data.
    pub fn connect(self: &Arc<Self>, url: &CStr, headers: &[(&CStr, &CStr)]) -> io::Result<Stream> {
        let state = Arc::new(State {
            inner: Mutex::new(Inner {
                reply: None,
                terminal: None,
                abandoned: false,
                read_buffer: Box::new([0; BUFFER]),
                read_pending: false,
                read_offset: 0,
                read_count: 0,
                read_eof: false,
                write_buffer: Vec::new(),
                write_pending: false,
                write_ended: false,
            }),
            reply: AtomicWaker::new(),
            read: AtomicWaker::new(),
            write: AtomicWaker::new(),
            _engine: self.clone(),
        });
        let native_engine = self.stream_engine();
        if native_engine.is_null() {
            return Err(io::Error::other("Cronet stream engine unavailable"));
        }
        let annotation = Arc::into_raw(state.clone());
        let raw = unsafe {
            sys::bidirectional_stream_create(
                native_engine,
                annotation.cast_mut().cast(),
                &CALLBACKS,
            )
        };
        let Some(raw) = NonNull::new(raw) else {
            unsafe { drop(Arc::from_raw(annotation)) };
            return Err(io::Error::other("Cronet stream creation failed"));
        };
        let mut headers: Vec<_> = headers
            .iter()
            .map(|(key, value)| sys::Header {
                key: key.as_ptr(),
                value: value.as_ptr(),
            })
            .collect();
        let native_headers = sys::Headers {
            count: headers.len(),
            capacity: headers.len(),
            headers: headers.as_mut_ptr(),
        };
        let result = unsafe {
            sys::bidirectional_stream_start(
                raw.as_ptr(),
                url.as_ptr(),
                3,
                c"CONNECT".as_ptr(),
                &native_headers,
                false,
            )
        };
        if result != 0 {
            // A synchronous Start rejection posts no callbacks.
            unsafe { destroy(raw.as_ptr()) };
            return Err(io::Error::other(format!(
                "Cronet stream start failed ({result})"
            )));
        }
        Ok(Stream { raw, state })
    }
}

impl Stream {
    /// Waits for CONNECT response headers.
    ///
    /// Check [`Reply::status`] for successful CONNECT or a proxy error response.
    /// A stream that terminates without response headers returns an I/O error.
    pub async fn reply(&mut self) -> io::Result<Reply> {
        poll_fn(|cx| {
            self.state.reply.register(cx.waker());
            let inner = self.state.inner.lock().unwrap();
            if let Some(reply) = inner.reply {
                Poll::Ready(Ok(reply))
            } else if let Some(error) = inner.terminal {
                Poll::Ready(Err(native_error(error)))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let mut inner = self.state.inner.lock().unwrap();
        if inner.terminal.is_some() {
            // The terminal callback always has its own reference while running.
            unsafe { destroy(self.raw.as_ptr()) };
        } else {
            inner.abandoned = true;
            // Cancel only queues work. Holding the lock prevents the terminal
            // callback from destroying the handle before this call.
            unsafe { sys::bidirectional_stream_cancel(self.raw.as_ptr()) };
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if output.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.state.read.register(cx.waker());
        let mut inner = self.state.inner.lock().unwrap();
        if inner.read_offset < inner.read_count {
            let count = output.remaining().min(inner.read_count - inner.read_offset);
            output.put_slice(&inner.read_buffer[inner.read_offset..inner.read_offset + count]);
            inner.read_offset += count;
            return Poll::Ready(Ok(()));
        }
        if let Some(terminal) = inner.terminal {
            return Poll::Ready(if terminal == 0 {
                Ok(())
            } else {
                Err(native_error(terminal))
            });
        }
        if inner.read_eof {
            return Poll::Ready(Ok(()));
        }
        if !inner.read_pending && inner.reply.is_some() {
            let accepted = unsafe {
                sys::bidirectional_stream_read(
                    self.raw.as_ptr(),
                    inner.read_buffer.as_mut_ptr().cast(),
                    BUFFER as i32,
                )
            };
            if accepted == 0 {
                return Poll::Ready(Err(io::Error::other("Cronet rejected read")));
            }
            inner.read_pending = true;
        }
        Poll::Pending
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.state.write.register(cx.waker());
        let mut inner = self.state.inner.lock().unwrap();
        if let Some(code) = inner.terminal {
            return Poll::Ready(Err(native_error(code)));
        }
        if inner.write_ended {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if inner.write_pending || inner.reply.is_none() {
            return Poll::Pending;
        }
        let count = BUFFER.min(bytes.len());
        inner.write_buffer.clear();
        inner.write_buffer.extend_from_slice(&bytes[..count]);
        enqueue_write(self.raw, &mut inner, false)?;
        Poll::Ready(Ok(count))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.state.write.register(cx.waker());
        let inner = self.state.inner.lock().unwrap();
        match inner.terminal {
            Some(code) if code != 0 => Poll::Ready(Err(native_error(code))),
            Some(_) => Poll::Ready(Ok(())),
            None if inner.write_pending => Poll::Pending,
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        self.state.write.register(cx.waker());
        let mut inner = self.state.inner.lock().unwrap();
        if inner.terminal.is_some() || inner.write_ended {
            return Poll::Ready(Ok(()));
        }
        inner.write_buffer.clear();
        enqueue_write(self.raw, &mut inner, true)?;
        inner.write_ended = true;
        Poll::Pending
    }
}

fn enqueue_write(raw: NonNull<sys::Stream>, inner: &mut Inner, end: bool) -> io::Result<()> {
    let accepted = unsafe {
        sys::bidirectional_stream_write(
            raw.as_ptr(),
            inner.write_buffer.as_ptr().cast(),
            inner.write_buffer.len() as i32,
            end,
        )
    };
    if accepted == 0 {
        return Err(io::Error::other("Cronet rejected write"));
    }
    inner.write_pending = true;
    Ok(())
}

fn native_error(code: i32) -> io::Error {
    let kind = match code {
        0 => io::ErrorKind::BrokenPipe,
        -102 => io::ErrorKind::ConnectionRefused,
        -101 => io::ErrorKind::ConnectionReset,
        -7 | -118 => io::ErrorKind::TimedOut,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("Cronet stream ended ({code})"))
}

unsafe fn state(raw: *mut sys::Stream) -> Arc<State> {
    unsafe {
        let annotation = (*raw).annotation.cast::<State>();
        Arc::increment_strong_count(annotation);
        Arc::from_raw(annotation)
    }
}

unsafe fn destroy(raw: *mut sys::Stream) {
    unsafe {
        let annotation = (*raw).annotation.cast::<State>();
        sys::bidirectional_stream_destroy(raw);
        drop(Arc::from_raw(annotation));
    }
}

unsafe extern "C" fn ready_callback(_: *mut sys::Stream) {}

unsafe extern "C" fn headers_callback(
    raw: *mut sys::Stream,
    headers: *const sys::Headers,
    protocol: *const c_char,
) {
    let state = unsafe { state(raw) };
    let protocol = unsafe { CStr::from_ptr(protocol) }.to_bytes();
    let headers = unsafe { &*headers };
    let list = if headers.count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(headers.headers, headers.count) }
    };
    let mut reply = Reply {
        status: 0,
        padding: false,
    };
    if matches!(protocol, b"h2" | b"quic/1+spdy/3") {
        for header in list {
            let name = unsafe { CStr::from_ptr(header.key) }.to_bytes();
            let value = unsafe { CStr::from_ptr(header.value) }.to_bytes();
            if name == b":status" {
                reply.status = std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
            } else if name == b"padding" {
                reply.padding = !value.is_empty();
            }
        }
    }
    state.inner.lock().unwrap().reply = Some(reply);
    state.reply.wake();
    state.read.wake();
    state.write.wake();
}

unsafe extern "C" fn read_callback(raw: *mut sys::Stream, _: *mut c_char, count: i32) {
    let state = unsafe { state(raw) };
    {
        let mut inner = state.inner.lock().unwrap();
        inner.read_pending = false;
        inner.read_offset = 0;
        inner.read_count = usize::try_from(count).unwrap_or(0).min(BUFFER);
        inner.read_eof = count <= 0;
    }
    state.read.wake();
}

unsafe extern "C" fn write_callback(raw: *mut sys::Stream, _: *const c_char) {
    let state = unsafe { state(raw) };
    state.inner.lock().unwrap().write_pending = false;
    state.write.wake();
}

unsafe extern "C" fn trailers_callback(_: *mut sys::Stream, _: *const sys::Headers) {}

unsafe extern "C" fn succeeded_callback(raw: *mut sys::Stream) {
    unsafe { terminal(raw, 0) };
}

unsafe extern "C" fn failed_callback(raw: *mut sys::Stream, error: i32) {
    unsafe { terminal(raw, error) };
}

unsafe extern "C" fn canceled_callback(raw: *mut sys::Stream) {
    unsafe { terminal(raw, -3) };
}

unsafe fn terminal(raw: *mut sys::Stream, code: i32) {
    let state = unsafe { state(raw) };
    let abandoned = {
        let mut inner = state.inner.lock().unwrap();
        inner.terminal = Some(code);
        inner.abandoned
    };
    if abandoned {
        unsafe { destroy(raw) };
    }
    state.reply.wake();
    state.read.wake();
    state.write.wake();
}

static CALLBACKS: sys::StreamCallbacks = sys::StreamCallbacks {
    ready: ready_callback,
    headers: headers_callback,
    read: read_callback,
    written: write_callback,
    trailers: trailers_callback,
    succeeded: succeeded_callback,
    failed: failed_callback,
    canceled: canceled_callback,
};
