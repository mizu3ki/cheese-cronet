use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_void},
    io,
    net::{IpAddr, Ipv4Addr, TcpStream, UdpSocket},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
};

use cheese_cronet_sys as sys;
use tokio::task::AbortHandle;

type Dial = dyn Fn() -> io::Result<TcpStream> + Send + Sync;
type UdpDial = dyn Fn() -> io::Result<UdpCarrier> + Send + Sync;

static NEXT_DIAL: AtomicUsize = AtomicUsize::new(1);
static DIALS: LazyLock<Mutex<HashMap<usize, Arc<Peer>>>> = LazyLock::new(Mutex::default);
static NEXT_SOCKET: AtomicU64 = AtomicU64::new(1);
static UDP_RELAYS: LazyLock<Mutex<HashMap<u64, AbortHandle>>> = LazyLock::new(Mutex::default);

/// A connected native UDP socket and its forwarding task.
pub struct UdpCarrier {
    /// Socket transferred to Cronet.
    pub socket: UdpSocket,
    /// Forwarder that lives for as long as Cronet owns the socket.
    pub relay: AbortHandle,
}

/// QUIC transport parameters for the proxy connection.
#[derive(Clone, Debug, Default)]
pub struct QuicOptions {
    /// Chromium QUIC congestion-control tag. An empty string selects its default.
    pub algorithm: &'static str,
    /// Initial QUIC session flow-control window, in bytes.
    pub session_window: Option<u32>,
}

/// One Cronet engine. Streams hold the engine alive through native cleanup.
pub struct Engine {
    raw: NonNull<sys::Engine>,
    dial: usize,
    started: bool,
}

// Cronet owns the network thread. Calls on the started engine used here are thread-safe.
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

impl Engine {
    /// Starts an HTTP/2 engine using the supplied TCP dialer.
    ///
    /// The dialer can be called on Cronet's worker threads for each connection
    /// the engine needs. Returning a connected socket transfers ownership to
    /// Cronet. The `host` identifies the proxy for TLS checks, and `port`
    /// matches incoming dial requests. The supplied socket determines the route.
    pub fn start(
        host: &str,
        port: u16,
        roots: Option<&[u8]>,
        dial: impl Fn() -> io::Result<TcpStream> + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        Self::start_with(host, port, roots, Carrier::Tcp(Box::new(dial)))
    }

    /// Starts an HTTP/3 engine using the supplied QUIC datagram path.
    ///
    /// Return a connected UDP socket for every successful dial. Cronet takes
    /// the socket and the wrapper aborts the associated relay when Cronet
    /// reports that the socket has closed.
    pub fn start_quic(
        host: &str,
        port: u16,
        roots: Option<&[u8]>,
        options: QuicOptions,
        dial: impl Fn() -> io::Result<UdpCarrier> + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        Self::start_with(host, port, roots, Carrier::Udp(Box::new(dial), options))
    }

    fn start_with(
        host: &str,
        port: u16,
        roots: Option<&[u8]>,
        carrier: Carrier,
    ) -> io::Result<Arc<Self>> {
        if host.is_empty()
            || !host.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':')
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Cronet proxy host",
            ));
        }
        let options = experimental_options(host, &carrier)?;
        let quic = matches!(carrier, Carrier::Udp(..));
        let raw = NonNull::new(unsafe { sys::Cronet_Engine_Create() })
            .ok_or_else(|| io::Error::other("Cronet engine creation failed"))?;
        let id = NEXT_DIAL.fetch_add(1, Ordering::Relaxed);
        let mut engine = Self {
            raw,
            dial: id,
            started: false,
        };
        // Worker callbacks keep an opaque token. Late dials can fail safely after shutdown.
        DIALS.lock().unwrap().insert(
            id,
            Arc::new(Peer {
                address: host.parse().ok(),
                port,
                carrier,
            }),
        );
        engine.initialize(roots, quic, &options)?;
        engine.started = true;
        Ok(Arc::new(engine))
    }

    fn initialize(&self, roots: Option<&[u8]>, quic: bool, options: &CStr) -> io::Result<()> {
        let raw = self.raw.as_ptr();
        unsafe {
            if let Some(roots) = roots {
                let roots = CString::new(roots).map_err(io::Error::other)?;
                let verifier = sys::Cronet_CreateCertVerifierWithRootCerts(roots.as_ptr());
                if verifier.is_null() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid Cronet trust roots",
                    ));
                }
                sys::Cronet_Engine_SetMockCertVerifierForTesting(raw, verifier);
            }
            let context = self.dial as *mut c_void;
            if quic {
                sys::Cronet_Engine_SetUdpDialer(raw, Some(dial_udp), context, Some(close_udp));
            } else {
                sys::Cronet_Engine_SetDialer(raw, Some(dial_socket), context);
            }
            let params = NonNull::new(sys::Cronet_EngineParams_Create())
                .ok_or_else(|| io::Error::other("Cronet engine parameter creation failed"))?;
            sys::Cronet_EngineParams_enable_quic_set(params.as_ptr(), quic);
            sys::Cronet_EngineParams_enable_http2_set(params.as_ptr(), !quic);
            sys::Cronet_EngineParams_experimental_options_set(params.as_ptr(), options.as_ptr());
            let result = sys::Cronet_Engine_StartWithParams(raw, params.as_ptr());
            sys::Cronet_EngineParams_Destroy(params.as_ptr());
            if result != 0 {
                return Err(io::Error::other(format!(
                    "Cronet engine start failed ({result})"
                )));
            }
        }
        Ok(())
    }

    pub(super) fn stream_engine(&self) -> *mut sys::StreamEngine {
        unsafe { sys::Cronet_Engine_GetStreamEngine(self.raw.as_ptr()) }
    }
}

