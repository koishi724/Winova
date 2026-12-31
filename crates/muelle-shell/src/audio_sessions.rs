//! Per-app volume: which apps are playing on the default speakers, and
//! turning one of them up, down or off.
//!
//! An app can own several audio sessions at once (one per stream group), so
//! everything here is keyed by executable, not by session: the loudest session
//! speaks for the app, and the app only counts as muted when every one of its
//! sessions is. Inactive sessions are listed too, flagged as such, because a
//! mixer wants to offer a level for an app before it makes a sound. Session
//! objects are only valid while the app keeps the session alive, so they are
//! re-enumerated on every call instead of being cached.

use windows::{
    Win32::{
        Foundation::CloseHandle,
        Media::Audio::{
            AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
            ISimpleAudioVolume, IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        },
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    },
    core::{Interface, PWSTR},
};

/// Sessions whose executable lives here are the audio engine's own (notably
/// `audiodg.exe`) or other plumbing the user never started on purpose.
const SYSTEM32: &str = "c:\\windows\\system32\\";

/// One app, as far as the volume mixer is concerned.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// Stable identity: the lowercase executable path, or the session
    /// identifier when the path is not available.
    pub key: String,
    /// What to show the user: the file description when the executable has
    /// one, otherwise the file name without its extension.
    pub name: String,
    /// Full executable path, so the caller can load an icon. Empty when the
    /// path could not be read.
    pub exe: String,
    /// 0.0..=1.0; the highest level among this app's sessions.
    pub volume: f32,
    /// True only when every session of this app is muted.
    pub muted: bool,
    /// True when at least one of this app's sessions is still playing. Apps
    /// that are not active are still listed, so a mixer can offer to change
    /// their level before they make a sound.
    pub active: bool,
}

/// Every app with a session on the default output device, merged by
/// executable, active ones first and then by name.
///
/// Requires COM to be initialized on the calling thread.
#[must_use]
pub fn sessions() -> Vec<Session> {
    use std::collections::BTreeMap;

    let mut apps: BTreeMap<String, Session> = BTreeMap::new();
    walk(|key, exe, _pid, active, volume| {
        // SAFETY: `volume` is a live interface for this session; both calls
        // only read a scalar out of it.
        let Ok(level) = (unsafe { volume.GetMasterVolume() }) else {
            return;
        };
        let muted = unsafe { volume.GetMute() }
            .map(|flag| flag.as_bool())
            .unwrap_or(false);

        let app = apps.entry(key.to_owned()).or_insert_with(|| Session {
            key: key.to_owned(),
            name: if exe.is_empty() {
                key.to_owned()
            } else {
                crate::names::display_name(exe)
            },
            exe: exe.to_owned(),
            volume: level,
            muted,
            active,
        });
        app.volume = app.volume.max(level);
        app.muted = app.muted && muted;
        app.active = app.active || active;
    });

    let mut list: Vec<Session> = apps.into_values().collect();
    list.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.cmp(&b.name)));
    list
}

/// Sets every session of `key` to `level` (clamped to 0..=1) and unmutes it.
///
/// `false` when the app has no session on the default device any more, or when
/// Windows refused one of the writes.
#[must_use]
pub fn set_volume(key: &str, level: f32) -> bool {
    let level = level.clamp(0.0, 1.0);
    let mut found = false;
    let mut all = true;
    walk(|session_key, _, _, _, volume| {
        if session_key != key {
            return;
        }
        found = true;
        // SAFETY: `volume` is a live interface for this session; a null event
        // context means "no notification context of my own".
        unsafe {
            if volume.SetMasterVolume(level, std::ptr::null()).is_err() {
                all = false;
            }
            if volume.SetMute(false, std::ptr::null()).is_err() {
                all = false;
            }
        }
    });
    found && all
}

/// Mutes or unmutes every session of `key`.
///
/// `false` when the app has no session on the default device any more, or when
/// Windows refused one of the writes.
#[must_use]
pub fn set_mute(key: &str, muted: bool) -> bool {
    let mut found = false;
    let mut all = true;
    walk(|session_key, _, _, _, volume| {
        if session_key != key {
            return;
        }
        found = true;
        // SAFETY: `volume` is a live interface for this session; a null event
        // context means "no notification context of my own".
        if unsafe { volume.SetMute(muted, std::ptr::null()) }.is_err() {
            all = false;
        }
    });
    found && all
}

