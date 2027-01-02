//! Silent UI Automation (IUIAutomation) backend running on a dedicated MTA COM
//! thread. All actions use UIA Control Patterns exclusively — there is NO
//! `SendInput`, `SetCursorPos`, `keybd_event`, or `SetForegroundWindow` anywhere
//! in this module.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::{Mutex, mpsc};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use windows_core::{BSTR, BOOL};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, UIA_ExpandCollapsePatternId,
    UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    OBJID_CLIENT, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETOBJECT, WS_EX_TOOLWINDOW,
};

const MAX_RUNTIME_ID_CACHE: usize = 2000;

/* ------------------------------------------------------------ window list */

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn process_info(hwnd: HWND) -> (u32, String) {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
    }
    if pid == 0 {
        return (0, String::new());
    }
    let name = unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (pid, String::new());
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            windows_core::PWSTR(buf.as_mut_ptr()),
            &raw mut len,
        );
        let _ = CloseHandle(h);
        if res.is_ok() && len > 0 {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            full.rsplit(['\\', '/']).next().unwrap_or(&full).to_owned()
        } else {
            String::new()
        }
    };
    (pid, name)
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam points to our caller-owned Vec<isize> for the call duration.
    let list = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
    list.push(hwnd.0 as isize);
    BOOL(1)
}

/// Lists visible top-level non-tool windows without bringing anything forward.
#[must_use]
pub fn list_windows(filter: &str, include_minimized: bool) -> Value {
    let mut handles: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&raw mut handles as *mut _ as isize));
    }
    let fg = unsafe { GetForegroundWindow() }.0 as isize;
    let filter_low = filter.trim().to_lowercase();
    let mut out = Vec::new();
    for h in handles {
        let hwnd = HWND(h as *mut c_void);
        if unsafe { !IsWindowVisible(hwnd).as_bool() } {
            continue;
        }
        let minimized = unsafe { IsIconic(hwnd).as_bool() };
        if minimized && !include_minimized {
            continue;
        }
        let exstyle = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if exstyle & WS_EX_TOOLWINDOW.0 != 0 {
            continue;
        }
        let class = window_class(hwnd);
        if matches!(
            class.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            continue;
        }
        let title = window_title(hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let (pid, proc_name) = process_info(hwnd);
        if !filter_low.is_empty()
            && !title.to_lowercase().contains(&filter_low)
            && !proc_name.to_lowercase().contains(&filter_low)
        {
            continue;
        }
        let mut r = RECT::default();
        let (x, y, w, hh) = if unsafe { GetWindowRect(hwnd, &raw mut r).is_ok() } {
            (r.left, r.top, (r.right - r.left).max(0), (r.bottom - r.top).max(0))
        } else {
            (0, 0, 0, 0)
        };
        out.push(json!({
            "hwnd": h,
            "title": title,
            "process": proc_name,
            "pid": pid,
            "rect": { "x": x, "y": y, "w": w, "h": hh },
            "isForeground": h == fg,
            "isMinimized": minimized,
        }));
    }
    Value::Array(out)
}

/* --------------------------------------------------------- UIA MTA thread */

struct UiCache {
    next_id: usize,
    by_id: HashMap<String, (i64, Vec<i32>)>,
    id_by_key: HashMap<String, String>,
    order: VecDeque<String>,
}

