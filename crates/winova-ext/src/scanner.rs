//! Static source scanner (`--ext-scan <dir>`, `docs/extensions.md` §10 & §13 #9).

use std::{
    collections::BTreeSet,
    fs,
    path::Path,
};

use anyhow::Result;
use serde::Serialize;

use crate::{manifest::Manifest, trust::compute_package_sha256};

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub declared_permissions: Vec<String>,
    pub outbound_urls: Vec<String>,
    pub bundled_binaries: Vec<String>,
    pub high_risk: Vec<String>,
    pub medium_risk: Vec<String>,
    pub files_scanned: usize,
}

impl ScanReport {
    pub fn passed(&self) -> bool {
        self.high_risk.is_empty()
    }

    pub fn format_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Winova 扩展静态扫描报告: {} v{}\n",
            self.id, self.version
        ));
        out.push_str(&format!("  SHA-256: {}\n", self.sha256));
        out.push_str(&format!("  已扫描源码文件: {}\n", self.files_scanned));
        out.push_str(&format!(
            "  声明权限: {}\n",
            if self.declared_permissions.is_empty() {
                "(无)".to_owned()
            } else {
                self.declared_permissions.join(", ")
            }
        ));
        if !self.outbound_urls.is_empty() {
            out.push_str(&format!("  检出外联地址: {}\n", self.outbound_urls.join(", ")));
        }
        if !self.bundled_binaries.is_empty() {
            out.push_str(&format!(
                "  包内可执行文件: {}\n",
                self.bundled_binaries.join(", ")
            ));
        }
        if !self.high_risk.is_empty() {
            out.push_str("  [高危 — 拒绝上架]\n");
            for item in &self.high_risk {
                out.push_str(&format!("    - {item}\n"));
            }
        }
        if !self.medium_risk.is_empty() {
            out.push_str("  [中危 — 公示于评分卡]\n");
            for item in &self.medium_risk {
                out.push_str(&format!("    - {item}\n"));
            }
        }
        out.push_str(&format!(
            "  扫描结论: {}\n",
            if self.passed() {
                "通过自动扫描 (L0)"
            } else {
                "未通过（存在高危项）"
            }
        ));
        out
    }
}

pub fn scan_directory(dir: &Path, shell_version: &str) -> Result<ScanReport> {
    let manifest = Manifest::load_from_dir(dir)?;
    let _ = manifest.validate(dir, shell_version)?;
    let sha256 = compute_package_sha256(dir)?;

    let mut urls = BTreeSet::new();
    let mut binaries = Vec::new();
    let mut high_risk = Vec::new();
    let mut medium_risk = Vec::new();
    let mut files_scanned = 0usize;

    let is_theme = manifest.category.eq_ignore_ascii_case("theme");

    walk_scan(
        dir,
        dir,
        &manifest,
        is_theme,
        &mut urls,
        &mut binaries,
        &mut high_risk,
        &mut medium_risk,
        &mut files_scanned,
    );

    if is_theme && !binaries.is_empty() {
        high_risk.push("主题包禁止夹带可执行文件 (.exe/.dll/.msi 等)".to_owned());
    }
    if !urls.is_empty() && !manifest.has_permission("network") {
        high_risk.push("源码中检测到 http/https 外联地址，但 manifest 未声明 network 权限".to_owned());
    }

    Ok(ScanReport {
        id: manifest.id,
        version: manifest.version,
        sha256,
        declared_permissions: manifest.permissions,
        outbound_urls: urls.into_iter().collect(),
        bundled_binaries: binaries,
        high_risk,
        medium_risk,
        files_scanned,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_scan(
    root: &Path,
    dir: &Path,
    manifest: &Manifest,
    is_theme: bool,
    urls: &mut BTreeSet<String>,
    binaries: &mut Vec<String>,
    high_risk: &mut Vec<String>,
    medium_risk: &mut Vec<String>,
    files_scanned: &mut usize,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" || name == "__pycache__" {
            continue;
        }
        if path.is_dir() {
            walk_scan(
                root,
                &path,
                manifest,
                is_theme,
                urls,
                binaries,
                high_risk,
                medium_risk,
                files_scanned,
            );
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if matches!(ext.as_str(), "exe" | "dll" | "msi" | "com" | "scr" | "vbs") {
            binaries.push(rel.clone());
            continue;
        }
        if !matches!(
            ext.as_str(),
            "py" | "js" | "mjs" | "ts" | "rs" | "go" | "cs" | "ps1" | "bat" | "cmd" | "sh" | "lua"
        ) {
            continue;
        }
        if is_theme {
            high_risk.push(format!("{rel}: 主题包内不允许包含可执行脚本"));
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        *files_scanned += 1;
        let lower = text.to_ascii_lowercase();

        for token in text.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| "\"'`(),;[]{}".contains(c));
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && !trimmed.starts_with("https://example.com")
                && !trimmed.starts_with("http://localhost")
                && !trimmed.starts_with("http://127.0.0.1")
            {
                if let Some(host) = extract_host(trimmed) {
                    urls.insert(host);
                }
            }
        }

        for (needle, msg) in [
            ("login data", "访问浏览器凭据库 (Login Data)"),
            ("winlogon", "触碰系统登录外壳注册表 (Winlogon)"),
            ("createremotethread", "疑似进程注入 API (CreateRemoteThread)"),
            ("writeprocessmemory", "疑似跨进程内存写入 (WriteProcessMemory)"),
            ("setwindowshookex", "疑似安装全局钩子 (SetWindowsHookEx)"),
        ] {
            if lower.contains(needle) {
                high_risk.push(format!("{rel}: {msg}"));
            }
        }

        // Raycast rule (`docs/extensions.md` §12): forbid downloading & executing binaries at runtime.
        if (lower.contains("urlretrieve") || lower.contains("invoke-webrequest") || lower.contains("downloadfile"))
            && (lower.contains(".exe") || lower.contains("start-process") || lower.contains("subprocess"))
        {
            high_risk.push(format!("{rel}: 疑似运行时下载并执行外部二进制（违反契约 §12）"));
        }

        for (needle, msg) in [
            ("subprocess", "调用子进程 (subprocess)"),
            ("child_process", "调用子进程 (child_process)"),
            ("command::new", "调用外部命令 (Command::new)"),
            ("shellexecute", "调用 ShellExecute"),
        ] {
            if lower.contains(needle) && !manifest.has_permission("spawn") {
                medium_risk.push(format!("{rel}: {msg}，但 manifest 未声明 spawn 权限"));
            }
        }

        if (lower.contains("eval(") || lower.contains("exec(")) && lower.contains("base64") {
            high_risk.push(format!("{rel}: 检测到 base64 + eval/exec 动态解码执行"));
        }
    }
}

fn extract_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}
