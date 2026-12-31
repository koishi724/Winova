//! The Windows key belongs to Winova.
//!
//! A plain Win tap used to reach `ShellAppRuntime.exe` as well as this hook,
//! and the shell reads that gesture as "open Start". Closing the menu
//! afterwards never worked: the window is drawn before anything can react to
//! it, and hiding it instead left an invisible window holding the foreground
//! with no keyboard behind it. So the key never gets there: **both** the press
//! and the release are swallowed, and the system ends up never having seen the
//! modifier at all.
//!
//! Both halves are swallowed *as a pair*: the release is only eaten when the
//! press was eaten too. Swallowing the release unconditionally — even just
//! after the press went missing — leaves Windows believing the key is still
//! held, and then every later `S`, `E` or `W` arrives as Win+S / Win+E / Win+W
//! until something clears the modifier. That is a one-way ratchet: the user's
//! next tap cannot clear it either, because its release is eaten as well. A
//! stray release with no press is harmless, so the asymmetric case passes it
//! on. (2026-12-01 and again 2026-12-11 — do not swallow an up event the system
//! is waiting for.)
//!
//! The price is that Windows no longer runs the combinations it used to own.
//! Everything we care about is listed in [`WinCombo`] and routed here; anything
//! not listed does nothing while Win is held (the letter is swallowed too, so
//! it does not type into the focused app). Combinations are also registered
//! with `RegisterHotKey`, which is not needed while this hook works — it is the
//! fallback for the day the hook itself is not installed.
//!
//! Esc still reaches the focused app, and no synthetic input is ever generated.
//!
//! Modifiers are the exception: Shift, Ctrl and Alt are always passed on. They
//! have to be, because the system is the one that has to know Shift is down by
//! the time the letter arrives. Eating them once made `Win+Shift+S` work only
//! when the three keys were pressed together, and any `Shift` pressed between
//! `Win` and the letter silently turned into a plain `Win+S`.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
    },
    time::Instant,
};

use anyhow::Result;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_NOREPEAT, MOD_WIN, RegisterHotKey,
            UnregisterHotKey, VK_A,
            VK_CONTROL, VK_D, VK_E, VK_ESCAPE, VK_I, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
            VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_S, VK_SHIFT, VK_SPACE, VK_V,
        },
        WindowsAndMessaging::{
            CallNextHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

static HOOK: AtomicIsize = AtomicIsize::new(0);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);

/// The three keys the volume belongs to: `VK_VOLUME_MUTE` / `DOWN` / `UP`.
///
/// They used to be Explorer's. Its `ShellHWnd` read them, moved the level and
/// told `ShellExperienceHost` to show the OSD; with Explorer gone nobody reads
/// them at all, and the keys did nothing — reported 2026-12-06. The values are
/// spelled out because they are not in the crate's `VK_*` set.
const VK_VOLUME_MUTE: u32 = 0xAD;
const VK_VOLUME_DOWN: u32 = 0xAE;
const VK_VOLUME_UP: u32 = 0xAF;

/// One press of a volume key, as the dock needs to apply it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKey {
    Down,
    Up,
    Mute,
}

impl VolumeKey {
    /// The value the posted message carries. Spelled out rather than relying
    /// on the declaration order: the two sides of a `PostMessage` never meet.
    pub fn code(self) -> usize {
        match self {
            Self::Down => 1,
            Self::Up => 2,
            Self::Mute => 3,
        }
    }

    pub fn from_code(code: usize) -> Option<Self> {
        match code {
            1 => Some(Self::Down),
            2 => Some(Self::Up),
            3 => Some(Self::Mute),
            _ => None,
        }
    }
}

fn volume_key(vk: u32) -> Option<VolumeKey> {
    match vk {
        VK_VOLUME_DOWN => Some(VolumeKey::Down),
        VK_VOLUME_UP => Some(VolumeKey::Up),
        VK_VOLUME_MUTE => Some(VolumeKey::Mute),
        _ => None,
    }
}