impl Default for UiCache {
    fn default() -> Self {
        Self {
            next_id: 1,
            by_id: HashMap::new(),
            id_by_key: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl UiCache {
    fn element_id_for(&mut self, hwnd: i64, rids: &[i32], fallback_key: &str) -> String {
        let cache_key = if rids.is_empty() {
            format!("h{hwnd}:k{fallback_key}")
        } else {
            format!("h{hwnd}:r{rids:?}")
        };
        if let Some(existing) = self.id_by_key.get(&cache_key) {
            return existing.clone();
        }
        let id = format!("e{}", self.next_id);
        self.next_id += 1;
        self.by_id.insert(id.clone(), (hwnd, rids.to_vec()));
        self.id_by_key.insert(cache_key, id.clone());
        self.order.push_back(id.clone());
        while self.order.len() > MAX_RUNTIME_ID_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.by_id.remove(&old);
                self.id_by_key.retain(|_, v| v != &old);
            }
        }
        id
    }

    fn rids_for(&self, id: &str) -> Option<(i64, Vec<i32>)> {
        if let Some(hit) = self.by_id.get(id) {
            return Some(hit.clone());
        }
        // Accept legacy `el_<n>` spellings alongside the compact `e<n>` refs.
        id.strip_prefix("el_")
            .and_then(|rest| rest.parse::<usize>().ok())
            .and_then(|n| self.by_id.get(&format!("e{n}")))
            .cloned()
    }
}

type Job = Box<dyn FnOnce(&IUIAutomation, &mut UiCache) + Send>;
static UIA_TX: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

fn uia_sender() -> &'static mpsc::Sender<Job> {
    UIA_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = thread::Builder::new()
            .name("winova-mcp-uia".into())
            .spawn(move || {
                // SAFETY: initialize MTA apartment on the dedicated worker thread.
                unsafe {
                    let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                    // Ignore RPC_E_CHANGED_MODE if process initialized COM differently.
                    if !hr.is_ok() && hr.0 != 0x8001_0106u32 as i32 {
                        eprintln!("winova-mcp: CoInitializeEx failed: {hr:?}");
                    }
                }
                // SAFETY: instantiate UIA COM class in-process.
                let uia: IUIAutomation = match unsafe {
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                } {
                    Ok(u) => u,
                    Err(e) => {
                        eprintln!("winova-mcp: CoCreateInstance(CUIAutomation) failed: {e}");
                        return;
                    }
                };
                let mut cache = UiCache::default();
                while let Ok(job) = rx.recv() {
                    job(&uia, &mut cache);
                }
            });
        tx
    })
}

fn run_on_uia(
    f: impl FnOnce(&IUIAutomation, &mut UiCache) -> (Value, bool) + Send + 'static,
) -> (Value, bool) {
    let (reply_tx, reply_rx) = mpsc::channel();
    let job: Job = Box::new(move |uia, cache| {
        let out = f(uia, cache);
        let _ = reply_tx.send(out);
    });
    if uia_sender().send(job).is_err() {
        return (json!({ "error": "UIA worker thread is not available" }), true);
    }
    match reply_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(res) => res,
        Err(_) => (
            json!({ "error": "UIA operation timed out (target application may be unresponsive)" }),
            true,
        ),
    }
}

/* ----------------------------------------------------------- UIA helpers */

