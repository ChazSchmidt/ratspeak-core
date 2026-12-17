//! Alerts Ratspeak Core posts for the messenger, over the host's real
//! socket with a capturing sink in place of the tunnel's notification center.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ratspeak_api::attention::Attention;
use ratspeak_api::events;
use ratspeak_api::system::{
    CallAlert, ClientAlertAction, ClientAlerts, CountedAlert, GetClientAlerts, MessageAlert,
    MissedCallAlert, RegisterClientAlerts, UnregisterClientAlerts,
};
use ratspeak_api::voice::{CallEvent, CallOutcome, CallUpdate};
use ratspeak_host::client_alerts::AlertKind;
use ratspeak_host::host::Host;
use ratspeak_host::{AlertSink, ClientAlert, HostLimits, HostOptions};
use ratspeak_ipc::Endpoint;
use ratspeak_ipc_client::{ClientKind, HostClient, Incoming, codes, event_payload};
use serde_json::json;
use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // A test's record.
enum Shown {
    Posted(ClientAlert),
    Withdrawn(Vec<String>),
}

#[derive(Default)]
struct Capture(Mutex<Vec<Shown>>);

impl Capture {
    fn take(&self) -> Vec<Shown> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl AlertSink for Capture {
    fn post(&self, alert: &ClientAlert) {
        self.0.lock().unwrap().push(Shown::Posted(alert.clone()));
    }

    fn withdraw(&self, ids: &[String]) {
        self.0.lock().unwrap().push(Shown::Withdrawn(ids.to_vec()));
    }
}

async fn start(root: &std::path::Path, sink: &Arc<Capture>) -> Host {
    let sink: Arc<dyn AlertSink> = sink.clone();
    Host::start_with_options(
        root.to_path_buf(),
        "test",
        HostLimits::desktop(),
        HostOptions {
            alert_sink: Some(sink),
            ..HostOptions::at(Endpoint::for_data_root(root))
        },
    )
    .await
    .unwrap()
}

async fn client(host: &Host, kind: ClientKind) -> (HostClient, Receiver<Incoming>) {
    HostClient::connect(host.endpoint(), kind, "test")
        .await
        .unwrap()
}

fn registration() -> RegisterClientAlerts {
    RegisterClientAlerts {
        app_name: Some("Ratspeak".into()),
        message: Some(MessageAlert {
            text: "New message!".into(),
            tap: "ratspeak://open?kind=message&source={source}&thread={thread}".into(),
            plural: None,
            tap_many: None,
            title: None,
            preview: None,
        }),
        call: Some(CallAlert {
            text: "Incoming call from {name}".into(),
            hint: Some("Tap to answer or decline".into()),
            tap: "ratspeak://open?kind=call&call={call}".into(),
            answer: Some("ratspeak://answer?call={call}".into()),
            decline: true,
            sound: None,
            missed: Some(MissedCallAlert {
                text: "Missed call!".into(),
                tap: "ratspeak://open?kind=missed&call={call}".into(),
                title: None,
                call_back: None,
                message: None,
            }),
        }),
        channel: None,
        game: None,
    }
}

/// The call on `link_id` ends as the runtime ends it: its outcome noted, then its last event.
fn call_ends(host: &Host, link_id: &str, outcome: Option<CallOutcome>) {
    if let Some(outcome) = outcome {
        host.state.note_call_outcome(link_id.to_owned(), outcome);
    }
    host.state
        .emit::<events::VoiceCallUpdate>(&CallUpdate::Event(CallEvent::Terminated {
            link_id: link_id.to_owned(),
            reason: None,
        }));
}

fn message_from(source: &str) -> Attention {
    Attention::Message {
        source: source.into(),
        name: "Alice".into(),
        text: "meet at noon".into(),
        attachment: false,
        renderer: None,
        conversation: None,
        thread: String::new(),
        muted: false,
    }
}

fn ringing(link_id: &str) -> Attention {
    Attention::Call {
        link_id: link_id.into(),
        from: "ff".repeat(16),
        name: "Alice".into(),
    }
}

/// Waits until the sink holds something, then takes all of it.
async fn shown(sink: &Capture) -> Vec<Shown> {
    timeout(WAIT, async {
        loop {
            let shown = sink.take();
            if !shown.is_empty() {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("nothing was posted or withdrawn")
}

/// Nothing reaches the sink for a moment.
async fn nothing_shown(sink: &Capture) {
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sink.take(), []);
}

async fn next_alerts_change(events: &mut Receiver<Incoming>) -> ClientAlerts {
    timeout(WAIT, async {
        loop {
            match events.recv().await {
                Some(Incoming::Event(event)) => {
                    if let Some(changed) = event_payload::<events::ClientAlertsChanged>(&event) {
                        return changed.unwrap();
                    }
                }
                other => panic!("expected client_alerts_changed, got {other:?}"),
            }
        }
    })
    .await
    .expect("no client_alerts_changed")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_messengers_alerts_post_while_it_is_away_and_withdraw_when_they_are_moot() {
    let root = tempfile::tempdir().unwrap();
    let sink = Arc::new(Capture::default());
    let host = start(root.path(), &sink).await;
    let (network, mut network_events) = client(&host, ClientKind::NetworkApp).await;
    network.subscribe(None).await.unwrap();
    // In place once a reply on this connection is back.
    network
        .call("host_info", serde_json::json!({}))
        .await
        .unwrap();
    let (messenger, _messenger_events) = client(&host, ClientKind::Messenger).await;

    // A message alert names no one, so a placeholder there is refused.
    let mut naming = registration();
    naming.message.as_mut().unwrap().text = "New message from {name}".into();
    let refused = messenger.invoke(&naming).await.unwrap_err();
    assert_eq!(refused.code, codes::BAD_REQUEST);
    assert!(
        refused.message.contains("no placeholders"),
        "{}",
        refused.message
    );

    // The network posts its own alerts; only it reads what apps registered.
    let refused = network.invoke(&registration()).await.unwrap_err();
    assert_eq!(refused.code, codes::FORBIDDEN);
    assert!(messenger.invoke(&registration()).await.unwrap().ok);
    let changed = next_alerts_change(&mut network_events).await;
    assert_eq!(changed.apps.len(), 1);
    assert_eq!(changed.apps[0].app, "messenger");
    assert_eq!(changed.apps[0].app_name.as_deref(), Some("Ratspeak"));
    assert_eq!(network.invoke(&GetClientAlerts {}).await.unwrap(), changed);
    let refused = messenger.invoke(&GetClientAlerts {}).await.unwrap_err();
    assert_eq!(refused.code, codes::FORBIDDEN);

    // A message posts without the sender's name or words.
    let source = "aa".repeat(16);
    host.state.emit::<events::Attention>(&message_from(&source));
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("one alert expected");
    };
    let message_id = alert.id.clone();
    assert_eq!(alert.app_name.as_deref(), Some("Ratspeak"));
    assert_eq!(alert.text, "New message!");
    assert_eq!(
        alert.tap,
        format!("ratspeak://open?kind=message&source={source}&thread=")
    );
    let wire = serde_json::to_string(alert).unwrap();
    assert!(!wire.contains("Alice") && !wire.contains("noon"), "{wire}");

    // The messenger on screen withdraws it, and posts nothing while it stays.
    messenger.set_visibility(true).await.unwrap();
    assert_eq!(shown(&sink).await, [Shown::Withdrawn(vec![message_id])]);
    host.state.emit::<events::Attention>(&message_from(&source));
    nothing_shown(&sink).await;
    messenger.set_visibility(false).await.unwrap();
    nothing_shown(&sink).await;

    // A call posts with the caller's name; its ringing ending withdraws it.
    let first = "77".repeat(16);
    host.state.emit::<events::Attention>(&ringing(&first));
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("one call alert expected");
    };
    assert_eq!(alert.text, "Incoming call from Alice");
    assert_eq!(alert.hint.as_deref(), Some("Tap to answer or decline"));
    assert_eq!(
        alert.answer.as_deref(),
        Some(format!("ratspeak://answer?call={first}").as_str())
    );
    assert!(alert.decline);
    let first_id = alert.id.clone();
    host.state
        .emit::<events::VoiceCallUpdate>(&CallUpdate::Event(CallEvent::Terminated {
            link_id: first.clone(),
            reason: None,
        }));
    assert_eq!(
        shown(&sink).await,
        [Shown::Withdrawn(vec![first_id.clone()])]
    );
    let action = |alert_id: &str| ClientAlertAction {
        alert_id: alert_id.into(),
        decline: true,
        seen: None,
    };
    assert!(!network.invoke(&action(&first_id)).await.unwrap().declined);

    // Decline is Ratspeak Core's, and rejects only a call still ringing.
    let second = "88".repeat(16);
    host.state.emit::<events::Attention>(&ringing(&second));
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("one call alert expected");
    };
    let second_id = alert.id.clone();
    let (cli, _cli_events) = client(&host, ClientKind::Cli).await;
    for other in [&messenger, &cli] {
        let refused = other.invoke(&action(&second_id)).await.unwrap_err();
        assert_eq!(refused.code, codes::FORBIDDEN);
    }
    drop(cli);
    assert!(
        !host
            .state
            .voice_hangup_requested
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    let declined = network.invoke(&action(&second_id)).await.unwrap();
    assert!(declined.declined);
    assert!(
        host.state
            .voice_hangup_requested
            .load(std::sync::atomic::Ordering::SeqCst),
        "decline did not reject the call"
    );
    assert_eq!(
        shown(&sink).await,
        [Shown::Withdrawn(vec![second_id.clone()])]
    );
    assert!(!network.invoke(&action(&second_id)).await.unwrap().declined);
    // Declined, it ends with no missed alert.
    call_ends(&host, &second, Some(CallOutcome::Declined));
    nothing_shown(&sink).await;

    // A call rings once, whatever repeats it, and its alert stays until it stops.
    let third = "99".repeat(16);
    host.state.emit::<events::Attention>(&ringing(&third));
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("one call alert expected");
    };
    let third_id = alert.id.clone();
    host.state.emit::<events::Attention>(&ringing(&third));
    nothing_shown(&sink).await;

    // Rung out: "Missed call!" takes the ringing alert's place, as a message alert.
    call_ends(&host, &third, Some(CallOutcome::Missed));
    let [Shown::Withdrawn(ids), Shown::Posted(missed)] = &shown(&sink).await[..] else {
        panic!("the ringing alert goes, then the missed one posts");
    };
    assert_eq!(ids, &[third_id]);
    assert_eq!(missed.id, format!("messenger.missed.{third}"));
    assert_eq!(missed.kind, AlertKind::Missed);
    assert_eq!(missed.text, "Missed call!");
    assert_eq!(missed.hint, None);
    assert_eq!(
        missed.tap,
        format!("ratspeak://open?kind=missed&call={third}")
    );
    assert_eq!(
        (
            missed.answer.as_ref(),
            missed.decline,
            missed.sound.as_ref()
        ),
        (None, false, None)
    );
    let missed_id = missed.id.clone();
    assert!(!network.invoke(&action(&missed_id)).await.unwrap().declined);
    // It goes as a message alert does: Ratspeak on screen takes it down.
    messenger.set_visibility(true).await.unwrap();
    assert_eq!(shown(&sink).await, [Shown::Withdrawn(vec![missed_id])]);
    messenger.set_visibility(false).await.unwrap();
    nothing_shown(&sink).await;

    // Answered, then ended: no missed alert.
    let fourth = "aa".repeat(16);
    host.state.emit::<events::Attention>(&ringing(&fourth));
    shown(&sink).await;
    call_ends(&host, &fourth, Some(CallOutcome::Answered));
    assert_eq!(
        shown(&sink).await,
        [Shown::Withdrawn(vec![format!("messenger.call.{fourth}")])]
    );
    nothing_shown(&sink).await;

    // A switch or a lock takes everything down; so does notifications off,
    // which also holds new alerts back.
    host.state.emit::<events::Attention>(&message_from(&source));
    shown(&sink).await;
    host.state
        .emit::<events::IdentitySwitching>(&ratspeak_api::identity::IdentitySwitching {
            hash: "bb".repeat(16),
            generation: "1".into(),
        });
    assert!(matches!(&shown(&sink).await[..], [Shown::Withdrawn(_)]));
    host.state.emit::<events::Attention>(&message_from(&source));
    shown(&sink).await;
    messenger
        .call("set_desktop_notifications", json!({ "enabled": false }))
        .await
        .unwrap();
    assert!(matches!(&shown(&sink).await[..], [Shown::Withdrawn(_)]));
    host.state.emit::<events::Attention>(&message_from(&source));
    nothing_shown(&sink).await;
    messenger
        .call("set_desktop_notifications", json!({ "enabled": true }))
        .await
        .unwrap();

    drop((network, messenger));
    host.stop().await;

    // The registration outlives the run, and unregistering withdraws.
    let host = start(root.path(), &sink).await;
    let (network, _network_events) = client(&host, ClientKind::NetworkApp).await;
    let kept = network.invoke(&GetClientAlerts {}).await.unwrap();
    assert_eq!(kept.apps.len(), 1);
    host.state.emit::<events::Attention>(&message_from(&source));
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("a kept registration posts");
    };
    let message_id = alert.id.clone();
    let (messenger, _messenger_events) = client(&host, ClientKind::Messenger).await;
    // Ratspeak names only itself; Ratspeak Core only another app, as for a deleted Ratspeak.
    let other = UnregisterClientAlerts {
        app: Some("network_app".into()),
    };
    let refused = messenger.invoke(&other).await.unwrap_err();
    assert_eq!(refused.code, codes::FORBIDDEN);
    let refused = network
        .invoke(&UnregisterClientAlerts { app: None })
        .await
        .unwrap_err();
    assert_eq!(refused.code, codes::FORBIDDEN);
    let deleted = UnregisterClientAlerts {
        app: Some("messenger".into()),
    };
    assert!(network.invoke(&deleted).await.unwrap().ok);
    assert_eq!(shown(&sink).await, [Shown::Withdrawn(vec![message_id])]);
    assert!(
        network
            .invoke(&GetClientAlerts {})
            .await
            .unwrap()
            .apps
            .is_empty()
    );
    host.state.emit::<events::Attention>(&message_from(&source));
    nothing_shown(&sink).await;
    drop((network, messenger));
    host.stop().await;
}

// On iPhone Ratspeak Core posts the messenger's channel alerts from its registered template.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registered_channel_template_posts_a_mention() {
    let root = tempfile::tempdir().unwrap();
    let sink = Arc::new(Capture::default());
    let host = start(root.path(), &sink).await;
    let (messenger, _events) = client(&host, ClientKind::Messenger).await;
    let mut with_channels = registration();
    with_channels.channel = Some(CountedAlert {
        text: "New channel message.".into(),
        plural: "{count} new channel messages.".into(),
        tap: "ratspeak://open?kind=channel&hub={hub}&room={room}".into(),
        tap_many: None,
        title: None,
        mention: None,
        preview: None,
    });
    assert!(messenger.invoke(&with_channels).await.unwrap().ok);
    drop(messenger);
    host.state.emit::<events::Attention>(&Attention::Channel {
        hub: "11".repeat(16),
        room: "#ops".into(),
        nickname: Some("Scout".into()),
        notice: false,
        text: "@sam here".into(),
        mentioned: true,
    });
    let [Shown::Posted(alert)] = &shown(&sink).await[..] else {
        panic!("one channel alert expected");
    };
    assert_eq!(alert.kind, AlertKind::Channel);
    assert_eq!(alert.text, "New channel message.");
    assert_eq!(
        alert.tap,
        format!(
            "ratspeak://open?kind=channel&hub={}&room=236f7073",
            "11".repeat(16)
        )
    );
    host.stop().await;
}