/// `WINOVA_KEY_DUMP=1` traces every key the hook sees, with its virtual-key
/// code. Diagnostic only: the hook cannot tell which physical key sent a
/// combination, and a keyboard whose volume keys arrive as plain `F2`/`F3`
/// looks identical to one that never sent anything.
fn key_dump() -> bool {
    static DUMP: OnceLock<bool> = OnceLock::new();
    *DUMP.get_or_init(|| std::env::var_os("WINOVA_KEY_DUMP").is_some())
}
/// When `WIN_DOWN` was set, in [`now_ms`] milliseconds.
static WIN_DOWN_AT: AtomicU64 = AtomicU64::new(0);
static WIN_USED: AtomicBool = AtomicBool::new(false);

/// The system holds a Win press that this hook never made.
///
/// The two halves are only symmetric while this hook saw the press. Kill the
/// dock while Win is physically down — a rebuild, a crash, `--guard` restarting
/// it — and Windows keeps the modifier: the press reached it before the hook
/// existed, and the next instance swallows the release. `Win` then stays held
/// for the whole session, and every later `W` arrives as `Win+W` (the widget
/// panel), every `S` as `Win+S`, every `E` as `Win+E`.
///
/// Set once at install from the key's real state. The first release after that
/// is passed through instead of swallowed, which is the only thing that clears
/// a modifier the system is still tracking.
static WIN_PHANTOM: AtomicBool = AtomicBool::new(false);

/// `WM_HOTKEY` ids, one per registered combination.
pub const HOTKEY_SEARCH: i32 = 1;
pub const HOTKEY_FILE_MANAGER: i32 = 2;
pub const HOTKEY_SHOW_DESKTOP: i32 = 3;
/// `Win+V`. `RegisterHotKey(MOD_WIN, 'V')` succeeds on this machine (measured
/// 2026-12-05, err=0), so the panel does not need a low-level hook to own it.
pub const HOTKEY_CLIPBOARD: i32 = 4;
/// `Alt+V` — paste the next queued clipboard entry. Alt, not Win: it is pressed
/// while an application has the focus, in the middle of typing, and the Win
/// combinations all end up opening something.
pub const HOTKEY_QUEUE: i32 = 5;

/// Which combinations the system accepted. Only bookkeeping: the hook eats the
/// Win press, so `WM_HOTKEY` cannot fire while it is installed. The
/// registrations are the fallback for a run without the hook.
static CLAIMED_SEARCH: AtomicBool = AtomicBool::new(false);
static CLAIMED_FILE_MANAGER: AtomicBool = AtomicBool::new(false);
static CLAIMED_SHOW_DESKTOP: AtomicBool = AtomicBool::new(false);
static CLAIMED_CLIPBOARD: AtomicBool = AtomicBool::new(false);
static CLAIMED_QUEUE: AtomicBool = AtomicBool::new(false);

/// Shift seen by this hook. Kept alongside the system's own state because a
/// Shift pressed *after* Win is the normal way to reach `Win+Shift+S`.
static SHIFT_DOWN: AtomicBool = AtomicBool::new(false);

/// Whether a Shift is held, for `Win+Shift+S`.
fn shift_held() -> bool {
    if SHIFT_DOWN.load(Ordering::Acquire) {
        return true;
    }
    // SAFETY: reads the async key state; no pointers and nothing to outlive.
    unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0 }
}

/// Whether `vk` is a modifier, which is always passed on untouched.
///
/// Swallowing these was why the snipping shortcut only worked when all three
/// keys landed at once: `Win`, then `Shift`, and the `Shift` was eaten as if it
/// were a combination key, so by the time `S` arrived nobody knew Shift was
/// down and the combination resolved to a plain `Win+S`. The shortcut then
/// depended on the timing of the presses.
fn is_modifier(vk: u32) -> bool {
    const MODIFIERS: [u16; 8] = [
        VK_SHIFT.0,
        VK_LSHIFT.0,
        VK_RSHIFT.0,
        VK_CONTROL.0,
        VK_LCONTROL.0,
        VK_RCONTROL.0,
        VK_MENU.0,
        VK_LMENU.0,
    ];
    MODIFIERS.contains(&(vk as u16)) || vk == u32::from(VK_RMENU.0)
}

