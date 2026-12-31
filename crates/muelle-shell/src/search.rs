//! What `Win+S` searches over in M1: applications, open windows, settings
//! pages, system actions, and arithmetic.
//!
//! There is no index and no file search here. Those need a store, a crawler
//! and an incremental update path — a different stage. Apart from
//! [`open_windows`], which is one synchronous enumeration the caller asks for
//! when it opens, everything here is a pure function over inputs the caller
//! already has, so the panel can call it on every keystroke without a worker.

use std::fmt;

use windows::core::BOOL;
use windows::Win32::{
    Foundation::{HWND, LPARAM},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::EnumWindows,
};

/// One row the panel can show.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A launchable application.
    App { id: String, name: String },
    /// An open top-level window.
    Window { handle: isize, title: String, process: String },
    /// A `ms-settings:` page or a control panel applet.
    Setting { uri: String, name: String },
    /// A system verb the shell can perform itself.
    Action { action: Action, name: String },
    /// A finished calculation.
    Calc { expression: String, value: f64 },
}

impl Item {
    /// The text the row shows as its main line.
    #[must_use]
    pub fn title(&self) -> &str {
        match self {
            Item::App { name, .. }
            | Item::Setting { name, .. }
            | Item::Action { name, .. } => name,
            Item::Window { title, .. } => title,
            Item::Calc { expression, .. } => expression,
        }
    }

    /// The group the row belongs to, in display order.
    #[must_use]
    pub fn group(&self) -> Group {
        match self {
            Item::App { .. } => Group::Apps,
            Item::Calc { .. } => Group::Calc,
            Item::Window { .. } => Group::Windows,
            Item::Setting { .. } => Group::Settings,
            Item::Action { .. } => Group::Actions,
        }
    }
}

/// Display order of the result groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// Interactive controls surfaced by a query. First so the sliders and
    /// switches the user asked for sit above every passive result row.
    Controls,
    Apps,
    /// Hits from the file index. Sits directly under applications: when
    /// someone types a name they usually mean a program, but a document with
    /// that name is the very next thing they might mean.
    Files,
    Calc,
    Windows,
    Settings,
    Actions,
    /// The rows the panel remembers from last time. Only the empty query
    /// shows them, so they never compete with a real match.
    Recent,
}

impl Group {
    /// The heading shown above the group, in Chinese like the rest of the UI.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Group::Controls => "调节",
            Group::Apps => "应用",
            Group::Files => "文件",
            Group::Calc => "计算",
            Group::Windows => "窗口",
            Group::Settings => "设置",
            Group::Actions => "操作",
            Group::Recent => "最近使用",
        }
    }
}

/// The interactive controls a search can surface directly in the panel,
/// instead of sending the user off to a settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    MasterVolume,
    AppVolume,
    Mute,
    OutputDevice,
    Brightness,
    DarkMode,
    SystemAnimation,
    WinovaGlass,
    WindowsTransparency,
    MicMute,
}

impl Control {
    /// A stable name for the control, kept separately from the row label for
    /// the same reason as [`Action::tag`]: a label may be reworded, a saved
    /// recent entry must not be.
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Control::MasterVolume => "master-volume",
            Control::AppVolume => "app-volume",
            Control::Mute => "mute",
            Control::OutputDevice => "output-device",
            Control::Brightness => "brightness",
            Control::DarkMode => "dark-mode",
            Control::SystemAnimation => "system-animation",
            Control::WinovaGlass => "winova-glass",
            Control::WindowsTransparency => "windows-transparency",
            Control::MicMute => "mic-mute",
        }
    }

    /// The inverse of [`Control::tag`]; `None` for a stale or unknown tag.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "master-volume" => Control::MasterVolume,
            "app-volume" => Control::AppVolume,
            "mute" => Control::Mute,
            "output-device" => Control::OutputDevice,
            "brightness" => Control::Brightness,
            "dark-mode" => Control::DarkMode,
            "system-animation" => Control::SystemAnimation,
            "winova-glass" => Control::WinovaGlass,
            "windows-transparency" => Control::WindowsTransparency,
            "mic-mute" => Control::MicMute,
            _ => return None,
        })
    }
}

/// One control row a query produced. `score` orders several hits from the
/// same query; the panel reads `control` to decide which widget to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlHit {
    pub control: Control,
    pub name: String,
    /// The resolved application for [`Control::AppVolume`]; empty otherwise.
    pub app: String,
    pub score: u32,
}

/// A control and the words that should find it. Volume is handled apart
/// because its row title depends on the app name stripped from the query.
struct ControlDef {
    control: Control,
    title: &'static str,
    words: &'static [&'static str],
}

const VOLUME_WORDS: &[&str] = &["音量", "yl", "volume", "声音大小", "shengyin"];

const CONTROL_DEFS: &[ControlDef] = &[
    ControlDef {
        control: Control::Mute,
        title: "静音",
        words: &["静音", "jy", "mute"],
    },
    ControlDef {
        control: Control::OutputDevice,
        title: "输出设备",
        words: &["输出设备", "扬声器", "换设备", "音频设备", "output", "scsb"],
    },
    ControlDef {
        control: Control::Brightness,
        title: "亮度",
        words: &["亮度", "ld", "brightness"],
    },
    ControlDef {
        control: Control::DarkMode,
        title: "深浅模式",
        words: &["深色", "浅色", "深浅", "深色模式", "浅色模式", "颜色模式", "dark", "light", "sm"],
    },
    ControlDef {
        control: Control::SystemAnimation,
        title: "系统动画效果",
        words: &["动画效果", "减少动画", "动画", "animation", "motion", "dhxg"],
    },
    ControlDef {
        control: Control::WinovaGlass,
        title: "Winova 毛玻璃",
        words: &["玻璃", "毛玻璃", "glass", "bl"],
    },
    ControlDef {
        control: Control::WindowsTransparency,
        title: "Windows 透明效果",
        words: &["透明效果", "透明", "transparency", "tmg"],
    },
    ControlDef {
        control: Control::MicMute,
        title: "麦克风静音",
        words: &["麦克风", "话筒", "mic", "mkf"],
    },
];

