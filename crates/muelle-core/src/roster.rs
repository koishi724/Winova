//! Which apps appear in the dock and in what order:
//! 1. pinned apps;
//! 2. unpinned open apps, in opening order;
//! 3. recently closed unpinned apps, as in macOS.

pub const MAX_RECENT: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockApp {
    pub id: String,
    pub running: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roster {
    pinned: Vec<String>,
    extra: Vec<String>,
    running: Vec<String>,
    recent: Vec<String>,
}

impl Roster {
    #[must_use]
    pub fn new(pinned: Vec<String>, recent: Vec<String>) -> Self {
        let mut roster = Self {
            pinned,
            ..Self::default()
        };
        for id in recent.into_iter().rev() {
            roster.remember(id);
        }
        roster
    }

    /// Updates open apps and returns `true` if the dock's displayed items change.
    pub fn sync<'a>(&mut self, running: impl IntoIterator<Item = &'a str>) -> bool {
        let before = (self.apps(), self.recent.clone());

        let mut now: Vec<String> = Vec::new();
        for id in running {
            if !now.iter().any(|seen| seen == id) {
                now.push(id.to_owned());
            }
        }
        let closed: Vec<String> = self
            .extra
            .iter()
            .filter(|id| !now.contains(id))
            .cloned()
            .collect();
        self.extra.retain(|id| now.contains(id));
        for id in &now {
            if !self.pinned.contains(id) && !self.extra.contains(id) {
                self.extra.push(id.clone());
            }
        }
        // Reopened apps are no longer recent; closed apps become recent.
        self.recent.retain(|id| !now.contains(id));
        for id in closed {
            self.remember(id);
        }
        self.running = now;

        (self.apps(), self.recent.clone()) != before
    }

    #[must_use]
    pub fn is_running(&self, id: &str) -> bool {
        self.running.iter().any(|running| running == id)
    }

    #[must_use]
    pub fn is_pinned(&self, id: &str) -> bool {
        self.pinned.iter().any(|pinned| pinned == id)
    }

    /// Pins an app at the end of the pinned list. If it was open and unpinned,
    /// it keeps its screen position as it moves from the open list to the pinned list.
    pub fn pin(&mut self, id: &str) {
        if self.is_pinned(id) {
            return;
        }
        self.extra.retain(|extra| extra != id);
        self.recent.retain(|recent| recent != id);
        self.pinned.push(id.to_owned());
    }

    /// Pins `id` (or moves it, if already pinned) right before `before`, or at
    /// the end of the pinned list when `before` is `None` or not pinned.
    pub fn pin_before(&mut self, id: &str, before: Option<&str>) {
        if before == Some(id) {
            return;
        }
        self.pinned.retain(|pinned| pinned != id);
        self.extra.retain(|extra| extra != id);
        self.recent.retain(|recent| recent != id);
        let at = before
            .and_then(|before| self.pinned.iter().position(|pinned| pinned == before))
            .unwrap_or(self.pinned.len());
        self.pinned.insert(at, id.to_owned());
    }

    /// Unpins an app. If it is open, it remains in the dock as the first unpinned
    /// app until it closes.
    pub fn unpin(&mut self, id: &str) {
        if !self.is_pinned(id) {
            return;
        }
        self.pinned.retain(|pinned| pinned != id);
        if self.is_running(id) {
            self.extra.insert(0, id.to_owned());
        }
    }

    #[must_use]
    pub fn pinned(&self) -> &[String] {
        &self.pinned
    }

    /// Recent apps in display order, newest first.
    #[must_use]
    pub fn recent(&self) -> &[String] {
        &self.recent
    }

    /// Removes recent entries matching `should_drop` (e.g., installers whose
    /// resolved display name or missing binary only becomes known at runtime).
    /// Returns `true` if any entry was removed.
    pub fn prune_recent(&mut self, mut should_drop: impl FnMut(&str) -> bool) -> bool {
        let before = self.recent.len();
        self.recent.retain(|id| !should_drop(id));
        self.recent.len() != before
    }

    /// Pinned and open apps in display order, with pinned apps first.
    #[must_use]
    pub fn apps(&self) -> Vec<DockApp> {
        self.pinned
            .iter()
            .chain(&self.extra)
            .map(|id| DockApp {
                id: id.clone(),
                running: self.is_running(id),
            })
            .collect()
    }

    fn remember(&mut self, id: String) {
        if self.is_pinned(&id) || is_transient_installer(&id) {
            return;
        }
        self.recent.retain(|recent| *recent != id);
        self.recent.insert(0, id);
        self.recent.truncate(MAX_RECENT);
    }
}

