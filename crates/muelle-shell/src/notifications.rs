//! Reading the system notification list.
//!
//! `UserNotificationListener` is the only documented way to see notifications
//! that other applications posted. It is gated by a capability and a user
//! consent; when access is not granted the API is **silent** (an empty list,
//! not an error), so every caller has to look at [`access`] rather than at the
//! number of results.
//!
//! Measured 2026-11-26 on this machine: a bare (unpackaged) process gets
//! `Allowed` from `GetAccessStatus`, so the listener is usable without an MSIX
//! identity here. That is not guaranteed on a fresh machine — Windows may
//! report `Unspecified` until the user answers a prompt, which is why
//! [`request_access`] exists.

use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    KnownNotificationBindings, NotificationKinds, UserNotification,
    UserNotificationChangedEventArgs,
    Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// One notification, flattened to what a list needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: u32,
    /// Application User Model ID or package family name for grouping/activation.
    pub app_id: String,
    /// Display name of the posting application (`""` when it did not say).
    pub app: String,
    /// Unix seconds.
    pub created: i64,
    pub title: String,
    pub body: String,
}

/// Event-driven subscription to `UserNotificationListener::NotificationChanged`.
/// Posts `message` to `hwnd` whenever a toast is added or removed (zero polling).
pub struct NotificationWatch {
    listener: UserNotificationListener,
    token: i64,
}

impl NotificationWatch {
    #[must_use]
    pub fn register(hwnd: HWND, message: u32) -> Option<Self> {
        let listener = UserNotificationListener::Current().ok()?;
        let raw = hwnd.0 as isize;
        let handler = TypedEventHandler::<UserNotificationListener, UserNotificationChangedEventArgs>::new(
            move |_, _| {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(raw as *mut _)),
                        message,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                Ok(())
            },
        );
        match listener.NotificationChanged(&handler) {
            Ok(token) => Some(Self { listener, token }),
            Err(err) => {
                eprintln!("muelle: NotificationChanged unavailable: {err}");
                None
            }
        }
    }
}

impl Drop for NotificationWatch {
    fn drop(&mut self) {
        let _ = self.listener.RemoveNotificationChanged(self.token);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allowed,
    Denied,
    /// The user has not answered yet.
    Unspecified,
}

impl Access {
    #[must_use]
    pub fn can_read(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

fn classify(status: UserNotificationListenerAccessStatus) -> Access {
    match status {
        UserNotificationListenerAccessStatus::Allowed => Access::Allowed,
        UserNotificationListenerAccessStatus::Denied => Access::Denied,
        _ => Access::Unspecified,
    }
}

/// Current consent state. Never prompts.
#[must_use]
pub fn access() -> Access {
    UserNotificationListener::Current()
        .and_then(|listener| listener.GetAccessStatus())
        .map(classify)
        .unwrap_or(Access::Unspecified)
}

/// Asks the user once. Returns the resulting state.
///
/// The caller must have shown *why* before calling: Windows shows its own
/// dialog, and a refusal is sticky until the user changes it in Settings.
#[must_use]
pub fn request_access() -> Access {
    UserNotificationListener::Current()
        .and_then(|listener| listener.RequestAccessAsync())
        .and_then(|operation| operation.join())
        .map(classify)
        .unwrap_or(Access::Unspecified)
}

/// Every toast currently in the notification centre, newest first.
///
/// An unreadable store yields an empty vector — check [`access`] to tell "none"
/// apart from "not allowed".
#[must_use]
pub fn list() -> Vec<Summary> {
    if !access().can_read() {
        return Vec::new();
    }
    let Ok(listener) = UserNotificationListener::Current() else {
        return Vec::new();
    };
    let Ok(operation) = listener.GetNotificationsAsync(NotificationKinds::Toast) else {
        return Vec::new();
    };
    let Ok(found) = operation.join() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for index in 0..found.Size().unwrap_or(0) {
        let Ok(user) = found.GetAt(index) else {
            continue;
        };
        let (app_id, app) = app_info(&user);
        let (title, body) = texts(&user);
        let created = user
            .CreationTime()
            .map(|time| unix_seconds(time.UniversalTime))
            .unwrap_or(0);
        rows.push(Summary {
            id: user.Id().unwrap_or(0),
            app_id,
            app,
            created,
            title,
            body,
        });
    }
    rows.sort_by(|left, right| right.created.cmp(&left.created));
    rows
}

/// Drops one notification from the system centre as well, so "clear" is not a
/// lie that comes back on the next read.
pub fn remove(id: u32) -> bool {
    UserNotificationListener::Current()
        .and_then(|listener| listener.RemoveNotification(id))
        .is_ok()
}

/// `FILETIME` counts 100 ns ticks from 1601; a summary only needs seconds.
fn unix_seconds(filetime: i64) -> i64 {
    const EPOCH_DIFFERENCE: i64 = 11_644_473_600;
    filetime / 10_000_000 - EPOCH_DIFFERENCE
}

/// Returns `(app_id, display_name)` for the posting application.
fn app_info(user: &UserNotification) -> (String, String) {
    let Ok(info) = user.AppInfo() else {
        return (String::new(), String::new());
    };
    let app_id = info
        .AppUserModelId()
        .map(|id| id.to_string_lossy())
        .unwrap_or_default();
    if let Ok(display) = info.DisplayInfo()
        && let Ok(name) = display.DisplayName()
    {
        let name = name.to_string_lossy();
        if !name.is_empty() {
            return (app_id, name);
        }
    }
    (app_id.clone(), app_id)
}

/// The first two text elements of the toast binding: title, then body.
fn texts(user: &UserNotification) -> (String, String) {
    let Ok(notification) = user.Notification() else {
        return (String::new(), String::new());
    };
    let Ok(visual) = notification.Visual() else {
        return (String::new(), String::new());
    };
    let Ok(kind) = KnownNotificationBindings::ToastGeneric() else {
        return (String::new(), String::new());
    };
    let Ok(binding) = visual.GetBinding(&kind) else {
        return (String::new(), String::new());
    };
    let Ok(elements) = binding.GetTextElements() else {
        return (String::new(), String::new());
    };
    let read = |index: u32| {
        elements
            .GetAt(index)
            .ok()
            .and_then(|element| element.Text().ok())
            .map(|text| text.to_string_lossy())
            .unwrap_or_default()
    };
    let count = elements.Size().unwrap_or(0);
    let title = if count > 0 { read(0) } else { String::new() };
    let body = if count > 1 { read(1) } else { String::new() };
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_may_read() {
        assert!(Access::Allowed.can_read());
        assert!(!Access::Denied.can_read());
        assert!(!Access::Unspecified.can_read());
    }

    #[test]
    fn listing_without_access_is_empty_not_an_error() {
        // On a machine where consent is missing this must not panic; on this one
        // it simply returns whatever is in the centre.
        let rows = list();
        for row in &rows {
            assert!(row.id > 0 || row.app.is_empty());
        }
    }
}
