//! The named pipe the panel talks to.
//!
//! One pipe instance per connection, byte mode, blocking reads. The protocol
//! itself lives in `service`, so this module stays a thin wrapper over four
//! Win32 calls.

use std::fs::File;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{FALSE, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::core::{HRESULT, HSTRING};

/// Both ends hard-code this name.
pub const PIPE_NAME: &str = r"\\.\pipe\winova-index";

/// Send and receive buffers. Generous: a response is a few kilobytes at most,
/// but a larger buffer costs nothing and removes one class of stall.
const BUFFER: u32 = 64 * 1024;

/// `ERROR_PIPE_CONNECTED` (535): a client connected between `CreateNamedPipeW`
/// and `ConnectNamedPipe`, which Win32 reports as a non-zero error code even
/// though the connection succeeded.
const ERROR_PIPE_CONNECTED_HR: HRESULT = HRESULT::from_win32(535);

/// Descriptor for the pipe: SYSTEM and Administrators get full access;
/// Authenticated Users (`AU`) get read/write (replacing `WD` Everyone so
/// anonymous/untrusted accounts cannot query the file index).
const SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";

/// The listening end. Wraps an [`OwnedHandle`] so a failed `accept` closes the
/// pipe instance cleanly instead of leaking kernel handles.
pub struct Server {
    handle: OwnedHandle,
}

impl Server {
    /// Create one pipe instance and hand it back after a client connects.
    ///
    /// # Errors
    ///
    /// If the instance cannot be created, which normally means another process
    /// already owns the name.
    pub fn create() -> Result<Self> {
        let name = HSTRING::from(PIPE_NAME);
        let (security, descriptor) = pipe_security()?;
        // SAFETY: plain call with a valid name and a descriptor the kernel
        // copies; the returned handle is checked before it is used.
        let handle = unsafe {
            CreateNamedPipeW(
                &name,
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER,
                BUFFER,
                0,
                Some(&security),
            )
        };
        // The kernel made its own copy; this allocation is ours to free either
        // way, so a failed create cannot leak it on every retry.
        // SAFETY: `descriptor` came from LocalAlloc and is freed exactly once.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
        if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
            return Err(
                anyhow::Error::from(std::io::Error::last_os_error()).context("CreateNamedPipeW"),
            );
        }
        // SAFETY: `handle` is valid and uniquely owned by this `Server`.
        let owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        Ok(Self { handle: owned })
    }

    /// Block until a client connects, then return the connection as a `File`.
    ///
    /// # Errors
    ///
    /// If the connection fails, which on a healthy pipe means the server is
    /// shutting down.
    pub fn accept(self) -> Result<File> {
        let raw = HANDLE(self.handle.as_raw_handle());
        // SAFETY: `raw` is live for this call; `self.handle` closes it on error.
        if let Err(error) = unsafe { ConnectNamedPipe(raw, None) }
            && error.code() != ERROR_PIPE_CONNECTED_HR
        {
            return Err(error.into());
        }
        Ok(File::from(self.handle))
    }
}

/// Build the descriptor the pipe is created with.
fn pipe_security() -> Result<(SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR)> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `SDDL` is a valid constant and `descriptor` is a local
    // out-parameter that the API fills with a LocalAlloc'd, self-relative
    // descriptor owned by the caller.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(SDDL),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .context("ConvertStringSecurityDescriptorToSecurityDescriptorW")?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: FALSE,
    };
    Ok((attributes, descriptor))
}
