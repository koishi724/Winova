//! Windows media sessions are read on a dedicated MTA worker. Event callbacks
//! only mark the state dirty and wake the worker, even during bursts.

use muelle_shell::icons::IconImage;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::IRandomAccessStreamReference,
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WAIT_TIMEOUT, WPARAM},
        System::{
            Com::IStream,
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
            },
            WinRT::{
                CreateStreamOverRandomAccessStream, RO_INIT_MULTITHREADED, RoInitialize,
                RoUninitialize,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        },
    },
    core::{BOOL, RuntimeType},
};
use windows_future::IAsyncOperation;

const SESSION: u8 = 1;
const TRACK: u8 = 2;
const PLAYBACK: u8 = 4;
const TIMELINE: u8 = 8;
const TIMEOUT: Duration = Duration::from_secs(3);
/// Some players publish the new title before the new cover. For this long
/// after a track change, keep asking for the thumbnail so a late picture
/// still replaces the placeholder.
const COVER_SETTLE: Duration = Duration::from_secs(2);
/// How often the worker looks for a player that bypasses the system media
/// transport controls while a fallback player is active or suspected.
const FALLBACK_POLL: Duration = Duration::from_millis(1_200);
/// Slower idle cadence when no SMTC session and no fallback player are active.
const IDLE_FALLBACK_POLL: Duration = Duration::from_millis(3_000);
/// After a transport click the player has to act, then rewrite its own title.
/// For a short while the worker watches closely instead of sleeping out the
/// slow tick, so the new track appears as soon as the player has it.
const CHASE_FOR: Duration = Duration::from_millis(2_500);
const CHASE_POLL: Duration = Duration::from_millis(150);
/// How long a program's audio has to run without a pause before the fallback
/// reader will call it a player. Saving a file in Photoshop chimes once, and a
/// card for it is wrong; the same program playing music keeps its session
/// active for minutes.
const FALLBACK_SUSTAIN: Duration = Duration::from_secs(2);

/// Programs that play media under their own transport, so the fallback reader
/// will look at what they are showing.
///
/// An audio session is not evidence of a player: Photoshop chimes when a save
/// finishes and OBS keeps a session open while it monitors the desktop, and
/// both used to appear as a track with transport buttons under it. A name that
/// is missing here simply means the card does not appear — which is what every
/// program did before this reader existed — while a wrong name means the card
/// lies. Add the executable of a player that never shows up.
const PLAYERS: &[&str] = &[
    "cloudmusic.exe",
    "qqmusic.exe",
    "applemusic.exe",
    "spotify.exe",
    "foobar2000.exe",
    "aimp.exe",
    "musicbee.exe",
    "ttplayer.exe",
    "wmplayer.exe",
    "zunemusic.exe",
    "vlc.exe",
    "mpv.exe",
    "potplayer.exe",
    "potplayermini.exe",
    "potplayermini64.exe",
    "kmplayer.exe",
    "mpc-hc.exe",
    "mpc-hc64.exe",
    "jriver.exe",
    "music.ui.exe",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Previous,
    PlayPause,
    Next,
}

/// Playback timeline snapshot anchored to a monotonic local clock so UI
/// surfaces can interpolate smooth progress at display refresh rate without
/// polling SMTC.
#[derive(Clone, Copy, Debug)]
pub struct Timeline {
    /// Raw position reported by SMTC relative to `StartTime`, in ms.
    pub raw_position_ms: u64,
    /// Position adjusted for `LastUpdatedTime` at `anchored_at`, in ms.
    pub position_ms: u64,
    /// Total track duration (`EndTime - StartTime`), in ms. Always `> 0`.
    pub duration_ms: u64,
    /// SMTC `LastUpdatedTime.UniversalTime` (100ns ticks), used for change detection.
    pub last_updated: i64,
    /// Playback speed multiplier (normally `1.0`).
    pub rate: f32,
    /// Local monotonic instant at which `position_ms` was exact.
    pub anchored_at: Instant,
}

impl PartialEq for Timeline {
    fn eq(&self, other: &Self) -> bool {
        self.raw_position_ms == other.raw_position_ms
            && self.duration_ms == other.duration_ms
            && self.last_updated == other.last_updated
            && self.rate.to_bits() == other.rate.to_bits()
    }
}

