//! Scanning the volumes, following their journals, and answering the panel.
//!
//! One process, one catalogue, four states: loading a snapshot, building from
//! the MFT, following journals, and (if the MFT refuses) degraded to a
//! directory walk. The catalogue is published atomically, so a query either
//! sees a complete index or gets an empty answer — never a half-built one whose
//! misses the user would misread as "the file is not there".
//!
//! # Why the journal matters as much as the scan
//!
//! The scan is what makes the index exist; the journal is what keeps it true.
//! Without it, a file saved a minute ago is simply not findable, and the only
//! cure is re-reading a whole volume — six seconds of disk on every boot, for a
//! list that changed by a few hundred names. So the catalogue is written out
//! with the journal position it ended at, mapped back on the next start, and
//! brought up to date from that position.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use muelle_index::journal::{self, Change, Position};
use muelle_index::store;
use muelle_index::{
    Catalog, DIR, Entry, Event, NO_PARENT, SYNTHETIC, Skip, fid_key, read_volume, search, walk,
};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::core::HSTRING;

use crate::pipe;

/// `DRIVE_FIXED` from `GetDriveTypeW`. The `windows` crate does not export it,
/// so it is spelled out here rather than pulled in from another module.
const DRIVE_FIXED: u32 = 3;

/// Environment variable that overrides where the snapshot lives.
///
/// Exists so a test or a second instance can be pointed at a scratch file
/// instead of the machine-wide one.
const STORE_ENV: &str = "WINOVA_INDEX_STORE";

/// Environment variable that turns persistence off, for a scan that is only
/// being measured.
const READ_ONLY_ENV: &str = "WINOVA_INDEX_READONLY";

/// Fewest entries a snapshot is allowed to hold.
///
/// Every Windows machine has thousands of files; a build that ends up below
/// this did not scan the machine, it failed quietly. The number only has to be
/// far below any real machine and far above any accident, so it is round.
const MIN_ENTRIES: usize = 1_000;

/// How long to wait between journal polls when the last one found nothing.
///
/// A file saved by an editor has to show up in search before the user has
/// finished typing its name, and an editor saves in a handful of milliseconds,
/// so two seconds is generous. A poll with nothing to do costs one ioctl.
const POLL_IDLE: Duration = Duration::from_secs(2);

/// How long to wait after a poll that found changes.
///
/// Catching up means one batch after another; sleeping the idle interval here
/// would stretch a large backlog into minutes.
const POLL_BUSY: Duration = Duration::from_millis(200);

/// Rewrite the snapshot once the journal has grown this far past it.
///
/// The position saved with a snapshot stops being replayable when the journal
/// wraps, and a wrapped journal means a full rescan of the volume. Half the
/// journal is early enough never to be surprised, and rare enough to be worth
/// the couple of hundred milliseconds it costs.
const SNAPSHOT_SHARE: u64 = 2;

/// What a system volume's USN journal is allocated.
///
/// Used only to decide when a snapshot is due; the real size is read from each
/// journal but not carried around, because a wrong estimate here costs an
/// earlier rewrite, not a wrong answer.
const ASSUMED_JOURNAL_BYTES: u64 = 32 << 20;

/// Everything the connection handlers and the journal thread share.
pub struct State {
    catalog: RwLock<Catalog>,
    ready: AtomicBool,
    /// Something changed since the last snapshot.
    dirty: AtomicBool,
    /// Full rescan requested over the pipe (`RESCAN`) or by volume change.
    rescan_requested: AtomicBool,
    /// Whether to write a snapshot at all.
    persist: bool,
    files: AtomicU64,
    dirs: AtomicU64,
    /// Where the snapshot on disk ends, per drive letter. Distinct from the
    /// position inside the catalogue, which keeps advancing after it.
    saved: Mutex<HashMap<u8, Position>>,
    store: PathBuf,
}

