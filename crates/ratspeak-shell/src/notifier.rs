//! Posts an app's alerts with the platform's notification API. Each app
//! composes its own; this only shows and withdraws them.

#[cfg(not(target_os = "android"))]
use tauri_plugin_notification::NotificationExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeNotificationKind {
    Message,
    Channel,
    Game,
    Call,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeNotification {
    pub kind: NativeNotificationKind,
    pub title: String,
    pub body: String,
    /// The route a tap opens, e.g. `lxmf:<hash>`; it also groups alerts.
    pub thread_id: Option<String>,
    /// A later alert with the same id replaces the earlier one.
    pub notification_id: Option<i32>,
}

impl NativeNotification {
    pub fn new(
        kind: NativeNotificationKind,
        title: impl Into<String>,
        body: impl Into<String>,
        route: impl Into<String>,
        notification_id: i32,
    ) -> Self {
        Self {
            kind,
            title: title.into(),
            body: body.into(),
            thread_id: Some(route.into()),
            notification_id: Some(notification_id),
        }
    }
}

pub struct TauriNotifier {
    #[cfg(not(target_os = "android"))]
    handle: tauri::AppHandle,
}

impl TauriNotifier {
    pub fn new(handle: tauri::AppHandle) -> Self {
        #[cfg(target_os = "android")]
        {
            let _ = handle;
            Self {}
        }
        #[cfg(not(target_os = "android"))]
        Self { handle }
    }
}

impl TauriNotifier {
    pub fn notify(&self, notification: NativeNotification) {
        #[cfg(target_os = "android")]
        android::notify(notification);
        // An installed copy posts natively so an alert carries its route. Run
        // outside its bundle it has no notification center: the plugin posts.
        #[cfg(target_os = "macos")]
        if !tauri::is_dev() {
            let handle = self.handle.clone();
            let _ = self.handle.run_on_main_thread(move || {
                if let Err(notification) = mac::deliver(notification) {
                    Self::notify_with_plugin(&handle, notification);
                }
            });
            return;
        }
        // Posted directly so a tap carries the alert's route back.
        #[cfg(target_os = "linux")]
        let notification = {
            let name = crate::app_name(&self.handle);
            match linux::deliver(&name, notification) {
                Ok(()) => return,
                Err(notification) => notification,
            }
        };
        #[cfg(windows)]
        let notification = if installed_on_windows() {
            match win::deliver(&self.handle.config().identifier, notification) {
                Ok(()) => return,
                Err(notification) => notification,
            }
        } else {
            notification
        };
        #[cfg(not(target_os = "android"))]
        Self::notify_with_plugin(&self.handle, notification);
    }

    /// Where a tapped alert's route goes: macOS, Windows and Linux. A tap on
    /// Android goes through its bridge; on iOS it focuses the app.
    pub fn on_tap(&self, on_tap: impl Fn(&tauri::AppHandle, String) + Send + Sync + 'static) {
        #[cfg(target_os = "macos")]
        if !tauri::is_dev() {
            let handle = self.handle.clone();
            let on_tap: mac::OnTap = Box::new(move |route| on_tap(&handle, route));
            let _ = self.handle.run_on_main_thread(move || mac::on_tap(on_tap));
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            let handle = self.handle.clone();
            set_tap_handler(Box::new(move |route| on_tap(&handle, route)));
        }
        #[cfg(target_os = "linux")]
        linux::listen();
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        let _ = on_tap;
    }

    /// Withdraw the alert posted with `notification_id`, where the platform
    /// can: macOS, Windows and Linux.
    pub fn withdraw(&self, notification_id: i32) {
        #[cfg(target_os = "macos")]
        if !tauri::is_dev() {
            let _ = self
                .handle
                .run_on_main_thread(move || mac::withdraw_one(notification_id));
        }
        #[cfg(windows)]
        if installed_on_windows() {
            let app = windows::core::HSTRING::from(self.handle.config().identifier.as_str());
            let tag = windows::core::HSTRING::from(notification_id.to_string());
            let group = windows::core::HSTRING::from(win::GROUP);
            let _ = windows::UI::Notifications::ToastNotificationManager::History()
                .and_then(|history| history.RemoveGroupedTagWithId(&tag, &group, &app));
        }
        #[cfg(target_os = "linux")]
        linux::withdraw_one(notification_id);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        let _ = notification_id;
    }

    /// Withdraw everything this app posted. Android's bridge follows with phase C.
    pub fn withdraw_all(&self) {
        // In development the plugin posts as Terminal. On the main thread,
        // after any alert still queued there.
        #[cfg(target_os = "macos")]
        if !tauri::is_dev() {
            let _ = self.handle.run_on_main_thread(mac::withdraw);
        }
        // The plugin names the app only when it runs installed.
        #[cfg(windows)]
        if installed_on_windows() {
            win::forget();
            let app = windows::core::HSTRING::from(self.handle.config().identifier.as_str());
            let _ = windows::UI::Notifications::ToastNotificationManager::History()
                .and_then(|history| history.ClearWithId(&app));
        }
        #[cfg(target_os = "linux")]
        linux::withdraw();
        #[cfg(target_os = "ios")]
        {
            let _ = self.handle.notification().remove_all_active();
        }
    }
}

#[cfg(not(target_os = "android"))]
impl TauriNotifier {
    fn notify_with_plugin(handle: &tauri::AppHandle, notification: NativeNotification) {
        let NativeNotification {
            kind: _kind,
            title,
            body,
            thread_id,
            notification_id,
        } = notification;
        let state = match handle.notification().permission_state() {
            Ok(state) => state,
            Err(_) => {
                tracing::warn!(
                    reason = "permission_check_failed",
                    "notification permission check failed"
                );
                return;
            }
        };
        if state != tauri_plugin_notification::PermissionState::Granted {
            tracing::debug!(?state, "native notification skipped without permission");
            return;
        }

        let mut builder = handle
            .notification()
            .builder()
            .title(title)
            .body(body)
            .auto_cancel();

        #[cfg(target_os = "ios")]
        {
            // The plugin exposes iOS sounds as names rather than exposing
            // `UNNotificationSound.default` directly. `default` intentionally
            // names no bundled custom file, so UserNotifications follows its
            // documented missing-file fallback and plays the system default.
            // Without a sound object, iOS shows the banner silently. The OS
            // still owns Sounds, Haptics, silent-mode and Focus decisions.
            builder = builder.sound("default");
        }

        if let Some(id) = notification_id {
            builder = builder.id(id);
        }
        if let Some(thread_id) = thread_id {
            // `route` lets the frontend `onAction` handler deep-link a tapped
            // notification to the right view (lxmf:<hash> /
            // lrgp:<session> / channels:<hub>:<hex-room>).
            // Android uses its separate Application-context delivery adapter.
            // Windows and Linux reach here only when their direct post fails
            // (no notification server, a development build); a tap then only
            // focuses the window.
            builder = builder
                .extra("route", thread_id.clone())
                .group(thread_id.clone());
            #[cfg(target_os = "ios")]
            {
                // notification 2.3.3 drops `extra` when reconstructing an iOS
                // tap, but preserves actionTypeId. Route validation remains in
                // the frontend before this value can cause navigation.
                builder = builder.action_type_id(thread_id);
            }
        }
        if builder.show().is_err() {
            tracing::warn!(reason = "show_failed", "native notification failed");
        }
    }
}

/// macOS: NSUserNotificationCenter directly, since the plugin posts with no
/// route and no way back. The API is deprecated but is what the plugin uses.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AllocAnyThread, ClassType, DefinedClass, define_class, msg_send};
    use objc2_foundation::{
        NSDictionary, NSString, NSUserNotification, NSUserNotificationCenter,
        NSUserNotificationCenterDelegate, NSUserNotificationDefaultSoundName, ns_string,
    };

    use super::NativeNotification;

    pub(super) type OnTap = Box<dyn Fn(String) + Send + Sync>;

    pub(super) struct Ivars {
        on_tap: OnTap,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "RatspeakAlertDelegate"]
        #[ivars = Ivars]
        pub(super) struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl NSUserNotificationCenterDelegate for Delegate {
            #[unsafe(method(userNotificationCenter:didActivateNotification:))]
            fn did_activate(
                &self,
                _center: &NSUserNotificationCenter,
                notification: &NSUserNotification,
            ) {
                tapped(&self.ivars().on_tap, notification);
            }

            // Shown even while the app is active: an app posts only with its
            // window off screen.
            #[unsafe(method(userNotificationCenter:shouldPresentNotification:))]
            fn should_present(
                &self,
                _center: &NSUserNotificationCenter,
                _notification: &NSUserNotification,
            ) -> bool {
                true
            }
        }
    );

    impl Delegate {
        pub(super) fn new(on_tap: OnTap) -> Retained<Self> {
            let this = Self::alloc().set_ivars(Ivars { on_tap });
            // SAFETY: NSObject's designated initializer on a fresh allocation.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// A tap hands the alert's route to the app; one without a route, nothing.
    pub(super) fn tapped(on_tap: &OnTap, notification: &NSUserNotification) {
        if let Some(route) = route(notification) {
            on_tap(route);
        }
    }

    /// The route an alert carries in its user info.
    pub(super) fn route(notification: &NSUserNotification) -> Option<String> {
        let route = notification
            .userInfo()?
            .objectForKey(ns_string!("route"))?
            .downcast::<NSString>()
            .ok()?;
        Some(route.to_string())
    }

    pub(super) fn alert(notification: &NativeNotification) -> Retained<NSUserNotification> {
        let alert = NSUserNotification::new();
        alert.setTitle(Some(&NSString::from_str(&notification.title)));
        alert.setInformativeText(Some(&NSString::from_str(&notification.body)));
        // SAFETY: an immutable string constant Foundation exports.
        alert.setSoundName(Some(unsafe { NSUserNotificationDefaultSoundName }));
        if let Some(id) = notification.notification_id {
            // A later alert with the same id replaces this one.
            alert.setIdentifier(Some(&NSString::from_str(&id.to_string())));
        }
        if let Some(route) = &notification.thread_id {
            let route = NSString::from_str(route);
            let object: &AnyObject = &route;
            let info = NSDictionary::from_slices(&[ns_string!("route")], &[object]);
            // SAFETY: a property-list dictionary of strings, as user info requires.
            unsafe { alert.setUserInfo(Some(&info)) };
        }
        alert
    }

    /// The app's notification center; none outside an app bundle, where the
    /// binding's own accessor panics.
    pub(super) fn center() -> Option<Retained<NSUserNotificationCenter>> {
        // SAFETY: a class method that returns the shared center or nil.
        unsafe {
            msg_send![
                NSUserNotificationCenter::class(),
                defaultUserNotificationCenter
            ]
        }
    }

    /// Main thread. Hands the alert back when there is no center to post it.
    pub(super) fn deliver(notification: NativeNotification) -> Result<(), NativeNotification> {
        let Some(center) = center() else {
            return Err(notification);
        };
        center.deliverNotification(&alert(&notification));
        Ok(())
    }

    /// Main thread.
    pub(super) fn withdraw() {
        if let Some(center) = center() {
            center.removeAllDeliveredNotifications();
        }
    }

    /// Main thread.
    pub(super) fn withdraw_one(notification_id: i32) {
        let Some(center) = center() else {
            return;
        };
        let wanted = notification_id.to_string();
        for alert in center.deliveredNotifications().iter() {
            if alert
                .identifier()
                .is_some_and(|id| id.to_string() == wanted)
            {
                center.removeDeliveredNotification(&alert);
            }
        }
    }

    /// Main thread, once. The center holds its delegate weakly, so this one
    /// lives as long as the app.
    pub(super) fn on_tap(on_tap: OnTap) {
        let Some(center) = center() else {
            return;
        };
        let delegate = Delegate::new(on_tap);
        // SAFETY: a delegate implementing the protocol, kept alive below.
        unsafe { center.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        std::mem::forget(delegate);
    }
}

/// Windows names an installed app's alerts by its AppUserModelID, which the
/// installer's Start menu shortcut sets to the bundle identifier; a build run
/// from `target` has none.
#[cfg(windows)]
fn installed_on_windows() -> bool {
    tauri::utils::platform::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.display().to_string()))
        .is_some_and(|dir| !dir.ends_with("\\target\\debug") && !dir.ends_with("\\target\\release"))
}

