//! Local extension registry and state persistence.
//!
//! Install locations (both listed by [`list`], newer flat layout preferred):
//! - `%LOCALAPPDATA%\Winova\extensions\<id>\` (current V5 layout)
//! - `%LOCALAPPDATA%\Winova\ext\<id>\<version>\` (legacy layout, still readable)
//!
//! Per-extension user choices (`enabled`, `dev_watch`) persist to
//! `%LOCALAPPDATA%\Winova\extensions-state.json` with atomic writes. All disk
//! helpers have `*_at` variants so unit tests never touch real user directories.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::manifest::{Manifest, parse_semver};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
static STATE_LOCK: Mutex<()> = Mutex::new(());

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

/// Legacy versioned root (`Winova\ext`).
pub fn ext_root() -> PathBuf {
    base_dir().join("ext")
}

/// Current V5 flat install root (`Winova\extensions`).
pub fn extensions_root() -> PathBuf {
    base_dir().join("extensions")
}

pub fn state_path() -> PathBuf {
    base_dir().join("extensions-state.json")
}

pub fn data_dir_for(id: &str) -> PathBuf {
    base_dir().join("ext-data").join(id)
}

pub fn log_path_for(id: &str) -> PathBuf {
    base_dir().join("ext-logs").join(format!("{id}.log"))
}

/// Strict id check: never allow path traversal or path separators.
fn is_safe_id(id: &str) -> bool {
    !id.trim().is_empty()
        && !id.contains("..")
        && !id.contains(['/', '\\', ':', '\0'])
        && !Path::new(id).is_absolute()
        && !Path::new(id)
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
}

fn validate_id(id: &str) -> Result<()> {
    if !is_safe_id(id) {
        bail!("非法扩展 ID（含路径分隔符或 ..）：{id:?}");
    }
    Ok(())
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

/// Installs from a folder or `.zip` into `%LOCALAPPDATA%\Winova\extensions\<id>`.
///
/// Keeps the `(src, shell_version)` signature used by `winova.exe --ext-install`.
pub fn install_from_path(src: &Path, shell_version: &str) -> Result<InstalledExtension> {
    install_from_path_into(src, shell_version, &extensions_root())
}

/// One-argument convenience wrapper using the current Winova version.
pub fn install_local(src: &Path) -> Result<InstalledExtension> {
    install_from_path(src, env!("CARGO_PKG_VERSION"))
}

/// Core install routine with an injectable destination root for tests.
pub fn install_from_path_into(
    src: &Path,
    shell_version: &str,
    dest_root: &Path,
) -> Result<InstalledExtension> {
    if !src.exists() {
        bail!("路径不存在：{}", src.display());
    }
    if src.is_file()
        && !src
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        bail!("扩展安装文件必须是 .zip 压缩包或包含 manifest.json 的文件夹：{}", src.display());
    }

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_dir = if src.is_file() {
        let tmp = base_dir()
            .join("ext-staging")
            .join(format!("stage-{}-{nonce}", std::process::id()));
        if tmp.exists() {
            let _ = fs::remove_dir_all(&tmp);
        }
        fs::create_dir_all(&tmp)?;
        extract_zip(src, &tmp)?;
        Some(tmp)
    } else {
        None
    };

    let result = (|| -> Result<InstalledExtension> {
        let source_root = match &temp_dir {
            Some(tmp) => find_manifest_root(tmp)?,
            None => src.to_path_buf(),
        };
        let manifest = Manifest::load_from_dir(&source_root)?;
        validate_id(&manifest.id)?;
        let _ = manifest.validate(&source_root, shell_version)?;

        let dest = dest_root.join(&manifest.id);
        let parent = dest.parent().unwrap_or(dest_root);
        fs::create_dir_all(parent)?;
        // Build beside destination then swap, so a failed copy never leaves a
        // half-installed directory that `list()` would skip or half-load.
        let staging_dest = parent.join(format!(".installing-{}", manifest.id));
        if staging_dest.exists() {
            fs::remove_dir_all(&staging_dest)?;
        }
        fs::create_dir_all(&staging_dest)?;
        copy_dir_recursive(&source_root, &staging_dest)?;
        if dest.exists() {
            fs::remove_dir_all(&dest)
                .with_context(|| format!("清理旧版本目录失败：{}", dest.display()))?;
        }
        if fs::rename(&staging_dest, &dest).is_err() {
            copy_dir_recursive(&staging_dest, &dest)?;
            let _ = fs::remove_dir_all(&staging_dest);
        }

        load_from_dir(&dest, shell_version)
    })();

    if let Some(tmp) = temp_dir {
        let _ = fs::remove_dir_all(tmp);
    }
    result
}