/// Control rows whose words match `query`, best match first. An empty query
/// returns nothing so the panel's default verbs stay untouched, and a query
/// with no control keyword never invents a slider.
#[must_use]
pub fn controls(query: &str, app_names: &[String]) -> Vec<ControlHit> {
    let raw = query.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let query_lower: Vec<char> = raw.to_lowercase().chars().collect();
    let raw_chars: Vec<char> = raw.chars().collect();
    // Characters covered by a matched keyword are not part of an app name.
    let mut covered = vec![false; query_lower.len()];

    let volume = control_score(
        "主音量",
        VOLUME_WORDS,
        raw,
        &query_lower,
        &mut covered,
    );
    let mut others: Vec<(Control, &'static str, u32)> = Vec::new();
    for def in CONTROL_DEFS {
        if let Some(score) =
            control_score(def.title, def.words, raw, &query_lower, &mut covered)
        {
            others.push((def.control, def.title, score));
        }
    }

    // Whatever the keywords did not cover is the app name: "微信 音量",
    // "音量 微信" and "微信音量" all leave "微信"; "wx yl" leaves "wx".
    let remainder: String = raw_chars
        .iter()
        .enumerate()
        .filter(|(i, _)| !covered.get(*i).copied().unwrap_or(true))
        .map(|(_, ch)| *ch)
        .collect::<String>()
        .trim()
        .to_owned();

    let mut hits = Vec::new();
    if let Some(score) = volume {
        if remainder.is_empty() {
            hits.push(ControlHit {
                control: Control::MasterVolume,
                name: "主音量".to_owned(),
                app: String::new(),
                score,
            });
        } else {
            let app = best_app(&remainder, app_names);
            hits.push(ControlHit {
                control: Control::AppVolume,
                name: format!("{app} 音量"),
                app,
                score,
            });
        }
    }
    for (control, title, score) in others {
        hits.push(ControlHit {
            control,
            name: title.to_owned(),
            app: String::new(),
            score,
        });
    }
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    hits
}

/// Scores one control against the query and marks the characters of every
/// matched keyword as covered. A keyword hit is the *only* reason a row shows:
/// the whole-query `rank` below is a bonus on the score, never a trigger.
fn control_score(
    title: &str,
    words: &[&str],
    query: &str,
    query_lower: &[char],
    covered: &mut [bool],
) -> Option<u32> {
    let mut best: Option<u32> = None;
    for word in words {
        let starts = find_keyword(query_lower, word);
        if starts.is_empty() {
            continue;
        }
        let width = word.chars().count();
        for start in starts {
            for k in start..(start + width).min(covered.len()) {
                covered[k] = true;
            }
        }
        let score = rank(title, words, word).unwrap_or(780);
        best = Some(best.unwrap_or(0).max(score));
    }
    match best {
        Some(score) => {
            let score = rank(title, words, query).map_or(score, |whole| score.max(whole));
            Some(score)
        }
        None => None,
    }
}

/// All positions where `word` occurs in the query. Chinese keywords match as
/// substrings so "微信音量" still finds "音量"; short Latin keywords need a
/// word boundary so "yl" does not match inside an unrelated English name.
fn find_keyword(query_lower: &[char], word: &str) -> Vec<usize> {
    let needle: Vec<char> = word.to_lowercase().chars().collect();
    let word_boundary = word.chars().all(|ch| ch.is_ascii_alphanumeric());
    let mut starts = Vec::new();
    if needle.is_empty() || needle.len() > query_lower.len() {
        return starts;
    }
    for i in 0..=query_lower.len() - needle.len() {
        if &query_lower[i..i + needle.len()] != needle.as_slice() {
            continue;
        }
        if word_boundary {
            let before = i
                .checked_sub(1)
                .and_then(|j| query_lower.get(j))
                .copied()
                .unwrap_or(' ');
            let after = query_lower
                .get(i + needle.len())
                .copied()
                .unwrap_or(' ');
            if before.is_ascii_alphanumeric() || after.is_ascii_alphanumeric() {
                continue;
            }
        }
        starts.push(i);
    }
    starts
}

/// The best `app_names` match for the stripped text, or the text itself when
/// nothing matches — the panel then shows "未播放" and boots the app on Enter.
fn best_app(remainder: &str, app_names: &[String]) -> String {
    let mut best: Option<(u32, &str)> = None;
    for name in app_names {
        let Some(value) = score(name, remainder) else {
            continue;
        };
        if best.is_none_or(|(top, _)| value > top) {
            best = Some((value, name.as_str()));
        }
    }
    best.map(|(_, name)| name.to_owned())
        .unwrap_or_else(|| remainder.to_owned())
}

/// Verbs the shell can carry out itself, without a shell folder or a helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Lock,
    Sleep,
    Hibernate,
    SignOut,
    Restart,
    Shutdown,
    Mute,
    EmptyTrash,
    TaskManager,
    ControlPanel,
    Terminal,
}

impl Action {
    /// A stable name for the action, used to keep it in the recent list.
    ///
    /// Separate from the label on purpose: the label is UI text and may be
    /// translated or reworded, a saved entry must survive both.
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Action::Lock => "lock",
            Action::Sleep => "sleep",
            Action::Hibernate => "hibernate",
            Action::SignOut => "sign-out",
            Action::Restart => "restart",
            Action::Shutdown => "shutdown",
            Action::Mute => "mute",
            Action::EmptyTrash => "empty-trash",
            Action::TaskManager => "task-manager",
            Action::ControlPanel => "control-panel",
            Action::Terminal => "terminal",
        }
    }

    /// The inverse of [`Action::tag`]. `None` for anything this build no
    /// longer knows, which is how a stale entry is dropped rather than shown.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "lock" => Action::Lock,
            "sleep" => Action::Sleep,
            "hibernate" => Action::Hibernate,
            "sign-out" => Action::SignOut,
            "restart" => Action::Restart,
            "shutdown" => Action::Shutdown,
            "mute" => Action::Mute,
            "empty-trash" => Action::EmptyTrash,
            "task-manager" => Action::TaskManager,
            "control-panel" => Action::ControlPanel,
            "terminal" => Action::Terminal,
            _ => return None,
        })
    }
}

/// Every action with the words that should find it.
const ACTIONS: &[(Action, &str, &[&str])] = &[
    (Action::Lock, "锁定", &["lock", "锁定", "锁屏", "sd"]),
    (Action::Sleep, "睡眠", &["sleep", "睡眠", "待机", "sm"]),
    (
        Action::Hibernate,
        "休眠",
        &["hibernate", "hibernar", "休眠", "xm"],
    ),
    (Action::SignOut, "注销", &["sign out", "logoff", "注销", "zx"]),
    (Action::Restart, "重启", &["restart", "reboot", "重启", "cq"]),
    (Action::Shutdown, "关机", &["shutdown", "关机", "关机", "gj"]),
    (
        Action::EmptyTrash,
        "清空回收站",
        &["empty trash", "recycle", "清空回收站", "qkhsz"],
    ),
    (
        Action::TaskManager,
        "任务管理器",
        &["task manager", "任务管理器", "rwglq"],
    ),
    (
        Action::ControlPanel,
        "控制面板",
        &["control panel", "控制面板", "kzmb"],
    ),
    (Action::Terminal, "终端", &["terminal", "cmd", "终端", "zd"]),
];

