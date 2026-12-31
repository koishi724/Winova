//! Winova's own file manager, a second executable shipped beside the shell.
//!
//! It also owns the folder artwork the user drew for the shell: the dock tile
//! and every real folder on the desktop are the same picture, decoded once
//! from a PNG baked into the binary. No shell icon lookup, no second recipe.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use anyhow::{Context, Result, bail};
use muelle_shell::icons::IconImage;

/// Stable dock id. Windows of the file manager are folded onto this id, so an
/// open Fileman does not show up twice (once as the pinned tile, once as a
/// running app) and the tile can activate its own windows.
pub const DOCK_ID: &str = "winova:fileman";

/// 256² RGBA, downscaled from `sample/file-manager.png`. Kept small so the
/// decoded `IconImage` can be cloned into each desktop folder item cheaply.
const ARTWORK: &[u8] = include_bytes!("../assets/file-manager.png");

/// The application's own tile, downscaled from `sample/winova-dock.png` — the
/// user's own drawing. The folder artwork above stays what folders look like:
/// one picture for the app, another for the things it browses.
const APP_ARTWORK: &[u8] = include_bytes!("../assets/winova-filemanager.png");

/// The folder icon, premultiplied BGRA, decoded on first use.
pub fn icon() -> Option<&'static IconImage> {
    static IMAGE: OnceLock<Option<IconImage>> = OnceLock::new();
    IMAGE.get_or_init(|| decode(ARTWORK)).as_ref()
}

/// The dock tile's icon, premultiplied BGRA, decoded on first use.
pub fn app_icon() -> Option<&'static IconImage> {
    static IMAGE: OnceLock<Option<IconImage>> = OnceLock::new();
    IMAGE.get_or_init(|| decode(APP_ARTWORK)).as_ref()
}

/// Decodes an embedded RGBA PNG (straight alpha) into a premultiplied BGRA
/// icon. Shared by the recycle bin's baked artwork.
pub(crate) fn decode(artwork: &[u8]) -> Option<IconImage> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(artwork))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let output = reader.next_frame(&mut rgba).ok()?;
    if output.color_type != png::ColorType::Rgba || output.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let mut bgra = Vec::with_capacity(output.buffer_size());
    for pixel in rgba[..output.buffer_size()].as_chunks::<4>().0 {
        let alpha = u16::from(pixel[3]);
        bgra.extend_from_slice(&[
            (u16::from(pixel[2]) * alpha / 255) as u8,
            (u16::from(pixel[1]) * alpha / 255) as u8,
            (u16::from(pixel[0]) * alpha / 255) as u8,
            pixel[3],
        ]);
    }
    Some(IconImage {
        width: output.width,
        height: output.height,
        bgra,
    })
}

/// Where the file manager binary lives.
///
/// It used to be a hard-coded path to the old Slint prototype in another
/// directory. That build is a console program, so opening it flashed a terminal
/// window over the desktop; and it was the wrong program altogether. The
/// manager Winova ships is `winova-fileman.exe`, in the same folder as
/// `winova.exe`.
pub fn exe() -> Option<PathBuf> {
    let beside_shell = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("winova-fileman.exe")));
    beside_shell.filter(|path| path.is_file())
}

pub fn available() -> bool {
    exe().is_some()
}

pub fn open(path: Option<&str>) -> Result<()> {
    let Some(exe) = exe() else {
        bail!("寻访不存在（应放在 winova.exe 旁边）");
    };
    let mut command = Command::new(exe);
    if let Some(path) = path {
        command.arg(path);
    }
    command.spawn().context("无法启动寻访")?;
    Ok(())
}

/// Opens the recycle bin in the browser.
///
/// The bin is a shell namespace, not a folder: it used to be handed to
/// `ShellExecute("::{645FF040-…}")`, which resolves to whatever hosts shell
/// views — Explorer. With Explorer gone there was nobody to answer, and the
/// dock's trash tile did nothing at all.
pub fn open_recycle_bin() -> Result<()> {
    open(Some(muelle_shell::recycle_bin::PARSING_NAME))
}

/// Opens filesystem folders in Winova Fileman; returns false for files and
/// Shell namespace items, which keep their existing Windows open behavior.
pub fn open_directory(path: &str) -> Result<bool> {
    // An archive Windows itself shows as a folder (`.zip`) counts: it is a
    // folder with extra steps, and the alternative is Explorer's handler,
    // which this shell does not have.
    let folder = Path::new(path).is_dir()
        || path
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("zip"));
    if !folder {
        return Ok(false);
    }
    open(Some(path))?;
    Ok(true)
}
