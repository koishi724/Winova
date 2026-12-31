use std::{
    mem::size_of,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint},
        System::Com::CoTaskMemFree,
        System::Registry::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::HKL,
            Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW},
        },
    },
    core::{BOOL, PCWSTR, w},
};

/// Returns `true` if Windows uses the light theme for the taskbar and shell.
///
/// Assumes the dark theme on read failure (the Windows 11 shell default).
#[must_use]
pub fn uses_light_theme() -> bool {
    personalize(w!("SystemUsesLightTheme")).is_some_and(|value| value != 0)
}

/// Mean luminance (0.0–1.0) of a screen strip: `height` pixels starting at
/// `top` (physical), sampled at a grid of points. `None` if the screen device
/// cannot be read.
///
/// The menu bar sits on top of the wallpaper, and the wallpaper can be
/// anything — Wallpaper Engine included, which is why this reads the screen
/// instead of the wallpaper file. It is only ever used to pick between a dark
/// and a light scrim, never to draw the wallpaper itself.
#[must_use]
pub fn strip_luminance(top: i32, height: i32) -> Option<f32> {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    let screen = primary_monitor()?.screen;
    // SAFETY: The screen DC is borrowed for the reads below and released at the
    // end; each point is inside the desktop because the monitor rect is.
    let dc = unsafe { GetDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let mut total = 0.0;
    let mut count = 0.0;
    let step_x = ((screen.right - screen.left) / 32).max(1);
    let rows = [height / 6, height / 2, (height - 2).max(0)];
    for y in rows {
        let y = top + y;
        let mut x = screen.left + step_x / 2;
        while x < screen.right {
            // SAFETY: Reading a pixel from the borrowed screen DC.
            let pixel = unsafe { GetPixel(dc, x, screen.top + y) };
            if pixel.0 != u32::MAX {
                let r = f32::from((pixel.0 & 0xFF) as u8);
                let g = f32::from(((pixel.0 >> 8) & 0xFF) as u8);
                let b = f32::from(((pixel.0 >> 16) & 0xFF) as u8);
                total += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
                count += 1.0;
            }
            x += step_x;
        }
    }
    // SAFETY: Balances the `GetDC` above.
    unsafe {
        ReleaseDC(None, dc);
    }
    (count > 0.0).then(|| total / count)
}

/// Opacity of the top scrim at the very top of the screen, 0–255, and how far
/// down it takes to reach nothing, in logical pixels.
///
/// The fade lives inside the bar's own 72 px: the curve reaches zero exactly at
/// the bottom of its backdrop area, so there is no edge to catch. Extending past
/// the backdrop area puts the end of the curve inside a window whose compositor
/// surface can be a pixel or two shorter, and that clip makes a step of its own.
pub const TOP_SCRIM_ALPHA: u8 = 84;
pub const TOP_SCRIM_HEIGHT: f32 = 72.0;

/// The scrim's alpha at `offset` (0 at the top of the screen, 1 at the end of
/// the fade), as a 0–255 alpha.
///
/// Smoothstep, not a straight line: a linear fade hits zero with a slope, and
/// that slope is the hard edge you see where it ends. A curve that flattens
/// out at both ends has nothing for the eye to catch.
#[must_use]
pub fn top_scrim_alpha(offset: f32) -> u8 {
    let t = offset.clamp(0.0, 1.0);
    let smooth = 1.0 - t * t * (3.0 - 2.0 * t);
    (f32::from(TOP_SCRIM_ALPHA) * smooth).round() as u8
}

/// The colour of the wash the bar drew last, so the next look at the screen can
/// take it back off again.
static WASH_IS_WHITE: AtomicBool = AtomicBool::new(false);
static WASH_DRAWN: AtomicBool = AtomicBool::new(false);

/// Records the wash about to be drawn. The bar reads the screen to find out how
/// dark the wallpaper is, and what it reads includes the wash it drew itself.
pub fn note_wash(is_white: bool) {
    WASH_IS_WHITE.store(is_white, Ordering::Relaxed);
    WASH_DRAWN.store(true, Ordering::Relaxed);
}

/// Whether the wallpaper behind the bar is dark, which fixes the labels' ink and
/// the wash's colour — white labels get a black wash, dark labels a white one.
///
/// Measured from the screen, not from the wallpaper file: an animated wallpaper
/// has no file at all, and the file Windows reports for the themed wallpapers
/// (`img32.jpg` and friends) is often not the one on screen. Reading the screen
/// includes windows and our own wash, so the wash is subtracted back out using
/// the colour and alpha it was drawn with, and the median over the row rejects
/// the odd icon or stray window pixel.
///
/// The wash now lives *below* the application windows, so the row under the bar
/// is often an application window rather than our wash. A sample that cannot
/// be our wash (the recovered colour falls outside 0–1) is taken at face value:
/// it is what is really behind the bar, and the ink has to match it.
#[must_use]
pub fn top_backdrop_is_dark() -> bool {
    let Some(luminance) = recovered_top_luminance() else {
        return LAST_DARK.load(Ordering::Relaxed);
    };
    // Hysteresis: a window sliding under the bar must not make the ink flip
    // back and forth on every frame. The decision only changes when the new
    // reading is clearly on the other side of the threshold.
    let previous = LAST_LUMINANCE.load(Ordering::Relaxed) as f32 / 1000.0;
    let dark = if previous > 0.0 && (luminance - 0.45).abs() <= 0.08 {
        LAST_DARK.load(Ordering::Relaxed)
    } else {
        luminance < 0.45
    };
    LAST_LUMINANCE.store((luminance * 1000.0).round() as u32, Ordering::Relaxed);
    LAST_DARK.store(dark, Ordering::Relaxed);
    dark
}

/// The last decision, kept so a failed measurement does not flip the ink.
static LAST_DARK: AtomicBool = AtomicBool::new(false);
/// The last measured luminance, in thousandths.
static LAST_LUMINANCE: AtomicU32 = AtomicU32::new(0);

fn recovered_top_luminance() -> Option<f32> {
    use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    let monitor = primary_monitor()?;
    let screen = monitor.screen;
    let dc = unsafe { GetDC(None) };
    if dc.is_invalid() {
        return None;
    }
    // Two pixels down: below any rounding of the window's own edge, above the
    // first row the labels reach.
    let row = 2i32;
    let fade = TOP_SCRIM_HEIGHT * monitor.scale;
    let alpha = if WASH_DRAWN.load(Ordering::Relaxed) {
        f32::from(top_scrim_alpha(2.0 / fade)) / 255.0
    } else {
        0.0
    };
    let wash = if WASH_IS_WHITE.load(Ordering::Relaxed) {
        1.0
    } else {
        0.0
    };
    let step_x = ((screen.right - screen.left) / 64).max(1);
    let mut samples = Vec::with_capacity(64);
    let mut raw = Vec::with_capacity(64);
    // One `BitBlt` for the whole scanline. `GetPixel` goes through the GPU for
    // every read (4.4 ms each measured on a composed desktop); sixty-four of
    // them held the message loop for 280 ms, which is the stutter the user
    // feels about once a second. Copying the row into a DIB and reading it
    // from memory costs a couple of milliseconds for the entire row.
    //
    // There is no per-pixel fallback on purpose: a copy that fails (an overlay
    // took the screen) used to fall back to sixty-four `GetPixel` calls and
    // reintroduce the stall exactly when the desktop is busiest. No reading
    // means no new decision, which is what the hysteresis is for.
    let row_pixels = read_scanline(dc, screen.left, screen.top + row, screen.right - screen.left)?;
    let mut x = screen.left + step_x / 2;
    while x < screen.right {
        if let Some([r, g, b]) = row_pixels.get((x - screen.left) as usize).copied() {
            let r = f32::from(r);
            let g = f32::from(g);
            let b = f32::from(b);
            let seen = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            // seen = wash·alpha + backdrop·(1 - alpha)
            let recovered = (seen - wash * alpha) / (1.0 - alpha).max(0.01);
            raw.push(seen);
            // Only a pixel that can carry our wash is unwrapped; the others
            // are an application window in front of the wash.
            if (0.0..=1.0).contains(&recovered) {
                samples.push(recovered);
            }
        }
        x += step_x;
    }
    // SAFETY: Balances the `GetDC` above.
    unsafe {
        ReleaseDC(None, dc);
    }
    if raw.is_empty() {
        return None;
    }
    // Most of the row is not our wash: the bar sits over windows now, and
    // those pixels are the backdrop itself.
    if samples.len() * 2 < raw.len() {
        samples = raw;
    }
    samples.sort_by(f32::total_cmp);
    samples.get(samples.len() / 2).copied()
}

/// Copies one screen row into a 32-bit DIB and returns its pixels.
///
/// `None` when the copy is not possible; the caller then falls back to
/// `GetPixel`. A zero-filled result (hardware overlay, protected content) is
/// treated as no reading at all rather than "the screen is black": the ink
/// decision keeps its last value.
fn read_scanline(dc: windows::Win32::Graphics::Gdi::HDC, x: i32, y: i32, width: i32) -> Option<Vec<[u8; 3]>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ, SelectObject, SRCCOPY,
    };
    if width <= 0 {
        return None;
    }
    // SAFETY: every handle created here is released before returning, and
    // `bits` points at `width * 4` bytes owned by the bitmap.
    unsafe {
        let mem = CreateCompatibleDC(Some(dc));
        if mem.is_invalid() {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: 1,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem);
            return None;
        };
        let previous: HGDIOBJ = SelectObject(mem, bitmap.into());
        let copied = BitBlt(mem, 0, 0, width, 1, Some(dc), x, y, SRCCOPY).is_ok();
        let _ = SelectObject(mem, previous);
        let pixels = if copied && !bits.is_null() {
            // The DIB is BGRA in memory order.
            let raw = std::slice::from_raw_parts(bits.cast::<u8>(), width as usize * 4);
            Some(
                raw.chunks_exact(4)
                    .map(|px| [px[2], px[1], px[0]])
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        // An all-black row means the copy saw an overlay, not a black desktop.
        if pixels
            .as_ref()
            .is_some_and(|row| row.iter().all(|[r, g, b]| *r == 0 && *g == 0 && *b == 0))
        {
            return None;
        }
        pixels
    }
}

