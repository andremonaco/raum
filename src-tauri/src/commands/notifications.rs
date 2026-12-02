//! §11 — notification command surface.
//!
//! Exposes:
//!
//! * `set_dock_badge(count)` — set / clear the dock badge count.
//!   Called from the frontend notification center whenever the cross-project
//!   `waiting` agent total changes.
//! * `notifications_focus_main` — bring the raum main window back to the
//!   foreground, invoked from the TS notification action handler (§11.6).
//! * `notifications_mark_hint_shown` — persist
//!   `Config.notifications.notifications_hint_shown = true` after the
//!   one-time in-app banner has been rendered (§11.4). Reading the field is
//!   covered by the existing `config_get` command.
//! * `notifications_list_system_sounds` — enumerate the OS-bundled alert
//!   sounds (`/System/Library/Sounds`) so the settings dropdown can populate
//!   without bundling any audio.
//! * `notifications_play_sound` — fire-and-forget playback of a sound
//!   file using the OS event-sound player (`afplay`), which is designed to
//!   mix with other audio, so it doesn't pause Spotify / Music the way an
//!   in-webview `<audio>` element does.

use std::process::Command as ProcessCommand;

use raum_core::config::{BadgeMode, Config};
use tauri::{AppHandle, Runtime};

use crate::notifications;
use crate::state::AppHandleState;

// The modern UNUserNotificationCenter-based send command lives at
// `crate::notifications::send::notifications_send` and is registered
// directly from `lib.rs`. Tauri's `#[command]` macro generates the
// `__cmd__notifications_send` shim alongside the function definition,
// which a plain `pub use` does not re-export.

/// §11.3 — `app.set_dock_badge(count)`. A `count` of 0 clears the badge.
#[tauri::command]
pub fn set_dock_badge<R: Runtime>(app: AppHandle<R>, count: u32) -> Result<(), String> {
    notifications::set_dock_badge(&app, count);
    Ok(())
}

/// §11.6 — bring the raum window forward when the user clicks an OS
/// notification. The TS side also emits `terminal-focus-requested` with the
/// originating session id so the pane scrolls into view.
#[tauri::command]
pub fn notifications_focus_main<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    notifications::focus_window(&app);
    Ok(())
}

/// §11.4 — persist that the one-time "notifications denied" hint banner has
/// been shown. Idempotent; safe to call more than once.
#[tauri::command(async)]
pub fn notifications_mark_hint_shown(
    state: tauri::State<'_, AppHandleState>,
) -> Result<(), String> {
    let store = state.config_store.lock().map_err(|e| e.to_string())?;
    let mut cfg: Config = store.read_config().map_err(|e| e.to_string())?;
    if cfg.notifications.notifications_hint_shown {
        return Ok(());
    }
    cfg.notifications.notifications_hint_shown = true;
    store.write_config(&cfg).map_err(|e| e.to_string())
}

/// §11 — persist user notification preferences from the settings modal.
/// Updates `notify_on_waiting`, `notify_on_done`, the banner master switch,
/// the optional sound path, and the dock `badge_mode` atomically in a
/// single config write.
#[tauri::command(async)]
pub fn config_set_notifications(
    state: tauri::State<'_, AppHandleState>,
    notify_on_waiting: bool,
    notify_on_done: bool,
    notify_banner_enabled: bool,
    sound: Option<String>,
    badge_mode: BadgeMode,
) -> Result<(), String> {
    let store = state.config_store.lock().map_err(|e| e.to_string())?;
    let mut cfg: Config = store.read_config().map_err(|e| e.to_string())?;
    cfg.notifications.notify_on_waiting = notify_on_waiting;
    cfg.notifications.notify_on_done = notify_on_done;
    cfg.notifications.notify_banner_enabled = notify_banner_enabled;
    cfg.notifications.badge_mode = badge_mode;
    // Treat empty string as None (no sound file configured).
    cfg.notifications.sound = sound.filter(|s| !s.trim().is_empty());
    store.write_config(&cfg).map_err(|e| e.to_string())
}

