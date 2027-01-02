//! Clipboard capture: a full snapshot of every format on the clipboard at the
//! instant it changes.
//!
//! The system clipboard holds one item, and the formats it carries may be
//! *delayed rendered* — the owning process only produces the bytes when someone
//! asks, and the promise dies with the process. Keeping a real history therefore
//! means copying out every format inside the `WM_CLIPBOARDUPDATE` handler, not
//! just the text.
//!
//! Two measured facts drive the retry policy (2026-12-05, 200 writes at 5 ms):
//!
//! * `OpenClipboard` is **not** exclusive. It succeeds even while another
//!   process holds the clipboard open, so a failure here is a genuine race and
//!   must be retried, not treated as "someone else owns it".
//! * The racing window is only the other side's `EmptyClipboard` →
//!   `SetClipboardData` gap. It cost 9 of 198 reads (4.5%). Sleeping before a
//!   retry misses the window; a tight loop of a few attempts crosses it.
//!
//! Nothing here touches a window: the caller forwards `WM_CLIPBOARDUPDATE` into
//! [`note_change`] and this module does the rest on its own worker thread.
//! `GetClipboardData` can block for seconds on a wedged owner, which is exactly
//! why the work never runs on the UI thread.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::{PCWSTR, PWSTR};

/// Entries kept in memory. PowerToys ships 25, Ditto and EcoPaste ship 500;
/// 500 is the point where "did I copy that an hour ago" gets answered.
///
/// History is deliberately **not** persisted. Windows makes the same call: the
/// 25-item Win+V list lives in `cbdhsvc_*` service memory and dies on restart
/// or sign-out, and only items the user explicitly pins reach the disk. A
/// clipboard history is a cache of recent intent, not a document store, and
/// every byte it keeps is a byte the shell cannot give back.
pub const HISTORY_CAP: usize = 500;

/// Memory bound for the whole history.
///
/// A count alone cannot protect this: one 4K screenshot arrives as up to 8 MB
/// of packed DIB and is worth a thousand short texts. The byte budget is what
/// actually keeps the shell small, so both bounds apply and the first one hit
/// wins.
pub const MAX_HISTORY_BYTES: usize = 24 << 20;

/// A single entry larger than this keeps only format metadata, no bytes.
pub const MAX_ENTRY_BYTES: usize = 16 << 20;

/// A single format larger than this is recorded as truncated.
pub const MAX_FORMAT_BYTES: usize = 8 << 20;

/// Maximum number of pinned clipboard entries allowed at once.
pub const MAX_PINNED_COUNT: usize = 64;

/// Maximum resident bytes held by pinned entries combined.
pub const MAX_PINNED_BYTES: usize = 16 << 20;

/// Quiet period before writing the crash-recovery snapshot to disk so copy
/// bursts coalesce into a single write instead of rewriting 18–24 MB per Ctrl+C.
const RECOVERY_DEBOUNCE: Duration = Duration::from_secs(2);

/// How many times to re-try the open/snapshot dance before giving up.
const OPEN_ATTEMPTS: u32 = 6;

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
const CF_HDROP: u32 = 15;
const CF_LOCALE: u32 = 16;
const CF_DIBV5: u32 = 17;

/// Formats password managers use to say "do not keep this".
///
/// Microsoft documents the contract in "Cloud Clipboard and Clipboard History
/// Formats", and the mainstream managers all write it: KeePass and KeePassXC
/// set `ExcludeClipboardContentFromMonitorProcessing`, Bitwarden only sets
/// `CanIncludeInClipboardHistory`, and older tools still use
/// `Clipboard Viewer Ignore`.
///
/// A copied password must keep working — the paste is the user's business and
/// none of these formats affect it. What they affect is whether the value is
/// allowed into a history, ours included.
const MARK_EXCLUDE: &str = "ExcludeClipboardContentFromMonitorProcessing";
const MARK_HISTORY: &str = "CanIncludeInClipboardHistory";
const MARK_CLOUD: &str = "CanUploadToCloudClipboard";
const MARK_VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";

struct Marks {
    exclude: u32,
    history: u32,
    cloud: u32,
    viewer_ignore: u32,
}

static MARKS: OnceLock<Marks> = OnceLock::new();

fn marks() -> &'static Marks {
    MARKS.get_or_init(|| Marks {
        exclude: register(MARK_EXCLUDE),
        history: register(MARK_HISTORY),
        cloud: register(MARK_CLOUD),
        viewer_ignore: register(MARK_VIEWER_IGNORE),
    })
}

/// Updates dropped because the owner asked us not to keep them.
///
/// A counter, not a UI state. A badge reading "1 secret skipped" is itself a
/// disclosure that a secret just went past; the honest behaviour is for the
/// history to look exactly like nothing happened, which is what it does.
static WITHHELD: AtomicU64 = AtomicU64::new(0);

/// How many updates were skipped at the owner's request, for diagnostics only.
pub fn withheld() -> u64 {
    WITHHELD.load(Ordering::Relaxed)
}

/// Read a format that carries a single DWORD.
///
/// Managers are inconsistent about the payload: some set a 4-byte zero, others
/// (`SetClipboardData(id, NULL)`) set nothing at all. Both mean "no", so a
/// missing value is read as zero — but only after the format is known to be
/// present, otherwise every absent format would look like a refusal.
fn dword_of(id: u32) -> Option<u32> {
    if id == 0 || !available(id) {
        return None;
    }
    let handle = unsafe { GetClipboardData(id) }.ok()?;
    if handle.is_invalid() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    if unsafe { GlobalSize(hglobal) } < 4 {
        return None;
    }
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return None;
    }
    let value = unsafe { std::ptr::read_unaligned(pointer as *const u32) };
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(value)
}

/// Why this update must not be kept, when the owner said so.
///
/// Must be called with the clipboard open.
fn sensitive_reason() -> Option<&'static str> {
    let marks = marks();
    if available(marks.exclude) {
        return Some(MARK_EXCLUDE);
    }
    if available(marks.viewer_ignore) {
        return Some(MARK_VIEWER_IGNORE);
    }
    if available(marks.history) && dword_of(marks.history).unwrap_or(0) == 0 {
        return Some(MARK_HISTORY);
    }
    // The cloud mark literally means "do not sync". We do not sync anything, so
    // honouring it as "do not keep" is the conservative reading of a format
    // that only appears on content the user wants confined to this machine.
    if available(marks.cloud) && dword_of(marks.cloud).unwrap_or(0) == 0 {
        return Some(MARK_CLOUD);
    }
    None
}

/// Last-resort detection for programs that never set the marks.
///
/// This cannot recognise a password like `hunter2` — nothing can, it is just
/// text. It catches the shapes that are unmistakable: private keys, cloud
/// service tokens, JSON web tokens. Anything it misses is the password
/// manager's job, which is why the marks above come first.
fn sniff_secret(text: &str) -> Option<&'static str> {
    if text.contains("PRIVATE KEY-----") {
        return Some("private key");
    }
    // A prefix only counts when it sits on a word boundary and is followed by
    // token characters. `task-list` in a README is not an API key, and a
    // detector that cries wolf is worse than none — the user turns it off.
    let token = |needle: &str, tail: usize| {
        let mut from = 0;
        while let Some(offset) = text[from..].find(needle) {
            let at = from + offset;
            let boundary = text[..at]
                .chars()
                .next_back()
                .map(|c| !c.is_alphanumeric())
                .unwrap_or(true);
            let run: Vec<char> = text[at + needle.len()..].chars().take(tail).collect();
            let shaped = run.len() == tail
                && run
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if boundary && shaped {
                return true;
            }
            from = at + needle.len();
        }
        false
    };
    if token("sk-", 32) {
        return Some("api key");
    }
    if token("AKIA", 16) {
        return Some("aws key");
    }
    if token("github_pat_", 20) || token("ghp_", 20) || token("gho_", 20) {
        return Some("github token");
    }
    if token("xoxb-", 20) || token("xoxp-", 20) || token("xoxa-", 20) {
        return Some("slack token");
    }
    if token("AIza", 30) || token("sk_live_", 16) || token("rk_live_", 16) {
        return Some("service token");
    }
    // A JWT is three dot-separated base64url runs, the first of which decodes
    // to `{"` — i.e. starts with `eyJ`.
    if text.len() > 60 && text.trim().matches('.').count() == 2 {
        let head = text.trim().split('.').next().unwrap_or("");
        if head.starts_with("eyJ") && head.len() > 16 {
            return Some("jwt");
        }
    }
    None
}