fn runtime_ids_of(el: &IUIAutomationElement) -> Vec<i32> {
    let psa = match unsafe { el.GetRuntimeId() } {
        Ok(p) if !p.is_null() => p,
        _ => return Vec::new(),
    };
    struct ArrayGuard(*mut SAFEARRAY);
    impl Drop for ArrayGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
    let _guard = ArrayGuard(psa);
    unsafe {
        let lo = SafeArrayGetLBound(psa, 1).unwrap_or(0);
        let hi = SafeArrayGetUBound(psa, 1).unwrap_or(-1);
        if hi < lo {
            return Vec::new();
        }
        let n = (hi - lo + 1).min(128) as usize;
        let mut data: *mut c_void = std::ptr::null_mut();
        if SafeArrayAccessData(psa, &raw mut data).is_err() || data.is_null() {
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts(data.cast::<i32>(), n).to_vec();
        let _ = SafeArrayUnaccessData(psa);
        slice
    }
}

fn role_name(control_type_id: i32) -> &'static str {
    match control_type_id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Separator",
        50016 => "Slider",
        50017 => "Spinner",
        50018 => "StatusBar",
        50019 => "Tab",
        50020 => "TabItem",
        50021 => "Text",
        50022 => "ToolBar",
        50023 => "ToolTip",
        50024 => "Tree",
        50025 => "TreeItem",
        50026 => "Custom",
        50027 => "Group",
        50028 => "Thumb",
        50029 => "DataGrid",
        50030 => "DataItem",
        50031 => "Document",
        50032 => "SplitButton",
        50033 => "Window",
        50034 => "Pane",
        50035 => "Header",
        50036 => "HeaderItem",
        50037 => "Table",
        50038 => "TitleBar",
        _ => "Control",
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn element_meta(el: &IUIAutomationElement) -> (i32, String, String, String, Value, bool) {
    let ct = unsafe { el.CurrentControlType() }.map(|c| c.0).unwrap_or(0);
    let name = truncate_chars(
        &unsafe { el.CurrentName() }.map(|b| b.to_string()).unwrap_or_default(),
        200,
    );
    let auto_id = unsafe { el.CurrentAutomationId() }.map(|b| b.to_string()).unwrap_or_default();
    let value = unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        .ok()
        .and_then(|vp| unsafe { vp.CurrentValue() }.ok())
        .map(|b| truncate_chars(&b.to_string(), 160))
        .unwrap_or_default();
    let rect = unsafe { el.CurrentBoundingRectangle() }.unwrap_or_default();
    let bounds = json!({
        "x": rect.left,
        "y": rect.top,
        "w": (rect.right - rect.left).max(0),
        "h": (rect.bottom - rect.top).max(0),
    });
    let enabled = unsafe { el.CurrentIsEnabled() }.map(|b| b.as_bool()).unwrap_or(false);
    (ct, name, auto_id, value, bounds, enabled)
}

fn element_patterns(el: &IUIAutomationElement) -> Vec<String> {
    let mut p = Vec::new();
    if unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }.is_ok() {
        p.push("Invoke".to_owned());
    }
    if unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.is_ok() {
        p.push("Value".to_owned());
    }
    if unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }.is_ok() {
        p.push("Toggle".to_owned());
    }
    if unsafe { el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) }
        .is_ok()
    {
        p.push("Select".to_owned());
    }
    if unsafe { el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) }
        .is_ok()
    {
        p.push("ExpandCollapse".to_owned());
    }
    p
}

struct NodeInfo {
    el: IUIAutomationElement,
    key: String,
    depth: usize,
    parent_key: Option<String>,
    rids: Vec<i32>,
    ct: i32,
    role: String,
    name: String,
    auto_id: String,
    value: String,
    bounds: Value,
    enabled: bool,
}

