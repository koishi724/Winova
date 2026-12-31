//! Safe RAII Winsock `AF_BTH` / `BTHPROTO_RFCOMM` stream transport for Classic
//! Bluetooth profiles (HFP-AG `0x111F`, MAP-MAS `0x1132`, PBAP-PSE `0x112F`).
//!
//! Full-duplex safety: Winsock permits concurrent `send` and `recv` on the
//! same connected `SOCKET` across threads, and `shutdown(SD_BOTH)` followed by
//! `closesocket` unblocks a waiting `recv`.

use std::io;
use std::mem::size_of;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, bail};
use windows::Win32::Devices::Bluetooth::SOCKADDR_BTH;
use windows::Win32::Networking::WinSock::{
    SD_BOTH, SEND_RECV_FLAGS, SO_RCVTIMEO, SO_SNDTIMEO, SOCK_STREAM, SOCKET, SOCKET_ERROR,
    SOL_SOCKET, WSADATA, WSAETIMEDOUT, WSAGetLastError, WSAStartup, closesocket, connect, recv,
    send, setsockopt, shutdown, socket,
};
use windows::core::GUID;

/// Bluetooth address family for Winsock (`AF_BTH`).
pub const AF_BTH: i32 = 32;
/// RFCOMM protocol identifier for Winsock (`BTHPROTO_RFCOMM`).
pub const BTHPROTO_RFCOMM: i32 = 3;

/// Hands-Free Audio Gateway service class UUID (`0x111F`).
pub const UUID_HFP_AG: GUID = GUID::from_u128(0x0000111f_0000_1000_8000_00805f9b34fb);
/// Message Access Profile - Message Access Server UUID (`0x1132`).
pub const UUID_MAP_MAS: GUID = GUID::from_u128(0x00001132_0000_1000_8000_00805f9b34fb);
/// Message Access Profile - Message Notification Server UUID (`0x1133`).
pub const UUID_MAP_MNS: GUID = GUID::from_u128(0x00001133_0000_1000_8000_00805f9b34fb);
/// Phone Book Access Profile - Phone Book Server Equipment UUID (`0x112F`).
pub const UUID_PBAP_PSE: GUID = GUID::from_u128(0x0000112f_0000_1000_8000_00805f9b34fb);

const DEFAULT_SEND_TIMEOUT_MS: u32 = 8_000;

/// Ensures `WSAStartup(0x0202, ...)` has succeeded once for this process.
pub fn ensure_wsa_started() -> anyhow::Result<()> {
    static WSA_INIT: OnceLock<i32> = OnceLock::new();
    let code = *WSA_INIT.get_or_init(|| {
        let mut wsa = WSADATA::default();
        // SAFETY: Valid mutable pointer to initialized `WSADATA`.
        unsafe { WSAStartup(0x0202, &raw mut wsa) }
    });
    if code != 0 {
        bail!("WSAStartup failed with error code {code}");
    }
    Ok(())
}

/// RAII wrapper around a connected Classic Bluetooth RFCOMM socket.
///
/// May be shared via `Arc<RfcommStream>` so one thread can block in
/// [`read_chunk`](Self::read_chunk) while another sends control frames via
/// [`write_all`](Self::write_all) or triggers [`close`](Self::close).
pub struct RfcommStream {
    sock: SOCKET,
    closed: AtomicBool,
}

// SAFETY: Winsock stream sockets support concurrent `send`, `recv`, `shutdown`,
// and `closesocket` across threads; `closed` ensures `close()` runs once.
unsafe impl Send for RfcommStream {}
unsafe impl Sync for RfcommStream {}

