//! When a phone window counts as hidden. Only the background hides it: iOS
//! freezes a background process within seconds, so its link lets the host
//! connection go at once (and the host its audio device with it). A window
//! that is merely covered (a permission or VPN prompt, Control Center,
//! Notification Center, a call banner, the app switcher) still runs and is
//! still seen: its link, calls, recordings and playback carry on, and an
//! alert shows as the app's own toast. Android's activity follows the same
//! rule from its start to its stop (`android_window`).

use ratspeak_ipc_client::HostLink;

/// What the platform says happened to the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// Covered, still in the foreground (iOS `willResignActive`).
    Inactive,
    /// Off the screen (iOS `didEnterBackground`).
    Background,
    /// On the screen again, or for the first time (iOS `willEnterForeground`, `didBecomeActive`).
    Foreground,
}

/// Whether the window is seen once `lifecycle` happens; `None` leaves it as it was.
pub fn seen(lifecycle: Lifecycle) -> Option<bool> {
    match lifecycle {
        Lifecycle::Inactive => None,
        Lifecycle::Background => Some(false),
        Lifecycle::Foreground => Some(true),
    }
}

/// A phone window's link follows whether it is seen: hidden lets the
/// connection go after the link's pause grace, and seen takes it back from the
/// link's cursor.
pub fn show(link: &HostLink, seen: bool) {
    tracing::info!(seen, holds = link.holds(), "window visibility");
    link.set_visibility(seen);
    if seen {
        link.resume();
    } else {
        link.pause();
    }
}

