//! Extension `manifest.json` schema and validation (`docs/extensions.md` §5, §8).

use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const ABI_VERSION: u32 = 1;

/// Full v1 permission enum (`docs/extensions.md` §8).
pub const KNOWN_PERMISSIONS: &[&str] = &[
    "fs.read.user",
    "fs.write.extdir",
    "fs.read.any",
    "network",
    "spawn",
    "clipboard.read",
    "clipboard.write",
    "clipboard.watch",
    "theme.read",
    "system.info",
    "hotkey",
    "context_menu",
    "notifications.read",
    "shell.open",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub abi: u32,
    pub min_shell: String,
    pub entry: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub surfaces: Vec<SurfaceSpec>,
    #[serde(default)]
    pub hotkeys: Vec<HotkeySpec>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub resources: ResourcesSpec,
    pub author: AuthorSpec,
    pub license: String,
    #[serde(default)]
    pub description: String,
    /// Optional category (`"theme"`, `"utility"`, `"ai"`, etc.).
    /// Note: `"theme"` packages are strictly checked against executable payloads.
    #[serde(default)]
    pub category: String,
    /// Style/color/feature tags for marketplace filtering (e.g. `["液态玻璃", "深色", "冷色调"]`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Relative path to standard 1280x720 preview PNG inside extension root (e.g. `"preview.png"`).
    #[serde(default)]
    pub preview: String,
    /// Optional project/docs URL.
    #[serde(default)]
    pub homepage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub id: String,
    /// Human-readable combo such as `"Ctrl+Alt+H"` or `"Ctrl+Shift+K"`.
    pub combo: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceSpec {
    pub id: String,
    pub kind: SurfaceKind,
    #[serde(default)]
    pub size: SurfaceSize,
    #[serde(default)]
    pub interval_ms: u32,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Optional command trigger keyword for `kind: "command"`.
    #[serde(default)]
    pub command: String,
}

/// Full v1 surface kinds (`docs/extensions.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceKind {
    Widget,
    Panel,
    Command,
    Island,
    Menubar,
    Overlay,
    Service,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SurfaceSize {
    pub w: u32,
    pub h: u32,
}

impl Default for SurfaceSize {
    fn default() -> Self {
        Self { w: 158, h: 158 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourcesSpec {
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u32,
    #[serde(default = "default_cpu_percent")]
    pub cpu_percent: u32,
}

fn default_memory_mb() -> u32 {
    256
}

fn default_cpu_percent() -> u32 {
    15
}

impl Default for ResourcesSpec {
    fn default() -> Self {
        Self {
            memory_mb: default_memory_mb(),
            cpu_percent: default_cpu_percent(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorSpec {
    pub name: String,
    #[serde(default)]
    pub url: String,
}

impl Manifest {
    pub fn load_from_dir(dir: &Path) -> Result<Self> {
        let path = dir.join("manifest.json");
        let text = fs::read_to_string(&path)
            .with_context(|| format!("读取 {} 失败", path.display()))?;
        let text = text.trim_start_matches('\u{FEFF}');
        let manifest: Self = serde_json::from_str(text)
            .with_context(|| format!("解析 {} 失败", path.display()))?;
        Ok(manifest)
    }

    pub fn validate(&self, root_dir: &Path, shell_version: &str) -> Result<PathBuf> {
        if !is_valid_id(&self.id) {
            bail!(
                "无效的扩展 ID {:?}：必须使用反向域名格式（如 com.example.hello）",
                self.id
            );
        }
        if self.name.trim().is_empty() {
            bail!("manifest.name 不能为空");
        }
        if parse_semver(&self.version).is_none() {
            bail!("无效的语义化版本号 version={:?}", self.version);
        }
        if self.abi != ABI_VERSION {
            bail!(
                "不兼容的扩展 ABI 版本：{}（当前 Winova 支持 abi={}）",
                self.abi,
                ABI_VERSION
            );
        }
        let min_v = parse_semver(&self.min_shell)
            .ok_or_else(|| anyhow::anyhow!("无效的 min_shell={:?}", self.min_shell))?;
        let cur_v = parse_semver(shell_version).unwrap_or((0, 1, 9));
        if cur_v < min_v {
            bail!(
                "扩展要求 Winova >= {}（当前版本 {}）",
                self.min_shell,
                shell_version
            );
        }
        if self.surfaces.is_empty() {
            bail!("manifest.surfaces 至少需要声明一个表面");
        }
        let mut seen_surfaces = BTreeSet::new();
        for s in &self.surfaces {
            if s.id.trim().is_empty() {
                bail!("surface.id 不能为空");
            }
            if !seen_surfaces.insert(s.id.as_str()) {
                bail!("重复的 surface.id: {:?}", s.id);
            }
        }
        for perm in &self.permissions {
            if !KNOWN_PERMISSIONS.contains(&perm.as_str()) {
                bail!("未知权限 {:?}（允许值：{:?}）", perm, KNOWN_PERMISSIONS);
            }
        }
        if !self.hotkeys.is_empty() && !self.has_permission("hotkey") {
            bail!("manifest.hotkeys 已声明快捷键，但 permissions 未包含 \"hotkey\"");
        }
        let entry_path = resolve_safe_entry(root_dir, &self.entry)?;
        Ok(entry_path)
    }

    pub fn has_permission(&self, perm: &str) -> bool {
        if matches!(perm, "fs.write.extdir" | "theme.read") {
            return true;
        }
        self.permissions.iter().any(|p| p == perm)
    }

    pub fn has_surface_kind(&self, kind: SurfaceKind) -> bool {
        self.surfaces.iter().any(|s| s.kind == kind)
    }

    pub fn widget_surfaces(&self) -> impl Iterator<Item = &SurfaceSpec> {
        self.surfaces
            .iter()
            .filter(|s| s.kind == SurfaceKind::Widget)
    }

    pub fn command_surfaces(&self) -> impl Iterator<Item = &SurfaceSpec> {
        self.surfaces
            .iter()
            .filter(|s| s.kind == SurfaceKind::Command)
    }
}

pub fn is_valid_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return false;
        }
        let valid = part.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (idx > 0 && b == b'-')
        });
        if !valid || part.starts_with('-') || part.ends_with('-') {
            return false;
        }
    }
    true
}

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let core = s.trim().split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Ensures `entry` is a relative path that exists and cannot escape `root_dir`.
pub fn resolve_safe_entry(root_dir: &Path, entry: &str) -> Result<PathBuf> {
    let rel = Path::new(entry);
    if entry.trim().is_empty() || rel.is_absolute() {
        bail!("entry 必须是包内相对路径：{entry:?}");
    }
    for comp in rel.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            bail!("entry 不允许越出扩展目录：{entry:?}");
        }
    }
    let joined = root_dir.join(rel);
    if !joined.is_file() {
        bail!("找不到扩展入口文件：{}", joined.display());
    }
    let canon_root = fs::canonicalize(root_dir)
        .with_context(|| format!("无法解析扩展目录 {}", root_dir.display()))?;
    let canon_entry = fs::canonicalize(&joined)
        .with_context(|| format!("无法解析入口文件 {}", joined.display()))?;
    if !canon_entry.starts_with(&canon_root) {
        bail!("入口文件通过符号链接越出了扩展目录：{}", joined.display());
    }
    let cleaned = canon_entry
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(PathBuf::from)
        .unwrap_or(canon_entry);
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::{SurfaceKind, is_valid_id, parse_semver};

    #[test]
    fn validates_reverse_domain_ids() {
        assert!(is_valid_id("com.example.clock"));
        assert!(is_valid_id("dev.winova.hello-widget"));
        assert!(!is_valid_id("clock"));
        assert!(!is_valid_id("Com.Example.Clock"));
        assert!(!is_valid_id("com..clock"));
        assert!(!is_valid_id("com.-bad.clock"));
    }

    #[test]
    fn parses_semver_tuples() {
        assert_eq!(parse_semver("0.1.9"), Some((0, 1, 9)));
        assert_eq!(parse_semver("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_semver("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_semver("bad"), None);
    }

    #[test]
    fn deserializes_all_seven_surface_kinds() {
        for (raw, expected) in [
            ("\"widget\"", SurfaceKind::Widget),
            ("\"panel\"", SurfaceKind::Panel),
            ("\"command\"", SurfaceKind::Command),
            ("\"island\"", SurfaceKind::Island),
            ("\"menubar\"", SurfaceKind::Menubar),
            ("\"overlay\"", SurfaceKind::Overlay),
            ("\"service\"", SurfaceKind::Service),
        ] {
            let parsed: SurfaceKind = serde_json::from_str(raw).expect("parse kind");
            assert_eq!(parsed, expected);
        }
    }
}