/// Returns `true` while Windows draws see-through surfaces: "Transparency
/// effects" is on and energy saver is off (it turns them off). Otherwise the
/// system backdrop brush stops blurring and shows up black, so glass has to
/// be drawn solid.
///
/// On Windows 10 there is no backdrop brush for desktop windows at all
/// (`DWMWA_USE_HOSTBACKDROPBRUSH` arrived with Windows 11), so it is always
/// `false` there.
#[must_use]
pub fn transparency_enabled() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    if !is_windows_11() {
        return false;
    }
    const SAVER_ON: u8 = 1;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    let saver = unsafe { GetSystemPowerStatus(&mut status) }.is_ok()
        && status.SystemStatusFlag & SAVER_ON != 0;
    // Missing means never changed, and the default is on.
    !saver && personalize(w!("EnableTransparency")) != Some(0)
}

/// The input language of the window in front as two capital letters
/// ("ES", "EN"), or `None` with a single language installed: the Windows
/// taskbar only shows its language indicator when there is a choice.
#[must_use]
pub fn input_language() -> Option<String> {
    use windows::Win32::{
        Globalization::LCIDToLocaleName,
        UI::{
            Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList},
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    };
    // SAFETY: Read-only queries; `name` is a valid buffer for the locale name.
    unsafe {
        if GetKeyboardLayoutList(None) < 2 {
            return None;
        }
        // Each thread has its own layout: the one that matters is in front.
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let language = (GetKeyboardLayout(thread).0 as usize & 0xFFFF) as u32;
        let mut name = [0u16; 85];
        let len = usize::try_from(LCIDToLocaleName(language, Some(&mut name), 0)).ok()?;
        let tag = String::from_utf16_lossy(name.get(..len.checked_sub(1)?)?);
        let code = tag.split('-').next()?.to_uppercase();
        (!code.is_empty()).then_some(code)
    }
}

