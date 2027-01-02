//! Extension Center Tauri backend helpers (reads/writes the exact same
//! `%LOCALAPPDATA%\Winova\extensions` & `extensions-state.json` layout as
//! `crates/winova-ext` so Settings UI and `winova.exe` stay 100% in sync).

use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use muelle_shell::dock_link;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtStateFile {
    #[serde(default)]
    disabled: Vec<String>,
    #[serde(default)]
    dev_watch: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub description: String,
    pub author: String,
    pub license: String,
    pub tags: Vec<String>,
    pub permissions: Vec<String>,
    pub surfaces: Vec<String>,
    pub enabled: bool,
    pub dev_watch: bool,
    pub dir: String,
    pub preview_data_url: Option<String>,
}

fn winova_data_dir() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("Winova")
}

fn extensions_root() -> PathBuf {
    winova_data_dir().join("extensions")
}

fn state_file_path() -> PathBuf {
    winova_data_dir().join("extensions-state.json")
}

fn load_state() -> ExtStateFile {
    fs::read_to_string(state_file_path())
        .ok()
        .and_then(|s| serde_json::from_str::<ExtStateFile>(&s).ok())
        .unwrap_or_default()
}

fn save_state(state: &ExtStateFile) -> Result<(), String> {
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn parse_extension_dir(dir: &Path, state: &ExtStateFile) -> Option<ExtensionRecord> {
    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let id = v.get("id")?.as_str()?.trim().to_owned();
    if !is_safe_id(&id) {
        return None;
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_owned();
    let version = v
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.1.0")
        .to_owned();
    let category = v
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let author = v
        .get("author")
        .and_then(|a| a.get("name").and_then(Value::as_str).or_else(|| a.as_str()))
        .unwrap_or("社区作者")
        .to_owned();
    let license = v
        .get("license")
        .and_then(Value::as_str)
        .unwrap_or("MIT")
        .to_owned();
    let tags = v
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let permissions = v
        .get("permissions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let surfaces = v
        .get("surfaces")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("kind").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let preview_rel = v
        .get("preview")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("preview.png");
    let preview_data_url = read_preview_data_url(dir, preview_rel);
    let enabled = !state.disabled.iter().any(|x| x == &id);
    let dev_watch = state.dev_watch.iter().any(|x| x == &id);

    Some(ExtensionRecord {
        id,
        name,
        version,
        category,
        description,
        author,
        license,
        tags,
        permissions,
        surfaces,
        enabled,
        dev_watch,
        dir: dir.to_string_lossy().into_owned(),
        preview_data_url,
    })
}

fn read_preview_data_url(dir: &Path, rel: &str) -> Option<String> {
    if rel.contains("..") || Path::new(rel).is_absolute() {
        return None;
    }
    let path = dir.join(rel);
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > 6 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    Some(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

#[tauri::command]
pub fn list_installed_extensions() -> Vec<ExtensionRecord> {
    let root = extensions_root();
    let state = load_state();
    let mut map: BTreeMap<String, ExtensionRecord> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir()
            && let Some(rec) = parse_extension_dir(&p, &state)
        {
            map.insert(rec.id.clone(), rec);
        }
    }
    map.into_values().collect()
}

#[tauri::command]
pub fn set_extension_enabled(id: String, enabled: bool) -> Result<Vec<ExtensionRecord>, String> {
    if !is_safe_id(&id) {
        return Err("无效的扩展 ID".into());
    }
    let mut state = load_state();
    state.disabled.retain(|x| x != &id);
    if !enabled {
        state.disabled.push(id);
    }
    save_state(&state)?;
    dock_link::notify_config_changed();
    Ok(list_installed_extensions())
}

#[tauri::command]
pub fn set_extension_dev_watch(id: String, enabled: bool) -> Result<Vec<ExtensionRecord>, String> {
    if !is_safe_id(&id) {
        return Err("无效的扩展 ID".into());
    }
    let mut state = load_state();
    state.dev_watch.retain(|x| x != &id);
    if enabled {
        state.dev_watch.push(id);
    }
    save_state(&state)?;
    dock_link::notify_config_changed();
    Ok(list_installed_extensions())
}

#[tauri::command]
pub fn uninstall_extension(id: String) -> Result<Vec<ExtensionRecord>, String> {
    if !is_safe_id(&id) {
        return Err("无效的扩展 ID".into());
    }
    let dir = extensions_root().join(&id);
    if dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(|e| format!("卸载扩展目录失败：{e}"))?;
    }
    let mut state = load_state();
    state.disabled.retain(|x| x != &id);
    state.dev_watch.retain(|x| x != &id);
    save_state(&state)?;
    dock_link::notify_config_changed();
    Ok(list_installed_extensions())
}

#[tauri::command]
pub async fn import_local_extension() -> Result<Option<Vec<ExtensionRecord>>, String> {
    let picked = tauri::async_runtime::spawn_blocking(open_extension_package_dialog)
        .await
        .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || install_from_source(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())??;
    dock_link::notify_config_changed();
    Ok(Some(list_installed_extensions()))
}

#[tauri::command]
pub fn save_extension_preview(
    id: String,
    png_base64: String,
) -> Result<Vec<ExtensionRecord>, String> {
    if !is_safe_id(&id) {
        return Err("无效的扩展 ID".into());
    }
    let raw_b64 = png_base64
        .split_once(',')
        .map_or(png_base64.as_str(), |(_, b)| b);
    let bytes = base64_decode(raw_b64).ok_or_else(|| "无效的 PNG Base64 数据".to_owned())?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("导出的预览图不是有效的 PNG 文件".into());
    }
    let dir = extensions_root().join(&id);
    if !dir.is_dir() {
        return Err("扩展目录不存在".into());
    }
    fs::write(dir.join("preview.png"), &bytes).map_err(|e| format!("写入 preview.png 失败：{e}"))?;

    let manifest_path = dir.join("manifest.json");
    if let Ok(text) = fs::read_to_string(&manifest_path)
        && let Ok(mut root) = serde_json::from_str::<Map<String, Value>>(&text)
    {
        root.insert("preview".to_owned(), Value::String("preview.png".to_owned()));
        if let Ok(out) = serde_json::to_string_pretty(&Value::Object(root)) {
            let _ = fs::write(&manifest_path, format!("{out}\n"));
        }
    }
    Ok(list_installed_extensions())
}

#[tauri::command]
pub async fn pick_preview_background() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let Some(path) = open_image_dialog() else {
            return Ok(None);
        };
        let bytes = fs::read(&path).map_err(|e| format!("读取背景图失败：{e}"))?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err("背景图片不能超过 16 MB".into());
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            "image/webp"
        } else {
            return Err("仅支持 PNG / JPG / WEBP 图片".into());
        };
        Ok(Some(format!("data:{mime};base64,{}", base64_encode(&bytes))))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn install_from_source(src: &Path) -> Result<(), String> {
    if src.is_file()
        && src
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        return install_from_zip(src);
    }
    let dir = if src.is_file()
        && src
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("manifest.json"))
    {
        src.parent().ok_or("无效的 manifest.json 路径")?
    } else if src.is_dir() {
        src
    } else {
        return Err("请选择扩展的 .zip 压缩包或目录内的 manifest.json".into());
    };
    install_from_dir(dir)
}