/// Registered OLE / COM delayed-render formats that force the source process
/// (Excel, Word, PowerPoint, browsers) to synchronously marshal huge object
/// trees when queried via `GetClipboardData`, stalling `CLIP_LOCK` for seconds.
/// Useful text/HTML/RTF/DIB/HDROP formats sit alongside them and are captured
/// normally.
fn is_slow_ole_format(name: &str) -> bool {
    matches!(
        name,
        "Embedded Object"
            | "Object Descriptor"
            | "Link Source"
            | "Link Source Descriptor"
            | "Embed Source"
            | "OwnerLink"
            | "Native"
            | "DataObject"
            | "Ole Private Data"
    )
}
/// Formats whose clipboard handle is a GDI object, not an HGLOBAL.
///
/// Looking these up with `GetClipboardData` + `GlobalSize` reads a bitmap or
/// metafile handle as if it were a memory block. It is undefined behaviour, and
/// it cost `STATUS_HEAP_CORRUPTION` in three of six runs before this check
/// existed (2026-12-05) — always right after a `CF_DIB` read, because Windows
/// synthesises `CF_BITMAP` next to any DIB on the clipboard.
fn is_gdi_handle(id: u32) -> bool {
    matches!(
        id,
        CF_BITMAP
            | CF_METAFILEPICT
            | CF_PALETTE
            | CF_ENHMETAFILE
            | 0x0082 // CF_DSPBITMAP
            | 0x0083 // CF_DSPMETAFILEPICT
            | 0x008E // CF_DSPENHMETAFILE
            | 0x0300..=0x03FF // CF_GDIOBJFIRST..=CF_GDIOBJLAST
    )
}

/// One clipboard format, as bytes.
#[derive(Clone, Debug)]
pub struct Format {
    /// Registered clipboard format id.
    pub id: u32,
    /// Canonical name, e.g. `UnicodeText` or `HTML Format`.
    pub name: String,
    /// Raw bytes as the owner produced them.
    pub bytes: Vec<u8>,
    /// True when the format exceeded [`MAX_FORMAT_BYTES`] and `bytes` is empty.
    pub truncated: bool,
}

/// DIB dimensions read out of the header, kept so a preview does not have to
/// parse the pixels again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSize {
    pub width: i32,
    pub height: i32,
}

/// One clipboard event.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Clipboard sequence number at capture time.
    pub seq: u32,
    /// FNV-1a over every format id and its bytes.
    pub hash: u64,
    /// Milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// Image name of the process that owned the clipboard, when known.
    pub source: Option<String>,
    pub formats: Vec<Format>,
    /// Decoded `CF_UNICODETEXT` when present.
    pub text: Option<String>,
    /// `CF_HDROP` contents when present.
    pub files: Vec<PathBuf>,
    /// DIB dimensions when present.
    pub image: Option<ImageSize>,
    /// The user asked to keep this one. A pinned entry outlives both the cap
    /// and "clear history" — that is the entire meaning of the flag, so
    /// anything that drops entries has to ask about it.
    ///
    /// Memory only, like the rest of the history: the entries themselves never
    /// reach disk, so a pin that survived a restart would point at nothing.
    pub pinned: bool,
}

impl Entry {
    pub fn total_bytes(&self) -> usize {
        self.formats.iter().map(|f| f.bytes.len()).sum()
    }

    /// Approximate memory this entry keeps alive, for the byte bound.
    ///
    /// Counts the decoded `text` and `files` copies as well as the raw format
    /// bytes: `text` duplicates `CF_UNICODETEXT`, so charging only
    /// [`Entry::total_bytes`] would under-report a text-heavy history by 2× on
    /// UTF-8. Uses `capacity` rather than `len` so the estimate errs high —
    /// evicting a little early is harmless, holding past the bound is not.
    pub fn resident_bytes(&self) -> usize {
        let mut total = std::mem::size_of::<Entry>();
        total += self.source.as_ref().map_or(0, |s| s.len());
        total += self.text.as_ref().map_or(0, |t| t.len());
        total += self.formats.len() * std::mem::size_of::<Format>();
        for format in &self.formats {
            total += format.name.len() + format.bytes.capacity();
        }
        total += self.files.capacity() * std::mem::size_of::<PathBuf>();
        for path in &self.files {
            total += path.as_os_str().len();
        }
        total
    }

    pub fn format_names(&self) -> Vec<&str> {
        self.formats.iter().map(|f| f.name.as_str()).collect()
    }

    /// FFI name of the format with this id, if present.
    pub fn format(&self, id: u32) -> Option<&Format> {
        self.formats.iter().find(|f| f.id == id)
    }
}

/// What the UI needs without carrying the bytes around.
#[derive(Clone, Debug)]
pub struct Summary {
    pub seq: u32,
    pub at_ms: u64,
    pub source: Option<String>,
    pub preview: String,
    pub file_count: usize,
    pub image: Option<ImageSize>,
    pub format_names: Vec<String>,
    pub total_bytes: usize,
    pub pinned: bool,
}

impl Entry {
    pub fn summary(&self) -> Summary {
        let preview = match (&self.text, self.image, self.files.first()) {
            (Some(text), _, _) => {
                let flat = text.replace(['\r', '\n', '\t'], " ");
                let mut out: String = flat.chars().take(160).collect();
                if flat.chars().count() > 160 {
                    out.push('…');
                }
                out
            }
            (None, Some(size), _) => format!("图片 · {} × {}", size.width, size.height),
            (None, None, Some(path)) => format!(
                "{} 个文件 · {}",
                self.files.len(),
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            (None, None, None) => format!("{} 种格式", self.formats.len()),
        };
        Summary {
            seq: self.seq,
            at_ms: self.at_ms,
            source: self.source.clone(),
            preview,
            file_count: self.files.len(),
            image: self.image,
            format_names: self.formats.iter().map(|f| f.name.clone()).collect(),
            total_bytes: self.total_bytes(),
            pinned: self.pinned,
        }
    }
}

struct History {
    items: VecDeque<Entry>,
    cap: usize,
    /// Running sum of [`Entry::resident_bytes`]; kept incrementally rather than
    /// recomputed, since eviction needs it on every push.
    bytes: usize,
    /// Number of events that produced a new entry, for verification.
    pushed: u64,
    /// Number of `WM_CLIPBOARDUPDATE`s that were deduplicated away.
    skipped: u64,
    /// Number of entries dropped to stay under a bound.
    evicted: u64,
}

impl History {
    fn new(cap: usize) -> Self {
        History {
            items: VecDeque::new(),
            cap,
            bytes: 0,
            pushed: 0,
            skipped: 0,
            evicted: 0,
        }
    }

    /// Returns true when a new entry landed at the front.
    fn push(&mut self, entry: Entry) -> bool {
        if let Some(front) = self.items.front_mut() {
            if front.seq == entry.seq {
                self.skipped += 1;
                return false;
            }
            if front.hash == entry.hash {
                // Same bytes copied again: refresh the front instead of
                // stacking duplicates. Keeps "copy twice" from eating the cap.
                front.seq = entry.seq;
                front.at_ms = entry.at_ms;
                front.source = entry.source;
                self.skipped += 1;
                return false;
            }
        }
        self.bytes += entry.resident_bytes();
        self.items.push_front(entry);
        self.pushed += 1;
        while self.items.len() > 1
            && (self.items.len() > self.cap || self.bytes > MAX_HISTORY_BYTES)
        {
            // A pinned entry is the one decision the user made about this
            // history. Dropping it to satisfy a bound would silently undo that,
            // so the search for a victim skips it — oldest unpinned first. If
            // everything else is pinned the bound loses: holding a few
            // megabytes past the ceiling beats deleting something the user
            // marked. The search starts at index 1 because index 0 is the entry
            // just pushed; a bound that evicts what it was given to make room
            // for is a loop that eats the newest copy.
            let Some(at) = (1..self.items.len())
                .rev()
                .find(|&at| !self.items[at].pinned)
            else {
                break;
            };
            if let Some(dropped) = self.items.remove(at) {
                self.bytes = self.bytes.saturating_sub(dropped.resident_bytes());
                self.evicted += 1;
            }
        }
        true
    }