/// iOS: the app's own transitions, from UIKit's application notifications,
/// which tao does not report (its `Suspended` is any resign-active).
#[cfg(target_os = "ios")]
pub(crate) fn observe(app: &tauri::AppHandle) {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    let Some(center_class) = AnyClass::get(c"NSNotificationCenter") else {
        tracing::warn!(
            reason = "notification_center_unavailable",
            "no app lifecycle"
        );
        return;
    };
    autoreleasepool(|_| {
        // SAFETY: `defaultCenter` takes nothing and returns the process's center.
        let center: *mut AnyObject = unsafe { msg_send![center_class, defaultCenter] };
        if center.is_null() {
            return;
        }
        for (name, lifecycle) in [
            (
                "UIApplicationDidEnterBackgroundNotification",
                Lifecycle::Background,
            ),
            (
                "UIApplicationWillEnterForegroundNotification",
                Lifecycle::Foreground,
            ),
            (
                "UIApplicationDidBecomeActiveNotification",
                Lifecycle::Foreground,
            ),
        ] {
            let app = app.clone();
            // UIKit posts these on the main thread, where the block runs.
            let block = RcBlock::new(move |_notification: *mut AnyObject| {
                if let Some(seen) = seen(lifecycle) {
                    crate::set_visible(&app, seen);
                }
            });
            let name = NSString::from_str(name);
            // SAFETY: `addObserverForName:object:queue:usingBlock:` takes an
            // NSString, a nil object and queue, and copies the block, which the
            // center keeps until the observer is removed (never).
            let observer: *mut AnyObject = unsafe {
                msg_send![
                    center,
                    addObserverForName: &*name,
                    object: std::ptr::null_mut::<AnyObject>(),
                    queue: std::ptr::null_mut::<AnyObject>(),
                    usingBlock: &*block
                ]
            };
            if observer.is_null() {
                tracing::warn!(reason = "observer_failed", "no app lifecycle");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratspeak_ipc::transport::{FrameReader, Listener, write_frame};
    use ratspeak_ipc::{ClientMessage, Frame, HostMessage, IdentityState, MAX_FRAME_LEN, PROTOCOL};
    use ratspeak_ipc_client::{ClientKind, Endpoint, HostLink, HostState, LinkEvent};
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::{Lifecycle, seen, show};

    #[derive(Debug, PartialEq)]
    enum Seen {
        Connected,
        Audio(String),
        Closed,
    }

    /// A host that answers every call and reports connections and audio calls.
    async fn fake_host(endpoint: &Endpoint) -> mpsc::UnboundedReceiver<Seen> {
        let mut listener = Listener::bind(endpoint).await.expect("bind");
        let (seen, report) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(connection) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut frames = FrameReader::new(connection.reader, MAX_FRAME_LEN);
                    let mut writer = connection.writer;
                    let frame = |message: HostMessage| Frame::message(&message).expect("frame");
                    let Ok(Some(_hello)) = frames.next().await else {
                        return;
                    };
                    let welcome = frame(HostMessage::Welcome {
                        protocol: PROTOCOL,
                        api: Some(ratspeak_ipc_client::API_VERSION),
                        host_version: "0.1.0".into(),
                        epoch: "e".into(),
                        igen: 1,
                        rgen: 1,
                        identity: IdentityState {
                            locked: false,
                            active: None,
                        },
                    });
                    write_frame(&mut writer, &welcome, MAX_FRAME_LEN)
                        .await
                        .expect("welcome");
                    let _ = seen.send(Seen::Connected);
                    while let Ok(Some(message)) = frames.next().await {
                        if let Ok(ClientMessage::Call { id, name, .. }) = message.parse() {
                            if name.starts_with("audio_") {
                                let _ = seen.send(Seen::Audio(name));
                            }
                            let reply = frame(HostMessage::ok(
                                id,
                                json!({"identity": {"locked": false}, "stage": "ready"}),
                            ));
                            let _ = write_frame(&mut writer, &reply, MAX_FRAME_LEN).await;
                        }
                    }
                    let _ = seen.send(Seen::Closed);
                });
            }
        });
        report
    }

    async fn next(seen: &mut mpsc::UnboundedReceiver<Seen>) -> Seen {
        tokio::time::timeout(Duration::from_secs(20), seen.recv())
            .await
            .expect("the host saw something")
            .expect("host running")
    }

    /// With no grace, a pause would close the connection well within this.
    async fn quiet(seen: &mut mpsc::UnboundedReceiver<Seen>) {
        if let Ok(Some(what)) = tokio::time::timeout(Duration::from_millis(500), seen.recv()).await
        {
            panic!("the host saw {what:?}");
        }
    }

    struct Window {
        _root: tempfile::TempDir,
        _events: mpsc::Receiver<LinkEvent>,
    }

    /// An iOS window's link (no pause grace) that is the host's audio device, on screen.
    async fn phone_window() -> (Window, HostLink, mpsc::UnboundedReceiver<Seen>) {
        let root = tempfile::tempdir().expect("tempdir");
        let endpoint = Endpoint::for_data_root(root.path());
        let mut seen_by_host = fake_host(&endpoint).await;
        let (link, events) = HostLink::start(endpoint, ClientKind::Messenger, "test");
        link.set_pause_grace(Duration::ZERO);
        link.set_audio_device(true);
        transition(&link, Lifecycle::Foreground);
        assert_eq!(next(&mut seen_by_host).await, Seen::Connected);
        assert_eq!(
            next(&mut seen_by_host).await,
            Seen::Audio("audio_attach".into())
        );
        let mut state = link.subscribe_state();
        while !matches!(*state.borrow_and_update(), HostState::Ready { .. }) {
            state.changed().await.expect("link alive");
        }
        let window = Window {
            _root: root,
            _events: events,
        };
        (window, link, seen_by_host)
    }

    /// What the iOS observer does with a transition.
    fn transition(link: &HostLink, lifecycle: Lifecycle) {
        if let Some(seen) = seen(lifecycle) {
            show(link, seen);
        }
    }

    #[test]
    fn only_the_background_hides_a_window() {
        assert_eq!(seen(Lifecycle::Inactive), None);
        assert_eq!(seen(Lifecycle::Background), Some(false));
        assert_eq!(seen(Lifecycle::Foreground), Some(true));
    }

    #[tokio::test]
    async fn a_prompt_keeps_the_link_and_the_audio_device() {
        let (_window, link, mut host) = phone_window().await;
        // A microphone or VPN prompt, Control Center or a call banner, then its dismissal.
        transition(&link, Lifecycle::Inactive);
        assert!(link.is_visible(), "a covered window is still seen");
        assert!(!link.is_paused());
        quiet(&mut host).await;
        assert!(
            link.call("host_info", json!(null)).await.is_ok(),
            "a call made under the prompt reaches the host"
        );
        transition(&link, Lifecycle::Foreground);
        quiet(&mut host).await;
        assert!(link.is_visible());
    }

    #[tokio::test]
    async fn the_background_lets_the_link_go_and_the_foreground_takes_it_back() {
        let (_window, link, mut host) = phone_window().await;
        transition(&link, Lifecycle::Inactive);
        transition(&link, Lifecycle::Background);
        assert!(!link.is_visible());
        assert!(link.is_paused());
        assert_eq!(next(&mut host).await, Seen::Closed, "no grace");
        quiet(&mut host).await;

        transition(&link, Lifecycle::Foreground);
        assert!(link.is_visible());
        assert_eq!(next(&mut host).await, Seen::Connected);
        assert_eq!(
            next(&mut host).await,
            Seen::Audio("audio_attach".into()),
            "the device attaches again"
        );
    }

    #[tokio::test]
    async fn a_held_calls_controls_reach_the_host_after_a_trip_to_the_background() {
        let (_window, link, mut host) = phone_window().await;
        let call = link.hold();
        transition(&link, Lifecycle::Inactive);
        transition(&link, Lifecycle::Background);
        assert!(
            link.call("voice_set_microphone_muted", json!(null))
                .await
                .is_ok(),
            "in the background"
        );
        transition(&link, Lifecycle::Foreground);
        assert!(
            link.call("voice_hangup", json!(null)).await.is_ok(),
            "End after the return"
        );
        quiet(&mut host).await;
        assert_eq!(link.holds(), 1, "only the call holds the link now");
        drop(call);
    }

    #[tokio::test]
    async fn a_held_call_outlasts_a_prompt_and_the_background() {
        let (_window, link, mut host) = phone_window().await;
        let call = link.hold();
        transition(&link, Lifecycle::Inactive);
        transition(&link, Lifecycle::Background);
        quiet(&mut host).await;
        drop(call);
        assert_eq!(next(&mut host).await, Seen::Closed);
    }
}
