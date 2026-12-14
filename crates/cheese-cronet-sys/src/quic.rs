//! Opaque Chromium net session, ABI 1. Calls on each handle must be serialized.
//! The verifier and wake context must outlive destroy, including failed creation.
use std::ffi::{c_char, c_void};

pub type Handle = *mut c_void;
#[repr(C)]
pub struct Bytes {
    pub data: *const u8,
    pub size: usize,
}
#[repr(C)]
pub struct Options {
    pub socket: usize,
    pub address: *const c_char,
    pub port: u16,
    pub host: *const c_char,
    pub context: *mut c_void,
    pub verify: unsafe extern "C" fn(*mut c_void, *const Bytes, usize) -> bool,
    pub wake: unsafe extern "C" fn(*mut c_void),
}
unsafe extern "C" {
    pub fn cheese_quic_abi() -> u32;
    pub fn cheese_quic_create(options: *const Options, adopted: *mut bool) -> Handle;
    pub fn cheese_quic_destroy(s: Handle);
    pub fn cheese_quic_ready(s: Handle) -> i32;
    pub fn cheese_quic_post(
        s: Handle,
        authority: *const c_char,
        path: *const c_char,
        names: *const *const c_char,
        values: *const *const c_char,
        count: usize,
    ) -> i32;
    pub fn cheese_quic_status(s: Handle) -> i32;
    pub fn cheese_quic_header(s: Handle, key: *const c_char, out: *mut u8, len: usize) -> i32;
    pub fn cheese_quic_open(s: Handle) -> i64;
    pub fn cheese_quic_cancel(s: Handle, id: u32);
    pub fn cheese_quic_read(s: Handle, id: u32, out: *mut u8, len: usize) -> i32;
    pub fn cheese_quic_write(s: Handle, id: u32, data: *const u8, len: usize) -> i32;
    pub fn cheese_quic_flush(s: Handle, id: u32) -> i32;
    pub fn cheese_quic_finish(s: Handle, id: u32) -> i32;
    pub fn cheese_quic_max_datagram(s: Handle) -> i32;
    pub fn cheese_quic_send(s: Handle, data: *const u8, len: usize) -> i32;
    pub fn cheese_quic_recv(s: Handle, out: *mut u8, len: usize) -> i32;
}