/// Removes all installed copies of `id` and clears its saved state flags.
pub fn remove(id: &str, delete_data: bool) -> Result<bool> {
    remove_in(id, delete_data, &extensions_root(), &ext_root(), &state_path())
}

/// One-argument removal helper (keeps data directory, clears state).
pub fn remove_extension(id: &str) -> Result<bool> {
    remove(id, false)
}

pub fn remove_in(
    id: &str,
    delete_data: bool,
    flat_root: &Path,
    legacy_root: &Path,
    state_file: &Path,
) -> Result<bool> {
    validate_id(id)?;
    let mut existed = false;
    for dir in [flat_root.join(id), legacy_root.join(id)] {
        if dir.exists() {
            fs::remove_dir_all(&dir)
                .with_context(|| format!("删除扩展目录失败：{}", dir.display()))?;
            existed = true;
        }
    }
    if delete_data {
        let data = data_dir_for(id);
        if data.exists() {
            let _ = fs::remove_dir_all(data);
        }
    }
    let _ = update_state_at(state_file, |st| {
        if let Some(obj) = st.get_mut("enabled").and_then(Value::as_object_mut) {
            obj.remove(id);
        }
        for key in ["disabled", "dev_watch"] {
            if let Some(arr) = st.get_mut(key).and_then(Value::as_array_mut) {
                arr.retain(|v| v.as_str() != Some(id));
            }
        }
    });
    Ok(existed)
}

/// Lists valid installed extensions (highest semver per `id` in legacy root,
/// with V5 flat `extensions/<id>` preferred when both exist).
pub fn list(shell_version: &str) -> Vec<InstalledExtension> {
    list_in(&extensions_root(), &ext_root(), shell_version)
}

pub fn list_in(flat_root: &Path, legacy_root: &Path, shell_version: &str) -> Vec<InstalledExtension> {
    let mut by_id: BTreeMap<String, InstalledExtension> = BTreeMap::new();

    if let Ok(id_dirs) = fs::read_dir(legacy_root) {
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
                by_id.insert(ext.manifest.id.clone(), ext);
            }
        }
    }

    if let Ok(id_dirs) = fs::read_dir(flat_root) {
        for id_entry in id_dirs.flatten() {
            let id_path = id_entry.path();
            if !id_path.is_dir() || !id_path.join("manifest.json").is_file() {
                continue;
            }
            if let Ok(ext) = load_from_dir(&id_path, shell_version) {
                by_id.insert(ext.manifest.id.clone(), ext);
            }
        }
    }

    by_id.into_values().collect()
}

pub fn read_log(id: &str) -> Option<String> {
    fs::read_to_string(log_path_for(id)).ok()
}

/* ------------------------------------------------------- state + preview */

