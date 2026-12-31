//! Which speakers exist, which one Windows plays to, and pointing it at
//! another one.
//!
//! Switching the default device has no documented API. The Settings app
//! itself calls `IPolicyConfig`, an interface that is not in any SDK header;
//! it is declared here by hand, with the vtable order every tool that does
//! this relies on. It is an ordinary cross-process COM call — no injection,
//! no hooks — but Microsoft promises nothing about it, so every call is
//! checked and the caller must be able to fall back.

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::{
            DEVICE_STATE_ACTIVE, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ,
                StructuredStorage::PROPVARIANT,
            },
            Variant::VT_LPWSTR,
        },
    },
    core::PWSTR,
};

/// Role the default is set for: the plain "multimedia" one, as the taskbar's
/// own volume flyout does.
const ERENDER_MULTIMEDIA: ERole = ERole(1);

/// One output device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Every active output device, the default first.
#[must_use]
pub fn outputs() -> Vec<Output> {
    let mut list = Vec::new();
    // SAFETY: COM is initialized on this thread (the dock's UI thread); every
    // interface and string obtained here is released before returning.
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) else {
            return list;
        };
        let Ok(default_id) = default_id(&enumerator) else {
            return list;
        };
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return list;
        };
        let Ok(count) = collection.GetCount() else {
            return list;
        };
        for index in 0..count {
            let Ok(device) = collection.Item(index) else {
                continue;
            };
            let Ok(id) = device_id(&device) else {
                continue;
            };
            list.push(Output {
                name: friendly_name(&device).unwrap_or_else(|| "Speakers".to_owned()),
                default: id == default_id,
                id,
            });
        }
    }
    list.sort_by(|a, b| b.default.cmp(&a.default).then(a.name.cmp(&b.name)));
    list
}

/// Makes `id` the default output device. `false` if Windows would not have it.
///
/// `IPolicyConfig` has no SDK header, so it is not in `windows` either; the
/// declaration lives in the workspace's `policy-config` crate. Asking for that
/// interface by name is the whole trick: the class implements it separately
/// from `IUnknown`, and calling the table hanging off the `IUnknown` pointer
/// reaches a different method that answers with a Win32 code instead of an
/// `HRESULT`.
#[must_use]
pub fn set_default(id: &str) -> bool {
    use policy_config::{IPolicyConfig, POLICY_CONFIG_CLIENT};
    use windows::core::PCWSTR;

    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let name = PCWSTR(wide.as_ptr());
    // SAFETY: COM is initialised on this thread, `wide` outlives every call,
    // and the object is released when `config` is dropped.
    unsafe {
        let Ok(config) = CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        else {
            return false;
        };
        // All three roles, as the Settings app does: leaving one behind makes
        // the old device answer for communications.
        (0..3).all(|role| config.set_default_endpoint(name, ERole(role)).is_ok())
    }
}

/// The id of the current default output device.
fn default_id(enumerator: &IMMDeviceEnumerator) -> windows::core::Result<String> {
    // SAFETY: Plain queries on a live COM object.
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(eRender, ERENDER_MULTIMEDIA)?;
        device_id(&device)
    }
}

fn device_id(device: &windows::Win32::Media::Audio::IMMDevice) -> windows::core::Result<String> {
    // SAFETY: `GetId` hands over a string the caller frees.
    unsafe {
        let raw: PWSTR = device.GetId()?;
        let mut length = 0;
        while *raw.0.add(length) != 0 {
            length += 1;
        }
        let id = String::from_utf16_lossy(std::slice::from_raw_parts(raw.0, length));
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(id)
    }
}

fn friendly_name(device: &windows::Win32::Media::Audio::IMMDevice) -> Option<String> {
    // SAFETY: The property store and the value it returns are released here.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let value: PROPVARIANT = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        if value.Anonymous.Anonymous.vt != VT_LPWSTR {
            return None;
        }
        let raw = value.Anonymous.Anonymous.Anonymous.pwszVal;
        if raw.is_null() {
            return None;
        }
        let mut length = 0;
        while *raw.0.add(length) != 0 {
            length += 1;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(
            raw.0, length,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    // Only one test may touch the default endpoint: the harness runs tests in
    // parallel threads, and two of them switching at once makes whichever runs
    // second see a state the first one just changed.
    static DEFAULT: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Switches to the other device and back: proves the call really moves the
    /// default, not just that it returns success.
    #[test]
    fn switching_to_another_device_takes_effect() {
        let _serial = DEFAULT.lock().unwrap_or_else(|error| error.into_inner());
        // SAFETY: COM is initialised and torn down on this test's thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let before = outputs();
            let current = before.iter().find(|device| device.default).cloned();
            let other = before.iter().find(|device| !device.default).cloned();
            if let (Some(current), Some(other)) = (current, other) {
                let switched = set_default(&other.id);
                let after = outputs();
                let now = after
                    .iter()
                    .find(|device| device.default)
                    .map(|device| device.name.clone());
                println!("switching to {:?} -> {switched}", other.name);
                println!("default is now {now:?}");
                // Always put it back, whatever happened.
                let restored = set_default(&current.id);
                println!("restored {:?} -> {restored}", current.name);
                assert!(switched, "SetDefaultEndpoint refused the switch");
                assert_eq!(now.as_deref(), Some(other.name.as_str()));
                assert!(restored, "could not put the original device back");
            } else {
                println!("only one output device on this machine");
            }
            CoUninitialize();
        }
    }

    #[test]
    fn setting_the_default_to_itself_works() {
        let _serial = DEFAULT.lock().unwrap_or_else(|error| error.into_inner());
        // SAFETY: COM is initialised and torn down on this test's thread, and
        // no other thread touches these objects.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let outputs = outputs();
            if let Some(current) = outputs.iter().find(|device| device.default) {
                assert!(
                    set_default(&current.id),
                    "IPolicyConfig refused the device it already uses"
                );
            }
            CoUninitialize();
        }
    }
}
