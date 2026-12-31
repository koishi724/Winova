//! Print what the real snapshot answers for a few queries.
//!
//! The service can be queried over its pipe, but that only works when the
//! service is installed and running the same build. This reads the snapshot
//! file directly, so a ranking change can be checked against three million real
//! names without reinstalling anything.
//!
//! ```text
//! cargo run --release --example hits -p muelle-index -- wechat steam 照片
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use muelle_index::{search_with, store};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let path = match std::env::var("WINOVA_INDEX_STORE") {
        Ok(path) => std::path::PathBuf::from(path),
        Err(_) => {
            let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
            std::path::PathBuf::from(base).join("Winova").join("index-v1.bin")
        }
    };
    if args.is_empty() {
        args.push("config".to_owned());
    }

    let started = Instant::now();
    let catalog = store::load(&path).expect("load snapshot");
    println!(
        "载入 {:.1} ms，{} 条\n",
        started.elapsed().as_secs_f64() * 1000.0,
        catalog.len()
    );

    for query in args {
        // Warm first: the first pass pays for mapping pages in from disk, and
        // that is a property of the file system, not of the ranking.
        let _ = search_with(&catalog, &query, 30, 4);
        let started = Instant::now();
        let hits = search_with(&catalog, &query, 30, 4);
        println!(
            "「{query}」{:.1} ms，{} 条",
            started.elapsed().as_secs_f64() * 1000.0,
            hits.len()
        );
        for hit in hits.iter().take(6) {
            println!(
                "   {} {}",
                if catalog.is_dir(hit.index) { "D" } else { "F" },
                catalog.path(hit.index)
            );
        }
        println!();
    }
}
