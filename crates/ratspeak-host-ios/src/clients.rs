//! The tunnel's side of the apps its host serves: the run's token, which only
//! Ratspeak Core's app can ask the tunnel for, the alerts the host posts for
//! an app that cannot post its own (handed to the tunnel's Swift through C
//! callbacks), and what the app's Decline asks of the host.
#![cfg_attr(not(target_os = "ios"), allow(dead_code))]

use std::ffi::{CString, c_char};
use std::sync::RwLock;
use std::time::Duration;

use ratspeak_host::server::Server;
use ratspeak_host::{AlertSink, ClientAlert};
use tokio::runtime::Handle;

use crate::policy::write_c_string;

/// How long an action waits for the host.
const ACTION_WAIT: Duration = Duration::from_secs(5);

/// Gets one NUL-terminated JSON string, valid only during the call.
pub type AlertCallback = unsafe extern "C" fn(*const c_char);

#[derive(Clone, Copy)]
struct Handlers {
    post: AlertCallback,
    withdraw: AlertCallback,
}

static HANDLERS: RwLock<Option<Handlers>> = RwLock::new(None);

/// Where the host's alerts go: `post` gets a [`ClientAlert`] as JSON and
/// `withdraw` an array of ids. Both run under the host's alert lock, so they
/// copy and return at once. A NULL for either clears both.
#[unsafe(no_mangle)]
pub extern "C" fn ratspeak_host_ios_set_alert_handlers(
    post: Option<AlertCallback>,
    withdraw: Option<AlertCallback>,
) {
    let handlers = post
        .zip(withdraw)
        .map(|(post, withdraw)| Handlers { post, withdraw });
    if let Ok(mut slot) = HANDLERS.write() {
        *slot = handlers;
    }
}

/// The tunnel's [`AlertSink`]: the handlers set when an alert comes.
pub(crate) struct TunnelAlerts;

impl AlertSink for TunnelAlerts {
    fn post(&self, alert: &ClientAlert) {
        deliver(|handlers| handlers.post, &post_json(alert));
    }

    fn withdraw(&self, ids: &[String]) {
        if !ids.is_empty() {
            deliver(|handlers| handlers.withdraw, &withdraw_json(ids));
        }
    }
}

fn deliver(pick: fn(&Handlers) -> AlertCallback, json: &str) {
    let Some(handlers) = HANDLERS.read().ok().and_then(|slot| *slot) else {
        return;
    };
    let Ok(text) = CString::new(json) else {
        return;
    };
    // SAFETY: the callback reads the string only during the call.
    unsafe { pick(&handlers)(text.as_ptr()) };
}

/// `{id, app, kind, text, hint?, tap, answer?, decline, sound?}`.
pub(crate) fn post_json(alert: &ClientAlert) -> String {
    serde_json::to_string(alert).unwrap_or_default()
}

pub(crate) fn withdraw_json(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_default()
}

/// `ratspeak_host_ios_alert_action`'s answer: 1 the call was declined, 0
/// nothing to do (it no longer rings, or the host does not act on that
/// action), -1 the host did not answer. Blocks; never on a runtime thread.
pub(crate) fn alert_action(server: &Server, runtime: &Handle, alert_id: &str, action: &str) -> i32 {
    // A tap or a swipe that took a counted message alert away starts its count over.
    if action == "seen" {
        return match runtime.block_on(async {
            tokio::time::timeout(
                ACTION_WAIT,
                server.client_alert_action(alert_id, false, true),
            )
            .await
        }) {
            Ok(Ok(_)) => 0,
            Ok(Err(_)) | Err(_) => -1,
        };
    }
    if action != "decline" {
        return 0;
    }
    let outcome = runtime.block_on(async {
        tokio::time::timeout(
            ACTION_WAIT,
            server.client_alert_action(alert_id, true, false),
        )
        .await
    });
    match outcome {
        Ok(Ok(outcome)) => i32::from(outcome.declined),
        Ok(Err(_)) | Err(_) => -1,
    }
}