/// Whether `vk` is one of the Shift keys.
fn is_shift(vk: u32) -> bool {
    vk == u32::from(VK_SHIFT.0) || vk == u32::from(VK_LSHIFT.0) || vk == u32::from(VK_RSHIFT.0)
}

/// How long a remembered Win press may go unanswered before it is written off
/// as a lost release. Generous: nobody holds Win for four seconds before the
/// letter of a combination, and the cost of being wrong is one dead keystroke.
const WIN_HOLD_LIMIT_MS: u64 = 4_000;

/// Milliseconds since the hook was installed, for the age of `WIN_DOWN`.
fn now_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The remembered Win state.
///
/// It cannot be checked against `GetAsyncKeyState`: this hook swallows the Win
/// press, so as far as the rest of the system is concerned the key was never
/// pressed, and asking the API always answers "up". Doing exactly that made
/// every combination dead — `Win+S` cleared the flag on its way in, so `S`
/// went out as a plain letter and the release no longer looked like a tap.
///
/// The age of the press is the guard instead. A release can go missing (the
/// hook's thread was busy, a UAC prompt or a session switch ate it), and a flag
/// stuck at "held" would swallow every following key: the keyboard would look
/// dead. A press older than [`WIN_HOLD_LIMIT_MS`] is dropped here.
fn win_modifier() -> bool {
    if !WIN_DOWN.load(Ordering::Acquire) {
        return false;
    }
    let held = now_ms().saturating_sub(WIN_DOWN_AT.load(Ordering::Acquire));
    if held > WIN_HOLD_LIMIT_MS {
        WIN_DOWN.store(false, Ordering::Release);
        WIN_USED.store(false, Ordering::Release);
        return false;
    }
    true
}

/// What a Win combination does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinCombo {
    Clipboard,
    /// `Alt+V`, which is the only combination here that is not a Win one.
    QueuePaste,
    ShowDesktop,
    FileManager,
    Search,
    ControlCenter,
    Settings,
    Snipping,
    Lock,
    InputSwitcher,
}

impl WinCombo {
    fn hotkey_id(self) -> i32 {
        match self {
            WinCombo::Clipboard => HOTKEY_CLIPBOARD,
            WinCombo::QueuePaste => HOTKEY_QUEUE,
            WinCombo::ShowDesktop => HOTKEY_SHOW_DESKTOP,
            WinCombo::FileManager => HOTKEY_FILE_MANAGER,
            // Only the three that used to belong to the shell are registered.
            _ => HOTKEY_SEARCH,
        }
    }

    fn key(self) -> u16 {
        match self {
            WinCombo::Clipboard => VK_V.0,
            WinCombo::QueuePaste => VK_V.0,
            WinCombo::ShowDesktop => VK_D.0,
            WinCombo::FileManager => VK_E.0,
            _ => VK_S.0,
        }
    }

    /// Whether the combination needs Win physically held. `Alt+V` is the only
    /// one that does not, so it is also the only one the system can deliver
    /// while the hook is installed.
    pub fn requires_win(self) -> bool {
        !matches!(self, WinCombo::QueuePaste)
    }

    /// The combinations worth registering with the system.
    fn registered(self) -> bool {
        matches!(
            self,
            WinCombo::Clipboard
                | WinCombo::QueuePaste
                | WinCombo::ShowDesktop
                | WinCombo::FileManager
                | WinCombo::Search
        )
    }