fn bfs_with_walker(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    max_depth: usize,
    scan_cap: usize,
) -> Vec<NodeInfo> {
    let mut out = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(IUIAutomationElement, usize, Option<String>)> = VecDeque::new();
    queue.push_back((root.clone(), 0, None));
    while let Some((el, depth, parent_key)) = queue.pop_front() {
        if out.len() >= scan_cap {
            break;
        }
        let rids = runtime_ids_of(&el);
        let (ct, name, auto_id, value, bounds, enabled) = element_meta(&el);
        let key = if rids.is_empty() {
            format!("{ct}:{name}:{auto_id}:{}:{}", bounds["x"], bounds["y"])
        } else {
            format!("r:{rids:?}")
        };
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        out.push(NodeInfo {
            el: el.clone(),
            key: key.clone(),
            depth,
            parent_key,
            rids,
            ct,
            role: role_name(ct).to_owned(),
            name,
            auto_id,
            value,
            bounds,
            enabled,
        });
        if depth >= max_depth {
            continue;
        }
        if let Ok(mut child) = unsafe { walker.GetFirstChildElement(&el) } {
            loop {
                if queue.len() + out.len() > scan_cap {
                    break;
                }
                queue.push_back((child.clone(), depth + 1, Some(key.clone())));
                match unsafe { walker.GetNextSiblingElement(&child) } {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }
    }
    out
}

fn node_patterns_json(info: &NodeInfo, cache: &mut UiCache, hwnd_val: i64) -> Value {
    json!({
        "id": cache.element_id_for(hwnd_val, &info.rids, &info.key),
        "depth": info.depth,
        "role": info.role,
        "name": info.name,
        "automationId": info.auto_id,
        "value": info.value,
        "bounds": info.bounds,
        "enabled": info.enabled,
        "controlType": info.ct,
        "patterns": element_patterns(&info.el),
    })
}

/// Public `winova_ui_tree` tool implementation (runs on the MTA UIA thread).
#[must_use]
pub fn ui_tree(hwnd: i64, max_depth: usize, max_nodes: usize, name_filter: Option<&str>) -> (Value, bool) {
    let filter = name_filter.map(str::to_owned);
    run_on_uia(move |uia, cache| {
        let target_hwnd = HWND(hwnd as *mut c_void);
        if unsafe { !IsWindow(Some(target_hwnd)).as_bool() } {
            return (json!({ "error": format!("hwnd {hwnd} is not a valid window") }), true);
        }
        let root: IUIAutomationElement = match unsafe { uia.ElementFromHandle(target_hwnd) } {
            Ok(r) => r,
            Err(e) => return (json!({ "error": format!("ElementFromHandle failed: {e}") }), true),
        };
        let walker: IUIAutomationTreeWalker = match unsafe { uia.ControlViewWalker() } {
            Ok(w) => w,
            Err(e) => return (json!({ "error": format!("ControlViewWalker failed: {e}") }), true),
        };
        ensure_chromium_awake(&walker, &root, target_hwnd);
        let all = bfs_with_walker(&walker, &root, max_depth.clamp(1, 8), 3000);
        let by_key: HashMap<&str, usize> =
            all.iter().enumerate().map(|(i, n)| (n.key.as_str(), i)).collect();
        let mut included_keys: HashSet<String> = HashSet::new();
        let mut selected: Vec<usize> = Vec::new();
        let node_limit = max_nodes.clamp(1, 300);

        if let Some(f) = filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let low = f.to_lowercase();
            for (idx, info) in all.iter().enumerate() {
                if selected.len() >= node_limit {
                    break;
                }
                if info.name.to_lowercase().contains(&low)
                    || info.auto_id.to_lowercase().contains(&low)
                    || info.role.to_lowercase().contains(&low)
                {
                    if included_keys.insert(info.key.clone()) {
                        selected.push(idx);
                    }
                    // Include direct parent for context (parent is visited at depth-1 so always in `all`).
                    if let Some(pk) = &info.parent_key
                        && included_keys.insert(pk.clone())
                        && let Some(&pidx) = by_key.get(pk.as_str())
                    {
                        selected.push(pidx);
                    }
                }
            }
        } else {
            for (idx, info) in all.iter().enumerate().take(node_limit) {
                if included_keys.insert(info.key.clone()) {
                    selected.push(idx);
                }
            }
        }

        let nodes: Vec<Value> = selected.iter().map(|&i| node_patterns_json(&all[i], cache, hwnd)).collect();
        (json!({ "hwnd": hwnd, "count": nodes.len(), "nodes": nodes }), false)
    })
}

/* ------------------------------------------------------- action + risk */

const SENSITIVE_WORDS: &[&str] = &[
    "删除",
    "清空",
    "发送",
    "支付",
    "确认付款",
    "卸载",
    "格式化",
    "delete",
    "remove",
    "send",
    "pay",
    "uninstall",
    "format",
];

/// High-risk target categories (banking / payment / password stores / security
/// prompts) where actions warrant explicit approval.
#[must_use]
pub fn is_high_risk_target(title: &str, process: &str) -> bool {
    let hay = format!("{} {}", title.to_lowercase(), process.to_lowercase());
    [
        "银行", "bank", "支付", "支付宝", "alipay", "密码", "password", "keepass", "credential", "uac",
    ]
    .iter()
    .any(|w| hay.contains(w))
}

/// Pure risk classifier:
/// - high-risk target window category, OR
/// - `action == "invoke"` whose target label / reason hits sensitive verbs.
#[must_use]
pub fn is_high_risk_action(
    action: &str,
    target_name: &str,
    win_title: &str,
    process: &str,
    reason: &str,
) -> bool {
    if is_high_risk_target(win_title, process) {
        return true;
    }
    if action == "invoke" {
        let hay = format!("{} {}", target_name.to_lowercase(), reason.to_lowercase());
        return SENSITIVE_WORDS.iter().any(|w| hay.contains(w));
    }
    false
}

fn find_target_by_id(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    rids: &[i32],
) -> Option<IUIAutomationElement> {
    if rids.is_empty() {
        return None;
    }
    bfs_with_walker(walker, root, 8, 4000)
        .into_iter()
        .find(|n| n.rids == rids)
        .map(|n| n.el)
}

/* -------------------------------------------------- Chromium UIA wakeup */

static WOKEN_HWNDS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

#[must_use]
pub(crate) fn is_chromium_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Chrome_WidgetWin_1" | "Chrome_WidgetWin_0" | "Chrome_RenderWidgetHostHWND"
    )
}

