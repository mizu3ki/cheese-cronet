use std::ffi::CStr;

use cheese_cronet_sys as sys;

#[test]
fn starts_and_shuts_down_the_linked_engine() {
    // The engine and parameters are created by Cronet and live through shutdown.
    unsafe {
        #[cfg(feature = "chromium-net")]
        assert_eq!(sys::quic::cheese_quic_abi(), 1);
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
