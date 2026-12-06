use std::{ffi::CStr, ptr};

use cheese_cronet_sys as sys;

#[test]
fn starts_and_shuts_down_the_linked_engine() {
    // The engine and parameters are created by Cronet and live through shutdown.
    unsafe {
        let engine = sys::Cronet_Engine_Create();
        assert!(!engine.is_null());
        let params = sys::Cronet_EngineParams_Create();
        assert!(!params.is_null());
        sys::Cronet_EngineParams_enable_http2_set(params, true);
        assert_eq!(sys::Cronet_Engine_StartWithParams(engine, params), 0);
        sys::Cronet_EngineParams_Destroy(params);
        let version = sys::Cronet_Engine_GetVersionString(engine);
        assert!(!version.is_null());
        assert_eq!(CStr::from_ptr(version).to_bytes(), b"154.0.8037.49");
        assert_eq!(sys::Cronet_Engine_Shutdown(engine), 0);
        sys::Cronet_Engine_Destroy(engine);
    }
}

#[test]
fn configures_hysteria_tls_on_the_linked_engine() {
    let groups = [0x001du16]; // X25519
    let ciphers = [0x1302u16]; // TLS_AES_256_GCM_SHA384
    // All options are copied before the engine starts. No callback outlives the test.
    unsafe {
        let engine = sys::Cronet_Engine_Create();
        assert!(!engine.is_null());
        assert!(sys::CheeseHysteria_SetTls(
            engine,
            ptr::null(),
            0,
            groups.as_ptr(),
            groups.len(),
            ciphers.as_ptr(),
            ciphers.len(),
            ptr::null(),
            ptr::null(),
            None,
            ptr::null_mut(),
            true,
        ));
        sys::Cronet_Engine_Destroy(engine);
    }
}