fn read_state_at(state_file: &Path) -> Value {
    fs::read_to_string(state_file)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn update_state_at<F>(state_file: &Path, f: F) -> Result<()>
where
    F: FnOnce(&mut Value),
{
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = read_state_at(state_file);
    f(&mut st);
    let bytes = serde_json::to_vec_pretty(&st)?;
    atomic_write(state_file, &bytes)
}

fn in_string_array(v: &Value, id: &str) -> bool {
    v.as_array()
        .is_some_and(|arr| arr.iter().any(|item| item.as_str() == Some(id)))
}

/// State layout matches Settings' `extensions.rs`:
/// `{ "disabled": ["id"], "dev_watch": ["id"] }`.
/// A legacy `"enabled": { "id": bool }` map is also honored on read.
pub fn is_enabled_at(state_file: &Path, id: &str) -> bool {
    if !is_safe_id(id) {
        return true;
    }
    let st = read_state_at(state_file);
    if in_string_array(&st["disabled"], id) {
        return false;
    }
    if let Some(flag) = st
        .get("enabled")
        .and_then(Value::as_object)
        .and_then(|m| m.get(id))
        .and_then(Value::as_bool)
    {
        return flag;
    }
    true
}

pub fn set_enabled_at(state_file: &Path, id: &str, enabled: bool) -> Result<()> {
    validate_id(id)?;
    update_state_at(state_file, |st| {
        let map = st.as_object_mut().expect("state is object");
        let disabled = map.entry("disabled").or_insert_with(|| json!([]));
        if !disabled.is_array() {
            *disabled = json!([]);
        }
        let arr = disabled.as_array_mut().unwrap();
        arr.retain(|v| v.as_str() != Some(id));
        if !enabled {
            arr.push(json!(id));
        }
        let obj = map.entry("enabled").or_insert_with(|| json!({}));
        if !obj.is_object() {
            *obj = json!({});
        }
        obj.as_object_mut().unwrap().insert(id.to_owned(), json!(enabled));
    })
}

pub fn is_dev_watch_at(state_file: &Path, id: &str) -> bool {
    if !is_safe_id(id) {
        return false;
    }
    let st = read_state_at(state_file);
    in_string_array(&st["dev_watch"], id)
        || st
            .get("dev_watch")
            .and_then(Value::as_object)
            .and_then(|m| m.get(id))
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

pub fn set_dev_watch_at(state_file: &Path, id: &str, enabled: bool) -> Result<()> {
    validate_id(id)?;
    update_state_at(state_file, |st| {
        let obj = st
            .as_object_mut()
            .expect("state is object")
            .entry("dev_watch")
            .or_insert_with(|| json!([]));
        if !obj.is_array() {
            *obj = json!([]);
        }
        let arr = obj.as_array_mut().unwrap();
        arr.retain(|v| v.as_str() != Some(id));
        if enabled {
            arr.push(json!(id));
        }
    })
}

#[must_use]
pub fn is_enabled(id: &str) -> bool {
    is_enabled_at(&state_path(), id)
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<()> {
    set_enabled_at(&state_path(), id, enabled)
}

#[must_use]
pub fn is_dev_watch(id: &str) -> bool {
    is_dev_watch_at(&state_path(), id)
}

pub fn set_dev_watch(id: &str, enabled: bool) -> Result<()> {
    set_dev_watch_at(&state_path(), id, enabled)
}

fn find_installed_dir_in(id: &str, flat_root: &Path, legacy_root: &Path, shell_version: &str) -> Option<PathBuf> {
    if !is_safe_id(id) {
        return None;
    }
    let flat = flat_root.join(id);
    if flat.join("manifest.json").is_file() {
        return Some(flat);
    }
    list_in(flat_root, legacy_root, shell_version)
        .into_iter()
        .find(|e| e.manifest.id == id)
        .map(|e| e.root_dir)
}

/// Writes `<ext_dir>/preview.png` atomically after verifying the PNG magic, then
/// sets `"preview": "preview.png"` in `manifest.json` while preserving all other
/// JSON keys. Returns the path of the saved PNG.
pub fn save_preview_png(id: &str, png_bytes: &[u8]) -> Result<PathBuf> {
    save_preview_png_in(
        id,
        png_bytes,
        &extensions_root(),
        &ext_root(),
        env!("CARGO_PKG_VERSION"),
    )
}

pub fn save_preview_png_in(
    id: &str,
    png_bytes: &[u8],
    flat_root: &Path,
    legacy_root: &Path,
    shell_version: &str,
) -> Result<PathBuf> {
    validate_id(id)?;
    if !png_bytes.starts_with(PNG_MAGIC) {
        bail!("不是有效的 PNG 文件（魔数校验失败）");
    }
    let dir = find_installed_dir_in(id, flat_root, legacy_root, shell_version)
        .ok_or_else(|| anyhow::anyhow!("找不到已安装的扩展：{id}"))?;
    let png_path = dir.join("preview.png");
    atomic_write(&png_path, png_bytes)?;

    let manifest_path = dir.join("manifest.json");
    let text = fs::read_to_string(&manifest_path)?;
    let mut value: Value = serde_json::from_str(text.trim_start_matches('\u{FEFF}'))?;
    let obj = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("manifest.json 根节点必须是对象"))?;
    obj.insert("preview".to_owned(), json!("preview.png"));
    let out = serde_json::to_vec_pretty(&value)?;
    atomic_write(&manifest_path, &out)?;

    // Verify manifest still deserializes cleanly.
    let _ = Manifest::load_from_dir(&dir)?;
    Ok(png_path)
}

/// Path to the extension's preview image (`manifest.preview` or `preview.png`).
pub fn preview_path(id: &str) -> Option<PathBuf> {
    preview_path_in(id, &extensions_root(), &ext_root(), env!("CARGO_PKG_VERSION"))
}

pub fn preview_path_in(
    id: &str,
    flat_root: &Path,
    legacy_root: &Path,
    shell_version: &str,
) -> Option<PathBuf> {
    let dir = find_installed_dir_in(id, flat_root, legacy_root, shell_version)?;
    if let Ok(manifest) = Manifest::load_from_dir(&dir) {
        let rel = manifest.preview.trim();
        if !rel.is_empty() && !rel.contains("..") && !Path::new(rel).is_absolute() {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let fallback = dir.join("preview.png");
    fallback.is_file().then_some(fallback)
}

pub fn read_preview_base64(id: &str) -> Option<String> {
    let path = preview_path(id)?;
    let bytes = fs::read(path).ok()?;
    Some(B64.encode(bytes))
}

pub fn read_preview_base64_in(
    id: &str,
    flat_root: &Path,
    legacy_root: &Path,
    shell_version: &str,
) -> Option<String> {
    let path = preview_path_in(id, flat_root, legacy_root, shell_version)?;
    Some(B64.encode(fs::read(path).ok()?))
}

/* ------------------------------------------------------------ internals */

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_owned());
    let tmp = target.with_file_name(format!(
        "{name}.tmp{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&tmp, bytes)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        use windows::core::PCWSTR;
        let src: Vec<u16> = tmp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let dst: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let ok = unsafe {
            MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVEFILE_REPLACE_EXISTING)
        };
        if ok.is_err() {
            let _ = fs::remove_file(&tmp);
            bail!("MoveFileExW 原子替换失败：{}", target.display());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(&tmp, target)?;
        Ok(())
    }
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(zip_path)
        .with_context(|| format!("打开扩展压缩包失败：{}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            bail!("扩展包内包含非法路径穿越条目");
        };
        if rel.components().any(|c| matches!(c, Component::ParentDir)) {
            bail!("扩展包内包含 .. 路径穿越");
        }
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
        if entry.path().is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
            subdirs.push(entry.path());
        }
    }
    if subdirs.len() == 1 && subdirs[0].join("manifest.json").is_file() {
        return Ok(subdirs.remove(0));
    }
    bail!("压缩包内找不到顶层或单层子目录的 manifest.json")
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)?.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" || name == "__pycache__" {
            continue;
        }
        if name.to_string_lossy().starts_with(".installing-") {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winova-reg-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_sample_ext(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("main.py"), b"# demo extension entry\n").unwrap();
        let m = json!({
            "id": "dev.winova.demo",
            "name": "Demo",
            "version": "1.2.3",
            "abi": 1,
            "min_shell": "0.1.0",
            "entry": "main.py",
            "surfaces": [{"id": "main", "kind": "widget", "size": {"w": 158, "h": 158}}],
            "author": {"name": "Tester"},
            "license": "MIT"
        });
        fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&m).unwrap()).unwrap();
    }

    fn make_zip(files: &[(&str, &[u8])]) -> PathBuf {
        let zip_path = std::env::temp_dir().join(format!(
            "winova-reg-zip-{}-{}.zip",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, bytes) in files {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(bytes).unwrap();
        }
        zw.finish().unwrap();
        zip_path
    }

    #[test]
    fn manifest_v5_fields_default_for_old_manifests() {
        let src = scratch("mfield");
        write_sample_ext(&src);
        let m = Manifest::load_from_dir(&src).unwrap();
        assert!(m.tags.is_empty() && m.preview.is_empty() && m.homepage.is_empty());
        fs::remove_dir_all(src).ok();
    }

    #[test]
    fn installs_from_folder_and_single_subdir_zip_into_flat_root() {
        let base = scratch("install");
        let src_dir = base.join("src");
        write_sample_ext(&src_dir);

        let flat_root = base.join("extensions");
        let ext = install_from_path_into(&src_dir, "0.1.9", &flat_root).unwrap();
        assert_eq!(ext.manifest.id, "dev.winova.demo");
        assert_eq!(ext.root_dir, flat_root.join("dev.winova.demo"));
        assert!(ext.root_dir.join("main.py").is_file());

        // ZIP with manifest inside a single wrapping directory.
        let zip_path = make_zip(&[
            ("pkg/manifest.json", b"{\"id\":\"dev.winova.demo\",\"name\":\"Demo2\",\"version\":\"1.3.0\",\"abi\":1,\"min_shell\":\"0.1.0\",\"entry\":\"main.py\",\"surfaces\":[{\"id\":\"main\",\"kind\":\"widget\"}],\"author\":{\"name\":\"T\"},\"license\":\"MIT\"}"),
            ("pkg/main.py", b"# v2\n"),
        ]);
        let ext2 = install_from_path_into(&zip_path, "0.1.9", &flat_root).unwrap();
        assert_eq!(ext2.manifest.name, "Demo2");
        assert_eq!(ext2.manifest.version, "1.3.0");
        assert!(ext2.root_dir.join("main.py").is_file());

        let listed = list_in(&flat_root, &base.join("legacy"), "0.1.9");
        assert_eq!(listed.len(), 1, "flat root overrides legacy by id");
        fs::remove_dir_all(base).ok();
        fs::remove_file(zip_path).ok();
    }

    #[test]
    fn zip_slip_entries_are_rejected_and_cleaned_up() {
        let base = scratch("zipslip");
        let outside_marker = base.join("pwned.txt");
        let evil = format!("../{}/pwned.txt", "escape");
        let zip_path = make_zip(&[(evil.as_str(), b"bad"), ("manifest.json", b"{}")]);
        let res = install_from_path_into(&zip_path, "0.1.9", &base.join("extensions"));
        assert!(res.is_err(), "zip-slip entry must fail installation");
        assert!(!outside_marker.exists(), "zip-slip must never write outside staging");
        assert!(!base.join("escape/pwned.txt").exists());
        fs::remove_dir_all(base).ok();
        fs::remove_file(zip_path).ok();
    }

    #[test]
    fn enabled_and_dev_watch_persist_defaults_and_reject_bad_ids() {
        let base = scratch("state");
        let st = base.join("extensions-state.json");
        assert!(is_enabled_at(&st, "com.example.app"));
        assert!(!is_dev_watch_at(&st, "com.example.app"));

        set_enabled_at(&st, "com.example.app", false).unwrap();
        set_dev_watch_at(&st, "com.example.app", true).unwrap();
        assert!(!is_enabled_at(&st, "com.example.app"));
        assert!(is_dev_watch_at(&st, "com.example.app"));

        // Corrupt state file falls back to defaults instead of erroring.
        fs::write(&st, b"not json").unwrap();
        assert!(is_enabled_at(&st, "com.example.app"));

        assert!(set_enabled_at(&st, "../evil", false).is_err());
        assert!(set_dev_watch_at(&st, "a/b", true).is_err());
        assert!(remove_in("../evil", false, &base, &base, &st).is_err());
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn save_preview_png_checks_magic_and_preserves_manifest_keys() {
        let base = scratch("preview");
        let flat_root = base.join("extensions");
        let ext_dir = flat_root.join("dev.winova.demo");
        write_sample_ext(&ext_dir);
        // Inject extra custom key that must survive a preview save.
        let raw = fs::read_to_string(ext_dir.join("manifest.json")).unwrap();
        let mut v: Value = serde_json::from_str(&raw).unwrap();
        v["customField"] = json!({"nested": [1, 2, 3]});
        fs::write(ext_dir.join("manifest.json"), serde_json::to_string_pretty(&v).unwrap()).unwrap();

        assert!(save_preview_png_in("dev.winova.demo", b"not-a-png", &flat_root, &base.join("old"), "0.1.9").is_err());
        assert!(!ext_dir.join("preview.png").exists());

        let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
        fake_png.extend_from_slice(b"fake-png-payload");
        let saved = save_preview_png_in("dev.winova.demo", &fake_png, &flat_root, &base.join("old"), "0.1.9").unwrap();
        assert_eq!(saved, ext_dir.join("preview.png"));
        assert_eq!(fs::read(&saved).unwrap(), fake_png);

        let after: Value = serde_json::from_str(&fs::read_to_string(ext_dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(after["preview"], "preview.png");
        assert_eq!(after["customField"]["nested"], json!([1, 2, 3]));
        assert_eq!(after["name"], "Demo");

        let b64 = read_preview_base64_in("dev.winova.demo", &flat_root, &base.join("old"), "0.1.9").unwrap();
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(b64).unwrap(), fake_png);

        // remove_in deletes directory and clears state flags (back to default enabled).
        let st_file = base.join("state.json");
        set_enabled_at(&st_file, "dev.winova.demo", false).unwrap();
        assert!(remove_in("dev.winova.demo", false, &flat_root, &base.join("old"), &st_file).unwrap());
        assert!(!ext_dir.exists());
        assert!(is_enabled_at(&st_file, "dev.winova.demo"));
        fs::remove_dir_all(base).ok();
    }
}
