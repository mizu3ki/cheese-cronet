//! C ABI used by Cheese, pinned to the SagerNet NaiveProxy submodule.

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

pub type DialCallback = unsafe extern "C" fn(*mut c_void, *const c_char, u16) -> isize;
pub type UdpDialCallback =
    unsafe extern "C" fn(*mut c_void, *const c_char, u16, *mut c_char, *mut u16, *mut u64) -> isize;
pub type UdpCloseCallback = unsafe extern "C" fn(u64);

unsafe extern "C" {
    pub fn Cronet_Engine_Create() -> *mut Engine;
    pub fn Cronet_Engine_Destroy(engine: *mut Engine);
    pub fn Cronet_EngineParams_Create() -> *mut EngineParams;
    pub fn Cronet_EngineParams_Destroy(params: *mut EngineParams);
    pub fn Cronet_EngineParams_enable_quic_set(params: *mut EngineParams, enabled: bool);
    pub fn Cronet_EngineParams_enable_http2_set(params: *mut EngineParams, enabled: bool);
    pub fn Cronet_EngineParams_experimental_options_set(
        params: *mut EngineParams,
        options: *const c_char,
    );
    pub fn Cronet_Engine_SetDialer(
        engine: *mut Engine,
        dial: Option<DialCallback>,
        context: *mut c_void,
    );
    pub fn Cronet_Engine_SetUdpDialer(
        engine: *mut Engine,
        dial: Option<UdpDialCallback>,
        context: *mut c_void,
        close: Option<UdpCloseCallback>,
    );
    pub fn Cronet_CreateCertVerifierWithRootCerts(pem: *const c_char) -> *mut c_void;
    pub fn Cronet_Engine_SetMockCertVerifierForTesting(engine: *mut Engine, verifier: *mut c_void);
    pub fn Cronet_Engine_StartWithParams(engine: *mut Engine, params: *mut EngineParams) -> c_int;
    pub fn Cronet_Engine_GetVersionString(engine: *mut Engine) -> *const c_char;
    pub fn Cronet_Engine_Shutdown(engine: *mut Engine) -> c_int;
    pub fn Cronet_Engine_GetStreamEngine(engine: *mut Engine) -> *mut StreamEngine;

    pub fn bidirectional_stream_create(
        engine: *mut StreamEngine,
        annotation: *mut c_void,
        callbacks: *const StreamCallbacks,
    ) -> *mut Stream;
    pub fn bidirectional_stream_start(
        stream: *mut Stream,
        url: *const c_char,
        priority: c_int,
        method: *const c_char,
        headers: *const Headers,
        end_of_stream: bool,
    ) -> c_int;
    pub fn bidirectional_stream_read(
        stream: *mut Stream,
        buffer: *mut c_char,
        capacity: c_int,
    ) -> c_int;
    pub fn bidirectional_stream_write(
        stream: *mut Stream,
        buffer: *const c_char,
        length: c_int,
        end_of_stream: bool,
    ) -> c_int;
    pub fn bidirectional_stream_cancel(stream: *mut Stream);
    pub fn bidirectional_stream_destroy(stream: *mut Stream) -> c_int;
}
