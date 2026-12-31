//! The recycle bin, read and written without Explorer.
//!
//! Windows keeps a bin per volume: `X:\$Recycle.Bin\<SID>\`, where every
//! deleted item is two files — `$I…` records where it came from, when it went
//! and how big it was, and `$R…` is the payload under the name the bin
//! invented. Nothing in that layout belongs to Explorer; the shell's namespace
//! only reads it. Listing it here is what lets the browser show the bin while
//! Explorer is gone, when `ShellExecute("::{645FF040-…}")` has nobody to ask.

use std::{
    mem::size_of,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use windows::Win32::{
    Foundation::HWND,
    UI::Shell::{
        Common::ITEMIDLIST, FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, SHCNE_CREATE, SHCNE_DELETE,
        SHCNE_RENAMEITEM, SHCNE_UPDATEDIR, SHCNE_UPDATEIMAGE, SHCNE_UPDATEITEM,
        SHCNRF_InterruptLevel, SHCNRF_ShellLevel, SHChangeNotifyDeregister, SHChangeNotifyEntry,
        SHChangeNotifyRegister, SHEmptyRecycleBinW, SHGetKnownFolderIDList, SHQUERYRBINFO,
        SHQueryRecycleBinW,
    },
};

pub const PARSING_NAME: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// Whether this parsing name is the recycle bin's.
#[must_use]
pub fn is_bin(parsing_name: &str) -> bool {
    parsing_name.eq_ignore_ascii_case(PARSING_NAME)
}

#[must_use]
pub fn has_items() -> bool {
    usage().0 > 0
}

/// How many items the bins hold and how many bytes they occupy, across all
/// drives. Calls into the shell and can scan every bin, so keep it off the UI
/// thread (measured at 50–75 ms).
#[must_use]
pub fn usage() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure has its size initialized; `None` means all drives.
    if unsafe { SHQueryRecycleBinW(None, &mut info) }.is_ok() {
        (
            info.i64NumItems.max(0) as u64,
            info.i64Size.max(0) as u64,
        )
    } else {
        (0, 0)
    }
}

/// How many items the bins hold.
#[must_use]
pub fn item_count() -> u64 {
    usage().0
}

/// Empties the recycle bin using the native confirmation and progress UI.
pub fn empty(owner: HWND) {
    // SAFETY: `owner` is an optional owner window; cancellation is handled by the shell.
    unsafe {
        let _ = SHEmptyRecycleBinW(Some(owner), None, 0);
    }
}

// ---------------------------------------------------------------------------
// Reading the bins

/// One item a bin holds, as its `$I` record describes it.
#[derive(Clone, Debug)]
pub struct BinItem {
    pub name: String,
    /// Where it was deleted from. Empty when the record kept no path, which
    /// happens for items deleted by something that did not write one.
    pub origin: String,
    pub size: u64,
    /// When it was deleted, in Unix seconds — the format the browser's date
    /// column takes everywhere else.
    pub deleted: Option<u64>,
    pub folder: bool,
    /// `$R…`: the deleted file or folder itself.
    pub payload: PathBuf,
    /// `$I…`: the record that goes with it.
    pub record: PathBuf,
}

/// Every item in this user's bins, newest first.
///
/// Bins are per volume and per user; another account's items are not this
/// account's to show, and `$Recycle.Bin` itself is hidden from the browser.
#[must_use]
pub fn items() -> Vec<BinItem> {
    let Some(sid) = user_sid() else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for letter in b'C'..=b'Z' {
        let root = format!("{}:\\$Recycle.Bin\\{sid}", letter as char);
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let record = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let Some(tail) = file_name.strip_prefix("$I") else {
                continue;
            };
            // The payload is the same name with `$R`: the two are written as a
            // pair and an orphan `$R` is a bin the shell is already cleaning.
            let payload = entry.path().with_file_name(format!("$R{tail}"));
            // A record without its payload is a bin the shell already emptied
            // the contents of — Windows keeps the record for a while after the
            // data is gone. Listing it would offer a row that cannot be opened
            // or restored, so only pairs are shown, which is what Explorer
            // shows too.
            if !payload.exists() {
                continue;
            }
            let Some((origin, size, deleted)) = read_record(&record) else {
                continue;
            };
            let name = Path::new(&origin)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| tail.to_owned());
            let folder = std::fs::metadata(&payload).is_ok_and(|meta| meta.is_dir());
            items.push(BinItem {
                name,
                origin,
                size,
                deleted,
                folder,
                payload,
                record,
            });
        }
    }
    items.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    items
}

