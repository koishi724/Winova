//! Temporary probe: drive the AppX `DelegateExecute` command with a registry
//! property bag, the way Explorer does.
//!
//! Run as `cargo run -p muelle-shell --example delegate_probe -- <progid> <file> <mode> [extra]`.

use windows::core::{BSTR, Error, GUID, HSTRING, Interface, PCWSTR, Result, implement};
use windows::Win32::Foundation::{ERROR_SUCCESS, E_INVALIDARG};
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag, IPropertyBag_Impl};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IBindCtx, IErrorLog,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, IApplicationActivationManager, IExecuteCommand,
    IInitializeCommand, IObjectWithSelection, IShellItem, IShellItemArray,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem,
};

const CLSID_FILE_TYPE_ASSOCIATION: GUID = GUID::from_u128(0xBFEC0C93_0B7D_4F2C_B09C_AFFFC4BDAE78);
const PHOTOS_AUMID: &str = "Microsoft.Windows.Photos_8wekyb3d8bbwe!App";

/// The command's registered properties, read straight from its verb key.
#[implement(IPropertyBag)]
struct RegistryBag {
    key: String,
}

impl IPropertyBag_Impl for RegistryBag_Impl {
    fn Read(
        &self,
        pszpropname: &PCWSTR,
        pvar: *mut VARIANT,
        _perrorlog: windows::core::Ref<'_, IErrorLog>,
    ) -> Result<()> {
        let Ok(name) = (unsafe { pszpropname.to_string() }) else {
            return Err(Error::from(E_INVALIDARG));
        };
        match read_string(HKEY_CLASSES_ROOT, &self.key, &name) {
            Some(value) => {
                // SAFETY: the caller owns the out-parameter, as COM documents.
                unsafe { *pvar = VARIANT::from(BSTR::from(value)) };
                Ok(())
            }
            None => {
                println!("    [bag] {name}: missing");
                Err(Error::from(E_INVALIDARG))
            }
        }
    }

    fn Write(&self, _pszpropname: &PCWSTR, _pvar: *const VARIANT) -> Result<()> {
        Err(Error::from(E_INVALIDARG))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let prog_id = &args[0];
    let file = &args[1];
    let mode = args.get(2).map(String::as_str).unwrap_or("bag");
    let extra = args.get(3).cloned().unwrap_or_default();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let item: IShellItem = unsafe {
        SHCreateItemFromParsingName(&HSTRING::from(file.as_str()), None::<&IBindCtx>).unwrap()
    };
    let items: IShellItemArray = unsafe { SHCreateShellItemArrayFromShellItem(&item).unwrap() };

    if mode.starts_with("aumid") {
        let verb = match mode {
            "aumid-empty" => HSTRING::new(),
            _ => HSTRING::from("open"),
        };
        let manager: IApplicationActivationManager =
            unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_ALL).unwrap() };
        match unsafe { manager.ActivateForFile(&HSTRING::from(PHOTOS_AUMID), &items, &verb) } {
            Ok(pid) => println!("ActivateForFile: ok pid {pid}"),
            Err(error) => println!("ActivateForFile: {error}"),
        }
        return;
    }

    let created: Result<IExecuteCommand> =
        unsafe { CoCreateInstance(&CLSID_FILE_TYPE_ASSOCIATION, None, CLSCTX_ALL) };
    let command = match created {
        Ok(command) => command,
        Err(error) => {
            println!("CoCreateInstance: {error}");
            return;
        }
    };
    println!("CoCreateInstance: ok");

    if let Ok(initialize) = command.cast::<IInitializeCommand>() {
        let name = HSTRING::from(extra.as_str());
        let bag: IPropertyBag = RegistryBag {
            key: format!("{prog_id}\\shell\\open"),
        }
        .into();
        println!("Initialize(\"{extra}\", bag):");
        match unsafe { initialize.Initialize(&name, &bag) } {
            Ok(()) => println!("  ok"),
            Err(error) => println!("  {error}"),
        }
    }

    if let Ok(selection) = command.cast::<IObjectWithSelection>() {
        match unsafe { selection.SetSelection(&items) } {
            Ok(()) => println!("SetSelection: ok"),
            Err(error) => println!("SetSelection: {error}"),
        }
    }

    let parameters = HSTRING::from(format!("\"{file}\""));
    let _ = unsafe { command.SetParameters(&parameters) };
    match unsafe { command.Execute() } {
        Ok(()) => println!("Execute: ok"),
        Err(error) => println!("Execute: {error}"),
    }
}

fn read_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let key: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let mut handle = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, PCWSTR(key.as_ptr()), None, KEY_QUERY_VALUE, &mut handle)
            != ERROR_SUCCESS
        {
            return None;
        }
    }
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut size = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            handle,
            PCWSTR(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size == 0 {
        unsafe { let _ = RegCloseKey(handle); };
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    let status = unsafe {
        RegQueryValueExW(
            handle,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(bytes.as_mut_ptr()),
            Some(&mut size),
        )
    };
    unsafe { let _ = RegCloseKey(handle); };
    if status != ERROR_SUCCESS {
        return None;
    }
    bytes.truncate(size as usize);
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}
