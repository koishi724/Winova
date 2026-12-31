//! `--probe`: why the MFT enumeration came back empty.
//!
//! The service treats "zero records" as a successful scan, so a volume that
//! refuses to enumerate looks exactly like an empty disk. This command prints
//! the raw facts instead: elevation, the volume handle, the USN journal state,
//! the `FSCTL_ENUM_USN_DATA` result, the first records decoded by hand, and
//! what the library plus [`muelle_index::read_volume`] make of the same volume.
//!
//! Nothing here writes anything. It exists to localise a fault, not to fix it.

use std::mem::size_of;
use std::time::Instant;

use anyhow::{Result, bail};
use windows::Win32::Foundation::{CloseHandle, ERROR_HANDLE_EOF, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, MFT_ENUM_DATA_V1, USN_JOURNAL_DATA_V0,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::HSTRING;

/// Same buffer the service uses, so the probe exercises the same ioctl shape.
const BUFFER_BYTES: usize = 4 << 20;

/// How many records to print verbatim.
const SAMPLES: usize = 8;

/// Diagnose one volume.
///
/// # Errors
///
/// Only on a malformed drive letter; every Win32 failure is reported as output
/// rather than as an error, because the failure *is* the finding.
pub fn run(letter: char) -> Result<()> {
    if !letter.is_ascii_alphabetic() {
        bail!("需要一个盘符，例如 --probe C");
    }
    let letter = letter.to_ascii_uppercase();
    let label = format!("{letter}:");

    println!("== winova-index 探针：{label} ==");
    println!("提权：{}", describe_elevation());

    let handle = match open_volume(letter) {
        Ok(handle) => {
            println!("卷句柄：正常");
            handle
        }
        Err(error) => {
            println!("卷句柄：失败 {error:#}");
            println!("结论：无法打开卷，MFT 路径必然降级为目录遍历。");
            return Ok(());
        }
    };

    report_journal(handle);
    let raw = enum_volume(handle, 2, 3);
    report_raw(&raw);
    report_library(handle, letter, &label);

    // SAFETY: the handle came from CreateFileW and is closed exactly once.
    unsafe {
        let _ = CloseHandle(handle);
    }
    Ok(())
}

fn describe_elevation() -> String {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo-handle needs no closing and the token pointer is local.
    if let Err(error) = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } {
        return format!("无法读取令牌（{error}）");
    }
    let mut info = TOKEN_ELEVATION::default();
    let mut written = 0_u32;
    // SAFETY: `info` is a local of exactly the size passed.
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut info as *mut _ as _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut written,
        )
    };
    // SAFETY: `token` is a real handle owned by this function.
    unsafe {
        let _ = CloseHandle(token);
    }
    match result {
        Ok(()) if info.TokenIsElevated != 0 => "已提权".to_owned(),
        Ok(()) => "未提权（读 MFT 会被拒绝）".to_owned(),
        Err(error) => format!("查询失败（{error}）"),
    }
}

fn open_volume(letter: char) -> Result<HANDLE> {
    let path = format!(r"\\.\{letter}:");
    // SAFETY: a well-formed device path; the call only reads the string.
    let handle = unsafe {
        CreateFileW(
            &HSTRING::from(&path),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }?;
    Ok(handle)
}

fn report_journal(handle: HANDLE) {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut bytes = 0_u32;
    // SAFETY: input is empty by design; output is a local of the stated size.
    let result = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(&mut data as *mut _ as _),
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            Some(&mut bytes),
            None,
        )
    };
    match result {
        Ok(()) => {
            println!("USN 日志：活动");
            println!(
                "  id={} FirstUsn={} NextUsn={} MaxUsn={} 上限={} MB",
                data.UsnJournalID,
                data.FirstUsn,
                data.NextUsn,
                data.MaxUsn,
                data.MaximumSize / (1024 * 1024)
            );
        }
        Err(error) => {
            println!("USN 日志：不可用（{error}）");
            println!("  FSCTL_ENUM_USN_DATA 依赖这份日志，日志没了就枚举不出任何记录。");
        }
    }
}

struct RawEnum {
    bytes_read: u32,
    outcome: String,
    buffer: Vec<u8>,
}

fn enum_volume(handle: HANDLE, min_major: u16, max_major: u16) -> RawEnum {
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut bytes_read = 0_u32;
    let data = MFT_ENUM_DATA_V1 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: i64::MAX,
        MinMajorVersion: min_major,
        MaxMajorVersion: max_major,
    };
    // SAFETY: input points at a local of exactly the size passed; output points
    // at `buffer` of exactly the size passed; `bytes_read` is a unique out-ptr.
    let result = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_ENUM_USN_DATA,
            Some(&data as *const _ as _),
            size_of::<MFT_ENUM_DATA_V1>() as u32,
            Some(buffer.as_mut_ptr() as _),
            buffer.len() as u32,
            Some(&mut bytes_read),
            None,
        )
    };
    let outcome = match result {
        Ok(()) => "成功".to_owned(),
        Err(error) if error.code() == ERROR_HANDLE_EOF.into() => {
            "返回 EOF（内核认为没有记录可给）".to_owned()
        }
        Err(error) => format!("失败 {error}"),
    };
    RawEnum {
        bytes_read,
        outcome,
        buffer,
    }
}