/// Pure predicate for on-demand Chromium accessibility activation.
#[must_use]
pub(crate) fn needs_chromium_wakeup(class_name: &str, direct_children: usize) -> bool {
    is_chromium_window_class(class_name) || direct_children <= 2
}

fn direct_child_count(walker: &IUIAutomationTreeWalker, root: &IUIAutomationElement, cap: usize) -> usize {
    let mut count = 0usize;
    unsafe {
        let Ok(mut child) = walker.GetFirstChildElement(root) else {
            return 0;
        };
        loop {
            count += 1;
            if count >= cap {
                return count;
            }
            match walker.GetNextSiblingElement(&child) {
                Ok(next) => child = next,
                Err(_) => return count,
            }
        }
    }
}

unsafe extern "system" fn enum_chrome_child_cb(
    hwnd: HWND,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: Caller passes a `&mut Vec<isize>` pointer valid for the enum.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
    if window_class(hwnd) == "Chrome_RenderWidgetHostHWND" {
        out.push(hwnd.0 as isize);
    }
    BOOL(1)
}

fn send_wm_getobject(hwnd: HWND) {
    let mut result = 0usize;
    // SAFETY: Standard UIA provider activation message; 150ms hard timeout, never raises window.
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_GETOBJECT,
            windows::Win32::Foundation::WPARAM(0),
            LPARAM(OBJID_CLIENT.0 as isize),
            SMTO_ABORTIFHUNG,
            150,
            Some(&raw mut result),
        );
    }
}

fn ensure_chromium_awake(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    target_hwnd: HWND,
) {
    let hwnd_val = target_hwnd.0 as i64;
    let cache = WOKEN_HWNDS.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(seen) = cache.lock()
        && seen.contains(&hwnd_val)
    {
        return;
    }
    let class = window_class(target_hwnd);
    let child_count = direct_child_count(walker, root, 3);
    if needs_chromium_wakeup(&class, child_count) {
        send_wm_getobject(target_hwnd);
        let mut children: Vec<isize> = Vec::new();
        // SAFETY: Callback pushes matching child HWND values into `children`.
        unsafe {
            let _ = EnumChildWindows(
                Some(target_hwnd),
                Some(enum_chrome_child_cb),
                LPARAM(&raw mut children as *mut _ as isize),
            );
        }
        for child in children {
            send_wm_getobject(HWND(child as *mut c_void));
        }
        thread::sleep(Duration::from_millis(40));
    }
    if let Ok(mut seen) = cache.lock() {
        seen.insert(hwnd_val);
    }
}