/// Returns `true` when `id` (a Win32 executable path or `shell:AppsFolder\...`
/// AUMID) identifies a transient installer, uninstaller, updater, or
/// temp-extracted setup stub that should never occupy the Dock's 3 "最近使用"
/// slots after closing.
#[must_use]
pub fn is_transient_installer(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }

    // 1. Windows Store / MSIX App Installer host.
    if lower.starts_with("shell:appsfolder\\") {
        return lower.contains("desktopappinstaller")
            || lower.contains("appinstaller")
            || lower.contains(".installer");
    }

    // 2. Any binary launched out of a Windows Temp directory is a self-extracted
    // installer stub (Inno Setup `is-*.tmp`, NSIS, WiX Burn, 7z SFX, VS
    // bootstrapper) — once closed it is deleted and cannot be relaunched.
    let norm = lower.replace('/', "\\");
    if norm.contains("\\appdata\\local\\temp\\")
        || norm.contains("\\windows\\temp\\")
        || norm.contains("\\$windows.~bt\\")
        || norm.contains("\\windows\\installer\\")
        || norm.contains("\\package cache\\")
    {
        return true;
    }

    let file = norm.rsplit('\\').next().unwrap_or(&norm);
    // `.tmp` / `.msi` / `.msp` / `.msix` / `.appx` stubs are always installers.
    if file.ends_with(".tmp")
        || file.ends_with(".msi")
        || file.ends_with(".msp")
        || file.ends_with(".msix")
        || file.ends_with(".msixbundle")
        || file.ends_with(".appx")
    {
        return true;
    }

    let stem = file.strip_suffix(".exe").unwrap_or(file);

    // 3. Exact Windows / packaging installer host names.
    if matches!(
        stem,
        "msiexec"
            | "setup"
            | "install"
            | "installer"
            | "uninstall"
            | "uninstaller"
            | "uninst"
            | "update"
            | "updater"
            | "autoupdate"
            | "autoupdater"
            | "squirrel"
            | "dism"
            | "wusa"
            | "pkgmgr"
            | "winget"
            | "appinstaller"
            | "dxsetup"
            | "vcredist"
            | "vc_redist"
            | "maintenancetool"
            | "bootstrap"
            | "bootstrapper"
            | "patcher"
            | "installer_gui"
    ) {
        return true;
    }

    // 4. Inno Setup uninstallers (`unins000.exe`, `unins001.exe`, ...).
    if let Some(rest) = stem.strip_prefix("unins")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }

    // 5. Chinese installer / uninstaller filenames.
    if stem.contains("安装程序")
        || stem.contains("安装包")
        || stem.contains("安装向导")
        || stem.contains("卸载程序")
        || stem.contains("卸载向导")
        || stem.contains("升级程序")
    {
        return true;
    }

    // 6. Compound installer filenames (e.g. `WeChatSetup.exe`,
    // `VSCodeUserSetup-x64-1.95.0.exe`, `ChromeSetup.exe`, `vc_redist.x64.exe`,
    // `foo-installer.exe`, `foo_uninst.exe`, `app_updater.exe`, `webinstaller`).
    if stem.contains("installer")
        || stem.contains("uninstaller")
        || stem.contains("uninstall")
        || stem.contains("installshield")
        || stem.contains("bootstrapper")
        || stem.contains("vcredist")
        || stem.contains("vc_redist")
        || stem.contains("maintenancetool")
        || stem.contains("websetup")
        || stem.contains("autoupdate")
    {
        return true;
    }

    // Token / boundary-aware check for `setup`, `install`, `uninst`, `updater`
    // so compound names like `WeChatSetup`, `Git-2.47-Setup`, `foo_install`,
    // `DiscordUpdater` match while unrelated words do not.
    for token in stem.split(|c: char| !c.is_ascii_alphanumeric()) {
        if matches!(
            token,
            "setup" | "install" | "uninst" | "updater" | "redist" | "sfx"
        ) {
            return true;
        }
        if token.ends_with("setup")
            || token.ends_with("install")
            || token.ends_with("uninst")
            || token.ends_with("updater")
            || token.starts_with("setup") && token.len() > 5 && token.as_bytes()[5].is_ascii_digit()
        {
            return true;
        }
    }

    false
}