// A host with nowhere to post keeps the registration and shows nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_without_a_sink_keeps_registrations_and_posts_nothing() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let (messenger, _events) = client(&host, ClientKind::Messenger).await;
    assert!(messenger.invoke(&registration()).await.unwrap().ok);
    host.state
        .emit::<events::Attention>(&ringing(&"77".repeat(16)));
    let (network, _network_events) = client(&host, ClientKind::NetworkApp).await;
    assert_eq!(
        network
            .invoke(&GetClientAlerts {})
            .await
            .unwrap()
            .apps
            .len(),
        1
    );
    let outcome = network
        .invoke(&ClientAlertAction {
            alert_id: format!("messenger.call.{}", "77".repeat(16)),
            decline: true,
            seen: None,
        })
        .await
        .unwrap();
    assert!(!outcome.declined, "nothing was posted, so nothing declines");
    drop((network, messenger));
    host.stop().await;
}

/// The counted message alert over the real socket: one id counting up, and a
/// tap or swipe (Ratspeak Core's `seen`) or Ratspeak attaching withdraws it and starts the count over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_counted_message_alert_starts_over_once_seen_or_attached() {
    let root = tempfile::tempdir().unwrap();
    let sink = Arc::new(Capture::default());
    let host = start(root.path(), &sink).await;
    let (network, _network_events) = client(&host, ClientKind::NetworkApp).await;
    let (messenger, _messenger_events) = client(&host, ClientKind::Messenger).await;
    let mut counted = registration();
    let message = counted.message.as_mut().unwrap();
    message.text = "New message received.".into();
    message.plural = Some("{count} new messages received.".into());
    message.tap_many = Some("ratspeak://open?kind=messages".into());
    assert!(messenger.invoke(&counted).await.unwrap().ok);
    let source = "aa".repeat(16);
    let posted = |shown: Vec<Shown>| match &shown[..] {
        [Shown::Posted(alert)] => (alert.id.clone(), alert.text.clone()),
        other => panic!("one post expected: {other:?}"),
    };

    host.state.emit::<events::Attention>(&message_from(&source));
    assert_eq!(
        posted(shown(&sink).await),
        ("messenger.messages".into(), "New message received.".into())
    );
    host.state.emit::<events::Attention>(&message_from(&source));
    assert_eq!(
        posted(shown(&sink).await),
        (
            "messenger.messages".into(),
            "2 new messages received.".into()
        )
    );
    let seen = ClientAlertAction {
        alert_id: "messenger.messages".into(),
        decline: false,
        seen: Some(true),
    };
    assert!(
        messenger.invoke(&seen).await.is_err(),
        "Ratspeak Core's alone"
    );
    assert!(!network.invoke(&seen).await.unwrap().declined);
    assert_eq!(
        shown(&sink).await,
        [Shown::Withdrawn(vec!["messenger.messages".into()])]
    );
    host.state.emit::<events::Attention>(&message_from(&source));
    assert_eq!(
        posted(shown(&sink).await),
        ("messenger.messages".into(), "New message received.".into())
    );
    host.state.emit::<events::Attention>(&message_from(&source));
    shown(&sink).await;

    // Ratspeak attaching has seen them too.
    let (_again, _again_events) = client(&host, ClientKind::Messenger).await;
    assert_eq!(
        shown(&sink).await,
        [Shown::Withdrawn(vec!["messenger.messages".into()])]
    );
    host.state.emit::<events::Attention>(&message_from(&source));
    assert_eq!(
        posted(shown(&sink).await),
        ("messenger.messages".into(), "New message received.".into())
    );
    drop((network, messenger));
    host.stop().await;
}