    /// The modifiers the system is asked for.
    ///
    /// `Alt+V` is registered on its own terms: the Win combinations are also
    /// handled by the hook, which eats the Win press, but the hook never sees
    /// an Alt combination — Alt is passed through so the system keeps its own
    /// modifier state — so `RegisterHotKey` is the only owner of this one.
    fn modifiers(self) -> HOT_KEY_MODIFIERS {
        match self {
            WinCombo::QueuePaste => MOD_ALT | MOD_NOREPEAT,
            _ => MOD_WIN | MOD_NOREPEAT,
        }
    }

    fn claimed(self) -> bool {
        match self {
            WinCombo::ShowDesktop => CLAIMED_SHOW_DESKTOP.load(Ordering::Acquire),
            WinCombo::FileManager => CLAIMED_FILE_MANAGER.load(Ordering::Acquire),
            WinCombo::Search => CLAIMED_SEARCH.load(Ordering::Acquire),
            WinCombo::Clipboard => CLAIMED_CLIPBOARD.load(Ordering::Acquire),
            WinCombo::QueuePaste => CLAIMED_QUEUE.load(Ordering::Acquire),
            _ => false,
        }
    }

    fn set_claimed(self, claimed: bool) {
        match self {
            WinCombo::ShowDesktop => CLAIMED_SHOW_DESKTOP.store(claimed, Ordering::Release),
            WinCombo::FileManager => CLAIMED_FILE_MANAGER.store(claimed, Ordering::Release),
            WinCombo::Search => CLAIMED_SEARCH.store(claimed, Ordering::Release),
            WinCombo::Clipboard => CLAIMED_CLIPBOARD.store(claimed, Ordering::Release),
            WinCombo::QueuePaste => CLAIMED_QUEUE.store(claimed, Ordering::Release),
            _ => {}
        }
    }

    /// Runs the combination. Called from the hook, so it only posts: the work
    /// belongs to the app loop, never to a callback Windows is waiting on.
    pub fn dispatch(self) {
        match self {
            WinCombo::Clipboard => crate::app::request_clipboard(),
            WinCombo::QueuePaste => crate::app::request_queue_paste(),
            WinCombo::ShowDesktop => crate::app::request_show_desktop(),
            WinCombo::FileManager => crate::app::request_file_manager(),
            WinCombo::Search => crate::app::request_search(),
            WinCombo::ControlCenter => crate::app::post_win_action(crate::app::WIN_CONTROL_CENTER),
            WinCombo::Settings => crate::app::post_win_action(crate::app::WIN_SETTINGS),
            WinCombo::Snipping => crate::app::post_win_action(crate::app::WIN_SNIPPING),
            WinCombo::Lock => crate::app::post_win_action(crate::app::WIN_LOCK),
            WinCombo::InputSwitcher => {
                crate::app::post_win_action(crate::app::WIN_INPUT_SWITCHER)
            }
        }
    }

    /// The combination for a `WM_HOTKEY` id, if it is one of ours.
    pub fn from_hotkey_id(id: i32) -> Option<Self> {
        match id {
            HOTKEY_CLIPBOARD => Some(WinCombo::Clipboard),
            HOTKEY_QUEUE => Some(WinCombo::QueuePaste),
            HOTKEY_SHOW_DESKTOP => Some(WinCombo::ShowDesktop),
            HOTKEY_FILE_MANAGER => Some(WinCombo::FileManager),
            HOTKEY_SEARCH => Some(WinCombo::Search),
            _ => None,
        }
    }
}

