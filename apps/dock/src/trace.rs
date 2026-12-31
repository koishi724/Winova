//! A log of its own, so the evidence outlives the way the shell was started.
//!
//! `stderr` is only kept when the shell is launched by the restart script: a
//! guard restart hands it nowhere at all, and that is exactly when the
//! interesting failure happens. This writes to `%LOCALAPPDATA%\Winova\trace.log`
//! instead — appended, one line per event, with the process id so two
//! instances cannot be confused.

use std::fmt;
use std::io::Write;

/// Appends one line. Never fails loudly: a diagnostic that can crash the shell
/// is worse than no diagnostic.
pub fn line(args: fmt::Arguments<'_>) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = chrono::Local::now().format("%H:%M:%S%.3f");
    // One `write_all` for the whole line: two threads logging at once would
    // otherwise splice their characters into each other, which is exactly what
    // the first run of this log looked like.
    let line = format!("{stamp} [{}] {args}\n", std::process::id());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("trace.log"))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// `trace!("…")`, with the same formatting as `eprintln!`.
macro_rules! trace {
    ($($arg:tt)*) => {
        $crate::trace::line(format_args!($($arg)*))
    };
}

pub(crate) use trace;