/// The run's token as 64 hex digits and a NUL; 0 when the host asks for none
/// or it does not fit.
pub(crate) fn write_token(server: &Server, out: &mut [u8]) -> usize {
    server
        .app_token()
        .map_or(0, |token| write_c_string(token.expose(), out))
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;
    use std::sync::{Arc, Mutex};

    use ratspeak_api::Secret;
    use ratspeak_api::attention::Attention;
    use ratspeak_api::events;
    use ratspeak_api::system::{CallAlert, MessageAlert, MissedCallAlert, RegisterClientAlerts};
    use ratspeak_api::voice::{CallEvent, CallOutcome, CallUpdate};
    use ratspeak_host::host::Host;
    use ratspeak_host::{ClientTrust, HostLimits, HostOptions};
    use ratspeak_ipc::Endpoint;
    use ratspeak_ipc_client::{ClientKind, HostClient, HostLink, HostState, codes};

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// What the handlers received, in order: ("post" | "withdraw", json).
    static SHOWN: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
    /// The handlers are the process's: one test sets them at a time.
    static HANDLERS_IN_USE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    unsafe extern "C" fn posted(json: *const c_char) {
        // SAFETY: the sink passes a NUL-terminated string valid for the call.
        let json = unsafe { CStr::from_ptr(json) }
            .to_string_lossy()
            .into_owned();
        SHOWN.lock().unwrap().push(("post", json));
    }

    unsafe extern "C" fn withdrawn(json: *const c_char) {
        // SAFETY: as above.
        let json = unsafe { CStr::from_ptr(json) }
            .to_string_lossy()
            .into_owned();
        SHOWN.lock().unwrap().push(("withdraw", json));
    }

    fn take_shown() -> Vec<(&'static str, serde_json::Value)> {
        std::mem::take(&mut *SHOWN.lock().unwrap())
            .into_iter()
            .map(|(what, json)| (what, serde_json::from_str(&json).unwrap()))
            .collect()
    }

    async fn shown() -> Vec<(&'static str, serde_json::Value)> {
        tokio::time::timeout(WAIT, async {
            loop {
                let shown = take_shown();
                if !shown.is_empty() {
                    return shown;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the handlers heard nothing")
    }

    async fn start(root: &std::path::Path) -> Host {
        Host::start_with_options(
            root.to_path_buf(),
            "test",
            HostLimits::desktop(),
            HostOptions {
                trust: ClientTrust::AppToken,
                alert_sink: Some(Arc::new(TunnelAlerts)),
                ..HostOptions::at(Endpoint::for_data_root(root))
            },
        )
        .await
        .unwrap()
    }

    fn registration(answer: bool) -> RegisterClientAlerts {
        RegisterClientAlerts {
            app_name: Some("Ratspeak".into()),
            channel: None,
            game: None,
            message: Some(MessageAlert {
                text: "New message received.".into(),
                tap: "ratspeak://open?kind=message&source={source}&thread={thread}".into(),
                plural: Some("{count} new messages received.".into()),
                tap_many: Some("ratspeak://open?kind=messages".into()),
                title: None,
                preview: None,
            }),
            call: Some(CallAlert {
                text: "Incoming call from {name}".into(),
                // Hide callers registers neither Answer nor a hint.
                hint: answer.then(|| "Tap to answer or decline".into()),
                tap: if answer {
                    "ratspeak://open?kind=call&call={call}&name={name}"
                } else {
                    "ratspeak://open?kind=call&call={call}"
                }
                .into(),
                answer: answer.then(|| "ratspeak://answer?call={call}&name={name}".into()),
                decline: true,
                sound: Some("ring.caf".into()),
                // Hide callers names no one in the missed call either.
                missed: Some(MissedCallAlert {
                    text: "Missed call".into(),
                    tap: "ratspeak://open?kind=missed&call={call}".into(),
                    title: answer.then(|| "{name}".into()),
                    call_back: Some("ratspeak://call?to={source}".into()),
                    message: Some("ratspeak://open?kind=message&source={source}&thread=".into()),
                }),
            }),
        }
    }

    /// As the runtime ends a call: its outcome noted, then its last event.
    fn call_ends(host: &Host, link_id: &str, outcome: CallOutcome) {
        host.state.note_call_outcome(link_id.to_owned(), outcome);
        host.state
            .emit::<events::VoiceCallUpdate>(&CallUpdate::Event(CallEvent::Terminated {
                link_id: link_id.to_owned(),
                reason: None,
            }));
    }

    fn ringing(link_id: &str) -> Attention {
        Attention::Call {
            link_id: link_id.into(),
            from: "ff".repeat(16),
            name: "Alice".into(),
        }
    }

    /// The action as the tunnel's queue runs it: off the host's runtime.
    async fn act(host: &Host, alert_id: &str, action: &str) -> i32 {
        let server = Arc::clone(&host.server);
        let runtime = Handle::current();
        let (alert_id, action) = (alert_id.to_owned(), action.to_owned());
        tokio::task::spawn_blocking(move || alert_action(&server, &runtime, &alert_id, &action))
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_call_reaches_the_tunnels_handlers_named_its_decline_round_trips_and_a_missed_one_swaps()
     {
        let _handlers = HANDLERS_IN_USE.lock().await;
        let root = tempfile::tempdir().unwrap();
        ratspeak_host_ios_set_alert_handlers(Some(posted), Some(withdrawn));
        take_shown();
        let host = start(root.path()).await;
        let (messenger, _events) =
            HostClient::connect(host.endpoint(), ClientKind::Messenger, "test")
                .await
                .unwrap();
        assert!(messenger.invoke(&registration(true)).await.unwrap().ok);

        // A call posts with the caller's name, its links filled, its sound and Decline.
        let link = "77".repeat(16);
        host.state.emit::<events::Attention>(&ringing(&link));
        let [("post", alert)] = &shown().await[..] else {
            panic!("one post expected");
        };
        let id = format!("messenger.call.{link}");
        assert_eq!(
            *alert,
            serde_json::json!({
                "id": id,
                "app": "messenger",
                "app_name": "Ratspeak",
                "kind": "call",
                "text": "Incoming call from Alice",
                "hint": "Tap to answer or decline",
                "tap": format!("ratspeak://open?kind=call&call={link}&name=Alice"),
                "answer": format!("ratspeak://answer?call={link}&name=Alice"),
                "decline": true,
                "sound": "ring.caf",
            })
        );

        // Only Decline asks the host for anything; it rejects the ringing call once.
        for action in ["answer", "tap", "dismiss", ""] {
            assert_eq!(act(&host, &id, action).await, 0, "{action}");
        }
        assert_eq!(act(&host, &id, "decline").await, 1);
        assert!(
            host.state
                .voice_hangup_requested
                .load(std::sync::atomic::Ordering::SeqCst),
            "decline did not reject the call"
        );
        assert_eq!(shown().await, [("withdraw", serde_json::json!([id]))]);
        assert_eq!(act(&host, &id, "decline").await, 0, "it no longer rings");
        // Declined, it ends with nothing more shown.
        call_ends(&host, &link, CallOutcome::Declined);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(take_shown(), []);

        // Rung out: the ringing alert goes and the missed call takes its place, naming the caller,
        // with Call back and Message.
        let second = "88".repeat(16);
        host.state.emit::<events::Attention>(&ringing(&second));
        shown().await;
        host.state.emit::<events::Attention>(&ringing(&second));
        call_ends(&host, &second, CallOutcome::Missed);
        assert_eq!(
            shown().await,
            [
                (
                    "withdraw",
                    serde_json::json!([format!("messenger.call.{second}")])
                ),
                (
                    "post",
                    serde_json::json!({
                        "id": format!("messenger.missed.{second}"),
                        "app": "messenger",
                        "app_name": "Ratspeak",
                        "title": "Alice",
                        "kind": "missed",
                        "text": "Missed call",
                        "tap": format!("ratspeak://open?kind=missed&call={second}"),
                        "decline": false,
                        "call_back": format!("ratspeak://call?to={}", "ff".repeat(16)),
                        "message": format!(
                            "ratspeak://open?kind=message&source={}&thread=",
                            "ff".repeat(16)
                        ),
                    })
                ),
            ],
            "rung once, then missed"
        );
        assert_eq!(
            act(&host, &format!("messenger.missed.{second}"), "decline").await,
            0
        );

        // Hide callers registers no Answer, and a message carries neither answer nor sound.
        assert!(messenger.invoke(&registration(false)).await.unwrap().ok);
        host.state
            .emit::<events::Attention>(&ringing(&"99".repeat(16)));
        let [("post", alert)] = &shown().await[..] else {
            panic!("one post expected");
        };
        assert!(alert.get("answer").is_none(), "{alert}");
        assert!(alert.get("hint").is_none(), "{alert}");
        assert_eq!(alert["decline"], true);
        host.state.emit::<events::Attention>(&Attention::Message {
            source: "aa".repeat(16),
            name: "Alice".into(),
            text: "meet at noon".into(),
            attachment: false,
            renderer: None,
            conversation: None,
            thread: String::new(),
            muted: false,
        });
        let [("post", alert)] = &shown().await[..] else {
            panic!("one post expected");
        };
        assert_eq!(alert["kind"], "message");
        assert_eq!(alert["id"], "messenger.messages");
        assert_eq!(alert["app_name"], "Ratspeak");
        assert_eq!(alert["text"], "New message received.");
        assert!(alert.get("answer").is_none() && alert.get("sound").is_none());
        assert!(!alert.to_string().contains("Alice"));
        // Counted in place under one id; a tap or swipe ("seen") withdraws it and starts over.
        host.state.emit::<events::Attention>(&Attention::Message {
            source: "aa".repeat(16),
            name: "Alice".into(),
            text: "and bring cake".into(),
            attachment: false,
            renderer: None,
            conversation: None,
            thread: String::new(),
            muted: false,
        });
        let [("post", alert)] = &shown().await[..] else {
            panic!("one post expected");
        };
        assert_eq!(
            (alert["id"].as_str(), alert["text"].as_str()),
            (Some("messenger.messages"), Some("2 new messages received."))
        );
        assert_eq!(act(&host, "messenger.messages", "seen").await, 0);
        assert_eq!(
            shown().await,
            [("withdraw", serde_json::json!(["messenger.messages"]))]
        );

        // Cleared handlers hear nothing more.
        ratspeak_host_ios_set_alert_handlers(Some(posted), None);
        host.state
            .emit::<events::Attention>(&ringing(&"aa".repeat(16)));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(take_shown(), []);
        drop(messenger);
        host.stop().await;
    }

    #[test]
    fn withdrawals_are_a_json_array_of_ids() {
        assert_eq!(
            withdraw_json(&["messenger.message.aa".into(), "messenger.call.bb".into()]),
            r#"["messenger.message.aa","messenger.call.bb"]"#
        );
    }

    /// Ratspeak Core's link reads the token before every connect, so a
    /// relaunched tunnel's new token is met without the app restarting.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_token_admits_ratspeak_core_and_follows_a_new_run() {
        let root = tempfile::tempdir().unwrap();
        let token_of = |host: &Host| {
            let mut out = [0xAA_u8; 65];
            let len = write_token(&host.server, &mut out);
            assert_eq!(len, 64);
            assert_eq!(out[64], 0);
            let token = std::str::from_utf8(&out[..len]).unwrap().to_owned();
            assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert_eq!(
                write_token(&host.server, &mut [0_u8; 64]),
                0,
                "no room for the NUL"
            );
            token
        };
        let host = start(root.path()).await;
        let first = token_of(&host);

        // No token, or a wrong one, is refused; the messenger needs none.
        let refused = HostClient::connect(host.endpoint(), ClientKind::NetworkApp, "test")
            .await
            .err()
            .expect("refused without a token");
        assert!(
            format!("{refused:?}").contains(codes::FORBIDDEN),
            "{refused:?}"
        );
        assert!(
            HostClient::connect(host.endpoint(), ClientKind::Messenger, "test")
                .await
                .is_ok()
        );

        let slot = Arc::new(Mutex::new(Some(first.clone())));
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let provider: ratspeak_ipc_client::TokenProvider = {
            let (slot, reads) = (Arc::clone(&slot), Arc::clone(&reads));
            Arc::new(move || {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                slot.lock().unwrap().clone().map(Secret::new)
            })
        };
        let (link, _events) = HostLink::start_with_token(
            host.endpoint().clone(),
            ClientKind::NetworkApp,
            "test",
            provider,
        );
        let attached = |link: &HostLink| {
            let mut state = link.subscribe_state();
            async move {
                tokio::time::timeout(WAIT, state.wait_for(HostState::is_attached))
                    .await
                    .is_ok()
            }
        };
        assert!(attached(&link).await, "the token admits the network app");

        // A new run makes a new token; the link reconnects with it.
        host.stop().await;
        let host = start(root.path()).await;
        let second = token_of(&host);
        assert_ne!(first, second);
        *slot.lock().unwrap() = Some(second);
        link.reconnect_now();
        assert!(
            attached(&link).await,
            "the link presents the new run's token"
        );
        assert!(reads.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        drop(link);
        host.stop().await;
    }
}
