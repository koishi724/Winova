//! Symbols baked from open icon sets, 64×64 premultiplied BGRA.
//!
//! One library per glyph, one weight, one size — the menu bar, the menus and
//! anything else that draws a symbol all read from here, so a printer in a menu
//! and a speaker in the bar carry the same ink. Baked by
//! `scripts/bake-symbols.py`; see `assets/symbols/README.md` for the sources,
//! the licence of each set and how the weight is tuned.
//!
//! Sources: Iconoir (ISC) for mute / volume / network / search /
//! Task View / Widgets / privacy / overflow / printer, Tabler (MIT) for the
//! settings sliders and the menu's submenu chevron, Phosphor (MIT) for the
//! language glyph. The `_w` files are white (dark bar), `_b` black (light bar);
//! the theme picks one.
//!
//! The hidden-icons chevron is still baked (`chevron_{w,b}.bin`) but no longer
//! read: the bar dropped that button.

/// The submenu chevron: Tabler `chevron-right` at stroke 2.4, so it reads
/// narrow, tall and heavy beside the label, unlike the wide light angle the
/// Segoe Fluent font drew.
pub const DISCLOSURE_W: &[u8] = include_bytes!("../assets/symbols/disclosure_w.bin");
pub const DISCLOSURE_B: &[u8] = include_bytes!("../assets/symbols/disclosure_b.bin");
pub const LANG_W: &[u8] = include_bytes!("../assets/symbols/lang_w.bin");
pub const LANG_B: &[u8] = include_bytes!("../assets/symbols/lang_b.bin");
pub const MUTE_W: &[u8] = include_bytes!("../assets/symbols/mute_w.bin");
pub const MUTE_B: &[u8] = include_bytes!("../assets/symbols/mute_b.bin");
pub const VOLUME_LOW_W: &[u8] = include_bytes!("../assets/symbols/volume_low_w.bin");
pub const VOLUME_LOW_B: &[u8] = include_bytes!("../assets/symbols/volume_low_b.bin");
pub const VOLUME_HIGH_W: &[u8] = include_bytes!("../assets/symbols/volume_high_w.bin");
pub const VOLUME_HIGH_B: &[u8] = include_bytes!("../assets/symbols/volume_high_b.bin");
pub const NET_W: &[u8] = include_bytes!("../assets/symbols/net_w.bin");
pub const NET_B: &[u8] = include_bytes!("../assets/symbols/net_b.bin");
pub const NET_OFF_W: &[u8] = include_bytes!("../assets/symbols/net_off_w.bin");
pub const NET_OFF_B: &[u8] = include_bytes!("../assets/symbols/net_off_b.bin");
pub const ETHERNET_W: &[u8] = include_bytes!("../assets/symbols/ethernet_w.bin");
pub const ETHERNET_B: &[u8] = include_bytes!("../assets/symbols/ethernet_b.bin");
pub const SEARCH_W: &[u8] = include_bytes!("../assets/symbols/search_w.bin");
pub const SEARCH_B: &[u8] = include_bytes!("../assets/symbols/search_b.bin");
pub const SETTINGS_W: &[u8] = include_bytes!("../assets/symbols/settings_w.bin");
pub const SETTINGS_B: &[u8] = include_bytes!("../assets/symbols/settings_b.bin");
pub const TASKVIEW_W: &[u8] = include_bytes!("../assets/symbols/taskview_w.bin");
pub const TASKVIEW_B: &[u8] = include_bytes!("../assets/symbols/taskview_b.bin");
pub const WIDGETS_W: &[u8] = include_bytes!("../assets/symbols/widgets_w.bin");
pub const WIDGETS_B: &[u8] = include_bytes!("../assets/symbols/widgets_b.bin");
pub const MIC_W: &[u8] = include_bytes!("../assets/symbols/mic_w.bin");
pub const MIC_B: &[u8] = include_bytes!("../assets/symbols/mic_b.bin");
pub const CAMERA_W: &[u8] = include_bytes!("../assets/symbols/camera_w.bin");
pub const CAMERA_B: &[u8] = include_bytes!("../assets/symbols/camera_b.bin");
pub const OVERFLOW_W: &[u8] = include_bytes!("../assets/symbols/overflow_w.bin");
pub const OVERFLOW_B: &[u8] = include_bytes!("../assets/symbols/overflow_b.bin");

/// The file menu's print row. Replaced a Segoe Fluent font glyph in 2026-11-24:
/// the font draws a hairline lighter than the symbols beside it.
pub const PRINTER_W: &[u8] = include_bytes!("../assets/symbols/printer_w.bin");
pub const PRINTER_B: &[u8] = include_bytes!("../assets/symbols/printer_b.bin");