/// Settings pages and classic Windows system tools worth surfacing in `Win+S`.
///
/// Format: `(uri_or_cmd, display_name, fallback_cmd, keywords)`.
/// Classic `.exe` / `.cpl` / `.msc` tools use `cmd:<exe>[|<args>]` and work
/// reliably even on machines where `ms-settings:` protocol activation is broken
/// (`0x80040900`). Modern `ms-settings:` entries carry an optional classic
/// fallback so clicking them never silently does nothing.
const SETTINGS: &[(&str, &str, Option<&str>, &[&str])] = &[
    // --- 高级系统工具与经典控制面板（零依赖 ms-settings:，100% 可打开） ---
    (
        "cmd:SystemPropertiesAdvanced.exe",
        "高级系统设置",
        None,
        &["advanced system settings", "sysdm", "高级系统设置", "系统属性", "性能", "环境变量", "gjxtsz", "xtsx"],
    ),
    (
        "cmd:rundll32.exe|sysdm.cpl,EditEnvironmentVariables",
        "环境变量",
        None,
        &["environment variables", "env", "path", "环境变量", "系统变量", "用户变量", "hjbl"],
    ),
    (
        "cmd:SystemPropertiesPerformance.exe",
        "性能选项（视觉效果 / 虚拟内存）",
        None,
        &["performance options", "visual effects", "virtual memory", "pagefile", "性能选项", "视觉效果", "虚拟内存", "xnxx", "sjxg", "xnnc"],
    ),
    (
        "cmd:SystemPropertiesComputerName.exe",
        "计算机名与工作组",
        None,
        &["computer name", "hostname", "workgroup", "计算机名", "电脑名称", "重命名电脑", "jsjm"],
    ),
    (
        "cmd:SystemPropertiesProtection.exe",
        "系统保护与还原点",
        None,
        &["system protection", "system restore", "系统保护", "还原点", "系统还原", "xtbh", "xthy"],
    ),
    (
        "cmd:SystemPropertiesRemote.exe",
        "远程设置",
        None,
        &["remote settings", "remote desktop", "远程设置", "远程协助", "ycsz"],
    ),
    (
        "cmd:main.cpl",
        "鼠标属性（经典控制面板）",
        None,
        &["mouse properties", "mouse", "cursor", "pointer", "鼠标属性", "鼠标设置", "鼠标速度", "指针", "滚轮", "双击速度", "sbsx", "sbsz", "sb"],
    ),
    (
        "cmd:main.cpl|,1",
        "鼠标指针样式",
        None,
        &["mouse pointers", "cursor theme", "鼠标指针", "指针样式", "光标", "sbzz"],
    ),
    (
        "cmd:main.cpl|,2",
        "鼠标指针选项（移动速度 / 精确度）",
        None,
        &["pointer options", "mouse speed", "acceleration", "鼠标速度", "指针速度", "提高指针精确度", "指针选项", "sbsd", "zzxx"],
    ),
    (
        "cmd:main.cpl|keyboard",
        "键盘属性（经典）",
        None,
        &["keyboard properties", "keyboard", "repeat rate", "键盘属性", "键盘设置", "重复延迟", "jbsx", "jbsz", "jb"],
    ),
    (
        "cmd:mmsys.cpl",
        "声音属性（播放 / 录制设备）",
        None,
        &["sound control panel", "mmsys", "playback", "recording", "声音属性", "声音面板", "播放设备", "录制设备", "麦克风", "sysx", "bfsb"],
    ),
    (
        "cmd:powercfg.cpl",
        "电源选项（电源计划 / 高性能）",
        None,
        &["power options", "power plan", "powercfg", "电源选项", "电源计划", "高性能", "卓越性能", "平衡", "合盖", "dyxx", "dyjh"],
    ),
    (
        "cmd:ncpa.cpl",
        "网络连接（网络适配器 / IP / DNS）",
        None,
        &["network connections", "ncpa", "adapter", "ethernet", "ip", "dns", "网络连接", "网络适配器", "更改适配器", "网卡", "wllj", "wlspq", "wk"],
    ),
    (
        "cmd:appwiz.cpl",
        "程序和功能（卸载程序）",
        None,
        &["programs and features", "uninstall", "appwiz", "程序和功能", "卸载程序", "卸载软件", "添加删除程序", "cxhgn", "xzcx", "xzrj"],
    ),
    (
        "cmd:firewall.cpl",
        "Windows 防火墙",
        None,
        &["firewall", "defender firewall", "防火墙", "入站规则", "fhq"],
    ),
    (
        "cmd:wf.msc",
        "高级安全 Windows 防火墙",
        None,
        &["advanced firewall", "inbound", "outbound", "wf.msc", "高级防火墙", "端口规则", "gjfhq"],
    ),
    (
        "cmd:devmgmt.msc",
        "设备管理器",
        None,
        &["device manager", "devmgmt", "driver", "硬件", "驱动", "设备管理器", "sbglq", "qd"],
    ),
    (
        "cmd:diskmgmt.msc",
        "磁盘管理",
        None,
        &["disk management", "diskmgmt", "partition", "volume", "磁盘管理", "分区", "盘符", "cpgl", "fq"],
    ),
    (
        "cmd:services.msc",
        "服务（Windows 服务管理）",
        None,
        &["services", "services.msc", "daemon", "服务", "系统服务", "服务管理", "fw", "xtfw"],
    ),
    (
        "cmd:taskschd.msc",
        "任务计划程序",
        None,
        &["task scheduler", "taskschd", "cron", "计划任务", "任务计划", "定时任务", "jhrw", "rwjh"],
    ),
    (
        "cmd:gpedit.msc",
        "本地组策略编辑器",
        None,
        &["group policy", "gpedit", "组策略", "本地组策略", "zcl"],
    ),
    (
        "cmd:eventvwr.msc",
        "事件查看器",
        None,
        &["event viewer", "eventvwr", "logs", "事件查看器", "系统日志", "崩溃日志", "sjckq", "xtrz"],
    ),
    (
        "cmd:compmgmt.msc",
        "计算机管理",
        None,
        &["computer management", "compmgmt", "计算机管理", "jsjgl"],
    ),
    (
        "cmd:lusrmgr.msc",
        "本地用户和组",
        None,
        &["local users and groups", "lusrmgr", "本地用户", "用户和组", "bdyh"],
    ),
    (
        "cmd:certmgr.msc",
        "用户证书管理器",
        None,
        &["certificates", "certmgr", "ssl", "证书", "证书管理", "zsgl"],
    ),
    (
        "cmd:regedit.exe",
        "注册表编辑器",
        None,
        &["registry editor", "regedit", "注册表", "注册表编辑器", "zcb"],
    ),
    (
        "cmd:msconfig.exe",
        "系统配置（引导 / 启动）",
        None,
        &["system configuration", "msconfig", "boot", "safe mode", "系统配置", "引导", "安全模式", "xtpz"],
    ),
    (
        "cmd:msinfo32.exe",
        "系统信息",
        None,
        &["system information", "msinfo32", "bios", "hardware", "系统信息", "硬件信息", "主板", "xtxx"],
    ),
    (
        "cmd:resmon.exe",
        "资源监视器",
        None,
        &["resource monitor", "resmon", "cpu", "memory", "disk", "network", "资源监视器", "zyjsq"],
    ),
    (
        "cmd:perfmon.exe",
        "性能监视器",
        None,
        &["performance monitor", "perfmon", "性能监视器", "xnjsq"],
    ),
    (
        "cmd:dxdiag.exe",
        "DirectX 诊断工具",
        None,
        &["dxdiag", "directx", "gpu", "显卡诊断", "DirectX", "dx"],
    ),
    (
        "cmd:mstsc.exe",
        "远程桌面连接",
        None,
        &["remote desktop", "rdp", "mstsc", "远程桌面", "yczm"],
    ),
    (
        "cmd:control.exe|/name Microsoft.CredentialManager",
        "凭据管理器",
        None,
        &["credential manager", "passwords", "凭据管理器", "保存的密码", "pjglq"],
    ),
    (
        "cmd:netplwiz.exe",
        "用户账户高级管理（自动登录）",
        None,
        &["netplwiz", "user accounts", "auto login", "用户账户", "自动登录", "yhzh", "zddl"],
    ),
    (
        "cmd:inetcpl.cpl",
        "Internet 选项（代理 / 证书）",
        None,
        &["internet options", "inetcpl", "proxy", "Internet选项", "代理设置", "浏览器代理", "dlsz"],
    ),
    (
        "cmd:intl.cpl",
        "区域设置（系统区域 / Unicode）",
        None,
        &["region", "locale", "intl.cpl", "unicode", "区域设置", "非Unicode", "乱码", "qysz"],
    ),
    (
        "cmd:timedate.cpl",
        "日期和时间（经典）",
        None,
        &["date and time", "timedate", "ntp", "时区", "日期和时间", "同步时间", "rqhsj"],
    ),
    (
        "cmd:colorcpl.exe",
        "颜色管理（ICC 色彩配置）",
        None,
        &["color management", "icc", "colorcpl", "颜色管理", "色彩管理", "校色", "ysgl", "scgl"],
    ),
    (
        "cmd:optionalfeatures.exe",
        "启用或关闭 Windows 功能（WSL / Hyper-V）",
        None,
        &["windows features", "optionalfeatures", "wsl", "hyper-v", "sandbox", "Windows功能", "可选功能", "kxgn"],
    ),
    (
        "cmd:cleanmgr.exe",
        "磁盘清理",
        None,
        &["disk cleanup", "cleanmgr", "磁盘清理", "清理C盘", "cpql"],
    ),
    (
        "cmd:dfrgui.exe",
        "优化驱动器（磁盘整理 / TRIM）",
        None,
        &["defrag", "optimize drives", "trim", "磁盘整理", "碎片整理", "优化驱动器", "cpzl"],
    ),
    (
        "cmd:control.exe|printers",
        "设备和打印机",
        None,
        &["devices and printers", "printer", "打印机", "设备和打印机", "dyj"],
    ),
    (
        "cmd:charmap.exe",
        "字符映射表",
        None,
        &["character map", "charmap", "特殊符号", "字符映射表", "zfysb"],
    ),
    (
        "cmd:osk.exe",
        "屏幕键盘",
        None,
        &["on-screen keyboard", "osk", "屏幕键盘", "软键盘", "pmjb"],
    ),
    (
        "cmd:magnify.exe",
        "放大镜",
        None,
        &["magnifier", "magnify", "放大镜", "fdj"],
    ),
    (
        "cmd:rundll32.exe|shell32.dll,Control_RunDLL srchadmin.dll",
        "索引选项",
        None,
        &["indexing options", "windows search", "索引选项", "重建索引", "syxx"],
    ),
    (
        "shell:Startup",
        "用户开机启动文件夹",
        None,
        &["startup folder", "shell:startup", "启动文件夹", "开机自启目录", "qdwjj", "kjzq"],
    ),
    (
        "shell:Fonts",
        "系统字体文件夹",
        None,
        &["fonts folder", "shell:fonts", "字体", "安装字体", "zt"],
    ),
    (
        r"C:\Windows\System32\drivers\etc",
        "Hosts 文件目录",
        None,
        &["hosts", "etc", "dns hosts", "hosts目录", "hosts文件"],
    ),
    // --- Windows 11 现代设置深层子页（带经典工具兜底） ---
    (
        "ms-settings:",
        "Windows 设置",
        Some("cmd:control.exe"),
        &["settings", "windows settings", "设置", "系统设置", "sz", "xtsz"],
    ),
    (
        "ms-settings:display",
        "显示设置（分辨率 / 缩放 / HDR）",
        Some("cmd:desk.cpl"),
        &["display", "resolution", "scale", "hdr", "monitor", "显示", "显示设置", "分辨率", "缩放", "显示器", "xs", "fbl", "sf"],
    ),
    (
        "ms-settings:display-advancedgraphics",
        "图形设置（GPU 偏好）",
        Some("cmd:desk.cpl"),
        &["graphics settings", "gpu", "图形设置", "显卡偏好", "独显", "txsz"],
    ),
    (
        "ms-settings:nightlight",
        "夜间模式（护眼色温）",
        Some("cmd:desk.cpl"),
        &["night light", "blue light", "夜间模式", "护眼", "色温", "yjms"],
    ),
    (
        "ms-settings:sound",
        "声音设置",
        Some("cmd:mmsys.cpl"),
        &["sound", "audio", "volume", "声音", "音频", "音量", "sy", "yp"],
    ),
    (
        "ms-settings:apps-volume",
        "音量合成器（应用音量）",
        Some("cmd:sndvol.exe"),
        &["volume mixer", "app volume", "音量合成器", "应用音量", "ylhcq"],
    ),
    (
        "ms-settings:mousetouchpad",
        "鼠标设置",
        Some("cmd:main.cpl"),
        &["mouse settings", "mouse", "鼠标设置", "鼠标", "滚轮", "主按钮", "sbsz", "sb"],
    ),
    (
        "ms-settings:devices-touchpad",
        "触摸板设置",
        Some("cmd:main.cpl"),
        &["touchpad", "trackpad", "触摸板", "触控板", "cmb", "ckb"],
    ),
    (
        "ms-settings:typing",
        "输入与键盘设置",
        Some("cmd:main.cpl|keyboard"),
        &["typing", "keyboard", "ime", "输入", "输入法", "键盘设置", "srf", "jb"],
    ),
    (
        "ms-settings:network",
        "网络和 Internet",
        Some("cmd:ncpa.cpl"),
        &["network", "internet", "网络", "网络设置", "wl", "wlsz"],
    ),
    (
        "ms-settings:network-wifi",
        "Wi-Fi / 无线网络",
        Some("cmd:ncpa.cpl"),
        &["wifi", "wi-fi", "wlan", "无线网络", "无线", "wxwl"],
    ),
    (
        "ms-settings:network-ethernet",
        "以太网",
        Some("cmd:ncpa.cpl"),
        &["ethernet", "lan", "有线网络", "以太网", "ytw"],
    ),
    (
        "ms-settings:network-proxy",
        "代理设置",
        Some("cmd:inetcpl.cpl"),
        &["proxy", "代理", "系统代理", "代理服务器", "dl", "xtdl"],
    ),
    (
        "ms-settings:network-vpn",
        "VPN 设置",
        Some("cmd:ncpa.cpl"),
        &["vpn", "虚拟专用网"],
    ),
    (
        "ms-settings:bluetooth",
        "蓝牙和其他设备",
        Some("cmd:bthprops.cpl"),
        &["bluetooth", "devices", "蓝牙", "蓝牙设备", "外设", "ly", "lysb"],
    ),
    (
        "ms-settings:printers",
        "打印机和扫描仪",
        Some("cmd:control.exe|printers"),
        &["printers", "scanner", "打印机", "扫描仪", "dyj"],
    ),
    (
        "ms-settings:appsfeatures",
        "已安装的应用",
        Some("cmd:appwiz.cpl"),
        &["installed apps", "apps", "uninstall", "应用", "已安装的应用", "卸载", "yy", "xz"],
    ),
    (
        "ms-settings:startupapps",
        "启动应用（开机自启）",
        Some("cmd:taskmgr.exe"),
        &["startup apps", "autostart", "启动应用", "开机启动", "开机自启", "qdyy", "kjqd"],
    ),
    (
        "ms-settings:defaultapps",
        "默认应用",
        Some("cmd:control.exe|/name Microsoft.DefaultPrograms"),
        &["default apps", "file association", "默认应用", "默认程序", "文件关联", "mryy"],
    ),
    (
        "ms-settings:accounts",
        "账户设置",
        Some("cmd:netplwiz.exe"),
        &["accounts", "user", "账户", "账号", "登录", "zh"],
    ),
    (
        "ms-settings:signinoptions",
        "登录选项（PIN / 密码 / Windows Hello）",
        Some("cmd:netplwiz.exe"),
        &["sign-in options", "pin", "password", "hello", "登录选项", "改密码", "PIN码", "dlxx"],
    ),
    (
        "ms-settings:personalization",
        "个性化",
        Some("cmd:desk.cpl"),
        &["personalization", "theme", "个性化", "主题", "gxh", "zt"],
    ),
    (
        "ms-settings:colors",
        "颜色与深浅色主题",
        Some("cmd:desk.cpl"),
        &["colors", "dark mode", "light mode", "accent", "颜色", "深色模式", "浅色模式", "主题色", "ssms", "ys"],
    ),
    (
        "ms-settings:personalization-background",
        "背景与壁纸",
        Some("cmd:desk.cpl"),
        &["background", "wallpaper", "背景", "壁纸", "bz"],
    ),
    (
        "ms-settings:lockscreen",
        "锁屏界面",
        Some("cmd:desk.cpl"),
        &["lock screen", "锁屏", "锁屏界面", "spjm"],
    ),
    (
        "ms-settings:taskbar",
        "任务栏设置",
        None,
        &["taskbar", "任务栏", "rwl"],
    ),
    (
        "ms-settings:dateandtime",
        "日期和时间",
        Some("cmd:timedate.cpl"),
        &["date", "time", "timezone", "时间", "日期", "时区", "sj", "rq"],
    ),
    (
        "ms-settings:regionlanguage",
        "语言和区域",
        Some("cmd:intl.cpl"),
        &["language", "region", "语言", "语言和区域", "中文", "英文", "yyhqy"],
    ),
    (
        "ms-settings:privacy",
        "隐私和安全性",
        None,
        &["privacy", "security", "隐私", "安全", "ys"],
    ),
    (
        "ms-settings:privacy-microphone",
        "麦克风权限",
        Some("cmd:mmsys.cpl"),
        &["microphone privacy", "mic", "麦克风权限", "录音权限", "mkfqx"],
    ),
    (
        "ms-settings:privacy-webcam",
        "摄像头权限",
        None,
        &["camera privacy", "webcam", "摄像头权限", "相机权限", "sxtqx"],
    ),
    (
        "ms-settings:windowsdefender",
        "Windows 安全中心",
        Some("cmd:wf.msc"),
        &["windows security", "defender", "antivirus", "安全中心", "病毒防护", "杀毒", "aqzx"],
    ),
    (
        "ms-settings:windowsupdate",
        "Windows 更新",
        None,
        &["windows update", "update", "更新", "系统更新", "gx", "xtgx"],
    ),
    (
        "ms-settings:storagesense",
        "存储空间与感知",
        Some("cmd:cleanmgr.exe"),
        &["storage", "storage sense", "存储", "存储空间", "磁盘空间", "cc", "cckj"],
    ),
    (
        "ms-settings:powersleep",
        "电源和电池（睡眠 / 息屏）",
        Some("cmd:powercfg.cpl"),
        &["power", "sleep", "battery", "电源", "电池", "睡眠", "息屏", "dy", "dc"],
    ),
    (
        "ms-settings:notifications",
        "通知和专注助手",
        None,
        &["notifications", "focus assist", "通知", "免打扰", "专注助手", "tz"],
    ),
    (
        "ms-settings:clipboard",
        "系统剪贴板设置",
        None,
        &["clipboard settings", "剪贴板设置", "jtbsz"],
    ),
    (
        "ms-settings:multitasking",
        "多任务处理",
        None,
        &["multitasking", "snap", "多任务", "drw"],
    ),
    (
        "ms-settings:about",
        "关于本机（系统规格 / 版本）",
        Some("cmd:msinfo32.exe"),
        &["about", "system info", "specs", "关于", "关于本机", "电脑配置", "系统版本", "gy", "dnpz"],
    ),
    (
        "ms-settings:recovery",
        "恢复与重置此电脑",
        Some("cmd:SystemPropertiesProtection.exe"),
        &["recovery", "reset", "恢复", "重置电脑", "高级启动", "hf"],
    ),
    (
        "ms-settings:easeofaccess",
        "辅助功能",
        None,
        &["accessibility", "ease of access", "辅助功能", "无障碍", "fzgn"],
    ),
    (
        "ms-settings:developers",
        "开发者选项",
        None,
        &["developer", "developers", "sudo", "开发者", "开发者选项", "开发者模式", "kfz"],
    ),
    (
        "ms-settings:gaming-gamebar",
        "游戏与游戏模式",
        None,
        &["gaming", "game mode", "game bar", "游戏", "游戏模式", "yx", "yxms"],
    ),
];

