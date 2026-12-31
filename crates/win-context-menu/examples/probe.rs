//! Validation probe: can we actually get shell context-menu items as data?
//!
//! Run with `cargo run -p win-context-menu --example probe`.
//! It never shows a menu and never touches the clipboard.

use std::path::PathBuf;
use std::time::Instant;

use win_context_menu::{init_com, ContextMenu, MenuItem, ShellItems};

fn desktop_dir() -> PathBuf {
    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    let direct = PathBuf::from(&profile).join("Desktop");
    if direct.is_dir() {
        return direct;
    }
    let onedrive = PathBuf::from(std::env::var("OneDrive").unwrap_or_default()).join("Desktop");
    if onedrive.is_dir() {
        return onedrive;
    }
    direct
}

fn count(items: &[MenuItem]) -> (usize, usize, usize, usize, usize) {
    let mut total = 0;
    let mut blank = 0;
    let mut subs = 0;
    let mut disabled = 0;
    let mut owner_draw = 0;
    for item in items {
        if item.is_separator {
            continue;
        }
        total += 1;
        if item.label.trim().is_empty() {
            blank += 1;
        }
        if item.is_disabled {
            disabled += 1;
        }
        if item.is_owner_draw {
            owner_draw += 1;
        }
        if let Some(children) = &item.submenu {
            subs += 1;
            let (t, b, s, d, o) = count(children);
            total += t;
            blank += b;
            subs += s;
            disabled += d;
            owner_draw += o;
        }
    }
    (total, blank, subs, disabled, owner_draw)
}

fn dump(items: &[MenuItem], depth: usize) {
    for item in items {
        let pad = "  ".repeat(depth);
        if item.is_separator {
            println!("{pad}---");
            continue;
        }
        let mut tags = String::new();
        if item.is_disabled {
            tags.push_str(" [disabled]");
        }
        if item.is_checked {
            tags.push_str(" [checked]");
        }
        if item.is_default {
            tags.push_str(" [default]");
        }
        match &item.command_string {
            Some(verb) => println!("{pad}{:<40} <{verb}>{tags}", item.label),
            None => println!("{pad}{:<40} <no verb>{tags}", item.label),
        }
        if let Some(children) = &item.submenu {
            dump(children, depth + 1);
        }
    }
}

fn probe(title: &str, items: ShellItems) {
    println!("\n=== {title} ===");

    let menu = match ContextMenu::new(items) {
        Ok(menu) => menu,
        Err(error) => {
            println!("  ContextMenu::new failed: {error}");
            return;
        }
    };

    for round in 1..=2 {
        let started = Instant::now();
        match menu.enumerate() {
            Ok(entries) => {
                let elapsed = started.elapsed();
                let (total, blank, subs, disabled, owner_draw) = count(&entries);
                println!(
                    "  round {round}: {} top-level, {total} total, {blank} blank, \
                     {owner_draw} owner-draw, {subs} submenus, {disabled} disabled — {:.1} ms",
                    entries.len(),
                    elapsed.as_secs_f64() * 1000.0
                );
                if round == 1 {
                    dump(&entries, 2);
                }
            }
            Err(error) => println!("  round {round}: enumerate failed: {error}"),
        }
    }
}

fn main() {
    let _com = init_com().expect("COM STA init failed");
    let desktop = desktop_dir();
    println!("desktop = {}", desktop.display());

    probe(
        "shortcut (A Monitor.lnk)",
        ShellItems::from_path(desktop.join("A Monitor.lnk")).expect("lnk shell item"),
    );

    probe(
        "image file (notepad-style single item)",
        ShellItems::from_path(desktop.join("DSC_9549-1.png")).expect("png shell item"),
    );

    probe(
        "desktop background",
        ShellItems::folder_background(&desktop).expect("desktop background"),
    );
}