/// An installed input layout, as offered by the language picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputLayout {
    /// Keyboard layout handle used by `WM_INPUTLANGCHANGEREQUEST`.
    pub handle: usize,
    /// Short label for the indicator ("EN", "ZH").
    pub code: String,
    /// Full locale name ("英语(美国)", "中文(简体)") from Windows.
    pub name: String,
}

/// A registered Text Services Framework input method, such as Microsoft
/// Pinyin. Unlike a keyboard layout, this identifies a concrete IME profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputMethodProfile {
    pub langid: u16,
    pub clsid: windows::core::GUID,
    pub profile: windows::core::GUID,
    pub name: String,
    pub active: bool,
}

/// All input layouts installed for this user, in Windows' own order.
///
/// `GetKeyboardLayoutList` returns HKLs whose low word is a locale id; the
/// high word carries the layout variant and is ignored for the label.
#[must_use]
pub fn input_layouts() -> Vec<InputLayout> {
    use windows::Win32::{
        Globalization::{GetLocaleInfoW, LCIDToLocaleName, LOCALE_SLOCALIZEDDISPLAYNAME},
        UI::Input::KeyboardAndMouse::GetKeyboardLayoutList,
    };
    // SAFETY: read-only enumeration; the buffer is sized from the first call.
    unsafe {
        let count = GetKeyboardLayoutList(None);
        if count <= 0 {
            return Vec::new();
        }
        let count = count as usize;
        let mut handles = vec![HKL::default(); count];
        let filled = GetKeyboardLayoutList(Some(&mut handles)).max(0) as usize;
        let mut out = Vec::with_capacity(filled);
        for hkl in handles.into_iter().take(filled) {
            let lcid = (hkl.0 as usize & 0xFFFF) as u32;
            let mut name = [0u16; 85];
            let len = usize::try_from(LCIDToLocaleName(lcid, Some(&mut name), 0)).unwrap_or(0);
            let full = if len > 1 {
                String::from_utf16_lossy(&name[..len - 1])
            } else {
                format!("{lcid:#x}")
            };
            let code = full.split('-').next().unwrap_or("").to_uppercase();
            let code = if code.is_empty() {
                "??".to_owned()
            } else {
                code
            };
            // The picker shows the language as the user sees it in Windows
            // ("中文(简体)"), not the raw locale tag ("zh-CN").
            let mut display = [0u16; 128];
            let shown = GetLocaleInfoW(lcid, LOCALE_SLOCALIZEDDISPLAYNAME, Some(&mut display));
            let display_len = usize::try_from(shown).unwrap_or(0);
            let name = if display_len > 1 {
                String::from_utf16_lossy(&display[..display_len - 1])
            } else {
                full
            };
            out.push(InputLayout {
                handle: hkl.0 as usize,
                code,
                name,
            });
        }
        out
    }
}

