//! C ABI used by Cheese, pinned to the SagerNet NaiveProxy submodule.
//!
//! The declarations follow the pinned [Cronet C header] and
//! [bidirectional stream header]. Use the matching static library for the
//! Cargo target and keep all native handle and callback lifetimes intact.
//!
//! # Cargo features
//!
//! - `download-binaries` (default) links the static library from the pinned
//!   GitHub release for Cargo's target. Set `CHEESE_CRONET_LIB_DIR` to use a
//!   matching unpacked bundle without downloading it.
//!
//! Disabling default features builds the library from the pinned NaiveProxy
//! submodule in a repository checkout. Windows MSVC requires
//! `-C target-feature=+crt-static` in either mode. See the [build guide] for
//! supported targets and build configuration.
//!
//! # Safety
//!
//! Native handles have a single owner. Keep the engine alive while its streams
//! are active or have destruction pending on the network thread. Stream
//! callbacks run on that thread. Keep the callback table, its context and any
//! in-flight buffers valid until Cronet has finished using them. Callbacks
//! must return without unwinding across the C ABI.
//!
//! [Cronet C header]: https://github.com/SagerNet/naiveproxy/blob/467414d80e1158e1a98dbd8b5b315ea860ec30f8/src/components/cronet/native/include/cronet_c.h
//! [bidirectional stream header]: https://github.com/SagerNet/naiveproxy/blob/467414d80e1158e1a98dbd8b5b315ea860ec30f8/src/components/grpc_support/include/bidirectional_stream_c.h
//! [build guide]: https://github.com/mizu3ki/cheese-cronet#link-the-released-library

use std::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub struct Engine {
    _private: [u8; 0],
}

#[repr(C)]
pub struct EngineParams {
    _private: [u8; 0],
}

#[repr(C)]
pub struct StreamEngine {
    _private: [u8; 0],
}

#[repr(C)]
pub struct Stream {
    pub object: *mut c_void,
    pub annotation: *mut c_void,
}

#[repr(C)]
pub struct Header {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
pub struct Headers {
    pub count: usize,
    pub capacity: usize,
    pub headers: *mut Header,
}

#[repr(C)]
pub struct StreamCallbacks {
    pub ready: unsafe extern "C" fn(*mut Stream),
    pub headers: unsafe extern "C" fn(*mut Stream, *const Headers, *const c_char),
    pub read: unsafe extern "C" fn(*mut Stream, *mut c_char, c_int),
    pub written: unsafe extern "C" fn(*mut Stream, *const c_char),
    pub trailers: unsafe extern "C" fn(*mut Stream, *const Headers),
    pub succeeded: unsafe extern "C" fn(*mut Stream),
    pub failed: unsafe extern "C" fn(*mut Stream, c_int),
    pub canceled: unsafe extern "C" fn(*mut Stream),
}

/// Dials the supplied IP literal and port. Return an owned connected socket
/// handle on success or a negative Chromium network error on failure.
pub type DialCallback = unsafe extern "C" fn(*mut c_void, *const c_char, u16) -> isize;

/// Supplies an owned UDP carrier socket. The callback receives writable slots
/// for the local address, local port and close-notification ID. The address
/// buffer holds 46 bytes, including the terminating NUL.
pub type UdpDialCallback =
    unsafe extern "C" fn(*mut c_void, *const c_char, u16, *mut c_char, *mut u16, *mut u64) -> isize;

/// Reports the close of a UDP socket associated with a nonzero ID.
pub type UdpCloseCallback = unsafe extern "C" fn(u64);

/// Borrowed DER certificate bytes supplied to a Hysteria 2 verifier.
#[repr(C)]
pub struct HysteriaCertificate {
    pub data: *const u8,
    pub size: usize,
}

/// Verifies a server certificate chain in leaf-first order against a DNS name or IP address.
/// The NUL-terminated name, chain array, and DER bytes are valid only during the call.
pub type HysteriaVerifyCallback =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const HysteriaCertificate, usize) -> bool;