impl Timeline {
    /// Interpolated playback progress in `0.0..=1.0` at `now`.
    #[must_use]
    pub fn fraction_at(&self, now: Instant, playing: bool) -> f32 {
        if self.duration_ms == 0 {
            return 0.0;
        }
        let elapsed_ms = if playing {
            let dt = now.saturating_duration_since(self.anchored_at);
            (dt.as_secs_f64() * 1000.0 * f64::from(self.rate)).max(0.0)
        } else {
            0.0
        };
        let pos = (self.position_ms as f64 + elapsed_ms).min(self.duration_ms as f64);
        (pos / self.duration_ms as f64).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Track {
    generation: u64,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub previous: bool,
    pub toggle: bool,
    pub next: bool,
    /// Identifies the album art in `Watch::artwork`; 0 when the player has
    /// none. Kept as a token so `Track` stays cheap to compare on every event.
    pub art: u64,
    /// SMTC timeline properties when published by the player (`None` for live
    /// streams or fallback window-title players without duration).
    pub timeline: Option<Timeline>,
}

impl Track {
    /// Returns live playback progress in `0.0..=1.0`, or `None` when the
    /// player does not publish a finite timeline.
    #[must_use]
    pub fn progress_fraction(&self, now: Instant) -> Option<f32> {
        self.timeline.map(|t| t.fraction_at(now, self.playing))
    }
}

/// Decoded album art, published by the media worker and collected by the UI.
struct Artwork {
    token: u64,
    image: IconImage,
}

static ART_TOKEN: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct Events {
    wake: SyncSender<()>,
    dirty: Arc<AtomicU8>,
}

impl Events {
    fn mark(&self, flags: u8) {
        self.dirty.fetch_or(flags, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

static SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);

struct Subscriber {
    id: u64,
    hwnd: isize,
    message: u32,
}

struct MediaService {
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
    state: Arc<Mutex<Option<Track>>>,
    artwork: Arc<Mutex<Option<Artwork>>>,
    events: Events,
    commands: SyncSender<(u64, Control)>,
}

static SERVICE: OnceLock<Option<Arc<MediaService>>> = OnceLock::new();

fn shared_service() -> Option<Arc<MediaService>> {
    SERVICE
        .get_or_init(|| {
            let subscribers = Arc::new(Mutex::new(Vec::new()));
            let state = Arc::new(Mutex::new(None));
            let artwork = Arc::new(Mutex::new(None));
            let (wake, inbox) = mpsc::sync_channel(1);
            let (commands, requests) = mpsc::sync_channel(8);
            let events = Events {
                wake,
                dirty: Arc::new(AtomicU8::new(0)),
            };
            {
                let (subscribers, state, events) =
                    (subscribers.clone(), state.clone(), events.clone());
                let artwork = artwork.clone();
                thread::Builder::new()
                    .name("muelle-media".into())
                    .spawn(move || {
                        // SAFETY: This is a new thread. The apartment is kept alive
                        // until all of the worker's WinRT objects have been dropped.
                        if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                            run(&subscribers, &state, &artwork, &events, &inbox, &requests);
                            unsafe { RoUninitialize() };
                        }
                    })
                    .ok()?;
            }
            Some(Arc::new(MediaService {
                subscribers,
                state,
                artwork,
                events,
                commands,
            }))
        })
        .clone()
}

/// Lightweight subscriber handle into the process-wide shared [`MediaService`].
/// Multiple UI surfaces (HUD, Control Center, Music widget) share one SMTC/WASAPI
/// worker thread instead of spawning redundant COM threads and polling loops.
pub struct Watch {
    id: u64,
    service: Arc<MediaService>,
}

impl Watch {
    pub fn start(hwnd: HWND, message: u32) -> Option<Self> {
        let service = shared_service()?;
        let id = SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut subs) = service.subscribers.lock() {
            subs.push(Subscriber {
                id,
                hwnd: hwnd.0 as isize,
                message,
            });
        }
        service.events.mark(0);
        Some(Self { id, service })
    }

    pub fn snapshot(&self) -> Option<Track> {
        self.service
            .state
            .lock()
            .ok()
            .and_then(|state| state.clone())
    }

    /// The picture belonging to `token`, decoded on the media thread. `None`
    /// while it is still being read, or when the player has no artwork.
    pub fn artwork(&self, token: u64) -> Option<IconImage> {
        if token == 0 {
            return None;
        }
        self.service
            .artwork
            .lock()
            .ok()
            .and_then(|art| match art.as_ref() {
                Some(art) if art.token == token => Some(art.image.clone()),
                _ => None,
            })
    }

    pub fn send(&self, track: &Track, control: Control) {
        if self.service.commands.try_send((track.generation, control)).is_ok() {
            self.service.events.mark(0);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut subs) = self.service.subscribers.lock() {
            subs.retain(|sub| sub.id != self.id);
        }
    }
}

fn complete<T: RuntimeType + Send>(operation: IAsyncOperation<T>) -> Option<T> {
    let (send, receive) = mpsc::channel();
    operation
        .when(move |result| {
            let _ = send.send(result);
        })
        .ok()?;
    match receive.recv_timeout(TIMEOUT) {
        Ok(result) => result.ok(),
        Err(_) => {
            let _ = operation.Cancel();
            None
        }
    }
}

struct Current {
    session: Session,
    track_event: Option<i64>,
    playback_event: Option<i64>,
    timeline_event: Option<i64>,
    title: String,
    artist: String,
    art: u64,
    /// The track just changed and its cover may still be on the way.
    art_settle_until: Option<Instant>,
}

/// What one metadata read produced. `changed` means the text must be
/// published before the thumbnail is decoded: the old cover is cleared on
/// screen while the player is still serving the previous picture.
struct Metadata {
    changed: bool,
    thumbnail: Option<IRandomAccessStreamReference>,
}

impl Current {
    fn new(session: Session, events: &Events) -> Self {
        let track = events.clone();
        let playback = events.clone();
        let timeline = events.clone();
        let track_event = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                track.mark(TRACK);
                Ok(())
            }))
            .ok();
        let playback_event = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                playback.mark(PLAYBACK);
                Ok(())
            }))
            .ok();
        let timeline_event = session
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                timeline.mark(TIMELINE);
                Ok(())
            }))
            .ok();
        Self {
            session,
            track_event,
            playback_event,
            timeline_event,
            title: String::new(),
            artist: String::new(),
            art: 0,
            art_settle_until: None,
        }
    }

    /// Reads the title, the artist and the thumbnail reference. Runs on the
    /// media thread. The cover is deliberately *not* decoded here: the caller
    /// publishes the new text first, so the UI drops the previous cover
    /// immediately instead of waiting for the picture.
    fn read_metadata(&mut self) -> Option<Metadata> {
        let properties = self
            .session
            .TryGetMediaPropertiesAsync()
            .ok()
            .and_then(complete)?;
        let title = properties
            .Title()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default();
        let artist = properties
            .Artist()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default();
        let changed = title != self.title || artist != self.artist;
        // Players raise this event for the timeline too. Only do work when
        // the track changed, when the cover is still missing, or while the
        // track is settling and the player may still swap the picture.
        let settling = self
            .art_settle_until
            .is_some_and(|until| Instant::now() < until);
        if !changed && !settling && self.art != 0 {
            return None;
        }
        if changed {
            self.title = title;
            self.artist = artist;
            // Clear the token now: the old picture must not survive one more
            // publish while the new one is being read.
            self.art = 0;
            self.art_settle_until = Some(Instant::now() + COVER_SETTLE);
        }
        Some(Metadata {
            changed,
            thumbnail: properties.Thumbnail().ok(),
        })
    }

    /// Decodes the picture behind `reference` and publishes it for the UI.
    /// Runs on the media thread, after the text has already been published.
    fn apply_artwork(
        &mut self,
        reference: &IRandomAccessStreamReference,
        artwork: &Mutex<Option<Artwork>>,
    ) {
        let Some(bytes) = artwork_bytes(reference) else {
            return;
        };
        let Some(image) = muelle_shell::images::decode(&bytes).map(muelle_shell::images::square)
        else {
            return;
        };
        let token = ART_TOKEN.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = artwork.lock() {
            *slot = Some(Artwork { token, image });
        }
        self.art = token;
    }

    /// Whether the session is actually running the track, as opposed to being
    /// paused — or left behind by a player that has since exited.
    fn is_playing(&self) -> bool {
        self.session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok())
            .is_some_and(|status| matches!(status, Status::Playing))
    }

    fn read_timeline(&self, playing: bool, rate: f32) -> Option<Timeline> {
        let props = self.session.GetTimelineProperties().ok()?;
        let start = props.StartTime().ok()?.Duration;
        let end = props.EndTime().ok()?.Duration;
        let pos = props.Position().ok()?.Duration;
        let last_updated = props
            .LastUpdatedTime()
            .ok()
            .map_or(0, |dt| dt.UniversalTime);
        let span = end.saturating_sub(start);
        if span <= 0 {
            return None;
        }
        let duration_ms = (span / 10_000) as u64;
        if duration_ms == 0 {
            return None;
        }
        let raw_position_ms = (pos.saturating_sub(start).clamp(0, span) / 10_000) as u64;
        let position_ms = compute_anchored_position_ms(
            raw_position_ms,
            duration_ms,
            last_updated,
            current_filetime_100ns(),
            playing,
            rate,
        );
        Some(Timeline {
            raw_position_ms,
            position_ms,
            duration_ms,
            last_updated,
            rate,
            anchored_at: Instant::now(),
        })
    }

    fn snapshot(&self, generation: u64) -> Option<Track> {
        let info = self.session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;
        if !matches!(status, Status::Playing | Status::Paused | Status::Changing) {
            return None;
        }
        let playing = matches!(status, Status::Playing | Status::Changing);
        let controls = info.Controls().ok()?;
        let rate = info
            .PlaybackRate()
            .ok()
            .and_then(|r| r.Value().ok())
            .map_or(1.0, |v| (v as f32).clamp(0.25, 4.0));
        let timeline = self.read_timeline(playing, rate);
        Some(Track {
            generation,
            title: self.title.clone(),
            artist: self.artist.clone(),
            playing,
            previous: controls.IsPreviousEnabled().unwrap_or(false),
            next: controls.IsNextEnabled().unwrap_or(false),
            toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                || if playing {
                    controls.IsPauseEnabled()
                } else {
                    controls.IsPlayEnabled()
                }
                .unwrap_or(false),
            art: self.art,
            timeline,
        })
    }

    fn command(&self, control: Control) {
        let operation = match control {
            Control::Previous => self.session.TrySkipPreviousAsync(),
            Control::Next => self.session.TrySkipNextAsync(),
            Control::PlayPause => {
                let Ok(info) = self.session.GetPlaybackInfo() else {
                    return;
                };
                if info
                    .Controls()
                    .and_then(|c| c.IsPlayPauseToggleEnabled())
                    .unwrap_or(false)
                {
                    self.session.TryTogglePlayPauseAsync()
                } else if info
                    .PlaybackStatus()
                    .is_ok_and(|status| matches!(status, Status::Playing | Status::Changing))
                {
                    self.session.TryPauseAsync()
                } else {
                    self.session.TryPlayAsync()
                }
            }
        };
        if let Ok(operation) = operation {
            // Keep commands ordered even if the player acknowledges one slowly.
            let _ = complete(operation);
        }
    }
}