struct RetiredEngine(NonNull<sys::Engine>, bool);

// The shutdown worker exclusively owns the retired handle.
unsafe impl Send for RetiredEngine {}

impl RetiredEngine {
    fn shutdown(self) {
        unsafe {
            if self.1 {
                sys::Cronet_Engine_Shutdown(self.0.as_ptr());
            }
            sys::Cronet_Engine_Destroy(self.0.as_ptr());
        }
    }
}

static SHUTDOWN: LazyLock<mpsc::Sender<RetiredEngine>> = LazyLock::new(|| {
    let (send, receive) = mpsc::channel::<RetiredEngine>();
    std::thread::Builder::new()
        .name("cheese-cronet-shutdown".into())
        .spawn(move || {
            for engine in receive {
                engine.shutdown();
            }
        })
        .expect("start Cronet shutdown worker");
    send
});

impl Drop for Engine {
    fn drop(&mut self) {
        DIALS.lock().unwrap().remove(&self.dial);
        // A native callback can release the last reference, so shut down off its thread.
        let _ = SHUTDOWN.send(RetiredEngine(self.raw, self.started));
    }
}

struct Peer {
    address: Option<IpAddr>,
    port: u16,
    carrier: Carrier,
}

enum Carrier {
    Tcp(Box<Dial>),
    Udp(Box<UdpDial>, QuicOptions),
}

fn experimental_options(host: &str, carrier: &Carrier) -> io::Result<CString> {
    // Chromium retains the TLS name while Cheese resolves and dials the proxy.
    let mut options = serde_json::json!({
        "HostResolverRules": { "host_resolver_rules": format!("MAP {host} 127.0.0.1, MAP * ~NOTFOUND") },
        "HTTP2Options": { "session_max_recv_window_size": 134217728, "initial_window_size": 67108864 }
    });
    if let Carrier::Udp(_, quic) = carrier {
        options["QUIC"] = serde_json::json!({
            "connection_options": quic.algorithm,
            "initial_stream_recv_window_size": 6 * 1024 * 1024,
            "initial_session_recv_window_size": quic.session_window.unwrap_or(15 * 1024 * 1024)
        });
    }
    CString::new(options.to_string()).map_err(io::Error::other)
}

fn lookup_peer(context: *mut c_void, address: &CStr, port: u16) -> Result<Arc<Peer>, isize> {
    let address = address
        .to_str()
        .ok()
        .and_then(|address| address.parse::<IpAddr>().ok());
    let peer = DIALS
        .lock()
        .ok()
        .and_then(|peers| peers.get(&(context as usize)).cloned())
        .ok_or(-104isize)?;
    if peer.port != port
        || !address
            .is_some_and(|address| address == Ipv4Addr::LOCALHOST || Some(address) == peer.address)
    {
        return Err(-109); // ERR_ADDRESS_UNREACHABLE
    }
    Ok(peer)
}

unsafe extern "C" fn dial_socket(context: *mut c_void, address: *const c_char, port: u16) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let peer = match lookup_peer(context, unsafe { CStr::from_ptr(address) }, port) {
            Ok(peer) => peer,
            Err(code) => return code,
        };
        let Carrier::Tcp(dial) = &peer.carrier else {
            return -104;
        };
        match dial() {
            Ok(socket) => raw_socket(socket),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => -118,
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => -102,
            _ => -104,
        }
    }))
    .unwrap_or(-104)
}

unsafe extern "C" fn dial_udp(
    context: *mut c_void,
    address: *const c_char,
    port: u16,
    out_address: *mut c_char,
    out_port: *mut u16,
    out_id: *mut u64,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let peer = match lookup_peer(context, unsafe { CStr::from_ptr(address) }, port) {
            Ok(peer) => peer,
            Err(code) => return code,
        };
        let Carrier::Udp(dial, _) = &peer.carrier else {
            return -104;
        };
        let Ok(carrier) = dial() else { return -104 };
        let Ok(address) = carrier.socket.local_addr() else {
            carrier.relay.abort();
            return -104;
        };
        let text = CString::new(address.ip().to_string()).expect("IP address");
        let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
        UDP_RELAYS.lock().unwrap().insert(id, carrier.relay);
        // Cronet supplies an INET6_ADDRSTRLEN buffer and two valid output slots.
        unsafe {
            let bytes = text.as_bytes_with_nul();
            std::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), out_address, bytes.len());
            *out_port = address.port();
            *out_id = id;
        }
        raw_socket(carrier.socket)
    }))
    .unwrap_or(-104)
}

unsafe extern "C" fn close_udp(id: u64) {
    if let Ok(mut relays) = UDP_RELAYS.lock()
        && let Some(relay) = relays.remove(&id)
    {
        relay.abort();
    }
}

#[cfg(unix)]
fn raw_socket(socket: impl std::os::fd::IntoRawFd) -> isize {
    socket.into_raw_fd() as isize
}

#[cfg(windows)]
fn raw_socket(socket: impl std::os::windows::io::IntoRawSocket) -> isize {
    socket.into_raw_socket() as isize
}
