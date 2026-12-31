//! Querying the catalogue.
//!
//! The catalogue is scanned, not indexed. For three million names that is a
//! walk over roughly sixty megabytes of arena, which is cheap enough that an
//! inverted index would cost more in memory than it saves in time — and it
//! keeps the whole layer free of maintenance, since appending a name is enough
//! to make it searchable.
//!
//! # Ranking
//!
//! Two independent questions decide the order, and they are answered in this
//! order:
//!
//! * **How did the name match?** — a layer, from `Stem` (the name is the query
//!   plus one extension, so `notepad` finds `notepad.exe`) down to `Substring`.
//!   A stronger layer always beats a weaker one, no matter how good the weaker
//!   match looks.
//! * **How good is that match?** — a bonus for landing on a word boundary,
//!   doubled when it lands on the first character. The constants are fzf's
//!   (match +16, boundary +8/+9/+10, first-character ×2), which come from a
//!   decade of tuning and are reused rather than re-derived by every port of
//!   that algorithm.
//!
//! Everything is computed in a single pass and kept in a bounded heap of
//! `limit` entries, so the result no longer depends on scan order: an exact hit
//! that happens to sit at the end of the catalogue still wins, and the same
//! snapshot always answers the same way.
//!
//! Deliberately absent: any penalty for a long name or a late match position.
//! Both are tempting and both are wrong — they push `2024年度财务报告.pdf` below
//! `报告.pdf` even when the query matches the former far more specifically.
//! Length is the third tie-breaker and nothing more.
//!
//! Matches that agree on all of that are ordered by name, and only then by
//! their position in the catalogue. The position is where the file system
//! happens to keep the record, so leaving it higher up the chain would make the
//! same query answer differently on two machines holding the same files.

use std::cmp::Ordering;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::catalog::{Catalog, NO_PARENT};

/// Base score per character of the query, fzf's `ScoreMatch`.
const SCORE_MATCH: u16 = 16;
/// Bonus for matching right after a space or at the very start.
const BONUS_BOUNDARY_WHITE: u16 = 10;
/// Bonus for matching right after a path or list separator.
const BONUS_BOUNDARY_DELIMITER: u16 = 9;
/// Bonus for matching right after any other non-word byte.
const BONUS_BOUNDARY: u16 = 8;
/// The first character of a name counts double, fzf's `BonusFirstCharMultiplier`.
const BONUS_FIRST_CHAR: u16 = 2;
/// Extra score when every word token of a multi-word query hits the filename itself.
const BONUS_ALL_IN_NAME: u16 = 64;

/// System servicing directories that hold tens of thousands of duplicate CAB,
/// ADML, and side-by-side manifest files. Entries inside them stay searchable
/// (especially when named explicitly), but yield to normal user/system files.
const NOISY_DIRS: [&[u8]; 3] = [b"SoftwareDistribution", b"WinSxS", b"$PatchCache$"];

/// How a name matched, strongest first.
///
/// The order is the ranking: `Stem` above `Exact` is deliberate. A query like
/// `notepad` must put `notepad.exe` above a package folder that happens to be
/// called `Notepad`, and once an extension was typed the user is looking for a
/// file, not a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    /// The name is the query plus one plausible extension.
    Stem,
    /// The name is the query.
    Exact,
    /// The name starts with the query.
    Prefix,
    /// The query starts a word inside the name.
    Word,
    /// The query appears somewhere that is not a word start.
    Substring,
}

impl Layer {
    /// Higher wins.
    const fn weight(self) -> u8 {
        match self {
            Self::Stem => 5,
            Self::Exact => 4,
            Self::Prefix => 3,
            Self::Word => 2,
            Self::Substring => 1,
        }
    }
}

/// One match, as the caller sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Index into the catalogue.
    pub index: u32,
    /// Match quality within its layer; higher is better. Only comparable
    /// between hits produced by the same query.
    pub score: u16,
}

/// A match plus everything the ordering needs.
///
/// Held only inside the search, never handed out: the fields exist so that the
/// comparison is total and deterministic rather than an accident of scan order.
struct Ranked {
    index: u32,
    score: u16,
    layer: Layer,
    noisy: bool,
    start: u32,
    name_len: u32,
}

/// Which of two matches comes first; `Greater` means `left` wins.
///
/// The name is the last real tie-breaker, ahead of the catalogue index. The
/// index is a record's position in the file system, so ordering by it makes the
/// same query answer differently on two machines holding the same files, or on
/// one machine after a rescan.
fn order(catalog: &Catalog, left: &Ranked, right: &Ranked) -> Ordering {
    right
        .noisy
        .cmp(&left.noisy)
        .then_with(|| left.layer.weight().cmp(&right.layer.weight()))
        .then_with(|| left.score.cmp(&right.score))
        // Something you can start beats something whose name merely matches.
        // `wechat` scoring `WeChat.exe` and `wechat.md` the same is correct —
        // both are the whole name — but the answer a search box owes the
        // reader is the program, and folding that into the score would make it
        // outrank a genuinely better match.
        .then_with(|| {
            launcher(catalog.name_bytes(left.index)).cmp(&launcher(catalog.name_bytes(right.index)))
        })
        // Shorter names first, but only as a tie-breaker: a longer name must
        // never lose to a shorter one that matched worse.
        .then_with(|| right.name_len.cmp(&left.name_len))
        .then_with(|| right.start.cmp(&left.start))
        .then_with(|| {
            // Reversed because earlier in the alphabet wins, and this function
            // reports the winner as `Greater`.
            name_order(
                catalog.name_bytes(right.index),
                catalog.name_bytes(left.index),
            )
        })
        // Identical names in different folders are still two records; the index
        // is the only thing left that tells them apart.
        .then_with(|| right.index.cmp(&left.index))
}

