//! The app icon's unread count: the Dock tile's badge on macOS, and the
//! launcher count on Linux docks that show one (KDE Plasma, Ubuntu's dock,
//! Dash to Dock). Windows has none; its taskbar flash is the cue there.

use tauri::AppHandle;

/// Above this the badge reads "99+".
const MAX: u64 = 99;

/// The badge's text for `count`; none at zero.
pub fn label(count: u64) -> Option<String> {
    match count {
        0 => None,
        n if n > MAX => Some(format!("{MAX}+")),
        n => Some(n.to_string()),
    }
}

/// Show `count` on this app's icon, or clear it at zero.
pub fn set_unread(app: &AppHandle, count: u64) {
    #[cfg(target_os = "macos")]
    {
        use tauri::Manager;
        if let Some(window) = app.webview_windows().into_values().next() {
            let _ = window.set_badge_label(label(count));
        }
    }
    // Tauri's own call names the Cargo package's desktop file, which the
    // packages don't install: the launcher knows the app by its product name.
    #[cfg(target_os = "linux")]
    linux::update(
        &format!("application://{}.desktop", crate::app_name(app)),
        count,
    );
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (app, count);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::sync::OnceLock;

    use gio::glib::{ToVariant, Variant};
    use gio::{BusType, DBusConnection};

    const PATH: &str = "/com/canonical/unity/launcherentry/ratspeak";
    const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";

    fn bus() -> Option<&'static DBusConnection> {
        static BUS: OnceLock<Option<DBusConnection>> = OnceLock::new();
        BUS.get_or_init(|| gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE).ok())
            .as_ref()
    }

    /// `Update(s app_uri, a{sv} properties)`, as libunity sends it.
    pub(super) fn payload(app_uri: &str, count: u64) -> Variant {
        let mut properties: HashMap<String, Variant> = HashMap::new();
        properties.insert(
            "count".into(),
            (count.min(i64::MAX as u64) as i64).to_variant(),
        );
        properties.insert("count-visible".into(), (count > 0).to_variant());
        (app_uri.to_owned(), properties).to_variant()
    }

    pub(super) fn update(app_uri: &str, count: u64) {
        let Some(bus) = bus() else { return };
        let _ = bus.emit_signal(
            None,
            PATH,
            INTERFACE,
            "Update",
            Some(&payload(app_uri, count)),
        );
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_launcher_hears_the_count_and_whether_to_show_it() {
            let sent = super::payload("application://Ratspeak.desktop", 3);
            assert_eq!(sent.type_().as_str(), "(sa{sv})");
            assert!(sent.to_string().contains("'count': <int64 3>"));
            assert!(sent.to_string().contains("'count-visible': <true>"));
            let cleared = super::payload("application://Ratspeak.desktop", 0);
            assert!(cleared.to_string().contains("'count-visible': <false>"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn the_badge_counts_to_99_then_says_99_plus_and_clears_at_zero() {
        assert_eq!(label(0), None);
        assert_eq!(label(7).as_deref(), Some("7"));
        assert_eq!(label(99).as_deref(), Some("99"));
        assert_eq!(label(100).as_deref(), Some("99+"));
    }
}