/// Enumerate enabled TSF input method profiles for the installed keyboard
/// languages. The returned descriptions come from the registered IMEs.
#[must_use]
pub fn input_method_profiles() -> Vec<InputMethodProfile> {
    // TSF may synchronously call its service while enumerating profiles. Keep
    // COM off Winova's STA UI thread so the language flyout cannot freeze.
    std::thread::spawn(enumerate_input_method_profiles)
        .join()
        .unwrap_or_default()
}

fn enumerate_input_method_profiles() -> Vec<InputMethodProfile> {
    use std::collections::HashSet;
    use windows::Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::TextServices::{
            CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfiles, TF_LANGUAGEPROFILE,
        },
    };

    // This may be called on a UI thread that has already initialized COM with
    // another apartment model. RPC_E_CHANGED_MODE means COM is still usable;
    // only balance CoUninitialize when this call initialized it.
    // SAFETY: COM initialization and read-only TSF profile enumeration.
    // TSF objects are STA, so use `COINIT_APARTMENTTHREADED`.
    unsafe {
        let initialized =
            CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).is_ok();
        let _ = COINIT_MULTITHREADED;
        let result = (|| {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                    .ok()?;
            let mut seen_langids = HashSet::new();
            let mut langids = Vec::new();
            for layout in input_layouts() {
                let langid = (layout.handle & 0xffff) as u16;
                if seen_langids.insert(langid) {
                    langids.push(langid);
                }
            }
            let mut out = Vec::new();
            for langid in langids {
                let Ok(enumerator) = profiles.EnumLanguageProfiles(langid) else {
                    continue;
                };
                loop {
                    let mut profile = TF_LANGUAGEPROFILE::default();
                    let mut fetched = 0;
                    if enumerator
                        .Next(std::slice::from_mut(&mut profile), &mut fetched)
                        .is_err()
                        || fetched == 0
                    {
                        break;
                    }
                    if !profiles
                        .IsEnabledLanguageProfile(&profile.clsid, langid, &profile.guidProfile)
                        .map(|enabled| enabled.as_bool())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let name = profiles
                        .GetLanguageProfileDescription(&profile.clsid, langid, &profile.guidProfile)
                        .map(|name| name.to_string())
                        .unwrap_or_default();
                    if !name.is_empty() {
                        let mut active_langid = 0;
                        let mut active_profile = windows::core::GUID::zeroed();
                        let active = profiles
                            .GetActiveLanguageProfile(
                                &profile.clsid,
                                &mut active_langid,
                                &mut active_profile,
                            )
                            .is_ok()
                            && active_langid == langid
                            && active_profile == profile.guidProfile;
                        out.push(InputMethodProfile {
                            langid,
                            clsid: profile.clsid,
                            profile: profile.guidProfile,
                            name,
                            active,
                        });
                    }
                }
            }
            Some(out)
        })()
        .unwrap_or_default();
        if initialized {
            CoUninitialize();
        }
        result
    }
}

/// Activate a registered TSF input method for the current Windows session.
#[must_use]
pub fn activate_input_method(profile: &InputMethodProfile) -> bool {
    let profile = profile.clone();
    std::thread::spawn(move || activate_input_method_worker(&profile))
        .join()
        .unwrap_or(false)
}

/// Activate a keyboard layout (`HKL`) across the current Windows session via
/// `ITfInputProcessorProfileMgr::ActivateProfile`.
#[must_use]
pub fn activate_keyboard_layout_session(hkl: usize) -> bool {
    std::thread::spawn(move || activate_keyboard_layout_worker(hkl))
        .join()
        .unwrap_or(false)
}