/// Whether the name ends in something Windows can start.
///
/// A tie-break, never a layer: `wechat` must still surface `wechat.md` when no
/// program carries that name. Folded into the score instead, it would let a
/// `.exe` overtake a genuinely better match — which is why it sits here, ahead
/// of the length and alphabetical rules but behind the scoring ones.
fn launcher(name: &[u8]) -> bool {
    const STARTABLE: [&[u8]; 7] = [
        b".exe",
        b".lnk",
        b".msi",
        b".bat",
        b".cmd",
        b".url",
        b".appref-ms",
    ];
    STARTABLE
        .iter()
        .any(|suffix| name.len() > suffix.len() && ends_with(name, suffix))
}

/// Case-insensitive `ends_with` without allocating, since the comparison runs
/// inside a heap sift.
fn ends_with(name: &[u8], suffix: &[u8]) -> bool {
    name.len() >= suffix.len() && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Alphabetical order of two names, ignoring ASCII case.
///
/// Case comes after the folded comparison so that `README` and `readme` — two
/// files that share a name on a case-sensitive volume — still have a fixed
/// order of their own rather than falling through to the catalogue index.
fn name_order(left: &[u8], right: &[u8]) -> Ordering {
    left.iter()
        .map(u8::to_ascii_lowercase)
        .cmp(right.iter().map(u8::to_ascii_lowercase))
        .then_with(|| left.cmp(right))
}

/// The `limit` best matches, kept as a heap whose root is the worst of them.
///
/// `BinaryHeap` cannot do this job: its ordering would have to look into the
/// catalogue to compare names, and `Ord` is implemented without one. The sift
/// here is a dozen lines and takes the catalogue as a parameter instead.
struct Top {
    items: Vec<Ranked>,
    limit: usize,
}

impl Top {
    fn new(limit: usize) -> Self {
        Self {
            items: Vec::with_capacity(limit),
            limit,
        }
    }

    /// Keep `candidate` if it belongs in the top `limit`.
    fn offer(&mut self, catalog: &Catalog, candidate: Ranked) {
        if self.items.len() < self.limit {
            self.items.push(candidate);
            self.sift_up(catalog, self.items.len() - 1);
        } else if order(catalog, &self.items[0], &candidate) == Ordering::Less {
            // The root is the worst kept, so anything better displaces it.
            self.items[0] = candidate;
            self.sift_down(catalog, 0);
        }
    }

    fn sift_up(&mut self, catalog: &Catalog, mut index: usize) {
        while index > 0 {
            let parent = (index - 1) / 2;
            if order(catalog, &self.items[index], &self.items[parent]) != Ordering::Less {
                break;
            }
            self.items.swap(index, parent);
            index = parent;
        }
    }

    fn sift_down(&mut self, catalog: &Catalog, mut index: usize) {
        loop {
            let left = index * 2 + 1;
            if left >= self.items.len() {
                return;
            }
            let right = left + 1;
            let worse = if right < self.items.len()
                && order(catalog, &self.items[right], &self.items[left]) == Ordering::Less
            {
                right
            } else {
                left
            };
            if order(catalog, &self.items[worse], &self.items[index]) != Ordering::Less {
                return;
            }
            self.items.swap(index, worse);
            index = worse;
        }
    }

    /// Best first.
    fn finish(mut self, catalog: &Catalog) -> Vec<Hit> {
        self.items
            .sort_by(|left, right| order(catalog, right, left));
        self.items
            .into_iter()
            .map(|ranked| Hit {
                index: ranked.index,
                score: ranked.score,
            })
            .collect()
    }
}

/// Search the catalogue for `needle`, best matches first.
///
/// Matching is case-insensitive for ASCII and exact for everything else, which
/// is what a filename search needs: `README` finds `readme.md`, and a Chinese
/// query matches literally.
#[must_use]
pub fn search(catalog: &Catalog, needle: &str, limit: usize) -> Vec<Hit> {
    search_with(catalog, needle, limit, default_threads())
}

/// How many cores one query may use.
///
/// Four is where a one-off scan stops paying: the work is perfectly divisible,
/// but each extra worker costs a spawn and gives back less, and the service is
/// not the only thing on this machine. The ceiling also keeps a query from
/// pinning every core of a sixteen-core box for the twenty milliseconds it
/// lasts.
fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(4)
}

/// Lightweight fixed-size worker pool reused across searches so typing in the
/// search box never spawns and joins 4 OS threads per keystroke.
struct QueryPool {
    workers: usize,
    dispatch: Mutex<PoolState>,
    wake: Condvar,
    done: Condvar,
}

struct PoolState {
    generation: u64,
    remaining: usize,
    /// Raw pointers valid strictly for the duration of `run_chunks` (which
    /// blocks on `done` until `remaining == 0`, matching `std::thread::scope`).
    job: Option<Job>,
}

#[derive(Clone, Copy)]
struct Job {
    catalog_ptr: usize,
    query_ptr: usize,
    limit: usize,
    len: usize,
    active_workers: usize,
    results_ptr: usize,
}

/// Parsed form of a search query, built once per search call and shared across
/// worker threads without per-entry allocation.
struct ParsedQuery<'a> {
    mode: QueryMode<'a>,
    allow_noisy: bool,
}

