//! Timing probe for the dock's UI thread.
//!
//! `WINOVA_PERF_PROBE=1` makes the hot paths report how long they held the
//! message loop. Everything is a no-op otherwise: the flag is read once and the
//! guard costs a single `Instant::now()` per call.

use std::{
    io::Write,
    sync::OnceLock,
    time::Instant,
};

static ON: OnceLock<bool> = OnceLock::new();

pub fn enabled() -> bool {
    *ON.get_or_init(|| std::env::var_os("WINOVA_PERF_PROBE").is_some())
}

fn append(line: &str) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("perf.log"))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Logs one `name ms` line when `started` is older than `threshold_ms`.
pub fn since(name: &str, started: Instant, threshold_ms: f64) {
    if !enabled() {
        return;
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    if ms < threshold_ms {
        return;
    }
    let stamp = chrono::Local::now().format("%H:%M:%S%.3f");
    append(&format!("{stamp} {name} {ms:.1}ms\n"));
}

pub fn note(name: &str, detail: &str) {
    if !enabled() {
        return;
    }
    let stamp = chrono::Local::now().format("%H:%M:%S%.3f");
    append(&format!("{stamp} {name} {detail}\n"));
}

/// Records how long the enclosing scope ran, on every exit path.
pub struct Guard {
    name: &'static str,
    started: Instant,
    threshold_ms: f64,
}

impl Guard {
    pub fn new(name: &'static str, threshold_ms: f64) -> Self {
        Self {
            name,
            started: Instant::now(),
            threshold_ms,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        since(self.name, self.started, self.threshold_ms);
    }
}