impl Drop for Current {
    fn drop(&mut self) {
        if let Some(token) = self.track_event {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_event {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline_event {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

/// Current UTC wall clock in Windows FILETIME 100ns ticks (matching
/// `Windows.Foundation.DateTime.UniversalTime`).
fn current_filetime_100ns() -> i64 {
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    // SAFETY: Pure read of the system clock into a stack FILETIME.
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((i64::from(ft.dwHighDateTime)) << 32) | i64::from(ft.dwLowDateTime)
}

/// Advances a reported SMTC position by `(now - last_updated) * rate` while
/// playing, ignoring invalid/stale timestamps so a misbehaving player never
/// jumps straight to 100%.
fn compute_anchored_position_ms(
    raw_position_ms: u64,
    duration_ms: u64,
    last_updated_100ns: i64,
    now_100ns: i64,
    playing: bool,
    rate: f32,
) -> u64 {
    if !playing || last_updated_100ns <= 0 || now_100ns <= last_updated_100ns {
        return raw_position_ms.min(duration_ms);
    }
    let lag_ms = ((now_100ns - last_updated_100ns) / 10_000) as u64;
    if lag_ms > duration_ms.saturating_add(10_000) {
        return raw_position_ms.min(duration_ms);
    }
    let delta = (lag_ms as f64 * f64::from(rate)).max(0.0) as u64;
    raw_position_ms.saturating_add(delta).min(duration_ms)
}

/// Reads the whole thumbnail. Covers are tens of kilobytes; anything past the
/// cap is a player sending something else, and is skipped rather than decoded.
///
/// The WinRT stream is not `Send`, so it never leaves the completion callback:
/// the callback converts it to bytes and only those cross to our thread.
fn artwork_bytes(reference: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let (send, receive) = mpsc::channel();
    reference
        .OpenReadAsync()
        .ok()?
        .when(move |result| {
            let bytes = result.ok().and_then(|stream| read_stream(&stream, LIMIT));
            let _ = send.send(bytes);
        })
        .ok()?;
    receive.recv_timeout(TIMEOUT).ok().flatten()
}

fn read_stream(
    stream: &windows::Storage::Streams::IRandomAccessStreamWithContentType,
    limit: u64,
) -> Option<Vec<u8>> {
    let size = stream.Size().ok()?;
    if size == 0 || size > limit {
        return None;
    }
    // SAFETY: The interop call wraps the live WinRT stream in an owned COM
    // stream; no pointer outlives this function.
    let stream: IStream = unsafe { CreateStreamOverRandomAccessStream(stream) }.ok()?;
    let mut bytes = vec![0u8; size as usize];
    let mut filled = 0usize;
    while filled < bytes.len() {
        let mut read = 0u32;
        // SAFETY: The buffer has `len - filled` bytes and the call writes at
        // most that many, reporting the count in `read`.
        let result = unsafe {
            stream.Read(
                bytes[filled..].as_mut_ptr().cast(),
                (bytes.len() - filled) as u32,
                Some(&mut read),
            )
        };
        result.ok().ok()?;
        if read == 0 {
            break;
        }
        filled += read as usize;
    }
    bytes.truncate(filled);
    Some(bytes)
}

/// Copies the current track into the shared slot and wakes all subscribed UI
/// windows when it actually changed. Called twice for a track change: once for
/// the text and once for the cover.
fn publish(
    state: &Mutex<Option<Track>>,
    current: Option<&Current>,
    generation: u64,
    subscribers: &Mutex<Vec<Subscriber>>,
) {
    let latest = current.and_then(|current| current.snapshot(generation));
    store(state, latest, subscribers);
}

/// Copies a finished snapshot into the shared slot and wakes every subscribed
/// window when it actually changed.
fn store(
    state: &Mutex<Option<Track>>,
    latest: Option<Track>,
    subscribers: &Mutex<Vec<Subscriber>>,
) {
    let Ok(mut snapshot) = state.lock() else {
        return;
    };
    if *snapshot == latest {
        return;
    }
    *snapshot = latest;
    drop(snapshot);
    let targets: Vec<(isize, u32)> = subscribers
        .lock()
        .map(|subs| subs.iter().map(|s| (s.hwnd, s.message)).collect())
        .unwrap_or_default();
    for (hwnd, message) in targets {
        if hwnd != 0 {
            // SAFETY: Posts a notification by value. The message holds no
            // reference to the worker or its data.
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// The generation given to a track that came from the fallback reader, so a
/// transport command can never be routed to a session that does not exist.
const FALLBACK_GENERATION: u64 = u64::MAX;

/// Reads the player that keeps its own transport instead of registering with
/// the system.
///
/// The system media session list only holds players that call
/// `SystemMediaTransportControls`. What a player that does not call it still
/// has is an audio session — the mixer lists them — and a window whose title
/// is the track. That is what this reads.
///
/// An audio session alone does not make a player: see [`PLAYERS`] for the name
/// test and [`FALLBACK_SUSTAIN`] for the sound test. `sounding` carries the
/// first instant each process was heard, across calls, so a chime never
/// becomes a track.
///
/// The executable comes back with it, in the same form
/// [`session_executable`] produces, so the caller can tell whether the session
/// and the app making sound are the same program.
fn fallback_track(sounding: &mut HashMap<u32, Instant>) -> Option<(u32, String, Track)> {
    let now = Instant::now();
    let players = muelle_shell::audio_sessions::players();
    // Forget the programs that went quiet, and stamp the ones just heard. A
    // pause keeps the program in this table only while its session still
    // exists; the card itself is kept by the caller.
    let active: HashSet<u32> = players
        .iter()
        .filter(|(_, _, active)| *active)
        .map(|(_, pid, _)| *pid)
        .collect();
    sounding.retain(|pid, _| active.contains(pid));
    for pid in &active {
        sounding.entry(*pid).or_insert(now);
    }
    let mut best: Option<(i32, u32, String, Track)> = None;
    for (exe, pid, active) in players {
        if !PLAYERS.contains(&executable_name(&exe).as_str()) {
            continue;
        }
        // A program that was only just heard is making a sound, not playing:
        // wait for it to still be at it a moment later.
        if active
            && sounding
                .get(&pid)
                .is_none_or(|since| now.duration_since(*since) < FALLBACK_SUSTAIN)
        {
            continue;
        }
        let Some((window_title, visible)) = window_title_of(pid) else {
            continue;
        };
        let app = muelle_shell::names::display_name(&exe);
        let (title, artist) = split_title(&window_title, &app);
        // Two things disqualify a window: it just repeats the app's own name,
        // or it is a hidden helper window nobody would call a player — every
        // process has an IME window, and theirs are titled "Default IME".
        if title.is_empty() || title.eq_ignore_ascii_case(&app) {
            continue;
        }
        if !visible && artist.is_empty() {
            continue;
        }
        let track = Track {
            generation: FALLBACK_GENERATION,
            title,
            artist,
            playing: active,
            // The keys are the only channel this player has, and it listens
            // to all three, so all three are offered.
            previous: true,
            toggle: true,
            next: true,
            art: 0,
            timeline: None,
        };
        // A title written as "Track - Artist" is what a player produces when
        // it has something to say; a bare title on a hidden window is a
        // background app whose session outlived its menu.
        let score = i32::from(track.artist.is_empty()) * 2 + i32::from(!active);
        if best.as_ref().is_none_or(|(closest, ..)| score < *closest) {
            best = Some((score, pid, executable_name(&exe), track));
        }
    }
    best.map(|(_, pid, exe, track)| (pid, exe, track))
}

/// The file name of an executable, lower case, so paths of the same program
/// compare equal no matter how they were written.
fn executable_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
}

/// The executable a media session belongs to, in the form
/// [`executable_name`] produces.
///
/// A desktop app reports the path of its executable ("…\cloudmusic.exe"). A
/// packaged one reports `Package_publisher!App`, whose process is named after
/// the package's last segment ("ZuneMusic.exe").
fn session_executable(session: &Session) -> Option<String> {
    let aumid = session.SourceAppUserModelId().ok()?.to_string_lossy();
    let aumid = aumid.trim();
    if aumid.contains(['\\', '/']) {
        return Some(executable_name(aumid));
    }
    let package = aumid.split('!').next()?;
    // "Microsoft.ZuneMusic_8wekyb3d8bbwe" -> "ZuneMusic"
    let stem = package.rsplit('.').next()?.split('_').next()?;
    (!stem.is_empty()).then(|| format!("{}.exe", stem.to_ascii_lowercase()))
}

/// Whether `pid` is still running, so a card can stay on screen after its
/// player was paused (which ends the audio session, not the program).
fn process_alive(pid: u32) -> bool {
    // SAFETY: A read-only query; the handle is closed before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        let _ = CloseHandle(process);
        alive
    }
}

/// The title of a top-level window owned by `pid` and whether that window is on
/// screen. A player minimised to the tray still has its title, and the user is
/// still listening to it.
fn window_title_of(pid: u32) -> Option<(String, bool)> {
    struct Found {
        pid: u32,
        visible: Option<String>,
        hidden: Option<String>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `Found` the caller keeps alive for the whole
        // synchronous enumeration, and every call only reads the window.
        unsafe {
            let found = &mut *(data.0 as *mut Found);
            let mut owner = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner != found.pid {
                return true.into();
            }
            let title = muelle_shell::tracker::title(hwnd.0 as isize);
            if title.trim().is_empty() {
                return true.into();
            }
            if IsWindowVisible(hwnd).as_bool() {
                found.visible = Some(title);
                // Nothing better can follow: stop at the window on screen.
                return false.into();
            }
            found.hidden.get_or_insert(title);
            true.into()
        }
    }

    let mut found = Found {
        pid,
        visible: None,
        hidden: None,
    };
    // SAFETY: The callback stops at the first window it accepts, and `found`
    // outlives the call.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut found as isize));
    }
    found
        .visible
        .map(|title| (title, true))
        .or(found.hidden.map(|title| (title, false)))
}

/// Splits "Track - Artist" as desktop players write it, keeping the whole
/// string as the title when it does not look like that.
///
/// The split is taken at the last separator: track names contain them often
/// ("Love Theme from \"Titanic\""), artist names do not. A tail that is just
/// the player's own name is dropped rather than shown as an artist.
fn split_title(title: &str, app: &str) -> (String, String) {
    let title = title.trim();
    let Some((track, artist)) = title.rsplit_once(" - ") else {
        return (title.to_owned(), String::new());
    };
    let (track, artist) = (track.trim(), artist.trim());
    if track.is_empty() || artist.is_empty() || artist.eq_ignore_ascii_case(app) {
        return (title.to_owned(), String::new());
    }
    (track.to_owned(), artist.to_owned())
}

fn run(
    subscribers: &Mutex<Vec<Subscriber>>,
    state: &Mutex<Option<Track>>,
    artwork: &Mutex<Option<Artwork>>,
    events: &Events,
    inbox: &Receiver<()>,
    requests: &Receiver<(u64, Control)>,
) {
    let Some(manager) = Manager::RequestAsync().ok().and_then(complete) else {
        return;
    };
    let sessions = events.clone();
    let current_session = events.clone();
    let _sessions_event = manager
        .SessionsChanged(&TypedEventHandler::new(move |_, _| {
            sessions.mark(SESSION);
            Ok(())
        }))
        .ok();
    let _current_event = manager
        .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            current_session.mark(SESSION);
            Ok(())
        }))
        .ok();
    let mut current: Option<Current> = None;
    let mut fallback: Option<(u32, Track)> = None;
    let mut sounding: HashMap<u32, Instant> = HashMap::new();
    let mut starting: Option<Instant> = None;
    let mut generation: u64 = 0;
    let mut chase_until: Option<Instant> = None;
    events.mark(SESSION);
    loop {
        let active_fallback = fallback.is_some() || !sounding.is_empty();
        let wait = match chase_until {
            Some(until) if until > Instant::now() => CHASE_POLL,
            _ if active_fallback => FALLBACK_POLL,
            _ => IDLE_FALLBACK_POLL,
        };
        let _ = inbox.recv_timeout(wait);
        let has_subscribers = subscribers
            .lock()
            .map(|subs| !subs.is_empty())
            .unwrap_or(false);
        if !has_subscribers {
            // Stay quiescent while no UI surface is subscribed.
            let _ = events.dirty.swap(0, Ordering::AcqRel);
            continue;
        }
        let mut dirty = events.dirty.swap(0, Ordering::AcqRel);
        if dirty & SESSION != 0 {
            let session = manager.GetCurrentSession().ok();
            if session.as_ref() != current.as_ref().map(|active| &active.session) {
                generation = generation.wrapping_add(1);
                current = session.map(|session| Current::new(session, events));
                dirty |= TRACK;
            }
        }
        if dirty != 0 {
            if dirty & TRACK != 0
                && let Some(current) = &mut current
                && let Some(metadata) = current.read_metadata()
            {
                if metadata.changed {
                    publish(state, Some(&*current), generation, subscribers);
                }
                if let Some(reference) = &metadata.thumbnail {
                    current.apply_artwork(reference, artwork);
                }
            }
            publish(state, current.as_ref(), generation, subscribers);
        }
        let session_playing = current.as_ref().is_some_and(Current::is_playing);
        let candidate = if session_playing {
            None
        } else {
            fallback_track(&mut sounding)
        };
        let session_leads = match (&current, &candidate) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(current), Some((_, exe, _))) => session_executable(&current.session)
                .is_none_or(|owner| owner != *exe),
        };
        if !session_leads {
            match candidate {
                Some((pid, _exe, track)) => {
                    fallback = Some((pid, track.clone()));
                    store(state, Some(track), subscribers);
                }
                None => match &fallback {
                    Some((pid, track)) if process_alive(*pid) => {
                        let settling =
                            track.playing && starting.is_some_and(|until| Instant::now() < until);
                        if track.playing && !settling {
                            let paused = Track {
                                playing: false,
                                ..track.clone()
                            };
                            fallback = Some((*pid, paused.clone()));
                            store(state, Some(paused), subscribers);
                        }
                    }
                    _ => {
                        fallback = None;
                        if current.is_none() {
                            store(state, None, subscribers);
                        }
                    }
                },
            }
        }
        for (target, control) in requests.try_iter().take(4) {
            if current.is_none() || target == FALLBACK_GENERATION {
                if target == FALLBACK_GENERATION {
                    if matches!(control, Control::PlayPause)
                        && let Some((pid, track)) = fallback.clone()
                    {
                        let flipped = Track {
                            playing: !track.playing,
                            ..track
                        };
                        if flipped.playing {
                            starting = Some(Instant::now() + CHASE_FOR);
                        }
                        fallback = Some((pid, flipped.clone()));
                        store(state, Some(flipped), subscribers);
                    }
                    match control {
                        Control::Previous => muelle_shell::launcher::media_previous(),
                        Control::PlayPause => muelle_shell::launcher::media_play_pause(),
                        Control::Next => muelle_shell::launcher::media_next(),
                    }
                    chase_until = Some(Instant::now() + CHASE_FOR);
                }
                continue;
            }
            if target == generation
                && let Some(active) = &current
            {
                active.command(control);
            }
        }
    }
}