fn install_from_dir(src_dir: &Path) -> Result<(), String> {
    let manifest_raw = fs::read_to_string(src_dir.join("manifest.json"))
        .map_err(|_| "所选目录中未找到 manifest.json".to_owned())?;
    let v: Value =
        serde_json::from_str(&manifest_raw).map_err(|e| format!("manifest.json 解析失败：{e}"))?;
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_id(s))
        .ok_or("manifest.json 缺少合法的 id 字段")?;
    let dest = extensions_root().join(id);
    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|e| format!("清理旧版本失败：{e}"))?;
    }
    copy_dir_recursive(src_dir, &dest).map_err(|e| format!("复制扩展文件失败：{e}"))?;
    Ok(())
}

fn install_from_zip(zip_path: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("打开 ZIP 失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("ZIP 格式无效：{e}"))?;
    let tmp = env::temp_dir().join(format!(
        "winova-ext-import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            let _ = fs::remove_dir_all(&tmp);
            return Err("ZIP 包含非法路径（已拦截路径穿越）".into());
        };
        let out = tmp.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut dst = fs::File::create(&out).map_err(|e| e.to_string())?;
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                io::Write::write_all(&mut dst, &buf[..n]).map_err(|e| e.to_string())?;
            }
        }
    }

    let root = if tmp.join("manifest.json").is_file() {
        tmp.clone()
    } else {
        let mut single_sub = None;
        if let Ok(rd) = fs::read_dir(&tmp) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && p.join("manifest.json").is_file() {
                    single_sub = Some(p);
                    break;
                }
            }
        }
        single_sub.ok_or_else(|| {
            let _ = fs::remove_dir_all(&tmp);
            "ZIP 内未找到 manifest.json".to_owned()
        })?
    };

    let res = install_from_dir(&root);
    let _ = fs::remove_dir_all(&tmp);
    res
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if ty.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn open_file_dialog(filter: &str, title: &str) -> Option<String> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct OpenFileNameW {
        lStructSize: u32,
        hwndOwner: isize,
        hInstance: isize,
        lpstrFilter: *const u16,
        lpstrCustomFilter: *mut u16,
        nMaxCustFilter: u32,
        nFilterIndex: u32,
        lpstrFile: *mut u16,
        nMaxFile: u32,
        lpstrFileTitle: *mut u16,
        nMaxFileTitle: u32,
        lpstrInitialDir: *const u16,
        lpstrTitle: *const u16,
        Flags: u32,
        nFileOffset: u16,
        nFileExtension: u16,
        lpstrDefExt: *const u16,
        lCustData: isize,
        lpfnHook: isize,
        lpTemplateName: *const u16,
        pvReserved: *mut core::ffi::c_void,
        dwReserved: u32,
        FlagsEx: u32,
    }
    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let title_w: Vec<u16> = title.encode_utf16().collect();
    let mut file_buf = vec![0u16; 4096];
    let mut ofn = OpenFileNameW {
        lStructSize: std::mem::size_of::<OpenFileNameW>() as u32,
        hwndOwner: 0,
        hInstance: 0,
        lpstrFilter: filter_w.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: std::ptr::null(),
        lpstrTitle: title_w.as_ptr(),
        Flags: 0x0000_1808,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: std::ptr::null(),
        lCustData: 0,
        lpfnHook: 0,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };
    let ok = unsafe { GetOpenFileNameW(&raw mut ofn) } != 0;
    if !ok {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..len]);
    (!path.trim().is_empty()).then_some(path)
}

fn open_extension_package_dialog() -> Option<String> {
    open_file_dialog(
        "Winova Extension (*.zip;manifest.json)\0*.zip;manifest.json\0All Files (*.*)\0*.*\0\0",
        "导入扩展包 (.zip) 或扩展目录下的 manifest.json\0",
    )
}

fn open_image_dialog() -> Option<String> {
    open_file_dialog(
        "Image (*.png;*.jpg;*.jpeg;*.webp)\0*.png;*.jpg;*.jpeg;*.webp\0\0",
        "选择预览图背景图片\0",
    )
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}