/// Which combination a key is, while Win is held.
fn win_combo(vk: u32, shift: bool) -> Option<WinCombo> {
    match vk {
        vk if vk == u32::from(VK_V.0) => Some(WinCombo::Clipboard),
        vk if vk == u32::from(VK_D.0) => Some(WinCombo::ShowDesktop),
        vk if vk == u32::from(VK_E.0) => Some(WinCombo::FileManager),
        vk if vk == u32::from(VK_S.0) && shift => Some(WinCombo::Snipping),
        vk if vk == u32::from(VK_S.0) => Some(WinCombo::Search),
        vk if vk == u32::from(VK_A.0) => Some(WinCombo::ControlCenter),
        vk if vk == u32::from(VK_I.0) => Some(WinCombo::Settings),
        vk if vk == u32::from(VK_SPACE.0) => Some(WinCombo::InputSwitcher),
        // Uppercase is what the key code means; `L` is the lock shortcut.
        0x4C => Some(WinCombo::Lock),
        _ => None,
    }
}

/// Whether a Win release belongs to a press this hook swallowed.
///
/// Only then may it be eaten. `phantom` is the press that reached Windows
/// before this hook existed: its release is Windows' to consume, not ours.
fn release_is_ours(was_down: bool, phantom: bool) -> bool {
    was_down && !phantom
}

/// Whether the low-level hook is in place.
///
/// While it is, no `MOD_WIN` combination reaches this process as a `WM_HOTKEY`:
/// the hook eats the Win press, so the system never has a modifier to match
/// against. A `WM_HOTKEY` for one of them can therefore only come from a Win
/// the system is holding without us — a release eaten by an older build, a
/// frozen modifier from another program, a KVM. Dispatching that turns every
/// plain letter into a command, which is exactly what was reported
/// 2026-12-11 ("single letters open things"). `Alt+V` is unaffected: Alt is
/// passed through, so the system is its only owner and `WM_HOTKEY` is its only
/// delivery.
pub fn hook_installed() -> bool {
    HOOK.load(Ordering::Acquire) != 0
}

pub fn install(hwnd: isize) -> Result<()> {
    // Fallback only: while the hook is installed it eats the Win press, so
    // these never fire. They are what still works if the hook is not there.
    let window = HWND(hwnd as *mut _);
    for combo in [
        WinCombo::Clipboard,
        WinCombo::QueuePaste,
        WinCombo::ShowDesktop,
        WinCombo::FileManager,
        WinCombo::Search,
    ] {
        // SAFETY: Our own window on this UI thread; the id is ours and the
        // combination is released in `uninstall`.
        let registered = unsafe {
            RegisterHotKey(
                Some(window),
                combo.hotkey_id(),
                combo.modifiers(),
                u32::from(combo.key()),
            )
        }
        .is_ok();
        combo.set_claimed(registered);
        if !registered {
            // `Win+D` and `Win+E` belong to the shell; with Explorer running
            // the system keeps them. The hook handles those instead.
            eprintln!("winova: el sistema no cedió {combo:?}; se maneja desde el gancho");
        }
    }
    // SAFETY: The hook procedure lives for the whole process and the module
    // handle is not needed for a low-level keyboard hook.
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)? };
    HOOK.store(hook.0 as isize, Ordering::Release);
    // Whatever the key was doing before this hook existed is now Windows' state
    // and ours disagrees. Query it once: if the system thinks Win is held, the
    // press arrived while no hook was listening, and its release has to reach
    // the system or the modifier stays down for the whole session.
    // SAFETY: a pure state query; nothing is changed.
    let held = unsafe { GetAsyncKeyState(i32::from(VK_LWIN.0)) }.unsigned_abs() & 0x8000 != 0;
    WIN_PHANTOM.store(held, Ordering::Release);
    if held {
        eprintln!("winova: el sistema tenía Win pulsado al instalar el gancho; la próxima suelta pasa");
    }
    Ok(())
}

