//! The attached audio device over the host's real socket: streams open on the
//! attached connection only, recorded frames count only on a stream the host
//! opened there, played, interruption and counts reports likewise, and the
//! latest attach wins.

use std::time::Duration;

use ratspeak_api::voice::{
    AttachAudio, AudioCloseReason, AudioDeviceStats, AudioPurpose, DetachAudio,
    ReportAudioInterrupted, ReportAudioPlayed, ReportAudioStats, SetExternalBusy,
};
use ratspeak_host::host::Host;
use ratspeak_ipc::transport::{FrameReader, connect, write_frame};
use ratspeak_ipc::{
    ApiRange, ClientMessage, Frame, HostMessage, MAX_FRAME_LEN, ProtocolVersion, codes,
};
use ratspeak_ipc_client::api::events;
use ratspeak_ipc_client::{ClientKind, HostClient, Incoming, event_payload};
use serde_json::json;
use tokio::sync::mpsc::{Receiver, unbounded_channel};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(400);

fn pcm(sample: i16) -> Vec<u8> {
    std::iter::repeat_n(sample.to_le_bytes(), 960)
        .flatten()
        .collect()
}

async fn client(host: &Host) -> (HostClient, Receiver<Incoming>) {
    HostClient::connect(host.endpoint(), ClientKind::Messenger, "test")
        .await
        .unwrap()
}

/// The next targeted audio event or stream frame, skipping everything else.
async fn next_audio(incoming: &mut Receiver<Incoming>) -> Incoming {
    timeout(WAIT, async {
        loop {
            match incoming.recv().await.expect("the connection stays open") {
                Incoming::Event(event) if !event.name.starts_with("audio_") => {}
                audio => return audio,
            }
        }
    })
    .await
    .expect("no audio arrived")
}