#[cfg(any(target_os = "linux", windows, test))]
type TapHandler = Box<dyn Fn(String) + Send + Sync>;

#[cfg(any(target_os = "linux", windows, test))]
static TAP_HANDLER: std::sync::RwLock<Option<TapHandler>> = std::sync::RwLock::new(None);

#[cfg(any(target_os = "linux", windows, test))]
fn set_tap_handler(handler: TapHandler) {
    *TAP_HANDLER.write().unwrap_or_else(|e| e.into_inner()) = Some(handler);
}

/// A tapped Windows or Linux alert hands its route to the app.
#[cfg(any(target_os = "linux", windows, test))]
fn tapped(route: String) {
    if let Some(handler) = TAP_HANDLER
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        handler(route);
    }
}

/// Linux: the freedesktop notification service over GTK's own session bus
/// connection, subscribed to its signals before the first alert, so a tap's
/// `default` action reaches this connection, which some services address
/// alone. Closed alerts are forgotten as the service reports them.
#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    use gio::glib::{self, ToVariant, Variant};
    use gio::{BusType, DBusCallFlags, DBusConnection, DBusSignalFlags};

    use super::NativeNotification;

    const SERVICE: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    const TIMEOUT_MS: i32 = 5_000;

    #[derive(Default)]
    struct Shown {
        /// The service's id for each alert key; anonymous keys are negative.
        ids: HashMap<i64, u32>,
        /// The route a tap on the service's alert opens.
        routes: HashMap<u32, String>,
    }

    static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
    static NEXT_ANONYMOUS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

    fn bus() -> Option<&'static DBusConnection> {
        static BUS: OnceLock<Option<DBusConnection>> = OnceLock::new();
        BUS.get_or_init(|| gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE).ok())
            .as_ref()
    }

    fn shown<T>(f: impl FnOnce(&mut Shown) -> T) -> T {
        f(SHOWN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Shown::default))
    }

    /// Subscribes on the main context, which then delivers the service's signals.
    pub(super) fn listen() {
        glib::MainContext::default().invoke(|| {
            let Some(bus) = bus() else { return };
            bus.signal_subscribe(
                Some(SERVICE),
                Some(SERVICE),
                Some("ActionInvoked"),
                Some(PATH),
                None,
                DBusSignalFlags::NONE,
                |_, _, _, _, _, args| {
                    let Some((id, action)) = args.get::<(u32, String)>() else {
                        return;
                    };
                    if action != "default" {
                        return;
                    }
                    if let Some(route) = shown(|shown| shown.routes.get(&id).cloned()) {
                        super::tapped(route);
                    }
                },
            );
            bus.signal_subscribe(
                Some(SERVICE),
                Some(SERVICE),
                Some("NotificationClosed"),
                Some(PATH),
                None,
                DBusSignalFlags::NONE,
                |_, _, _, _, _, args| {
                    if let Some((id, _reason)) = args.get::<(u32, u32)>() {
                        shown(|shown| forget(shown, id));
                    }
                },
            );
        });
    }

    fn forget(shown: &mut Shown, id: u32) {
        shown.routes.remove(&id);
        shown.ids.retain(|_, shown_id| *shown_id != id);
    }

    /// The installed icon by the executable's name; from an AppImage, the file in its mount.
    fn icon() -> String {
        let Some(name) = std::env::current_exe().ok().and_then(|exe| {
            exe.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }) else {
            return String::new();
        };
        std::env::var_os("APPDIR")
            .filter(|dir| !dir.is_empty())
            .map(|dir| {
                std::path::Path::new(&dir)
                    .join(format!("usr/share/icons/hicolor/128x128/apps/{name}.png"))
            })
            .filter(|path| path.is_file())
            .map_or(name, |path| format!("file://{}", path.display()))
    }

    pub(super) fn deliver(
        app_name: &str,
        notification: NativeNotification,
    ) -> Result<(), NativeNotification> {
        let Some(bus) = bus() else {
            return Err(notification);
        };
        let key = notification
            .notification_id
            .map(i64::from)
            .unwrap_or_else(|| NEXT_ANONYMOUS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed));
        let replaces = shown(|shown| shown.ids.get(&key).copied().unwrap_or(0));
        let actions: Vec<String> = if notification.thread_id.is_some() {
            vec!["default".to_owned(), "Open".to_owned()]
        } else {
            Vec::new()
        };
        // Tauri names the desktop entry after the product.
        let hints = HashMap::from([("desktop-entry".to_owned(), app_name.to_variant())]);
        let args = (
            app_name.to_owned(),
            replaces,
            icon(),
            notification.title.clone(),
            notification.body.clone(),
            actions,
            hints,
            -1i32,
        )
            .to_variant();
        let reply = bus.call_sync(
            Some(SERVICE),
            PATH,
            SERVICE,
            "Notify",
            Some(&args),
            Some(glib::VariantTy::new("(u)").expect("valid type")),
            DBusCallFlags::NONE,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
        );
        let Some((id,)) = reply.ok().and_then(|reply: Variant| reply.get::<(u32,)>()) else {
            return Err(notification);
        };
        shown(|shown| {
            if replaces != 0 && replaces != id {
                forget(shown, replaces);
            }
            shown.ids.insert(key, id);
            match notification.thread_id {
                Some(route) => shown.routes.insert(id, route),
                None => shown.routes.remove(&id),
            };
        });
        Ok(())
    }

    fn close(id: u32) {
        if let Some(bus) = bus() {
            bus.call(
                Some(SERVICE),
                PATH,
                SERVICE,
                "CloseNotification",
                Some(&(id,).to_variant()),
                None,
                DBusCallFlags::NONE,
                TIMEOUT_MS,
                gio::Cancellable::NONE,
                |_| {},
            );
        }
    }

    pub(super) fn withdraw() {
        let ids: Vec<u32> = shown(|shown| {
            shown.routes.clear();
            shown.ids.drain().map(|(_, id)| id).collect()
        });
        ids.into_iter().for_each(close);
    }

    pub(super) fn withdraw_one(notification_id: i32) {
        if let Some(id) = shown(|shown| shown.ids.remove(&i64::from(notification_id))) {
            shown(|shown| shown.routes.remove(&id));
            close(id);
        }
    }
}