enum QueryMode<'a> {
    /// Single token with no path separators or whitespace (fastest path).
    Single(&'a [u8]),
    /// Path-aware query containing `\` or `/`: `tail` tokens must match the
    /// entry's own filename; `ancestors` tokens must match ancestor directories
    /// (or the volume root for drive tokens like `G:`).
    Path {
        tail: Vec<&'a [u8]>,
        ancestors: Vec<&'a [u8]>,
    },
    /// Space-separated multi-token query: at least one word token must hit the
    /// entry's filename, and every remaining token (plus optional `drive`) must
    /// hit either the filename or an ancestor directory.
    Multi {
        words: Vec<&'a [u8]>,
        drive: Option<u8>,
    },
}

fn is_drive_token(tok: &[u8]) -> Option<u8> {
    if tok.len() == 2 && tok[0].is_ascii_alphabetic() && tok[1] == b':' {
        Some(tok[0].to_ascii_uppercase())
    } else {
        None
    }
}

fn query_mentions_noisy(needle: &[u8]) -> bool {
    const HINTS: [&[u8]; 3] = [b"winsxs", b"softwaredistribution", b"patchcache"];
    HINTS.iter().any(|hint| {
        needle.len() >= hint.len() && find_fold(needle, hint).is_some()
    })
}

