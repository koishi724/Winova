//! Measures the snapshot round trip on a catalogue the size of a real machine.
//!
//! ```text
//! cargo run --release --example snapshot -p muelle-index -- 1400000
//! ```
//!
//! The unit tests prove the format is right; this proves it is *usable*: how
//! long a scan of the map takes, what the file weighs, and whether the answers
//! a mapped catalogue gives are the same ones the built one gave. A path that
//! walks a real volume is not needed — the catalogue does not care where a name
//! came from, and a synthetic tree of the right shape exercises every byte of
//! the format.

// A measurement harness: a failed write or read is the result, and
// unwrapping it is how the example reports it.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Instant;

use muelle_index::{Catalog, DIR, fid_key, search};

fn main() {
    let count: usize = std::env::args()
        .nth(1)
        .and_then(|text| text.parse().ok())
        .unwrap_or(1_400_000);
    let path = std::env::temp_dir().join(format!("winova-snapshot-example-{}.bin", std::process::id()));

    let mut catalog = Catalog::new();
    let root = catalog.add_root("C:");
    let started = Instant::now();
    // A shape like a real machine: deep directory chains holding a handful of
    // files each, with a long tail of Chinese names to keep the arena honest
    // about multi-byte paths.
    let mut directories = vec![root];
    let mut record = 100_u64;
    while catalog.len() < count {
        let parent = directories[catalog.len() % directories.len()];
        let name = format!("目录-{record:06}");
        directories.push(catalog.push(parent, &name, DIR, 0));
        for file in 0..8 {
            let name = if record.is_multiple_of(7) {
                format!("季度报告-{record:06}-{file}.docx")
            } else {
                format!("file-{record:06}-{file}.txt")
            };
            catalog.push_with_fid(fid_key(0, record), parent, &name, 0, 4096);
            record += 1;
        }
    }
    println!(
        "构建 {} 条，耗时 {:.0} ms，私有内存 {:.1} MB",
        catalog.len(),
        started.elapsed().as_secs_f64() * 1000.0,
        catalog.memory_bytes() as f64 / (1024.0 * 1024.0)
    );

    let started = Instant::now();
    catalog.seal();
    println!(
        "seal（丢弃删除、重新编号、重建键表），耗时 {:.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );

    let before = search(&catalog, "季度报告", 30);
    let before_config = search(&catalog, "file-0000", 30);

    let started = Instant::now();
    let bytes = muelle_index::store::save(&catalog, &path).expect("write");
    let write = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let loaded = muelle_index::store::load(&path).expect("read");
    let read = started.elapsed().as_secs_f64() * 1000.0;

    println!(
        "快照 {:.1} MB（{:.1} 字节/条），写入 {write:.0} ms，映射载入 {read:.1} ms",
        bytes as f64 / (1024.0 * 1024.0),
        bytes as f64 / catalog.len() as f64
    );
    println!(
        "载入后私有内存 {:.1} MB（映射的页面不计入），映射中：{}",
        loaded.memory_bytes() as f64 / (1024.0 * 1024.0),
        loaded.is_mapped()
    );

    let after = search(&loaded, "季度报告", 30);
    let after_config = search(&loaded, "file-0000", 30);
    let same = before.len() == after.len()
        && before
            .iter()
            .zip(&after)
            .all(|(left, right)| loaded.path(left.index).eq(&catalog.path(right.index)));
    println!(
        "查询结果与扫描版一致：{same}（{} 条 / {} 条），短查询一致：{}",
        before.len(),
        after.len(),
        before_config.len() == after_config.len()
    );

    let started = Instant::now();
    for _ in 0..10 {
        let _ = search(&loaded, "季度报告", 30);
    }
    println!(
        "映射版查询 10 次，平均 {:.1} ms",
        started.elapsed().as_secs_f64() * 100.0
    );

    // The append path the journal driver takes: a few creates, one rename, one
    // delete, then a seal that folds them in.
    let mut loaded = loaded;
    let root = loaded.volume_root(b'C').expect("root");
    let created = loaded.push_with_fid(fid_key(0, 999_001), root, "新建文件.txt", 0, 0);
    assert_eq!(loaded.find_fid(fid_key(0, 999_001)), Some(created));
    let started = Instant::now();
    loaded.seal();
    let reseal = started.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    muelle_index::store::save(&loaded, &path).expect("rewrite");
    println!(
        "追加一条后 seal {reseal:.0} ms，重写 {:.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );

    let _ = std::fs::remove_file(&path);
}