/// Returns the classic `.cpl`/`.msc`/`.exe` fallback command for a `ms-settings:`
/// URI, if one is registered.
#[must_use]
pub fn setting_fallback(uri: &str) -> Option<&'static str> {
    SETTINGS
        .iter()
        .find(|(u, _, _, _)| u.eq_ignore_ascii_case(uri))
        .and_then(|(_, _, fallback, _)| *fallback)
}

/// Settings rows whose words match `query`, best match first.
#[must_use]
pub fn settings(query: &str) -> Vec<Item> {
    let mut found: Vec<(u32, Item)> = SETTINGS
        .iter()
        .filter_map(|(uri, name, _, words)| {
            rank(name, words, query).map(|score| {
                (
                    score,
                    Item::Setting {
                        uri: (*uri).to_owned(),
                        name: (*name).to_owned(),
                    },
                )
            })
        })
        .collect();
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found.into_iter().map(|(_, item)| item).collect()
}

/// Action rows whose words match `query`, best match first.
#[must_use]
pub fn actions(query: &str) -> Vec<Item> {
    let mut found: Vec<(u32, Item)> = ACTIONS
        .iter()
        .filter_map(|(action, name, words)| {
            rank(name, words, query).map(|score| (score, Item::Action {
                action: *action,
                name: (*name).to_owned(),
            }))
        })
        .collect();
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found.into_iter().map(|(_, item)| item).collect()
}

