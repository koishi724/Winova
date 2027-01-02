//! `winova-content.exe` — on-demand local full-text document content indexer.
//! Spawned only while `config.content_search.enabled` is true (0 processes when
//! off). Single writer thread + read-only WAL pipe readers, zero polling when idle.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod db;
mod extract;
mod pipe;
mod watcher;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use pipe::SharedState;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::core::PCWSTR;

fn main() {
    // Single instance guard: Global\WinovaContentMutex.
    let mutex_name: Vec<u16> = "Global\\WinovaContentMutex"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: named global mutex kept open for the lifetime of this process.
    let mutex = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) };
    if let Ok(ref h) = mutex {
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(*h);
            }
            return;
        }
    }

    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .map(|c| c.content_search)
        .unwrap_or_default();
    let roots = watcher::default_roots(&cfg.extra_roots);

    let (reindex_tx, reindex_rx) = mpsc::channel::<()>();
    let (fs_tx, fs_rx) = mpsc::channel::<PathBuf>();

    let shared = Arc::new(SharedState {
        db_path: db::default_db_path(),
        scanning: AtomicBool::new(true),
        reindex_requested: AtomicBool::new(false),
        reindex_tx,
    });

    // Start the pipe server first: `status` and `search` respond within the first
    // second even while the initial full scan is still building.
    let _pipe_handle = pipe::start_server(Arc::clone(&shared));

    watcher::spawn_watchers(&roots, fs_tx);

    let index_shared = Arc::clone(&shared);
    thread::Builder::new()
        .name("winova-content-index".into())
        .spawn(move || {
            run_index_loop(&roots, &index_shared, reindex_rx, fs_rx);
        })
        .ok();

    // Main thread sleeps indefinitely (0% CPU); child threads drive all work.
    loop {
        thread::park_timeout(Duration::from_secs(3600));
    }
}

fn run_index_loop(
    roots: &[PathBuf],
    shared: &Arc<SharedState>,
    reindex_rx: mpsc::Receiver<()>,
    fs_rx: mpsc::Receiver<PathBuf>,
) {
    // SAFETY: lowers priority of our own current thread for background IO/CPU.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let Some(mut db) = open_writer_retry() else {
        shared.scanning.store(false, Ordering::Release);
        return;
    };

    run_scan(&mut db, roots, shared);

    loop {
        // Block up to 500 ms waiting for a reindex command; on timeout check fs events.
        match reindex_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(()) => {
                run_scan(&mut db, roots, shared);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }

        match fs_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(first) => {
                let mut batch = HashSet::new();
                watcher::collect_debounced(&fs_rx, first, &mut batch);
                watcher::apply_changed_paths(&mut db, &batch);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        if shared.reindex_requested.swap(false, Ordering::AcqRel) {
            run_scan(&mut db, roots, shared);
        }
    }
}

fn open_writer_retry() -> Option<db::ContentDb> {
    for _ in 0..10 {
        if let Ok(d) = db::ContentDb::open_default() {
            return Some(d);
        }
        thread::sleep(Duration::from_millis(300));
    }
    None
}

fn run_scan(db: &mut db::ContentDb, roots: &[PathBuf], shared: &SharedState) {
    shared.scanning.store(true, Ordering::Release);
    shared.reindex_requested.store(false, Ordering::Release);
    watcher::full_incremental_scan(db, roots);
    shared.scanning.store(false, Ordering::Release);
}