fn activate_keyboard_layout_worker(hkl: usize) -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::TextServices::{
        CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr,
        TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE, TF_IPPMF_FORSESSION, TF_PROFILETYPE_KEYBOARDLAYOUT,
    };
    use windows::core::GUID;

    // SAFETY: STA COM initialization and session-wide TSF profile activation.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let activated = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .and_then(|mgr| {
            mgr.ActivateProfile(
                TF_PROFILETYPE_KEYBOARDLAYOUT,
                (hkl & 0xFFFF) as u16,
                &GUID::zeroed(),
                &GUID::zeroed(),
                HKL(hkl as *mut _),
                TF_IPPMF_FORSESSION | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )
        })
        .is_ok();
        if initialized {
            CoUninitialize();
        }
        activated
    }
}

fn activate_input_method_worker(profile: &InputMethodProfile) -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::TextServices::{
        CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, ITfInputProcessorProfiles,
        TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE, TF_IPPMF_FORSESSION, TF_PROFILETYPE_INPUTPROCESSOR,
    };
    // SAFETY: STA COM initialization and session-wide TSF profile activation.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let mgr_ok = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .and_then(|mgr| {
            mgr.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                profile.langid,
                &profile.clsid,
                &profile.profile,
                HKL::default(),
                TF_IPPMF_FORSESSION | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )
        })
        .is_ok();
        let activated = if mgr_ok {
            true
        } else {
            CoCreateInstance::<_, ITfInputProcessorProfiles>(
                &CLSID_TF_InputProcessorProfiles,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .and_then(|profiles| {
                profiles.ActivateLanguageProfile(&profile.clsid, profile.langid, &profile.profile)
            })
            .is_ok()
        };
        if initialized {
            CoUninitialize();
        }
        activated
    }
}

/// Restores foreground to `target`'s root window (best-effort) and posts
/// `WM_INPUTLANGCHANGEREQUEST` to both the focused child and root ancestor.
fn post_input_lang_request(target: HWND, hkl: usize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, PostMessageW, SetForegroundWindow, WM_INPUTLANGCHANGEREQUEST,
    };
    const INPUTLANGCHANGE_SYSCHARSET: usize = 0x0001;
    if target.is_invalid() {
        return false;
    }
    // SAFETY: read-only ancestor query, best-effort foreground return, and
    // documented message post.
    unsafe {
        let root = GetAncestor(target, GA_ROOT);
        if !root.is_invalid() {
            let _ = SetForegroundWindow(root);
        }
        let child_ok = PostMessageW(
            Some(target),
            WM_INPUTLANGCHANGEREQUEST,
            WPARAM(INPUTLANGCHANGE_SYSCHARSET),
            LPARAM(hkl as isize),
        )
        .is_ok();
        let root_ok = if !root.is_invalid() && root != target {
            PostMessageW(
                Some(root),
                WM_INPUTLANGCHANGEREQUEST,
                WPARAM(INPUTLANGCHANGE_SYSCHARSET),
                LPARAM(hkl as isize),
            )
            .is_ok()
        } else {
            false
        };
        child_ok || root_ok
    }
}

/// Activates a TSF IME profile session-wide and notifies `target` so the
/// switched input method applies immediately to the window the user was in.
#[must_use]
pub fn activate_input_method_on(
    target: HWND,
    profile: &InputMethodProfile,
    matching_hkl: Option<usize>,
) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, SetForegroundWindow};
    if !target.is_invalid() {
        // SAFETY: return focus to the app the user was typing in before activation.
        unsafe {
            let root = GetAncestor(target, GA_ROOT);
            if !root.is_invalid() {
                let _ = SetForegroundWindow(root);
            }
        }
    }
    let activated = activate_input_method(profile);
    if let Some(hkl) = matching_hkl {
        let _ = post_input_lang_request(target, hkl);
    }
    activated
}

/// The input layout handle of the window in front.
#[must_use]
pub fn current_input_layout() -> Option<usize> {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::GetKeyboardLayout, WindowsAndMessaging::GetWindowThreadProcessId,
    };
    // Use the app the user was typing in before opening Winova's modal menu.
    // Querying the foreground now would read Winova's own menu thread and mark
    // its layout as selected, even when the target app uses a different IME.
    let target = last_typed_window();
    if target.is_invalid() {
        return None;
    }
    // SAFETY: read-only queries on the remembered target window/thread.
    unsafe {
        let thread = GetWindowThreadProcessId(target, None);
        if thread == 0 {
            return None;
        }
        Some(GetKeyboardLayout(thread).0 as usize)
    }
}

/// The most recent foreground window that was not one of ours — the window
/// the user was actually typing in before opening the menu bar. The language
/// picker switches the IME on this window, not on the menu bar.
static LAST_TYPED_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Remember `window` as the last app the user worked in. Called from the
/// foreground hook; our own windows are filtered out by the caller.
pub fn remember_typed_window(window: HWND) {
    LAST_TYPED_WINDOW.store(window.0 as usize, std::sync::atomic::Ordering::Relaxed);
}