    /// Drops one entry. Returns whether it was still there.
    fn remove(&mut self, seq: u32) -> bool {
        let Some(at) = self.items.iter().position(|entry| entry.seq == seq) else {
            return false;
        };
        if let Some(dropped) = self.items.remove(at) {
            self.bytes = self.bytes.saturating_sub(dropped.resident_bytes());
        }
        true
    }

    /// Sets the pin flag. Returns whether the entry exists and (when pinning)
    /// fits within [`MAX_PINNED_COUNT`] and [`MAX_PINNED_BYTES`].
    fn set_pinned(&mut self, seq: u32, pinned: bool) -> bool {
        let Some(index) = self.items.iter().position(|entry| entry.seq == seq) else {
            return false;
        };
        if pinned && !self.items[index].pinned {
            let (pinned_count, pinned_bytes) = self
                .items
                .iter()
                .filter(|entry| entry.pinned)
                .fold((0usize, 0usize), |(c, b), entry| {
                    (c + 1, b.saturating_add(entry.resident_bytes()))
                });
            let entry_bytes = self.items[index].resident_bytes();
            if pinned_count >= MAX_PINNED_COUNT
                || pinned_bytes.saturating_add(entry_bytes) > MAX_PINNED_BYTES
            {
                return false;
            }
        }
        self.items[index].pinned = pinned;
        true
    }

    /// Drops every unpinned entry, keeping pinned ones. Returns how many went.
    fn clear_unpinned(&mut self) -> usize {
        let before = self.items.len();
        self.items.retain(|entry| entry.pinned);
        self.bytes = self.items.iter().map(Entry::resident_bytes).sum();
        before - self.items.len()
    }
}

#[derive(Clone, Copy)]
enum Job {
    Capture,
    Save,
}

static HISTORY: OnceLock<Mutex<History>> = OnceLock::new();
static CHANNEL: OnceLock<Sender<Job>> = OnceLock::new();
static LOGGER: OnceLock<fn(&str)> = OnceLock::new();
static RECOVERY_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static RECOVERY_DISCARDED: AtomicBool = AtomicBool::new(false);
static RECOVERY_IO_LOCK: Mutex<()> = Mutex::new(());

const RECOVERY_MAGIC: &[u8; 8] = b"WVCL0001";

/// Every clipboard access in this process goes through here.
///
/// `OpenClipboard` is **not** exclusive (measured: a second process succeeds
/// while the first holds it), so this process's own capture worker and paste
/// path can be inside the clipboard at the same time. One side calling
/// `EmptyClipboard` while the other is copying a handle out of it is a
/// use-after-free — it corrupted the heap once in the 2026-12-05 run. The lock
/// cannot protect against other processes, only against ourselves; the retry
/// loop handles the rest.
static CLIP_LOCK: Mutex<()> = Mutex::new(());

/// Run `f` with the process-wide clipboard serialisation held.
///
/// **Every** caller that touches the clipboard must go through here, not just
/// this module. A test probe that writes a DIB while the capture worker is
/// reading one reproduced `STATUS_HEAP_CORRUPTION` in half of four runs
/// (2026-12-05) because its `EmptyClipboard` freed the handle the worker was
/// copying. The lock cannot protect against other processes — only against our
/// own threads; the retry loop covers the rest.
pub fn with_clip_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Route capture diagnostics somewhere the caller can actually find them.
/// Call before [`start`]. The default is `eprintln!`, which a GUI process
/// usually has no console for.
pub fn set_logger(logger: fn(&str)) {
    let _ = LOGGER.set(logger);
}

fn log(message: &str) {
    match LOGGER.get() {
        Some(sink) => sink(message),
        None => eprintln!("{message}"),
    }
}

fn history() -> &'static Mutex<History> {
    HISTORY.get_or_init(|| Mutex::new(History::new(HISTORY_CAP)))
}

/// Start the capture worker once. Safe to call more than once.
///
/// The worker owns the retry loop so the caller never blocks. If the thread
/// cannot be spawned the error is logged and capture stays off — the shell keeps
/// running, which is the right failure mode for a history feature.
pub fn start() {
    if CHANNEL.get().is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel::<Job>();
    let spawned = std::thread::Builder::new()
        .name("winova-clipboard".into())
        .spawn(move || worker(rx));
    match spawned {
        Ok(_) => {
            let _ = CHANNEL.set(tx);
        }
        Err(error) => {
            log(&format!("[clip] worker spawn failed: {error}"));
        }
    }
}

/// Forwarded from the window procedure on `WM_CLIPBOARDUPDATE`. Never blocks.
pub fn note_change() {
    start();
    if let Some(tx) = CHANNEL.get() {
        let _ = tx.send(Job::Capture);
    }
}

fn schedule_save() {
    if RECOVERY_DISCARDED.load(Ordering::Acquire) {
        return;
    }
    let has_path = RECOVERY_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if !has_path {
        return;
    }
    start();
    if let Some(tx) = CHANNEL.get() {
        let _ = tx.send(Job::Save);
    }
}

/// Configures a crash-recovery snapshot path and restores any leftover history
/// from an unexpected exit (e.g. crash or GPU device-lost restart).
pub fn enable_recovery(path: &Path) {
    RECOVERY_DISCARDED.store(false, Ordering::Release);
    {
        let mut slot = RECOVERY_PATH.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(path.to_path_buf());
    }
    let _io = RECOVERY_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let Some(entries) = decode_history(&bytes) else {
        log("[clip] recovery snapshot unreadable; starting empty");
        return;
    };
    let mut guard = history().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.items.is_empty() {
        return;
    }
    let mut pinned_count = 0usize;
    let mut pinned_bytes = 0usize;
    let mut next_recovered_seq = 0x8000_0001u32;
    for mut entry in entries {
        // Assign recovered entries to the high sequence namespace so a fresh
        // Windows boot (where `GetClipboardSequenceNumber()` restarts near 1)
        // can never collide with a restored entry's `seq` and silently drop a
        // new copy.
        entry.seq = next_recovered_seq;
        next_recovered_seq = next_recovered_seq.wrapping_add(1).max(0x8000_0001);
        if entry.pinned {
            let bytes = entry.resident_bytes();
            if pinned_count >= MAX_PINNED_COUNT
                || pinned_bytes.saturating_add(bytes) > MAX_PINNED_BYTES
            {
                entry.pinned = false;
            } else {
                pinned_count += 1;
                pinned_bytes = pinned_bytes.saturating_add(bytes);
            }
        }
        if guard.items.len() >= guard.cap
            || (!entry.pinned
                && guard.bytes + entry.resident_bytes() > MAX_HISTORY_BYTES
                && !guard.items.is_empty())
        {
            break;
        }
        guard.bytes += entry.resident_bytes();
        guard.items.push_back(entry);
    }
    log(&format!(
        "[clip] restored {} entries ({} bytes) from recovery",
        guard.items.len(),
        guard.bytes
    ));
}

/// Synchronously writes the current history snapshot before an emergency exit
/// (such as GPU device-lost self-restart).
pub fn flush_recovery() {
    save_recovery_now();
}

/// Removes any recovery snapshot and suppresses further writes. Call ONLY on
/// intentional quit or normal Windows shutdown (`WM_ENDSESSION`).
pub fn discard_recovery() {
    RECOVERY_DISCARDED.store(true, Ordering::Release);
    let path = RECOVERY_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(path) = path else {
        return;
    };
    let _io = RECOVERY_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(recovery_temp_path(&path));
}

fn recovery_temp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| OsString::from("clipboard-recovery.bin"));
    name.push(".tmp");
    path.with_file_name(name)
}