/// Precise second-pass identity match used after approval-time UI repaint.
#[must_use]
pub(crate) fn fallback_target_matches(
    cand_auto: &str,
    cand_role: &str,
    cand_name: &str,
    want_auto: &str,
    want_role: &str,
    want_name: &str,
) -> bool {
    if !want_role.trim().is_empty() && !cand_role.eq_ignore_ascii_case(want_role.trim()) {
        return false;
    }
    if !cand_name.eq_ignore_ascii_case(want_name.trim()) {
        return false;
    }
    if !want_auto.is_empty() && cand_auto != want_auto {
        return false;
    }
    true
}

fn find_target_by_identity(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    auto_id: &str,
    role: &str,
    name: &str,
) -> Option<IUIAutomationElement> {
    bfs_with_walker(walker, root, 8, 4000)
        .into_iter()
        .find(|n| fallback_target_matches(&n.auto_id, &n.role, &n.name, auto_id, role, name))
        .map(|n| n.el)
}

fn find_target_by_label(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    name: &str,
    role: &str,
) -> Option<IUIAutomationElement> {
    let all = bfs_with_walker(walker, root, 6, 2000);
    let name_low = name.trim().to_lowercase();
    let role_low = role.trim().to_lowercase();
    let role_ok = |n: &NodeInfo| role_low.is_empty() || n.role.to_lowercase() == role_low;
    if name_low.is_empty() {
        return all.into_iter().find(|n| role_ok(n)).map(|n| n.el);
    }
    if let Some(hit) = all.iter().find(|n| role_ok(n) && n.name.to_lowercase() == name_low) {
        return Some(hit.el.clone());
    }
    all.into_iter()
        .find(|n| role_ok(n) && n.name.to_lowercase().contains(&name_low))
        .map(|n| n.el)
}