/// The window the language picker should apply the IME change to.
#[must_use]
pub fn last_typed_window() -> HWND {
    use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GetWindowThreadProcessId};
    let window = HWND(LAST_TYPED_WINDOW.load(std::sync::atomic::Ordering::Relaxed) as *mut _);
    if window.is_invalid() {
        return window;
    }
    // WM_INPUTLANGCHANGEREQUEST is delivered to the focused window, which is
    // often an edit control inside the foreground top-level window. Sending it
    // only to the frame can appear to succeed while the active IME stays put.
    // SAFETY: Queries the remembered app's GUI thread and fills a sized struct.
    unsafe {
        let thread = GetWindowThreadProcessId(window, None);
        if thread == 0 {
            return window;
        }
        let mut info = windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO {
            cbSize: size_of::<windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndFocus.is_invalid() {
            return info.hwndFocus;
        }
    }
    window
}

/// Switch the input layout of `target` to `hkl`.
///
/// `WM_INPUTLANGCHANGEREQUEST` is how Windows itself switches when the user
/// picks a language from the taskbar: it is delivered to the target window's
/// thread, which then re-creates its IME context. Posting it avoids touching
/// our own thread's layout.
#[must_use]
pub fn switch_input_layout(target: HWND, hkl: usize) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{ActivateKeyboardLayout, KLF_SETFORPROCESS};
    let session_ok = activate_keyboard_layout_session(hkl);
    // SAFETY: Updates this process's layout handle as well.
    unsafe {
        let _ = ActivateKeyboardLayout(HKL(hkl as *mut _), KLF_SETFORPROCESS);
    }
    let posted_ok = post_input_lang_request(target, hkl);
    session_ok || posted_ok
}

/// `true` on Windows 11 (build 22000 or later), `false` on Windows 10.
/// Read once: the version does not change while the dock runs.
#[must_use]
pub fn is_windows_11() -> bool {
    static WINDOWS_11: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WINDOWS_11.get_or_init(|| windows_build().is_none_or(|build| build >= 22000))
}

/// The Windows build number, e.g. 26100. Windows reports "10.0" for both
/// Windows 10 and 11; only the build tells them apart.
fn windows_build() -> Option<u32> {
    let mut buffer = [0u16; 16];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `buffer` and `size` describe a valid buffer for the string.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).parse().ok()
}

/// A DWORD from the user's personalization settings.
/// The accent color chosen in Settings → Personalization → Colors, as
/// red, green and blue.
#[must_use]
pub fn accent_color() -> Option<[u8; 3]> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    // Stored as 0xAABBGGRR.
    let [r, g, b, _] = value.to_le_bytes();
    Some([r, g, b])
}

pub(crate) fn personalize(name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .is_ok()
    .then_some(value)
}

/// Monitor bounds, work area, and scale in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    /// Full-screen bounds.
    pub screen: RECT,
    /// The monitor handle DXGI names its output by.
    pub handle: isize,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    /// 1.0 = 96 DPI (100%).
    pub scale: f32,
}

/// Primary monitor. `None` only if Windows cannot describe it.
#[must_use]
pub fn primary_monitor() -> Option<Monitor> {
    // SAFETY: Read-only queries using correctly sized structures.
    unsafe {
        let handle = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(handle, &mut info).as_bool() {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // Fall back to 96 DPI.
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        Some(Monitor {
            screen: info.rcMonitor,
            handle: handle.0 as isize,
            work_left: info.rcWork.left,
            work_top: info.rcWork.top,
            work_right: info.rcWork.right,
            work_bottom: info.rcWork.bottom,
            scale: dpi_x as f32 / 96.0,
        })
    }
}

/// Path to the user's Downloads folder, which may be on another drive.
#[must_use]
pub fn downloads_folder() -> Option<String> {
    // SAFETY: The returned string is copied and freed with the allocator that created it.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        path
    }
}

#[must_use]
pub fn ui_language_is_spanish() -> bool {
    const LANG_SPANISH: u16 = 0x0A;
    // SAFETY: Read-only query.
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    language & 0x3FF == LANG_SPANISH
}

#[must_use]
pub fn ui_language_is_chinese() -> bool {
    const LANG_CHINESE: u16 = 0x04;
    // SAFETY: Read-only query.
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    language & 0x3FF == LANG_CHINESE
}

/// A family name to look for, and whether the enumeration has seen it.
struct FamilySearch<'a> {
    want: &'a str,
    found: bool,
}