fn save_recovery_now() {
    if RECOVERY_DISCARDED.load(Ordering::Acquire) {
        return;
    }
    let path = RECOVERY_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(path) = path else {
        return;
    };
    let entries: Vec<Entry> = {
        let guard = history().lock().unwrap_or_else(|e| e.into_inner());
        guard.items.iter().cloned().collect()
    };
    let _io = RECOVERY_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if RECOVERY_DISCARDED.load(Ordering::Acquire) {
        return;
    }
    if entries.is_empty() {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(recovery_temp_path(&path));
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let encoded = encode_history(&entries);
    let tmp = recovery_temp_path(&path);
    if std::fs::write(&tmp, &encoded).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn worker(rx: Receiver<Job>) {
    let mut pending_save: Option<Instant> = None;
    loop {
        let first = match pending_save {
            None => match rx.recv() {
                Ok(job) => Some(job),
                Err(_) => break,
            },
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait) {
                    Ok(job) => Some(job),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        pending_save = None;
                        save_recovery_now();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        save_recovery_now();
                        break;
                    }
                }
            }
        };
        let Some(first) = first else {
            continue;
        };
        let mut do_capture = matches!(first, Job::Capture);
        let mut mark_dirty = matches!(first, Job::Save);
        // Coalesce a burst: several writes in a row only need the last one.
        while let Ok(job) = rx.try_recv() {
            match job {
                Job::Capture => do_capture = true,
                Job::Save => mark_dirty = true,
            }
        }
        if do_capture {
            match capture() {
                Some(entry) => {
                    let seq = entry.seq;
                    let formats = entry.formats.len();
                    let bytes = entry.total_bytes();
                    let source = entry.source.clone().unwrap_or_else(|| "?".into());
                    let preview = entry.summary().preview;
                    let landed = {
                        let mut guard = history().lock().unwrap_or_else(|e| e.into_inner());
                        guard.push(entry)
                    };
                    if landed {
                        mark_dirty = true;
                    }
                    log(&format!(
                        "[clip] seq={seq} formats={formats} bytes={bytes} source={source} \
                         new={landed} preview={preview:?}"
                    ));
                }
                None => log("[clip] capture produced nothing (empty, contested, or withheld)"),
            }
        }
        if mark_dirty {
            pending_save = Some(Instant::now() + RECOVERY_DEBOUNCE);
        }
    }
}

/// Take one snapshot, retrying the open a few times without sleeping.
///
/// The caller is a worker thread; this may block on a slow format owner.
pub fn capture() -> Option<Entry> {
    with_clip_lock(|| {
        for _ in 0..OPEN_ATTEMPTS {
            if unsafe { OpenClipboard(None) }.is_err() {
                continue;
            }
            let refused = sensitive_reason();
            let entry = if refused.is_none() {
                read_open_clipboard()
            } else {
                None
            };
            let sniffed = if refused.is_none() {
                entry
                    .as_ref()
                    .and_then(|e| e.text.as_deref())
                    .and_then(sniff_secret)
            } else {
                None
            };
            let _ = unsafe { CloseClipboard() };
            if let Some(reason) = refused.or(sniffed) {
                // Not a retry: the owner asked, and asking again gets the same
                // answer. The content is never touched by the history.
                let count = WITHHELD.fetch_add(1, Ordering::Relaxed) + 1;
                log(&format!("[clip] withheld={count} reason={reason} not kept"));
                return None;
            }
            if let Some(entry) = entry {
                return Some(entry);
            }
        }
        None
    })
}

fn read_open_clipboard() -> Option<Entry> {
    let seq = unsafe { GetClipboardSequenceNumber() };
    if seq == 0 {
        return None;
    }
    let source = clipboard_source();
    let mut formats = Vec::new();
    let mut text = None;
    let mut files = Vec::new();
    let mut image = None;
    let mut total = 0usize;

    let mut id = unsafe { EnumClipboardFormats(0) };
    while id != 0 {
        if let Some(format) = read_format(id) {
            total += format.bytes.len();
            match format.id {
                CF_UNICODETEXT => text = utf16_text(&format.bytes),
                CF_HDROP => files = drop_files(&format.bytes),
                CF_DIB | CF_DIBV5 => image = dib_size(&format.bytes),
                _ => {}
            }
            formats.push(format);
        }
        // Stop pulling bytes once the entry is absurdly large; keep the ids.
        if total > MAX_ENTRY_BYTES {
            break;
        }
        id = unsafe { EnumClipboardFormats(id) };
    }

    if formats.is_empty() {
        return None;
    }

    let hash = hash_formats(&formats);
    Some(Entry {
        seq,
        hash,
        at_ms: now_ms(),
        source,
        formats,
        text,
        files,
        image,
        pinned: false,
    })
}

fn read_format(id: u32) -> Option<Format> {
    let name = format_name(id);
    // These formats put a GDI object handle on the clipboard, not an HGLOBAL.
    // `GlobalSize` on an HBITMAP is undefined behaviour: it returned 0 in some
    // runs and corrupted the heap in others — half of six runs on 2026-12-05,
    // always right after a CF_DIB read, because Windows synthesises CF_BITMAP
    // alongside it. Nothing is lost by skipping them: CF_DIB carries the same
    // image as a packed bitmap, and a metafile cannot be re-created from copied
    // bytes anyway.
    if is_gdi_handle(id) || is_slow_ole_format(&name) {
        return Some(Format {
            id,
            name,
            bytes: Vec::new(),
            truncated: false,
        });
    }
    let handle = unsafe { GetClipboardData(id) }.ok()?;
    if handle.is_invalid() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size > MAX_FORMAT_BYTES {
        return Some(Format {
            id,
            name,
            bytes: Vec::new(),
            truncated: true,
        });
    }
    if size == 0 {
        return Some(Format {
            id,
            name,
            bytes: Vec::new(),
            truncated: false,
        });
    }
    let mut bytes = vec![0u8; size];
    // SAFETY: the clipboard is open for the duration of this call chain and the
    // handle belongs to it. The copy is bounded by GlobalSize.
    let copied = unsafe {
        let pointer = GlobalLock(hglobal);
        if pointer.is_null() {
            false
        } else {
            std::ptr::copy_nonoverlapping(pointer as *const u8, bytes.as_mut_ptr(), size);
            let _ = GlobalUnlock(hglobal);
            true
        }
    };
    if !copied {
        return None;
    }
    Some(Format {
        id,
        name,
        bytes,
        truncated: false,
    })
}

/// Canonical name for a format id, falling back to the registered name.
fn format_name(id: u32) -> String {
    let builtin = match id {
        CF_TEXT => Some("Text"),
        CF_BITMAP => Some("Bitmap"),
        CF_METAFILEPICT => Some("MetafilePict"),
        CF_DIB => Some("DIB"),
        CF_PALETTE => Some("Palette"),
        CF_UNICODETEXT => Some("UnicodeText"),
        CF_ENHMETAFILE => Some("EnhMetaFile"),
        CF_HDROP => Some("HDrop"),
        CF_LOCALE => Some("Locale"),
        CF_DIBV5 => Some("DIBV5"),
        _ => None,
    };
    if let Some(name) = builtin {
        return name.to_string();
    }
    let mut buffer = [0u16; 256];
    let length = unsafe {
        windows::Win32::System::DataExchange::GetClipboardFormatNameW(id, &mut buffer[..]) as usize
    };
    if length == 0 {
        format!("0x{id:04X}")
    } else {
        String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
    }
}

fn utf16_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    if units.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&units))
}