unsafe extern "C" {
    /// Creates an engine owned by the caller.
    pub fn Cronet_Engine_Create() -> *mut Engine;

    /// Configures TLS for a dedicated Hysteria 2 engine before it starts.
    ///
    /// # Safety
    ///
    /// Pass a live unstarted engine. Each array must be valid for its supplied length.
    /// Pass both PEM pointers as NUL-terminated strings or both as null. Cronet copies
    /// these inputs during the call. If a verifier is supplied, keep its context valid
    /// through engine shutdown and return without unwinding.
    pub fn CheeseHysteria_SetTls(
        engine: *mut Engine,
        ech: *const u8,
        ech_size: usize,
        groups: *const u16,
        group_count: usize,
        ciphers: *const u16,
        cipher_count: usize,
        certificate: *const c_char,
        private_key: *const c_char,
        verify: Option<HysteriaVerifyCallback>,
        context: *mut c_void,
        disable_sni: bool,
    ) -> bool;

    /// Releases an engine.
    ///
    /// # Safety
    ///
    /// Pass a live, owned engine exactly once. Its streams must be retired.
    /// Complete shutdown on a thread other than the engine's network thread.
    pub fn Cronet_Engine_Destroy(engine: *mut Engine);

    /// Creates an engine parameter object owned by the caller.
    pub fn Cronet_EngineParams_Create() -> *mut EngineParams;

    /// Releases the parameter object.
    ///
    /// # Safety
    ///
    /// Pass a live, owned parameter object exactly once, after any call using it returns.
    pub fn Cronet_EngineParams_Destroy(params: *mut EngineParams);

    /// Selects whether the engine can use QUIC.
    ///
    /// # Safety
    ///
    /// Pass a live parameter object with exclusive access for the call.
    pub fn Cronet_EngineParams_enable_quic_set(params: *mut EngineParams, enabled: bool);

    /// Selects whether the engine can use HTTP/2.
    ///
    /// # Safety
    ///
    /// Pass a live parameter object with exclusive access for the call.
    pub fn Cronet_EngineParams_enable_http2_set(params: *mut EngineParams, enabled: bool);

    /// Copies a JSON string containing Cronet experimental options.
    ///
    /// # Safety
    ///
    /// Pass a live parameter object with exclusive access and a readable,
    /// NUL-terminated string for the duration of the call.
    pub fn Cronet_EngineParams_experimental_options_set(
        params: *mut EngineParams,
        options: *const c_char,
    );

    /// Installs the TCP dial callback before startup.
    ///
    /// # Safety
    ///
    /// Pass a live engine before starting it. The callback and any state it
    /// accesses through `context` must be safe to use on Cronet's worker threads
    /// for as long as a call can be pending. Cronet takes ownership of sockets
    /// the callback returns successfully.
    pub fn Cronet_Engine_SetDialer(
        engine: *mut Engine,
        dial: Option<DialCallback>,
        context: *mut c_void,
    );

    /// Installs the UDP dial and close callbacks before startup.
    ///
    /// # Safety
    ///
    /// Pass a live engine before starting it. Keep both callbacks and the
    /// state they access valid for all pending dials and close notifications.
    /// The dial callback must stay within its output buffers and relinquish
    /// ownership of sockets it returns successfully.
    pub fn Cronet_Engine_SetUdpDialer(
        engine: *mut Engine,
        dial: Option<UdpDialCallback>,
        context: *mut c_void,
        close: Option<UdpCloseCallback>,
    );

    /// Creates a certificate verifier from PEM roots.
    ///
    /// # Safety
    ///
    /// Pass a readable, NUL-terminated PEM string. A non-null result is owned
    /// by the caller until passed to [`Cronet_Engine_SetMockCertVerifierForTesting`].
    pub fn Cronet_CreateCertVerifierWithRootCerts(pem: *const c_char) -> *mut c_void;

    /// Transfers a custom certificate verifier to the engine before startup.
    ///
    /// # Safety
    ///
    /// Pass a live engine before starting it and a uniquely owned native
    /// verifier of the correct type, such as one created from PEM roots.
    pub fn Cronet_Engine_SetMockCertVerifierForTesting(engine: *mut Engine, verifier: *mut c_void);

    /// Starts the engine using the given settings.
    ///
    /// # Safety
    ///
    /// Pass a live engine and parameter object valid for the call. Complete
    /// dialer and verifier setup before starting.
    pub fn Cronet_Engine_StartWithParams(engine: *mut Engine, params: *mut EngineParams) -> c_int;

    /// Returns the borrowed, NUL-terminated Cronet version string.
    ///
    /// # Safety
    ///
    /// Pass a live engine and leave the returned string owned by Cronet.
    pub fn Cronet_Engine_GetVersionString(engine: *mut Engine) -> *const c_char;

    /// Stops the engine and waits for native network cleanup.
    ///
    /// # Safety
    ///
    /// Pass a live engine after retiring its streams. Call from outside the
    /// native network thread, with the state needed by outstanding callbacks
    /// still valid.
    pub fn Cronet_Engine_Shutdown(engine: *mut Engine) -> c_int;

    /// Gets the stream engine borrowed from a started Cronet engine.
    ///
    /// # Safety
    ///
    /// Pass a live, started engine. Use the returned handle only while the
    /// engine is running. Cronet owns the handle.
    pub fn Cronet_Engine_GetStreamEngine(engine: *mut Engine) -> *mut StreamEngine;

    /// Creates a caller-owned native stream.
    ///
    /// # Safety
    ///
    /// Keep the stream engine and callback table valid until native
    /// destruction completes. If callbacks access `annotation`, the caller
    /// must keep its backing state valid for every callback that uses it.
    pub fn bidirectional_stream_create(
        engine: *mut StreamEngine,
        annotation: *mut c_void,
        callbacks: *const StreamCallbacks,
    ) -> *mut Stream;

    /// Starts a request on the stream.
    ///
    /// # Safety
    ///
    /// Pass a live stream that has yet to start. The URL, method, and all
    /// header names and values must be readable, NUL-terminated strings. A
    /// non-null header array must contain `count` valid entries for the call.
    pub fn bidirectional_stream_start(
        stream: *mut Stream,
        url: *const c_char,
        priority: c_int,
        method: *const c_char,
        headers: *const Headers,
        end_of_stream: bool,
    ) -> c_int;
    /// Queues a read into the caller's buffer.
    ///
    /// # Safety
    ///
    /// Pass a live, ready stream with no other read in flight. Keep the buffer
    /// valid for exclusive native writes of up to `capacity` bytes until the
    /// matching completion callback or a terminal callback.
    pub fn bidirectional_stream_read(
        stream: *mut Stream,
        buffer: *mut c_char,
        capacity: c_int,
    ) -> c_int;
    /// Queues a write from the caller's buffer.
    ///
    /// # Safety
    ///
    /// Pass a live stream ready for writes. Keep the `length` bytes readable
    /// and unchanged until the matching completion callback or a terminal
    /// callback.
    pub fn bidirectional_stream_write(
        stream: *mut Stream,
        buffer: *const c_char,
        length: c_int,
        end_of_stream: bool,
    ) -> c_int;
    /// Requests asynchronous stream cancellation.
    ///
    /// # Safety
    ///
    /// Pass a live stream. Keep the callback state and pending buffers valid
    /// while native work can still complete.
    pub fn bidirectional_stream_cancel(stream: *mut Stream);

    /// Queues destruction on the engine's network thread.
    ///
    /// # Safety
    ///
    /// Pass the owned stream exactly once. Stop using its handle after this
    /// call and keep the engine and callback table alive until native
    /// destruction completes.
    pub fn bidirectional_stream_destroy(stream: *mut Stream) -> c_int;
}