/// Stops the enumeration on the first match, continues otherwise.
unsafe extern "system" fn visit_family(
    logfont: *const windows::Win32::Graphics::Gdi::LOGFONTW,
    _metric: *const windows::Win32::Graphics::Gdi::TEXTMETRICW,
    _kind: u32,
    param: windows::Win32::Foundation::LPARAM,
) -> i32 {
    if logfont.is_null() {
        return 0;
    }
    // SAFETY: Windows hands us a live LOGFONTW for the duration of the call;
    // the search it points at outlives the enumeration.
    let search = unsafe { &mut *(param.0 as *mut FamilySearch) };
    let name: Vec<u16> = unsafe { (*logfont).lfFaceName }
        .iter()
        .take_while(|&&unit| unit != 0)
        .copied()
        .collect();
    if String::from_utf16_lossy(&name).eq_ignore_ascii_case(search.want) {
        search.found = true;
        return 0;
    }
    1
}

/// Whether a font family is installed under the name an application asks for.
///
/// `CreateTextFormat` never fails for a missing family — it quietly substitutes
/// the default — so the only way to know a family is really there is to ask the
/// font enumeration.
#[must_use]
pub fn has_font_family(family: &str) -> bool {
    use windows::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC,
    };
    let mut search = FamilySearch {
        want: family,
        found: false,
    };
    // An empty face name with the default charset lists every family.
    let logfont = LOGFONTW {
        lfCharSet: DEFAULT_CHARSET,
        ..Default::default()
    };
    // SAFETY: The DC is released below, the logfont and the search outlive the
    // enumeration, and the callback only reads what Windows passes it.
    unsafe {
        let dc = GetDC(None);
        EnumFontFamiliesExW(
            dc,
            &logfont,
            Some(visit_family),
            windows::Win32::Foundation::LPARAM(&raw mut search as isize),
            0,
        );
        ReleaseDC(None, dc);
    }
    search.found
}

/// Set from the dock's own setting (see `Config::reduce_motion`).
static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The dock's "reduce animation effects" switch. Every transition checks it
/// through `motion_enabled`, so one setting turns all of them off.
pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[must_use]
pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the shell may draw its own transitions: only its own switch decides.
///
/// It deliberately ignores the Windows "Animation effects" flag. That flag
/// belongs to the system UI the shell is replacing, and it is also the switch a
/// user turns off to stop DWM from double-animating every window. Inheriting it
/// would silence the dock's genie, the window switcher and the widgets at the
/// same moment — the opposite of what they asked for. Motion sickness is still
/// covered: `Config::reduce_motion` turns every shell transition off on its own.
#[must_use]
pub fn motion_enabled() -> bool {
    !reduce_motion()
}

/// `false` if the user turned off "Animation effects" in Windows settings.
#[must_use]
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL::from(true);
    // SAFETY: `enabled` is a valid BOOL the call writes to.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            Default::default(),
        );
    }
    enabled.as_bool()
}

/// Enables or disables the DWM transitions (minimize, maximize, close
/// animations) of one window. It works across processes.
pub fn set_window_transitions(hwnd: isize, enabled: bool) {
    let disabled = BOOL::from(!enabled);
    // SAFETY: The value outlives the call; a window that has closed makes it fail harmlessly.
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            windows::Win32::Foundation::HWND(hwnd as *mut _),
            windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const disabled).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
}