/// One open window a search row can point at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWindow {
    pub handle: isize,
    pub title: String,
    /// The executable's file name, `WeChat.exe`.
    pub process: String,
    /// That executable's full path, which is what the shell needs to hand
    /// back its icon. Empty when the process could not be opened.
    pub exe: String,
}

/// The windows a switch-to row may offer, in the order the task switcher
/// lists them (top of the z-order first).
///
/// Same filter as the dock's own tracker, so the panel never offers a window
/// the Dock does not show: visible, not a tool window, not cloaked onto
/// another virtual desktop, and not one of ours.
#[must_use]
pub fn open_windows() -> Vec<OpenWindow> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` points at the Vec `open_windows` keeps alive for the
        // whole synchronous enumeration.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }

    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: The Vec outlives the enumeration.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&raw mut all as isize));
    }
    all.into_iter()
        .filter(|&hwnd| crate::tracker::is_app_window(hwnd))
        .filter_map(|hwnd| {
            let title = crate::tracker::title(hwnd.0 as isize);
            if title.is_empty() {
                return None;
            }
            let exe = process_path(hwnd).unwrap_or_default();
            Some(OpenWindow {
                handle: hwnd.0 as isize,
                title,
                process: exe
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&exe)
                    .to_owned(),
                exe,
            })
        })
        .take(80)
        .collect()
}

/// The full path of the process owning `hwnd`, if it can be read.
fn process_path(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: A read-only query on a live window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: The handle is closed before returning; the buffer is sized for
    // the call that writes into it.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(
            process,
            Default::default(),
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &raw mut length,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(process);
        if !read || length == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        Some(path)
    }
}

/// Ranks an application name against `query`, `None` when it does not match.
///
/// Higher is better. The scale is only meaningful against itself: exact,
/// prefix, word initials, pinyin initials, substring, then a loose
/// subsequence — the order a person expects from a launcher.
#[must_use]
pub fn score(name: &str, query: &str) -> Option<u32> {
    rank(name, &[], query)
}

fn rank(name: &str, extra: &[&str], query: &str) -> Option<u32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(1);
    }
    let lower = name.to_lowercase();
    if lower == query {
        return Some(1000);
    }
    if lower.starts_with(&query) {
        // Shorter names first: "微信" beats "微信开发者工具" for "微信".
        return Some(900u32.saturating_sub(name.chars().count() as u32));
    }
    // A word inside the name starting with the query: "studio" finds
    // "Visual Studio Code".
    if lower.split([' ', '-', '_', '(', '（']).any(|word| word.starts_with(&query)) {
        return Some(820);
    }
    if let Some(at) = lower.find(&query) {
        return Some(700u32.saturating_sub(at as u32));
    }
    // Pinyin and acronym: "wx" finds 微信, "vsc" finds Visual Studio Code.
    let letters = initials(name);
    if letters == query {
        return Some(760);
    }
    if letters.starts_with(&query) {
        return Some(740);
    }
    for word in extra {
        let word = word.to_lowercase();
        if word == query || word.starts_with(&query) {
            return Some(780);
        }
    }
    // Loose subsequence, the way Spotlight forgives a skipped letter. Only
    // from three characters on: with two, every long name in the machine
    // "matches" and the list is noise.
    if query.chars().count() >= 3 && (subsequence(&lower, &query) || subsequence(&letters, &query))
    {
        return Some(500);
    }
    None
}

/// The first letters of a name: every Han character contributes its pinyin
/// initial, every Latin word its first letter. `微信` gives `wx`, `Visual
/// Studio Code` gives `vsc`.
#[must_use]
pub fn initials(name: &str) -> String {
    let mut out = String::new();
    let mut in_word = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if !in_word {
                out.push(ch.to_ascii_lowercase());
                in_word = true;
            }
        } else if let Some(letter) = han_initial(ch) {
            out.push(letter);
            in_word = false;
        } else {
            in_word = false;
        }
    }
    out
}

fn subsequence(haystack: &str, needle: &str) -> bool {
    let mut rest = haystack.chars();
    needle
        .chars()
        .all(|want| rest.any(|have| have == want))
}

/// The pinyin initial of a Han character, via its GBK code.
///
/// The GBK table sorts characters by pinyin, so the level-one block
/// (`0xB0A1`–`0xD7F9`) splits into contiguous runs per initial. Characters
/// outside that block are returned as `None` rather than guessed.
fn han_initial(ch: char) -> Option<char> {
    let mut wide = [0u16; 2];
    let wide = ch.encode_utf16(&mut wide);
    let mut narrow = [0u8; 4];
    // SAFETY: Both buffers are sized for their encodings: one UTF-16 code unit
    // produces at most two GBK bytes, and the call writes only into `narrow`.
    let written = unsafe {
        windows::Win32::Globalization::WideCharToMultiByte(
            936,
            0,
            wide,
            Some(&mut narrow),
            windows::core::PCSTR::null(),
            None,
        )
    };
    if written != 2 {
        return None;
    }
    let code = u16::from(narrow[0]) << 8 | u16::from(narrow[1]);
    // Level-one GBK: sorted by pinyin, so each initial is one interval.
    const BOUNDS: &[(char, u16, u16)] = &[
        ('a', 0xB0A1, 0xB0C4),
        ('b', 0xB0C5, 0xB2C0),
        ('c', 0xB2C1, 0xB4ED),
        ('d', 0xB4EE, 0xB6E9),
        ('e', 0xB6EA, 0xB7A1),
        ('f', 0xB7A2, 0xB8C0),
        ('g', 0xB8C1, 0xB9FD),
        ('h', 0xB9FE, 0xBBF6),
        ('j', 0xBBF7, 0xBFA5),
        ('k', 0xBFA6, 0xC0AB),
        ('l', 0xC0AC, 0xC2E7),
        ('m', 0xC2E8, 0xC4C2),
        ('n', 0xC4C3, 0xC5B5),
        ('o', 0xC5B6, 0xC5BD),
        ('p', 0xC5BE, 0xC6D9),
        ('q', 0xC6DA, 0xC8BA),
        ('r', 0xC8BB, 0xC8F5),
        ('s', 0xC8F6, 0xCBF9),
        ('t', 0xCBFA, 0xCDD9),
        ('w', 0xCDDA, 0xCEF3),
        ('x', 0xCEF4, 0xD188),
        ('y', 0xD1B9, 0xD4D0),
        ('z', 0xD4D1, 0xD7F9),
    ];
    BOUNDS
        .iter()
        .find(|(_, low, high)| (*low..=*high).contains(&code))
        .map(|(letter, _, _)| *letter)
}