/// One entry in the OS-bundled sound list returned by
/// [`notifications_list_system_sounds`].
#[derive(Debug, serde::Serialize)]
pub struct SystemSound {
    /// Human-friendly label derived from the filename without its extension
    /// (e.g. `"Glass"`, `"complete"`).
    pub name: String,
    /// Absolute path to the sound file. Stored verbatim in
    /// `Config.notifications.sound` when the user picks this entry.
    pub path: String,
}

/// Directory holding the OS-bundled alert sounds.
const SYSTEM_SOUND_DIR: &str = "/System/Library/Sounds";

/// File extensions considered audio: AIFF for the system sounds, plus the
/// other formats `afplay` plays.
const AUDIO_EXTENSIONS: &[&str] = &["aiff", "aif", "wav", "mp3", "flac", "m4a"];

/// §11.5 — list OS-bundled alert sounds for the settings dropdown. Returns an
/// empty `Vec` when the sound directory cannot be read; the caller is
/// expected to gracefully degrade to the "None" / "Custom path" options.
#[tauri::command(async)]
pub fn notifications_list_system_sounds() -> Vec<SystemSound> {
    let mut out: Vec<SystemSound> = Vec::new();
    let Ok(entries) = std::fs::read_dir(SYSTEM_SOUND_DIR) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if !AUDIO_EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        out.push(SystemSound {
            name: stem.to_string(),
            path: path.to_string_lossy().into_owned(),
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// §11.5 — play `path` as an OS event sound. Fire-and-forget: spawns
/// `afplay` and returns immediately.
///
/// We delegate to the OS event-sound player instead of the webview's
/// `<audio>` element because `HTMLAudioElement` in WKWebView registers with
/// the system's "Now Playing" media session, which pauses Spotify / Apple
/// Music and never resumes them. `afplay` is a short event-sound player and
/// mixes with other audio by default.
///
/// Errors are swallowed into `Ok(())` and logged — notification delivery
/// must not fail just because the user's sound file is missing or the
/// player binary isn't installed.
#[tauri::command(async)]
pub fn notifications_play_sound(path: String) -> Result<(), String> {
    spawn_event_sound(&path);
    Ok(())
}

/// Stop a user-supplied path from being parsed as an option by the player.
///
/// `afplay` does **not** understand the `--` end-of-options marker (it errors
/// with "unknown argument: --"), so we can't rely on that alone; prefixing a
/// leading-dash path with `./` makes it unambiguously a path.
fn option_safe_path(path: &str) -> std::borrow::Cow<'_, str> {
    if path.starts_with('-') {
        std::borrow::Cow::Owned(format!("./{path}"))
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

fn spawn_event_sound(path: &str) {
    let arg = option_safe_path(path);
    match ProcessCommand::new("afplay").arg(arg.as_ref()).spawn() {
        Ok(child) => reap_detached(child),
        Err(e) => eprintln!("afplay spawn failed ({path}): {e}"),
    }
}

/// Dropping a `Child` does not reap it, leaving a zombie until the parent
/// exits. A tiny detached thread waits on the process so the kernel can
/// clean it up promptly.
fn reap_detached(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

// ---------------------------------------------------------------------------
// Real OS-level authorization probe (replaces the always-true plugin lie).
// `tauri-plugin-notification`'s desktop `permission_state()` is hard-coded to
// `Granted`, so the frontend's badge can never reflect what the user actually
// configured in System Settings. We probe the OS directly here.
// ---------------------------------------------------------------------------

/// Result of [`notifications_check_authorization`].
///
/// `status` is `"granted" | "denied" | "unknown"`. `bundle_id` names the
/// principal that actually receives the notifications — important because
/// `tauri-plugin-notification` masquerades as Terminal in unbundled
/// dev builds, so the badge reflects Terminal's permission rather than the
/// raum bundle's. `is_dev_mode` lets the UI surface that masquerade.
#[derive(Debug, serde::Serialize)]
pub struct NotificationAuthorization {
    pub status: String,
    pub bundle_id: String,
    pub is_dev_mode: bool,
    pub note: Option<String>,
}

/// Probe the actual OS-level authorization for raum's notifications. Used in
/// place of `@tauri-apps/plugin-notification`'s `isPermissionGranted` because
/// the plugin's desktop impl returns `Granted` unconditionally.
///
/// Runs on the blocking pool: the probe parks the calling thread on
/// `recv_timeout` for up to 2 s waiting for the UserNotifications completion
/// block, which would freeze the UI if it ran inline on the main thread.
#[tauri::command]
pub async fn notifications_check_authorization<R: Runtime>(
    app: AppHandle<R>,
) -> Result<NotificationAuthorization, String> {
    tauri::async_runtime::spawn_blocking(move || check_authorization_blocking(&app))
        .await
        .map_err(|e| format!("notifications_check_authorization join: {e}"))
}

fn check_authorization_blocking<R: Runtime>(app: &AppHandle<R>) -> NotificationAuthorization {
    let is_dev = tauri::is_dev();
    let bundle_id = app.config().identifier.clone();
    let status = if is_dev {
        "unknown"
    } else {
        check_macos_authorization()
    };
    let note = if is_dev {
        Some(
            "Dev build: the unbundled binary has no Info.plist, so the \
             modern UserNotifications API has no bundle to attach to. \
             Build and launch the bundled app (`task build`) to verify \
             raum's own macOS authorization end to end."
                .to_string(),
        )
    } else {
        None
    };
    NotificationAuthorization {
        status: status.to_string(),
        bundle_id,
        is_dev_mode: is_dev,
        note,
    }
}

fn check_macos_authorization() -> &'static str {
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2_user_notifications::{UNNotificationSettings, UNUserNotificationCenter};

    let (tx, rx) = mpsc::channel();
    let completion = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
        #[allow(unsafe_code)]
        let settings = unsafe { settings.as_ref() };
        let _ = tx.send(map_macos_authorization_status(
            settings.authorizationStatus(),
        ));
    });

    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.getNotificationSettingsWithCompletionHandler(&completion);

    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(status) => status,
        Err(_) => "unknown",
    }
}

fn map_macos_authorization_status(
    status: objc2_user_notifications::UNAuthorizationStatus,
) -> &'static str {
    use objc2_user_notifications::UNAuthorizationStatus;

    if status == UNAuthorizationStatus::Authorized
        || status == UNAuthorizationStatus::Provisional
        || status == UNAuthorizationStatus::Ephemeral
    {
        "granted"
    } else if status == UNAuthorizationStatus::Denied {
        "denied"
    } else {
        return "unknown";
    }
}