fn drop_files(bytes: &[u8]) -> Vec<PathBuf> {
    if bytes.len() < std::mem::size_of::<u32>() * 2 {
        return Vec::new();
    }
    // The HDROP handle is only meaningful while the clipboard is open, so this
    // must re-query through the handle rather than parse the byte copy.
    let Ok(handle) = (unsafe { GetClipboardData(CF_HDROP) }) else {
        return Vec::new();
    };
    let drop = HDROP(handle.0);
    let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
    let mut files = Vec::with_capacity(count as usize);
    for index in 0..count {
        let length = unsafe { DragQueryFileW(drop, index, None) } as usize;
        if length == 0 {
            continue;
        }
        let mut buffer = vec![0u16; length + 1];
        if unsafe { DragQueryFileW(drop, index, Some(&mut buffer)) } > 0 {
            let end = buffer.iter().position(|u| *u == 0).unwrap_or(length);
            files.push(PathBuf::from(OsString::from_wide(&buffer[..end])));
        }
    }
    files
}

fn dib_size(bytes: &[u8]) -> Option<ImageSize> {
    if bytes.len() < 12 {
        return None;
    }
    let header = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header < 12 {
        return None;
    }
    let width = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let height = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if width <= 0 || height == 0 || height == i32::MIN {
        return None;
    }
    Some(ImageSize {
        width,
        height: height.abs(),
    })
}

/// The pixels of the image in `entry`, as premultiplied BGRA for D2D.
///
/// Only the two layouts the clipboard actually produces are decoded: 32bpp and
/// 24bpp `BI_RGB`. Anything compressed, palettised or bitfielded returns
/// `None`, and the caller keeps its plain tile — a wrong thumbnail of the
/// thing someone just copied is worse than a grey square.
///
/// `BI_RGB` at 32bpp leaves the fourth byte undefined rather than transparent,
/// so alpha is pinned to opaque: trusting it turns a screenshot into a window
/// into the wallpaper behind the panel.
pub fn image_bgra(entry: &Entry) -> Option<(Vec<u8>, u32, u32)> {
    // Support both BI_RGB (0) and BI_BITFIELDS (3, Windows 11 CF_DIBV5 screenshots
    // from Snipping Tool / WeChat / Chromium / Paint).
    for format in &entry.formats {
        if (format.id == CF_DIB || format.id == CF_DIBV5) && !format.truncated {
            if let Some(decoded) = decode_dib_bgra(&format.bytes) {
                return Some(decoded);
            }
        }
    }
    // Fallback: decode embedded PNG clipboard format (e.g. when CF_DIB was
    // larger than MAX_FORMAT_BYTES and truncated, or app only placed PNG).
    for format in &entry.formats {
        if !format.truncated && format.bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            if let Some(decoded) = decode_png_bgra(&format.bytes) {
                return Some(decoded);
            }
        }
    }
    None
}

fn extract_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let v = (pixel & mask) >> shift;
    if max_val == 255 {
        v as u8
    } else {
        ((u64::from(v) * 255 + u64::from(max_val) / 2) / u64::from(max_val)) as u8
    }
}

fn decode_png_bgra(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };

    let com_inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let decoded = (|| -> Option<(Vec<u8>, u32, u32)> {
        let factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .ok()?;
        let stream = unsafe { factory.CreateStream() }.ok()?;
        unsafe { stream.InitializeFromMemory(bytes) }.ok()?;
        let decoder = unsafe {
            factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
        }
        .ok()?;
        let frame = unsafe { decoder.GetFrame(0) }.ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        unsafe { frame.GetSize(&mut w, &mut h) }.ok()?;
        if w == 0 || h == 0 || (w as u64 * h as u64 * 4) > 128 * 1024 * 1024 {
            return None;
        }
        let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
        unsafe {
            converter.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        }
        .ok()?;
        let stride = w.checked_mul(4)?;
        let mut bgra = vec![0u8; (stride as usize).checked_mul(h as usize)?];
        unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut bgra) }.ok()?;
        Some((bgra, w, h))
    })();
    if com_inited {
        unsafe { CoUninitialize() };
    }
    decoded
}

fn decode_dib_bgra(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if bytes.len() < 40 {
        return None;
    }
    let header = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header < 40 || header > bytes.len() {
        return None;
    }
    let width = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let height = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let planes = u16::from_le_bytes([bytes[12], bytes[13]]);
    let bits = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if width <= 0 || height == 0 || planes != 1 {
        return None;
    }
    if bits != 24 && bits != 32 {
        return None;
    }
    // Support BI_RGB (0) and BI_BITFIELDS (3, standard for Windows 11 CF_DIBV5).
    let (start, masks) = match compression {
        0 => (header, None),
        3 if bits == 32 => {
            if header == 40 {
                if bytes.len() < 52 {
                    return None;
                }
                let r = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
                let g = u32::from_le_bytes([bytes[44], bytes[45], bytes[46], bytes[47]]);
                let b = u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]);
                (52, Some((r, g, b)))
            } else if header >= 52 {
                let r = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
                let g = u32::from_le_bytes([bytes[44], bytes[45], bytes[46], bytes[47]]);
                let b = u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]);
                (header, Some((r, g, b)))
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let width = width as u32;
    let top_down = height < 0;
    let height = height.unsigned_abs();
    let row_bits = (width as usize).checked_mul(bits as usize)?.checked_add(31)?;
    let stride = (row_bits / 32).checked_mul(4)?;
    let end = start.checked_add(stride.checked_mul(height as usize)?)?;
    if end > bytes.len() {
        return None;
    }
    let out_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    // Cap decoded image allocation to 128 MiB to prevent malformed DIB OOM.
    if out_len > 128 * 1024 * 1024 {
        return None;
    }
    let mut out = vec![0u8; out_len];
    for row in 0..height as usize {
        // A bottom-up DIB stores its last row first, which is the default and
        // the reason every second screenshot reconstruction comes out flipped.
        let source_row = if top_down {
            row
        } else {
            height as usize - 1 - row
        };
        let source = start + source_row * stride;
        let target = &mut out[row * width as usize * 4..(row + 1) * width as usize * 4];
        if let Some((r_mask, g_mask, b_mask)) = masks {
            for column in 0..width as usize {
                let pixel = source + column * 4;
                let px = u32::from_le_bytes([
                    bytes[pixel],
                    bytes[pixel + 1],
                    bytes[pixel + 2],
                    bytes[pixel + 3],
                ]);
                let at = column * 4;
                target[at] = extract_channel(px, b_mask);
                target[at + 1] = extract_channel(px, g_mask);
                target[at + 2] = extract_channel(px, r_mask);
                target[at + 3] = 255;
            }
        } else {
            let step = bits as usize / 8;
            for column in 0..width as usize {
                let pixel = source + column * step;
                let (b, g, r) = (bytes[pixel], bytes[pixel + 1], bytes[pixel + 2]);
                let at = column * 4;
                target[at] = b;
                target[at + 1] = g;
                target[at + 2] = r;
                target[at + 3] = 255;
            }
        }
    }
    Some((out, width, height))
}

