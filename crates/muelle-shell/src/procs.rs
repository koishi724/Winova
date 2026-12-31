//! Reading what another process was launched with.
//!
//! Shadow mode has to say *which program* started Explorer and *how*. The
//! parent's name alone answers the first half; the command line answers the
//! second, and the difference matters: `explorer.exe "G:\x"` is a plain open,
//! while `explorer.exe /select,"G:\x\file"` is "reveal in folder" and needs a
//! different treatment.
//!
//! This is inspection, not injection: `NtQueryInformationProcess` for the PEB
//! address and `ReadProcessMemory` for the two structures that hold the
//! command line. Both only work because the target runs as the same user.

use std::{ffi::c_void, mem::size_of};

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Diagnostics::Debug::ReadProcessMemory,
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ},
    },
};
use windows::core::w;

/// `ProcessBasicInformation`: the only class this module asks for.
const PROCESS_BASIC_INFORMATION: u32 = 0;
/// `PEB.ProcessParameters` on x64. Fixed by the architecture, not by a build.
const PEB_PROCESS_PARAMETERS: usize = 0x20;
/// `RTL_USER_PROCESS_PARAMETERS.CommandLine` on x64.
const PARAMETERS_COMMAND_LINE: usize = 0x70;
/// A command line longer than this is not a command line; refuse to allocate.
const MAX_COMMAND_LINE: usize = 64 * 1024;

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: i32,
    peb_base_address: *mut c_void,
    affinity_mask: usize,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

type NtQueryInformationProcessFn =
    unsafe extern "system" fn(isize, u32, *mut c_void, u32, *mut u32) -> i32;

/// The command line of `pid`, without the trailing NUL, if it can be read.
///
/// `None` covers every ordinary failure: the process is gone, it belongs to
/// another user, it protects itself, or it has no parameters yet. A caller
/// recording evidence should write `None` as "unavailable", never as "empty".
#[must_use]
pub fn command_line(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed on both paths, and the helper only reads.
    unsafe {
        let process = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
        .ok()?;
        let line = read_command_line(process);
        let _ = CloseHandle(process);
        line
    }
}

/// Walks the PEB of an already-open process.
///
/// # Safety
/// `process` must be a handle opened with `PROCESS_VM_READ`.
unsafe fn read_command_line(process: HANDLE) -> Option<String> {
    // Resolved once per call: `ntdll` is always loaded, so this is a hash
    // lookup, and caching it would add a lock to a path that runs once per
    // offending process.
    // SAFETY: static module name; the module is a permanent part of every
    // process and stays loaded for its lifetime.
    let module = unsafe { GetModuleHandleW(w!("ntdll.dll")) }.ok()?;
    // SAFETY: the name is a NUL-terminated literal and the module is live.
    let address = unsafe { GetProcAddress(module, windows::core::s!("NtQueryInformationProcess")) }?;
    // SAFETY: `NtQueryInformationProcess` has this exact signature.
    let query: NtQueryInformationProcessFn = unsafe { std::mem::transmute(address) };

    let mut info = ProcessBasicInformation {
        exit_status: 0,
        peb_base_address: std::ptr::null_mut(),
        affinity_mask: 0,
        base_priority: 0,
        unique_process_id: 0,
        inherited_from_unique_process_id: 0,
    };
    let mut written = 0u32;
    // SAFETY: the output buffer is exactly the struct that was asked for, and
    // its size is passed alongside.
    let status = unsafe {
        query(
            process.0 as isize,
            PROCESS_BASIC_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut written,
        )
    };
    if status < 0 || info.peb_base_address.is_null() {
        return None;
    }

    let mut parameters = 0usize;
    // SAFETY: reading a pointer-sized field the target process owns; the
    // destination is a local of the same size.
    let copied = unsafe {
        ReadProcessMemory(
            process,
            info.peb_base_address.cast::<u8>().wrapping_add(PEB_PROCESS_PARAMETERS).cast(),
            (&raw mut parameters).cast(),
            size_of::<usize>(),
            None,
        )
    };
    if copied.is_err() || parameters == 0 {
        return None;
    }

    let mut command = UnicodeString {
        length: 0,
        maximum_length: 0,
        buffer: std::ptr::null(),
    };
    // SAFETY: as above, for the `UNICODE_STRING` field.
    let copied = unsafe {
        ReadProcessMemory(
            process,
            (parameters + PARAMETERS_COMMAND_LINE) as *const c_void,
            (&raw mut command).cast(),
            size_of::<UnicodeString>(),
            None,
        )
    };
    if copied.is_err() {
        return None;
    }
    let length = usize::from(command.length);
    if length == 0 || length > MAX_COMMAND_LINE || command.buffer.is_null() {
        return None;
    }

    let mut text = vec![0u16; length / 2];
    // SAFETY: the buffer holds `length` bytes of UTF-16, which is what the
    // destination holds; `length` was bounded just above.
    let copied = unsafe {
        ReadProcessMemory(
            process,
            command.buffer.cast(),
            text.as_mut_ptr().cast(),
            length,
            None,
        )
    };
    if copied.is_err() {
        return None;
    }
    // The length includes the terminating NUL when Windows wrote one.
    if text.last() == Some(&0) {
        text.pop();
    }
    Some(String::from_utf16_lossy(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_command_line() {
        let line = command_line(std::process::id());
        let line = line.expect("the test binary's own command line is readable");
        assert!(!line.is_empty(), "an empty command line means the PEB walk failed");
    }

    #[test]
    fn a_missing_process_is_not_an_error() {
        // Nothing runs with pid 4 as this user; the call must just say so.
        assert_eq!(command_line(0), None);
    }
}
