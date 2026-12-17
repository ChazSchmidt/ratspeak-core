//! iOS: Ratspeak Core's packet tunnel, where the host runs, as this
//! window's process sees it, through the app's Swift `RatspeakTunnelControl`
//! (reached by name through the Objective-C runtime, as Android's window
//! reaches its binder). The window talks to the host over the socket in the
//! App Group; this finds that socket and the run's token, starts, stops and
//! reports why no host serves. The app's `RatspeakAlertHandoff` hands the
//! alerts the tunnel posts for Ratspeak back to it, and `RatspeakFileExport`
//! saves the files the window exports.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyClass;
use objc2_foundation::NSString;
use ratspeak_ipc_client::{Endpoint, TokenProvider};

use crate::{Blocked, ios_group};

// The host's lifecycle codes, as `ratspeak_host_ios_state` reports them.
const FAILED: isize = 2;
const STOPPED: isize = 3;

fn control() -> Option<&'static AnyClass> {
    AnyClass::get(c"RatspeakTunnelControl")
}

fn handoff() -> Option<&'static AnyClass> {
    AnyClass::get(c"RatspeakAlertHandoff")
}

/// The run's token, asked of the tunnel before every connect, so the link
/// meets a relaunched tunnel's new host with its new token. Blocks for at most
/// about 2 s; none while the tunnel is down.
pub(crate) fn token_provider() -> TokenProvider {
    Arc::new(|| {
        let control = control()?;
        let reply = autoreleasepool(|_| {
            // SAFETY: `hostToken` takes nothing and returns an autoreleased NSString or nil.
            let token: Option<Retained<NSString>> = unsafe { msg_send![control, hostToken] };
            token.map(|token| token.to_string())
        });
        crate::host_token(reply)
    })
}

/// iOS holds no VPN configuration for the tunnel: say so in the group, where
/// Ratspeak's gate reads it, unless the tunnel published something since.
pub(crate) fn publish_not_added() {
    let Some(control) = control() else {
        return;
    };
    // SAFETY: takes nothing, returns a double: Unix seconds, or 0.
    let since: f64 = unsafe { msg_send![control, notAddedSince] };
    let Some(confirmed) = (since > 0.0)
        .then(|| Duration::try_from_secs_f64(since).ok())
        .flatten()
        .map(|since| UNIX_EPOCH + since)
    else {
        return;
    };
    let Some(paths) = crate::ios_group::paths() else {
        return;
    };
    match paths.publish_not_added(confirmed) {
        Ok(true) => tracing::info!("published that the VPN is not added"),
        Ok(false) => {}
        Err(_) => tracing::warn!(
            reason = "not_published",
            "could not publish that the VPN is not added"
        ),
    }
}

/// Takes over the app's notification delegate, keeping the one in place for
/// everything else, so a tapped or answered alert reaches Ratspeak. Call it
/// on the main thread before launching finishes, so a tap that launched the
/// app arrives too.
pub fn install_alert_handoff() {
    if let Some(handoff) = handoff() {
        // SAFETY: takes nothing, returns nothing.
        let () = unsafe { msg_send![handoff, install] };
    }
}

/// Ask for permission to show the alerts the tunnel posts; iOS asks the
/// person only the first time. False without the Swift side.
pub fn request_alert_permission() -> bool {
    // SAFETY: takes nothing, returns BOOL.
    handoff().is_some_and(|handoff| unsafe { msg_send![handoff, requestPermission] })
}

/// What iOS decided about the alerts the tunnel posts, in `RatspeakAlertHandoff`'s
/// codes: 0 not asked yet, 1 denied, 2 allowed, -1 unknown. Blocks for at most
/// about 2 s; call it off the main thread.
pub fn alert_permission_status() -> isize {
    // SAFETY: takes nothing, returns NSInteger.
    handoff().map_or(-1, |handoff| unsafe {
        msg_send![handoff, permissionStatus]
    })
}

/// Asks as [`request_alert_permission`] does and returns iOS's answer, in
/// [`alert_permission_status`]'s codes, once the person gives it. Blocks while
/// the system asks; call it off the main thread.
pub fn request_alert_permission_and_wait() -> isize {
    // SAFETY: takes nothing, returns NSInteger.
    handoff().map_or(-1, |handoff| unsafe {
        msg_send![handoff, requestPermissionAndWait]
    })
}

/// Opens Ratspeak where it was, once this app is active.
pub fn open_messenger() -> bool {
    open_link(crate::ios_group::MESSENGER_URL)
}

/// Opens `link` (Safari for http and https), once this app is active.
pub fn open_link(link: &str) -> bool {
    let Some(handoff) = handoff() else {
        return false;
    };
    autoreleasepool(|_| {
        let url = NSString::from_str(link);
        // SAFETY: `openLink:` takes an NSString and returns BOOL.
        unsafe { msg_send![handoff, openLink: &*url] }
    })
}