/// Every app that still owns a session on the default output device, with its
/// executable, process id and whether it is making sound right now.
///
/// This is the fallback for a player that never registers with the system
/// media transport controls. The mixer already knows about it — that is what a
/// session *is* — so an application that keeps its own player (NetEase Cloud
/// Music is the usual example) can still be named, and its window title
/// carries the track. Paused sessions are listed too: a player that has been
/// paused is still the one the user wants to see.
///
/// More than one app can be listed at once (a wallpaper engine is a common
/// one), so the caller decides which of them is the player it wants.
///
/// Requires COM to be initialized on the calling thread.
#[must_use]
pub fn players() -> Vec<(String, u32, bool)> {
    let mut players = Vec::new();
    walk(|_, exe, pid, active, _| {
        if !exe.is_empty() {
            players.push((exe.to_owned(), pid, active));
        }
    });
    players
}

/// Visits every non-system session on the default output device with its key,
/// executable path (empty when unreadable), process id, whether it is still
/// playing and its volume control.
///
/// Enumerating, resolving and releasing all happen inside this one call, so
/// nothing outlives it.
fn walk(mut visit: impl FnMut(&str, &str, u32, bool, &ISimpleAudioVolume)) {
    // SAFETY: COM is initialized on this thread (the dock's UI thread) and
    // every interface and string obtained here is released before returning.
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) else {
            return;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return;
        };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return;
        };
        let Ok(list) = manager.GetSessionEnumerator() else {
            return;
        };
        let Ok(count) = list.GetCount() else {
            return;
        };
        for index in 0..count {
            let Ok(control) = list.GetSession(index) else {
                continue;
            };
            let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            // Sessions that finished are kept around for a while; they are
            // listed too, flagged as inactive, and the caller decides whether
            // to show them.
            let active = control
                .GetState()
                .map(|state| state == AudioSessionStateActive)
                .unwrap_or(false);
            let Ok(pid) = control.GetProcessId() else {
                continue;
            };
            if pid == 0 {
                continue;
            }
            let identifier = session_identifier(&control);
            if identifier.is_empty() {
                continue;
            }
            let exe = process_path(pid);
            let key = if exe.is_empty() {
                identifier
            } else {
                exe.to_lowercase()
            };
            if key.starts_with(SYSTEM32) {
                continue;
            }
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            visit(&key, &exe, pid, active, &volume);
        }
    }
}

/// The session identifier, freed with the allocator that produced it.
fn session_identifier(control: &IAudioSessionControl2) -> String {
    // SAFETY: `GetSessionIdentifier` hands over a string the caller frees.
    unsafe {
        match control.GetSessionIdentifier() {
            Ok(raw) => take_string(raw),
            Err(_) => String::new(),
        }
    }
}

/// The executable behind a process id, empty when it cannot be read (another
/// user's process, a protected process, or one that just exited).
fn process_path(pid: u32) -> String {
    // SAFETY: The process handle is closed before leaving the block and the
    // buffer has the length passed to the API.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let path = if QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
        {
            String::from_utf16_lossy(&buffer[..len as usize])
        } else {
            String::new()
        };
        let _ = CloseHandle(process);
        path
    }
}

/// Copies a string the API allocated and frees it.
fn take_string(raw: PWSTR) -> String {
    // SAFETY: The string is null-terminated and owned by the caller until it is
    // freed here, exactly once.
    unsafe {
        if raw.is_null() {
            return String::new();
        }
        let mut length = 0;
        while *raw.0.add(length) != 0 {
            length += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw.0, length));
        CoTaskMemFree(Some(raw.0.cast()));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    /// Prints what the mixer would show. Empty output is a valid result: it
    /// just means nothing is playing right now.
    #[test]
    #[ignore = "needs a live audio session"]
    fn dump_sessions() {
        // SAFETY: COM is initialized and torn down on this test's thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let list = sessions();
            println!("{} app(s)", list.len());
            for session in &list {
                println!(
                    "name={:?} exe={:?} volume={:.3} muted={} active={}",
                    session.name, session.exe, session.volume, session.muted, session.active
                );
            }
            CoUninitialize();
        }
    }

    /// Writes back the values already in place: proves both setters reach the
    /// session without changing what the user hears.
    #[test]
    #[ignore = "needs a live audio session"]
    fn volume_round_trip() {
        // SAFETY: COM is initialized and torn down on this test's thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Some(session) = sessions().first().cloned() {
                let volume = set_volume(&session.key, session.volume);
                println!(
                    "set_volume({:?}, {:.3}) -> {volume}",
                    session.name, session.volume
                );
                assert!(volume, "SetMasterVolume refused the current level");
                let muted = set_mute(&session.key, session.muted);
                println!("set_mute({:?}, {}) -> {muted}", session.name, session.muted);
                assert!(muted, "SetMute refused the current state");
            } else {
                // Nothing is playing, so there is no level to write back; at
                // least prove an unknown key is refused rather than reported
                // as success.
                println!("no session to round-trip");
                assert!(!set_volume("no-such-app", 0.5));
                assert!(!set_mute("no-such-app", true));
            }
            CoUninitialize();
        }
    }
}
