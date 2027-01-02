//! `winova-mcp.exe` — official Winova AI Agent bridge (MCP stdio + CLI-First).
//! No arguments (or `--mcp`): runs MCP stdio loop. `--status`, `--install-client`,
//! `--uninstall-client` keep their original JSON output. CLI subcommands
//! (`windows`, `tree`, `act`, `shot`, `approve`, `share`, `notify`,
//! `--print-skill`, `--daemon`) are handled in `cli` / `daemon`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod approval;
mod artifacts;
mod capture;
mod cli;
mod daemon;
mod install;
mod protocol;
mod uia;

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.first().map(String::as_str) == Some("--mcp") {
        protocol::run_stdio();
        return;
    }
    if let Some(out) = install::handle_cli(&args) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(out.as_bytes());
        let _ = stdout.write_all(b"\n");
        let _ = stdout.flush();
        return;
    }
    let code = cli::run(&args);
    if code != 0 {
        std::process::exit(code);
    }
}
