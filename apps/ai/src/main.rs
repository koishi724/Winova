//! `winova-ai.exe` — one-shot on-demand AI Office Assistant CLI.
//! Spawned by Fileman (`organize`) or Winova search/clipboard (`clipboard`,
//! `search-nl`) with `CREATE_NO_WINDOW`. Runs once and exits immediately:
//! **0 resident processes, 0 MB idle memory**.
//!
//! Note: built as a console-subsystem binary so `println!` JSON reaches callers
//! via stdout pipes and PowerShell directly; every internal launcher passes
//! `CREATE_NO_WINDOW` + piped stdio, so no console window ever flashes.

mod clipboard_ai;
mod invoice;
mod llm;
mod organize;
mod search_nl;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::from(2);
    };

    match cmd {
        "organize" => {
            let Some(target) = args.get(1).filter(|s| !s.starts_with("--")) else {
                print_usage();
                return ExitCode::from(2);
            };
            let target_dir = PathBuf::from(target);
            let mut explicit_files: Option<Vec<PathBuf>> = None;
            let mut group_folders = false;
            let mut i = 2usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--group-folders" => {
                        group_folders = true;
                        i += 1;
                    }
                    "--json" => {
                        i += 1;
                    }
                    "--files" => {
                        let mut list = Vec::new();
                        i += 1;
                        while i < args.len() && !args[i].starts_with("--") {
                            list.push(PathBuf::from(&args[i]));
                            i += 1;
                        }
                        explicit_files = Some(list);
                    }
                    _ => {
                        i += 1;
                    }
                }
            }

            match organize::run(&target_dir, explicit_files, group_folders) {
                Ok(plan) => {
                    let json = serde_json::to_string_pretty(&plan).unwrap_or_else(|_| "{\"items\":[]}".into());
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("winova-ai organize error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "clipboard" => {
            let Some(action) = args.get(1).map(String::as_str) else {
                print_usage();
                return ExitCode::from(2);
            };
            match clipboard_ai::run(action) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("winova-ai clipboard error: {e}");
                    ExitCode::from(2)
                }
            }
        }
        "search-nl" => {
            let Some(query) = args.get(1).filter(|s| !s.starts_with("--")) else {
                print_usage();
                return ExitCode::from(2);
            };
            let use_ai = args.iter().any(|a| a == "--use-ai");
            match search_nl::run(query, use_ai) {
                Ok(q) => {
                    match serde_json::to_string(&q) {
                        Ok(s) => {
                            println!("{s}");
                            ExitCode::SUCCESS
                        }
                        Err(e) => {
                            eprintln!("winova-ai search-nl serialize error: {e}");
                            ExitCode::from(1)
                        }
                    }
                }
                Err(e) => {
                    eprintln!("winova-ai search-nl error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage:\n  winova-ai organize <target_dir> [--files path1 path2 ...] [--group-folders] [--json]\n  winova-ai clipboard <translate|summarize|polish|table>\n  winova-ai search-nl <query> [--use-ai]"
    );
}