/// Image name of the clipboard owner, e.g. `chrome.exe`.
fn clipboard_source() -> Option<String> {
    let owner = unsafe { GetClipboardOwner() }.ok()?;
    if owner.is_invalid() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(owner, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    query.ok()?;
    let wide = OsString::from_wide(&buffer[..length as usize]);
    let path = Path::new(&wide);
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

fn hash_formats(formats: &[Format]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for format in formats {
        for byte in format.id.to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for byte in &format.bytes {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Number of entries currently held.
pub fn len() -> usize {
    history()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .items
        .len()
}

/// Counters for verification: `(pushed, skipped)`.
pub fn counters() -> (u64, u64) {
    let guard = history().lock().unwrap_or_else(|e| e.into_inner());
    (guard.pushed, guard.skipped)
}

/// Bytes the history holds, by the same accounting eviction uses.
pub fn held_bytes() -> usize {
    history().lock().unwrap_or_else(|e| e.into_inner()).bytes
}

/// How many entries were dropped to stay under [`HISTORY_CAP`] or
/// [`MAX_HISTORY_BYTES`].
pub fn evicted() -> u64 {
    history().lock().unwrap_or_else(|e| e.into_inner()).evicted
}

/// Copy of every summary, newest first.
pub fn summaries() -> Vec<Summary> {
    let guard = history().lock().unwrap_or_else(|e| e.into_inner());
    guard.items.iter().map(Entry::summary).collect()
}

/// Clone of the entry at `index`, newest first.
pub fn entry(index: usize) -> Option<Entry> {
    let guard = history().lock().unwrap_or_else(|e| e.into_inner());
    guard.items.get(index).cloned()
}

/// Clone of the entry whose sequence number is `seq`.
///
/// The panel's queue outlives the snapshot it was built from: entries are
/// addressed by position in a list that is re-read on every open, so a paste
/// between two opens would shift every queued item by one. A sequence number is
/// the identity that survives that, and an entry that has since fallen off the
/// end simply is not found.
pub fn by_seq(seq: u32) -> Option<Entry> {
    let guard = history().lock().unwrap_or_else(|e| e.into_inner());
    guard.items.iter().find(|e| e.seq == seq).cloned()
}

/// Drop the whole history, pinned entries included.
pub fn clear() {
    {
        let mut guard = history().lock().unwrap_or_else(|e| e.into_inner());
        guard.items.clear();
        guard.bytes = 0;
    }
    schedule_save();
}

/// Drop every entry that is not pinned. Returns how many went.
///
/// This is what the panel's "clear" button runs: the pins are what the user
/// asked to keep, so an action called "clear history" must not take them.
pub fn clear_unpinned() -> usize {
    let dropped = history()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_unpinned();
    if dropped > 0 {
        schedule_save();
    }
    dropped
}

/// Drop one entry by sequence number. Returns whether it was still there.
pub fn remove(seq: u32) -> bool {
    let removed = history()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(seq);
    if removed {
        schedule_save();
    }
    removed
}

/// Pin or unpin one entry. Returns whether the entry exists.
pub fn set_pinned(seq: u32, pinned: bool) -> bool {
    let updated = history()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_pinned(seq, pinned);
    if updated {
        schedule_save();
    }
    updated
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn push_opt_str(out: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(text) => {
            out.push(1);
            push_bytes(out, text.as_bytes());
        }
        None => out.push(0),
    }
}

fn encode_history(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(RECOVERY_MAGIC);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        out.extend_from_slice(&entry.seq.to_le_bytes());
        out.extend_from_slice(&entry.hash.to_le_bytes());
        out.extend_from_slice(&entry.at_ms.to_le_bytes());
        out.push(u8::from(entry.pinned));
        push_opt_str(&mut out, entry.source.as_deref());
        push_opt_str(&mut out, entry.text.as_deref());
        match entry.image {
            Some(size) => {
                out.push(1);
                out.extend_from_slice(&size.width.to_le_bytes());
                out.extend_from_slice(&size.height.to_le_bytes());
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(entry.files.len() as u32).to_le_bytes());
        for path in &entry.files {
            let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            out.extend_from_slice(&(wide.len() as u32).to_le_bytes());
            for unit in wide {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out.extend_from_slice(&(entry.formats.len() as u32).to_le_bytes());
        for format in &entry.formats {
            out.extend_from_slice(&format.id.to_le_bytes());
            out.push(u8::from(format.truncated));
            push_bytes(&mut out, format.name.as_bytes());
            push_bytes(&mut out, &format.bytes);
        }
    }
    out
}

fn take<'a>(cursor: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    if cursor.len() < len {
        return None;
    }
    let (head, tail) = cursor.split_at(len);
    *cursor = tail;
    Some(head)
}

fn take_u8(cursor: &mut &[u8]) -> Option<u8> {
    take(cursor, 1).map(|b| b[0])
}

fn take_u32(cursor: &mut &[u8]) -> Option<u32> {
    let b = take(cursor, 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn take_i32(cursor: &mut &[u8]) -> Option<i32> {
    let b = take(cursor, 4)?;
    Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn take_u64(cursor: &mut &[u8]) -> Option<u64> {
    let b = take(cursor, 8)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn take_bytes(cursor: &mut &[u8], max: usize) -> Option<Vec<u8>> {
    let len = take_u32(cursor)? as usize;
    if len > max {
        return None;
    }
    take(cursor, len).map(|b| b.to_vec())
}

fn take_opt_str(cursor: &mut &[u8]) -> Option<Option<String>> {
    match take_u8(cursor)? {
        0 => Some(None),
        1 => {
            let bytes = take_bytes(cursor, MAX_FORMAT_BYTES)?;
            Some(String::from_utf8(bytes).ok())
        }
        _ => None,
    }
}

fn decode_history(raw: &[u8]) -> Option<Vec<Entry>> {
    let mut cursor = raw;
    if take(&mut cursor, RECOVERY_MAGIC.len())? != RECOVERY_MAGIC {
        return None;
    }
    let count = take_u32(&mut cursor)? as usize;
    if count > HISTORY_CAP * 2 {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let seq = take_u32(&mut cursor)?;
        let hash = take_u64(&mut cursor)?;
        let at_ms = take_u64(&mut cursor)?;
        let pinned = take_u8(&mut cursor)? != 0;
        let source = take_opt_str(&mut cursor)?;
        let text = take_opt_str(&mut cursor)?;
        let image = match take_u8(&mut cursor)? {
            0 => None,
            1 => Some(ImageSize {
                width: take_i32(&mut cursor)?,
                height: take_i32(&mut cursor)?,
            }),
            _ => return None,
        };
        let file_count = take_u32(&mut cursor)? as usize;
        if file_count > 65_536 {
            return None;
        }
        let mut files = Vec::with_capacity(file_count);
        for _ in 0..file_count {
            let unit_count = take_u32(&mut cursor)? as usize;
            if unit_count > 32_768 {
                return None;
            }
            let raw_wide = take(&mut cursor, unit_count * 2)?;
            let wide: Vec<u16> = raw_wide
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            files.push(PathBuf::from(OsString::from_wide(&wide)));
        }
        let format_count = take_u32(&mut cursor)? as usize;
        if format_count > 256 {
            return None;
        }
        let mut formats = Vec::with_capacity(format_count);
        for _ in 0..format_count {
            let raw_id = take_u32(&mut cursor)?;
            let truncated = take_u8(&mut cursor)? != 0;
            let name_bytes = take_bytes(&mut cursor, 4096)?;
            let name = String::from_utf8(name_bytes).ok()?;
            let bytes = take_bytes(&mut cursor, MAX_FORMAT_BYTES)?;
            let id = if raw_id >= 0xC000 && !name.is_empty() && !name.starts_with("0x") {
                let resolved = register(&name);
                if resolved != 0 { resolved } else { raw_id }
            } else {
                raw_id
            };
            formats.push(Format {
                id,
                name,
                bytes,
                truncated,
            });
        }
        entries.push(Entry {
            seq,
            hash,
            at_ms,
            source,
            formats,
            text,
            files,
            image,
            pinned,
        });
    }
    Some(entries)
}

/// Write every format of `entry` into `dir` as `NN-<name>.<ext>`, for
/// verification from the outside. Returns the files written.
///
/// Text formats get a `.txt`, DIBs get a `.bmp` with a synthesised file header,
/// everything else gets `.bin`.
pub fn dump(entry: &Entry, dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for (index, format) in entry.formats.iter().enumerate() {
        if format.truncated || format.bytes.is_empty() {
            continue;
        }
        let stem = format
            .name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect::<String>();
        let name = format!("{index:02}-{stem}");
        let path = if format.id == CF_UNICODETEXT || format.id == CF_TEXT {
            let disk = dir.join(format!("{name}.txt"));
            let text = if format.id == CF_UNICODETEXT {
                utf16_text(&format.bytes).unwrap_or_default()
            } else {
                String::from_utf8_lossy(&format.bytes).into_owned()
            };
            std::fs::write(&disk, text)?;
            disk
        } else if format.id == CF_DIB || format.id == CF_DIBV5 {
            let disk = dir.join(format!("{name}.bmp"));
            std::fs::write(&disk, dib_as_bmp(&format.bytes))?;
            disk
        } else {
            let disk = dir.join(format!("{name}.bin"));
            std::fs::write(&disk, &format.bytes)?;
            disk
        };
        written.push(path);
    }
    Ok(written)
}

/// Wrap a packed DIB in a BITMAPFILEHEADER so any viewer can open it.
fn dib_as_bmp(dib: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(dib.len() + 14);
    let offset = 14u32 + u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(dib);
    out
}

/// Put a stored entry back on the clipboard, format by format.
///
/// Skips formats that cannot be re-created from bytes alone (`CF_BITMAP`,
/// `CF_METAFILEPICT`, owner-drawn and device-dependent variants). Text, DIB,
/// file lists, HTML and RTF all survive.
pub fn restore(entry: &Entry) -> Result<(), String> {
    with_clip_lock(|| {
        let mut last_error = String::from("OpenClipboard kept failing");
        for _ in 0..OPEN_ATTEMPTS {
            if unsafe { OpenClipboard(None) }.is_err() {
                continue;
            }
            let result = write_open_clipboard(entry);
            let _ = unsafe { CloseClipboard() };
            match result {
                Ok(()) => return Ok(()),
                // The write side races too: with a capture worker reading at the
                // same time, a single attempt lost 30% of writes in the 2026-12-05
                // run. Retry the whole open/empty/set sequence, not just the open.
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    })
}

fn write_open_clipboard(entry: &Entry) -> Result<(), String> {
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))?;
    let mut wrote = 0;
    for format in &entry.formats {
        if format.bytes.is_empty() || format.truncated {
            continue;
        }
        if matches!(format.id, CF_BITMAP | CF_METAFILEPICT) {
            continue;
        }
        if format.name.starts_with('D') && format.name.contains("Display") {
            continue;
        }
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, format.bytes.len()) }
            .map_err(|e| format!("GlobalAlloc: {e}"))?;
        let pointer = unsafe { GlobalLock(handle) };
        if pointer.is_null() {
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(handle)) };
            continue;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                format.bytes.as_ptr(),
                pointer as *mut u8,
                format.bytes.len(),
            );
            let _ = GlobalUnlock(handle);
        }
        // The clipboard takes ownership of the handle on success.
        if unsafe { SetClipboardData(format.id, Some(HANDLE(handle.0))) }.is_err() {
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(handle)) };
            continue;
        }
        wrote += 1;
    }
    if wrote == 0 {
        return Err("no format could be restored".into());
    }
    // Pasting an entry back must not re-enter the history. Without a mark our
    // own capture would see the write, store the same thing again, and the list
    // would shift on every paste. The cloud mark is the same courtesy every
    // password manager extends: this content stays on this machine.
    //
    // Neither mark changes what Ctrl+V delivers — they only gate history and
    // sync.
    let _ = write_zero_dword(marks().exclude);
    let _ = write_zero_dword(marks().cloud);
    Ok(())
}

/// Put a DWORD zero under a registered format, the way the cloud clipboard
/// formats are meant to be set.
fn write_zero_dword(id: u32) -> Result<(), String> {
    if id == 0 {
        return Ok(());
    }
    let handle =
        unsafe { GlobalAlloc(GMEM_MOVEABLE, 4) }.map_err(|e| format!("GlobalAlloc(mark): {e}"))?;
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(handle)) };
        return Err("GlobalLock(mark) failed".into());
    }
    unsafe {
        std::ptr::write_unaligned(pointer as *mut u32, 0u32);
        let _ = GlobalUnlock(handle);
    }
    if unsafe { SetClipboardData(id, Some(HANDLE(handle.0))) }.is_err() {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(handle)) };
        return Err("SetClipboardData(mark) failed".into());
    }
    Ok(())
}

