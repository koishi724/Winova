//! Zero-dependency sound & ringtone engine for Winova.
//!
//! Embeds 6 original royalty-free 44.1kHz 16-bit mono PCM WAV assets and plays
//! them asynchronously via `winmm.dll` (`PlaySoundW`) with software PCM volume
//! scaling (0–100%), plus `mciSendStringW` fallback for custom `.mp3` ringtones.

use std::path::Path;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

const WAV_AURORA_RING: &[u8] = include_bytes!("../../../assets/sounds/aurora_ring.wav");
const WAV_MARIMBA_RING: &[u8] = include_bytes!("../../../assets/sounds/marimba_ring.wav");
const WAV_CRYSTAL_RING: &[u8] = include_bytes!("../../../assets/sounds/crystal_ring.wav");
const WAV_OTP_CHIME: &[u8] = include_bytes!("../../../assets/sounds/otp_chime.wav");
const WAV_AI_DONE: &[u8] = include_bytes!("../../../assets/sounds/ai_done.wav");
const WAV_DROP_POP: &[u8] = include_bytes!("../../../assets/sounds/drop_pop.wav");

const SND_SYNC: u32 = 0x0000;
const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;
const SND_LOOP: u32 = 0x0008;
const SND_PURGE: u32 = 0x0040;

const MCI_ALIAS: &str = "winova_ring";

#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(psz_sound: *const u16, hmod: *mut core::ffi::c_void, fdw_sound: u32) -> i32;
    fn mciSendStringW(
        lpsz_command: *const u16,
        lpsz_return_string: *mut u16,
        cch_return: u32,
        hwnd_callback: *mut core::ffi::c_void,
    ) -> u32;
}

static ACTIVE_WAV: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static RING_LOOPING: AtomicBool = AtomicBool::new(false);
static MCI_OPEN: AtomicBool = AtomicBool::new(false);

/// Short UI/notification sound events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundEvent {
    SmsOtp,
    AiDone,
    DropDone,
}

/// Resolves a preset ringtone name to its embedded WAV bytes.
#[must_use]
pub fn resolve_ringtone_preset(preset: &str) -> &'static [u8] {
    match preset.trim().to_ascii_lowercase().as_str() {
        "marimba" | "marimba_ring" => WAV_MARIMBA_RING,
        "crystal" | "crystal_ring" => WAV_CRYSTAL_RING,
        _ => WAV_AURORA_RING,
    }
}

/// Resolves a short sound event to its embedded WAV bytes.
#[must_use]
pub fn event_wav_bytes(event: SoundEvent) -> &'static [u8] {
    match event {
        SoundEvent::SmsOtp => WAV_OTP_CHIME,
        SoundEvent::AiDone => WAV_AI_DONE,
        SoundEvent::DropDone => WAV_DROP_POP,
    }
}

