//! Which rows the context menus show, shared by the menus themselves and by
//! the settings window that edits them.
//!
//! Rows are named by *key*, never by position. A menu that grows a row, or
//! reorders one, keeps every switch the user set — which is the only way a
//! preferences panel survives an update. Third-party verbs cannot have a key
//! before they are seen, so they are named by their registry verb and are
//! visible the first time they appear.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Mutex, MutexGuard},
};

/// Which menu a row belongs to. The settings window draws the two groups with
/// a heading each; the menus themselves only care about the key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    /// Right-click on a file or a selection.
    File,
    /// Right-click on empty desktop.
    Desktop,
}

/// Every row the shell builds, in menu order, with the heading it is filed
/// under.
pub const ROWS: &[(&str, &str, Group)] = &[
    ("open", "打开", Group::File),
    ("open_with", "打开方式", Group::File),
    ("print", "打印", Group::File),
    ("reveal", "打开位置", Group::File),
    ("copy", "复制", Group::File),
    ("copy_path", "复制路径", Group::File),
    ("cut", "剪切", Group::File),
    ("rename", "重命名", Group::File),
    ("create_shortcut", "创建快捷方式", Group::File),
    ("delete", "删除", Group::File),
    ("properties", "属性", Group::File),
    ("send_to", "发送到", Group::File),
    ("compress", "添加到压缩包", Group::File),
    ("item.terminal", "在终端中打开（文件夹）", Group::File),
    ("refresh", "刷新", Group::File),
    ("extensions", "第三方菜单项", Group::File),
    ("bg.paste", "粘贴", Group::Desktop),
    ("bg.new", "新建", Group::Desktop),
    ("bg.arrange", "图标排列方式", Group::Desktop),
    ("bg.show_icons", "显示或隐藏桌面图标", Group::Desktop),
    ("bg.terminal", "在终端中打开", Group::Desktop),
    ("bg.display", "显示设置", Group::Desktop),
    ("bg.refresh", "刷新", Group::Desktop),
];

/// A row the user turned off.
struct Prefs {
    hidden: BTreeSet<String>,
    /// Verbs seen so far, with their labels: what the "third-party" group of
    /// the settings window lists.
    verbs: BTreeMap<String, String>,
}

static PREFS: Mutex<Prefs> = Mutex::new(Prefs {
    hidden: BTreeSet::new(),
    verbs: BTreeMap::new(),
});

fn prefs() -> MutexGuard<'static, Prefs> {
    PREFS.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Loads the saved switches once, at startup.
pub fn seed(hidden: HashSet<String>, verbs: BTreeMap<String, String>) {
    let mut prefs = prefs();
    prefs.hidden = hidden.into_iter().collect();
    if !verbs.is_empty() {
        prefs.verbs = verbs;
    }
}

/// Whether a row of a menu may be built.
#[must_use]
pub fn visible(key: &str) -> bool {
    !prefs().hidden.contains(key)
}

/// Flips one row; returns the state it now has.
pub fn flip(key: &str) -> bool {
    let mut prefs = prefs();
    if prefs.hidden.remove(key) {
        true
    } else {
        prefs.hidden.insert(key.to_owned());
        false
    }
}

/// The switches as `desktop.json` stores them.
#[must_use]
pub fn hidden_snapshot() -> HashSet<String> {
    prefs().hidden.iter().cloned().collect()
}

/// Everything visible again.
pub fn show_all() {
    prefs().hidden.clear();
}

/// The third-party rows, in the panel's order.
#[must_use]
pub fn verb_rows() -> Vec<(String, String)> {
    prefs()
        .verbs
        .iter()
        .map(|(verb, label)| (verb.clone(), label.clone()))
        .collect()
}

/// Remembers a verb the first time a menu sees it, so the settings window can
/// offer it. Returns whether it was new.
pub fn learn(verb: &str, label: &str) -> bool {
    let mut prefs = prefs();
    if prefs.verbs.contains_key(verb) {
        return false;
    }
    prefs.verbs.insert(verb.to_owned(), label.to_owned());
    true
}

/// The verb table, for saving back into `desktop.json`.
#[must_use]
pub fn verb_snapshot() -> BTreeMap<String, String> {
    prefs().verbs.clone()
}