impl RfcommStream {
    /// Connects to a paired Classic Bluetooth device's RFCOMM service UUID.
    ///
    /// Pass `read_timeout_ms = 0` to leave `SO_RCVTIMEO` unset (blocking).
    pub fn connect(bt_addr: u64, service_uuid: GUID, read_timeout_ms: u32) -> anyhow::Result<Self> {
        ensure_wsa_started()?;

        // SAFETY: Standard Winsock `AF_BTH` RFCOMM stream socket creation.
        let sock = unsafe { socket(AF_BTH, SOCK_STREAM, BTHPROTO_RFCOMM) }
            .context("Winsock AF_BTH socket() failed")?;

        let stream = Self {
            sock,
            closed: AtomicBool::new(false),
        };

        if read_timeout_ms > 0 {
            let timeout = read_timeout_ms.to_ne_bytes();
            // SAFETY: Valid socket and 4-byte `DWORD` timeout buffer.
            let rc = unsafe { setsockopt(stream.sock, SOL_SOCKET, SO_RCVTIMEO, Some(&timeout)) };
            if rc == SOCKET_ERROR {
                let err = unsafe { WSAGetLastError() };
                bail!("setsockopt(SO_RCVTIMEO) failed with WSA error {}", err.0);
            }
        }

        let snd_timeout = DEFAULT_SEND_TIMEOUT_MS.to_ne_bytes();
        // SAFETY: Valid socket and 4-byte `DWORD` timeout buffer.
        let rc = unsafe { setsockopt(stream.sock, SOL_SOCKET, SO_SNDTIMEO, Some(&snd_timeout)) };
        if rc == SOCKET_ERROR {
            let err = unsafe { WSAGetLastError() };
            bail!("setsockopt(SO_SNDTIMEO) failed with WSA error {}", err.0);
        }

        let sa = SOCKADDR_BTH {
            addressFamily: AF_BTH as u16,
            btAddr: bt_addr,
            serviceClassId: service_uuid,
            port: 0,
        };

        // SAFETY: `sa` is initialized and `size_of::<SOCKADDR_BTH>()` matches its size.
        let rc = unsafe {
            connect(
                stream.sock,
                (&raw const sa).cast(),
                size_of::<SOCKADDR_BTH>() as i32,
            )
        };
        if rc == SOCKET_ERROR {
            let err = unsafe { WSAGetLastError() };
            bail!(
                "RFCOMM connect to {bt_addr:012X} failed with WSA error {}",
                err.0
            );
        }

        Ok(stream)
    }

    /// Writes the entire buffer to the RFCOMM stream.
    pub fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            if self.closed.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "RFCOMM stream closed",
                ));
            }
            // SAFETY: `self.sock` is valid until `close()` and `buf` is valid for reading.
            let sent = unsafe { send(self.sock, buf, SEND_RECV_FLAGS(0)) };
            if sent == SOCKET_ERROR {
                let err = unsafe { WSAGetLastError() };
                return Err(map_wsa_error(err));
            }
            if sent == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "RFCOMM send returned 0 bytes",
                ));
            }
            buf = &buf[sent as usize..];
        }
        Ok(())
    }

    /// Reads up to `buf.len()` bytes from the RFCOMM stream.
    ///
    /// Returns `Ok(0)` on graceful peer close, or `ErrorKind::TimedOut` when
    /// `SO_RCVTIMEO` expires.
    pub fn read_chunk(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.closed.load(Ordering::Acquire) {
            return Ok(0);
        }
        // SAFETY: `self.sock` is valid until `close()` and `buf` is valid for writing.
        let n = unsafe { recv(self.sock, buf, SEND_RECV_FLAGS(0)) };
        if n == SOCKET_ERROR {
            let err = unsafe { WSAGetLastError() };
            return Err(map_wsa_error(err));
        }
        Ok(n.max(0) as usize)
    }

    /// Reads exactly `buf.len()` bytes, returning `UnexpectedEof` if the peer
    /// closes the stream early.
    pub fn read_exact(&self, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read_chunk(buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RFCOMM stream closed before read_exact finished",
                ));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    /// Shuts down and closes the underlying socket at most once.
    pub fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            // SAFETY: Called at most once for our owned socket handle.
            unsafe {
                let _ = shutdown(self.sock, SD_BOTH);
                let _ = closesocket(self.sock);
            }
        }
    }
}

impl Drop for RfcommStream {
    fn drop(&mut self) {
        self.close();
    }
}

fn map_wsa_error(err: windows::Win32::Networking::WinSock::WSA_ERROR) -> io::Error {
    if err == WSAETIMEDOUT {
        io::Error::new(io::ErrorKind::TimedOut, "RFCOMM operation timed out")
    } else {
        io::Error::from_raw_os_error(err.0)
    }
}