pub fn uninstall() {
    for combo in [
        WinCombo::Clipboard,
        WinCombo::QueuePaste,
        WinCombo::ShowDesktop,
        WinCombo::FileManager,
        WinCombo::Search,
    ] {
        if combo.claimed() {
            // SAFETY: The registration was made on this thread in `install`
            // and is released once; a null window means "this thread".
            unsafe {
                let _ = UnregisterHotKey(None, combo.hotkey_id());
            }
            combo.set_claimed(false);
        }
    }
    let raw = HOOK.swap(0, Ordering::AcqRel);
    if raw != 0 {
        // SAFETY: The handle was installed above and is released once.
        unsafe {
            let _ = UnhookWindowsHookEx(windows::Win32::UI::WindowsAndMessaging::HHOOK(
                raw as *mut _,
            ));
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code < 0 {
        // SAFETY: Passes the event to the next hook, as the API requires.
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    // SAFETY: For `WH_KEYBOARD_LL`, `l` is a live KBDLLHOOKSTRUCT.
    let info = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
    if info.flags.0 & LLKHF_INJECTED.0 != 0 {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    let message = w.0 as u32;
    let win_key = info.vkCode == u32::from(VK_LWIN.0) || info.vkCode == u32::from(VK_RWIN.0);
    match message {
        // The press never reaches Windows: no modifier state, no Start menu.
        WM_KEYDOWN | WM_SYSKEYDOWN if win_key => {
            if !WIN_DOWN.swap(true, Ordering::AcqRel) {
                WIN_DOWN_AT.store(now_ms(), Ordering::Release);
                WIN_USED.store(false, Ordering::Release);
            }
            crate::trace::trace!("hook: Win abajo (propia)");
            LRESULT(1)
        }
        // Swallowed, but **only** when the matching press was swallowed too.
        //
        // A release the system is still waiting for is the one thing that can
        // clear a held modifier, and eating it is a one-way ratchet: swallow a
        // release whose press reached Windows and the modifier stays down for
        // the rest of the session, because every later tap's release is eaten
        // as well. Reported again 2026-12-11 (system read `VK_LWIN` as down
        // while the key was physically up); the same class of bug as the
        // 2026-12-01 "never swallow an up event" finding, which was traded away
        // to stop the Start menu from flickering.
        //
        // So the rule is asymmetry itself: our press, our release. If the press
        // was never ours — it landed before the hook existed, the hook was
        // dropped by Windows while its thread was busy, a dock restart raced
        // the key — the release goes straight through and Windows gets to clear
        // itself. A stray keyup with no keydown is harmless; a swallowed one is
        // a dead keyboard.
        WM_KEYUP | WM_SYSKEYUP if win_key => {
            let was_down = WIN_DOWN.swap(false, Ordering::AcqRel);
            let used = WIN_USED.swap(false, Ordering::AcqRel);
            if !release_is_ours(was_down, WIN_PHANTOM.swap(false, Ordering::AcqRel)) {
                crate::trace::trace!(
                    "hook: Win arriba sin pulsación propia (estaba={was_down}), se deja pasar"
                );
                return unsafe { CallNextHookEx(None, code, w, l) };
            }
            crate::trace::trace!("hook: Win arriba, estaba={was_down} usada={used}");
            if !used {
                crate::app::request_launchpad();
            }
            LRESULT(1)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if key_dump() {
                crate::trace::trace!(
                    "hook: vk={:#04x} extendida={} win={}",
                    info.vkCode,
                    info.flags.0 & 0x01 != 0,
                    win_modifier()
                );
            }
            // Modifiers go straight through, always. Windows has to know Shift
            // is down for `Win+Shift+S`, and eating it is what made the
            // shortcut depend on the three keys arriving together.
            if is_modifier(info.vkCode) {
                if is_shift(info.vkCode) {
                    SHIFT_DOWN.store(true, Ordering::Release);
                }
                return unsafe { CallNextHookEx(None, code, w, l) };
            }
            // The volume keys have no other owner any more (see `VolumeKey`).
            // Swallowed so the step happens once even if Explorer ever comes
            // back and starts reading them again.
            if let Some(key) = volume_key(info.vkCode) {
                crate::app::request_volume_key(key);
                return LRESULT(1);
            }
            // Esc closes the HUD like any system flyout, but still reaches the
            // focused app: the card never takes focus, so it has no business
            // consuming the key. The network sheet leaves the same way.
            if info.vkCode == u32::from(VK_ESCAPE.0) && crate::island::is_expanded() {
                crate::island::dismiss_expanded();
                return LRESULT(1);
            }
            if info.vkCode == u32::from(VK_ESCAPE.0)
                && (crate::hud::visible() || crate::network_panel::visible())
            {
                if crate::hud::visible() {
                    crate::hud::dismiss();
                }
                if crate::network_panel::visible() {
                    crate::network_panel::hide();
                }
                return unsafe { CallNextHookEx(None, code, w, l) };
            }
            if win_modifier() {
                // One action per Win press: holding the letter down would
                // otherwise repeat it several times a second.
                let first = !WIN_USED.swap(true, Ordering::AcqRel);
                if first && let Some(combo) = win_combo(info.vkCode, shift_held()) {
                    combo.dispatch();
                }
                // Swallowed even when it is not a combination: Windows must not
                // receive the letter either, or `Win+Q` would type a `q` into
                // whatever is in front.
                return LRESULT(1);
            }
            unsafe { CallNextHookEx(None, code, w, l) }
        }
        // Every release other than Win's is passed on as-is: the system has to
        // see Shift come up, or the next combination would think it is still
        // held.
        WM_KEYUP | WM_SYSKEYUP => {
            if is_shift(info.vkCode) {
                SHIFT_DOWN.store(false, Ordering::Release);
            }
            unsafe { CallNextHookEx(None, code, w, l) }
        }
        _ => unsafe { CallNextHookEx(None, code, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_combos_map_to_their_actions() {
        assert_eq!(win_combo(u32::from(VK_D.0), false), Some(WinCombo::ShowDesktop));
        assert_eq!(
            win_combo(u32::from(VK_E.0), false),
            Some(WinCombo::FileManager)
        );
        assert_eq!(win_combo(u32::from(VK_S.0), false), Some(WinCombo::Search));
        assert_eq!(win_combo(u32::from(VK_S.0), true), Some(WinCombo::Snipping));
        assert_eq!(
            win_combo(u32::from(VK_A.0), false),
            Some(WinCombo::ControlCenter)
        );
        assert_eq!(win_combo(u32::from(VK_I.0), false), Some(WinCombo::Settings));
        assert_eq!(
            win_combo(u32::from(VK_SPACE.0), false),
            Some(WinCombo::InputSwitcher)
        );
        assert_eq!(win_combo(0x4C, false), Some(WinCombo::Lock));
        assert_eq!(win_combo(u32::from(VK_ESCAPE.0), false), None);
    }

    #[test]
    fn a_release_is_only_eaten_together_with_its_own_press() {
        // Our press, our release: eat it, so Windows never learns about either.
        assert!(release_is_ours(true, false));
        // The press reached Windows before the hook existed: the release is the
        // only thing that clears it, so it must pass.
        assert!(!release_is_ours(true, true));
        // No press of ours: a release we never asked for is Windows' business.
        assert!(!release_is_ours(false, false));
        assert!(!release_is_ours(false, true));
    }

    #[test]
    fn only_alt_v_survives_without_the_hook() {
        assert!(!WinCombo::QueuePaste.requires_win());
        for combo in [
            WinCombo::Clipboard,
            WinCombo::ShowDesktop,
            WinCombo::FileManager,
            WinCombo::Search,
        ] {
            assert!(combo.requires_win(), "{combo:?} needs Win held");
        }
    }

    #[test]
    fn modifiers_are_passed_on_untouched() {
        for key in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU] {
            assert!(is_modifier(u32::from(key.0)), "{key:?} should pass through");
        }
        assert!(is_modifier(u32::from(VK_RMENU.0)));
        assert!(!is_modifier(u32::from(VK_S.0)));
        // Win itself is handled by its own arm, not as a plain modifier.
        assert!(!is_modifier(u32::from(VK_LWIN.0)));
    }
}