/// Evaluates a whole arithmetic expression, or `None` when the text is not one.
///
/// The check is deliberately strict: every character has to be a digit, an
/// operator, a bracket, a space or a `0x`/`0b` marker, so a Chinese word is
/// never mistaken for a formula.
#[must_use]
pub fn evaluate(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let allowed = trimmed.chars().all(|ch| {
        ch.is_ascii_hexdigit()
            || matches!(ch, '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | '.' | ' ')
            || ch == 'x'
            || ch == 'X'
    });
    if !allowed || !trimmed.chars().any(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let mut parser = Parser {
        chars: trimmed.chars().collect(),
        at: 0,
    };
    let value = parser.expression()?;
    parser.skip_spaces();
    if parser.at != parser.chars.len() || !value.is_finite() {
        return None;
    }
    Some(value)
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn skip_spaces(&mut self) {
        while self.chars.get(self.at) == Some(&' ') {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_spaces();
        self.chars.get(self.at).copied()
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.at += 1;
                    value += self.term()?;
                }
                Some('-') => {
                    self.at += 1;
                    value -= self.term()?;
                }
                _ => return Some(value),
            }
        }
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.at += 1;
                    value *= self.power()?;
                }
                Some('/') => {
                    self.at += 1;
                    let divisor = self.power()?;
                    if divisor == 0.0 {
                        return None;
                    }
                    value /= divisor;
                }
                Some('%') => {
                    self.at += 1;
                    let divisor = self.power()?;
                    if divisor == 0.0 {
                        return None;
                    }
                    value %= divisor;
                }
                _ => return Some(value),
            }
        }
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek() == Some('^') {
            self.at += 1;
            let exponent = self.power()?;
            return Some(base.powf(exponent));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some('-') => {
                self.at += 1;
                Some(-self.unary()?)
            }
            Some('+') => {
                self.at += 1;
                self.unary()
            }
            _ => self.atom(),
        }
    }

    fn atom(&mut self) -> Option<f64> {
        match self.peek()? {
            '(' => {
                self.at += 1;
                let value = self.expression()?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.at += 1;
                Some(value)
            }
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Option<f64> {
        self.skip_spaces();
        let start = self.at;
        // Hex and binary are read through the `u128` parser rather than f64 so
        // a long literal does not lose precision on the way in.
        if self.chars.get(self.at) == Some(&'0')
            && matches!(self.chars.get(self.at + 1), Some('x' | 'X' | 'b' | 'B'))
        {
            let binary = matches!(self.chars.get(self.at + 1), Some('b' | 'B'));
            self.at += 2;
            let digits = self.at;
            while let Some(ch) = self.chars.get(self.at).copied() {
                let ok = if binary {
                    ch == '0' || ch == '1'
                } else {
                    ch.is_ascii_hexdigit()
                };
                if !ok {
                    break;
                }
                self.at += 1;
            }
            if self.at == digits {
                return None;
            }
            let text: String = self.chars[digits..self.at].iter().collect();
            return u128::from_str_radix(&text, if binary { 2 } else { 16 })
                .ok()
                .map(|value| value as f64);
        }
        while let Some(ch) = self.chars.get(self.at).copied() {
            if ch.is_ascii_digit() || ch == '.' {
                self.at += 1;
            } else {
                break;
            }
        }
        if self.at == start {
            return None;
        }
        let text: String = self.chars[start..self.at].iter().collect();
        text.parse().ok()
    }
}

/// Smart calculation / conversion answer shown in the `Win+S` calc hero card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartCalc {
    /// Expression shown on the left / top.
    pub expression: String,
    /// Large formatted result shown on the hero card.
    pub display: String,
    /// Value copied to clipboard on Enter.
    pub copy_value: String,
    /// Secondary hint (e.g. `"单位换算"` / `"十六进制"` / `"RGB 颜色"`).
    pub subtitle: String,
}

/// Evaluates arithmetic, hex/binary base conversions, common unit conversions
/// (length / weight / temperature / data / px↔rem), or `#RRGGBB` hex colors.
#[must_use]
pub fn evaluate_smart(text: &str) -> Option<SmartCalc> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return None;
    }
    // 1. Hex color `#RRGGBB`
    if let Some(hex) = trimmed.strip_prefix('#')
        && hex.len() == 6
        && hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let rgb = format!("rgb({r}, {g}, {b})");
        return Some(SmartCalc {
            expression: trimmed.to_ascii_uppercase(),
            display: rgb.clone(),
            copy_value: rgb,
            subtitle: "颜色换算 · 回车复制 RGB".to_owned(),
        });
    }
    // 2. Explicit base conversion: `<expr> to hex` / `<expr> to bin` / `<expr> to dec`
    let lower = trimmed.to_ascii_lowercase();
    for (sep, target) in [
        (" to hex", "hex"),
        (" to 16", "hex"),
        (" 转16进制", "hex"),
        (" to bin", "bin"),
        (" to 2", "bin"),
        (" 转二进制", "bin"),
        (" to dec", "dec"),
        (" to 10", "dec"),
    ] {
        if let Some(lhs) = lower.strip_suffix(sep)
            && let Some(val) = evaluate(lhs)
            && val.is_finite()
            && val >= 0.0
            && val <= (u64::MAX as f64)
        {
            let int = val.round() as u64;
            let (display, subtitle) = match target {
                "hex" => (format!("0x{int:X}"), "十六进制 · 回车复制".to_owned()),
                "bin" => (format!("0b{int:b}"), "二进制 · 回车复制".to_owned()),
                _ => (format!("{int}"), "十进制 · 回车复制".to_owned()),
            };
            return Some(SmartCalc {
                expression: trimmed.to_owned(),
                copy_value: display.clone(),
                display,
                subtitle,
            });
        }
    }
    // 3. Unit conversions: `<num><unit> to <unit>` or `<num><unit> <unit>`
    if let Some(conv) = eval_unit_conversion(trimmed) {
        return Some(conv);
    }
    // 4. Plain arithmetic (including `0x..`, `0b..`, `^`)
    let val = evaluate(trimmed)?;
    let formatted = format_value(val);
    let subtitle = if lower.starts_with("0x") || lower.starts_with("0b") {
        let int = val.round() as u64;
        format!("0x{int:X} · 0b{int:b} · 回车复制")
    } else {
        "计算结果 · 回车复制".to_owned()
    };
    Some(SmartCalc {
        expression: trimmed.to_owned(),
        copy_value: formatted.clone(),
        display: formatted,
        subtitle,
    })
}

fn eval_unit_conversion(trimmed: &str) -> Option<SmartCalc> {
    // Split `<lhs> to <rhs>` / `<lhs> in <rhs>` / `<lhs> 转 <rhs>` / `<lhs> = <rhs>`
    let (lhs_raw, rhs_raw) = trimmed
        .split_once(" to ")
        .or_else(|| trimmed.split_once(" TO "))
        .or_else(|| trimmed.split_once(" in "))
        .or_else(|| trimmed.split_once(" 转 "))
        .or_else(|| trimmed.split_once("转"))?;
    let lhs = lhs_raw.trim();
    let rhs = rhs_raw.trim();
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }
    // Split numeric prefix + unit suffix on `lhs`
    let num_end = lhs
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_digit() && !matches!(ch, '.' | '-' | '+'))
        .map(|(i, _)| i)?;
    if num_end == 0 {
        return None;
    }
    let val: f64 = lhs[..num_end].trim().parse().ok()?;
    let from = lhs[num_end..].trim().to_ascii_lowercase();
    let to = rhs.to_ascii_lowercase();
    let (out, unit_label) = convert_units(val, &from, &to)?;
    let formatted = format_value(out);
    Some(SmartCalc {
        expression: trimmed.to_owned(),
        display: format!("{formatted} {unit_label}"),
        copy_value: formatted,
        subtitle: "单位换算 · 回车复制数值".to_owned(),
    })
}