async fn no_audio(incoming: &mut Receiver<Incoming>) {
    let _ = timeout(QUIET, async {
        loop {
            match incoming.recv().await {
                Some(Incoming::Event(event)) if !event.name.starts_with("audio_") => {}
                None | Some(Incoming::Closed) => std::future::pending::<()>().await,
                Some(audio) => {
                    panic!("audio reached a connection that is not the device: {audio:?}")
                }
            }
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_reaches_only_the_attached_device() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let devices = host.state.audio_devices.clone();
    let (device, mut device_in) = client(&host).await;
    let (other, mut other_in) = client(&host).await;
    other.subscribe(None).await.unwrap();
    // In place once a reply on this connection is back.
    other
        .call("host_info", serde_json::json!({}))
        .await
        .unwrap();

    let (captured, mut recorded) = unbounded_channel();
    assert!(
        devices
            .open(
                AudioPurpose::MemoRecord,
                Some(Box::new(move |samples: &[i16]| {
                    let _ = captured.send(samples.to_vec());
                })),
                false,
            )
            .is_err(),
        "nothing to record with before an attach"
    );
    assert!(device.invoke(&AttachAudio {}).await.unwrap().ok);
    let (captured, mut recorded_now) = unbounded_channel();
    let memo = devices
        .open(
            AudioPurpose::MemoRecord,
            Some(Box::new(move |samples: &[i16]| {
                let _ = captured.send(samples.to_vec());
            })),
            false,
        )
        .unwrap();
    let Incoming::Event(opened) = next_audio(&mut device_in).await else {
        panic!("a frame before the open");
    };
    let open = event_payload::<events::AudioOpen>(&opened)
        .unwrap()
        .unwrap();
    assert_eq!(open.purpose, AudioPurpose::MemoRecord);
    assert_eq!(opened.seq, 0, "never replayed");
    let stream_in = open.stream_in.unwrap();
    no_audio(&mut other_in).await;

    assert!(other.send_stream(stream_in, pcm(7)));
    assert!(device.send_stream(stream_in + 50, pcm(8)));
    assert!(device.send_stream(stream_in, pcm(1)));
    let samples = timeout(WAIT, recorded_now.recv()).await.unwrap().unwrap();
    assert_eq!(samples, vec![1; 960]);
    tokio::time::sleep(QUIET).await;
    assert!(
        recorded_now.try_recv().is_err(),
        "another connection's frames or another stream were recorded"
    );
    assert!(recorded.try_recv().is_err());

    let playback = devices.open(AudioPurpose::MemoPlay, None, true).unwrap();
    let Incoming::Event(opened) = next_audio(&mut device_in).await else {
        panic!("a frame before the open");
    };
    let stream_out = event_payload::<events::AudioOpen>(&opened)
        .unwrap()
        .unwrap()
        .stream_out
        .unwrap();
    playback.play(&[3; 960 * 2]);
    for _ in 0..2 {
        match next_audio(&mut device_in).await {
            Incoming::Stream { stream, data } => {
                assert_eq!(stream, stream_out);
                assert_eq!(data, pcm(3));
            }
            other => panic!("expected a frame, got {other:?}"),
        }
    }
    no_audio(&mut other_in).await;
    let played = |stream, frames| ReportAudioPlayed { stream, frames };
    assert!(other.invoke(&played(stream_out, 9)).await.unwrap().ok);
    assert!(device.invoke(&played(stream_out, 2)).await.unwrap().ok);
    assert_eq!(
        playback.played_frames(),
        2,
        "only the device's report counts"
    );
    let stats = AudioDeviceStats {
        stream_out: Some(stream_out),
        received: 2,
        played: 2,
        underruns: 1,
        ..AudioDeviceStats::default()
    };
    let counts = ReportAudioStats { stats };
    assert!(other.invoke(&counts).await.unwrap().ok);
    assert_eq!(
        playback.counts().device,
        None,
        "another connection's counts"
    );
    assert!(device.invoke(&counts).await.unwrap().ok);
    assert_eq!(playback.counts().device, Some(stats));

    // The latest attach wins: the old device hears why its streams closed.
    assert!(other.invoke(&AttachAudio {}).await.unwrap().ok);
    for _ in 0..2 {
        let Incoming::Event(closed) = next_audio(&mut device_in).await else {
            panic!("a frame after the replacement");
        };
        let close = event_payload::<events::AudioClose>(&closed)
            .unwrap()
            .unwrap();
        assert_eq!(close.reason, Some(AudioCloseReason::Replaced));
    }
    assert!(!playback.is_open());
    drop((memo, playback));

    assert!(device.invoke(&DetachAudio {}).await.unwrap().ok);
    assert!(
        devices.is_attached(),
        "a connection that is not the device detaches nothing"
    );
    drop(other);
    timeout(WAIT, async {
        while devices.is_attached() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a closed connection still holds the device");

    // A connection at protocol 1.0 carries no streams, so it cannot attach.
    let connection = connect(host.endpoint()).await.unwrap();
    let mut writer = connection.writer;
    let mut frames = FrameReader::new(connection.reader, MAX_FRAME_LEN);
    let send = |message: ClientMessage| Frame::message(&message).unwrap();
    let hello = ClientMessage::Hello {
        protocol: ProtocolVersion { major: 1, minor: 0 },
        app_version: "test".into(),
        client: ClientKind::Messenger,
        api: Some(ApiRange::CURRENT),
        capabilities: vec![],
        token: None,
    };
    write_frame(&mut writer, &send(hello), MAX_FRAME_LEN)
        .await
        .unwrap();
    let welcome = frames.next().await.unwrap().unwrap();
    let Ok(HostMessage::Welcome { protocol, .. }) = welcome.parse::<HostMessage>() else {
        panic!("no welcome");
    };
    assert!(!protocol.has_streams());
    let attach = ClientMessage::Call {
        id: 1,
        name: "audio_attach".into(),
        payload: json!({}),
        igen: None,
    };
    write_frame(&mut writer, &send(attach), MAX_FRAME_LEN)
        .await
        .unwrap();
    let reply = frames.next().await.unwrap().unwrap();
    let Ok(HostMessage::Reply {
        error: Some(error), ..
    }) = reply.parse::<HostMessage>()
    else {
        panic!("a 1.0 connection attached");
    };
    assert_eq!(error.code, codes::BAD_REQUEST);
    assert!(!devices.is_attached());

    drop(device);
    host.stop().await;
}

/// The open stream the next `audio_open` names.
async fn opened(incoming: &mut Receiver<Incoming>) -> ratspeak_api::voice::AudioOpen {
    let Incoming::Event(opened) = next_audio(incoming).await else {
        panic!("a frame before the open");
    };
    event_payload::<events::AudioOpen>(&opened)
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_device_interrupts_and_only_a_voice_message_ends() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let devices = host.state.audio_devices.clone();
    let (device, mut device_in) = client(&host).await;
    let (other, _other_in) = client(&host).await;
    assert!(device.invoke(&AttachAudio {}).await.unwrap().ok);
    let interrupt = |stream| ReportAudioInterrupted { stream };

    let (told, mut heard) = unbounded_channel();
    let (captured, mut recorded) = unbounded_channel();
    let memo = devices
        .open(
            AudioPurpose::MemoRecord,
            Some(Box::new(move |samples: &[i16]| {
                let _ = captured.send(samples.to_vec());
            })),
            false,
        )
        .unwrap();
    memo.on_interrupt(move || {
        let _ = told.send(());
    });
    let recording = opened(&mut device_in).await.stream_in.unwrap();
    assert!(other.invoke(&interrupt(recording)).await.unwrap().ok);
    assert!(
        !memo.interrupted(),
        "another connection cannot interrupt the device"
    );
    assert!(device.invoke(&interrupt(recording)).await.unwrap().ok);
    assert!(memo.interrupted());
    timeout(WAIT, heard.recv()).await.unwrap().unwrap();
    assert!(device.send_stream(recording, pcm(1)));
    tokio::time::sleep(QUIET).await;
    assert!(
        recorded.try_recv().is_err(),
        "an interrupted recording takes no more"
    );

    let playback = devices.open(AudioPurpose::MemoPlay, None, true).unwrap();
    let playing = opened(&mut device_in).await.stream_out.unwrap();
    assert!(device.invoke(&interrupt(playing)).await.unwrap().ok);
    assert!(playback.interrupted());

    let (captured, mut call_recorded) = unbounded_channel();
    let call = devices
        .open(
            AudioPurpose::Call,
            Some(Box::new(move |samples: &[i16]| {
                let _ = captured.send(samples.to_vec());
            })),
            true,
        )
        .unwrap();
    let call_in = opened(&mut device_in).await.stream_in.unwrap();
    assert!(device.invoke(&interrupt(call_in)).await.unwrap().ok);
    assert!(!call.interrupted(), "a call carries on");
    assert!(device.send_stream(call_in, pcm(2)));
    let samples = timeout(WAIT, call_recorded.recv()).await.unwrap().unwrap();
    assert_eq!(samples, vec![2; 960]);

    drop((memo, playback, call, device, other));
    host.stop().await;
}

/// A device on another call makes the line busy while any connection says so; a closed connection's
/// word goes with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_call_on_a_device_makes_the_line_busy_while_its_connection_lasts() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let busy = || {
        host.state
            .voice_external_busy
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let (phone, _phone_in) = client(&host).await;
    let (window, _window_in) = client(&host).await;
    assert!(!busy());
    assert!(
        phone
            .invoke(&SetExternalBusy { busy: true })
            .await
            .unwrap()
            .ok
    );
    assert!(busy());
    assert!(
        window
            .invoke(&SetExternalBusy { busy: true })
            .await
            .unwrap()
            .ok
    );
    assert!(
        window
            .invoke(&SetExternalBusy { busy: false })
            .await
            .unwrap()
            .ok
    );
    assert!(busy(), "the other connection still says so");
    drop(phone);
    timeout(WAIT, async {
        while busy() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a closed connection's word stayed");
    host.stop().await;
}