fn parse_query(needle: &str) -> Option<ParsedQuery<'_>> {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return None;
    }
    let allow_noisy = query_mentions_noisy(trimmed.as_bytes());

    if trimmed.contains('\\') || trimmed.contains('/') {
        let mut segments: Vec<&str> = trimmed
            .split(['\\', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let last = segments.pop()?;
        let tail: Vec<&[u8]> = last
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(str::as_bytes)
            .collect();
        if tail.is_empty() {
            return None;
        }
        let mut ancestors: Vec<&[u8]> = Vec::new();
        for seg in segments {
            for part in seg.split_whitespace() {
                if !part.is_empty() {
                    ancestors.push(part.as_bytes());
                }
            }
        }
        let mode = if ancestors.is_empty() && tail.len() == 1 {
            QueryMode::Single(tail[0])
        } else {
            QueryMode::Path { tail, ancestors }
        };
        return Some(ParsedQuery { mode, allow_noisy });
    }

    let raw_tokens: Vec<&[u8]> = trimmed
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(str::as_bytes)
        .collect();
    if raw_tokens.is_empty() {
        return None;
    }
    if raw_tokens.len() == 1 {
        return Some(ParsedQuery {
            mode: QueryMode::Single(raw_tokens[0]),
            allow_noisy,
        });
    }

    let mut drive: Option<u8> = None;
    let mut words: Vec<&[u8]> = Vec::with_capacity(raw_tokens.len());
    for tok in raw_tokens {
        if drive.is_none()
            && let Some(letter) = is_drive_token(tok)
        {
            drive = Some(letter);
        } else {
            words.push(tok);
        }
    }
    let mode = if words.is_empty() {
        QueryMode::Single(trimmed.as_bytes())
    } else {
        QueryMode::Multi { words, drive }
    };
    Some(ParsedQuery { mode, allow_noisy })
}

impl QueryPool {
    fn new(workers: usize) -> Arc<Self> {
        let pool = Arc::new(Self {
            workers,
            dispatch: Mutex::new(PoolState {
                generation: 0,
                remaining: 0,
                job: None,
            }),
            wake: Condvar::new(),
            done: Condvar::new(),
        });
        for id in 0..workers {
            let p = Arc::clone(&pool);
            let _ = std::thread::Builder::new()
                .name(format!("muelle-idx-q{id}"))
                .spawn(move || p.worker_loop(id));
        }
        pool
    }

    fn worker_loop(&self, id: usize) {
        let mut seen = 0u64;
        loop {
            let job = {
                let mut guard = self.dispatch.lock().unwrap_or_else(|e| e.into_inner());
                while guard.generation == seen {
                    guard = self.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                seen = guard.generation;
                guard.job
            };
            if let Some(job) = job {
                if id < job.active_workers {
                    let chunk = job.len.div_ceil(job.active_workers);
                    let start = (id * chunk).min(job.len) as u32;
                    let end = ((id + 1) * chunk).min(job.len) as u32;
                    // SAFETY: `run_chunks` keeps `catalog`, `query`, and
                    // `results` alive and exclusively owns slot `id` until
                    // `remaining` reaches 0.
                    unsafe {
                        let catalog = &*(job.catalog_ptr as *const Catalog);
                        let query = &*(job.query_ptr as *const ParsedQuery<'_>);
                        let mut top = Top::new(job.limit);
                        scan(catalog, query, start..end, &mut top);
                        let slot = (job.results_ptr as *mut Option<Top>).add(id);
                        *slot = Some(top);
                    }
                }
                let mut guard = self.dispatch.lock().unwrap_or_else(|e| e.into_inner());
                guard.remaining = guard.remaining.saturating_sub(1);
                if guard.remaining == 0 {
                    guard.job = None;
                    self.done.notify_all();
                }
            }
        }
    }

    fn run_chunks(
        &self,
        catalog: &Catalog,
        query: &ParsedQuery<'_>,
        limit: usize,
        threads: usize,
    ) -> Vec<Top> {
        // Serialize concurrent callers on the shared pool; each query finishes
        // in ~10-20 ms and avoids spawning unbounded threads.
        static CALL_LOCK: Mutex<()> = Mutex::new(());
        let _call = CALL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let active = threads.min(self.workers).max(1);
        let mut results: Vec<Option<Top>> = (0..active).map(|_| None).collect();
        {
            let mut guard = self.dispatch.lock().unwrap_or_else(|e| e.into_inner());
            guard.job = Some(Job {
                catalog_ptr: std::ptr::from_ref(catalog) as usize,
                query_ptr: std::ptr::from_ref(query) as usize,
                limit,
                len: catalog.len(),
                active_workers: active,
                results_ptr: results.as_mut_ptr() as usize,
            });
            guard.remaining = self.workers;
            guard.generation = guard.generation.wrapping_add(1);
            self.wake.notify_all();
            while guard.remaining > 0 {
                guard = self.done.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        }
        results.into_iter().flatten().collect()
    }
}

fn query_pool() -> &'static Arc<QueryPool> {
    static POOL: OnceLock<Arc<QueryPool>> = OnceLock::new();
    POOL.get_or_init(|| QueryPool::new(default_threads().max(1)))
}

/// Same as [`search`] with the worker count fixed, for measurement.
#[must_use]
pub fn search_with(catalog: &Catalog, needle: &str, limit: usize, threads: usize) -> Vec<Hit> {
    if limit == 0 {
        return Vec::new();
    }
    let Some(query) = parse_query(needle) else {
        return Vec::new();
    };
    let len = catalog.len();
    let threads = threads.clamp(1, 8).min(len.max(1));

    if threads == 1 || len < 16_384 {
        let mut best = Top::new(limit);
        scan(catalog, &query, 0..len as u32, &mut best);
        return best.finish(catalog);
    }

    let pool = query_pool();
    let tops = if threads <= pool.workers {
        pool.run_chunks(catalog, &query, limit, threads)
    } else {
        let chunk = len.div_ceil(threads);
        std::thread::scope(|scope| {
            let query_ref = &query;
            let workers: Vec<_> = (0..threads)
                .map(|worker| {
                    let start = (worker * chunk).min(len) as u32;
                    let end = ((worker + 1) * chunk).min(len) as u32;
                    scope.spawn(move || {
                        let mut top = Top::new(limit);
                        scan(catalog, query_ref, start..end, &mut top);
                        top
                    })
                })
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .collect()
        })
    };

    let mut merged = Top::new(limit);
    for top in tops {
        for candidate in top.items {
            merged.offer(catalog, candidate);
        }
    }
    merged.finish(catalog)
}

/// Offer every entry in `range` that matches.
fn scan(catalog: &Catalog, query: &ParsedQuery<'_>, range: std::ops::Range<u32>, best: &mut Top) {
    for index in range {
        if let Some(candidate) = rank(catalog, index, query) {
            best.offer(catalog, candidate);
        }
    }
}

fn is_noisy_dir(name: &[u8]) -> bool {
    NOISY_DIRS
        .iter()
        .any(|noisy| name.eq_ignore_ascii_case(noisy))
}

fn is_noisy_path(catalog: &Catalog, index: u32) -> bool {
    let mut cur = index;
    for _ in 0..32 {
        if is_noisy_dir(catalog.name_bytes(cur)) {
            return true;
        }
        let parent = catalog.effective_parent(cur);
        if parent == NO_PARENT {
            return false;
        }
        cur = parent;
    }
    false
}

fn classify_single(name: &[u8], needle: &[u8], start: usize, on_boundary: bool) -> (Layer, u16) {
    let layer = if start != 0 {
        if on_boundary {
            Layer::Word
        } else {
            Layer::Substring
        }
    } else if name.len() == needle.len() {
        Layer::Exact
    } else if stem(name).is_some_and(|stem| stem.len() == needle.len()) {
        Layer::Stem
    } else {
        Layer::Prefix
    };
    let score = SCORE_MATCH
        .saturating_mul(needle.len() as u16)
        .saturating_add(boundary_bonus(name, start));
    (layer, score)
}

/// Rank one catalogue entry against the query, or `None` if it does not match.
fn rank(catalog: &Catalog, index: u32, query: &ParsedQuery<'_>) -> Option<Ranked> {
    // Deleted records stay in place until the next seal, so the scan has to
    // skip them here rather than pretend the array is dense.
    if catalog.is_dead(index) {
        return None;
    }
    let name = catalog.name_bytes(index);
    match &query.mode {
        QueryMode::Single(needle) => {
            if name.len() < needle.len() {
                return None;
            }
            let (start, on_boundary) = find_fold(name, needle)?;
            let (layer, score) = classify_single(name, needle, start, on_boundary);
            let noisy = !query.allow_noisy && is_noisy_path(catalog, index);
            Some(Ranked {
                index,
                score,
                layer,
                noisy,
                start: start as u32,
                name_len: name.len() as u32,
            })
        }
        QueryMode::Path { tail, ancestors } => {
            // Every token from the final path segment must hit the entry's own name.
            let mut min_start = usize::MAX;
            let mut all_boundary = true;
            let mut score: u16 = 0;
            let mut single_layer = None;
            for &tok in tail {
                if name.len() < tok.len() {
                    return None;
                }
                let (start, on_boundary) = find_fold(name, tok)?;
                if tail.len() == 1 {
                    let (layer, s) = classify_single(name, tok, start, on_boundary);
                    single_layer = Some(layer);
                    score = s;
                } else {
                    score = score
                        .saturating_add(SCORE_MATCH.saturating_mul(tok.len() as u16))
                        .saturating_add(boundary_bonus(name, start));
                }
                min_start = min_start.min(start);
                all_boundary &= on_boundary;
            }
            // Verify every earlier path token against ancestor names in one walk.
            let mut noisy = !query.allow_noisy && is_noisy_dir(name);
            if !ancestors.is_empty() {
                if ancestors.len() <= 64 {
                    let target_mask = if ancestors.len() == 64 {
                        u64::MAX
                    } else {
                        (1u64 << ancestors.len()) - 1
                    };
                    let mut matched = 0u64;
                    let mut cur = catalog.effective_parent(index);
                    for _ in 0..64 {
                        if cur == NO_PARENT {
                            break;
                        }
                        let anc = catalog.name_bytes(cur);
                        let anc_parent = catalog.effective_parent(cur);
                        if !query.allow_noisy && !noisy && is_noisy_dir(anc) {
                            noisy = true;
                        }
                        for (bit, &tok) in ancestors.iter().enumerate() {
                            if matched & (1u64 << bit) != 0 {
                                continue;
                            }
                            let hit = if let Some(letter) = is_drive_token(tok) {
                                anc_parent == NO_PARENT
                                    && anc.len() == 2
                                    && anc[0].to_ascii_uppercase() == letter
                                    && anc[1] == b':'
                            } else {
                                anc.len() >= tok.len() && find_fold(anc, tok).is_some()
                            };
                            if hit {
                                matched |= 1u64 << bit;
                            }
                        }
                        cur = anc_parent;
                    }
                    if matched != target_mask {
                        return None;
                    }
                } else {
                    let full = catalog.path(index);
                    let bytes = full.as_bytes();
                    if !ancestors
                        .iter()
                        .all(|tok| bytes.len() >= tok.len() && find_fold(bytes, tok).is_some())
                    {
                        return None;
                    }
                    if !query.allow_noisy && !noisy {
                        noisy = is_noisy_path(catalog, index);
                    }
                }
            } else if !query.allow_noisy && !noisy {
                noisy = is_noisy_path(catalog, index);
            }

            let layer = single_layer.unwrap_or(if min_start == 0 {
                Layer::Prefix
            } else if all_boundary {
                Layer::Word
            } else {
                Layer::Substring
            });
            Some(Ranked {
                index,
                score,
                layer,
                noisy,
                start: min_start as u32,
                name_len: name.len() as u32,
            })
        }
        QueryMode::Multi { words, drive } => {
            // Fast reject: at least one word token must match the entry's own name,
            // so searching `vtube studio` does not flood results with unrelated
            // children inside `VTube Studio`.
            let word_count = words.len().min(64);
            let mut matched = 0u64;
            let mut name_hits = 0usize;
            let mut min_start = usize::MAX;
            let mut all_boundary = true;
            let mut best_layer: Option<Layer> = None;
            let mut score: u16 = 0;

            for (bit, &tok) in words.iter().take(word_count).enumerate() {
                if name.len() < tok.len() {
                    continue;
                }
                if let Some((start, on_boundary)) = find_fold(name, tok) {
                    matched |= 1u64 << bit;
                    name_hits += 1;
                    min_start = min_start.min(start);
                    all_boundary &= on_boundary;
                    let (layer, s) = classify_single(name, tok, start, on_boundary);
                    if best_layer.is_none_or(|prev| layer.weight() > prev.weight()) {
                        best_layer = Some(layer);
                    }
                    score = score.saturating_add(s);
                }
            }
            if name_hits == 0 {
                return None;
            }

            let target_mask = if word_count == 64 {
                u64::MAX
            } else {
                (1u64 << word_count) - 1
            };
            let mut drive_ok = drive.is_none();
            let mut noisy = !query.allow_noisy && is_noisy_dir(name);

            // Walk ancestors once to satisfy remaining word tokens, drive filter,
            // and system-update noise detection.
            let need_walk = matched != target_mask || !drive_ok || (!query.allow_noisy && !noisy);
            if need_walk {
                let mut cur = index;
                // Check self for drive token if searching e.g. `g: ...` on root.
                if let Some(letter) = *drive
                    && catalog.effective_parent(cur) == NO_PARENT
                    && name.len() == 2
                    && name[0].to_ascii_uppercase() == letter
                    && name[1] == b':'
                {
                    drive_ok = true;
                }
                cur = catalog.effective_parent(cur);
                for _ in 0..64 {
                    if cur == NO_PARENT {
                        break;
                    }
                    let anc = catalog.name_bytes(cur);
                    let anc_parent = catalog.effective_parent(cur);
                    if !query.allow_noisy && !noisy && is_noisy_dir(anc) {
                        noisy = true;
                    }
                    if let Some(letter) = *drive
                        && anc_parent == NO_PARENT
                        && anc.len() == 2
                        && anc[0].to_ascii_uppercase() == letter
                        && anc[1] == b':'
                    {
                        drive_ok = true;
                    }
                    if matched != target_mask {
                        for (bit, &tok) in words.iter().take(word_count).enumerate() {
                            if matched & (1u64 << bit) != 0 {
                                continue;
                            }
                            if anc.len() >= tok.len() && find_fold(anc, tok).is_some() {
                                matched |= 1u64 << bit;
                            }
                        }
                    }
                    cur = anc_parent;
                }
            }
            if matched != target_mask || !drive_ok {
                return None;
            }
            if words.len() > 64 {
                let full = catalog.path(index);
                let bytes = full.as_bytes();
                if !words[64..]
                    .iter()
                    .all(|tok| bytes.len() >= tok.len() && find_fold(bytes, tok).is_some())
                {
                    return None;
                }
            }

            if name_hits == word_count {
                score = score.saturating_add(BONUS_ALL_IN_NAME);
            }
            let layer = if name_hits == 1 {
                best_layer.unwrap_or(Layer::Substring)
            } else if min_start == 0 {
                Layer::Prefix
            } else if all_boundary {
                Layer::Word
            } else {
                Layer::Substring
            };
            Some(Ranked {
                index,
                score,
                layer,
                noisy,
                start: min_start as u32,
                name_len: name.len() as u32,
            })
        }
    }
}

/// The part of a name before its last extension, when that suffix looks like
/// one.
///
/// Deliberately strict. Only a short alphanumeric suffix counts, so `report.md`
/// yields `report` while `notes.2024 draft` yields nothing. A leading dot is
/// part of the stem, not an extension separator: `.gitignore` has no extension
/// and therefore no shorter form to match against.
fn stem(name: &[u8]) -> Option<&[u8]> {
    /// Longer suffixes are treated as part of the name, not as a type.
    const MAX_EXTENSION: usize = 8;

    let dot = name.iter().rposition(|byte| *byte == b'.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    let extension = &name[dot + 1..];
    if extension.len() > MAX_EXTENSION || !extension.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    Some(&name[..dot])
}

/// Bonus for a match starting at `start`, following fzf's boundary rules.
///
/// A byte at or above `0x80` is treated as *inside* a word rather than as a
/// break: every multi-byte character continues with such a byte, so this keeps
/// `2024年度财务报告.pdf` from claiming a word boundary in the middle of
/// `度财务` and outranking the name that actually starts with the query.
fn boundary_bonus(name: &[u8], start: usize) -> u16 {
    let base = if start == 0 {
        BONUS_BOUNDARY_WHITE
    } else {
        match name[start - 1] {
            b' ' | b'\t' => BONUS_BOUNDARY_WHITE,
            b'/' | b'\\' | b':' | b';' | b'|' | b',' | b'.' | b'-' | b'_' | b'(' | b')' | b'['
            | b']' | b'{' | b'}' | b'+' | b'=' => BONUS_BOUNDARY_DELIMITER,
            byte if byte >= 0x80 => 0,
            byte if byte.is_ascii_alphanumeric() => 0,
            _ => BONUS_BOUNDARY,
        }
    };
    if start == 0 {
        base * BONUS_FIRST_CHAR
    } else {
        base
    }
}

/// Locate `needle` in `name`, preferring the first occurrence that starts a
/// word.
///
/// Returns `(position, started_a_word)`. Preferring a boundary hit over an
/// earlier ordinary one is what makes `报告` rank `年度-报告.docx` above
/// `年度报告final.docx`, even though both contain the query.
fn find_fold(name: &[u8], needle: &[u8]) -> Option<(usize, bool)> {
    let first = needle[0];
    let lower = first.to_ascii_lowercase();
    let upper = first.to_ascii_uppercase();
    let last = name.len() - needle.len();
    let mut ordinary = None;
    let mut position = 0;
    while position <= last {
        // SIMD scan for the query's first byte in either case. This is the
        // whole cost of a search: three million names average twenty-five
        // bytes each, and a byte-at-a-time loop turns that into tens of
        // milliseconds per keystroke.
        let window = &name[position..=last];
        let found = if lower == upper {
            memchr::memchr(first, window)
        } else {
            memchr::memchr2(lower, upper, window)
        };
        let Some(offset) = found else {
            return ordinary.map(|start| (start, false));
        };
        let start = position + offset;
        if eq_fold(&name[start..start + needle.len()], needle) {
            if boundary_bonus(name, start) > 0 {
                return Some((start, true));
            }
            ordinary.get_or_insert(start);
        }
        position = start + 1;
    }
    ordinary.map(|start| (start, false))
}

/// Whether two byte strings are equal ignoring ASCII case.
fn eq_fold(left: &[u8], right: &[u8]) -> bool {
    left.eq_ignore_ascii_case(right)
}

#[cfg(test)]
// Assertion helpers: a fixture that failed to build must abort the test, and the
// workspace rule against `expect` is aimed at shipped code.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, DIR};

    fn catalog(names: &[&str]) -> Catalog {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        for name in names {
            catalog.push(root, name, 0, 0);
        }
        catalog
    }

    fn matched(catalog: &Catalog, needle: &str, limit: usize) -> Vec<String> {
        search(catalog, needle, limit)
            .into_iter()
            .map(|hit| catalog.name(hit.index).to_owned())
            .collect()
    }

    #[test]
    fn splitting_the_scan_does_not_change_the_answer() {
        // The overall best match lives in the last slice, and the two runner-ups
        // in the first: a merge that drops the winners from the tail would show
        // up here.
        let mut names: Vec<String> = (0..200).map(|n| format!("config{n}.ini")).collect();
        names.push("config".to_owned());
        let borrows: Vec<&str> = names.iter().map(String::as_str).collect();
        let catalog = catalog(&borrows);
        let serial: Vec<Hit> = search_with(&catalog, "config", 5, 1);
        assert_eq!(catalog.name(serial[0].index), "config");
        for threads in [2, 3, 4, 8] {
            assert_eq!(
                search_with(&catalog, "config", 5, threads),
                serial,
                "{threads} workers disagreed with one"
            );
        }
    }

    #[test]
    fn filling_the_heap_evicts_the_worst_not_the_best() {
        // Three prefix matches and then an exact one, with room for two. The
        // exact match must take the top slot, and the remaining slot belongs to
        // the shorter of the prefixes — not to whichever prefix happened to be
        // pushed first.
        let catalog = catalog(&["targets.txt", "target-a", "target-b", "target"]);
        assert_eq!(matched(&catalog, "target", 2), ["target", "target-a"]);
    }

    #[test]
    fn a_better_match_late_in_the_catalogue_still_wins() {
        // The heap is the only thing standing between "three million matches"
        // and "six hundred megabytes of Hits", so the entry that fills it last
        // must not be able to evict the best one. This is the case a small
        // fixture never reaches: the limit is full before the good match shows
        // up.
        let mut names: Vec<String> = (0..60)
            .map(|n| format!("noise-{n:02}-target.txt"))
            .collect();
        names.push("target".to_owned());
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let catalog = catalog(&refs);

        let hits = matched(&catalog, "target", 5);
        assert!(
            hits.contains(&"target".to_owned()),
            "exact match was evicted by the heap: {hits:?}"
        );
    }

    #[test]
    fn empty_query_matches_nothing() {
        let catalog = catalog(&["a.txt"]);
        assert!(search(&catalog, "", 10).is_empty());
        assert!(search(&catalog, "   ", 10).is_empty());
    }

    #[test]
    fn matching_ignores_ascii_case() {
        let catalog = catalog(&["README.md", "notes.txt"]);
        assert_eq!(matched(&catalog, "readme", 10), ["README.md"]);
        assert_eq!(matched(&catalog, "NOTES", 10), ["notes.txt"]);
    }

    #[test]
    fn exact_beats_prefix_beats_substring() {
        let catalog = catalog(&["my-close.txt", "/close", "close.txt", "close"]);
        // `close` is the query itself, `close.txt` is the query plus an
        // extension, `/close` starts a word, `my-close.txt` also starts a word
        // but is longer.
        assert_eq!(
            matched(&catalog, "close", 10),
            ["close.txt", "close", "/close", "my-close.txt"]
        );
    }

    #[test]
    fn shorter_names_win_ties() {
        let catalog = catalog(&["document-final.txt", "doc.txt"]);
        assert_eq!(
            matched(&catalog, "doc", 10),
            ["doc.txt", "document-final.txt"]
        );
    }

    #[test]
    fn limit_is_respected() {
        let catalog = catalog(&["a1", "a2", "a3", "a4", "a5"]);
        assert_eq!(search(&catalog, "a", 3).len(), 3);
    }

    #[test]
    fn chinese_matches_literally() {
        let catalog = catalog(&["季度预算.xlsx", "会议记录.docx"]);
        assert_eq!(matched(&catalog, "预算", 10), ["季度预算.xlsx"]);
    }

    #[test]
    fn directories_are_searchable_too() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        catalog.push(root, "Projects", DIR, 0);
        assert_eq!(matched(&catalog, "proj", 10), ["Projects"]);
    }

    #[test]
    fn long_names_do_not_hide_short_ones() {
        let long = "a".repeat(200);
        let catalog = catalog(&[&long, "a"]);
        assert_eq!(matched(&catalog, "a", 2)[0], "a");
    }

    #[test]
    fn a_name_that_is_the_query_plus_an_extension_wins() {
        // The folder carrying exactly the query used to win by being shorter,
        // which buried `notepad.exe` under WindowsApps package directories.
        let catalog = catalog(&["Notepad", "notepad.exe", "notepad++.exe.cfg"]);
        assert_eq!(
            matched(&catalog, "notepad", 10),
            ["notepad.exe", "Notepad", "notepad++.exe.cfg"]
        );
    }

    #[test]
    fn stem_only_strips_plausible_extensions() {
        assert_eq!(stem(b"notepad.exe"), Some(&b"notepad"[..]));
        assert_eq!(stem(b"archive.tar.gz"), Some(&b"archive.tar"[..]));
        assert_eq!(stem(b"no-extension"), None);
        assert_eq!(stem(b".gitignore"), None);
        assert_eq!(stem(b"trailing."), None);
        assert_eq!(stem(b"notes.2024 draft"), None);
    }

    #[test]
    fn a_word_start_beats_a_match_in_the_middle_of_a_word() {
        let catalog = catalog(&["年度报告final.docx", "2024-报告.docx"]);
        // Both contain `报告`, but only the second one starts a word.
        assert_eq!(
            matched(&catalog, "报告", 10),
            ["2024-报告.docx", "年度报告final.docx"]
        );
    }

    #[test]
    fn a_chinese_character_never_counts_as_a_word_break() {
        // `度` continues a multi-byte character, so the match inside
        // `年度报告` is not a word start and must not claim the boundary bonus.
        assert_eq!(boundary_bonus("年度报告.pdf".as_bytes(), 6), 0);
        // After a real separator it does.
        assert_eq!(
            boundary_bonus("2024-报告.pdf".as_bytes(), 5),
            BONUS_BOUNDARY_DELIMITER
        );
    }

    #[test]
    fn an_exact_match_is_not_lost_behind_a_flood_of_prefixes() {
        // The old implementation stopped collecting once it had `limit * 4`
        // hits, so a name that matched exactly could be squeezed out by earlier
        // entries that merely started with the query.
        let mut names: Vec<String> = (0..500).map(|index| format!("config{index}.ini")).collect();
        names.push("config".to_owned());
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        let catalog = catalog(&borrowed);
        assert_eq!(matched(&catalog, "config", 5)[0], "config");
    }

    #[test]
    fn results_do_not_depend_on_where_the_name_sits() {
        // Same two names, opposite insertion order: the ranking must agree.
        let forward = catalog(&["alpha.exe", "alpha"]);
        let backward = catalog(&["alpha", "alpha.exe"]);
        assert_eq!(
            matched(&forward, "alpha", 2),
            matched(&backward, "alpha", 2)
        );
    }

    #[test]
    fn ties_break_on_the_name_not_on_insertion_order() {
        // Same layer, same score, same length: the name is all that is left.
        // Both orders have to answer alike, or the panel would list `config.7`
        // between `config.h` and `config.db` on one machine and elsewhere on
        // the next.
        let forward = catalog(&["config.c", "config.7"]);
        let backward = catalog(&["config.7", "config.c"]);
        assert_eq!(matched(&forward, "config", 10), ["config.7", "config.c"]);
        assert_eq!(matched(&backward, "config", 10), ["config.7", "config.c"]);
    }

    #[test]
    fn a_program_outranks_a_document_of_the_same_name() {
        // `wechat` matches `WeChat.exe` and `wechat.md` equally well — both
        // names are the query plus an extension — and the shorter name would
        // win on length alone. The reader typing `wechat` wants the program.
        let catalog = catalog(&["wechat.md", "wechat.png", "WeChat.exe"]);
        assert_eq!(
            matched(&catalog, "wechat", 3),
            ["WeChat.exe", "wechat.md", "wechat.png"]
        );
    }

    #[test]
    fn being_startable_does_not_outrank_a_better_match() {
        // `conf.txt` has the whole query as its stem; `config.exe` only starts
        // with it. A tie-break must not lift the weaker match over the better.
        let catalog = catalog(&["config.exe", "conf.txt"]);
        assert_eq!(matched(&catalog, "conf", 2), ["conf.txt", "config.exe"]);
    }

    #[test]
    fn only_a_real_suffix_counts_as_startable() {
        assert!(launcher(b"WeChat.exe"));
        assert!(launcher(b"setup.LNK"));
        assert!(launcher(b"link.appref-ms"));
        // A name that merely contains the letters is not a program.
        assert!(!launcher(b"notes.exe.bak"));
        assert!(!launcher(b"exefile.txt"));
        // Nor is a file called nothing but the extension.
        assert!(!launcher(b".exe"));
    }

    fn vtube_catalog() -> Catalog {
        let mut catalog = Catalog::new();
        let c = catalog.add_root("C:");
        let win = catalog.push(c, "Windows", DIR, 0);
        let sd = catalog.push(win, "SoftwareDistribution", DIR, 0);
        let dl = catalog.push(sd, "Download", DIR, 0);
        catalog.push(dl, "start_without_steam.bat", 0, 10);
        let winsxs = catalog.push(win, "WinSxS", DIR, 0);
        catalog.push(winsxs, "notepad.exe", 0, 100);
        let sys32 = catalog.push(win, "System32", DIR, 0);
        catalog.push(sys32, "notepad.exe", 0, 100);

        let g = catalog.add_root("G:");
        let steam = catalog.push(g, "SteamLibrary", DIR, 0);
        let apps = catalog.push(steam, "steamapps", DIR, 0);
        let common = catalog.push(apps, "common", DIR, 0);
        let vts = catalog.push(common, "VTube Studio", DIR, 0);
        catalog.push(vts, "start_without_steam.bat", 0, 200);
        catalog.push(vts, "VTube Studio.exe", 0, 5000);
        catalog.push(vts, "readme.txt", 0, 50);
        catalog
    }

    fn matched_paths(catalog: &Catalog, needle: &str, limit: usize) -> Vec<String> {
        search(catalog, needle, limit)
            .into_iter()
            .map(|hit| catalog.path(hit.index))
            .collect()
    }

    #[test]
    fn multi_token_and_path_queries_find_deep_files_on_secondary_drives() {
        let catalog = vtube_catalog();
        let expected = r"G:\SteamLibrary\steamapps\common\VTube Studio\start_without_steam.bat";

        // Exact filename match beats noisy SoftwareDistribution copy.
        let exact = matched_paths(&catalog, "start_without_steam.bat", 5);
        assert_eq!(exact[0], expected);

        // Full path query hits the exact file.
        assert_eq!(matched_paths(&catalog, expected, 5), [expected]);

        // Relative path segment query hits the file.
        assert_eq!(
            matched_paths(&catalog, r"VTube Studio\start_without_steam.bat", 5),
            [expected]
        );

        // Space-separated folder + filename tokens work in either order.
        assert_eq!(matched_paths(&catalog, "vtube start", 5), [expected]);
        assert_eq!(matched_paths(&catalog, "start vtube", 5), [expected]);

        // Space-separated sub-tokens match underscore-separated filenames.
        assert_eq!(matched_paths(&catalog, "start without steam", 5)[0], expected);

        // Drive-filtered multi-token query restricts to G:.
        assert_eq!(
            matched_paths(&catalog, "g: start_without_steam.bat", 5),
            [expected]
        );
        assert!(matched_paths(&catalog, "c: vtube", 5).is_empty());

        // `vtube studio` does not flood results with unrelated children like `readme.txt`.
        let vts_hits = matched_paths(&catalog, "vtube studio", 10);
        assert!(!vts_hits.iter().any(|p| p.ends_with("readme.txt")));
        assert!(vts_hits.iter().any(|p| p.ends_with("VTube Studio.exe")));
    }

    #[test]
    fn noisy_servicing_paths_are_demoted_unless_queried_explicitly() {
        let catalog = vtube_catalog();
        let hits = matched_paths(&catalog, "notepad.exe", 5);
        assert_eq!(
            hits,
            [
                r"C:\Windows\System32\notepad.exe",
                r"C:\Windows\WinSxS\notepad.exe",
            ]
        );
    }
}