/// Windows: a WinRT toast under the installed AppUserModelID, kept alive so
/// its `Activated` handler hands the alert's route back while the app runs.
/// After a restart a tap from Action Center only opens the app.
#[cfg(windows)]
mod win {
    use std::sync::Mutex;

    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::{HSTRING, IInspectable};

    use super::NativeNotification;

    const KEPT: usize = 32;
    /// Every toast's group, so one can be withdrawn by its tag.
    pub(super) const GROUP: &str = "ratspeak";
    static SHOWN: Mutex<Vec<ToastNotification>> = Mutex::new(Vec::new());

    pub(super) fn deliver(
        app_id: &str,
        notification: NativeNotification,
    ) -> Result<(), NativeNotification> {
        match show(app_id, &notification) {
            Ok(toast) => {
                let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
                if shown.len() >= KEPT {
                    shown.remove(0);
                }
                shown.push(toast);
                Ok(())
            }
            Err(_) => Err(notification),
        }
    }

    fn show(
        app_id: &str,
        notification: &NativeNotification,
    ) -> windows::core::Result<ToastNotification> {
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(super::toast_xml(notification)))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        if let Some(id) = notification.notification_id {
            // A later alert with the same tag replaces this one.
            toast.SetTag(&HSTRING::from(id.to_string()))?;
        }
        toast.SetGroup(&HSTRING::from(GROUP))?;
        if let Some(route) = notification.thread_id.clone() {
            toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
                move |_, _| {
                    super::tapped(route.clone());
                    Ok(())
                },
            ))?;
        }
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?
            .Show(&toast)?;
        Ok(toast)
    }

    pub(super) fn forget() {
        SHOWN.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// The toast's XML: a generic template with the title and body, its route as
/// the launch argument.
#[cfg(any(windows, test))]
fn toast_xml(notification: &NativeNotification) -> String {
    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                ch if (ch as u32) < 0x20 && !matches!(ch, '\n' | '\t') => {}
                ch => out.push(ch),
            }
        }
        out
    }
    let launch = notification
        .thread_id
        .as_deref()
        .map(|route| format!(" launch=\"{}\"", escape(route)))
        .unwrap_or_default();
    format!(
        "<toast{launch}><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape(&notification.title),
        escape(&notification.body),
    )
}