/// Saves the file at `path` through the system's exporter (Save to Files):
/// `Some(true)` once saved, `Some(false)` when the person cancels, `None` when
/// no exporter could be shown. Blocks until then; call it off the main thread.
pub fn export_file(path: &Path) -> Option<bool> {
    let export = AnyClass::get(c"RatspeakFileExport")?;
    let path = path.to_str()?;
    let code: isize = autoreleasepool(|_| {
        let path = NSString::from_str(path);
        // SAFETY: `exportWithPath:` takes an NSString and returns NSInteger.
        unsafe { msg_send![export, exportWithPath: &*path] }
    });
    match code {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Plays the page's haptic `kind` through `RatspeakHaptics`; on the main thread.
pub fn haptic(kind: &str) {
    let Some(haptics) = AnyClass::get(c"RatspeakHaptics") else {
        return;
    };
    autoreleasepool(|_| {
        let kind = NSString::from_str(kind);
        // SAFETY: `play:` takes an NSString and returns nothing.
        let () = unsafe { msg_send![haptics, play: &*kind] };
    });
}

/// The page draws under the bars itself (`viewport-fit=cover`, the
/// `env(safe-area-inset-*)` insets), so its scroll view adds none of its own.
///
/// # Safety
/// `webview` is the window's live `WKWebView`, on the main thread.
pub unsafe fn draw_edge_to_edge(webview: *mut std::ffi::c_void) {
    // UIScrollViewContentInsetAdjustmentNever.
    const NEVER: isize = 2;
    let Some(webview) = (unsafe { webview.cast::<objc2::runtime::AnyObject>().as_ref() }) else {
        return;
    };
    // SAFETY: a WKWebView answers `scrollView` with its UIScrollView.
    let scroll: Option<Retained<objc2::runtime::AnyObject>> =
        unsafe { msg_send![webview, scrollView] };
    if let Some(scroll) = scroll {
        // SAFETY: takes a UIScrollViewContentInsetAdjustmentBehavior, returns nothing.
        let () = unsafe { msg_send![&*scroll, setContentInsetAdjustmentBehavior: NEVER] };
    }
}

/// The profile the tunnel's host serves, in the App Group container.
pub fn data_root() -> Option<PathBuf> {
    // SAFETY: `dataRootPath` takes nothing and returns an autoreleased NSString or nil.
    path(|control| unsafe { msg_send![control, dataRootPath] })
}

/// The App Group's socket; the data root's own only when the Swift side is missing.
pub(crate) fn endpoint(data_root: &Path) -> Endpoint {
    // SAFETY: `socketPath` takes nothing and returns an autoreleased NSString or nil.
    match path(|control| unsafe { msg_send![control, socketPath] }) {
        Some(socket) => Endpoint::Socket(socket),
        None => {
            tracing::error!("no tunnel control; the host cannot be reached");
            Endpoint::for_data_root(data_root)
        }
    }
}

fn path(call: impl FnOnce(&AnyClass) -> Option<Retained<NSString>>) -> Option<PathBuf> {
    let control = control()?;
    autoreleasepool(|_| call(control).map(|path| PathBuf::from(path.to_string())))
        .filter(|path| path.is_absolute())
}

/// Why no host serves, as the tunnel reports it; `None` while one may still.
pub fn blocked() -> Option<Blocked> {
    let control = control()?;
    let (state, reason) = autoreleasepool(|_| {
        // SAFETY: both take nothing; `hostFailure` returns an autoreleased NSString or nil.
        let state: isize = unsafe { msg_send![control, hostState] };
        let reason: Option<Retained<NSString>> = unsafe { msg_send![control, hostFailure] };
        (state, reason.map(|reason| reason.to_string()))
    });
    match state {
        STOPPED if reason.as_deref() == Some("not_added") => Some(Blocked::NotAdded),
        STOPPED if reason.as_deref() == Some(ios_group::SUPERSEDED) => Some(Blocked::Superseded),
        STOPPED => Some(Blocked::Stopped),
        FAILED => Some(match reason.as_deref() {
            Some("profile_busy") => Blocked::ProfileInUse,
            other => match crate::ios_group::failed(other) {
                Blocked::Failed => Blocked::Storage,
                named => named,
            },
        }),
        _ => None,
    }
}

/// A user's Start: the tunnel comes up; the first time, iOS asks to add the VPN.
pub fn start() -> bool {
    // SAFETY: takes nothing, returns BOOL.
    control().is_some_and(|control| unsafe { msg_send![control, start] })
}

/// The app opened: a tunnel that is set up and down comes back up, unless
/// the person turned it off. Never adds the VPN.
pub fn resume() -> bool {
    // SAFETY: takes nothing, returns BOOL.
    control().is_some_and(|control| unsafe { msg_send![control, resume] })
}

pub fn restart() -> bool {
    // SAFETY: takes nothing, returns BOOL.
    control().is_some_and(|control| unsafe { msg_send![control, restart] })
}

/// A user's Stop: the tunnel goes down and stays down, across a reboot too,
/// until a Start.
pub fn stop() -> bool {
    // SAFETY: takes nothing, returns BOOL.
    control().is_some_and(|control| unsafe { msg_send![control, stop] })
}