/// Puts an item back where it came from and drops its record.
pub fn restore(item: &BinItem) -> Result<()> {
    if item.origin.is_empty() {
        bail!("这条记录没有原位置，无法还原");
    }
    let origin = Path::new(&item.origin);
    if let Some(parent) = origin.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("无法创建 {}", parent.display()))?;
    }
    // A file with the original name may have appeared while this one sat in
    // the bin. Restoring must not overwrite it: the copy coming back is the one
    // the user just asked for.
    let target = free_name(origin);
    std::fs::rename(&item.payload, &target)
        .with_context(|| format!("无法还原到 {}", target.display()))?;
    let _ = std::fs::remove_file(&item.record);
    Ok(())
}

/// Deletes an item for good.
pub fn purge(item: &BinItem) -> Result<()> {
    if item.folder {
        std::fs::remove_dir_all(&item.payload)
            .with_context(|| format!("无法删除 {}", item.payload.display()))?;
    } else if item.payload.exists() {
        std::fs::remove_file(&item.payload)
            .with_context(|| format!("无法删除 {}", item.payload.display()))?;
    }
    let _ = std::fs::remove_file(&item.record);
    Ok(())
}

/// `name (1).ext`, `name (2).ext`, … — the first name that is still free.
fn free_name(origin: &Path) -> PathBuf {
    if !origin.exists() {
        return origin.to_path_buf();
    }
    let stem = origin
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "还原".into());
    let extension = origin
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let folder = origin.parent().map(Path::to_path_buf).unwrap_or_default();
    for attempt in 1..1000 {
        let candidate = folder.join(format!("{stem} ({attempt}){extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    origin.to_path_buf()
}

/// `(origin, size, deleted)` out of an `$I` record.
///
/// Two layouts exist: the one from Vista keeps a fixed 520-byte path, the one
/// from Windows 10 1903 on writes the length first. The version word at the
/// front says which.
fn read_record(record: &Path) -> Option<(String, u64, Option<u64>)> {
    let bytes = std::fs::read(record).ok()?;
    if bytes.len() < 28 {
        return None;
    }
    let version = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let size = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let stamp = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
    let deleted = (stamp > 11_644_473_600).then(|| {
        stamp
            .saturating_div(10_000_000)
            .saturating_sub(11_644_473_600)
    });
    let origin = if version >= 2 {
        let characters = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
        let start = 28;
        utf16(&bytes[start..], characters)
    } else {
        // The old layout ends the path with a null and pads the rest.
        utf16(&bytes[24..], 260)
    };
    Some((origin, size, deleted))
}

/// The first `characters` code units of `bytes`, cut at a null.
fn utf16(bytes: &[u8], characters: usize) -> String {
    let available = bytes.len() / 2;
    let count = characters.min(available);
    let units: Vec<u16> = bytes[..count * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(count);
    String::from_utf16_lossy(&units[..end])
}

/// The current user's SID as the string a bin folder is named for.
fn user_sid() -> Option<String> {
    use windows::Win32::{
        Foundation::{CloseHandle, HLOCAL, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    // SAFETY: every handle and buffer below is a local that outlives its use;
    // the token is closed once, and the SID string is freed once.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buffer = vec![0u8; needed as usize];
        let filled = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        filled.ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

// ---------------------------------------------------------------------------
// Watching

pub struct BinWatch(u32);

impl BinWatch {
    /// Sends `message` to `hwnd` whenever the recycle bin contents change.
    /// Notifications arrive in bursts, so receivers should coalesce them.
    #[must_use]
    pub fn register(hwnd: HWND, message: u32) -> Option<Self> {
        // SAFETY: The identifier list is valid for this registration call, which copies it.
        unsafe {
            let pidl: *mut ITEMIDLIST =
                SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT.0 as u32, None)
                    .ok()?;
            let entry = SHChangeNotifyEntry {
                pidl,
                fRecursive: true.into(),
            };
            let events = SHCNE_CREATE
                | SHCNE_DELETE
                | SHCNE_RENAMEITEM
                | SHCNE_UPDATEDIR
                | SHCNE_UPDATEITEM
                | SHCNE_UPDATEIMAGE;
            let id = SHChangeNotifyRegister(
                hwnd,
                SHCNRF_ShellLevel | SHCNRF_InterruptLevel,
                events.0 as i32,
                message,
                1,
                &entry,
            );
            windows::Win32::System::Com::CoTaskMemFree(Some(pidl.cast()));
            (id != 0).then_some(Self(id))
        }
    }
}

impl Drop for BinWatch {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid registration returned by SHChangeNotifyRegister.
        unsafe {
            let _ = SHChangeNotifyDeregister(self.0);
        }
    }
}