impl State {
    /// An empty state, ready to be filled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            catalog: RwLock::new(Catalog::new()),
            ready: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            rescan_requested: AtomicBool::new(false),
            persist: std::env::var_os(READ_ONLY_ENV).is_none(),
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            saved: Mutex::new(HashMap::new()),
            store: store_path(),
        }
    }

    /// Load the snapshot if there is one, otherwise read the MFT.
    ///
    /// Returns whether the catalogue came from disk, which is the difference
    /// between a start that takes milliseconds and one that takes seconds.
    pub fn start(&self) -> bool {
        if self.open() {
            return true;
        }
        self.build(None);
        false
    }

    /// Map the snapshot without scanning anything.
    ///
    /// Separate from [`State::start`] because it is the one thing that can be
    /// checked without elevation: mapping a file needs no privileges, so
    /// `--load` proves the format at full size on an ordinary account while
    /// `--scan` needs an elevated one.
    pub fn open(&self) -> bool {
        let Some(bytes) = self.load() else {
            return false;
        };
        self.refresh_counts();
        self.ready.store(true, Ordering::Release);
        eprintln!(
            "winova-index: 已载入快照 {:.1} MB，{} 条（{} 文件 / {} 目录），映射中：{}",
            bytes as f64 / (1024.0 * 1024.0),
            self.count(),
            self.files.load(Ordering::Relaxed),
            self.dirs.load(Ordering::Relaxed),
            self.catalog.read().is_ok_and(|catalog| catalog.is_mapped())
        );
        true
    }

    /// Read every fixed volume into the catalogue and publish it.
    ///
    /// The MFT is tried first because it is the whole reason this process
    /// exists; a refusal (no elevation, a volume that is not NTFS) falls back to
    /// the directory walk so the service still produces something useful.
    pub fn build(&self, letters: Option<Vec<char>>) {
        self.ready.store(false, Ordering::Release);
        self.files.store(0, Ordering::Relaxed);
        self.dirs.store(0, Ordering::Relaxed);
        let mut catalog = Catalog::new();
        let skip = Skip::default();
        let volumes = letters.unwrap_or_else(fixed_drives);
        let mut positions: HashMap<u8, Position> = HashMap::new();

        for (position, letter) in volumes.iter().enumerate() {
            let letter = *letter;
            let label = format!("{letter}:");
            let root = catalog.add_root(&label);

            // Read the journal position *before* the scan. Anything created
            // while the MFT is being enumerated is then replayed afterwards
            // instead of falling between the two.
            let head = journal::catch_up(letter, None)
                .ok()
                .map(|read| read.position);

            let started = std::time::Instant::now();
            // Enumeration on a damaged volume can sit inside one kernel call
            // for minutes; without these lines the scan looks dead rather than
            // stuck, and there is no way to tell which record number ate it.
            let mut events = |event: Event| match event {
                Event::Progress(records) => eprintln!(
                    "winova-index: {label} 已读 {records} 条，{:.1}s",
                    started.elapsed().as_secs_f64()
                ),
                Event::Stalled { from, to, attempt } => eprintln!(
                    "winova-index: {label} 记录号 {from} 起内核 {:.0}s 无响应，已取消，跳到 {to} 继续（第 {attempt} 次）",
                    muelle_index::mft::stall_timeout().as_secs_f64()
                ),
                Event::GaveUp { attempt } => eprintln!(
                    "winova-index: {label} 连续 {attempt} 次停滞，该卷剩余部分未入索引（可跑 chkdsk {letter}: /scan 查卷）"
                ),
                Event::Capped { limit } => eprintln!(
                    "winova-index: {label} 撞到 {limit} 条上限，该卷剩余部分未入索引"
                ),
            };
            let stats = match read_volume(&mut catalog, root, letter, &skip, &mut events) {
                Ok(stats) => {
                    if let Some(head) = head
                        && let Some(record) = catalog
                            .volumes_mut()
                            .iter_mut()
                            .find(|volume| volume.letter == letter as u8)
                    {
                        record.journal_id = head.journal_id;
                        record.next_usn = head.next_usn;
                        positions.insert(letter as u8, head);
                    }
                    stats
                }
                Err(error) => {
                    eprintln!("winova-index: {label} MFT 不可读（{error}），改用目录遍历");
                    walk(&mut catalog, root, Path::new(&format!("{label}\\")), &skip)
                }
            };
            self.files.fetch_add(stats.files as u64, Ordering::Relaxed);
            self.dirs.fetch_add(stats.dirs as u64, Ordering::Relaxed);
            eprintln!(
                "winova-index: {label} {} 文件 / {} 目录（跳过 {}，不可读 {}），耗时 {:.2}s",
                stats.files,
                stats.dirs,
                stats.skipped,
                stats.errors,
                started.elapsed().as_secs_f64()
            );

            // A successful enumeration that yields nothing is never a real
            // result: every fixed disk has at least a few thousand entries.
            // Saying so turns a silent zero into a lead, instead of letting it
            // look like a clean scan of an empty volume.
            if stats.files == 0 && stats.dirs == 0 && stats.skipped == 0 {
                eprintln!(
                    "winova-index: {label} 枚举成功却一条记录都没有，这不正常。跑 --probe {letter} 看原始应答。"
                );
            }

            // Publish after every volume rather than at the end. A spinning
            // disk takes minutes to walk, and a user who has already indexed
            // C: should be able to search it while D: is still going. The
            // clone is a flat memcpy of two vectors, tens of milliseconds —
            // but it is a second copy of everything indexed so far, so it is
            // skipped for the last volume: that copy would be freed by the
            // final publish a few milliseconds later, after doubling the peak
            // footprint for nothing.
            if position + 1 < volumes.len()
                && let Ok(mut slot) = self.catalog.write()
            {
                *slot = catalog.clone();
            }
        }

        // The build is over; hand back what doubling over-reserved, pack the
        // entries so the snapshot is dense and its key array sorted, and only
        // then let the first query in.
        catalog.shrink();
        catalog.seal();
        self.report(&catalog);
        if let Ok(mut slot) = self.catalog.write() {
            *slot = catalog;
        }
        if let Ok(mut saved) = self.saved.lock() {
            saved.extend(positions);
        }
        self.ready.store(true, Ordering::Release);
        self.dirty.store(true, Ordering::Release);
        self.snapshot();
    }

    /// Print the size of the catalogue and where it went.
    fn report(&self, catalog: &Catalog) {
        let entries = catalog.len();
        let private = catalog.memory_bytes();
        let (used, slots, name_used, name_slots) = catalog.layout();
        eprintln!(
            "winova-index: 索引完成，{} 条，私有内存 {:.1} MB（{:.1} 字节/条），快照 {:.1} MB",
            entries,
            private as f64 / (1024.0 * 1024.0),
            if entries == 0 {
                0.0
            } else {
                private as f64 / entries as f64
            },
            catalog.snapshot_bytes() as f64 / (1024.0 * 1024.0)
        );
        eprintln!(
            "winova-index: 明细 条目 {used}/{slots}（{} 字节/条），名字 {:.1}/{:.1} MB（均 {:.1} 字节）",
            size_of::<Entry>(),
            name_used as f64 / (1024.0 * 1024.0),
            name_slots as f64 / (1024.0 * 1024.0),
            if entries == 0 {
                0.0
            } else {
                name_used as f64 / entries as f64
            }
        );
    }

    /// Map the snapshot, or report why not.
    ///
    /// A snapshot that fails to load is not an error: it means the volume set
    /// changed, the format moved on, or the file was written by a build that
    /// crashed. Every one of those is answered by scanning instead.
    fn load(&self) -> Option<u64> {
        let bytes = std::fs::metadata(&self.store)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if bytes == 0 {
            return None;
        }
        let catalog = match store::load(&self.store) {
            Ok(catalog) => catalog,
            Err(error) => {
                eprintln!("winova-index: 快照不可用（{error}），重新扫描");
                return None;
            }
        };

        let saved: HashMap<u8, Position> = catalog
            .volumes()
            .iter()
            .map(|volume| {
                (
                    volume.letter,
                    Position {
                        journal_id: volume.journal_id,
                        next_usn: volume.next_usn,
                    },
                )
            })
            .collect();
        let current = fixed_drives();
        if !same_volumes(&saved, &current) {
            let indexed: Vec<char> = saved.keys().map(|letter| char::from(*letter)).collect();
            eprintln!("winova-index: 快照里的卷 {indexed:?} 与当前 {current:?} 不符，重新扫描");
            return None;
        }
        // A volume whose journal was never read has no position to replay from.
        // That is not a reason to throw the snapshot away: the entries are still
        // correct as of the scan, and the only cost is that changes on that one
        // volume go unnoticed until the next full scan. Rejecting the whole
        // snapshot over it meant one walked volume (a volume the MFT refused,
        // say) sent every other volume back through a full scan on every boot.
        let blind: Vec<char> = saved
            .iter()
            .filter(|(_, position)| position.journal_id == 0)
            .map(|(letter, _)| char::from(*letter))
            .collect();
        if !blind.is_empty() {
            eprintln!(
                "winova-index: 快照里 {blind:?} 没有日志位置，这些卷的变化只能下次全量扫描才看到"
            );
        }

        if let Ok(mut slot) = self.catalog.write() {
            *slot = catalog;
        }
        if let Ok(mut slot) = self.saved.lock() {
            *slot = saved;
        }
        Some(bytes)
    }

    /// Write the catalogue and the journal position it ended at.
    ///
    /// Holds the write lock across the seal and the write, because the two have
    /// to describe the same moment: a position saved ahead of the entries would
    /// silently skip whatever happened in between. The stall is a few hundred
    /// milliseconds, a handful of times a week.
    fn snapshot(&self) {
        if !self.persist || !self.dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        let Ok(mut catalog) = self.catalog.write() else {
            return;
        };
        if catalog.is_empty() {
            return;
        }
        // A scan that came back with a handful of entries did not see the
        // machine — it hit a bug, a permission wall, or a volume that answered
        // nothing. Writing that over a working snapshot would replace an index
        // of millions with an index of two hundred, and the next start would
        // faithfully load the wreck, so the file is left alone instead.
        if catalog.len() < MIN_ENTRIES {
            eprintln!(
                "winova-index: 只有 {} 条，太少了，不覆盖已有快照（先看上面的扫描输出）",
                catalog.len()
            );
            return;
        }
        catalog.seal();
        let started = std::time::Instant::now();
        match store::save(&catalog, &self.store) {
            Ok(bytes) => {
                if let Ok(mut saved) = self.saved.lock() {
                    saved.clear();
                    for volume in catalog.volumes() {
                        saved.insert(
                            volume.letter,
                            Position {
                                journal_id: volume.journal_id,
                                next_usn: volume.next_usn,
                            },
                        );
                    }
                }
                // Re-map the freshly saved snapshot immediately so `seal()`'s
                // 70–176 MB owned heap vectors are returned to the OS and the
                // live process stays on shared file-backed pages (~2 MB private).
                match store::load(&self.store) {
                    Ok(mapped) => {
                        *catalog = mapped;
                    }
                    Err(error) => {
                        eprintln!("winova-index: 快照重映射失败（继续使用堆副本）：{error}");
                    }
                }
                eprintln!(
                    "winova-index: 快照已写入 {}，{:.1} MB，耗时 {:.0} ms，映射中：{}",
                    self.store.display(),
                    bytes as f64 / (1024.0 * 1024.0),
                    started.elapsed().as_secs_f64() * 1000.0,
                    catalog.is_mapped()
                );
            }
            Err(error) => {
                eprintln!("winova-index: 快照写入失败：{error}");
                self.dirty.store(true, Ordering::Release);
            }
        }
        drop(catalog);
        self.refresh_counts();
        release_pages();
    }

    /// Recount files and directories from the catalogue itself.
    ///
    /// The running counters are cheap but they drift: a volume rescanned after
    /// its journal wrapped shadows the entries it replaces until the next seal.
    /// Whenever the catalogue is rewritten, this is what puts the number back.
    fn refresh_counts(&self) {
        let Ok(catalog) = self.catalog.read() else {
            return;
        };
        let mut files = 0_u64;
        let mut dirs = 0_u64;
        for index in 0..catalog.len() as u32 {
            if catalog.is_dead(index) || catalog.has(index, SYNTHETIC) {
                continue;
            }
            if catalog.is_dir(index) {
                dirs += 1;
            } else {
                files += 1;
            }
        }
        self.files.store(files, Ordering::Relaxed);
        self.dirs.store(dirs, Ordering::Relaxed);
    }

    /// Answer one request line.
    #[must_use]
    pub fn answer(&self, request: &str) -> String {
        let request = request.trim();
        if request.eq_ignore_ascii_case("PING") {
            return "PONG\n".to_owned();
        }
        if request.eq_ignore_ascii_case("STATUS") {
            let files = self.files.load(Ordering::Relaxed);
            let dirs = self.dirs.load(Ordering::Relaxed);
            let entries = self.count();
            // The entry count is reported in both stages: volumes are
            // published as they finish, so a half-scanned index is already
            // worth querying and the caller needs to know that.
            let stage = if self.ready.load(Ordering::Acquire) {
                "ready"
            } else {
                "scanning"
            };
            return format!("{stage} {entries} {files} {dirs}\n");
        }
        if request.eq_ignore_ascii_case("VOLUMES") {
            let Ok(catalog) = self.catalog.read() else {
                return "0\n".to_owned();
            };
            let vols = catalog.volumes();
            let mut out = format!("{}\n", vols.len());
            for v in vols {
                out.push_str(&format!(
                    "{}:\troot={}\tjournal={:#x}\tnext_usn={}\n",
                    char::from(v.letter),
                    v.root,
                    v.journal_id,
                    v.next_usn
                ));
            }
            return out;
        }
        if request.eq_ignore_ascii_case("RESCAN") {
            self.rescan_requested.store(true, Ordering::Release);
            return "OK\n".to_owned();
        }
        if let Some(rest) = request.strip_prefix("SEARCH ") {
            let mut parts = rest.splitn(2, ' ');
            let limit = parts
                .next()
                .and_then(|text| text.parse::<usize>().ok())
                .unwrap_or(30)
                .clamp(1, 500);
            let query = parts.next().unwrap_or("").trim();
            return self.results(query, limit);
        }
        "ERR unknown\n".to_owned()
    }

    fn results(&self, query: &str, limit: usize) -> String {
        if query.is_empty() {
            return "0\n".to_owned();
        }
        let Ok(catalog) = self.catalog.read() else {
            return "0\n".to_owned();
        };
        let hits = search(&catalog, query, limit);
        let mut body = String::with_capacity(hits.len() * 96);
        let mut kept = 0_usize;
        for hit in hits {
            // A record can outlive its directory by one journal poll: the
            // delete record for a folder's contents and the one for the folder
            // do not have to arrive together. A path through a deleted folder
            // is not a result worth offering.
            if has_dead_ancestor(&catalog, hit.index) {
                continue;
            }
            body.push(if catalog.is_dir(hit.index) { 'D' } else { 'F' });
            body.push('\t');
            body.push_str(&catalog.path(hit.index));
            body.push('\n');
            kept += 1;
        }
        let mut out = kept.to_string();
        out.push('\n');
        out.push_str(&body);
        out
    }

    fn count(&self) -> usize {
        self.catalog.read().map_or(0, |catalog| catalog.len())
    }

    /// Time `query` against the built catalogue and print the numbers.
    ///
    /// Only reachable from `--scan`; the point is to measure the real cost of
    /// the ranking pass over a real catalogue without a pipe, a panel or an
    /// elevated task in the way.
    pub fn bench(&self, query: &str) {
        let Ok(catalog) = self.catalog.read() else {
            println!("winova-index: 没有索引可测");
            return;
        };
        const ROUNDS: u32 = 10;
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(4);
        // Comma-separated, so one run can contrast a query that matches nothing
        // with one that matches everywhere: the first is the cost of the scan,
        // the second adds the ranking. Both worker counts are timed so the
        // parallel win can be read off the same run rather than argued about.
        for query in query.split(',').map(str::trim).filter(|q| !q.is_empty()) {
            let started = std::time::Instant::now();
            let hits = search(&catalog, query, 30);
            let first = started.elapsed().as_secs_f64() * 1000.0;

            let started = std::time::Instant::now();
            for _ in 0..ROUNDS {
                let _ = muelle_index::search_with(&catalog, query, 30, 1);
            }
            let serial = started.elapsed().as_secs_f64() / f64::from(ROUNDS) * 1000.0;

            let started = std::time::Instant::now();
            for _ in 0..ROUNDS {
                let _ = search(&catalog, query, 30);
            }
            let each = started.elapsed().as_secs_f64() / f64::from(ROUNDS) * 1000.0;
            println!(
                "winova-index: 查询「{query}」首查 {first:.1} ms，单线程 {serial:.1} ms，{workers} 线程 {each:.1} ms，{} 条结果",
                hits.len()
            );
        }
    }

    /// Keep the catalogue up to date from the volumes' journals, forever.
    ///
    /// One loop for every volume: the polls are sequential, so a slow disk
    /// delays the others by one ioctl instead of blocking a thread of its own,
    /// and an idle poll costs nothing measurable.
    pub fn follow(self: Arc<Self>) {
        let mut last_volume_check = std::time::Instant::now();
        loop {
            if self.rescan_requested.swap(false, Ordering::AcqRel) {
                eprintln!("winova-index: 收到 RESCAN 请求，开始全量重建");
                self.build(None);
                last_volume_check = std::time::Instant::now();
                continue;
            }
            if last_volume_check.elapsed() >= Duration::from_secs(30) {
                last_volume_check = std::time::Instant::now();
                if self.volumes_changed() {
                    eprintln!("winova-index: 检测到固定磁盘列表变化，开始全量重建");
                    self.build(None);
                    continue;
                }
            }
            let busy = self.poll_once();
            if self.wants_snapshot() {
                self.dirty.store(true, Ordering::Release);
                self.snapshot();
            }
            std::thread::sleep(if busy { POLL_BUSY } else { POLL_IDLE });
        }
    }

    fn volumes_changed(&self) -> bool {
        let current = fixed_drives();
        let Ok(catalog) = self.catalog.read() else {
            return false;
        };
        if catalog.volumes().len() != current.len() {
            return true;
        }
        !current.iter().all(|letter| {
            catalog
                .volumes()
                .iter()
                .any(|v| v.letter == (*letter as u8))
        })
    }

    /// Read every volume's journal once and apply what it found.
    ///
    /// Returns whether anything changed, which decides how long to wait before
    /// the next poll.
    fn poll_once(&self) -> bool {
        let volumes: Vec<(u8, u32, Position)> = {
            let Ok(catalog) = self.catalog.read() else {
                return false;
            };
            catalog
                .volumes()
                .iter()
                .filter(|volume| volume.journal_id != 0)
                .map(|volume| {
                    (
                        volume.letter,
                        volume.root,
                        Position {
                            journal_id: volume.journal_id,
                            next_usn: volume.next_usn,
                        },
                    )
                })
                .collect()
        };

        let mut changed = false;
        for (letter, root, from) in volumes {
            let letter = char::from(letter);
            let read = match journal::catch_up(letter, Some(from)) {
                Ok(read) => read,
                Err(error) => {
                    eprintln!("winova-index: {letter}: 读日志失败（{error}），跳过本轮");
                    continue;
                }
            };
            if read.stale {
                eprintln!("winova-index: {letter}: 日志已不可续读，重新扫描该卷");
                self.rescan(letter);
                changed = true;
                continue;
            }
            if self.apply(letter, root, &read.changes, read.position) > 0 {
                changed = true;
            }
        }
        changed
    }

    /// Apply one journal batch for `letter`, whose root entry is `root`.
    ///
    /// Returns how many entries were added or removed.
    fn apply(&self, letter: char, root: u32, changes: &[Change], position: Position) -> usize {
        let skip = Skip::default();
        let Ok(mut catalog) = self.catalog.write() else {
            return 0;
        };
        let Some(volume) = catalog.volume_index_by_letter(letter as u8) else {
            return 0;
        };
        let mut touched = 0_usize;
        let (mut files, mut dirs) = (0_i64, 0_i64);

        for change in changes {
            let key = fid_key(volume, change.record);
            if change.gone {
                if let Some(index) = catalog.find_fid(key)
                    && catalog.mark_dead(index)
                {
                    if catalog.is_dir(index) {
                        dirs -= 1;
                    } else {
                        files -= 1;
                    }
                    touched += 1;
                }
                continue;
            }
            // NTFS's own bookkeeping is not worth indexing.
            if change.parent_record == 5 && change.name.starts_with('$') {
                continue;
            }
            let existing = catalog.find_fid(key);
            // Moving something into a directory the scan never descended into
            // arrives as a plain rename whose new parent has no entry. That is
            // what deleting to the recycle bin looks like: the record is still
            // there, under a name and a path it no longer occupies.
            //
            // The old entry is removed either way. It used to be left behind,
            // because the parent lookup came first and simply `continue`d —
            // which is why a folder deleted to the bin stayed findable for as
            // long as the index lived.
            let skipped_name = change.flags & DIR != 0 && skip.excludes(&change.name);
            let parent = catalog
                .find_parent(fid_key(volume, change.parent_record), root)
                .filter(|_| !skipped_name);
            let Some(parent) = parent else {
                if let Some(existing) = existing
                    && catalog.mark_dead(existing)
                {
                    if catalog.is_dir(existing) {
                        dirs -= 1;
                    } else {
                        files -= 1;
                    }
                    touched += 1;
                }
                continue;
            };
            let mut renamed_dir: Option<u32> = None;
            if let Some(existing) = existing {
                if catalog.effective_parent(existing) == parent
                    && catalog.name(existing) == change.name
                {
                    continue;
                }
                // A rename arrives as its new name only, so the old entry has
                // to go: leaving it would keep the file findable under a name
                // it no longer has. For directories, record a parent redirect
                // to the newly pushed index so every child in its subtree stays
                // reachable under the new name/parent without mutating the mmap.
                let was_dir = catalog.is_dir(existing);
                catalog.mark_dead(existing);
                if was_dir {
                    dirs -= 1;
                    renamed_dir = Some(existing);
                } else {
                    files -= 1;
                }
            }
            let flags = change.flags;
            let inserted = catalog.push_with_fid(key, parent, &change.name, flags, 0);
            if let Some(old_dir) = renamed_dir
                && flags & DIR != 0
            {
                catalog.redirect_parent(old_dir, inserted);
            }
            if flags & DIR != 0 {
                dirs += 1;
            } else {
                files += 1;
            }
            touched += 1;
        }

        if let Some(volume) = catalog
            .volumes_mut()
            .iter_mut()
            .find(|volume| volume.letter == letter as u8)
        {
            volume.next_usn = position.next_usn;
        }
        let wants_seal = catalog.wants_seal();
        drop(catalog);

        bump(&self.files, files);
        bump(&self.dirs, dirs);
        if touched > 0 {
            self.dirty.store(true, Ordering::Release);
        }
        if wants_seal {
            // Packing renumbers every entry, so it has to happen with nobody
            // reading and the next batch has to look the root up again — both
            // of which `poll_once` does.
            if let Ok(mut catalog) = self.catalog.write() {
                catalog.seal();
                self.report(&catalog);
            }
            self.refresh_counts();
        }
        touched
    }

    /// Re-read one volume from the MFT, when its journal can no longer describe
    /// what changed.
    fn rescan(&self, letter: char) {
        let Ok(head) = journal::catch_up(letter, None) else {
            return;
        };
        let mut scratch = Catalog::new();
        let new_root = scratch.add_root(&format!("{letter}:"));
        if let Some(record) = scratch.volumes_mut().first_mut() {
            record.journal_id = head.position.journal_id;
            record.next_usn = head.position.next_usn;
        }
        let mut quiet = |event: Event| {
            if let Event::Stalled { from, to, .. } = event {
                eprintln!("winova-index: {letter}: 重扫在记录号 {from} 处停滞，跳到 {to} 继续");
            }
        };
        let Ok(stats) = read_volume(&mut scratch, new_root, letter, &Skip::default(), &mut quiet)
        else {
            eprintln!("winova-index: {letter}: 重新扫描失败");
            return;
        };
        scratch.seal();
        eprintln!(
            "winova-index: {letter}: 重新扫描 {} 文件 / {} 目录",
            stats.files, stats.dirs
        );

        let Ok(mut catalog) = self.catalog.write() else {
            return;
        };
        let Some(root) = catalog.volume_root(letter as u8) else {
            return;
        };
        replace_volume(&mut catalog, root, &scratch);
        if let Some(volume) = catalog
            .volumes_mut()
            .iter_mut()
            .find(|volume| volume.letter == letter as u8)
        {
            volume.journal_id = head.position.journal_id;
            volume.next_usn = head.position.next_usn;
        }
        catalog.seal();
        self.report(&catalog);
        drop(catalog);
        self.dirty.store(true, Ordering::Release);
        self.refresh_counts();
    }

    /// Whether the journals have grown far enough past the snapshot to be worth
    /// writing a new one.
    fn wants_snapshot(&self) -> bool {
        if !self.persist {
            return false;
        }
        // Catalogue first, then the saved map, which is the same order
        // `snapshot` takes them in. Reversing it here would be a deadlock
        // waiting for a second caller.
        let Ok(catalog) = self.catalog.read() else {
            return false;
        };
        let Ok(saved) = self.saved.lock() else {
            return false;
        };
        catalog.volumes().iter().any(|volume| {
            saved.get(&volume.letter).is_some_and(|previous| {
                volume.next_usn.saturating_sub(previous.next_usn)
                    > ASSUMED_JOURNAL_BYTES / SNAPSHOT_SHARE
            })
        })
    }

    /// Where the snapshot lives.
    #[must_use]
    pub fn store(&self) -> &Path {
        &self.store
    }
}