fn report_raw(raw: &RawEnum) {
    println!("首次 FSCTL_ENUM_USN_DATA：{}，bytes_read={}", raw.outcome, raw.bytes_read);
    if raw.bytes_read < 8 {
        println!("  应答连 8 字节游标都不够，枚举没有开始。");
        return;
    }
    println!("  下次游标={}", read_u64(&raw.buffer, 0));

    let total = raw.bytes_read as usize;
    let mut offset = 8_usize;
    let mut records = 0_usize;
    let mut v2 = 0_usize;
    let mut v3 = 0_usize;
    let mut wide = 0_usize;
    let mut empty = 0_usize;
    let mut dollars = 0_usize;
    let mut dirs = 0_usize;
    let mut samples: Vec<String> = Vec::new();

    while offset + 60 <= total {
        let length = read_u32(&raw.buffer, offset) as usize;
        if length < 60 || offset + length > total {
            println!("  记录边界断裂：offset={offset} length={length} 剩余={}", total - offset);
            break;
        }
        let major = read_u16(&raw.buffer, offset + 4);
        let (fid, parent, attrs_at, name_at) = if major == 3 {
            (
                read_u128(&raw.buffer, offset + 8),
                read_u128(&raw.buffer, offset + 24),
                offset + 68,
                offset + 72,
            )
        } else {
            (
                u128::from(read_u64(&raw.buffer, offset + 8)),
                u128::from(read_u64(&raw.buffer, offset + 16)),
                offset + 52,
                offset + 56,
            )
        };
        let attrs = read_u32(&raw.buffer, attrs_at);
        let name_len = read_u16(&raw.buffer, name_at) as usize;
        let name_off = read_u16(&raw.buffer, name_at + 2) as usize;
        let name = decode_name(&raw.buffer, offset, length, name_off, name_len);

        records += 1;
        match major {
            3 => v3 += 1,
            2 => v2 += 1,
            _ => {}
        }
        if fid > u128::from(u64::MAX) || parent > u128::from(u64::MAX) {
            wide += 1;
        }
        if name.is_empty() {
            empty += 1;
        }
        if name.starts_with('$') {
            dollars += 1;
        }
        if attrs & 0x10 != 0 {
            dirs += 1;
        }
        if samples.len() < SAMPLES {
            samples.push(format!(
                "    [{major}] fid={fid} parent={parent} attrs=0x{attrs:04X} name={name:?}"
            ));
        }
        offset += length;
    }

    println!(
        "  解析到 {records} 条（V2 {v2} / V3 {v3}），其中目录 {dirs}、空名字 {empty}、$ 开头 {dollars}、fid 超 64 位 {wide}"
    );
    for sample in &samples {
        println!("{sample}");
    }
    if records == 0 && raw.bytes_read > 8 {
        println!("  缓冲区有字节但一条记录都没解出来，上面的边界信息就是线索。");
    }
}

fn report_library(handle: HANDLE, letter: char, label: &str) {
    let _ = handle;
    let mut catalog = muelle_index::Catalog::new();
    let root = catalog.add_root(label);
    let skip = muelle_index::Skip::default();
    let started = Instant::now();
    let mut quiet = |_: muelle_index::Event| {};
    match muelle_index::read_volume(&mut catalog, root, letter, &skip, &mut quiet) {
        Ok(stats) => println!(
            "库 read_volume：{} 文件 / {} 目录（跳过 {}，不可读 {}），目录条 {} 条，耗时 {:?}",
            stats.files,
            stats.dirs,
            stats.skipped,
            stats.errors,
            catalog.len(),
            started.elapsed()
        ),
        Err(error) => println!("库 read_volume：失败 {error}"),
    }
}

fn decode_name(buffer: &[u8], record: usize, length: usize, name_off: usize, name_len: usize) -> String {
    let end = record.saturating_add(name_off).saturating_add(name_len);
    if name_off < 60 || end > record + length || !name_len.is_multiple_of(2) {
        return String::new();
    }
    let start = record + name_off;
    let units: Vec<u16> = buffer[start..end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

fn read_u16(buffer: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buffer[at], buffer[at + 1]])
}

fn read_u32(buffer: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([buffer[at], buffer[at + 1], buffer[at + 2], buffer[at + 3]])
}

fn read_u64(buffer: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        buffer[at],
        buffer[at + 1],
        buffer[at + 2],
        buffer[at + 3],
        buffer[at + 4],
        buffer[at + 5],
        buffer[at + 6],
        buffer[at + 7],
    ])
}

fn read_u128(buffer: &[u8], at: usize) -> u128 {
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&buffer[at..at + 16]);
    u128::from_le_bytes(bytes)
}
