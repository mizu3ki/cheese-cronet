//! Serialized bridge to the Chromium IO sequence. A stalled read must not hold
//! the worker, since a write on this or another stream can unblock the peer.
use cheese_cronet_sys::quic as sys;
use std::{
    ffi::{CString, c_void},
    io,
    net::{SocketAddr, UdpSocket},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::oneshot;

pub(super) type Reply<T> = oneshot::Receiver<io::Result<T>>;
type Operation = Box<dyn FnMut(sys::Handle) -> bool + Send>;
enum Message {
    Submit(Operation),
    Progress,
    Stop,
}

pub(super) struct Driver {
    tx: mpsc::Sender<Message>,
    dead: Arc<AtomicBool>,
}

struct Callbacks {
    tx: mpsc::Sender<Message>,
    pending: AtomicBool,
    verifier: super::Verifier,
}

unsafe extern "C" fn verify(context: *mut c_void, chain: *const sys::Bytes, count: usize) -> bool {
    // Native buffers only live during the verifier call. No panic may unwind into C++.
    catch_unwind(AssertUnwindSafe(|| {
        let callbacks = unsafe { &*context.cast::<Callbacks>() };
        let chain = unsafe { std::slice::from_raw_parts(chain, count) };
        let certs: Vec<_> = chain
            .iter()
            .map(|der| unsafe { std::slice::from_raw_parts(der.data, der.size) })
            .collect();
        (callbacks.verifier)(&certs)
    }))
    .unwrap_or(false)
}

unsafe extern "C" fn wake(context: *mut c_void) {
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    if !callbacks.pending.swap(true, Ordering::AcqRel) {
        let _ = callbacks.tx.send(Message::Progress);
    }
}

pub(super) fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "Chromium QUIC session closed",
    )
}

pub(super) fn result(code: i32) -> io::Result<usize> {
    match code {
        -1 => Err(io::ErrorKind::WouldBlock.into()),
        ..=-2 => Err(io::ErrorKind::BrokenPipe.into()),
        _ => Ok(code as usize),
    }
}

pub(super) async fn wait<T>(reply: Reply<T>) -> io::Result<T> {
    reply.await.map_err(|_| closed())?
}

impl Driver {
    pub(super) fn start(
        socket: UdpSocket,
        peer: SocketAddr,
        host: &str,
        verifier: super::Verifier,
    ) -> io::Result<Arc<Self>> {
        let address = CString::new(peer.ip().to_string()).unwrap();
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
            || peer.port() == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid QUIC destination",
            ));
        }
        let host = CString::new(host).map_err(io::Error::other)?;
        let (tx, rx) = mpsc::channel();
        let dead = Arc::new(AtomicBool::new(false));
        let driver = Arc::new(Driver {
            tx: tx.clone(),
            dead: dead.clone(),
        });
        std::thread::Builder::new()
            .name("cronet-quic".into())
            .spawn(move || {
                // Keep the callbacks at a stable address through native teardown.
                let callbacks = Box::new(Callbacks {
                    tx,
                    pending: AtomicBool::new(false),
                    verifier,
                });
                #[cfg(unix)]
                let raw = std::os::fd::AsRawFd::as_raw_fd(&socket) as usize;
                #[cfg(windows)]
                let raw = std::os::windows::io::AsRawSocket::as_raw_socket(&socket) as usize;
                let options = sys::Options {
                    socket: raw,
                    address: address.as_ptr(),
                    port: peer.port(),
                    host: host.as_ptr(),
                    context: std::ptr::from_ref(&*callbacks).cast_mut().cast(),
                    verify,
                    wake,
                };
                let mut adopted = false;
                // Only this worker accesses the handle. Chromium reports descriptor
                // ownership even when setup fails after adoption.
                let handle = unsafe { sys::cheese_quic_create(&options, &mut adopted) };
                if adopted {
                    std::mem::forget(socket);
                }
                if !handle.is_null() {
                    drive(handle, rx, &callbacks);
                    dead.store(true, Ordering::Release);
                    unsafe {
                        sys::cheese_quic_destroy(handle);
                    }
                } else {
                    dead.store(true, Ordering::Release);
                }
            })?;
        Ok(driver)
    }

    pub(super) fn is_closed(&self) -> bool {
        self.dead.load(Ordering::Acquire)
    }

    pub(super) fn submit<T: Send + 'static>(
        &self,
        mut op: impl FnMut(sys::Handle) -> io::Result<T> + Send + 'static,
    ) -> Reply<T> {
        let (tx, rx) = oneshot::channel();
        let mut tx = Some(tx);
        let _ = self.tx.send(Message::Submit(Box::new(move |h| {
            if tx.as_ref().is_none_or(|t| t.is_closed()) {
                return true;
            }
            let result = op(h);
            if result
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
            {
                return false;
            }
            let _ = tx.take().unwrap().send(result);
            true
        })));
        rx
    }
    pub(super) fn stop(&self) {
        if !self.dead.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(Message::Stop);
        }
    }

    pub(super) fn cancel(&self, id: u32) {
        let _ = self.tx.send(Message::Submit(Box::new(move |h| {
            unsafe {
                sys::cheese_quic_cancel(h, id);
            }
            true
        })));
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn drive(handle: sys::Handle, rx: mpsc::Receiver<Message>, callbacks: &Callbacks) {
    let mut blocked: Vec<Operation> = Vec::new();
    loop {
        // The timeout only rechecks application waiters (e.g. write credit
        // recovered without an inbound packet). Chromium owns every QUIC timer.
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Message::Submit(mut op)) => {
                if !op(handle) {
                    blocked.push(op);
                }
                continue;
            }
            Ok(Message::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(Message::Progress) => callbacks.pending.store(false, Ordering::Release),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if unsafe { sys::cheese_quic_ready(handle) } < -1 {
            return;
        }
        blocked.retain_mut(|op| !op(handle));
    }
}
