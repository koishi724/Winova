//! winova-index — the process that owns the file index.
//!
//! Run by Task Scheduler as `SYSTEM`, because reading a volume's MFT needs
//! elevation and the desktop process must not have it. Queries arrive over a
//! named pipe; see `service` for the protocol and `pipe` for the transport.
//!
//! Started by hand it still works — it falls back to a directory walk, which
//! needs no privileges and is what makes development possible without
//! reinstalling a task on every build.

mod pipe;
mod probe;
mod service;
mod task;

use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Result, bail};

const USAGE: &str = "\
winova-index — Winova 文件索引

  --serve        以服务方式运行（计划任务用这个）
  --install      注册并启动计划任务（需要管理员）
  --uninstall    停止并删除计划任务（需要管理员）
  --status       查看计划任务状态
  --scan         就地扫描一次并打印统计，不建管道，默认不写快照
  --save         配合 --scan，把这次扫描写成快照
  --bench 词     配合 --scan，扫完打印该查询的延迟
  --probe [盘符] 打印 MFT 枚举的原始应答，用来定位「扫出 0 条」（默认 C）
  --load         只载入快照并打印统计（不需要管理员）
  --rebuild      删掉快照，下次启动重新扫描
  --where        打印快照路径和大小
";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("winova-index: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("--serve") => serve(),
        Some("--install") => task::install(),
        Some("--uninstall") => task::uninstall(),
        Some("--status") => task::status(),
        Some("--scan") => {
            scan(&args[1..]);
            Ok(())
        }
        Some("--probe") => probe::run(drive_letters(&args[1..]).first().copied().unwrap_or('C')),
        Some("--load") => {
            load(&args[1..]);
            Ok(())
        }
        Some("--rebuild") => {
            let state = service::State::new();
            service::forget(state.store())?;
            println!("已删除快照 {}，下次启动重新扫描。", state.store().display());
            Ok(())
        }
        Some("--where") => {
            let state = service::State::new();
            let bytes = std::fs::metadata(state.store())
                .map(|meta| meta.len())
                .unwrap_or(0);
            println!(
                "{}（{:.1} MB）",
                state.store().display(),
                bytes as f64 / (1024.0 * 1024.0)
            );
            Ok(())
        }
        Some(other) => bail!("未知参数「{other}」\n\n{USAGE}"),
        None => {
            print!("{USAGE}");
            Ok(())
        }
    }
}

/// Print what the snapshot holds, without scanning or building anything.
fn load(args: &[String]) {
    let mut bench = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--bench" {
            bench = iter.next().cloned();
        }
    }
    let state = service::State::new();
    let started = std::time::Instant::now();
    if !state.open() {
        println!("没有可用快照 {}", state.store().display());
        return;
    }
    println!(
        "载入耗时 {:.1} ms，{}",
        started.elapsed().as_secs_f64() * 1000.0,
        state.answer("STATUS").trim_end()
    );
    if let Some(query) = bench {
        state.bench(&query);
    }
}

fn serve() -> Result<()> {
    let state = Arc::new(service::State::new());
    // Fast path: opening an existing mmap snapshot takes milliseconds, so run
    // it before accepting queries. If no snapshot exists, kick off the cold
    // MFT build on the background thread right away so the named pipe starts
    // answering `STATUS` (`scanning ...`) immediately instead of refusing
    // clients for the full scan duration.
    let loaded = state.open();
    let worker = Arc::clone(&state);
    std::thread::Builder::new()
        .name("winova-idx-watch".into())
        .spawn(move || {
            if !loaded {
                worker.build(None);
            }
            worker.follow();
        })?;
    service::serve(state)
}

fn scan(args: &[String]) {
    let mut bench = None;
    // A scan is a measurement: it takes whatever volumes were named, which is
    // usually fewer than the machine has, and writing a snapshot from it would
    // replace a complete one with a partial one.
    let mut save = false;
    let mut volumes: Vec<String> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--bench" {
            bench = iter.next().cloned();
        } else if arg == "--save" {
            save = true;
        } else {
            volumes.push(arg.clone());
        }
    }

    if !save {
        // SAFETY: this runs before any other thread exists.
        unsafe { std::env::set_var("WINOVA_INDEX_READONLY", "1") };
    }
    let letters = drive_letters(&volumes);
    let state = Arc::new(service::State::new());
    state.build((!letters.is_empty()).then_some(letters));
    println!("{}", state.answer("STATUS").trim_end());
    if let Some(query) = bench {
        state.bench(&query);
    }
}

/// Drive letters from the command line, upper-cased.
///
/// Only the first character of each argument is read, so `C`, `c:` and
/// `C:\Windows` all mean the same volume.
fn drive_letters(args: &[String]) -> Vec<char> {
    args.iter()
        .filter_map(|text| {
            let letter = text.chars().next()?.to_ascii_uppercase();
            letter.is_ascii_alphabetic().then_some(letter)
        })
        .collect()
}