#[cfg(any(target_os = "android", test))]
fn android_notification_payload(notification: &NativeNotification) -> Result<String, &'static str> {
    if notification
        .thread_id
        .as_deref()
        .is_some_and(|route| !valid_android_route(route))
    {
        return Err("invalid_route");
    }
    let channel_id = match notification.kind {
        NativeNotificationKind::Message
        | NativeNotificationKind::Channel
        | NativeNotificationKind::Game => "ratspeak_messages",
        NativeNotificationKind::Call => "ratspeak_calls",
    };
    // Alert text is already abbreviated by the app's preview policy. These
    // outer bounds also protect the JNI/Binder boundary against an
    // unexpectedly large local contact name without altering that policy.
    let title = notification.title.chars().take(512).collect::<String>();
    let body = notification.body.chars().take(2048).collect::<String>();
    let payload = serde_json::json!({
        "title": title,
        "body": body,
        "route": notification.thread_id,
        "id": notification.notification_id,
        "channel": channel_id,
    })
    .to_string();
    if payload.len() > 16 * 1024 {
        return Err("payload_too_large");
    }
    Ok(payload)
}

#[cfg(any(target_os = "android", test))]
fn valid_android_route(route: &str) -> bool {
    fn lowercase_hex(value: &str, length: usize) -> bool {
        value.len() == length
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
    let Some((kind, value)) = route.split_once(':') else {
        return false;
    };
    match kind {
        "lxmf" | "lxst" => lowercase_hex(value, 32),
        // lrgp's session id rule, without its bundled SQLite; tests cross-check it.
        "lrgp" => lowercase_hex(value, 16),
        "channels" => {
            let Some((hub, room)) = value.split_once(':') else {
                return false;
            };
            if !lowercase_hex(hub, 32)
                || room.is_empty()
                || room.len() > 512
                || !room.len().is_multiple_of(2)
                || !lowercase_hex(room, room.len())
            {
                return false;
            }
            let Ok(bytes) = hex::decode(room) else {
                return false;
            };
            let Ok(room) = std::str::from_utf8(&bytes) else {
                return false;
            };
            // Match the frontend's ECMAScript String.trim boundary exactly.
            // Rust's Unicode trim differs for U+0085 and U+FEFF.
            room.trim_matches(|character| {
                matches!(character,
                    '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' |
                    '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' |
                    '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
            }) == room
                && !room.is_empty()
                && !room
                    .chars()
                    .any(|character| character <= '\u{1f}' || character == '\u{7f}')
        }
        _ => false,
    }
}

#[cfg(target_os = "android")]
mod android {
    use super::{NativeNotification, android_notification_payload};
    use jni::objects::{GlobalRef, JClass, JObject, JValue};
    use std::sync::OnceLock;

    struct ApplicationBridge {
        vm: jni::JavaVM,
        application: GlobalRef,
        class: GlobalRef,
    }

    static BRIDGE: OnceLock<ApplicationBridge> = OnceLock::new();

    // Registered by Kotlin after its application bootstrap loads the native
    // library. Strong global refs own only Application and the class, never an
    // Activity/WebView. Every delivery can therefore run after task removal.
    #[unsafe(no_mangle)]
    extern "system" fn Java_org_ratspeak_android_RatspeakNotifications_nativeInitialize(
        env: jni::JNIEnv,
        class: JClass,
        context: JObject,
    ) {
        if BRIDGE.get().is_some() {
            return;
        }
        let registered = (|| -> jni::errors::Result<()> {
            let application = env
                .call_method(
                    context,
                    "getApplicationContext",
                    "()Landroid/content/Context;",
                    &[],
                )?
                .l()?;
            if application.is_null() {
                return Err(jni::errors::Error::NullPtr("Application context"));
            }
            let application = env.auto_local(application);
            let bridge = ApplicationBridge {
                vm: env.get_java_vm()?,
                application: env.new_global_ref(application.as_obj())?,
                class: env.new_global_ref(class)?,
            };
            let _ = BRIDGE.set(bridge);
            Ok(())
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        if registered.is_err() {
            tracing::warn!(
                reason = "notification_bridge_init_failed",
                "Android notification bridge unavailable"
            );
        }
    }

    pub(super) fn notify(notification: NativeNotification) {
        let payload = match android_notification_payload(&notification) {
            Ok(payload) => payload,
            Err(reason) => {
                tracing::warn!(reason, "Android notification payload rejected");
                return;
            }
        };
        let Some(bridge) = BRIDGE.get() else {
            tracing::warn!(
                reason = "notification_bridge_unavailable",
                "Android notification skipped"
            );
            return;
        };
        let Ok(env) = bridge.vm.attach_current_thread() else {
            tracing::warn!(
                reason = "notification_thread_attach_failed",
                "Android notification failed"
            );
            return;
        };
        let result = (|| -> jni::errors::Result<i32> {
            let payload = env.auto_local(JObject::from(env.new_string(payload)?));
            env.call_static_method(
                JClass::from(bridge.class.as_obj()),
                "show",
                "(Landroid/content/Context;Ljava/lang/String;)I",
                &[
                    JValue::Object(bridge.application.as_obj()),
                    JValue::Object(payload.as_obj()),
                ],
            )?
            .i()
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        match result {
            Ok(0) => {}
            Ok(1) => tracing::debug!(reason = "permission_denied", "Android notification skipped"),
            Ok(2) => tracing::warn!(reason = "invalid_payload", "Android notification rejected"),
            _ => tracing::warn!(
                reason = "notification_show_failed",
                "Android notification failed"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tapped_desktop_alert_hands_its_route_to_the_app() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&seen);
        set_tap_handler(Box::new(move |route| sink.lock().unwrap().push(route)));
        tapped("lxmf:00112233445566778899aabbccddeeff".into());
        assert_eq!(
            *seen.lock().unwrap(),
            ["lxmf:00112233445566778899aabbccddeeff"]
        );
    }

    #[test]
    fn a_toast_carries_its_route_and_escapes_its_text() {
        let alert = NativeNotification::new(
            NativeNotificationKind::Message,
            "Ann & <Bob>",
            "\"hi\" it's\u{7}",
            "channels:hub:01",
            7,
        );
        assert_eq!(
            toast_xml(&alert),
            "<toast launch=\"channels:hub:01\"><visual><binding template=\"ToastGeneric\"><text>Ann &amp; &lt;Bob&gt;</text><text>&quot;hi&quot; it&apos;s</text></binding></visual></toast>"
        );
        let bare = NativeNotification {
            thread_id: None,
            ..alert
        };
        assert!(toast_xml(&bare).starts_with("<toast><visual>"));
    }

    #[test]
    fn android_payload_preserves_notification_policy_and_stable_identity() {
        let route = format!("lxmf:{}", "ab".repeat(16));
        let original = NativeNotification::new(
            NativeNotificationKind::Message,
            "Message from Alice",
            "Private preview",
            &route,
            1250,
        );
        let payload: serde_json::Value =
            serde_json::from_str(&android_notification_payload(&original).unwrap()).unwrap();
        assert_eq!(payload["title"], original.title);
        assert_eq!(payload["body"], original.body);
        assert_eq!(payload["route"], route);
        assert_eq!(payload["id"], 1250);
        assert_eq!(payload["channel"], "ratspeak_messages");
        let call = NativeNotification::new(
            NativeNotificationKind::Call,
            "Incoming call",
            "Tap to open Ratspeak",
            format!("lxst:{}", "11".repeat(16)),
            3_000_005,
        );
        let payload: serde_json::Value =
            serde_json::from_str(&android_notification_payload(&call).unwrap()).unwrap();
        assert_eq!(payload["channel"], "ratspeak_calls");
    }

    #[test]
    fn android_routes_reject_noncanonical_targets_and_invalid_channel_utf8() {
        let hub = "ab".repeat(16);
        for route in [
            format!("lxmf:{hub}"),
            format!("lxst:{hub}"),
            "lrgp:0123456789abcdef".into(),
            format!("channels:{hub}:{}", hex::encode("field café")),
            format!("channels:{hub}:{}", hex::encode("\u{85}field")),
        ] {
            assert!(valid_android_route(&route), "{route}");
        }
        for route in [
            "https://example.invalid".into(),
            "lrgp:game-7".into(),
            format!("lxmf:{}", hub.to_uppercase()),
            format!("channels:{hub}:ff"),
            format!("channels:{hub}:0a"),
            format!("channels:{hub}:2061"),
            format!("channels:{hub}:{}", hex::encode("\u{feff}field")),
            format!("channels:{hub}:{}", "61".repeat(257)),
        ] {
            assert!(!valid_android_route(&route), "{route}");
        }
    }

    #[test]
    fn game_routes_follow_lrgps_session_id_rule() {
        for session in [
            "0123456789abcdef",
            "0123456789ABCDEF",
            "0123456789abcde",
            "0123456789abcdef0",
            "g123456789abcdef",
            "",
        ] {
            assert_eq!(
                valid_android_route(&format!("lrgp:{session}")),
                lrgp::protocol::is_valid_session_id(session),
                "{session}"
            );
        }
    }

    /// An alert carries its route and id, a tap on it hands the route to the
    /// app (one without a route hands nothing back), and the delegate answers
    /// the center's tap and presentation calls.
    #[cfg(target_os = "macos")]
    #[test]
    #[allow(deprecated)]
    fn a_macos_alert_carries_its_route_and_a_tap_hands_it_back() {
        use std::sync::{Arc, Mutex};

        use objc2::runtime::NSObjectProtocol;
        use objc2_foundation::NSUserNotification;

        let route = format!("lxmf:{}", "ab".repeat(16));
        let alert = mac::alert(&NativeNotification::new(
            NativeNotificationKind::Message,
            "Message from Alice",
            "hi",
            &route,
            1250,
        ));
        assert_eq!(mac::route(&alert).as_deref(), Some(route.as_str()));
        assert_eq!(
            alert.identifier().map(|id| id.to_string()).as_deref(),
            Some("1250")
        );

        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let on_tap: mac::OnTap = Box::new(move |route| record.lock().unwrap().push(route));
        mac::tapped(&on_tap, &alert);
        mac::tapped(&on_tap, &NSUserNotification::new());
        assert_eq!(*seen.lock().unwrap(), [route]);

        let delegate = mac::Delegate::new(on_tap);
        for selector in [
            objc2::sel!(userNotificationCenter:didActivateNotification:),
            objc2::sel!(userNotificationCenter:shouldPresentNotification:),
        ] {
            assert!(delegate.respondsToSelector(selector));
        }
    }

    /// A copy run outside its bundle (a raw `target/release` binary) has no
    /// notification center: delivery hands the alert back for the plugin, and
    /// withdrawing or a tap handler does nothing instead of panicking on the
    /// main thread.
    #[cfg(target_os = "macos")]
    #[test]
    fn outside_its_bundle_a_macos_alert_falls_back_to_the_plugin() {
        assert!(mac::center().is_none(), "a test binary has no bundle");
        let call = NativeNotification::new(
            NativeNotificationKind::Call,
            "Incoming call",
            "Tap to open Ratspeak",
            format!("lxst:{}", "11".repeat(16)),
            3_000_005,
        );
        assert_eq!(mac::deliver(call.clone()), Err(call));
        mac::withdraw();
        mac::on_tap(Box::new(|_| {}));
    }

    #[test]
    fn android_payload_bounds_unicode_without_splitting_characters() {
        let message = NativeNotification::new(
            NativeNotificationKind::Message,
            "😀".repeat(1000),
            "é".repeat(5000),
            format!("lxmf:{}", "ab".repeat(16)),
            1001,
        );
        let payload = android_notification_payload(&message).unwrap();
        assert!(payload.len() <= 16 * 1024);
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["title"].as_str().unwrap().chars().count(), 512);
        assert_eq!(payload["body"].as_str().unwrap().chars().count(), 2048);
    }
}