/// Returns `true` when an executable's resolved PE display name (`FileDescription`
/// / `ProductName`) clearly identifies an installer or uninstaller (catches
/// version-only download filenames like `QQ9.9.15_x64.exe` whose PE metadata
/// says `"QQ 安装程序"` or `"WeChat Setup"`).
#[must_use]
pub fn is_installer_label(label: &str) -> bool {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("安装程序")
        || trimmed.contains("安装向导")
        || trimmed.contains("安装包")
        || trimmed.contains("卸载程序")
        || trimmed.contains("卸载向导")
        || trimmed.contains("更新程序")
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("installer")
        || lower.contains("uninstaller")
        || lower.contains("installshield")
        || lower.contains("bootstrapper")
        || lower.contains("setup wizard")
    {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| matches!(token, "setup" | "uninstall" | "uninst" | "updater"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster() -> Roster {
        Roster::new(vec!["explorer".into(), "browser".into()], Vec::new())
    }

    fn ids(roster: &Roster) -> Vec<String> {
        roster.apps().into_iter().map(|app| app.id).collect()
    }

    #[test]
    fn roster_should_show_pinned_apps_when_nothing_is_running() {
        assert_eq!(ids(&roster()), ["explorer", "browser"]);
    }

    #[test]
    fn roster_should_append_unpinned_running_apps_after_pinned() {
        let mut roster = roster();
        roster.sync(["editor", "browser"]);
        assert_eq!(ids(&roster), ["explorer", "browser", "editor"]);
    }

    #[test]
    fn roster_should_mark_only_running_apps() {
        let mut roster = roster();
        roster.sync(["browser"]);
        let running: Vec<bool> = roster.apps().iter().map(|app| app.running).collect();
        assert_eq!(running, [false, true]);
    }

    #[test]
    fn roster_should_keep_first_seen_order_for_unpinned_apps() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.sync(["terminal", "editor"]);
        assert_eq!(ids(&roster), ["explorer", "browser", "editor", "terminal"]);
    }

    #[test]
    fn roster_should_drop_unpinned_app_when_it_closes() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.sync([]);
        assert_eq!(ids(&roster), ["explorer", "browser"]);
    }

    #[test]
    fn sync_should_report_change_when_an_indicator_changes() {
        assert!(roster().sync(["browser"]));
    }

    #[test]
    fn sync_should_report_no_change_when_only_window_count_changes() {
        let mut roster = roster();
        roster.sync(["browser"]);
        assert!(!roster.sync(["browser", "browser"]));
    }

    #[test]
    fn closing_an_unpinned_app_should_make_it_recent() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.sync([]);
        assert_eq!(roster.recent(), ["editor"]);
    }

    #[test]
    fn closing_a_pinned_app_should_not_make_it_recent() {
        let mut roster = roster();
        roster.sync(["browser"]);
        roster.sync([]);
        assert!(roster.recent().is_empty());
    }

    #[test]
    fn recent_should_keep_only_the_last_three_most_recent_first() {
        let mut roster = roster();
        for app in ["a", "b", "c", "d"] {
            roster.sync([app]);
            roster.sync([]);
        }
        assert_eq!(roster.recent(), ["d", "c", "b"]);
    }

    #[test]
    fn reopening_a_recent_app_should_remove_it_from_recent() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.sync([]);
        roster.sync(["editor"]);
        assert!(roster.recent().is_empty());
    }

    #[test]
    fn sync_should_report_change_when_recent_changes() {
        let mut roster = roster();
        roster.sync(["editor"]);
        assert!(roster.sync([]));
    }

    #[test]
    fn new_should_drop_recent_apps_that_are_pinned() {
        let roster = Roster::new(vec!["browser".into()], vec!["browser".into(), "x".into()]);
        assert_eq!(roster.recent(), ["x"]);
    }

    #[test]
    fn closing_an_installer_should_not_enter_recent() {
        let mut roster = roster();
        let installers = [
            r"C:\Users\TestUser\Downloads\WeChatSetup_4.0.exe",
            r"C:\Users\TestUser\Downloads\VSCodeUserSetup-x64-1.95.0.exe",
            r"C:\Users\TestUser\AppData\Local\Temp\is-8AB21.tmp\setup.tmp",
            r"C:\Windows\System32\msiexec.exe",
            r"C:\Program Files\Demo\unins000.exe",
            r"C:\Users\TestUser\Downloads\软件安装程序.exe",
            r"shell:AppsFolder\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe!App",
        ];
        for id in installers {
            assert!(is_transient_installer(id), "should filter {id}");
            roster.sync([id]);
            // While running it still appears in the open section so the user can switch to it.
            assert!(roster.apps().iter().any(|a| a.id == id && a.running));
            roster.sync([]);
        }
        assert!(roster.recent().is_empty());
    }

    #[test]
    fn normal_apps_are_not_filtered_as_installers() {
        let normals = [
            r"g:\steamlibrary\steamapps\common\vtube studio\vtube studio.exe",
            r"shell:AppsFolder\Microsoft.Windows.Photos_8wekyb3d8bbwe!App",
            r"shell:AppsFolder\Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe!App",
            r"c:\program files\google\chrome\application\chrome.exe",
            r"c:\users\testuser\appdata\local\programs\microsoft vs code\code.exe",
            r"c:\program files\tencent\wechat\wechat.exe",
            r"c:\workspace\winova\target\release\winova-settings.exe",
        ];
        for id in normals {
            assert!(!is_transient_installer(id), "false positive on {id}");
        }
        assert!(is_installer_label("Tencent QQ 安装程序"));
        assert!(is_installer_label("Visual Studio Code Setup"));
        assert!(!is_installer_label("Visual Studio Code"));
        assert!(!is_installer_label("VTube Studio"));
    }

    #[test]
    fn pin_should_keep_a_running_app_in_the_same_place_on_screen() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.pin("editor");
        assert_eq!(ids(&roster), ["explorer", "browser", "editor"]);
    }

    #[test]
    fn pin_should_remove_the_app_from_recent() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.sync([]);
        roster.pin("editor");
        assert!(roster.recent().is_empty());
    }

    #[test]
    fn unpin_should_keep_a_running_app_as_first_unpinned() {
        let mut roster = roster();
        roster.sync(["browser", "editor"]);
        roster.unpin("browser");
        assert_eq!(ids(&roster), ["explorer", "browser", "editor"]);
    }

    #[test]
    fn unpin_should_remove_a_closed_app_from_the_dock() {
        let mut roster = roster();
        roster.unpin("browser");
        assert_eq!(ids(&roster), ["explorer"]);
    }

    #[test]
    fn pin_before_should_move_a_pinned_app_left() {
        let mut roster = Roster::new(vec!["a".into(), "b".into(), "c".into()], Vec::new());
        roster.pin_before("c", Some("b"));
        assert_eq!(roster.pinned(), ["a", "c", "b"]);
    }

    #[test]
    fn pin_before_should_move_a_pinned_app_to_the_end() {
        let mut roster = Roster::new(vec!["a".into(), "b".into(), "c".into()], Vec::new());
        roster.pin_before("a", None);
        assert_eq!(roster.pinned(), ["b", "c", "a"]);
    }

    #[test]
    fn pin_before_should_pin_a_running_app_at_the_given_place() {
        let mut roster = roster();
        roster.sync(["editor"]);
        roster.pin_before("editor", Some("browser"));
        assert_eq!(ids(&roster), ["explorer", "editor", "browser"]);
    }

    #[test]
    fn pin_before_itself_should_change_nothing() {
        let mut roster = roster();
        roster.pin_before("browser", Some("browser"));
        assert_eq!(roster.pinned(), ["explorer", "browser"]);
    }

    #[test]
    fn unpinned_running_app_should_become_recent_when_it_closes() {
        let mut roster = roster();
        roster.sync(["browser"]);
        roster.unpin("browser");
        roster.sync([]);
        assert_eq!(roster.recent(), ["browser"]);
    }
}