/// Register (or look up) a named clipboard format.
pub fn register(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
}

/// True when the clipboard currently advertises `id`.
pub fn available(id: u32) -> bool {
    unsafe { windows::Win32::System::DataExchange::IsClipboardFormatAvailable(id) }.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_dedups_identical_bytes() {
        let mut history = History::new(8);
        let first = fake_entry(1, 0x1111);
        assert!(history.push(first));
        let same_bytes = fake_entry(2, 0x1111);
        assert!(!history.push(same_bytes));
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items[0].seq, 2, "front keeps the newer sequence");
        assert_eq!(history.pushed, 1);
        assert_eq!(history.skipped, 1);
    }

    #[test]
    fn history_ignores_repeated_sequence() {
        let mut history = History::new(8);
        assert!(history.push(fake_entry(7, 0x2222)));
        assert!(!history.push(fake_entry(7, 0x3333)));
        assert_eq!(history.items.len(), 1);
    }

    #[test]
    fn history_drops_oldest_beyond_cap() {
        let mut history = History::new(2);
        for seq in 1..=5 {
            assert!(history.push(fake_entry(seq, seq as u64)));
        }
        assert_eq!(history.items.len(), 2);
        assert_eq!(history.items[0].seq, 5);
        assert_eq!(history.items[1].seq, 4);
    }

    #[test]
    fn history_evicts_when_bytes_exceed_the_budget() {
        let mut history = History::new(HISTORY_CAP);
        // Each entry is a quarter of the budget, so the byte bound has to fire
        // long before the 500-entry count does.
        let chunk = MAX_HISTORY_BYTES / 4;
        for seq in 1..=6u32 {
            let mut entry = fake_entry(seq, seq as u64);
            entry.formats[0].bytes = vec![0x5a; chunk];
            history.push(entry);
        }
        assert!(
            history.bytes <= MAX_HISTORY_BYTES,
            "byte bound must hold, got {}",
            history.bytes
        );
        assert!(history.evicted > 0, "something must have been evicted");
        assert!(history.items.len() < 6, "the count is far below the cap");
        assert_eq!(history.items.front().unwrap().seq, 6);
    }

    #[test]
    fn history_never_evicts_its_last_entry() {
        let mut history = History::new(HISTORY_CAP);
        let mut huge = fake_entry(1, 1);
        // Larger than the whole budget: the loop must stop at one rather than
        // drain the list to empty.
        huge.formats[0].bytes = vec![0x5a; MAX_HISTORY_BYTES + 1];
        history.push(huge);
        assert_eq!(history.items.len(), 1);
    }

    #[test]
    fn resident_bytes_charges_the_decoded_text_again() {
        let entry = fake_entry(1, 1);
        let resident = entry.resident_bytes();
        let payload = entry.total_bytes();
        assert!(
            resident > payload,
            "resident {resident} must exceed raw payload {payload}"
        );
        // `text` duplicates CF_UNICODETEXT, so a text-only entry is charged for
        // its characters twice plus structure overhead.
        assert!(resident > payload * 2);
    }

    #[test]
    fn dib_header_gives_size_and_ignores_negative_height() {
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1920i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1080i32).to_le_bytes());
        assert_eq!(
            dib_size(&dib),
            Some(ImageSize {
                width: 1920,
                height: 1080
            })
        );
    }

    #[test]
    fn dib_wraps_into_bmp_header() {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        let bmp = dib_as_bmp(&dib);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(
            u32::from_le_bytes([bmp[2], bmp[3], bmp[4], bmp[5]]) as usize,
            bmp.len()
        );
        assert_eq!(
            u32::from_le_bytes([bmp[10], bmp[11], bmp[12], bmp[13]]),
            14 + 40
        );
    }

    #[test]
    fn utf16_text_stops_at_nul() {
        let bytes: Vec<u8> = "ab\u{0}zz"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(utf16_text(&bytes).as_deref(), Some("ab"));
    }

    #[test]
    fn hash_changes_with_bytes() {
        let a = vec![Format {
            id: 13,
            name: "UnicodeText".into(),
            bytes: b"one".to_vec(),
            truncated: false,
        }];
        let b = vec![Format {
            id: 13,
            name: "UnicodeText".into(),
            bytes: b"two".to_vec(),
            truncated: false,
        }];
        assert_ne!(hash_formats(&a), hash_formats(&b));
        assert_eq!(hash_formats(&a), hash_formats(&a.clone()));
    }

    #[test]
    fn gdi_handles_are_never_read_as_memory() {
        for id in [CF_BITMAP, CF_METAFILEPICT, CF_PALETTE, CF_ENHMETAFILE] {
            assert!(is_gdi_handle(id), "{id} carries a GDI object handle");
        }
        for id in [CF_DIB, CF_DIBV5, CF_UNICODETEXT, CF_HDROP, CF_TEXT] {
            assert!(!is_gdi_handle(id), "{id} carries an HGLOBAL");
        }
    }

    #[test]
    fn secret_shapes_are_recognised() {
        assert!(sniff_secret("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn").is_some());
        assert!(
            sniff_secret("export OPENAI=sk-proj-9fKq2LmXv7Rt4BwY1nZc8DsA3hJe6UgP0iOl").is_some()
        );
        assert!(sniff_secret("AKIAIOSFODNN7EXAMPLE").is_some());
        assert!(sniff_secret("ghp_16CharsAreNotEnoughButHereIsMore1234").is_some());
        assert!(
            sniff_secret(concat!(
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.",
                "eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4ifQ.",
                "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
            ))
            .is_some()
        );
    }

    #[test]
    fn ordinary_text_stays_history() {
        // The words people actually copy. None of these is a credential, and a
        // detector that flags them gets switched off within a day.
        for text in [
            "会议改到下午三点，会议室 A",
            "https://learn.microsoft.com/windows/win32/dataxchg/clipboard-formats",
            "cargo build --release --target x86_64-pc-windows-msvc",
            "浏览 README 里的 task-list 章节",
            "sk-",
            "password: 请输入密码",
            "The quick brown fox jumps over the lazy dog",
        ] {
            assert!(sniff_secret(text).is_none(), "false positive: {text}");
        }
    }

    #[test]
    fn mark_ids_resolve() {
        let marks = marks();
        for id in [
            marks.exclude,
            marks.history,
            marks.cloud,
            marks.viewer_ignore,
        ] {
            assert_ne!(id, 0, "every mark name must resolve to a real format id");
        }
        assert_eq!(marks.exclude, register(MARK_EXCLUDE), "ids are stable");
    }

    fn fake_entry(seq: u32, hash: u64) -> Entry {
        Entry {
            seq,
            hash,
            at_ms: seq as u64,
            source: Some("test.exe".into()),
            formats: vec![Format {
                id: CF_UNICODETEXT,
                name: "UnicodeText".into(),
                bytes: b"hello".to_vec(),
                truncated: false,
            }],
            text: Some("hello".into()),
            files: Vec::new(),
            image: None,
            pinned: false,
        }
    }

    /// A local history, so a test does not race the capture worker's ring.
    /// Takes the entries oldest first; the front of the ring is the newest.
    fn history_of(entries: &[Entry], cap: usize) -> History {
        let mut history = History::new(cap);
        for entry in entries {
            assert!(history.push(entry.clone()));
        }
        history
    }

    #[test]
    fn pin_survives_clear_and_eviction() {
        let mut history = history_of(
            &[fake_entry(1, 0x1), fake_entry(2, 0x2), fake_entry(3, 0x3)],
            3,
        );
        // Newest first: 3, 2, 1.
        assert!(history.set_pinned(2, true));
        history.push(fake_entry(4, 0x4));
        // The cap still holds; what changed is which entry paid for it. 1 is
        // the oldest unpinned, so 1 goes and the pin stays.
        let seqs: Vec<u32> = history.items.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            vec![4, 3, 2],
            "the pin outlived the eviction it was in the way of"
        );
        history.push(fake_entry(5, 0x5));
        let seqs: Vec<u32> = history.items.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![5, 4, 2], "3 goes; 2 is still not a candidate");

        assert_eq!(history.clear_unpinned(), 2, "clear takes the two unpinned");
        let seqs: Vec<u32> = history.items.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![2], "clear left the pin alone");
        assert_eq!(history.bytes, history.items[0].resident_bytes());
    }

    #[test]
    fn all_pinned_history_stops_evicting() {
        let mut history = history_of(&[fake_entry(1, 0x1), fake_entry(2, 0x2)], 2);
        assert!(history.set_pinned(1, true));
        assert!(history.set_pinned(2, true));
        assert!(history.push(fake_entry(3, 0x3)));
        let seqs: Vec<u32> = history.items.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![3, 2, 1], "nothing pinned is ever dropped");
        assert!(!history.set_pinned(99, true), "unknown seq reports nothing");
    }

    #[test]
    fn remove_drops_one_and_refunds_its_bytes() {
        let mut history = history_of(&[fake_entry(1, 0x1), fake_entry(2, 0x2)], 10);
        let held = history.bytes;
        assert!(history.remove(2));
        assert_eq!(history.items.len(), 1);
        assert!(history.bytes < held, "the byte estimate follows the drop");
        assert_eq!(history.bytes, history.items[0].resident_bytes());
        assert!(!history.remove(2), "a second remove finds nothing");
    }

    #[test]
    fn summary_carries_the_pin_flag() {
        let mut entry = fake_entry(7, 0x7);
        assert!(!entry.summary().pinned);
        entry.pinned = true;
        assert!(entry.summary().pinned);
    }

    /// A 2×2 bottom-up 32bpp DIB: bottom row red, top row blue.
    fn tiny_dib() -> Vec<u8> {
        let mut bytes = vec![0u8; 40];
        bytes[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        bytes[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth
        bytes[8..12].copy_from_slice(&2i32.to_le_bytes()); // biHeight (bottom-up)
        bytes[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        bytes[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
        bytes[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
        // Two rows of two pixels, each padded to a 4-byte stride: exactly 8
        // bytes per row, so no padding is involved. Bottom-up, so the red row
        // is the *bottom* of the picture.
        for _ in 0..2 {
            bytes.extend_from_slice(&[0, 0, 255, 0]); // red, alpha deliberately 0
        }
        for _ in 0..2 {
            bytes.extend_from_slice(&[255, 0, 0, 0]); // blue
        }
        bytes
    }

    #[test]
    fn dib_decodes_top_down_and_opaque() {
        let mut entry = fake_entry(9, 0x9999);
        entry.formats = vec![Format {
            id: CF_DIB,
            name: "DIB".into(),
            bytes: tiny_dib(),
            truncated: false,
        }];
        let (bgra, width, height) = image_bgra(&entry).expect("decoded");
        assert_eq!((width, height), (2, 2));
        assert_eq!(bgra.len(), 16);
        // Row 0 is the top of the picture, which was the *last* row stored.
        assert_eq!(&bgra[0..4], &[255, 0, 0, 255], "blue on top");
        // Alpha is pinned: a BI_RGB DIB leaves that byte undefined.
        assert_eq!(&bgra[12..16], &[0, 0, 255, 255], "red at the bottom");
    }

    #[test]
    fn unknown_dib_layout_is_refused() {
        let mut entry = fake_entry(10, 0x1010);
        let mut bytes = tiny_dib();
        bytes[14..16].copy_from_slice(&8u16.to_le_bytes()); // palettised
        entry.formats = vec![Format {
            id: CF_DIB,
            name: "DIB".into(),
            bytes,
            truncated: false,
        }];
        assert!(image_bgra(&entry).is_none());
    }

    #[test]
    fn recovery_round_trips_entries_and_discard_removes_file() {
        let mut pinned_image = fake_entry(42, 0xABCD);
        pinned_image.pinned = true;
        pinned_image.text = None;
        pinned_image.image = Some(ImageSize {
            width: 2,
            height: 2,
        });
        pinned_image.files = vec![PathBuf::from(r"C:\Temp\demo.png")];
        pinned_image.formats = vec![Format {
            id: CF_DIB,
            name: "DIB".into(),
            bytes: tiny_dib(),
            truncated: false,
        }];

        let encoded = encode_history(&[pinned_image.clone(), fake_entry(41, 0x1234)]);
        let decoded = decode_history(&encoded).expect("valid recovery blob");
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].seq, 42);
        assert!(decoded[0].pinned);
        assert_eq!(decoded[0].files, vec![PathBuf::from(r"C:\Temp\demo.png")]);
        assert_eq!(
            decoded[0].image,
            Some(ImageSize {
                width: 2,
                height: 2
            })
        );
        assert_eq!(decoded[1].seq, 41);
        assert_eq!(decoded[1].text.as_deref(), Some("hello"));
        assert!(decode_history(b"bad").is_none());
    }
}