/// Open the OS notification settings panel so the user can toggle the
/// permission directly; the deep link lands on the right pane.
///
/// Only spawns (never waits): `open` blocks until System Settings has
/// finished launching, which is seconds on a cold start.
#[tauri::command]
pub async fn notifications_open_system_settings() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(open_system_settings_blocking)
        .await
        .map_err(|e| format!("notifications_open_system_settings join: {e}"))?
}

fn open_system_settings_blocking() -> Result<(), String> {
    // The `Notifications-Settings.extension` URL is the macOS 13+ form.
    let child = ProcessCommand::new("open")
        .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
        .spawn()
        .map_err(|e| e.to_string())?;
    reap_detached(child);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::map_macos_authorization_status;
    use objc2_user_notifications::UNAuthorizationStatus;

    #[test]
    fn maps_authorized_statuses_to_granted() {
        assert_eq!(
            map_macos_authorization_status(UNAuthorizationStatus::Authorized),
            "granted"
        );
        assert_eq!(
            map_macos_authorization_status(UNAuthorizationStatus::Provisional),
            "granted"
        );
        assert_eq!(
            map_macos_authorization_status(UNAuthorizationStatus::Ephemeral),
            "granted"
        );
    }

    #[test]
    fn maps_denied_status_to_denied() {
        assert_eq!(
            map_macos_authorization_status(UNAuthorizationStatus::Denied),
            "denied"
        );
    }

    #[test]
    fn maps_not_determined_to_unknown() {
        assert_eq!(
            map_macos_authorization_status(UNAuthorizationStatus::NotDetermined),
            "unknown"
        );
    }
}
