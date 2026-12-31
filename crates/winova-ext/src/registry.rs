//! Local extension registry under `%LOCALAPPDATA%\Winova\ext\`.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use zip::ZipArchive;

use crate::manifest::{Manifest, parse_semver};

#[derive(Debug, Clone)]
pub struct InstalledExtension {
    pub manifest: Manifest,
    pub root_dir: PathBuf,
    pub entry_path: PathBuf,
    pub data_dir: PathBuf,
    pub log_path: PathBuf,
}

pub fn base_dir() -> PathBuf {
    let local = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    local.join("Winova")
}

pub fn ext_root() -> PathBuf {
    base_dir().join("ext")
}

pub fn data_dir_for(id: &str) -> PathBuf {
    base_dir().join("ext-data").join(id)
}

pub fn log_path_for(id: &str) -> PathBuf {
    base_dir().join("ext-logs").join(format!("{id}.log"))
}

/// Loads an extension directly from a developer folder (`--ext-dev <dir>`).
pub fn load_from_dir(dir: &Path, shell_version: &str) -> Result<InstalledExtension> {
    let manifest = Manifest::load_from_dir(dir)?;
    let entry_path = manifest.validate(dir, shell_version)?;
    let data_dir = data_dir_for(&manifest.id);
    let log_path = log_path_for(&manifest.id);
    Ok(InstalledExtension {
        manifest,
        root_dir: dir.to_path_buf(),
        entry_path,
        data_dir,
        log_path,
    })
}

/// Installs an extension from a local directory or `.zip` archive into
/// `%LOCALAPPDATA%\Winova\ext\<id>\<version>\`.
pub fn install_from_path(src: &Path, shell_version: &str) -> Result<InstalledExtension> {
    if !src.exists() {
        bail!("路径不存在：{}", src.display());
    }

    let temp_dir = if src.is_file() {
        let tmp = base_dir()
            .join("ext-staging")
            .join(format!("stage-{}", std::process::id()));
        if tmp.exists() {
            let _ = fs::remove_dir_all(&tmp);
        }
        fs::create_dir_all(&tmp)?;
        extract_zip(src, &tmp)?;
        Some(tmp)
    } else {
        None
    };

    let source_root = match &temp_dir {
        Some(tmp) => find_manifest_root(tmp)?,
        None => src.to_path_buf(),
    };

    let manifest = Manifest::load_from_dir(&source_root)?;
    let _ = manifest.validate(&source_root, shell_version)?;

    let dest = ext_root().join(&manifest.id).join(&manifest.version);
    if dest.exists() {
        fs::remove_dir_all(&dest)
            .with_context(|| format!("清理旧版本目录失败：{}", dest.display()))?;
    }
    fs::create_dir_all(&dest)?;
    copy_dir_recursive(&source_root, &dest)?;

    if let Some(tmp) = temp_dir {
        let _ = fs::remove_dir_all(tmp);
    }

    load_from_dir(&dest, shell_version)
}

/// Removes all installed versions of `id`. Returns `true` if anything existed.
pub fn remove(id: &str, delete_data: bool) -> Result<bool> {
    let dir = ext_root().join(id);
    let existed = dir.exists();
    if existed {
        fs::remove_dir_all(&dir)
            .with_context(|| format!("删除扩展目录失败：{}", dir.display()))?;
    }
    if delete_data {
        let data = data_dir_for(id);
        if data.exists() {
            let _ = fs::remove_dir_all(data);
        }
    }
    Ok(existed)
}

/// Lists all valid installed extensions (picking highest semver per `id`).
pub fn list(shell_version: &str) -> Vec<InstalledExtension> {
    let root = ext_root();
    let Ok(id_dirs) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for id_entry in id_dirs.flatten() {
        let id_path = id_entry.path();
        if !id_path.is_dir() {
            continue;
        }
        let Ok(ver_dirs) = fs::read_dir(&id_path) else {
            continue;
        };
        let mut best: Option<((u32, u32, u32), InstalledExtension)> = None;
        for ver_entry in ver_dirs.flatten() {
            let ver_path = ver_entry.path();
            if !ver_path.is_dir() {
                continue;
            }
            if let Ok(ext) = load_from_dir(&ver_path, shell_version) {
                let sv = parse_semver(&ext.manifest.version).unwrap_or((0, 0, 0));
                if best.as_ref().is_none_or(|(b, _)| sv > *b) {
                    best = Some((sv, ext));
                }
            }
        }
        if let Some((_, ext)) = best {
            out.push(ext);
        }
    }
    out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    out
}

pub fn read_log(id: &str) -> Option<String> {
    fs::read_to_string(log_path_for(id)).ok()
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(zip_path)
        .with_context(|| format!("打开扩展压缩包失败：{}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            bail!("扩展包内包含非法路径条目");
        };
        let target = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = fs::File::create(&target)?;
            io::copy(&mut entry, &mut out)?;
        }
    }
    Ok(())
}

fn find_manifest_root(dir: &Path) -> Result<PathBuf> {
    if dir.join("manifest.json").is_file() {
        return Ok(dir.to_path_buf());
    }
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(dir)?.flatten() {
        if entry.path().is_dir() {
            subdirs.push(entry.path());
        }
    }
    if subdirs.len() == 1 && subdirs[0].join("manifest.json").is_file() {
        return Ok(subdirs.remove(0));
    }
    bail!("压缩包根目录下找不到 manifest.json")
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)?.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" || name == "__pycache__" {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            fs::create_dir_all(&to)?;
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
