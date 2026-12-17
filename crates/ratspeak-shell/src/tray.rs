//! An app's tray icon. Without one, closing the window quits the app, since
//! nothing else could bring the window back. On Linux it can be switched off.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tauri::{AppHandle, Runtime};

use crate::{ShellError, preferences};

/// Set while this app's tray icon exists.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// The app preference that turns the icon off.
pub const PREFERENCE: &str = "tray_icon";

/// Only Linux offers the switch: macOS keeps its menu bar item, Windows its tray.
pub const SWITCHABLE: bool = cfg!(target_os = "linux");

/// Shown unless the preference turned it off.
fn shown_in(preferences: &Value) -> bool {
    preferences[PREFERENCE] != false
}

/// Whether the app should show its icon at start.
pub fn wanted(preferences: &Value) -> bool {
    !SWITCHABLE || shown_in(preferences)
}

/// Installs the tray and records it; a failure only logs, so the app still
/// starts without one. On Linux the icon goes up once a tray host appears.
pub fn install<R: Runtime>(
    app: &AppHandle<R>,
    product: &str,
    build: fn(&AppHandle<R>) -> tauri::Result<()>,
) -> bool {
    if recorded(build(app), product) {
        return true;
    }
    #[cfg(target_os = "linux")]
    linux::install_when_host_appears(app.clone(), build);
    false
}

fn recorded(built: tauri::Result<()>, product: &str) -> bool {
    match built {
        Ok(()) => {
            SHOWN.store(true, Ordering::Release);
            true
        }
        Err(_) => {
            tracing::warn!(
                reason = "tray_unavailable",
                "tray unavailable; closing the window quits {product}"
            );
            false
        }
    }
}

/// A login launch can start before the desktop's tray host (the SNI watcher),
/// and the tray never registers on its own once that failed.
#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::Ordering;

    use gio::{BusNameWatcherFlags, BusType};
    use tauri::{AppHandle, Runtime};

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";

    /// Main thread: the watch reports on this thread's main context.
    pub(super) fn install_when_host_appears<R: Runtime>(
        app: AppHandle<R>,
        build: fn(&AppHandle<R>) -> tauri::Result<()>,
    ) {
        let _ = gio::bus_watch_name(
            BusType::Session,
            WATCHER,
            BusNameWatcherFlags::NONE,
            move |_, _, _| {
                if super::SHOWN.load(Ordering::Acquire)
                    || !super::wanted(&crate::preferences::read(&app))
                {
                    return;
                }
                if build(&app).is_ok() {
                    super::SHOWN.store(true, Ordering::Release);
                    tracing::info!("tray host appeared; tray icon shown");
                }
            },
            |_, _| {},
        );
    }
}

/// [`install`], unless the app's preference turned the icon off.
pub fn install_if_wanted<R: Runtime>(
    app: &AppHandle<R>,
    product: &str,
    build: fn(&AppHandle<R>) -> tauri::Result<()>,
) -> bool {
    if !wanted(&preferences::read(app)) {
        tracing::info!("tray icon off; closing the window quits {product}");
        return false;
    }
    install(app, product, build)
}

/// Shows or hides the icon `id` at once and remembers the choice.
pub fn set_shown<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    shown: bool,
    build: impl FnOnce(&AppHandle<R>) -> tauri::Result<()>,
) -> Result<Value, ShellError> {
    if !SWITCHABLE {
        return Err(ShellError::new(
            "unsupported",
            "The tray icon can't be turned off here",
        ));
    }
    let present = SHOWN.load(Ordering::Acquire);
    if shown && !present {
        build(app).map_err(|_| {
            tracing::warn!(reason = "tray_unavailable", "tray unavailable");
            ShellError::new("unavailable", "No system tray is available on this desktop")
        })?;
        SHOWN.store(true, Ordering::Release);
    } else if !shown && present {
        SHOWN.store(false, Ordering::Release);
        let _ = app.remove_tray_by_id(id);
    }
    preferences::write(app, PREFERENCE, json!(shown))?;
    Ok(json!({ "shown": shown }))
}

/// Whether this desktop offers the switch, and whether the icon is there now.
#[tauri::command]
pub fn tray_icon_state() -> Value {
    json!({ "available": SWITCHABLE, "shown": SHOWN.load(Ordering::Acquire) })
}

/// Whether closing the main window should hide it rather than quit.
pub fn close_hides_window<R: Runtime>(_app: &AppHandle<R>) -> bool {
    hides()
}

fn hides() -> bool {
    cfg!(target_os = "macos") || SHOWN.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_shows_unless_turned_off() {
        assert!(shown_in(&json!({})));
        assert!(shown_in(&json!({ "tray_icon": true })));
        assert!(shown_in(&json!({ "tray_icon": "off" })));
        assert!(!shown_in(&json!({ "tray_icon": false })));
        assert_eq!(wanted(&json!({ "tray_icon": false })), !SWITCHABLE);
        assert!(wanted(&json!({})));
    }

    #[test]
    fn closing_hides_only_while_an_icon_is_there() {
        let failed = recorded(
            Err(tauri::Error::Io(std::io::Error::other("no watcher"))),
            "Test",
        );
        assert!(!failed);
        assert_eq!(hides(), cfg!(target_os = "macos"));
        assert!(recorded(Ok(()), "Test"));
        assert!(hides());
        assert_eq!(tray_icon_state()["shown"], true);
        SHOWN.store(false, Ordering::Release);
        assert_eq!(hides(), cfg!(target_os = "macos"));
    }
}
