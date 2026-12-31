//! `IPolicyConfig`: the interface the Windows Settings app uses to point the
//! default audio endpoint at another device.
//!
//! It has no header in the Windows SDK, so `windows` does not bind it, and the
//! only way to call it is a hand-declared vtable. That declaration is not
//! written here from scratch: it is a port of the `com-policy-config` crate
//! (<https://github.com/sidit77/com-policy-config>, MIT, v0.6.0, itself a port
//! of `PolicyConfig.h`). The identifiers, the vtable order and the argument
//! types are upstream's.
//!
//! Why port instead of depend: v0.6.0 binds `windows` 0.61 while this
//! workspace is on 0.62, so depending on it compiles a second, complete copy
//! of the Windows bindings into the shell (about 20 s of build time and a
//! larger binary) for one method call. Two other differences: the share-mode
//! slots are declared as opaque pointers here rather than dragging in the
//! WinRT `Devices.Custom` namespace for a type we never pass, and only
//! `SetDefaultEndpoint` is wrapped, because it is the only method Winova
//! calls. If upstream ever ships a 0.62 build, depend on it and delete this
//! crate.
//!
//! The declaration matters more than it looks: `CPolicyConfigClient`
//! implements `IPolicyConfig` as its own interface, and the pointer the class
//! hands out for `IUnknown` carries a *different* table. Calling slot 13 there
//! lands on some other method that answers with a Win32 code rather than an
//! `HRESULT`, which reads as success and silently changes nothing. Going
//! through `CoCreateInstance::<_, IPolicyConfig>` (or `QueryInterface`) is what
//! makes the pointer the right one.

use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, Param, Result};
use windows::Win32::Media::Audio::ERole;

/// `CPolicyConfigClient`: the coclass that implements the interface.
pub const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// The interface itself.
#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IPolicyConfig(IUnknown);

impl IPolicyConfig {
    /// Points `role`'s default endpoint at the device `id`.
    ///
    /// `id` is the endpoint id `IMMDevice::GetId` returns, not a friendly name.
    ///
    /// # Safety
    /// COM has to be initialised on the calling thread, and the caller owns the
    /// apartment rules for the object.
    pub unsafe fn set_default_endpoint(
        &self,
        id: impl Param<PCWSTR>,
        role: ERole,
    ) -> Result<()> {
        // SAFETY: `self` is a live interface pointer and the vtable slot is the
        // one `PolicyConfig.h` puts `SetDefaultEndpoint` in.
        unsafe {
            (Interface::vtable(self).SetDefaultEndpoint)(
                Interface::as_raw(self),
                id.param().abi(),
                role,
            )
            .ok()
        }
    }
}

// SAFETY: The layout is the one declared below, and the class implements it.
unsafe impl Interface for IPolicyConfig {
    type Vtable = IPolicyConfig_Vtbl;
    const IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
}

/// The vtable, in the order `PolicyConfig.h` declares it. The slots above
/// `SetDefaultEndpoint` are declared for their position, not wrapped: none of
/// them is called, and two of them would need Windows features this crate does
/// not pull in.
#[repr(C)]
#[allow(non_snake_case)]
pub struct IPolicyConfig_Vtbl {
    pub base__: windows::core::IUnknown_Vtbl,
    pub GetMixFormat:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, *mut *mut core::ffi::c_void) -> HRESULT,
    pub GetDeviceFormat: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        PCWSTR,
        i32,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    pub ResetDeviceFormat: unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR) -> HRESULT,
    pub SetDeviceFormat: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        PCWSTR,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
    ) -> HRESULT,
    pub GetProcessingPeriod: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        PCWSTR,
        i32,
        *mut i64,
        *mut i64,
    ) -> HRESULT,
    pub SetProcessingPeriod:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, *mut i64) -> HRESULT,
    pub GetShareMode:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, *mut i32) -> HRESULT,
    pub SetShareMode:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, *mut i32) -> HRESULT,
    pub GetPropertyValue: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        PCWSTR,
        i32,
        *const core::ffi::c_void,
        *mut core::ffi::c_void,
    ) -> HRESULT,
    pub SetPropertyValue: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        PCWSTR,
        i32,
        *const core::ffi::c_void,
        *mut core::ffi::c_void,
    ) -> HRESULT,
    pub SetDefaultEndpoint:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    pub SetEndpointVisibility:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, i32) -> HRESULT,
}