/// The control centre's own set, baked 2026-11-25 from the same libraries and
/// at the same weights as the bar's: a module's glyph and the bar's glyph have
/// to read as one icon set.
pub const WIFI_W: &[u8] = NET_W;
pub const WIFI_B: &[u8] = NET_B;
pub const BLUETOOTH_W: &[u8] = include_bytes!("../assets/symbols/bluetooth_w.bin");
pub const BLUETOOTH_B: &[u8] = include_bytes!("../assets/symbols/bluetooth_b.bin");
pub const SHARE_W: &[u8] = include_bytes!("../assets/symbols/share_w.bin");
pub const SHARE_B: &[u8] = include_bytes!("../assets/symbols/share_b.bin");
pub const MOON_W: &[u8] = include_bytes!("../assets/symbols/moon_w.bin");
pub const MOON_B: &[u8] = include_bytes!("../assets/symbols/moon_b.bin");
pub const DISPLAY_W: &[u8] = include_bytes!("../assets/symbols/display_w.bin");
pub const DISPLAY_B: &[u8] = include_bytes!("../assets/symbols/display_b.bin");
pub const CALC_W: &[u8] = include_bytes!("../assets/symbols/calculator_w.bin");
pub const CALC_B: &[u8] = include_bytes!("../assets/symbols/calculator_b.bin");
pub const TIMER_W: &[u8] = include_bytes!("../assets/symbols/timer_w.bin");
pub const TIMER_B: &[u8] = include_bytes!("../assets/symbols/timer_b.bin");
pub const SHOT_W: &[u8] = include_bytes!("../assets/symbols/screenshot_w.bin");
pub const SHOT_B: &[u8] = include_bytes!("../assets/symbols/screenshot_b.bin");
pub const NOTE_W: &[u8] = include_bytes!("../assets/symbols/note_w.bin");
pub const NOTE_B: &[u8] = include_bytes!("../assets/symbols/note_b.bin");
pub const SKIP_PREV_W: &[u8] = include_bytes!("../assets/symbols/skip_prev_w.bin");
pub const SKIP_PREV_B: &[u8] = include_bytes!("../assets/symbols/skip_prev_b.bin");
pub const SKIP_NEXT_W: &[u8] = include_bytes!("../assets/symbols/skip_next_w.bin");
pub const SKIP_NEXT_B: &[u8] = include_bytes!("../assets/symbols/skip_next_b.bin");
/// Solid transport glyphs, 2026-11-25: the outline set read as three hairlines
/// once the card was large enough to see them. Phosphor's fill builds, same
/// 256-unit box and same coverage target as the rest.
pub const SKIP_PREV_FILL_W: &[u8] = include_bytes!("../assets/symbols/skip_prev_fill_w.bin");
pub const SKIP_PREV_FILL_B: &[u8] = include_bytes!("../assets/symbols/skip_prev_fill_b.bin");
pub const SKIP_NEXT_FILL_W: &[u8] = include_bytes!("../assets/symbols/skip_next_fill_w.bin");
pub const SKIP_NEXT_FILL_B: &[u8] = include_bytes!("../assets/symbols/skip_next_fill_b.bin");
pub const PLAY_FILL_W: &[u8] = include_bytes!("../assets/symbols/play_fill_w.bin");
pub const PLAY_FILL_B: &[u8] = include_bytes!("../assets/symbols/play_fill_b.bin");
pub const PAUSE_FILL_W: &[u8] = include_bytes!("../assets/symbols/pause_fill_w.bin");
pub const PAUSE_FILL_B: &[u8] = include_bytes!("../assets/symbols/pause_fill_b.bin");
pub const CHECK_W: &[u8] = include_bytes!("../assets/symbols/check_w.bin");
pub const CHECK_B: &[u8] = include_bytes!("../assets/symbols/check_b.bin");
pub const LOCK_W: &[u8] = include_bytes!("../assets/symbols/lock_w.bin");
pub const LOCK_B: &[u8] = include_bytes!("../assets/symbols/lock_b.bin");
pub const SUN_LOW_W: &[u8] = include_bytes!("../assets/symbols/sun_low_w.bin");
pub const SUN_LOW_B: &[u8] = include_bytes!("../assets/symbols/sun_low_b.bin");
pub const SUN_HIGH_W: &[u8] = include_bytes!("../assets/symbols/sun_high_w.bin");
pub const SUN_HIGH_B: &[u8] = include_bytes!("../assets/symbols/sun_high_b.bin");
/// The brand mark: the tilted file over its bar, without the app icon's tile
/// and colours. Baked by `scripts/bake-brand-mark.py` from
/// `assets/brand/winova-app.svg`, so the bar and the icon can never drift.
pub const WINOVA_W: &[u8] = include_bytes!("../assets/symbols/winova_w.bin");
pub const WINOVA_B: &[u8] = include_bytes!("../assets/symbols/winova_b.bin");

/// Monochrome white AI agent brand marks baked at 64×64 premultiplied BGRA
/// for the pure-black Dynamic Island (LobeHub Icons MIT / Dashboard Icons MIT).
pub const AI_CLAUDE_W: &[u8] = include_bytes!("../assets/symbols/ai_claude_w.bin");
pub const AI_CODEX_W: &[u8] = include_bytes!("../assets/symbols/ai_codex_w.bin");
pub const AI_ANTIGRAVITY_W: &[u8] = include_bytes!("../assets/symbols/ai_antigravity_w.bin");
pub const AI_OPENCODE_W: &[u8] = include_bytes!("../assets/symbols/ai_opencode_w.bin");
pub const AI_WORKBUDDY_W: &[u8] = include_bytes!("../assets/symbols/ai_workbuddy_w.bin");
