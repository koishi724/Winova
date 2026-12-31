//! Measures the catalogue against real directories.
//!
//! ```text
//! cargo run --release --example measure -p muelle-index -- "C:\Windows" "C:\Program Files"
//! ```
//!
//! Prints the numbers the design is built on: bytes per entry, build time and
//! query time. Nothing here is a benchmark harness; it exists so the budget in
//! the documentation can be checked on any machine rather than quoted.

use std::path::Path;
use std::time::Instant;

use muelle_index::{Catalog, Skip, search, walk};

fn main() {
    let roots: Vec<String> = std::env::args().skip(1).collect();
    if roots.is_empty() {
        eprintln!("usage: measure <directory> [directory...]");
        std::process::exit(2);
    }

    let mut catalog = Catalog::new();
    let started = Instant::now();
    let mut files = 0;
    let mut dirs = 0;
    let mut skipped = 0;
    let mut errors = 0;

    for root_path in &roots {
        let label = Path::new(root_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(root_path);
        let root = catalog.add_root(label);
        let stats = walk(&mut catalog, root, Path::new(root_path), &Skip::default());
        files += stats.files;
        dirs += stats.dirs;
        skipped += stats.skipped;
        errors += stats.errors;
        println!(
            "  {root_path}: {} files, {} dirs, {} skipped, {} unreadable",
            stats.files, stats.dirs, stats.skipped, stats.errors
        );
    }
    let build = started.elapsed();

    let entries = catalog.len();
    let memory = catalog.memory_bytes();
    println!();
    println!("entries          {entries}  ({files} files, {dirs} dirs)");
    println!("skipped/errors   {skipped} / {errors}");
    println!(
        "memory           {:.1} MB  ({:.1} B per entry)",
        memory as f64 / (1024.0 * 1024.0),
        memory as f64 / entries.max(1) as f64
    );
    println!("build            {:.2} s", build.as_secs_f64());

    let needles = ["cmd", "setup", "dll", "config", "readme"];
    println!();
    for needle in needles {
        let start = Instant::now();
        let hits = search(&catalog, needle, 20);
        let elapsed = start.elapsed();
        let first = hits
            .first()
            .map(|hit| catalog.path(hit.index))
            .unwrap_or_default();
        println!(
            "query {needle:<8} {:>6.1} ms  {:>2} hits  first: {}",
            elapsed.as_secs_f64() * 1000.0,
            hits.len(),
            first
        );
    }
}