fn convert_units(val: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    // Length -> meters
    let len = |u: &str| -> Option<(f64, &'static str)> {
        Some(match u {
            "mm" | "毫米" => (0.001, "mm"),
            "cm" | "厘米" => (0.01, "cm"),
            "m" | "米" => (1.0, "m"),
            "km" | "公里" | "千米" => (1000.0, "km"),
            "in" | "inch" | "英寸" => (0.0254, "in"),
            "ft" | "foot" | "英尺" => (0.3048, "ft"),
            "mi" | "mile" | "英里" => (1609.344, "mi"),
            _ => return None,
        })
    };
    if let (Some((f, _)), Some((t, label))) = (len(from), len(to)) {
        return Some((val * f / t, label));
    }
    // Weight -> grams
    let mass = |u: &str| -> Option<(f64, &'static str)> {
        Some(match u {
            "g" | "克" => (1.0, "g"),
            "kg" | "公斤" | "千克" => (1000.0, "kg"),
            "jin" | "斤" => (500.0, "斤"),
            "lb" | "lbs" | "磅" => (453.59237, "lb"),
            "oz" | "盎司" => (28.349523, "oz"),
            _ => return None,
        })
    };
    if let (Some((f, _)), Some((t, label))) = (mass(from), mass(to)) {
        return Some((val * f / t, label));
    }
    // Data size -> bytes (binary 1024)
    let data = |u: &str| -> Option<(f64, &'static str)> {
        Some(match u {
            "b" | "byte" | "bytes" => (1.0, "B"),
            "kb" | "kib" => (1024.0, "KB"),
            "mb" | "mib" => (1024.0 * 1024.0, "MB"),
            "gb" | "gib" => (1024.0 * 1024.0 * 1024.0, "GB"),
            "tb" | "tib" => (1024.0 * 1024.0 * 1024.0 * 1024.0, "TB"),
            _ => return None,
        })
    };
    if let (Some((f, _)), Some((t, label))) = (data(from), data(to)) {
        return Some((val * f / t, label));
    }
    // CSS px <-> rem (16px root)
    match (from, to) {
        ("px", "rem") => return Some((val / 16.0, "rem")),
        ("rem", "px") => return Some((val * 16.0, "px")),
        _ => {}
    }
    // Temperature
    let to_c = match from {
        "c" | "°c" | "摄氏度" => val,
        "f" | "°f" | "华氏度" => (val - 32.0) * 5.0 / 9.0,
        "k" | "开尔文" => val - 273.15,
        _ => return None,
    };
    match to {
        "c" | "°c" | "摄氏度" => Some((to_c, "°C")),
        "f" | "°f" | "华氏度" => Some((to_c * 9.0 / 5.0 + 32.0, "°F")),
        "k" | "开尔文" => Some((to_c + 273.15, "K")),
        _ => None,
    }
}

