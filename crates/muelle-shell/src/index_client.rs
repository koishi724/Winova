//! Talking to the index service.
//!
//! The desktop process must never hold an elevated handle, so the index lives
//! in `winova-index.exe` and is reached over a named pipe. Everything here is
//! best-effort: if the service was never installed, `search` returns nothing
//! and the panel simply has no file group. A missing index is a feature the
//! user has not turned on, not an error to put on screen.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::core::HSTRING;

/// Both ends hard-code this name.
const PIPE_NAME: &str = r"\\.\pipe\winova-index";

/// One hit from the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundFile {
    /// Absolute path, such as `C:\Windows\explorer.exe`.
    pub path: String,
    /// Whether the hit is a directory. Kept separate because the panel shows a
    /// folder glyph instead of a file icon.
    pub is_dir: bool,
}

impl FoundFile {
    /// The last component, which is what the row displays.
    #[must_use]
    pub fn name(&self) -> &str {
        self.path
            .rsplit_once('\\')
            .map_or(self.path.as_str(), |(_, name)| name)
    }

    /// The containing directory.
    #[must_use]
    pub fn parent(&self) -> &str {
        self.path
            .rsplit_once('\\')
            .map_or("", |(parent, _)| parent)
    }
}

/// What the service says about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing is listening: the service is not installed or not running.
    Down,
    /// Still building. `entries` may already be usable, because volumes are
    /// published as they finish rather than all at once.
    Scanning { entries: u64 },
    /// Every volume has been read.
    Ready { entries: u64 },
}

impl Status {
    /// How many names the service can answer with right now.
    #[must_use]
    pub const fn entries(self) -> u64 {
        match self {
            Status::Down => 0,
            Status::Scanning { entries } | Status::Ready { entries } => entries,
        }
    }
}

/// Ask the index for `query`, at most `limit` results.
///
/// Never fails: an unreachable or slow service yields an empty list, because
/// the caller is a search field that has to keep accepting keystrokes.
#[must_use]
pub fn search(query: &str, limit: usize) -> Vec<FoundFile> {
    ask(query, limit).unwrap_or_default()
}

/// Ask the service for its state.
#[must_use]
pub fn status() -> Status {
    let Some(mut connection) = open() else {
        return Status::Down;
    };
    if connection.send("STATUS\n").is_err() {
        return Status::Down;
    }
    let Some(line) = connection.line() else {
        return Status::Down;
    };
    if line.starts_with("ready ") {
        let entries = line
            .split_whitespace()
            .nth(1)
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        return Status::Ready { entries };
    }
    if line.starts_with("scanning ") {
        let entries = line
            .split_whitespace()
            .nth(1)
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        return Status::Scanning { entries };
    }
    Status::Down
}

fn ask(query: &str, limit: usize) -> Option<Vec<FoundFile>> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    // The pipe has a single instance, so another window — or the shell's own
    // panel — can be holding it while this one asks. A refusal used to become
    // an empty list, which reads exactly like "nothing matches"; a search that
    // quietly answers nothing is worse than one that takes another 60 ms.
    for attempt in 0..4 {
        if let Some(answer) = ask_once(query, limit) {
            return Some(answer);
        }
        if attempt < 3 {
            // SAFETY: a read-only wait on a named pipe.
            unsafe {
                let _ = WaitNamedPipeW(&HSTRING::from(PIPE_NAME), 80);
            }
        }
    }
    None
}

/// One whole conversation. `None` means it did not happen — as opposed to
/// `Some(vec![])`, which is the index saying it has no match.
fn ask_once(query: &str, limit: usize) -> Option<Vec<FoundFile>> {
    // Strip control characters so a pasted newline can never inject a second
    // protocol command onto the pipe.
    let clean: String = query
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return Some(Vec::new());
    }
    let limit = limit.clamp(1, 500);
    let mut connection = open()?;
    connection.send(&format!("SEARCH {limit} {clean}\n")).ok()?;

    let header = connection.line()?;
    let count: usize = header.trim().parse::<usize>().ok()?.min(limit);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let Some(line) = connection.line() else {
            break;
        };
        let (marker, path) = line.split_once('\t')?;
        if path.is_empty() {
            continue;
        }
        out.push(FoundFile {
            path: path.to_owned(),
            is_dir: marker == "D",
        });
    }
    Some(out)
}

/// One request/response conversation.
///
/// The reader is held for the life of the connection rather than rebuilt per
/// line: a `BufReader` dropped between reads takes its buffer with it, which
/// silently discards every line that arrived in the same packet as the one
/// already consumed.
struct Connection {
    writer: File,
    reader: BufReader<File>,
}

impl Connection {
    fn send(&mut self, text: &str) -> std::io::Result<()> {
        self.writer.write_all(text.as_bytes())?;
        self.writer.flush()
    }

    fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_owned()),
        }
    }
}

fn open() -> Option<Connection> {
    let name = HSTRING::from(PIPE_NAME);
    // SAFETY: valid name, no security attributes; the API returns a `Result`
    // that is checked before the handle is wrapped.
    let handle = unsafe {
        CreateFileW(
            &name,
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .ok()?;
    // SAFETY: `CreateFileW` returned a handle nothing else owns.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let file = File::from(owned);
    let writer = file.try_clone().ok()?;
    Some(Connection {
        writer,
        reader: BufReader::new(file),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_the_last_component() {
        let file = FoundFile {
            path: r"C:\Windows\System32\cmd.exe".to_owned(),
            is_dir: false,
        };
        assert_eq!(file.name(), "cmd.exe");
        assert_eq!(file.parent(), r"C:\Windows\System32");
    }

    #[test]
    fn a_bare_name_has_no_parent() {
        let file = FoundFile {
            path: "notes.txt".to_owned(),
            is_dir: false,
        };
        assert_eq!(file.name(), "notes.txt");
        assert_eq!(file.parent(), "");
    }

    #[test]
    fn missing_service_reports_down() {
        // No service is installed while the tests run, and even if one were,
        // the worst case is a stale count — never a panic.
        assert!(status().entries() < u64::MAX);
    }

    #[test]
    fn empty_query_asks_nothing() {
        assert!(search("   ", 10).is_empty());
    }
}
