//! Measures what the name pool would cost under two alternative encodings.
//!
//! ```text
//! cargo run --release --example namepool -p muelle-index -- "G:\"
//! ```
//!
//! The catalogue stores every name once, as UTF-8, in one arena. Two ways to
//! shrink that arena are plausible — front coding (share a prefix with the
//! neighbour, which needs the pool sorted by name) and de-duplication (point
//! identical names at one copy). Both need an extra table to get back from an
//! entry to its name, and this prints the arithmetic including that table, so
//! the decision can be made on bytes instead of on intuition.

use std::path::Path;

use muelle_index::{Catalog, Skip, walk};

fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| "C:\\".to_owned());

    let mut catalog = Catalog::new();
    let index = catalog.add_root(&root);
    let stats = walk(&mut catalog, index, Path::new(&root), &Skip::default());

    let mut names: Vec<&str> = (0..catalog.len() as u32)
        .map(|entry| catalog.name(entry))
        .collect();
    let count = names.len();
    let raw: usize = names.iter().map(|name| name.len()).sum();

    names.sort_unstable();
    let mut coded = 0_usize;
    let mut previous: &str = "";
    for name in &names {
        let shared = name
            .bytes()
            .zip(previous.bytes())
            .take_while(|(left, right)| left == right)
            .count()
            .min(255);
        // One length byte, then the part that is not shared with the neighbour.
        coded += 1 + name.len() - shared;
        previous = name;
    }

    let unique: std::collections::HashSet<&str> = names.iter().copied().collect();
    let unique_bytes: usize = unique.iter().map(|name| name.len()).sum();

    let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    println!("条目 {count}，文件 {}/目录 {}", stats.files, stats.dirs);
    println!("现行：{raw} 字节（{} 字节/条）", raw / count.max(1));
    println!(
        "前端编码：{coded} 字节（{:.1}%），另需按名排序后的顺序表 4 字节/条 = {} 字节",
        coded as f64 * 100.0 / raw as f64,
        count * 4
    );
    println!(
        "去重：{} 个唯一名字 {} 字节（{:.1}%），另需指针 4 字节/条 = {} 字节",
        unique.len(),
        unique_bytes,
        unique_bytes as f64 * 100.0 / raw as f64,
        count * 4
    );
    println!(
        "前端编码 + 顺序表：{:.1} MB（现行 {:.1} MB）",
        mb(coded + count * 4),
        mb(raw)
    );
    println!(
        "去重 + 指针表：{:.1} MB",
        mb(unique_bytes + count * 4)
    );
}