/// Scales 16-bit signed little-endian PCM WAV data by `volume` (`0..=100`).
/// Returns a new WAV byte vector with the header intact.
#[must_use]
pub fn scale_wav_volume(wav: &[u8], volume: u8) -> Vec<u8> {
    let mut out = wav.to_vec();
    let vol = volume.min(100);
    if vol == 100 || out.len() < 44 || &out[0..4] != b"RIFF" || &out[8..12] != b"WAVE" {
        return out;
    }

    // Locate the `data` subchunk safely (handles non-44-byte headers too).
    let mut pos = 12usize;
    while pos + 8 <= out.len() {
        let chunk_id = &out[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            out[pos + 4],
            out[pos + 5],
            out[pos + 6],
            out[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        if chunk_id == b"data" {
            let data_end = data_start.saturating_add(chunk_size).min(out.len());
            let scale = f32::from(vol) / 100.0;
            let mut i = data_start;
            while i + 1 < data_end {
                let sample = i16::from_le_bytes([out[i], out[i + 1]]);
                let scaled = (f32::from(sample) * scale)
                    .round()
                    .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
                let bytes = scaled.to_le_bytes();
                out[i] = bytes[0];
                out[i + 1] = bytes[1];
                i += 2;
            }
            break;
        }
        // Chunks are word-aligned (even size).
        pos = data_start.saturating_add(chunk_size + (chunk_size & 1));
    }
    out
}

/// Plays a short one-shot notification sound asynchronously.
/// Does nothing if disabled, volume is 0, or a looping incoming-call ringtone is active.
pub fn play_event(event: SoundEvent, enabled: bool, volume: u8) {
    if !enabled || volume == 0 || RING_LOOPING.load(Ordering::Acquire) {
        return;
    }
    let wav = scale_wav_volume(event_wav_bytes(event), volume);
    play_wav_buffer(wav, false);
}

/// Plays a single non-looping preview of the selected ringtone or custom audio file.
pub fn preview_ringtone(preset: &str, custom_path: &str, volume: u8) {
    stop_ringtone();
    if volume == 0 {
        return;
    }
    play_ringtone_inner(preset, custom_path, volume, false);
}

/// Starts looping the selected ringtone or custom audio file for an incoming call.
pub fn start_ringtone_loop(preset: &str, custom_path: &str, volume: u8) {
    stop_ringtone();
    if volume == 0 {
        return;
    }
    RING_LOOPING.store(true, Ordering::Release);
    play_ringtone_inner(preset, custom_path, volume, true);
}

/// Stops any active looping ringtone or preview immediately.
pub fn stop_ringtone() {
    RING_LOOPING.store(false, Ordering::Release);
    // SAFETY: `SND_PURGE` stops asynchronous playback owned by this process.
    unsafe {
        let _ = PlaySoundW(core::ptr::null(), core::ptr::null_mut(), SND_PURGE);
    }
    if MCI_OPEN.swap(false, Ordering::AcqRel) {
        mci_cmd(&format!("stop {MCI_ALIAS}"));
        mci_cmd(&format!("close {MCI_ALIAS}"));
    }
}

fn play_ringtone_inner(preset: &str, custom_path: &str, volume: u8, looping: bool) {
    let trimmed = custom_path.trim();
    if !trimmed.is_empty() {
        let path = Path::new(trimmed);
        if path.is_file() {
            let is_wav = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
            if is_wav {
                if let Ok(raw) = std::fs::read(path) {
                    let scaled = scale_wav_volume(&raw, volume);
                    play_wav_buffer(scaled, looping);
                    return;
                }
            } else {
                play_mci_file(trimmed, volume, looping);
                return;
            }
        }
    }
    let scaled = scale_wav_volume(resolve_ringtone_preset(preset), volume);
    play_wav_buffer(scaled, looping);
}

fn play_wav_buffer(buf: Vec<u8>, looping: bool) {
    let mut flags = SND_MEMORY | SND_ASYNC | SND_NODEFAULT;
    if looping {
        flags |= SND_LOOP;
    } else {
        let _ = SND_SYNC;
    }
    // Keep the buffer alive while `PlaySoundW` reads from it asynchronously.
    let mut guard = match ACTIVE_WAV.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    // Stop previous sound before replacing the backing buffer.
    unsafe {
        let _ = PlaySoundW(core::ptr::null(), core::ptr::null_mut(), SND_PURGE);
    }
    *guard = buf;
    let ptr = guard.as_ptr().cast::<u16>();
    // SAFETY: `guard` keeps the WAV bytes alive until the next purge/replacement.
    unsafe {
        let _ = PlaySoundW(ptr, core::ptr::null_mut(), flags);
    }
}

fn play_mci_file(path: &str, volume: u8, looping: bool) {
    let safe_path = path.replace('"', "");
    let open_cmd = format!("open \"{safe_path}\" type mpegvideo alias {MCI_ALIAS}");
    if mci_cmd(&open_cmd) != 0 {
        return;
    }
    MCI_OPEN.store(true, Ordering::Release);
    let mci_vol = u32::from(volume.min(100)) * 10;
    let _ = mci_cmd(&format!("setaudio {MCI_ALIAS} volume to {mci_vol}"));
    let play_cmd = if looping {
        format!("play {MCI_ALIAS} repeat")
    } else {
        format!("play {MCI_ALIAS}")
    };
    let _ = mci_cmd(&play_cmd);
}

fn mci_cmd(cmd: &str) -> u32 {
    let wide: Vec<u16> = cmd.encode_utf16().chain(core::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16.
    unsafe { mciSendStringW(wide.as_ptr(), core::ptr::null_mut(), 0, core::ptr::null_mut()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_pcm_samples(wav: &[u8]) -> Vec<i16> {
        let data = &wav[44..];
        data.chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    #[test]
    fn embedded_wav_headers_are_valid_44k_16bit_mono() {
        for (name, wav) in [
            ("aurora_ring", WAV_AURORA_RING),
            ("marimba_ring", WAV_MARIMBA_RING),
            ("crystal_ring", WAV_CRYSTAL_RING),
            ("otp_chime", WAV_OTP_CHIME),
            ("ai_done", WAV_AI_DONE),
            ("drop_pop", WAV_DROP_POP),
        ] {
            assert!(wav.len() > 44, "{name} too short");
            assert_eq!(&wav[0..4], b"RIFF", "{name} missing RIFF");
            assert_eq!(&wav[8..12], b"WAVE", "{name} missing WAVE");
            let channels = u16::from_le_bytes([wav[22], wav[23]]);
            let sample_rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
            let bits = u16::from_le_bytes([wav[34], wav[35]]);
            assert_eq!(channels, 1, "{name} must be mono");
            assert_eq!(sample_rate, 44100, "{name} must be 44.1kHz");
            assert_eq!(bits, 16, "{name} must be 16-bit");
        }
    }

    #[test]
    fn scale_wav_volume_zero_half_full() {
        let orig = first_pcm_samples(WAV_DROP_POP);
        assert!(orig.iter().any(|&s| s.abs() > 1000));

        let silent = scale_wav_volume(WAV_DROP_POP, 0);
        assert!(first_pcm_samples(&silent).iter().all(|&s| s == 0));

        let half = scale_wav_volume(WAV_DROP_POP, 50);
        for (o, h) in orig.iter().zip(first_pcm_samples(&half).iter()) {
            let expected = (f32::from(*o) * 0.5).round() as i16;
            assert!((i32::from(*h) - i32::from(expected)).abs() <= 1);
        }

        let full = scale_wav_volume(WAV_DROP_POP, 100);
        assert_eq!(full, WAV_DROP_POP);
    }

    #[test]
    fn ringtone_preset_resolution_handles_aliases_and_fallback() {
        assert_eq!(resolve_ringtone_preset("aurora"), WAV_AURORA_RING);
        assert_eq!(resolve_ringtone_preset("aurora_ring"), WAV_AURORA_RING);
        assert_eq!(resolve_ringtone_preset("marimba"), WAV_MARIMBA_RING);
        assert_eq!(resolve_ringtone_preset("MARIMBA_RING"), WAV_MARIMBA_RING);
        assert_eq!(resolve_ringtone_preset("crystal"), WAV_CRYSTAL_RING);
        assert_eq!(resolve_ringtone_preset("unknown"), WAV_AURORA_RING);
    }
}