#[cfg(test)]
mod native_probe {
    use super::*;

    #[test]
    fn timeline_fraction_advances_when_playing_and_holds_when_paused() {
        let base = Instant::now();
        let tl = Timeline {
            raw_position_ms: 30_000,
            position_ms: 30_000,
            duration_ms: 120_000,
            last_updated: 1_000_000,
            rate: 1.0,
            anchored_at: base,
        };
        assert!((tl.fraction_at(base, true) - 0.25).abs() < 1e-4);
        assert!((tl.fraction_at(base + Duration::from_secs(30), true) - 0.5).abs() < 1e-4);
        assert!((tl.fraction_at(base + Duration::from_secs(30), false) - 0.25).abs() < 1e-4);
        assert!((tl.fraction_at(base + Duration::from_secs(200), true) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn anchored_position_applies_valid_lag_and_ignores_stale_epoch() {
        let now = 133_800_000_000_000_000i64;
        // 5 seconds after last_updated at 1.0x
        let pos = compute_anchored_position_ms(10_000, 180_000, now - 50_000_000, now, true, 1.0);
        assert_eq!(pos, 15_000);
        // Paused does not advance
        let paused = compute_anchored_position_ms(10_000, 180_000, now - 50_000_000, now, false, 1.0);
        assert_eq!(paused, 10_000);
        // Unset LastUpdatedTime (0) keeps raw position
        let unset = compute_anchored_position_ms(10_000, 180_000, 0, now, true, 1.0);
        assert_eq!(unset, 10_000);
    }

    #[test]
    fn a_window_title_becomes_track_and_artist() {
        assert_eq!(
            split_title("Song - Artist", "网易云音乐"),
            ("Song".to_owned(), "Artist".to_owned())
        );
        // The separator that matters is the last one: track names carry them.
        assert_eq!(
            split_title(
                "My Heart Will Go On (Love Theme from \"Titanic\") - Céline Dion",
                "网易云音乐"
            ),
            (
                "My Heart Will Go On (Love Theme from \"Titanic\")".to_owned(),
                "Céline Dion".to_owned()
            )
        );
        // A bare title, and a title whose tail is only the player's own name.
        assert_eq!(
            split_title("Some Track", "网易云音乐"),
            ("Some Track".to_owned(), String::new())
        );
        assert_eq!(
            split_title("Some Track - 网易云音乐", "网易云音乐"),
            ("Some Track - 网易云音乐".to_owned(), String::new())
        );
    }

    /// Prints what the fallback reader sees. Used to check a player that does
    /// not register with the system:
    /// `cargo test -p winova dump_fallback -- --ignored --nocapture`.
    #[test]
    #[ignore = "Requires a playing media app that bypasses the system sessions"]
    fn dump_fallback() {
        // SAFETY: Apartment for this test thread only.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).ok().unwrap();
        }
        println!(
            "first look (nothing is sustained yet): {:?}",
            fallback_track(&mut HashMap::new())
        );
        let mut sounding = HashMap::new();
        let _ = fallback_track(&mut sounding);
        thread::sleep(FALLBACK_SUSTAIN + Duration::from_millis(250));
        println!(
            "after {}s: {:?}",
            FALLBACK_SUSTAIN.as_secs(),
            fallback_track(&mut sounding)
        );
        // SAFETY: Balances the initialization above.
        unsafe {
            RoUninitialize();
        }
    }

    #[test]
    #[ignore = "Requires the Windows media session service"]
    fn windows_media_manager_responds_in_mta() -> windows::core::Result<()> {
        // SAFETY: Initialize this test thread's apartment and release it
        // after the manager has been dropped.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let manager = Manager::RequestAsync().ok().and_then(complete);
        let connected = manager
            .as_ref()
            .is_some_and(|manager| manager.GetSessions().is_ok());
        drop(manager);
        // SAFETY: Balances this thread's successful initialization.
        unsafe {
            RoUninitialize();
        }
        assert!(connected);
        Ok(())
    }

    /// Prints every session the shell can see, with its transport abilities
    /// and whether a cover exists. Used to check the HUD against a real
    /// player: `cargo test -p winova dump_now_playing -- --ignored --nocapture`.
    #[test]
    #[ignore = "Requires a playing media app"]
    fn dump_now_playing() {
        // SAFETY: Apartment for this test thread only.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).ok().unwrap();
        }
        if let Some(manager) = Manager::RequestAsync().ok().and_then(complete) {
            if let Ok(sessions) = manager.GetSessions() {
                println!("{} session(s)", sessions.Size().unwrap_or(0));
                for index in 0..sessions.Size().unwrap_or(0) {
                    let Ok(session) = sessions.GetAt(index) else {
                        continue;
                    };
                    let Ok(info) = session.GetPlaybackInfo() else {
                        continue;
                    };
                    let status = info.PlaybackStatus().ok();
                    let controls = info.Controls().ok();
                    let properties = session.TryGetMediaPropertiesAsync().ok().and_then(complete);
                    let (title, artist) = properties
                        .as_ref()
                        .map(|p| {
                            (
                                p.Title().map(|v| v.to_string_lossy()).unwrap_or_default(),
                                p.Artist().map(|v| v.to_string_lossy()).unwrap_or_default(),
                            )
                        })
                        .unwrap_or_default();
                    let art = properties
                        .as_ref()
                        .and_then(|p| p.Thumbnail().ok())
                        .and_then(|reference| artwork_bytes(&reference))
                        .and_then(|bytes| muelle_shell::images::decode(bytes.as_slice()));
                    println!(
                        "app={:?} status={:?} title={title:?} artist={artist:?} art={:?} prev={:?} pause={:?} next={:?}",
                        session.SourceAppUserModelId().map(|v| v.to_string_lossy()),
                        status,
                        art.as_ref().map(|image| (image.width, image.height)),
                        controls.as_ref().and_then(|c| c.IsPreviousEnabled().ok()),
                        controls.as_ref().and_then(|c| c.IsPauseEnabled().ok()),
                        controls.as_ref().and_then(|c| c.IsNextEnabled().ok()),
                    );
                }
            }
        }
        // SAFETY: Balances the initialization above.
        unsafe {
            RoUninitialize();
        }
    }

    /// Sends one transport command to the current session and checks that the
    /// playback status actually changed. Restores the previous state.
    #[test]
    #[ignore = "Controls the current player"]
    fn transport_round_trip() {
        // SAFETY: Apartment for this test thread only.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).ok().unwrap();
        }
        let manager = Manager::RequestAsync().ok().and_then(complete);
        let Some(manager) = manager else {
            panic!("no session manager");
        };
        let session = manager.GetCurrentSession().ok();
        let Some(session) = session else {
            panic!("nothing is playing");
        };
        let current = Current::new(
            session,
            &Events {
                wake: mpsc::sync_channel(1).0,
                dirty: Arc::new(AtomicU8::new(0)),
            },
        );
        let before = current
            .session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok());
        println!("before: {before:?}");
        current.command(Control::PlayPause);
        thread::sleep(Duration::from_millis(400));
        let after = current
            .session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok());
        println!("after pause: {after:?}");
        current.command(Control::PlayPause);
        thread::sleep(Duration::from_millis(400));
        let restored = current
            .session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok());
        println!("restored: {restored:?}");
        assert_ne!(before, after, "pause did not change the status");
        // SAFETY: Balances the initialization above.
        unsafe {
            RoUninitialize();
        }
    }

    /// Skips to the next track and prints when the new text and the new cover
    /// appear. Against a real player the text must arrive with `art=0` first;
    /// the picture follows.
    #[test]
    #[ignore = "Controls playback: skips to the next track"]
    fn switching_track_publishes_text_before_the_cover() {
        // SAFETY: Apartment for this test thread only.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).ok().unwrap();
        }
        let manager = Manager::RequestAsync()
            .ok()
            .and_then(complete)
            .expect("session manager");
        let session = manager
            .GetCurrentSession()
            .ok()
            .expect("nothing is playing");
        // A non-zero handle keeps the worker alive; posts to it fail harmlessly.
        let watch = Watch::start(HWND(1 as *mut _), 0x8000 + 28).expect("watch");
        thread::sleep(Duration::from_millis(600));
        let before = watch.snapshot();
        println!(
            "before: title={:?} art={:?}",
            before.as_ref().map(|track| track.title.as_str()),
            before.as_ref().map(|track| track.art)
        );
        let started = Instant::now();
        let _ = session.TrySkipNextAsync().ok().and_then(complete);
        let mut last_title = before.as_ref().map(|track| track.title.clone());
        let mut last_art = before.as_ref().map(|track| track.art);
        let mut saw_placeholder = false;
        let mut saw_change = false;
        while started.elapsed() < Duration::from_secs(6) {
            if let Some(track) = watch.snapshot() {
                let title_changed = last_title.as_deref() != Some(track.title.as_str());
                if title_changed || last_art != Some(track.art) {
                    saw_change = true;
                    let image = track.art != 0 && watch.artwork(track.art).is_some();
                    println!(
                        "{:>6.0}ms title={:?} art={} image={image}",
                        started.elapsed().as_secs_f64() * 1000.0,
                        track.title,
                        track.art
                    );
                    if title_changed && track.art == 0 {
                        saw_placeholder = true;
                    }
                    last_title = Some(track.title.clone());
                    last_art = Some(track.art);
                }
                if saw_change && track.art != 0 && watch.artwork(track.art).is_some() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        println!("saw placeholder between text and cover: {saw_placeholder}");
        // SAFETY: Balances the initialization above.
        unsafe {
            RoUninitialize();
        }
    }
}