/// Resolves a direct filesystem path or `%ENV%` / `~` / `shell:` shortcut typed
/// into `Win+S` so the user can jump straight to any deep directory or file.
#[must_use]
pub fn resolve_direct_path(query: &str) -> Option<String> {
    let trimmed = query.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.to_ascii_lowercase().starts_with("shell:") {
        return Some(trimmed.to_owned());
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = std::env::var("USERPROFILE").ok()?;
        format!("{home}\\{}", rest.replace('/', "\\"))
    } else if trimmed == "~" {
        std::env::var("USERPROFILE").ok()?
    } else if trimmed.contains('%') {
        expand_env_vars(trimmed)
    } else {
        trimmed.to_owned()
    };
    let bytes = expanded.as_bytes();
    let looks_like_drive = bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/');
    if !looks_like_drive {
        return None;
    }
    let normalized = expanded.replace('/', "\\");
    if std::path::Path::new(&normalized).exists() {
        Some(normalized)
    } else {
        None
    }
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let key = &after[..end];
            if !key.is_empty()
                && let Ok(val) = std::env::var(key)
            {
                out.push_str(&val);
            } else {
                out.push('%');
                out.push_str(key);
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Searches current process environment variables when the user prefixes with
/// `env ` (e.g. `env path`, `env cargo`) or types an exact variable name.
#[must_use]
pub fn env_vars(query: &str, limit: usize) -> Vec<(String, String)> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Vec::new();
    }
    let (explicit, needle) = if let Some(rest) = trimmed
        .strip_prefix("env ")
        .or_else(|| trimmed.strip_prefix("ENV "))
    {
        (true, rest.trim().to_ascii_lowercase())
    } else if trimmed.eq_ignore_ascii_case("env") {
        (true, String::new())
    } else {
        (false, trimmed.to_ascii_lowercase())
    };
    let mut hits: Vec<(u32, String, String)> = std::env::vars()
        .filter_map(|(k, v)| {
            let kl = k.to_ascii_lowercase();
            let score = if explicit {
                if needle.is_empty() {
                    100
                } else if kl == needle {
                    1000
                } else if kl.starts_with(&needle) {
                    800
                } else if kl.contains(&needle) {
                    500
                } else {
                    return None;
                }
            } else if needle.len() >= 3 && kl == needle {
                900
            } else {
                return None;
            };
            Some((score, k, v))
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    hits.truncate(limit);
    hits.into_iter().map(|(_, k, v)| (k, v)).collect()
}

/// Formats a calculated value the way a calculator would: no trailing zeros,
/// thousands separators for the integer part.
#[must_use]
pub fn format_value(value: f64) -> String {
    let rounded = if value.abs() >= 1e15 {
        format!("{value:e}")
    } else if (value - value.round()).abs() < 1e-9 {
        format!("{:.0}", value)
    } else {
        let text = format!("{value:.10}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let (sign, digits) = match rounded.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", rounded.as_str()),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (index, ch) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    }
}

impl fmt::Display for Item {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.title())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_tags_survive_a_round_trip() {
        // The recent list stores a tag, not a label: a reworded label must not
        // silently drop the entry.
        let all = [
            Action::Lock,
            Action::Sleep,
            Action::Hibernate,
            Action::SignOut,
            Action::Restart,
            Action::Shutdown,
            Action::Mute,
            Action::EmptyTrash,
            Action::TaskManager,
            Action::ControlPanel,
            Action::Terminal,
        ];
        for action in all {
            assert_eq!(Action::from_tag(action.tag()), Some(action));
        }
        assert_eq!(Action::from_tag("no-such-verb"), None);
        assert_eq!(Action::from_tag(""), None);
    }

    #[test]
    fn han_initials_come_from_the_gbk_order() {
        assert_eq!(initials("微信"), "wx");
        assert_eq!(initials("计算器"), "jsq");
        assert_eq!(initials("设置"), "sz");
    }

    #[test]
    fn latin_initials_take_one_letter_per_word() {
        assert_eq!(initials("Visual Studio Code"), "vsc");
        assert_eq!(initials("Windows Terminal"), "wt");
        assert_eq!(initials("微信 WeChat"), "wxw");
    }

    #[test]
    fn pinyin_finds_the_app() {
        assert!(score("微信", "wx").is_some_and(|score| score > 700));
        assert!(score("计算器", "jsq").is_some());
        assert!(score("Visual Studio Code", "vsc").is_some());
    }

    #[test]
    fn super_search_finds_advanced_system_and_mouse_settings() {
        let adv = settings("高级系统设置");
        assert!(
            adv.iter().any(|i| matches!(i, Item::Setting { uri, .. } if uri == "cmd:SystemPropertiesAdvanced.exe")),
            "expected SystemPropertiesAdvanced.exe, got {adv:?}"
        );
        let mouse = settings("鼠标设置");
        assert!(
            mouse.iter().any(|i| matches!(i, Item::Setting { uri, .. } if uri.contains("main.cpl") || uri.contains("mouse"))),
            "expected mouse settings, got {mouse:?}"
        );
        let env_set = settings("环境变量");
        assert!(
            env_set.iter().any(|i| matches!(i, Item::Setting { uri, .. } if uri.contains("EditEnvironmentVariables"))),
            "expected EditEnvironmentVariables, got {env_set:?}"
        );
        assert_eq!(setting_fallback("ms-settings:mousetouchpad"), Some("cmd:main.cpl"));
    }

    #[test]
    fn smart_calc_handles_hex_units_and_colors() {
        assert_eq!(evaluate("0xff"), Some(255.0));
        let hex = evaluate_smart("255 to hex").expect("hex");
        assert_eq!(hex.display, "0xFF");
        let gb = evaluate_smart("2048mb to gb").expect("mb->gb");
        assert_eq!(gb.display, "2 GB");
        let temp = evaluate_smart("100c to f").expect("c->f");
        assert_eq!(temp.display, "212 °F");
        let color = evaluate_smart("#007AFF").expect("color");
        assert_eq!(color.display, "rgb(0, 122, 255)");
    }

    #[test]
    fn direct_path_and_env_lookup_work() {
        assert!(resolve_direct_path(r"C:\Windows").is_some());
        assert!(resolve_direct_path("%WINDIR%").is_some());
        assert!(!env_vars("env path", 5).is_empty());
    }

    #[test]
    fn exact_beats_prefix_beats_substring() {
        let exact = score("设置", "设置").unwrap_or(0);
        let prefix = score("设置中心", "设置").unwrap_or(0);
        let inside = score("系统设置", "设置").unwrap_or(0);
        assert!(exact > prefix, "{exact} > {prefix}");
        assert!(prefix > inside, "{prefix} > {inside}");
    }

    #[test]
    fn two_letters_only_match_on_a_real_boundary() {
        // "Microsoft Windows Desktop Runtime" contains a w and an x; before
        // the length guard, a two-letter query matched half the machine.
        assert!(score("Microsoft Windows Desktop Runtime", "wx").is_none());
        assert!(score("微信输入法", "wx").is_some());
        assert!(score("Windows Powershell", "wps").is_some());
    }

    #[test]
    fn unrelated_names_do_not_match() {
        assert!(score("微信", "qq").is_none());
        assert!(score("Notepad", "zzzz").is_none());
    }

    #[test]
    fn arithmetic_covers_the_usual_forms() {
        assert_eq!(evaluate("12*8+3"), Some(99.0));
        assert_eq!(evaluate("2^10"), Some(1024.0));
        assert_eq!(evaluate("(1+2)*3"), Some(9.0));
        assert_eq!(evaluate("0x63"), Some(99.0));
        assert_eq!(evaluate("0b1010"), Some(10.0));
        assert_eq!(evaluate("-5+2"), Some(-3.0));
        assert_eq!(evaluate("1/0"), None);
        assert_eq!(evaluate("1/"), None);
        assert_eq!(evaluate("(1+2"), None);
    }

    #[test]
    fn words_are_not_formulas() {
        assert_eq!(evaluate("微信"), None);
        assert_eq!(evaluate("hello"), None);
        assert_eq!(evaluate(""), None);
    }

    #[test]
    fn values_print_like_a_calculator() {
        assert_eq!(format_value(99.0), "99");
        assert_eq!(format_value(1234567.0), "1,234,567");
        assert_eq!(format_value(0.5), "0.5");
        assert_eq!(format_value(-3.25), "-3.25");
    }

    #[test]
    fn settings_and_actions_are_searchable() {
        assert!(!settings("设置").is_empty());
        assert!(!actions("关机").is_empty());
        assert!(!actions("gj").is_empty());
    }

    #[test]
    fn hibernate_is_not_confused_with_sleep() {
        // 睡眠 and 休眠 are different states: S3 keeps RAM powered, S4 writes it
        // to disk. Each query has to reach its own row, and the tag has to
        // survive the recent list.
        let found = |query: &str| -> Vec<Action> {
            actions(query)
                .into_iter()
                .filter_map(|item| match item {
                    Item::Action { action, .. } => Some(action),
                    _ => None,
                })
                .collect()
        };
        assert!(found("休眠").contains(&Action::Hibernate));
        assert!(found("hibernate").contains(&Action::Hibernate));
        assert!(found("睡眠").contains(&Action::Sleep));
        assert_eq!(Action::from_tag("hibernate"), Some(Action::Hibernate));
    }

    fn sample_apps() -> Vec<String> {
        ["微信", "Google Chrome", "Steam"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn control_kinds(query: &str) -> Vec<Control> {
        controls(query, &sample_apps())
            .iter()
            .map(|hit| hit.control)
            .collect()
    }

    #[test]
    fn volume_keyword_strips_the_app_name() {
        for query in ["微信 音量", "音量 微信", "微信音量"] {
            let hits = controls(query, &sample_apps());
            let hit = hits
                .iter()
                .find(|hit| hit.control == Control::AppVolume)
                .unwrap_or_else(|| panic!("{query} 未命中 AppVolume: {hits:?}"));
            assert_eq!(hit.app, "微信", "{query}");
            assert_eq!(hit.name, "微信 音量", "{query}");
            assert!(
                hits.iter().all(|hit| hit.control != Control::MasterVolume),
                "{query} 不应再出主音量"
            );
        }
    }

    #[test]
    fn pinyin_volume_strips_and_scores() {
        let hits = controls("wx yl", &sample_apps());
        let hit = hits
            .iter()
            .find(|hit| hit.control == Control::AppVolume)
            .expect("wx yl 应命中 AppVolume");
        assert_eq!(hit.app, "微信");
        assert!(hit.score > 0, "拼音命中也要有分");
    }

    #[test]
    fn volume_alone_is_the_master_slider() {
        let hits = controls("音量", &sample_apps());
        assert_eq!(control_kinds("音量"), vec![Control::MasterVolume]);
        assert_eq!(hits[0].name, "主音量");
        assert_eq!(hits[0].app, "");
    }

    #[test]
    fn each_keyword_finds_its_control() {
        let cases: &[(&str, Control)] = &[
            ("静音", Control::Mute),
            ("亮度", Control::Brightness),
            ("深色", Control::DarkMode),
            ("减少动画", Control::SystemAnimation),
            ("毛玻璃", Control::WinovaGlass),
            ("透明效果", Control::WindowsTransparency),
            ("麦克风", Control::MicMute),
            ("输出设备", Control::OutputDevice),
        ];
        for (query, expected) in cases {
            let kinds = control_kinds(query);
            assert!(
                kinds.contains(expected),
                "{query} 应命中 {expected:?}，实际 {kinds:?}"
            );
        }
    }

    #[test]
    fn no_keyword_means_no_control() {
        assert!(controls("微信", &sample_apps()).is_empty(), "微信 不应出控件");
        assert!(controls("qq", &sample_apps()).is_empty(), "qq 不应出控件");
        assert!(
            controls("", &sample_apps()).is_empty(),
            "空查询不应污染默认列表"
        );
    }

    #[test]
    fn one_query_can_hit_several_controls_in_score_order() {
        let hits = controls("音量 静音", &sample_apps());
        let kinds: Vec<Control> = hits.iter().map(|hit| hit.control).collect();
        assert!(kinds.contains(&Control::MasterVolume));
        assert!(kinds.contains(&Control::Mute));
        assert!(
            hits.windows(2).all(|pair| pair[0].score >= pair[1].score),
            "控件行应按 score 降序: {hits:?}"
        );
    }

    #[test]
    fn unknown_app_volume_keeps_the_raw_text() {
        let hits = controls("foobar 音量", &sample_apps());
        let hit = hits
            .iter()
            .find(|hit| hit.control == Control::AppVolume)
            .expect("应仍出 AppVolume");
        assert_eq!(hit.app, "foobar");
        assert_eq!(hit.name, "foobar 音量");
    }

    #[test]
    fn control_tags_survive_a_round_trip() {
        let all = [
            Control::MasterVolume,
            Control::AppVolume,
            Control::Mute,
            Control::OutputDevice,
            Control::Brightness,
            Control::DarkMode,
            Control::SystemAnimation,
            Control::WinovaGlass,
            Control::WindowsTransparency,
            Control::MicMute,
        ];
        for control in all {
            assert_eq!(Control::from_tag(control.tag()), Some(control));
        }
        assert_eq!(Control::from_tag("no-such-control"), None);
        assert_eq!(Control::from_tag(""), None);
    }

    #[test]
    fn the_old_mute_action_still_restores_from_its_tag() {
        assert_eq!(Action::Mute.tag(), "mute");
        assert_eq!(Action::from_tag("mute"), Some(Action::Mute));
        // It is no longer a normal Action row, but the tag stays valid so a
        // saved recent entry does not go dead.
        for query in ["静音", "mute"] {
            assert!(
                actions(query)
                    .iter()
                    .all(|item| !matches!(item, Item::Action { action: Action::Mute, .. })),
                "{query} 不应再出 Action::Mute"
            );
        }
    }
}