/// Battery state, or `None` on a computer without a battery.
#[must_use]
pub fn battery() -> Option<Battery> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    (status.BatteryFlag & NO_BATTERY == 0
        && status.BatteryFlag != UNKNOWN
        && status.BatteryLifePercent <= 100)
        .then_some(Battery {
            percent: status.BatteryLifePercent,
            charging: status.ACLineStatus == 1,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayClock {
    /// Follow Windows local time & timezone.
    System,
    /// Display UTC + fixed timezone offset in minutes (-720..=840).
    UtcOffsetMinutes(i32),
    /// Display UTC + custom minute delta (computed from user-picked wall time).
    CustomDeltaMinutes(i64),
}

// 0 = System, 1 = UtcOffsetMinutes, 2 = CustomDeltaMinutes
static CLOCK_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static CLOCK_OFFSET_MINUTES: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(0);

pub fn set_display_clock(clock: DisplayClock) {
    match clock {
        DisplayClock::System => {
            CLOCK_MODE.store(0, Ordering::Release);
            CLOCK_OFFSET_MINUTES.store(0, Ordering::Release);
        }
        DisplayClock::UtcOffsetMinutes(mins) => {
            CLOCK_OFFSET_MINUTES.store(i64::from(mins), Ordering::Release);
            CLOCK_MODE.store(1, Ordering::Release);
        }
        DisplayClock::CustomDeltaMinutes(mins) => {
            CLOCK_OFFSET_MINUTES.store(mins, Ordering::Release);
            CLOCK_MODE.store(2, Ordering::Release);
        }
    }
}

/// Shifts `base` by `delta_minutes` using Win32 `FILETIME` 100-ns ticks so
/// month lengths, leap years, and negative offsets are always exact.
pub fn shift_system_time(
    base: windows::Win32::Foundation::SYSTEMTIME,
    delta_minutes: i64,
) -> windows::Win32::Foundation::SYSTEMTIME {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};
    let mut ft = FILETIME::default();
    // SAFETY: `base` is a valid SYSTEMTIME and `ft` is a local out-parameter.
    if unsafe { SystemTimeToFileTime(&base, &mut ft) }.is_err() {
        return base;
    }
    let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    let delta_ticks = delta_minutes.saturating_mul(60 * 10_000_000);
    let shifted = (ticks as i128 + delta_ticks as i128).max(0) as u64;
    let shifted_ft = FILETIME {
        dwLowDateTime: shifted as u32,
        dwHighDateTime: (shifted >> 32) as u32,
    };
    let mut out = windows::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: `shifted_ft` is non-negative and `out` is a local out-parameter.
    if unsafe { FileTimeToSystemTime(&shifted_ft, &mut out) }.is_ok() {
        out
    } else {
        base
    }
}

/// Current wall-clock `SYSTEMTIME` honoring Winova's display-clock override.
#[must_use]
pub fn display_system_time() -> windows::Win32::Foundation::SYSTEMTIME {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let mode = CLOCK_MODE.load(Ordering::Acquire);
    if mode == 0 {
        // SAFETY: Read-only Win32 query.
        return unsafe { GetLocalTime() };
    }
    let offset = CLOCK_OFFSET_MINUTES.load(Ordering::Acquire);
    // SAFETY: Read-only Win32 query.
    let utc = unsafe { GetSystemTime() };
    shift_system_time(utc, offset)
}

/// `(year, month, day, hour, minute, second)` from [`display_system_time`].
#[must_use]
pub fn display_parts() -> (i32, u32, u32, u32, u32, u32) {
    let st = display_system_time();
    (
        i32::from(st.wYear),
        u32::from(st.wMonth),
        u32::from(st.wDay),
        u32::from(st.wHour),
        u32::from(st.wMinute),
        u32::from(st.wSecond),
    )
}

/// Current date and time in the regional format of the user, e.g. "vie 13 nov  19:42".
#[must_use]
pub fn clock_text() -> String {
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    let mut date = [0u16; 64];
    let mut time = [0u16; 32];
    let st = display_system_time();
    // SAFETY: The buffers live for the calls, which return the length written
    // including the terminator (0 on failure).
    let (date_len, time_len) = unsafe {
        (
            GetDateFormatEx(
                None,
                Default::default(),
                Some(&st),
                if ui_language_is_chinese() {
                    w!("M月d日 ddd")
                } else {
                    w!("ddd d MMM")
                },
                Some(&mut date),
                None,
            ),
            GetTimeFormatEx(
                None,
                TIME_NOSECONDS,
                Some(&st),
                None,
                Some(&mut time),
            ),
        )
    };
    let text =
        |buffer: &[u16], len: i32| String::from_utf16_lossy(&buffer[..(len - 1).max(0) as usize]);
    format!("{}  {}", text(&date, date_len), text(&time, time_len))
}

/// Returns `true` when Windows' current user UI language is Simplified Chinese
/// (`0x0804` zh-CN) or Traditional Chinese (`0x0404`/`0x0C04`/`0x1004`/`0x1404`).
#[must_use]
pub fn system_is_zh_cn() -> bool {
    // SAFETY: Pure read-only Windows locale query.
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    (lang & 0x03FF) == 0x0004
}

#[cfg(test)]
mod display_clock_tests {
    use super::shift_system_time;
    use windows::Win32::Foundation::SYSTEMTIME;

    fn st(y: u16, m: u16, d: u16, h: u16, min: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: y,
            wMonth: m,
            wDay: d,
            wHour: h,
            wMinute: min,
            wSecond: 0,
            wMilliseconds: 0,
            wDayOfWeek: 0,
        }
    }

    #[test]
    fn shift_crosses_year_end_and_new_year() {
        let fwd = shift_system_time(st(2026, 12, 31, 23, 30), 60);
        assert_eq!((fwd.wYear, fwd.wMonth, fwd.wDay, fwd.wHour, fwd.wMinute), (2027, 1, 1, 0, 30));
        let back = shift_system_time(st(2026, 1, 1, 0, 30), -60);
        assert_eq!((back.wYear, back.wMonth, back.wDay, back.wHour, back.wMinute), (2025, 12, 31, 23, 30));
    }

    #[test]
    fn shift_half_hour_timezone_is_exact() {
        let half = shift_system_time(st(2026, 3, 1, 0, 0), 330);
        assert_eq!((half.wYear, half.wMonth, half.wDay, half.wHour, half.wMinute), (2026, 3, 1, 5, 30));
    }
}