/// Hands back the pages a compaction just finished with.
///
/// Sealing turns the whole catalogue into heap arrays — about 176 MB on a
/// three-million-entry machine — and nothing gives those pages up again until
/// memory pressure does, which took fifteen minutes of slow decay here. The
/// array stays valid; only the resident copy goes, and the pages come back from
/// standby the first time a lookup touches them. Called at the end of a
/// snapshot, so the trim lands once per compaction rather than on a timer.
fn release_pages() {
    // SAFETY: The pseudo-handle for the current process needs no closing, and a
    // size of (SIZE_T)-1 for both is the documented "trim what is not in use".
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Add a signed count to an unsigned counter.
fn bump(counter: &AtomicU64, delta: i64) {
    if delta >= 0 {
        counter.fetch_add(delta.unsigned_abs(), Ordering::Relaxed);
    } else {
        counter.fetch_sub(delta.unsigned_abs(), Ordering::Relaxed);
    }
}

/// Whether the volume set in a snapshot matches the machine as it is now.
fn same_volumes(saved: &HashMap<u8, Position>, current: &[char]) -> bool {
    saved.len() == current.len()
        && current
            .iter()
            .all(|letter| saved.contains_key(&(*letter as u8)))
}

/// Whether any directory above `index` has been deleted.
fn has_dead_ancestor(catalog: &Catalog, index: u32) -> bool {
    let mut cursor = index;
    for _ in 0..64 {
        let parent = catalog.effective_parent(cursor);
        if parent == NO_PARENT {
            return false;
        }
        if catalog.is_dead(parent) {
            return true;
        }
        cursor = parent;
    }
    false
}

/// Overwrite the subtree under `root` with the contents of `fresh`.
///
/// Only entries belonging to `root`'s volume are marked dead; sibling volumes
/// and `root` itself stay intact. The seal that follows drops the corpses.
fn replace_volume(catalog: &mut Catalog, root: u32, fresh: &Catalog) {
    catalog.mark_volume_entries_dead(root);
    if fresh.len() <= 1 {
        return;
    }
    // The fresh entries have to go in under the same file keys, or the next
    // journal batch would be unable to find any of them and the volume would
    // stop tracking deletes and renames entirely.
    let keys = fresh.file_keys_by_entry();
    let mut map: HashMap<u32, u32> = HashMap::new();
    map.insert(0, root);
    for index in 1..fresh.len() as u32 {
        let entry = fresh.entry(index);
        let Some(&parent) = map.get(&entry.parent()) else {
            continue;
        };
        let key = keys[index as usize];
        let mapped =
            catalog.push_with_fid(key, parent, fresh.name(index), entry.flags(), entry.size());
        map.insert(index, mapped);
    }
}

/// Maximum simultaneous client handler threads so a burst of connections
/// cannot exhaust memory or thread limits in the `SYSTEM` service.
const MAX_CLIENTS: usize = 16;
/// Maximum request line bytes read from a pipe client.
const MAX_REQUEST_BYTES: u64 = 4096;

/// Accept connections forever with bounded concurrency.
///
/// # Errors
///
/// Only if the listening pipe cannot be created and the loop decides to give
/// up; individual connection failures are logged and retried.
pub fn serve(state: Arc<State>) -> Result<()> {
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let server = match pipe::Server::create() {
            Ok(server) => server,
            Err(error) => {
                eprintln!("winova-index: 建管道失败：{error:#}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let file = match server.accept() {
            Ok(file) => file,
            Err(error) => {
                eprintln!("winova-index: 等待连接失败：{error:#}");
                continue;
            }
        };
        if active.load(Ordering::Acquire) >= MAX_CLIENTS {
            // Handle synchronously when at capacity so we never spawn unbounded
            // threads while still serving the caller cleanly.
            handle(file, &state);
            continue;
        }
        active.fetch_add(1, Ordering::AcqRel);
        let state = Arc::clone(&state);
        let active_bg = Arc::clone(&active);
        let spawned = std::thread::Builder::new()
            .name("winova-idx-cli".into())
            .spawn(move || {
                struct DropCount(Arc<AtomicUsize>);
                impl Drop for DropCount {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _guard = DropCount(active_bg);
                handle(file, &state);
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn handle(file: File, state: &State) {
    let mut reader = BufReader::new(&file);
    let mut writer = &file;
    loop {
        let mut line = String::new();
        match reader
            .by_ref()
            .take(MAX_REQUEST_BYTES)
            .read_line(&mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.len() as u64 >= MAX_REQUEST_BYTES && !line.ends_with('\n') {
            // Reject oversized / unterminated lines cleanly.
            let _ = writer.write_all(b"ERR too_long\n");
            let _ = writer.flush();
            return;
        }
        let response = state.answer(&line);
        if writer.write_all(response.as_bytes()).is_err() || writer.flush().is_err() {
            return;
        }
    }
}

/// Where the snapshot is written.
///
/// `ProgramData` rather than the installing user's profile: the service runs as
/// `SYSTEM`, so a per-user path would put the snapshot somewhere no interactive
/// account can read, and give every user a copy of the same forty megabytes.
fn store_path() -> PathBuf {
    if let Some(custom) = std::env::var_os(STORE_ENV) {
        return PathBuf::from(custom);
    }
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Winova").join("index-v1.bin")
}

/// Delete the snapshot, forcing the next start to read the MFT.
///
/// # Errors
///
/// If the file exists and cannot be removed.
pub fn forget(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("删除 {}", path.display())),
    }
}

/// Every mounted fixed disk, in alphabetical order.
fn fixed_drives() -> Vec<char> {
    // SAFETY: no parameters, no handles, no memory to own.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for bit in 0..26_u8 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let letter = char::from(b'A' + bit);
        let root = HSTRING::from(format!("{letter}:\\"));
        // SAFETY: a well-formed root path; the call reads only the string.
        if unsafe { GetDriveTypeW(&root) } == DRIVE_FIXED {
            out.push(letter);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use muelle_index::{fid_record, fid_volume};

    /// A catalogue with `C:\Users\victim`, ready to receive journal records.
    fn seeded() -> (State, u32, u64) {
        let state = State::new();
        let mut catalog = state.catalog.write().unwrap();
        let root = catalog.add_root("C:");
        let volume = catalog.volume_index(root);
        let users = catalog.push_with_fid(fid_key(volume, 100), root, "Users", DIR, 0);
        let victim_key = fid_key(volume, 200);
        catalog.push_with_fid(victim_key, users, "victim", DIR, 0);
        drop(catalog);
        (state, root, victim_key)
    }

    fn moved(victim: u64, parent_record: u64) -> Vec<Change> {
        vec![Change {
            record: fid_record(victim),
            parent_record,
            name: "victim".to_owned(),
            flags: DIR,
            gone: false,
        }]
    }

    #[test]
    fn a_folder_moved_into_an_unindexed_parent_stops_being_findable() {
        // Deleting to the recycle bin is this exact record: a rename whose new
        // parent never made it into the catalogue, because the scan refuses to
        // descend into the recycle bin. The old entry has to go anyway.
        let (state, root, victim) = seeded();
        assert_eq!(
            state.apply('C', root, &moved(victim, 900), Position::default()),
            1
        );
        assert_eq!(state.catalog.read().unwrap().find_fid(victim), None);
    }

    #[test]
    fn a_folder_moved_between_indexed_folders_is_reparented_not_lost() {
        let (state, root, victim) = seeded();
        let mut catalog = state.catalog.write().unwrap();
        let temp = catalog.push_with_fid(fid_key(fid_volume(victim), 300), root, "Temp", DIR, 0);
        drop(catalog);
        assert_eq!(
            state.apply('C', root, &moved(victim, 300), Position::default()),
            1
        );
        let catalog = state.catalog.read().unwrap();
        let index = catalog.find_fid(victim).expect("moved folder stays indexed");
        assert_eq!(catalog.entry(index).parent(), temp);
        assert_eq!(catalog.path(index), r"C:\Temp\victim");
    }

    #[test]
    fn renaming_a_directory_keeps_its_children_searchable() {
        let (state, root, victim) = seeded();
        let child_key = fid_key(fid_volume(victim), 201);
        {
            let mut catalog = state.catalog.write().unwrap();
            let dir_idx = catalog.find_fid(victim).unwrap();
            catalog.push_with_fid(child_key, dir_idx, "notes.md", 0, 42);
        }
        let rename = vec![Change {
            record: fid_record(victim),
            parent_record: 100, // Users
            name: "renamed_victim".to_owned(),
            flags: DIR,
            gone: false,
        }];
        assert_eq!(state.apply('C', root, &rename, Position::default()), 1);
        let catalog = state.catalog.read().unwrap();
        let child = catalog.find_fid(child_key).expect("child still exists");
        assert!(!has_dead_ancestor(&catalog, child));
        assert_eq!(catalog.path(child), r"C:\Users\renamed_victim\notes.md");
    }

    #[test]
    fn replace_volume_does_not_wipe_sibling_volumes() {
        let mut catalog = Catalog::new();
        let c_root = catalog.add_root("C:");
        let c_vol = catalog.volume_index(c_root);
        catalog.push_with_fid(fid_key(c_vol, 10), c_root, "old_c.txt", 0, 1);
        let d_root = catalog.add_root("D:");
        let d_vol = catalog.volume_index(d_root);
        let d_key = fid_key(d_vol, 20);
        catalog.push_with_fid(d_key, d_root, "keep_d.txt", 0, 1);

        let mut fresh = Catalog::new();
        let f_root = fresh.add_root("C:");
        let new_c_key = fid_key(c_vol, 11);
        fresh.push_with_fid(new_c_key, f_root, "new_c.txt", 0, 2);

        replace_volume(&mut catalog, c_root, &fresh);
        catalog.seal();
        assert!(catalog.find_fid(fid_key(c_vol, 10)).is_none());
        assert_eq!(
            catalog.path(catalog.find_fid(new_c_key).expect("new C file")),
            r"C:\new_c.txt"
        );
        assert_eq!(
            catalog.path(catalog.find_fid(d_key).expect("sibling D file survives")),
            r"D:\keep_d.txt"
        );
    }
}