pub fn ui_action(hwnd: i64, args: &Value, action: &str) -> Result<Value, String> {
    if !matches!(
        action,
        "invoke" | "set_value" | "toggle" | "select" | "expand" | "collapse"
    ) {
        return Err(format!(
            "unsupported action '{action}' (expected invoke/set_value/toggle/select/expand/collapse)"
        ));
    }
    let element_id = args.get("element_id").and_then(Value::as_str).map(str::to_owned);
    let name = args.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let role = args.get("role").and_then(Value::as_str).unwrap_or("").to_owned();
    let value_str = args.get("value").and_then(Value::as_str).unwrap_or("").to_owned();
    let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();

    // Step 1: locate target and read its accessible name for approval/risk check.
    let eid1 = element_id.clone();
    let name1 = name.clone();
    let role1 = role.clone();
    let (resolved, is_err) = run_on_uia(move |uia, cache| {
        let target_hwnd = HWND(hwnd as *mut c_void);
        if unsafe { !IsWindow(Some(target_hwnd)).as_bool() } {
            return (json!({ "error": format!("hwnd {hwnd} is not a valid window") }), true);
        }
        let Ok(root) = (unsafe { uia.ElementFromHandle(target_hwnd) }) else {
            return (json!({ "error": "ElementFromHandle failed" }), true);
        };
        let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
            return (json!({ "error": "ControlViewWalker failed" }), true);
        };
        ensure_chromium_awake(&walker, &root, target_hwnd);
        let by_id = |cache: &UiCache| {
            eid1.as_deref().and_then(|eid| {
                cache
                    .rids_for(eid)
                    .and_then(|(_h, rids)| find_target_by_id(&walker, &root, &rids))
            })
        };
        let label_name = if name1.trim().is_empty() {
            eid1.as_deref().unwrap_or("").to_owned()
        } else {
            name1.clone()
        };
        let target = by_id(cache).or_else(|| {
            if label_name.trim().is_empty() {
                None
            } else {
                find_target_by_label(&walker, &root, &label_name, &role1)
            }
        });
        match target {
            Some(el) => {
                let (ct, found_name, auto_id, _, _, _) = element_meta(&el);
                let rids = runtime_ids_of(&el);
                (json!({
                    "name": found_name,
                    "autoId": auto_id,
                    "role": role_name(ct),
                    "rids": rids,
                }), false)
            }
            None => (json!({ "error": "target element not found (check hwnd/element_id/name)" }), true),
        }
    });
    if is_err {
        return Err(resolved["error"].as_str().unwrap_or("element lookup failed").to_owned());
    }
    let target_name = resolved["name"].as_str().unwrap_or(&name).to_owned();

    let target_hwnd_raw = HWND(hwnd as *mut c_void);
    let win_title = window_title(target_hwnd_raw);
    let (_, proc_name) = process_info(target_hwnd_raw);
    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();

    if cfg.agent_bridge.approval_required
        && is_high_risk_action(action, &target_name, &win_title, &proc_name, &reason)
    {
        let detail_base = format!("窗口「{win_title}」({proc_name}) 控件「{target_name}」执行 {action}");
        let detail = if reason.is_empty() {
            detail_base
        } else {
            format!("{detail_base} — {reason}")
        };
        let reply = crate::approval::request_approval_value(
            &format!("确认 {action} · {target_name}"),
            &detail,
            Some("winova-mcp"),
            60,
        );
        if !reply["approved"].as_bool().unwrap_or(false) {
            return Ok(json!({
                "ok": false,
                "approved": false,
                "reason": reply["reason"].as_str().unwrap_or("rejected"),
                "message": "Action cancelled: user did not approve in Dynamic Island.",
            }));
        }
    }

    let initial_rids: Vec<i32> = resolved["rids"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_i64).map(|v| v as i32).collect())
        .unwrap_or_default();
    let snap_auto_id = resolved["autoId"].as_str().unwrap_or("").to_owned();
    let snap_role = resolved["role"].as_str().unwrap_or("").to_owned();
    let snap_name = resolved["name"].as_str().unwrap_or("").to_owned();

    // Step 2: execute pure UIA Control Pattern on the MTA thread. Never falls
    // back to synthetic mouse/keyboard even when a pattern is unsupported.
    let act = action.to_owned();
    let (result, is_err) = run_on_uia(move |uia, cache| {
        let target_hwnd = HWND(hwnd as *mut c_void);
        let Ok(root) = (unsafe { uia.ElementFromHandle(target_hwnd) }) else {
            return (json!({ "error": "ElementFromHandle failed" }), true);
        };
        let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
            return (json!({ "error": "ControlViewWalker failed" }), true);
        };
        // 1) Cached element ref -> 2) pre-approval RuntimeId -> 3) secondary
        // precise (automationId + role + name) fallback if page repainted.
        let target = element_id
            .as_deref()
            .and_then(|eid| cache.rids_for(eid))
            .and_then(|(_h, rids)| find_target_by_id(&walker, &root, &rids))
            .or_else(|| find_target_by_id(&walker, &root, &initial_rids))
            .or_else(|| {
                find_target_by_identity(&walker, &root, &snap_auto_id, &snap_role, &snap_name)
            })
            .or_else(|| {
                if name.trim().is_empty() {
                    None
                } else {
                    find_target_by_label(&walker, &root, &name, &role)
                }
            });
        let Some(el) = target else {
            return (json!({ "error": "target element not found" }), true);
        };
        let exec_res: Result<(), String> = unsafe {
            match act.as_str() {
                "invoke" => el
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .map_err(|_| "element does not support InvokePattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.Invoke().map_err(|e| e.to_string())),
                "set_value" => el
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .map_err(|_| "element does not support ValuePattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.SetValue(&BSTR::from(value_str.as_str())).map_err(|e| e.to_string())),
                "toggle" => el
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .map_err(|_| "element does not support TogglePattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.Toggle().map_err(|e| e.to_string())),
                "select" => el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .map_err(|_| "element does not support SelectionItemPattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.Select().map_err(|e| e.to_string())),
                "expand" => el
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .map_err(|_| "element does not support ExpandCollapsePattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.Expand().map_err(|e| e.to_string())),
                "collapse" => el
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .map_err(|_| "element does not support ExpandCollapsePattern (no synthetic mouse fallback)".to_owned())
                    .and_then(|p| p.Collapse().map_err(|e| e.to_string())),
                _ => Err(format!("unsupported action {act}")),
            }
        };
        match exec_res {
            Ok(()) => (json!({ "ok": true, "approved": true, "action": act, "elementName": target_name }), false),
            Err(e) => (json!({ "error": e }), true),
        }
    });

    if is_err {
        Err(result["error"].as_str().unwrap_or("UIA pattern failed").to_owned())
    } else {
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risk_classification_covers_words_and_high_risk_targets() {
        assert!(is_high_risk_target("招商银行 - 转账", "chrome.exe"));
        assert!(is_high_risk_target("Password Vault", "keepass.exe"));
        assert!(!is_high_risk_target("项目计划.txt - 记事本", "notepad.exe"));

        assert!(is_high_risk_action("invoke", "删除账户", "设置", "systemsettings.exe", ""));
        assert!(is_high_risk_action("invoke", "发送", "邮件", "outlook.exe", ""));
        assert!(is_high_risk_action("invoke", "格式化磁盘", "磁盘管理", "mmc.exe", ""));
        assert!(is_high_risk_action("invoke", "OK", "编辑器", "notepad.exe", "user asked to 清空列表"));
        assert!(!is_high_risk_action("set_value", "正文", "记事本", "notepad.exe", ""));
        assert!(!is_high_risk_action("expand", "删除菜单分组", "记事本", "notepad.exe", ""));
    }

    #[test]
    fn chromium_wakeup_triggers_for_classes_or_sparse_initial_tree() {
        assert!(needs_chromium_wakeup("Chrome_WidgetWin_1", 12));
        assert!(needs_chromium_wakeup("Chrome_WidgetWin_0", 0));
        assert!(needs_chromium_wakeup("Chrome_RenderWidgetHostHWND", 8));
        assert!(needs_chromium_wakeup("Notepad", 2));
        assert!(!needs_chromium_wakeup("Notepad", 5));
        assert!(is_chromium_window_class("Chrome_WidgetWin_1"));
        assert!(!is_chromium_window_class("CabinetWClass"));
    }

    #[test]
    fn secondary_fallback_matches_automation_id_role_and_name() {
        assert!(fallback_target_matches("sendBtn", "Button", "发送", "sendBtn", "Button", "发送"));
        assert!(fallback_target_matches("sendBtn", "button", "发送", "sendBtn", "Button", "发送"));
        // Name or role drift must not match blindly.
        assert!(!fallback_target_matches("sendBtn", "Button", "删除", "sendBtn", "Button", "发送"));
        assert!(!fallback_target_matches("sendBtn", "Edit", "发送", "sendBtn", "Button", "发送"));
        // AutomationId changed (dynamic Chromium tree), but name+role are exact.
        assert!(!fallback_target_matches("auto-9", "Button", "发送", "auto-3", "Button", "发送"));
        // Empty expected automation_id accepts name+role identity.
        assert!(fallback_target_matches("any", "Button", "发送", "", "Button", "发送"));
    }

    #[test]
    fn ui_tree_rejects_invalid_hwnd_cleanly() {
        let (v, is_err) = ui_tree(-987_654, 4, 20, None);
        assert!(is_err, "expected error for invalid hwnd: {v}");
    }

    #[test]
    fn uia_source_has_no_synthetic_input_or_focus_steal_calls() {
        let src = include_str!("uia.rs");
        let pat_send = concat!("SendInput", "(");
        let pat_cursor = concat!("SetCursorPos", "(");
        let pat_keybd = concat!("keybd_event", "(");
        let pat_fg = concat!("SetForegroundWindow", "(");
        assert!(!src.contains(pat_send));
        assert!(!src.contains(pat_cursor));
        assert!(!src.contains(pat_keybd));
        assert!(!src.contains(pat_fg));
    }
}
