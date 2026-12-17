//! LXST voice service and native audio bridge. Desktop hosts record and play
//! on their own devices; an Android or iOS host has none (iOS runs it in a
//! packet tunnel, which may not use the microphone), and uses the attached
//! app's (`remote`).

use std::collections::HashSet;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::collections::VecDeque;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::atomic::AtomicU64;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use lxst_core::{CallRole, Profile, RawAudioFrame, SignallingStatus, TELEPHONY_DESTINATION_NAME};
use lxst_telephony::{
    ActiveCallSnapshot, CallerAccessPolicy, CallerAllowPolicy, TelephonyControl,
    TelephonyRuntimeSnapshot, TelephonyService, TelephonyServiceChannelConfig,
    TelephonyServiceConfig, TelephonyServiceEvent, request_answer,
};
use ratspeak_api::events;
use ratspeak_api::network::BlackholeUpdate;
use ratspeak_api::voice::{
    ActiveCall, AudioState, CallAnswered, CallAudio, CallEvent, CallHungUp, CallSnapshot,
    CallUpdate, IncomingCall, MediaStream, MicrophoneState, SpeakerRestarted, VoiceStatus,
};
use ratspeak_common::{LXMF_DELIVERY_APP_NAME as LXMF_DELIVERY_DESTINATION_NAME, hex_to_array16};
use rns_identity::destination::Destination;
use rns_identity::identity::Identity;
use rns_transport::blackhole::BlackholeReason;
use rns_transport::messages::{TransportMessage, TransportQuery, TransportQueryResponse};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use self::playback::PlaybackLevel;
use crate::activity::producer::{
    self, IdentityHash as ActivityIdentityHash, LinkId as ActivityLinkId, LxstCallReason,
    LxstTransition,
};
use crate::audio_device::AudioDevices;
use crate::db;
use crate::state::{ActivityRequestFence, AppState};

mod call_log;
mod call_stats;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod host_audio;
mod playback;
mod ptt;
#[cfg(any(target_os = "android", target_os = "ios", test))]
mod remote;
#[cfg(test)]
mod test_signals;

const AUDIO_FRAME_CHANNEL_DEPTH: usize = 8;
const AUDIO_SPEAKER_CHANNEL_DEPTH: usize = 32;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const MICROPHONE_CAPTURE_RETRY_DELAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(150),
    Duration::from_millis(400),
];
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const MICROPHONE_DEVICE_ATTEMPT_LIMIT: usize = 16;
const VOICE_AGC_TARGET_RMS: f32 = 0.14125375;
const VOICE_AGC_MIN_GAIN: f32 = 0.35;
const VOICE_AGC_MAX_GAIN: f32 = 3.0;
const VOICE_AGC_ATTACK: f32 = 0.20;
const VOICE_AGC_RELEASE: f32 = 0.04;
const VOICE_HIGHPASS_HZ: f32 = 250.0;
const VOICE_LOWPASS_HZ: f32 = 8_500.0;
const VOICE_NOISE_GATE_INITIAL_FLOOR_RMS: f32 = 0.003;
const VOICE_NOISE_GATE_OPEN_RMS: f32 = 0.006;
const VOICE_NOISE_GATE_CLOSE_RMS: f32 = 0.003;
const VOICE_NOISE_GATE_FLOOR_OPEN_MULTIPLIER: f32 = 2.2;
const VOICE_NOISE_GATE_FLOOR_CLOSE_MULTIPLIER: f32 = 1.25;
const VOICE_NOISE_GATE_CLOSED_GAIN: f32 = 0.35;
const VOICE_NOISE_GATE_ATTACK: f32 = 0.45;
const VOICE_NOISE_GATE_RELEASE: f32 = 0.06;
const VOICE_NOISE_GATE_FLOOR_FAST: f32 = 0.06;
const VOICE_NOISE_GATE_FLOOR_SLOW: f32 = 0.006;
const VOICE_NOISE_GATE_HOLD_MS: usize = 420;
const VOICE_PROFILE_UPGRADE_AFTER: Duration = Duration::ZERO;
const VOICE_PROFILE_SWITCH_COOLDOWN: Duration = Duration::from_secs(12);
const VOICE_PROFILE_DOWNGRADE_COOLDOWN: Duration = Duration::from_secs(20);
const VOICE_PROFILE_UPGRADE_LOCKOUT_AFTER_DOWNGRADE: Duration = Duration::from_secs(60);
const VOICE_PROFILE_DROPPED_FRAME_THRESHOLD: usize = 4;
const VOICE_AUDIO_FADE_IN_MS: usize = 20;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const VOICE_MEMO_OUTPUT_BUFFER_MS: usize = 2_100;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const VOICE_AUDIO_OUTPUT_PREBUFFER_MS: usize = 120;
const VOICE_AUDIO_RECOVERY_TICK: Duration = Duration::from_millis(1500);
const VOICE_AUDIO_RECOVERY_INITIAL_DELAY: Duration = Duration::from_millis(750);
const VOICE_AUDIO_RECOVERY_MAX_DELAY: Duration = Duration::from_secs(10);
const VOICE_INITIAL_PROFILE: Profile = Profile::QualityHigh;
// A caller gives up after 30 s, as long as the other phone rings,
// path discovery included: the host ends it even when no window counts. LXST allows 5 s to reach
// ringing, which path discovery and a multi-hop LoRa link outlast.
const VOICE_OUTGOING_TIMEOUT: Duration = Duration::from_secs(30);
const VOICE_CONTACTS_ONLY_NOTICE: &str = "I'm only accepting calls from contacts.";
const VOICE_REJECTED_CALL_BLACKHOLE_THRESHOLD: u32 = 10;
const VOICE_REJECTED_CALL_ATTEMPT_WINDOW: Duration = Duration::from_secs(6 * 60 * 60);
const VOICE_AUTO_BLACKHOLE_REASON: &str = "LXST call spam guard";
const VOICE_BLOCKED_CONTACT_BLACKHOLE_REASON: &str = "Blocked contact LXST call";
/// Blackholes transport changes itself (shared block lists, expiry) reach the
/// call service's access policy within this.
const CALL_ACCESS_REFRESH: Duration = Duration::from_secs(60);
static VOICE_MICROPHONE_MUTED: AtomicBool = AtomicBool::new(false);
/// Tests that set or count the process-wide mute take turns.
#[cfg(test)]
static MUTE_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub type VoiceResult<T> = Result<T, String>;

pub struct LxstVoiceServiceHandle {
    control_tx: mpsc::Sender<TelephonyControl>,
    audio_control_tx: mpsc::Sender<VoiceAudioControl>,
    service_task: Option<JoinHandle<()>>,
    event_task: Option<JoinHandle<()>>,
}

impl LxstVoiceServiceHandle {
    fn new(
        control_tx: mpsc::Sender<TelephonyControl>,
        audio_control_tx: mpsc::Sender<VoiceAudioControl>,
        service_task: JoinHandle<()>,
        event_task: JoinHandle<()>,
    ) -> Self {
        Self {
            control_tx,
            audio_control_tx,
            service_task: Some(service_task),
            event_task: Some(event_task),
        }
    }

    fn control_tx(&self) -> mpsc::Sender<TelephonyControl> {
        self.control_tx.clone()
    }

    fn audio_control_tx(&self) -> mpsc::Sender<VoiceAudioControl> {
        self.audio_control_tx.clone()
    }

    async fn shutdown(mut self) {
        let _ = self.control_tx.send(TelephonyControl::Shutdown).await;
        if let Some(task) = self.event_task.take() {
            await_or_abort(task).await;
        }
        if let Some(task) = self.service_task.take() {
            await_or_abort(task).await;
        }
    }
}

enum VoiceAudioControl {
    RestartSpeaker { speakerphone: bool },
}

impl Drop for LxstVoiceServiceHandle {
    fn drop(&mut self) {
        if let Some(task) = self.event_task.take() {
            task.abort();
        }
        if let Some(task) = self.service_task.take() {
            task.abort();
        }
    }
}

async fn await_or_abort(mut task: JoinHandle<()>) {
    tokio::select! {
        _ = &mut task => {}
        _ = tokio::time::sleep(Duration::from_secs(2)) => task.abort(),
    }
}

fn coordinated_telephony_service_config() -> TelephonyServiceConfig {
    TelephonyServiceConfig {
        announce_on_start: false,
        announce_interval: None,
        startup_announce_retry_interval: None,
        startup_announce_retries: 0,
        connect_timeout: Some(VOICE_OUTGOING_TIMEOUT),
        outgoing_call_timeout: Some(VOICE_OUTGOING_TIMEOUT),
        ..TelephonyServiceConfig::default()
    }
}

pub async fn start_voice_service(state: &Arc<AppState>) -> VoiceResult<()> {
    start_voice_service_with_presence_update(state, true).await
}

/// Runtime start: the startup announce, when auto-announce allows one, already
/// carries the call destination.
pub(crate) async fn start_voice_service_for_runtime_start(
    state: &Arc<AppState>,
) -> VoiceResult<()> {
    start_voice_service_with_presence_update(state, false).await
}

async fn start_voice_service_with_presence_update(
    state: &Arc<AppState>,
    publish_presence_update: bool,
) -> VoiceResult<()> {
    if voice_control_tx(state).is_some() {
        return Ok(());
    }
    let activity_origin = state.activity_request_fence();

    let (transport_tx, identity) = voice_runtime_inputs(state)?;
    let parts = TelephonyService::registered_with_config(
        transport_tx,
        &identity,
        coordinated_telephony_service_config(),
        TelephonyServiceChannelConfig::default(),
    )
    .map_err(|e| format!("Failed to register LXST telephony destination: {e}"))?;
    if let Ok(destination) = lxst_telephony::telephony_inbound_destination(&identity) {
        let round = crate::announce_stamps::current_round(state);
        crate::announce_stamps::prepare(state, round, &destination, &identity, false);
    }
    let control_tx = parts.control_tx;
    let event_rx = parts.event_rx;
    let service = parts.service;
    let (audio_control_tx, audio_control_rx) = mpsc::channel::<VoiceAudioControl>(8);

    let service_task = ratspeak_common::session::spawn(async move {
        service.run().await;
    });
    ratspeak_common::session::spawn(sync_call_access(Arc::clone(state), control_tx.clone()));

    let event_state = Arc::clone(state);
    let event_control_tx = control_tx.clone();
    let runtime = tokio::runtime::Handle::current();
    let event_task = tokio::task::spawn_blocking(move || {
        runtime.block_on(drive_voice_events(
            event_state,
            event_control_tx,
            event_rx,
            audio_control_rx,
        ));
    });

    let handle =
        LxstVoiceServiceHandle::new(control_tx, audio_control_tx, service_task, event_task);
    if let Ok(mut voice) = state.lxst_voice.lock() {
        if voice.is_some() {
            drop(handle);
            return Ok(());
        }
        *voice = Some(handle);
    } else {
        drop(handle);
        return Err("LXST voice state lock is poisoned".to_string());
    }
    // After the handle is in place, so a change made meanwhile is sent too.
    if state.voice_external_busy.load(Ordering::SeqCst)
        && let Some(tx) = voice_control_tx(state)
    {
        let _ = tx.try_send(TelephonyControl::SetExternalBusy(true));
    }

    emit_call_event(
        state,
        CallEvent::Service {
            enabled: true,
            running: true,
        },
    );
    record_lxst_activity(state, activity_origin, LxstTransition::ServiceStarted);
    state.bump_announce_content_revision();
    if publish_presence_update {
        crate::send_typed_announce_from_origin(
            state,
            crate::announce::AnnounceOrigin::ProfileChanged,
            activity_origin,
        )
        .await;
    }
    Ok(())
}

/// Stopping announces nothing: an announce without the call destination tells
/// peers nothing, and the next one is built without it.
pub async fn shutdown_voice_service(state: &Arc<AppState>) {
    let activity_origin = state.activity_request_fence();
    let handle = state
        .lxst_voice
        .lock()
        .ok()
        .and_then(|mut voice| voice.take());

    if let Some(handle) = handle {
        handle.shutdown().await;
    }
    release_call_audio(state);
    forget_call(state);
    if let Ok(mut persisted) = state.voice_call_snapshot.lock() {
        *persisted = None;
    }

    emit_call_event(
        state,
        CallEvent::Service {
            enabled: true,
            running: false,
        },
    );
    record_lxst_activity(state, activity_origin, LxstTransition::ServiceStopped);
    state.bump_announce_content_revision();
}

/// Whether a call that arrives meets a busy line because the device is on
/// another call; it holds across a restart of the call service.
pub fn set_external_busy(state: &AppState, busy: bool) {
    if state.voice_external_busy.swap(busy, Ordering::SeqCst) == busy {
        return;
    }
    if let Some(tx) = voice_control_tx(state) {
        let _ = tx.try_send(TelephonyControl::SetExternalBusy(busy));
    }
}

pub fn voice_status(state: &AppState) -> VoiceStatus {
    let running = state
        .lxst_voice
        .lock()
        .map(|voice| voice.is_some())
        .unwrap_or(false);
    let snapshot = state
        .voice_call_snapshot
        .lock()
        .ok()
        .and_then(|snapshot| snapshot.clone());
    VoiceStatus {
        enabled: true,
        running,
        microphone_muted: microphone_muted(),
        snapshot,
    }
}

/// Whether the incoming call on `link_id` (hex) may still be declined: no
/// later snapshot shows it answered, or another call in its place. Before the
/// first snapshot of it, a ringing call counts as unanswered.
pub fn call_unanswered(state: &AppState, link_id: &str) -> bool {
    let snapshot = state
        .voice_call_snapshot
        .lock()
        .ok()
        .and_then(|snapshot| snapshot.clone());
    match snapshot.and_then(|snapshot| snapshot.active_call) {
        Some(call) => {
            call.link_id == link_id
                && call.role == "incoming"
                && !call.answered
                && call.status != "established"
        }
        None => true,
    }
}

/// The call and memo surfaces share one platform microphone. This reservation
/// begins before signalling so capture cannot race an outgoing request or an
/// accepted incoming call, and ends only on a terminal call transition.
pub fn call_audio_reserved(state: &AppState) -> bool {
    state.voice_call_audio_reserved.load(Ordering::Acquire)
}

pub fn reserve_call_audio(state: &AppState) {
    state
        .voice_call_audio_reserved
        .store(true, Ordering::Release);
}

pub fn release_call_audio(state: &AppState) {
    state
        .voice_call_audio_reserved
        .store(false, Ordering::Release);
}

pub fn set_talk(
    state: &AppState,
    link_id: [u8; 16],
    serial: u64,
    pressed: bool,
) -> VoiceResult<MicrophoneState> {
    let link_hex = hex::encode(link_id);
    let exact = state
        .voice_call_snapshot
        .lock()
        .ok()
        .is_some_and(|snapshot| {
            snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.active_call.as_ref())
                .is_some_and(|call| call.link_id == link_hex && call.status == "established")
        });
    if !exact {
        return Err("No matching established voice call".into());
    }
    ptt::update(link_id, serial, pressed)
}

pub fn set_microphone_muted(state: &AppState, muted: bool) -> VoiceResult<MicrophoneState> {
    if voice_control_tx(state).is_none() {
        return Err("LXST voice service is not running".to_string());
    }
    VOICE_MICROPHONE_MUTED.store(muted, Ordering::Relaxed);
    emit_call_event(
        state,
        CallEvent::AudioControl {
            microphone_muted: muted,
        },
    );
    Ok(MicrophoneState {
        ok: true,
        microphone_muted: muted,
    })
}

pub async fn restart_speaker(
    state: &AppState,
    speakerphone: bool,
) -> VoiceResult<SpeakerRestarted> {
    let tx = voice_audio_control_tx(state)
        .ok_or_else(|| "LXST voice service is not running".to_string())?;
    tx.send(VoiceAudioControl::RestartSpeaker { speakerphone })
        .await
        .map_err(|_| "LXST voice audio controls are not accepting commands".to_string())?;
    Ok(SpeakerRestarted {
        ok: true,
        speakerphone,
    })
}

/// A call request handed to the call service.
pub struct CallPlaced {
    pub remote_identity: String,
    pub remote_lxmf_destination: String,
    pub profile: String,
}

pub async fn call_identity(
    state: &Arc<AppState>,
    remote_identity: [u8; 16],
) -> VoiceResult<CallPlaced> {
    ensure_voice_service_started(state).await?;
    forget_call(state);
    *dial_request(state) = Some(remote_identity);
    let sent = send_control(
        state,
        TelephonyControl::Call {
            remote_identity,
            profile: Some(VOICE_INITIAL_PROFILE),
            mode: None,
            discovery_timeout: Duration::from_secs(15),
        },
    )
    .await;
    if sent.is_err() {
        dial_request(state).take();
    }
    sent?;
    Ok(CallPlaced {
        remote_identity: hex::encode(remote_identity),
        remote_lxmf_destination: lxmf_destination_for_identity(remote_identity),
        profile: profile_key(VOICE_INITIAL_PROFILE).to_string(),
    })
}

pub async fn answer(
    state: &Arc<AppState>,
    expected_link_id: [u8; 16],
) -> VoiceResult<CallAnswered> {
    ensure_voice_service_started(state).await?;
    let tx =
        voice_control_tx(state).ok_or_else(|| "LXST voice service is not running".to_string())?;
    let active = request_answer(&tx, expected_link_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(CallAnswered {
        ok: true,
        call: active_call(state, &active),
    })
}

pub async fn hangup(state: &Arc<AppState>) -> VoiceResult<CallHungUp> {
    // An incoming call ended here before it was answered was declined.
    state.voice_hangup_requested.store(true, Ordering::SeqCst);
    if voice_control_tx(state).is_none() {
        release_call_audio(state);
        return Ok(CallHungUp {
            ok: true,
            running: Some(false),
        });
    }
    send_control(
        state,
        TelephonyControl::Hangup {
            ring_timeout: false,
        },
    )
    .await?;
    // Keep the shared microphone reserved until LXST reports the terminal
    // transition. Sending Hangup only starts teardown; capture and the
    // platform audio session may still be active until CallTerminated.
    Ok(CallHungUp {
        ok: true,
        running: None,
    })
}

pub async fn reject(state: &Arc<AppState>) -> VoiceResult<CallHungUp> {
    hangup(state).await
}

/// A control that met no call, or another link's, did nothing: a hang-up, mute or
/// last frames after the far side ended first. rsLXST answers it with an error
/// event; it is not one, so the apps never see it.
fn found_nothing_to_do(message: &str) -> bool {
    message == lxst_telephony::Error::NoActiveCall.to_string()
        || message == lxst_telephony::Error::WrongActiveLink.to_string()
}

fn dial_request(state: &AppState) -> std::sync::MutexGuard<'_, Option<[u8; 16]>> {
    state
        .voice_dial_requested
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// rsLXST answers a dial it refuses (a busy line) with only an error, so the
/// dial still waiting to be taken up failed: its peer, if this is that refusal.
fn refused_dial(state: &AppState, message: &str) -> Option<[u8; 16]> {
    if message != lxst_telephony::Error::LineBusy.to_string() {
        return None;
    }
    dial_request(state).take()
}

pub async fn announce_if_running(state: &AppState) -> VoiceResult<bool> {
    let Some(tx) = voice_control_tx(state) else {
        return Ok(false);
    };
    tx.send(TelephonyControl::Announce)
        .await
        .map_err(|_| "LXST voice service is not accepting commands".to_string())?;
    Ok(true)
}

async fn ensure_voice_service_started(state: &Arc<AppState>) -> VoiceResult<()> {
    if voice_control_tx(state).is_some() {
        Ok(())
    } else {
        start_voice_service(state).await
    }
}

async fn send_control(state: &AppState, control: TelephonyControl) -> VoiceResult<()> {
    let tx =
        voice_control_tx(state).ok_or_else(|| "LXST voice service is not running".to_string())?;
    tx.send(control)
        .await
        .map_err(|_| "LXST voice service is not accepting commands".to_string())
}

fn microphone_muted() -> bool {
    VOICE_MICROPHONE_MUTED.load(Ordering::Relaxed) || ptt::blocked()
}

#[derive(Debug, Clone)]
struct IncomingCallPolicy {
    allowed: bool,
    reason: &'static str,
    send_contacts_only_notice: bool,
    auto_blackhole: bool,
    rejected_attempts: u32,
    remote_lxmf_destination: String,
    remote_public_key: Option<[u8; 64]>,
}

impl IncomingCallPolicy {
    fn allow(remote_lxmf_destination: String) -> Self {
        Self {
            allowed: true,
            reason: "allowed",
            send_contacts_only_notice: false,
            auto_blackhole: false,
            rejected_attempts: 0,
            remote_lxmf_destination,
            remote_public_key: None,
        }
    }

    fn reject(
        reason: &'static str,
        remote_lxmf_destination: String,
        remote_public_key: Option<[u8; 64]>,
        send_contacts_only_notice: bool,
        rejected_attempts: u32,
    ) -> Self {
        Self {
            allowed: false,
            reason,
            send_contacts_only_notice,
            auto_blackhole: rejected_attempts >= VOICE_REJECTED_CALL_BLACKHOLE_THRESHOLD,
            rejected_attempts,
            remote_lxmf_destination,
            remote_public_key,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct RemoteAnnounceInfo {
    direct: bool,
    public_key: Option<[u8; 64]>,
}

async fn evaluate_incoming_call_policy(
    state: &Arc<AppState>,
    remote_identity: [u8; 16],
) -> IncomingCallPolicy {
    let remote_lxmf_destination = lxmf_destination_for_identity(remote_identity);
    let (is_contact, is_blocked_contact) =
        contact_call_state(state, &remote_lxmf_destination).await;

    if is_network_blackholed(state, remote_identity).await {
        return IncomingCallPolicy::reject(
            "network_blackholed",
            remote_lxmf_destination,
            None,
            false,
            0,
        );
    }

    if is_blocked_contact {
        blackhole_voice_identity(
            state,
            remote_identity,
            BlackholeReason::Manual,
            Some(VOICE_BLOCKED_CONTACT_BLACKHOLE_REASON.to_string()),
        )
        .await;
        return IncomingCallPolicy::reject(
            "blocked_contact",
            remote_lxmf_destination,
            None,
            false,
            0,
        );
    }

    let announce_info = remote_announce_info(state, remote_identity).await;
    let direct = announce_info.direct || cached_zero_hop_path(state, remote_identity);
    if is_contact || direct {
        clear_rejected_call_attempts(state, remote_identity);
        return IncomingCallPolicy::allow(remote_lxmf_destination);
    }

    let rejected_attempts = record_rejected_call_attempt(state, remote_identity);
    IncomingCallPolicy::reject(
        "contacts_only",
        remote_lxmf_destination,
        announce_info.public_key,
        true,
        rejected_attempts,
    )
}

/// Callers rsLXST answers Busy as they identify, so they never ring: every
/// blackholed identity and each blocked contact whose identity is known. A
/// stranger still rings through to `evaluate_incoming_call_policy`, so
/// contacts-only sends its notice; a blocked contact not yet resolved is
/// turned away there too.
async fn call_access_policy(state: &AppState) -> CallerAccessPolicy {
    let mut blocked: Vec<[u8; 16]> =
        match transport_query(state, TransportQuery::GetBlackholedIdentities).await {
            Some(TransportQueryResponse::BlackholeList(entries)) => entries
                .into_iter()
                .map(|entry| entry.identity_hash)
                .collect(),
            _ => Vec::new(),
        };
    let identity_id = crate::helpers::active_identity_id(state);
    if !identity_id.is_empty() {
        let (known, unresolved) = db::spawn_db(state.db.clone(), move |pool| {
            let dests: Vec<String> = db::get_blocked_contacts(&pool, &identity_id)
                .into_iter()
                .map(|contact| contact.hash)
                .collect();
            let known = db::identity_hashes_for_dests(&pool, &identity_id, &dests);
            let unresolved: Vec<String> = dests
                .into_iter()
                .filter(|dest| !known.contains_key(dest))
                .collect();
            (known.into_values().collect::<Vec<_>>(), unresolved)
        })
        .await
        .unwrap_or_default();
        blocked.extend(known.iter().filter_map(|hash| hex_to_array16(hash)));
        let transport = transport_sender(state);
        for dest in unresolved.iter().filter_map(|dest| hex_to_array16(dest)) {
            if let Some(hash) =
                crate::blackhole::resolve_identity_hash(transport.as_ref(), dest).await
            {
                blocked.push(hash);
            }
        }
    }
    blocked.sort_unstable();
    blocked.dedup();
    CallerAccessPolicy {
        allowed: CallerAllowPolicy::All,
        blocked,
    }
}

/// Keeps the call service's access policy on [`call_access_policy`]: at start,
/// on `AppState::call_access_changed` and every [`CALL_ACCESS_REFRESH`], until
/// the service is gone.
async fn sync_call_access(state: Arc<AppState>, control_tx: mpsc::Sender<TelephonyControl>) {
    let mut refresh = tokio::time::interval(CALL_ACCESS_REFRESH);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sent: Option<CallerAccessPolicy> = None;
    loop {
        tokio::select! {
            _ = control_tx.closed() => return,
            _ = state.call_access_wake.notified() => {}
            _ = refresh.tick() => {}
        }
        let policy = call_access_policy(&state).await;
        if sent.as_ref() == Some(&policy) {
            continue;
        }
        if control_tx
            .send(TelephonyControl::SetAccessPolicy(policy.clone()))
            .await
            .is_err()
        {
            return;
        }
        sent = Some(policy);
    }
}

async fn contact_call_state(state: &AppState, remote_lxmf_destination: &str) -> (bool, bool) {
    let identity_id = crate::helpers::active_identity_id(state);
    if identity_id.is_empty() {
        return (false, false);
    }
    let dest_for_db = remote_lxmf_destination.to_string();
    let id_for_db = identity_id.clone();
    db::spawn_db(state.db.clone(), move |pool| {
        (
            db::get_contact(&pool, &dest_for_db, &id_for_db).is_some(),
            db::is_blocked(&pool, &dest_for_db, &id_for_db),
        )
    })
    .await
    .unwrap_or((false, false))
}

/// The call's peer by name (contact, else announced, else the short address), read
/// once per call: its alert, events and snapshots all carry the same one.
fn call_name(state: &AppState, remote_lxmf_destination: &str) -> String {
    let mut cached = state
        .voice_call_name
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some((destination, name)) = cached.as_ref()
        && destination == remote_lxmf_destination
    {
        return name.clone();
    }
    let identity_id = crate::helpers::active_identity_id(state);
    let name = if identity_id.is_empty() {
        remote_lxmf_destination.to_string()
    } else {
        crate::contact_label_from_db(&state.db, remote_lxmf_destination, &identity_id)
    };
    *cached = Some((remote_lxmf_destination.to_string(), name.clone()));
    name
}

/// A call's start and end. Mute belongs to one call from its first moment, so one
/// set while it rings holds once its audio starts; the next call starts unmuted and
/// reads its peer's name afresh.
fn forget_call(state: &AppState) {
    VOICE_MICROPHONE_MUTED.store(false, Ordering::Relaxed);
    *state
        .voice_call_name
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// A ringing call. The host alerts no one; the messenger decides.
fn call_attention(
    state: &AppState,
    remote_lxmf_destination: &str,
    link_id: [u8; 16],
) -> ratspeak_api::attention::Attention {
    ratspeak_api::attention::Attention::Call {
        link_id: hex::encode(link_id),
        from: remote_lxmf_destination.to_string(),
        name: call_name(state, remote_lxmf_destination),
    }
}

async fn is_network_blackholed(state: &AppState, remote_identity: [u8; 16]) -> bool {
    matches!(
        transport_query(
            state,
            TransportQuery::IsBlackholed {
                hash: remote_identity,
            }
        )
        .await,
        Some(TransportQueryResponse::BoolResult(true))
    )
}

async fn blackhole_voice_identity(
    state: &AppState,
    remote_identity: [u8; 16],
    reason: BlackholeReason,
    reason_label: Option<String>,
) -> bool {
    let blackholed = matches!(
        transport_query(
            state,
            TransportQuery::BlackholeIdentity {
                hash: remote_identity,
                ttl: None,
                reason,
                reason_label,
            }
        )
        .await,
        // `None` means the identity was already blackholed.
        Some(TransportQueryResponse::OptBoolResult(Some(true) | None))
    );
    if blackholed {
        state.call_access_changed();
        state.emit::<events::BlackholeUpdate>(&BlackholeUpdate {
            identity_hash: Some(hex::encode(remote_identity)),
            ..BlackholeUpdate::default()
        });
    }
    blackholed
}

async fn remote_announce_info(state: &AppState, remote_identity: [u8; 16]) -> RemoteAnnounceInfo {
    let Some(TransportQueryResponse::Announces(announces)) =
        transport_query(state, TransportQuery::GetRecentAnnounces).await
    else {
        return RemoteAnnounceInfo::default();
    };
    announce_info_for(announces, remote_identity)
}

fn announce_info_for(
    announces: Vec<rns_transport::messages::AnnounceRpcEntry>,
    remote_identity: [u8; 16],
) -> RemoteAnnounceInfo {
    let mut info = RemoteAnnounceInfo::default();
    for announce in announces {
        let Some(public_key) = announce.public_key else {
            continue;
        };
        if rns_crypto::sha::truncated_hash(&public_key) != remote_identity {
            continue;
        }
        // A destination restored without its hops is not known to be direct.
        if crate::transport_observation::announce_hops(&announce) == Some(0) {
            info.direct = true;
        }
        if info.public_key.is_none() {
            info.public_key = Some(public_key);
        }
        if info.direct && info.public_key.is_some() {
            break;
        }
    }
    info
}

fn cached_zero_hop_path(state: &AppState, remote_identity: [u8; 16]) -> bool {
    let lxmf_destination = Destination::hash_from_name_and_identity(
        LXMF_DELIVERY_DESTINATION_NAME,
        Some(&remote_identity),
    );
    let telephony_destination = Destination::hash_from_name_and_identity(
        TELEPHONY_DESTINATION_NAME,
        Some(&remote_identity),
    );
    let Ok(lxmf) = state.lxmf.lock() else {
        return false;
    };
    let Some(mgr) = lxmf.as_ref() else {
        return false;
    };
    [lxmf_destination, telephony_destination]
        .iter()
        .any(|dest| mgr.route_entry(dest).is_some_and(|entry| entry.hops == 0))
}

fn record_rejected_call_attempt(state: &AppState, remote_identity: [u8; 16]) -> u32 {
    let key = hex::encode(remote_identity);
    let now = Instant::now();
    let Ok(mut attempts) = state.lxst_rejected_call_attempts.lock() else {
        return 1;
    };
    let entry = attempts.entry(key).or_insert((0, now));
    if now.duration_since(entry.1) > VOICE_REJECTED_CALL_ATTEMPT_WINDOW {
        *entry = (0, now);
    }
    entry.0 = entry.0.saturating_add(1);
    entry.1 = now;
    entry.0
}

fn clear_rejected_call_attempts(state: &AppState, remote_identity: [u8; 16]) {
    if let Ok(mut attempts) = state.lxst_rejected_call_attempts.lock() {
        attempts.remove(&hex::encode(remote_identity));
    }
}

/// A vanished peer's call lasts until its link goes stale, about two keepalives
/// after its last packet; this names how long that is for each call.
async fn log_call_link_timing(
    control_tx: mpsc::Sender<TelephonyControl>,
    link_id: [u8; 16],
    role: CallRole,
) {
    let link = hex::encode(link_id);
    match lxst_telephony::request_link_timing(&control_tx, link_id).await {
        Ok(Some(timing)) => tracing::info!(
            link_id = %crate::short_id(&link),
            role = role_key(role),
            rtt_ms = timing.rtt.as_millis() as u64,
            keepalive_secs = (timing.keepalive.as_secs_f64() * 10.0).round() / 10.0,
            "LXST call link established"
        ),
        _ => tracing::info!(
            link_id = %crate::short_id(&link),
            role = role_key(role),
            reason = "link_timing_unavailable",
            "LXST call link established"
        ),
    }
}

fn spawn_contacts_only_notice(
    state: Arc<AppState>,
    remote_identity: [u8; 16],
    remote_lxmf_destination: String,
    remote_public_key: Option<[u8; 64]>,
) {
    ratspeak_common::session::spawn(async move {
        request_lxmf_path(&state, &remote_lxmf_destination);
        if let Some(public_key) = remote_public_key {
            cache_remote_lxmf_crypto(&state, &remote_lxmf_destination, public_key);
        }
        let sent = state
            .lxmf
            .lock()
            .ok()
            .and_then(|mut lxmf| {
                lxmf.as_mut().map(|mgr| {
                    mgr.send_ephemeral_opportunistic_message(
                        &remote_lxmf_destination,
                        VOICE_CONTACTS_ONLY_NOTICE,
                        "",
                    )
                })
            })
            .unwrap_or(false);
        if !sent {
            tracing::debug!(
                remote_identity = %crate::short_id(&hex::encode(remote_identity)),
                remote_lxmf_destination = %crate::short_id(&remote_lxmf_destination),
                "could not queue LXMF contacts-only call notice"
            );
        }
    });
}

fn request_lxmf_path(state: &AppState, remote_lxmf_destination: &str) {
    let Some(dest) = hex_to_array16(remote_lxmf_destination) else {
        return;
    };
    if let Some(tx) = transport_sender(state) {
        let _ = tx.try_send(TransportMessage::RequestPath {
            destination_hash: dest,
        });
    }
}

fn cache_remote_lxmf_crypto(state: &AppState, remote_lxmf_destination: &str, public_key: [u8; 64]) {
    if let Ok(mut lxmf) = state.lxmf.lock()
        && let Some(mgr) = lxmf.as_mut()
    {
        mgr.update_remote_identity(remote_lxmf_destination, &public_key);
    }
}

async fn transport_query(
    state: &AppState,
    query: TransportQuery,
) -> Option<TransportQueryResponse> {
    let tx = transport_sender(state)?;
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    tx.send(TransportMessage::Rpc { query, response_tx })
        .await
        .ok()?;
    response_rx.await.ok()
}

fn transport_sender(
    state: &AppState,
) -> Option<mpsc::Sender<rns_transport::messages::TransportMessage>> {
    state
        .rns
        .read()
        .ok()
        .and_then(|rns| rns.as_ref().map(|mgr| mgr.handle.transport_tx.clone()))
}

fn voice_control_tx(state: &AppState) -> Option<mpsc::Sender<TelephonyControl>> {
    state
        .lxst_voice
        .lock()
        .ok()
        .and_then(|voice| voice.as_ref().map(LxstVoiceServiceHandle::control_tx))
}

fn voice_audio_control_tx(state: &AppState) -> Option<mpsc::Sender<VoiceAudioControl>> {
    state
        .lxst_voice
        .lock()
        .ok()
        .and_then(|voice| voice.as_ref().map(LxstVoiceServiceHandle::audio_control_tx))
}

fn voice_runtime_inputs(
    state: &AppState,
) -> VoiceResult<(
    mpsc::Sender<rns_transport::messages::TransportMessage>,
    Identity,
)> {
    let transport_tx = state
        .rns
        .read()
        .map_err(|_| "RNS state lock is poisoned".to_string())?
        .as_ref()
        .map(|mgr| mgr.handle.transport_tx.clone())
        .ok_or_else(|| "RNS is not initialized".to_string())?;

    // Clone is backend-aware: a hardware identity shares its PIV backend, so voice
    // works whenever the session is unlocked (no extractable key required).
    let identity = state
        .lxmf
        .lock()
        .map_err(|_| "LXMF state lock is poisoned".to_string())?
        .as_ref()
        .map(|mgr| mgr.identity.clone())
        .ok_or_else(|| "Active identity is unavailable".to_string())?;

    Ok((transport_tx, identity))
}

async fn drive_voice_events(
    state: Arc<AppState>,
    control_tx: mpsc::Sender<TelephonyControl>,
    mut event_rx: mpsc::Receiver<TelephonyServiceEvent>,
    mut audio_control_rx: mpsc::Receiver<VoiceAudioControl>,
) {
    let mut audio_session: Option<VoiceAudioSession> = None;
    let mut audio_failure: Option<VoiceAudioFailure> = None;
    let mut profile_adaptation = VoiceProfileAdaptation::new();
    let mut latest_snapshot: Option<TelephonyRuntimeSnapshot> = None;
    let mut suppressed_call_links: HashSet<[u8; 16]> = HashSet::new();
    let mut call_log = call_log::CallTracker::default();
    let mut timed_link: Option<[u8; 16]> = None;
    let mut audio_recovery_tick = tokio::time::interval(VOICE_AUDIO_RECOVERY_TICK);
    audio_recovery_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut call_audio_tick = tokio::time::interval(Duration::from_secs(1));
    call_audio_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (opened_tx, mut opened_rx) = mpsc::channel::<OpenedAudio>(2);
    let mut audio_opening = AudioOpening::new(opened_tx);

    loop {
        // The audio ticks run only around a call, so an idle host never wakes for them.
        let call_audio_due = audio_session.is_some()
            || audio_failure.is_some()
            || audio_opening.busy()
            || latest_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.active_call.is_some());
        let event = tokio::select! {
            event = event_rx.recv() => event,
            control = audio_control_rx.recv() => {
                if let Some(control) = control {
                    handle_voice_audio_control(
                        &state,
                        &control_tx,
                        latest_snapshot.as_ref(),
                        &mut audio_session,
                        &mut audio_failure,
                        &mut audio_opening,
                        control,
                    )
                    .await;
                } else {
                    break;
                }
                continue;
            }
            Some(opened) = opened_rx.recv() => {
                install_opened_audio(
                    &state,
                    &control_tx,
                    latest_snapshot.as_ref(),
                    &mut audio_session,
                    &mut audio_failure,
                    &mut audio_opening,
                    opened,
                )
                .await;
                continue;
            }
            _ = audio_recovery_tick.tick(), if call_audio_due => {
                if let Some(snapshot) = latest_snapshot.as_ref() {
                    reconcile_audio_session(
                        &state,
                        &control_tx,
                        snapshot,
                        &mut audio_session,
                        &mut audio_failure,
                        &mut audio_opening,
                    )
                    .await;
                }
                continue;
            }
            _ = call_audio_tick.tick(), if audio_session.is_some() => {
                if let Some(session) = audio_session.as_mut()
                    && session.telemetry.due(Instant::now())
                {
                    session.report_audio(false);
                }
                continue;
            }
        };
        let Some(event) = event else {
            break;
        };
        if let Some(session) = audio_session.as_ref() {
            session.telemetry.record(&event);
        }
        // Voice service tasks are long-lived across Activity capture resets.
        // Fence each received event, rather than pinning the task to the
        // generation in which the service originally started.
        let activity_origin = state.activity_request_fence();
        match event {
            TelephonyServiceEvent::IncomingCall {
                link_id,
                remote_identity,
            } => {
                let policy = evaluate_incoming_call_policy(&state, remote_identity).await;
                if !policy.allowed {
                    suppressed_call_links.insert(link_id);
                    tracing::info!(
                        link_id = %crate::short_id(&hex::encode(link_id)),
                        remote_identity = %crate::short_id(&hex::encode(remote_identity)),
                        reason = policy.reason,
                        rejected_attempts = policy.rejected_attempts,
                        "silently rejecting LXST incoming call"
                    );
                    if policy.send_contacts_only_notice {
                        spawn_contacts_only_notice(
                            Arc::clone(&state),
                            remote_identity,
                            policy.remote_lxmf_destination.clone(),
                            policy.remote_public_key,
                        );
                    }
                    // By its link: the caller may be gone and another call ringing.
                    if control_tx
                        .send(TelephonyControl::HangupExact {
                            expected_link_id: link_id,
                            ring_timeout: false,
                        })
                        .await
                        .is_err()
                    {
                        tracing::warn!(
                            reason = "hangup_failed",
                            "failed to hang up rejected LXST incoming call"
                        );
                    }
                    if policy.auto_blackhole {
                        let blackholed = blackhole_voice_identity(
                            &state,
                            remote_identity,
                            BlackholeReason::RateLimit,
                            Some(VOICE_AUTO_BLACKHOLE_REASON.to_string()),
                        )
                        .await;
                        if blackholed {
                            clear_rejected_call_attempts(&state, remote_identity);
                        }
                    }
                    continue;
                }

                // Reserve capture before stopping a memo. start_recording()
                // checks the flag both outside and inside its lifecycle lock,
                // so an incoming call cannot race a second microphone stream.
                reserve_call_audio(&state);
                if crate::voice_memo::cancel_recording(&state).await.is_err() {
                    tracing::warn!(
                        reason = "voice_memo_handoff_failed",
                        "could not stop voice memo before incoming call"
                    );
                }
                let remote_lxmf_destination = policy.remote_lxmf_destination.clone();
                let incoming = IncomingCall {
                    link_id: hex::encode(link_id),
                    remote_identity: hex::encode(remote_identity),
                    remote_lxmf_destination: remote_lxmf_destination.clone(),
                    remote_name: Some(call_name(&state, &remote_lxmf_destination)),
                };
                state.emit::<events::Attention>(&call_attention(
                    &state,
                    &remote_lxmf_destination,
                    link_id,
                ));
                state.emit::<events::VoiceIncomingCall>(&incoming);
                call_log.ringing(&state, link_id, remote_lxmf_destination.clone());
                emit_call_event(&state, CallEvent::Incoming(incoming));
                record_lxst_activity(
                    &state,
                    activity_origin,
                    LxstTransition::IncomingRinging {
                        peer: ActivityIdentityHash::new(remote_identity),
                        link: ActivityLinkId::new(link_id),
                    },
                );
            }
            TelephonyServiceEvent::OutgoingCallPending { remote_identity } => {
                dial_request(&state).take_if(|dialled| *dialled == remote_identity);
                state.voice_hangup_requested.store(false, Ordering::SeqCst);
                call_log.dialling(&state, lxmf_destination_for_identity(remote_identity));
                emit_call_event(
                    &state,
                    CallEvent::OutgoingPending {
                        remote_identity: hex::encode(remote_identity),
                        remote_lxmf_destination: lxmf_destination_for_identity(remote_identity),
                    },
                );
                record_lxst_activity(
                    &state,
                    activity_origin,
                    LxstTransition::PathPending {
                        peer: ActivityIdentityHash::new(remote_identity),
                    },
                );
            }
            TelephonyServiceEvent::OutgoingCallStarted {
                link_id,
                remote_identity,
            } => {
                call_log.linked(
                    &state,
                    link_id,
                    lxmf_destination_for_identity(remote_identity),
                );
                emit_call_event(
                    &state,
                    CallEvent::Outgoing {
                        link_id: hex::encode(link_id),
                        remote_identity: hex::encode(remote_identity),
                        remote_lxmf_destination: lxmf_destination_for_identity(remote_identity),
                    },
                );
                record_lxst_activity(
                    &state,
                    activity_origin,
                    LxstTransition::LinkRequested {
                        peer: ActivityIdentityHash::new(remote_identity),
                        link: ActivityLinkId::new(link_id),
                    },
                );
            }
            TelephonyServiceEvent::OutgoingCallFailed {
                remote_identity,
                message,
            } => {
                state.voice_hangup_requested.store(false, Ordering::SeqCst);
                release_call_audio(&state);
                forget_call(&state);
                call_log.failed(&state, &lxmf_destination_for_identity(remote_identity));
                emit_call_event(
                    &state,
                    CallEvent::OutgoingFailed {
                        remote_identity: hex::encode(remote_identity),
                        remote_lxmf_destination: lxmf_destination_for_identity(remote_identity),
                        message: message.clone(),
                    },
                );
                record_lxst_activity(
                    &state,
                    activity_origin,
                    LxstTransition::Failed {
                        peer: Some(ActivityIdentityHash::new(remote_identity)),
                        link: None,
                        // The upstream event deliberately carries only prose,
                        // and can represent cancellation, discovery, or link
                        // setup failures. Do not infer a specific cause from
                        // that human-authored text.
                        reason: LxstCallReason::ServiceError,
                    },
                );
            }
            TelephonyServiceEvent::CallTerminated { link_id, reason } => {
                if suppressed_call_links.remove(&link_id) {
                    continue;
                }
                call_log.ended(&state, link_id);
                release_call_audio(&state);
                audio_opening.cancel();
                stop_audio_session(audio_session.take(), &control_tx).await;
                forget_call(&state);
                audio_failure = None;
                profile_adaptation.reset();
                latest_snapshot = None;
                if let Ok(mut persisted) = state.voice_call_snapshot.lock() {
                    *persisted = None;
                }
                emit_call_event(
                    &state,
                    CallEvent::Terminated {
                        link_id: hex::encode(link_id),
                        reason: reason.map(status_key).map(str::to_string),
                    },
                );
                let transition = lxst_call_termination_transition(link_id, reason);
                record_lxst_activity(&state, activity_origin, transition);
            }
            TelephonyServiceEvent::Snapshot(snapshot) => {
                if snapshot
                    .active_call
                    .as_ref()
                    .is_some_and(|active| suppressed_call_links.contains(&active.link_id))
                {
                    latest_snapshot = Some(snapshot);
                    continue;
                }
                latest_snapshot = Some(snapshot.clone());
                if let Some(active) = snapshot
                    .active_call
                    .as_ref()
                    .filter(|active| active.status == SignallingStatus::Established)
                {
                    call_log.answered(active.link_id);
                    if timed_link.replace(active.link_id) != Some(active.link_id) {
                        ratspeak_common::session::spawn(log_call_link_timing(
                            control_tx.clone(),
                            active.link_id,
                            active.role,
                        ));
                    }
                }
                maybe_adapt_voice_profile(&state, &control_tx, &snapshot, &mut profile_adaptation)
                    .await;
                if profile_switch_pending(&profile_adaptation, &snapshot) {
                    audio_opening.cancel();
                    stop_audio_session(audio_session.take(), &control_tx).await;
                    audio_failure = None;
                } else {
                    reconcile_audio_session(
                        &state,
                        &control_tx,
                        &snapshot,
                        &mut audio_session,
                        &mut audio_failure,
                        &mut audio_opening,
                    )
                    .await;
                }
                emit_snapshot(&state, &snapshot, audio_session.as_ref());
            }
            TelephonyServiceEvent::OpusTransmitStreamStarted { link_id, profile }
            | TelephonyServiceEvent::AudioTransmitStreamStarted { link_id, profile } => {
                emit_media_state(&state, CallEvent::MicStarted, link_id, profile, None);
            }
            TelephonyServiceEvent::OpusTransmitStreamStopped {
                link_id,
                profile,
                reason,
            }
            | TelephonyServiceEvent::AudioTransmitStreamStopped {
                link_id,
                profile,
                reason,
            } => {
                emit_media_state(
                    &state,
                    CallEvent::MicStopped,
                    link_id,
                    profile,
                    Some(format!("{reason:?}")),
                );
            }
            TelephonyServiceEvent::OpusReceiveStreamStarted { link_id, profile }
            | TelephonyServiceEvent::AudioReceiveStreamStarted { link_id, profile } => {
                emit_media_state(&state, CallEvent::SpeakerStarted, link_id, profile, None);
            }
            TelephonyServiceEvent::OpusReceiveStreamStopped {
                link_id,
                profile,
                reason,
            }
            | TelephonyServiceEvent::AudioReceiveStreamStopped {
                link_id,
                profile,
                reason,
            } => {
                emit_media_state(
                    &state,
                    CallEvent::SpeakerStopped,
                    link_id,
                    profile,
                    Some(format!("{reason:?}")),
                );
            }
            TelephonyServiceEvent::OpusReceiveStreamFrames {
                link_id,
                profile,
                frames,
                dropped,
            }
            | TelephonyServiceEvent::AudioReceiveStreamFrames {
                link_id,
                profile,
                frames,
                dropped,
            } => {
                profile_adaptation.record_receive(link_id, dropped);
                if let Some(snapshot) = latest_snapshot.as_ref() {
                    maybe_adapt_voice_profile(
                        &state,
                        &control_tx,
                        snapshot,
                        &mut profile_adaptation,
                    )
                    .await;
                }
                emit_call_event(
                    &state,
                    CallEvent::SpeakerFrames {
                        link_id: hex::encode(link_id),
                        profile: profile_key(profile).to_string(),
                        frames,
                        dropped,
                    },
                );
            }
            TelephonyServiceEvent::Error { message } if found_nothing_to_do(&message) => {
                tracing::info!(%message, "LXST control found nothing to do; not shown");
                // A hang-up that met no call still ends what an app shows.
                if message == lxst_telephony::Error::NoActiveCall.to_string()
                    && state.voice_hangup_requested.swap(false, Ordering::SeqCst)
                {
                    let no_call = TelephonyRuntimeSnapshot {
                        external_busy: state.voice_external_busy.load(Ordering::SeqCst),
                        pending_link_count: latest_snapshot
                            .as_ref()
                            .map_or(0, |snapshot| snapshot.pending_link_count),
                        active_call: None,
                    };
                    emit_snapshot(&state, &no_call, None);
                    latest_snapshot = Some(no_call);
                }
            }
            TelephonyServiceEvent::Error { message } => {
                if let Some(remote_identity) = refused_dial(&state, &message) {
                    tracing::info!(%message, "LXST refused a dial");
                    if latest_snapshot
                        .as_ref()
                        .is_none_or(|snapshot| snapshot.active_call.is_none())
                    {
                        release_call_audio(&state);
                    }
                    emit_call_event(
                        &state,
                        CallEvent::OutgoingFailed {
                            remote_identity: hex::encode(remote_identity),
                            remote_lxmf_destination: lxmf_destination_for_identity(remote_identity),
                            message,
                        },
                    );
                    record_lxst_activity(
                        &state,
                        activity_origin,
                        LxstTransition::Failed {
                            peer: Some(ActivityIdentityHash::new(remote_identity)),
                            link: None,
                            reason: LxstCallReason::ServiceError,
                        },
                    );
                    continue;
                }
                tracing::info!(%message, "LXST call error");
                emit_call_event(
                    &state,
                    CallEvent::Error {
                        message: message.clone(),
                    },
                );
                record_lxst_activity(
                    &state,
                    activity_origin,
                    LxstTransition::ServiceFailed {
                        reason: LxstCallReason::ServiceError,
                    },
                );
            }
            TelephonyServiceEvent::MediaSent { .. } => {
                if let Some(snapshot) = latest_snapshot.as_ref() {
                    maybe_adapt_voice_profile(
                        &state,
                        &control_tx,
                        snapshot,
                        &mut profile_adaptation,
                    )
                    .await;
                }
            }
            TelephonyServiceEvent::Stopped => {
                release_call_audio(&state);
                audio_opening.cancel();
                stop_audio_session(audio_session.take(), &control_tx).await;
                forget_call(&state);
                profile_adaptation.reset();
                if let Ok(mut persisted) = state.voice_call_snapshot.lock() {
                    *persisted = None;
                }
                emit_call_event(
                    &state,
                    CallEvent::Service {
                        enabled: true,
                        running: false,
                    },
                );
                break;
            }
            TelephonyServiceEvent::MediaReceived { .. }
            | TelephonyServiceEvent::OpusFramesReceived { .. }
            | TelephonyServiceEvent::AudioFramesReceived { .. }
            | TelephonyServiceEvent::Drive(_) => {}
        }
    }

    ptt::clear();
    release_call_audio(&state);
    audio_opening.cancel();
    stop_audio_session(audio_session.take(), &control_tx).await;
    forget_call(&state);
}

async fn handle_voice_audio_control(
    state: &AppState,
    control_tx: &mpsc::Sender<TelephonyControl>,
    latest_snapshot: Option<&TelephonyRuntimeSnapshot>,
    audio_session: &mut Option<VoiceAudioSession>,
    audio_failure: &mut Option<VoiceAudioFailure>,
    opening: &mut AudioOpening,
    control: VoiceAudioControl,
) {
    match control {
        VoiceAudioControl::RestartSpeaker { speakerphone } => {
            let Some(snapshot) = latest_snapshot else {
                return;
            };
            let Some(active) = snapshot.active_call.as_ref() else {
                return;
            };
            if active.status != SignallingStatus::Established {
                return;
            }

            if let Some(session) = audio_session.as_mut() {
                let (had_microphone, had_speaker) = session.release_streams(control_tx).await;
                opening.begin(
                    session.link_id,
                    session.profile,
                    AudioPurpose::Restart {
                        speakerphone,
                        had_microphone,
                        had_speaker,
                    },
                    AudioSides::BOTH,
                );
            } else {
                *audio_failure = None;
                reconcile_audio_session(
                    state,
                    control_tx,
                    snapshot,
                    audio_session,
                    audio_failure,
                    opening,
                )
                .await;
                emit_snapshot(state, snapshot, audio_session.as_ref());
            }
        }
    }
}

/// The established call's link and profile.
fn established_call(snapshot: &TelephonyRuntimeSnapshot) -> Option<([u8; 16], Profile)> {
    snapshot
        .active_call
        .as_ref()
        .filter(|active| active.status == SignallingStatus::Established)
        .map(|active| (active.link_id, active.profile.unwrap_or(Profile::DEFAULT)))
}

async fn reconcile_audio_session(
    state: &AppState,
    control_tx: &mpsc::Sender<TelephonyControl>,
    snapshot: &TelephonyRuntimeSnapshot,
    audio_session: &mut Option<VoiceAudioSession>,
    audio_failure: &mut Option<VoiceAudioFailure>,
    opening: &mut AudioOpening,
) {
    let Some(active) = snapshot.active_call.as_ref() else {
        ptt::clear();
        opening.cancel();
        stop_audio_session(audio_session.take(), control_tx).await;
        *audio_failure = None;
        return;
    };

    if active.status != SignallingStatus::Established {
        opening.cancel();
        stop_audio_session(audio_session.take(), control_tx).await;
        *audio_failure = None;
        return;
    }

    let profile = active.profile.unwrap_or(Profile::DEFAULT);
    if !ptt::supported(profile) {
        emit_call_event(
            state,
            CallEvent::Error {
                message: "This voice codec is unavailable; native Codec2 1600/3200 and Opus are supported".to_string(),
            },
        );
        let _ = control_tx
            .send(TelephonyControl::HangupExact {
                expected_link_id: active.link_id,
                ring_timeout: false,
            })
            .await;
        return;
    }
    if let Some(ceiling) = ptt::sync(active.link_id, profile) {
        let _ = control_tx
            .send(TelephonyControl::SwitchProfile { profile: ceiling })
            .await;
        return;
    }

    let current_matches = audio_session
        .as_ref()
        .is_some_and(|session| session.link_id == active.link_id && session.profile == profile);
    if current_matches {
        if let Some(session) = audio_session.as_ref()
            && !opening.busy()
        {
            let sides = session.missing_sides_due(Instant::now());
            if sides.any() {
                opening.begin(active.link_id, profile, AudioPurpose::Recover, sides);
            }
        }
        return;
    }

    if opening.pending_for(active.link_id, profile) {
        return;
    }
    if let Some(failure) = audio_failure
        .as_ref()
        .filter(|failure| failure.matches(active.link_id, profile))
        && !failure.ready_to_retry(Instant::now())
    {
        return;
    }

    stop_audio_session(audio_session.take(), control_tx).await;
    opening.begin(
        active.link_id,
        profile,
        AudioPurpose::Start,
        AudioSides::BOTH,
    );
}

/// Takes up devices an open brought, if the call they were opened for is still
/// the established one; anything else closes them again.
async fn install_opened_audio(
    state: &AppState,
    control_tx: &mpsc::Sender<TelephonyControl>,
    latest_snapshot: Option<&TelephonyRuntimeSnapshot>,
    audio_session: &mut Option<VoiceAudioSession>,
    audio_failure: &mut Option<VoiceAudioFailure>,
    opening: &mut AudioOpening,
    opened: OpenedAudio,
) {
    if !opening.accept(&opened) {
        return;
    }
    let Some(snapshot) = latest_snapshot else {
        return;
    };
    if established_call(snapshot) != Some((opened.link_id, opened.profile)) {
        return;
    }
    let OpenedAudio {
        link_id,
        profile,
        purpose,
        devices,
        ..
    } = opened;
    let session = audio_session
        .as_mut()
        .filter(|session| session.link_id == link_id && session.profile == profile);
    match purpose {
        AudioPurpose::Start => {
            start_audio_session(
                state,
                control_tx,
                link_id,
                profile,
                devices,
                audio_session,
                audio_failure,
            )
            .await;
        }
        AudioPurpose::Recover => {
            let Some(session) = session else {
                return;
            };
            let (recovered, failures) = session.adopt(devices, control_tx).await;
            if !failures.is_empty() {
                tracing::warn!(
                    link_id = %crate::short_id(&hex::encode(link_id)),
                    profile = profile_key(profile),
                    reason = "stream_start_failed",
                    "LXST audio recovery failed"
                );
            }
            if recovered {
                tracing::info!(
                    link_id = %crate::short_id(&hex::encode(link_id)),
                    profile = profile_key(profile),
                    microphone = session.microphone,
                    speaker = session.speaker,
                    "recovered LXST native audio"
                );
                if session.microphone && session.speaker {
                    session.warnings.clear();
                }
                emit_audio_session_state(state, "recovered", session);
            }
        }
        AudioPurpose::Restart {
            speakerphone,
            had_microphone,
            had_speaker,
        } => {
            let Some(session) = session else {
                return;
            };
            let (_, failures) = session.adopt(devices, control_tx).await;
            let lost = (had_microphone && !session.microphone) || (had_speaker && !session.speaker);
            let detail = failures.join("; ");
            session.warnings.extend(failures);
            let audio = if lost {
                let message = if detail.is_empty() {
                    "Failed to restart LXST audio route".to_string()
                } else {
                    format!("Failed to restart LXST audio route: {detail}")
                };
                AudioState {
                    speakerphone: Some(speakerphone),
                    warnings: vec![message],
                    ..session_audio_state("speaker_restart_failed", session)
                }
            } else {
                AudioState {
                    speakerphone: Some(speakerphone),
                    ..session_audio_state("restarted", session)
                }
            };
            emit_call_event(state, CallEvent::Audio(audio));
        }
    }
    emit_snapshot(state, snapshot, audio_session.as_ref());
}

async fn start_audio_session(
    state: &AppState,
    control_tx: &mpsc::Sender<TelephonyControl>,
    link_id: [u8; 16],
    profile: Profile,
    devices: OpenedCallAudio,
    audio_session: &mut Option<VoiceAudioSession>,
    audio_failure: &mut Option<VoiceAudioFailure>,
) {
    stop_audio_session(audio_session.take(), control_tx).await;
    match VoiceAudioSession::start(
        &state.audio_devices,
        link_id,
        profile,
        devices,
        control_tx.clone(),
        Arc::clone(&state.call_audio),
    )
    .await
    {
        Ok(session) => {
            let microphone = session.microphone;
            let speaker = session.speaker;
            let warnings = session.warnings.clone();
            tracing::info!(
                link_id = %crate::short_id(&hex::encode(link_id)),
                profile = profile_key(profile),
                microphone,
                speaker,
                "started LXST native audio"
            );
            *audio_session = Some(session);
            *audio_failure = None;
            emit_call_event(
                state,
                CallEvent::Audio(AudioState {
                    state: "started".to_string(),
                    link_id: hex::encode(link_id),
                    profile: profile_key(profile).to_string(),
                    running: microphone || speaker,
                    microphone,
                    microphone_muted: microphone_muted(),
                    speaker,
                    speakerphone: None,
                    warnings,
                }),
            );
        }
        Err(message) => {
            let attempts = audio_failure
                .as_ref()
                .filter(|failure| failure.matches(link_id, profile))
                .map(|failure| failure.attempts.saturating_add(1))
                .unwrap_or(1);
            let first_failure = attempts == 1;
            *audio_failure = Some(VoiceAudioFailure {
                link_id,
                profile,
                attempts,
                next_retry_at: Instant::now() + audio_recovery_delay(attempts - 1),
            });
            if first_failure {
                emit_call_event(
                    state,
                    CallEvent::Audio(AudioState {
                        state: "recovering".to_string(),
                        link_id: hex::encode(link_id),
                        profile: profile_key(profile).to_string(),
                        running: false,
                        microphone: false,
                        microphone_muted: microphone_muted(),
                        speaker: false,
                        speakerphone: None,
                        warnings: vec![message],
                    }),
                );
            } else {
                tracing::warn!(
                    link_id = %crate::short_id(&hex::encode(link_id)),
                    profile = profile_key(profile),
                    attempts,
                    reason = "full_session_start_failed",
                    "LXST native audio recovery failed"
                );
            }
        }
    }
}

async fn maybe_adapt_voice_profile(
    state: &AppState,
    control_tx: &mpsc::Sender<TelephonyControl>,
    snapshot: &TelephonyRuntimeSnapshot,
    adaptation: &mut VoiceProfileAdaptation,
) -> bool {
    let Some(active) = snapshot.active_call.as_ref() else {
        adaptation.reset();
        return false;
    };

    if active.status != SignallingStatus::Established {
        adaptation.reset_for_link(active.link_id);
        return false;
    }

    let current = active.profile.unwrap_or(Profile::DEFAULT);
    let Some(next) = adaptation.next_profile(active.link_id, current) else {
        return false;
    };

    if control_tx
        .send(TelephonyControl::SwitchProfile { profile: next })
        .await
        .is_ok()
    {
        tracing::info!(
            link_id = %crate::short_id(&hex::encode(active.link_id)),
            from = profile_key(current),
            to = profile_key(next),
            "switching LXST voice profile"
        );
        adaptation.mark_switch(next);
        emit_call_event(
            state,
            CallEvent::ProfileAdaptation {
                link_id: hex::encode(active.link_id),
                from: profile_key(current).to_string(),
                to: profile_key(next).to_string(),
            },
        );
        true
    } else {
        false
    }
}

fn profile_switch_pending(
    adaptation: &VoiceProfileAdaptation,
    snapshot: &TelephonyRuntimeSnapshot,
) -> bool {
    snapshot.active_call.as_ref().is_some_and(|active| {
        let current = active.profile.unwrap_or(Profile::DEFAULT);
        active.status == SignallingStatus::Established
            && adaptation.pending_switch(active.link_id, current)
    })
}

async fn stop_audio_session(
    session: Option<VoiceAudioSession>,
    control_tx: &mpsc::Sender<TelephonyControl>,
) {
    if let Some(session) = session {
        if session.microphone {
            let _ = control_tx.send(TelephonyControl::StopAudioStream).await;
        }
        if session.speaker {
            let _ = control_tx
                .send(TelephonyControl::StopAudioReceiveStream)
                .await;
        }
        drop(session);
    }
}

fn emit_snapshot(
    state: &AppState,
    snapshot: &TelephonyRuntimeSnapshot,
    audio: Option<&VoiceAudioSession>,
) {
    let payload = CallSnapshot {
        external_busy: snapshot.external_busy,
        pending_link_count: snapshot.pending_link_count,
        audio: audio.map(|session| CallAudio {
            link_id: hex::encode(session.link_id),
            profile: profile_key(session.profile).to_string(),
            running: session.running(),
            microphone: session.microphone,
            microphone_muted: microphone_muted(),
            speaker: session.speaker,
        }),
        active_call: snapshot
            .active_call
            .as_ref()
            .map(|active| active_call(state, active)),
    };
    state.emit::<events::VoiceCallUpdate>(&CallUpdate::Snapshot(payload.clone()));
    if let Ok(mut persisted) = state.voice_call_snapshot.lock() {
        *persisted = Some(payload);
    }
}

fn emit_call_event(state: &AppState, event: CallEvent) {
    state.emit::<events::VoiceCallUpdate>(&CallUpdate::Event(event));
}

fn emit_audio_session_state(state: &AppState, state_key: &str, session: &VoiceAudioSession) {
    emit_call_event(
        state,
        CallEvent::Audio(session_audio_state(state_key, session)),
    );
}

fn session_audio_state(state_key: &str, session: &VoiceAudioSession) -> AudioState {
    AudioState {
        state: state_key.to_string(),
        link_id: hex::encode(session.link_id),
        profile: profile_key(session.profile).to_string(),
        running: session.running(),
        microphone: session.microphone,
        microphone_muted: microphone_muted(),
        speaker: session.speaker,
        speakerphone: None,
        warnings: session.warnings.clone(),
    }
}

fn active_call(state: &AppState, active: &ActiveCallSnapshot) -> ActiveCall {
    let remote_lxmf_destination = lxmf_destination_for_identity(active.remote_identity);
    ActiveCall {
        link_id: hex::encode(active.link_id),
        remote_identity: hex::encode(active.remote_identity),
        remote_name: Some(call_name(state, &remote_lxmf_destination)),
        remote_lxmf_destination,
        role: role_key(active.role).to_string(),
        status: status_key(active.status).to_string(),
        profile: active
            .profile
            .map(|profile| profile_key(profile).to_string()),
        push_to_talk: active.profile.is_some_and(ptt::constrained),
        ptt_input_serial: ptt::gate(active.link_id)
            .map(|gate| gate.serial())
            .unwrap_or(0),
        answered: active.answered,
    }
}

fn record_lxst_activity(
    state: &AppState,
    origin: ActivityRequestFence,
    transition: LxstTransition,
) {
    let _ = state.activity.record_event_fenced(
        || state.is_current_activity_origin_fence(origin),
        || Ok(producer::lxst_activity(transition)),
    );
}

fn activity_call_reason(status: SignallingStatus) -> LxstCallReason {
    match status {
        SignallingStatus::Busy => LxstCallReason::Busy,
        SignallingStatus::Rejected => LxstCallReason::Rejected,
        SignallingStatus::Calling => LxstCallReason::Calling,
        SignallingStatus::Available => LxstCallReason::Available,
        SignallingStatus::Ringing => LxstCallReason::Ringing,
        SignallingStatus::Connecting => LxstCallReason::Connecting,
        SignallingStatus::Established => LxstCallReason::Established,
    }
}

fn lxst_call_termination_transition(
    link_id: [u8; 16],
    reason: Option<SignallingStatus>,
) -> LxstTransition {
    let link = ActivityLinkId::new(link_id);
    match reason {
        None => LxstTransition::Ended { link },
        Some(SignallingStatus::Rejected) => LxstTransition::Rejected { link },
        Some(status) => LxstTransition::Failed {
            peer: None,
            link: Some(link),
            reason: activity_call_reason(status),
        },
    }
}

fn lxmf_destination_for_identity(identity_hash: [u8; 16]) -> String {
    hex::encode(Destination::hash_from_name_and_identity(
        LXMF_DELIVERY_DESTINATION_NAME,
        Some(&identity_hash),
    ))
}

fn emit_media_state(
    state: &AppState,
    event: fn(MediaStream) -> CallEvent,
    link_id: [u8; 16],
    profile: Profile,
    reason: Option<String>,
) {
    emit_call_event(
        state,
        event(MediaStream {
            link_id: hex::encode(link_id),
            profile: profile_key(profile).to_string(),
            reason,
        }),
    );
}

struct VoiceProfileAdaptation {
    link_id: Option<[u8; 16]>,
    stable_since: Option<Instant>,
    last_switch_at: Option<Instant>,
    current_profile: Option<Profile>,
    requested_profile: Option<Profile>,
    upgrade_blocked_until: Option<Instant>,
    dropped_since_switch: usize,
}

impl VoiceProfileAdaptation {
    fn new() -> Self {
        Self {
            link_id: None,
            stable_since: None,
            last_switch_at: None,
            current_profile: None,
            requested_profile: None,
            upgrade_blocked_until: None,
            dropped_since_switch: 0,
        }
    }

    fn reset(&mut self) {
        self.link_id = None;
        self.stable_since = None;
        self.last_switch_at = None;
        self.current_profile = None;
        self.requested_profile = None;
        self.upgrade_blocked_until = None;
        self.dropped_since_switch = 0;
    }

    fn reset_for_link(&mut self, link_id: [u8; 16]) {
        if self.link_id == Some(link_id) {
            self.stable_since = None;
            self.current_profile = None;
            self.requested_profile = None;
            self.upgrade_blocked_until = None;
            self.dropped_since_switch = 0;
        } else {
            self.reset();
        }
    }

    fn record_receive(&mut self, link_id: [u8; 16], dropped: usize) {
        if self.link_id == Some(link_id) {
            self.dropped_since_switch = self.dropped_since_switch.saturating_add(dropped);
        }
    }

    fn pending_switch(&self, link_id: [u8; 16], current: Profile) -> bool {
        self.link_id == Some(link_id)
            && self
                .requested_profile
                .is_some_and(|requested| requested != current)
    }

    fn next_profile(&mut self, link_id: [u8; 16], current: Profile) -> Option<Profile> {
        if !is_adaptive_opus_quality_profile(current) {
            self.reset_for_link(link_id);
            return None;
        }

        let now = Instant::now();
        if self.link_id == Some(link_id)
            && let Some(requested) = self.requested_profile
        {
            if current == requested {
                self.requested_profile = None;
            } else {
                return None;
            }
        }

        self.sync(link_id, current, now);

        if self.dropped_since_switch >= VOICE_PROFILE_DROPPED_FRAME_THRESHOLD
            && self.can_switch(now, VOICE_PROFILE_DOWNGRADE_COOLDOWN)
            && let Some(profile) = lower_quality_profile(current)
        {
            self.upgrade_blocked_until = Some(
                now.checked_add(VOICE_PROFILE_UPGRADE_LOCKOUT_AFTER_DOWNGRADE)
                    .unwrap_or(now),
            );
            return Some(profile);
        }

        if self.dropped_since_switch > 0
            || !self.can_switch(now, VOICE_PROFILE_SWITCH_COOLDOWN)
            || self
                .upgrade_blocked_until
                .is_some_and(|blocked_until| now < blocked_until)
        {
            return None;
        }

        let stable_for = self
            .stable_since
            .map(|stable_since| now.saturating_duration_since(stable_since))
            .unwrap_or_default();

        match current {
            Profile::QualityMedium if stable_for >= VOICE_PROFILE_UPGRADE_AFTER => {
                Some(Profile::QualityHigh)
            }
            _ => None,
        }
    }

    fn mark_switch(&mut self, profile: Profile) {
        let now = Instant::now();
        self.current_profile = Some(profile);
        self.requested_profile = Some(profile);
        self.stable_since = Some(now);
        self.last_switch_at = Some(now);
        self.dropped_since_switch = 0;
    }

    fn sync(&mut self, link_id: [u8; 16], profile: Profile, now: Instant) {
        if self.link_id != Some(link_id) {
            self.link_id = Some(link_id);
            self.stable_since = Some(now);
            self.current_profile = Some(profile);
            self.requested_profile = None;
            self.upgrade_blocked_until = None;
            self.dropped_since_switch = 0;
            return;
        }

        if self.current_profile != Some(profile) {
            self.current_profile = Some(profile);
            self.requested_profile = None;
            self.stable_since = Some(now);
            self.dropped_since_switch = 0;
        } else if self.stable_since.is_none() {
            self.stable_since = Some(now);
        }
    }

    fn can_switch(&self, now: Instant, cooldown: Duration) -> bool {
        self.last_switch_at
            .map(|last_switch_at| now.saturating_duration_since(last_switch_at) >= cooldown)
            .unwrap_or(true)
    }
}

fn is_adaptive_opus_quality_profile(profile: Profile) -> bool {
    matches!(
        profile,
        Profile::QualityMedium | Profile::QualityHigh | Profile::QualityMax
    )
}

fn lower_quality_profile(profile: Profile) -> Option<Profile> {
    match profile {
        Profile::QualityMax => Some(Profile::QualityHigh),
        Profile::QualityHigh => Some(Profile::QualityMedium),
        _ => None,
    }
}

fn role_key(role: CallRole) -> &'static str {
    match role {
        CallRole::Incoming => "incoming",
        CallRole::Outgoing => "outgoing",
    }
}

fn status_key(status: SignallingStatus) -> &'static str {
    match status {
        SignallingStatus::Busy => "busy",
        SignallingStatus::Rejected => "rejected",
        SignallingStatus::Calling => "calling",
        SignallingStatus::Available => "available",
        SignallingStatus::Ringing => "ringing",
        SignallingStatus::Connecting => "connecting",
        SignallingStatus::Established => "established",
    }
}

fn profile_key(profile: Profile) -> &'static str {
    match profile {
        Profile::BandwidthUltraLow => "bandwidth_ultra_low",
        Profile::BandwidthVeryLow => "bandwidth_very_low",
        Profile::BandwidthLow => "bandwidth_low",
        Profile::QualityMedium => "quality_medium",
        Profile::QualityHigh => "quality_high",
        Profile::QualityMax => "quality_max",
        Profile::LatencyUltraLow => "latency_ultra_low",
        Profile::LatencyLow => "latency_low",
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct VoiceAudioSession {
    link_id: [u8; 16],
    profile: Profile,
    microphone: bool,
    speaker: bool,
    warnings: Vec<String>,
    microphone_retry_attempts: u32,
    speaker_retry_attempts: u32,
    next_microphone_retry_at: Option<Instant>,
    next_speaker_retry_at: Option<Instant>,
    _input_stream: Option<host_audio::HostStream>,
    _output_stream: Option<host_audio::HostStream>,
    sink_task: Option<JoinHandle<()>>,
    call_audio_session: PlatformCallAudioSession,
    _platform_audio_session: PlatformVoiceAudioSession,
    telemetry: call_stats::CallTelemetry,
}

/// The attached device carries both directions; it comes and goes on its own.
#[cfg(any(target_os = "android", target_os = "ios"))]
struct VoiceAudioSession {
    link_id: [u8; 16],
    profile: Profile,
    microphone: bool,
    speaker: bool,
    warnings: Vec<String>,
    telemetry: call_stats::CallTelemetry,
    device: remote::CallAudio,
}

/// No host keeps a platform audio session: the attached app holds its own.
pub(crate) struct PlatformVoiceAudioSession;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn start_platform_voice_audio_session() -> VoiceResult<PlatformVoiceAudioSession> {
    Ok(PlatformVoiceAudioSession)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_platform_voice_memo_audio_session(
    session_token: &str,
) -> VoiceResult<PlatformVoiceAudioSession> {
    let _ = session_token;
    start_platform_voice_audio_session()
}

pub(crate) struct PlatformVoiceMemoPlaybackSession;

pub(crate) fn start_platform_voice_memo_playback_session(
    lease_id: u64,
) -> VoiceResult<PlatformVoiceMemoPlaybackSession> {
    let _ = lease_id;
    Ok(PlatformVoiceMemoPlaybackSession)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct PlatformCallAudioSession;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl PlatformCallAudioSession {
    fn start(_link_id: [u8; 16]) -> VoiceResult<Self> {
        Ok(Self)
    }

    fn promote_capture(&mut self) -> VoiceResult<()> {
        Ok(())
    }

    fn demote_capture(&mut self) -> bool {
        true
    }
}

struct VoiceAudioFailure {
    link_id: [u8; 16],
    profile: Profile,
    attempts: u32,
    next_retry_at: Instant,
}

impl VoiceAudioFailure {
    fn matches(&self, link_id: [u8; 16], profile: Profile) -> bool {
        self.link_id == link_id && self.profile == profile
    }

    fn ready_to_retry(&self, now: Instant) -> bool {
        now >= self.next_retry_at
    }
}

fn audio_recovery_delay(attempts: u32) -> Duration {
    let shift = attempts.min(4);
    let factor = 1u32 << shift;
    (VOICE_AUDIO_RECOVERY_INITIAL_DELAY * factor).min(VOICE_AUDIO_RECOVERY_MAX_DELAY)
}

impl VoiceAudioSession {
    fn running(&self) -> bool {
        self.microphone || self.speaker
    }

    /// Logs the call audio summary and keeps it for the tunnel's memory log.
    fn report_audio(&mut self, ended: bool) {
        let device = self.device_side();
        self.telemetry.report(Instant::now(), ended, device);
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn device_side(&self) -> Option<call_stats::DeviceSide> {
        Some(self.device.side())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn device_side(&self) -> Option<call_stats::DeviceSide> {
        None
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl Drop for VoiceAudioSession {
    fn drop(&mut self) {
        self.report_audio(true);
    }
}

/// Which of a call's directions to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AudioSides {
    microphone: bool,
    speaker: bool,
}

impl AudioSides {
    const BOTH: Self = Self {
        microphone: true,
        speaker: true,
    };

    fn any(self) -> bool {
        self.microphone || self.speaker
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioPurpose {
    Start,
    Recover,
    Restart {
        speakerphone: bool,
        had_microphone: bool,
        had_speaker: bool,
    },
}

/// A call's devices opening off the call actor: the actor goes on with
/// signalling, hang-up and answer included, and takes them up when they come.
struct AudioOpening {
    tx: mpsc::Sender<OpenedAudio>,
    pending: Option<PendingAudioOpen>,
    serial: u64,
}

struct PendingAudioOpen {
    serial: u64,
    link_id: [u8; 16],
    profile: Profile,
    task: JoinHandle<()>,
}

struct OpenedAudio {
    serial: u64,
    link_id: [u8; 16],
    profile: Profile,
    purpose: AudioPurpose,
    devices: OpenedCallAudio,
}

impl AudioOpening {
    fn new(tx: mpsc::Sender<OpenedAudio>) -> Self {
        Self {
            tx,
            pending: None,
            serial: 0,
        }
    }

    fn begin(
        &mut self,
        link_id: [u8; 16],
        profile: Profile,
        purpose: AudioPurpose,
        sides: AudioSides,
    ) {
        self.cancel();
        self.serial += 1;
        let serial = self.serial;
        let tx = self.tx.clone();
        let task = ratspeak_common::session::spawn(async move {
            let devices = open_call_audio(profile, sides).await;
            let _ = tx
                .send(OpenedAudio {
                    serial,
                    link_id,
                    profile,
                    purpose,
                    devices,
                })
                .await;
        });
        self.pending = Some(PendingAudioOpen {
            serial,
            link_id,
            profile,
            task,
        });
    }

    /// Drops the open in flight; what its devices opened late closes again.
    fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.task.abort();
        }
    }

    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn pending_for(&self, link_id: [u8; 16], profile: Profile) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.link_id == link_id && pending.profile == profile)
    }

    /// Whether `opened` is the open still wanted, which it then ends.
    fn accept(&mut self, opened: &OpenedAudio) -> bool {
        let wanted = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.serial == opened.serial);
        if wanted {
            self.pending = None;
        }
        wanted
    }
}

impl Drop for AudioOpening {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The attached device opens its own streams.
#[cfg(any(target_os = "android", target_os = "ios"))]
struct OpenedCallAudio;

#[cfg(any(target_os = "android", target_os = "ios"))]
async fn open_call_audio(_profile: Profile, _sides: AudioSides) -> OpenedCallAudio {
    OpenedCallAudio
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl VoiceAudioSession {
    /// Nothing to recover: a returning device reopens the call's streams.
    fn missing_sides_due(&self, _now: Instant) -> AudioSides {
        AudioSides {
            microphone: false,
            speaker: false,
        }
    }

    /// The route is the device's app's.
    async fn release_streams(
        &mut self,
        _control_tx: &mpsc::Sender<TelephonyControl>,
    ) -> (bool, bool) {
        (self.microphone, self.speaker)
    }

    async fn adopt(
        &mut self,
        _opened: OpenedCallAudio,
        _control_tx: &mpsc::Sender<TelephonyControl>,
    ) -> (bool, Vec<String>) {
        (false, Vec::new())
    }

    async fn start(
        devices: &AudioDevices,
        link_id: [u8; 16],
        profile: Profile,
        _opened: OpenedCallAudio,
        control_tx: mpsc::Sender<TelephonyControl>,
        log: Arc<crate::audio_device::CallAudioLog>,
    ) -> VoiceResult<Self> {
        let telemetry = call_stats::CallTelemetry::new(link_id, profile, log);
        let device = remote::CallAudio::start(
            devices,
            link_id,
            profile,
            control_tx,
            Arc::clone(&telemetry.counters),
        )
        .await?;
        Ok(Self {
            link_id,
            profile,
            microphone: true,
            speaker: true,
            warnings: Vec::new(),
            telemetry,
            device,
        })
    }
}

/// What a call's devices opened, each side asked for with its result.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct OpenedCallAudio {
    microphone: Option<VoiceResult<OpenedMicrophone>>,
    speaker: Option<VoiceResult<OpenedSpeaker>>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct OpenedMicrophone {
    stream: host_audio::HostStream,
    frames: mpsc::Receiver<RawAudioFrame>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct OpenedSpeaker {
    stream: host_audio::HostStream,
    queue: Arc<Mutex<AudioOutputQueue>>,
    sample_rate: u32,
    channels: usize,
}

/// LXST's streams on the devices that opened.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct WiredCallAudio {
    microphone: Option<VoiceResult<host_audio::HostStream>>,
    speaker: Option<VoiceResult<(host_audio::HostStream, JoinHandle<()>)>>,
}

/// Opens each side on its own audio thread, so neither waits on the other: the
/// speaker needs no permission, and a microphone that never opens leaves the
/// call listen-only.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn open_call_audio(profile: Profile, sides: AudioSides) -> OpenedCallAudio {
    let speaker = async {
        if sides.speaker {
            Some(open_call_speaker(profile.sample_rate_hz()).await)
        } else {
            None
        }
    };
    let microphone = async {
        if sides.microphone {
            Some(open_call_microphone(profile).await)
        } else {
            None
        }
    };
    let (speaker, microphone) = tokio::join!(speaker, microphone);
    OpenedCallAudio {
        microphone,
        speaker,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
const MICROPHONE_UNDECIDED: &str = "Microphone access has not been allowed for Ratspeak Core";
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const MICROPHONE_REFUSED: &str = "Microphone access is turned off for Ratspeak Core";

/// No input opens without the system's leave: macOS can block in CoreAudio
/// for good on one it has no answer for.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn microphone_allowed() -> VoiceResult<()> {
    use crate::microphone::MicrophoneAuthorization;
    let (reason, message) = match crate::microphone::authorization() {
        MicrophoneAuthorization::Allowed => return Ok(()),
        MicrophoneAuthorization::Undecided => ("microphone_undecided", MICROPHONE_UNDECIDED),
        MicrophoneAuthorization::Refused => ("microphone_refused", MICROPHONE_REFUSED),
    };
    tracing::warn!(reason, "microphone not opened");
    Err(message.to_string())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn open_call_microphone(profile: Profile) -> VoiceResult<OpenedMicrophone> {
    microphone_allowed()?;
    host_audio::AudioThread::input()?
        .run(host_audio::DEADLINE, move |streams| {
            let host = cpal::default_host();
            open_microphone_capture(&host, profile, profile.sample_frames_per_packet()).map(
                |(stream, frames)| OpenedMicrophone {
                    stream: streams.keep(stream),
                    frames,
                },
            )
        })
        .await?
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn open_call_speaker(target_sample_rate: u32) -> VoiceResult<OpenedSpeaker> {
    host_audio::AudioThread::output()?
        .run(host_audio::DEADLINE, move |streams| {
            let host = cpal::default_host();
            let output_device = host
                .default_output_device()
                .ok_or_else(|| "No default speaker is available".to_string())?;
            let output_config = select_output_config(&output_device, target_sample_rate)?;
            let channels = usize::from(output_config.channels());
            let sample_rate = output_config.sample_rate().0;
            let max_queue_samples = channels * sample_rate as usize;
            let prebuffer_samples =
                channels * sample_rate as usize * VOICE_AUDIO_OUTPUT_PREBUFFER_MS / 1000;
            let queue = Arc::new(Mutex::new(AudioOutputQueue::new(
                max_queue_samples,
                prebuffer_samples,
            )));
            let stream = build_output_stream(&output_device, &output_config, Arc::clone(&queue))?;
            stream
                .play()
                .map_err(|e| format!("Failed to start speaker stream: {e}"))?;
            Ok(OpenedSpeaker {
                stream: streams.keep(stream),
                queue,
                sample_rate,
                channels,
            })
        })
        .await?
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn wire_call_audio(
    opened: OpenedCallAudio,
    link_id: [u8; 16],
    profile: Profile,
    control_tx: &mpsc::Sender<TelephonyControl>,
    call_audio_session: &mut PlatformCallAudioSession,
) -> WiredCallAudio {
    let microphone = match opened.microphone {
        Some(Ok(capture)) => Some(
            start_microphone_side(
                capture,
                link_id,
                profile,
                control_tx.clone(),
                call_audio_session,
            )
            .await,
        ),
        Some(Err(message)) => Some(Err(message)),
        None => None,
    };
    let speaker = match opened.speaker {
        Some(Ok(output)) => {
            Some(start_speaker_side(output, control_tx.clone(), profile.sample_rate_hz()).await)
        }
        Some(Err(message)) => Some(Err(message)),
        None => None,
    };
    WiredCallAudio {
        microphone,
        speaker,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl VoiceAudioSession {
    fn schedule_microphone_retry(&mut self) {
        let delay = audio_recovery_delay(self.microphone_retry_attempts);
        self.microphone_retry_attempts = self.microphone_retry_attempts.saturating_add(1);
        self.next_microphone_retry_at = Some(Instant::now() + delay);
    }

    fn schedule_speaker_retry(&mut self) {
        let delay = audio_recovery_delay(self.speaker_retry_attempts);
        self.speaker_retry_attempts = self.speaker_retry_attempts.saturating_add(1);
        self.next_speaker_retry_at = Some(Instant::now() + delay);
    }

    /// The sides whose retry is due.
    fn missing_sides_due(&self, now: Instant) -> AudioSides {
        let due = |running: bool, at: Option<Instant>| !running && at.is_some_and(|at| now >= at);
        AudioSides {
            microphone: due(self.microphone, self.next_microphone_retry_at),
            speaker: due(self.speaker, self.next_speaker_retry_at),
        }
    }

    /// Stops both sides for a restart; answers which were running.
    async fn release_streams(
        &mut self,
        control_tx: &mpsc::Sender<TelephonyControl>,
    ) -> (bool, bool) {
        let had = (self.microphone, self.speaker);
        if self.microphone {
            let _ = control_tx.send(TelephonyControl::StopAudioStream).await;
        }
        if self.speaker {
            let _ = control_tx
                .send(TelephonyControl::StopAudioReceiveStream)
                .await;
        }
        if let Some(task) = self.sink_task.take() {
            task.abort();
        }
        self._output_stream.take();
        self._input_stream.take();
        let _ = self.call_audio_session.demote_capture();
        self.microphone = false;
        self.speaker = false;
        had
    }

    /// Takes up the sides that opened; a side that did not is retried later.
    /// Answers whether any came up, and what failed.
    async fn adopt(
        &mut self,
        opened: OpenedCallAudio,
        control_tx: &mpsc::Sender<TelephonyControl>,
    ) -> (bool, Vec<String>) {
        let wired = wire_call_audio(
            opened,
            self.link_id,
            self.profile,
            control_tx,
            &mut self.call_audio_session,
        )
        .await;
        let mut recovered = false;
        let mut failures = Vec::new();
        match wired.microphone {
            Some(Ok(stream)) => {
                self._input_stream = Some(stream);
                self.microphone = true;
                self.microphone_retry_attempts = 0;
                self.next_microphone_retry_at = None;
                recovered = true;
            }
            Some(Err(message)) => {
                failures.push(message);
                self.schedule_microphone_retry();
            }
            None => {}
        }
        match wired.speaker {
            Some(Ok((stream, sink_task))) => {
                self._output_stream = Some(stream);
                self.sink_task = Some(sink_task);
                self.speaker = true;
                self.speaker_retry_attempts = 0;
                self.next_speaker_retry_at = None;
                recovered = true;
            }
            Some(Err(message)) => {
                failures.push(message);
                self.schedule_speaker_retry();
            }
            None => {}
        }
        (recovered, failures)
    }

    async fn start(
        devices: &AudioDevices,
        link_id: [u8; 16],
        profile: Profile,
        opened: OpenedCallAudio,
        control_tx: mpsc::Sender<TelephonyControl>,
        log: Arc<crate::audio_device::CallAudioLog>,
    ) -> VoiceResult<Self> {
        let _ = devices;
        let mut call_audio_session = PlatformCallAudioSession::start(link_id)?;
        let platform_audio_session = start_platform_voice_audio_session()?;
        let wired = wire_call_audio(
            opened,
            link_id,
            profile,
            &control_tx,
            &mut call_audio_session,
        )
        .await;

        let mut warnings = Vec::new();
        let input_stream = match wired.microphone {
            Some(Ok(stream)) => Some(stream),
            Some(Err(message)) => {
                warnings.push(message);
                None
            }
            None => None,
        };
        let (output_stream, sink_task) = match wired.speaker {
            Some(Ok((stream, sink_task))) => (Some(stream), Some(sink_task)),
            Some(Err(message)) => {
                warnings.push(message);
                (None, None)
            }
            None => (None, None),
        };

        if input_stream.is_none() && output_stream.is_none() {
            let detail = if warnings.is_empty() {
                "no native audio streams could be started".to_string()
            } else {
                warnings.join("; ")
            };
            return Err(format!("Failed to start LXST audio: {detail}"));
        }

        let mut session = Self {
            link_id,
            profile,
            microphone: input_stream.is_some(),
            speaker: output_stream.is_some(),
            warnings,
            microphone_retry_attempts: 0,
            speaker_retry_attempts: 0,
            next_microphone_retry_at: None,
            next_speaker_retry_at: None,
            _input_stream: input_stream,
            _output_stream: output_stream,
            sink_task,
            call_audio_session,
            _platform_audio_session: platform_audio_session,
            telemetry: call_stats::CallTelemetry::new(link_id, profile, log),
        };
        if !session.microphone {
            session.schedule_microphone_retry();
        }
        if !session.speaker {
            session.schedule_speaker_retry();
        }
        Ok(session)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn start_microphone_side(
    capture: OpenedMicrophone,
    link_id: [u8; 16],
    profile: Profile,
    control_tx: mpsc::Sender<TelephonyControl>,
    call_audio_session: &mut PlatformCallAudioSession,
) -> VoiceResult<host_audio::HostStream> {
    call_audio_session.promote_capture()?;
    if let Err(e) = control_tx
        .send(TelephonyControl::StartAudioStream {
            link_id,
            gate: ptt::gate(link_id),
            profile,
            frames: capture.frames,
        })
        .await
    {
        let _ = call_audio_session.demote_capture();
        return Err(format!("Failed to start LXST microphone stream: {e}"));
    }

    Ok(capture.stream)
}

/// Open the platform microphone and normalize it into the exact frame shape
/// used by an LXST profile without starting a live telephony stream. Voice
/// memos use this bridge so calls and asynchronous recordings share one audio
/// capture/resampling path instead of drifting into platform-specific codecs.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn start_microphone_capture(
    profile: Profile,
    session_token: &str,
) -> VoiceResult<(
    PlatformVoiceAudioSession,
    CaptureStream,
    mpsc::Receiver<RawAudioFrame>,
)> {
    start_microphone_capture_frames(profile, profile.sample_frames_per_packet(), session_token)
}

/// What keeps a voice message's recording going; dropping it stops it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) type CaptureStream = host_audio::HostStream;
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) type CaptureStream = remote::DeviceCapture;

/// Records a voice message: on this host's microphone, or on Android the
/// attached device's (`devices`), which fails as an unavailable microphone
/// while none is attached. `on_interrupt` runs if the device's system takes
/// its audio.
pub(crate) fn start_memo_microphone_capture(
    devices: &AudioDevices,
    compact: bool,
    session_token: &str,
    on_interrupt: impl FnOnce() + Send + 'static,
) -> VoiceResult<(
    PlatformVoiceAudioSession,
    CaptureStream,
    mpsc::Receiver<RawAudioFrame>,
)> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = session_token;
        let (profile, frames) = if compact {
            (Profile::BandwidthUltraLow, 320)
        } else {
            (
                Profile::QualityMedium,
                Profile::QualityMedium.sample_frames_per_packet(),
            )
        };
        remote::start_capture(devices, profile, frames, on_interrupt)
            .map(|(capture, frames)| (PlatformVoiceAudioSession, capture, frames))
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (devices, on_interrupt);
        if compact {
            start_microphone_capture_frames(Profile::BandwidthUltraLow, 320, session_token)
        } else {
            start_microphone_capture(Profile::QualityMedium, session_token)
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn start_microphone_capture_frames(
    profile: Profile,
    target_frames: usize,
    session_token: &str,
) -> VoiceResult<(
    PlatformVoiceAudioSession,
    CaptureStream,
    mpsc::Receiver<RawAudioFrame>,
)> {
    let platform_audio_session = start_platform_voice_memo_audio_session(session_token)?;
    microphone_allowed()?;
    let input = host_audio::AudioThread::input()?;
    let mut last_error = "No microphone is available".to_string();
    for delay in MICROPHONE_CAPTURE_RETRY_DELAYS {
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        let opened = input.run_blocking(host_audio::DEADLINE, move |streams| {
            let host = cpal::default_host();
            open_microphone_capture(&host, profile, target_frames)
                .map(|(stream, capture_rx)| (streams.keep(stream), capture_rx))
        });
        match opened {
            Ok(Ok((stream, capture_rx))) => {
                return Ok((platform_audio_session, stream, capture_rx));
            }
            Ok(Err(error)) => last_error = error,
            // The device never answered; another try would only wait on it again.
            Err(error) => return Err(format!("Microphone capture failed: {error}")),
        }
    }
    Err(format!(
        "Microphone capture remained unavailable after {} attempts: {last_error}",
        MICROPHONE_CAPTURE_RETRY_DELAYS.len()
    ))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_microphone_capture(
    host: &cpal::Host,
    profile: Profile,
    target_frames: usize,
) -> VoiceResult<(cpal::Stream, mpsc::Receiver<RawAudioFrame>)> {
    let mut last_error = "No default microphone is available".to_string();
    if let Some(device) = host.default_input_device() {
        match open_microphone_device(&device, profile, target_frames) {
            Ok(capture) => return Ok(capture),
            Err(error) => last_error = format!("Default microphone failed: {error}"),
        }
    }

    match host.input_devices() {
        Ok(devices) => {
            for (index, device) in devices.take(MICROPHONE_DEVICE_ATTEMPT_LIMIT).enumerate() {
                match open_microphone_device(&device, profile, target_frames) {
                    Ok(capture) => return Ok(capture),
                    Err(error) => {
                        last_error = format!("Input device {} failed: {error}", index + 1);
                    }
                }
            }
        }
        Err(error) => {
            last_error = format!("{last_error}; microphone enumeration failed: {error}");
        }
    }

    Err(last_error)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_microphone_device(
    input_device: &cpal::Device,
    profile: Profile,
    target_frames: usize,
) -> VoiceResult<(cpal::Stream, mpsc::Receiver<RawAudioFrame>)> {
    let target_channels = usize::from(profile.channels());
    let target_sample_rate = profile.sample_rate_hz();
    let input_configs = select_input_configs(input_device, target_sample_rate)?;
    let mut last_error = "No usable microphone configuration was found".to_string();

    for (attempt, input_config) in input_configs.into_iter().enumerate() {
        match open_microphone_config(
            input_device,
            &input_config,
            target_channels,
            target_sample_rate,
            target_frames,
        ) {
            Ok(capture) => return Ok(capture),
            Err(error) => {
                last_error = format!("Microphone configuration {} failed: {error}", attempt + 1);
            }
        }
    }

    Err(last_error)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_microphone_config(
    input_device: &cpal::Device,
    input_config: &cpal::SupportedStreamConfig,
    target_channels: usize,
    target_sample_rate: u32,
    target_frames: usize,
) -> VoiceResult<(cpal::Stream, mpsc::Receiver<RawAudioFrame>)> {
    let (capture_tx, capture_rx) = mpsc::channel::<RawAudioFrame>(AUDIO_FRAME_CHANNEL_DEPTH);
    let input_builder = Arc::new(Mutex::new(InputFrameBuilder::new(
        usize::from(input_config.channels()),
        input_config.sample_rate().0,
        target_channels,
        target_sample_rate,
        target_frames,
    )));
    let input_stream = build_input_stream(input_device, input_config, input_builder, capture_tx)?;
    input_stream
        .play()
        .map_err(|e| format!("Failed to start microphone stream: {e}"))?;
    Ok((input_stream, capture_rx))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn start_speaker_side(
    output: OpenedSpeaker,
    control_tx: mpsc::Sender<TelephonyControl>,
    target_sample_rate: u32,
) -> VoiceResult<(host_audio::HostStream, JoinHandle<()>)> {
    let OpenedSpeaker {
        stream: output_stream,
        queue: output_queue,
        sample_rate: output_sample_rate,
        channels: output_channels,
    } = output;
    let (speaker_tx, mut speaker_rx) = mpsc::channel::<RawAudioFrame>(AUDIO_SPEAKER_CHANNEL_DEPTH);

    let sink_task = ratspeak_common::session::spawn(async move {
        let mut fade_samples_remaining = fade_sample_count(output_sample_rate, output_channels);
        let fade_samples_total = fade_samples_remaining;
        let mut level = PlaybackLevel::new(output_sample_rate, output_channels);
        while let Some(frame) = speaker_rx.recv().await {
            let mut converted = resample_output_frame(
                &frame,
                target_sample_rate,
                output_sample_rate,
                output_channels,
            );
            apply_fade_in(
                &mut converted,
                &mut fade_samples_remaining,
                fade_samples_total,
            );
            level.process(&mut converted);
            if let Ok(mut queue) = output_queue.lock() {
                queue.push_samples(converted);
            }
        }
    });

    if let Err(e) = control_tx
        .send(TelephonyControl::StartAudioReceiveStream { frames: speaker_tx })
        .await
    {
        sink_task.abort();
        return Err(format!("Failed to start LXST speaker stream: {e}"));
    }

    Ok((output_stream, sink_task))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Drop for VoiceAudioSession {
    fn drop(&mut self) {
        self.report_audio(true);
        if let Some(task) = self.sink_task.take() {
            task.abort();
        }
    }
}

struct InputFrameBuilder {
    ptt_serial: u64,
    muted: bool,
    source_channels: usize,
    source_sample_rate: u32,
    target_channels: usize,
    target_sample_rate: u32,
    target_samples_per_frame: usize,
    source_samples: Vec<f32>,
    source_cursor: f64,
    pending_frame: Vec<f32>,
    processor: VoiceInputProcessor,
    fade_samples_remaining: usize,
    fade_samples_total: usize,
}

impl InputFrameBuilder {
    fn new(
        source_channels: usize,
        source_sample_rate: u32,
        target_channels: usize,
        target_sample_rate: u32,
        target_frames: usize,
    ) -> Self {
        let target_channels = target_channels.max(1);
        let target_sample_rate = target_sample_rate.max(1);
        let fade_samples_total = fade_sample_count(target_sample_rate, target_channels);
        Self {
            ptt_serial: 0,
            muted: false,
            source_channels: source_channels.max(1),
            source_sample_rate: source_sample_rate.max(1),
            target_channels,
            target_sample_rate,
            target_samples_per_frame: target_frames * target_channels,
            source_samples: Vec::with_capacity(target_frames * target_channels * 2),
            source_cursor: 0.0,
            pending_frame: Vec::with_capacity(target_frames * target_channels),
            processor: VoiceInputProcessor::new(target_channels, target_sample_rate),
            fade_samples_remaining: fade_samples_total,
            fade_samples_total,
        }
    }

    fn push_interleaved(&mut self, samples: &[f32]) -> Vec<RawAudioFrame> {
        for source_frame in samples.chunks_exact(self.source_channels) {
            for target_channel in 0..self.target_channels {
                self.source_samples.push(channel_sample(
                    source_frame,
                    target_channel,
                    self.target_channels,
                ));
            }
        }

        let mut frames = Vec::new();
        let step = self.source_sample_rate as f64 / self.target_sample_rate as f64;

        loop {
            let available_frames = self.source_samples.len() / self.target_channels;
            let source_index = self.source_cursor.floor() as usize;
            if source_index + 1 >= available_frames {
                break;
            }

            let source_base = source_index * self.target_channels;
            let next_base = source_base + self.target_channels;
            let fraction = (self.source_cursor - source_index as f64) as f32;
            for channel in 0..self.target_channels {
                let a = self.source_samples[source_base + channel];
                let b = self.source_samples[next_base + channel];
                self.pending_frame.push(a + (b - a) * fraction);
            }
            self.source_cursor += step;

            if self.pending_frame.len() >= self.target_samples_per_frame {
                let mut samples = self
                    .pending_frame
                    .drain(..self.target_samples_per_frame)
                    .collect::<Vec<_>>();
                self.processor.process(&mut samples);
                apply_fade_in(
                    &mut samples,
                    &mut self.fade_samples_remaining,
                    self.fade_samples_total,
                );
                if let Ok(frame) = RawAudioFrame::new(self.target_channels as u8, samples) {
                    frames.push(frame);
                }
            }
        }

        let consumed_frames = self.source_cursor.floor() as usize;
        if consumed_frames > 0 {
            let consumed_samples = consumed_frames * self.target_channels;
            self.source_samples
                .drain(..consumed_samples.min(self.source_samples.len()));
            self.source_cursor -= consumed_frames as f64;
        }

        frames
    }

    fn clear_pending_audio(&mut self) {
        self.source_samples.clear();
        self.pending_frame.clear();
        self.source_cursor = 0.0;
        self.fade_samples_remaining = self.fade_samples_total;
    }
}

struct VoiceInputProcessor {
    channels: usize,
    highpass: Vec<HighPassFilter>,
    lowpass: Vec<LowPassFilter>,
    agc_gain: f32,
    noise_floor_rms: f32,
    gate_gain: f32,
    gate_hold_samples: usize,
    gate_hold_samples_total: usize,
}

impl VoiceInputProcessor {
    fn new(channels: usize, sample_rate: u32) -> Self {
        let channels = channels.max(1);
        let sample_rate = sample_rate.max(1) as f32;
        let max_filter_cutoff = (sample_rate * 0.45).max(40.0);
        let highpass_cutoff = VOICE_HIGHPASS_HZ
            .min((max_filter_cutoff * 0.8).max(20.0))
            .max(20.0);
        let lowpass_cutoff = VOICE_LOWPASS_HZ
            .min(max_filter_cutoff)
            .max((highpass_cutoff + 100.0).min(max_filter_cutoff));

        Self {
            channels,
            highpass: (0..channels)
                .map(|_| HighPassFilter::new(sample_rate, highpass_cutoff))
                .collect(),
            lowpass: (0..channels)
                .map(|_| LowPassFilter::new(sample_rate, lowpass_cutoff))
                .collect(),
            agc_gain: 1.0,
            noise_floor_rms: VOICE_NOISE_GATE_INITIAL_FLOOR_RMS,
            gate_gain: 1.0,
            gate_hold_samples: 0,
            gate_hold_samples_total: ((sample_rate as usize) * VOICE_NOISE_GATE_HOLD_MS / 1000)
                .max(1),
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }

        for frame in samples.chunks_exact_mut(self.channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                let filtered = self.highpass[channel].process(*sample);
                *sample = self.lowpass[channel].process(filtered).clamp(-1.0, 1.0);
            }
        }

        let rms = frame_rms(samples);
        let gate_open = self.update_noise_gate(rms, samples.len() / self.channels);
        self.apply_noise_gate(samples);

        let gated_rms = frame_rms(samples);
        if gate_open && gated_rms > 0.0001 {
            let desired_gain =
                (VOICE_AGC_TARGET_RMS / gated_rms).clamp(VOICE_AGC_MIN_GAIN, VOICE_AGC_MAX_GAIN);
            let coefficient = if desired_gain < self.agc_gain {
                VOICE_AGC_ATTACK
            } else {
                VOICE_AGC_RELEASE
            };
            self.agc_gain += (desired_gain - self.agc_gain) * coefficient;
        } else {
            self.agc_gain += (1.0 - self.agc_gain) * VOICE_AGC_RELEASE;
        }

        for sample in samples {
            *sample = (*sample * self.agc_gain).clamp(-0.98, 0.98);
        }
    }

    fn update_noise_gate(&mut self, rms: f32, sample_frames: usize) -> bool {
        let open_threshold = VOICE_NOISE_GATE_OPEN_RMS
            .max(self.noise_floor_rms * VOICE_NOISE_GATE_FLOOR_OPEN_MULTIPLIER);
        let close_threshold = VOICE_NOISE_GATE_CLOSE_RMS
            .max(self.noise_floor_rms * VOICE_NOISE_GATE_FLOOR_CLOSE_MULTIPLIER);

        if rms < open_threshold {
            let coefficient = if rms < self.noise_floor_rms {
                VOICE_NOISE_GATE_FLOOR_FAST
            } else {
                VOICE_NOISE_GATE_FLOOR_SLOW
            };
            self.noise_floor_rms += (rms - self.noise_floor_rms) * coefficient;
            self.noise_floor_rms = self
                .noise_floor_rms
                .clamp(0.0001, VOICE_NOISE_GATE_OPEN_RMS);
        }

        let active = rms >= open_threshold || self.gate_hold_samples > 0;
        if rms >= open_threshold {
            self.gate_hold_samples = self.gate_hold_samples_total;
        } else if rms < close_threshold {
            self.gate_hold_samples = self.gate_hold_samples.saturating_sub(sample_frames);
        }

        let target_gain = if active {
            1.0
        } else {
            VOICE_NOISE_GATE_CLOSED_GAIN
        };
        let coefficient = if target_gain > self.gate_gain {
            VOICE_NOISE_GATE_ATTACK
        } else {
            VOICE_NOISE_GATE_RELEASE
        };
        self.gate_gain += (target_gain - self.gate_gain) * coefficient;
        self.gate_gain = self.gate_gain.clamp(VOICE_NOISE_GATE_CLOSED_GAIN, 1.0);
        active
    }

    fn apply_noise_gate(&self, samples: &mut [f32]) {
        if (self.gate_gain - 1.0).abs() < f32::EPSILON {
            return;
        }
        for sample in samples {
            *sample *= self.gate_gain;
        }
    }
}

fn frame_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

struct HighPassFilter {
    alpha: f32,
    previous_input: f32,
    previous_output: f32,
}

impl HighPassFilter {
    fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
        let dt = 1.0 / sample_rate.max(1.0);
        let rc = 1.0 / (std::f32::consts::TAU * cutoff_hz.max(1.0));
        Self {
            alpha: rc / (rc + dt),
            previous_input: 0.0,
            previous_output: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let output = self.alpha * (self.previous_output + input - self.previous_input);
        self.previous_input = input;
        self.previous_output = output;
        output
    }
}

struct LowPassFilter {
    alpha: f32,
    previous_output: f32,
}

impl LowPassFilter {
    fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
        let dt = 1.0 / sample_rate.max(1.0);
        let rc = 1.0 / (std::f32::consts::TAU * cutoff_hz.max(1.0));
        Self {
            alpha: dt / (rc + dt),
            previous_output: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        self.previous_output += self.alpha * (input - self.previous_output);
        self.previous_output
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn build_input_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    builder: Arc<Mutex<InputFrameBuilder>>,
    capture_tx: mpsc::Sender<RawAudioFrame>,
) -> VoiceResult<cpal::Stream> {
    let config = supported.config();
    match supported.sample_format() {
        cpal::SampleFormat::F32 => device
            .build_input_stream(
                &config,
                move |data: &[f32], _| {
                    push_input_samples(data, &builder, &capture_tx);
                },
                log_input_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build f32 microphone stream: {e}")),
        cpal::SampleFormat::I16 => device
            .build_input_stream(
                &config,
                move |data: &[i16], _| {
                    let converted: Vec<f32> = data
                        .iter()
                        .map(|sample| *sample as f32 / i16::MAX as f32)
                        .collect();
                    push_input_samples(&converted, &builder, &capture_tx);
                },
                log_input_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build i16 microphone stream: {e}")),
        cpal::SampleFormat::U16 => device
            .build_input_stream(
                &config,
                move |data: &[u16], _| {
                    let converted: Vec<f32> = data
                        .iter()
                        .map(|sample| (*sample as f32 / u16::MAX as f32) * 2.0 - 1.0)
                        .collect();
                    push_input_samples(&converted, &builder, &capture_tx);
                },
                log_input_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build u16 microphone stream: {e}")),
        other => Err(format!("Unsupported microphone sample format: {other:?}")),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn select_input_configs(
    device: &cpal::Device,
    preferred_sample_rate: u32,
) -> VoiceResult<Vec<cpal::SupportedStreamConfig>> {
    let mut candidates = Vec::new();
    if let Some(default) = device
        .default_input_config()
        .ok()
        .filter(|default| supported_sample_format(default.sample_format()))
    {
        candidates.push(default);
    }
    if let Some(fallback) = fallback_input_config(device, preferred_sample_rate)
        .ok()
        .filter(|fallback| {
            !candidates.iter().any(|candidate| {
                candidate.channels() == fallback.channels()
                    && candidate.sample_rate() == fallback.sample_rate()
                    && candidate.sample_format() == fallback.sample_format()
            })
        })
    {
        candidates.push(fallback);
    }
    if candidates.is_empty() {
        Err("no supported microphone configuration was found".to_string())
    } else {
        Ok(candidates)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn select_output_config(
    device: &cpal::Device,
    preferred_sample_rate: u32,
) -> VoiceResult<cpal::SupportedStreamConfig> {
    match device.default_output_config() {
        Ok(config) if supported_sample_format(config.sample_format()) => Ok(config),
        Ok(config) => fallback_output_config(device, preferred_sample_rate).map_err(|fallback| {
            format!(
                "Default speaker sample format {:?} is unsupported, and no fallback configuration could be used: {fallback}",
                config.sample_format()
            )
        }),
        Err(default_error) => fallback_output_config(device, preferred_sample_rate).map_err(
            |fallback| {
                format!(
                    "Failed to read speaker configuration: {default_error}; fallback configuration failed: {fallback}"
                )
            },
        ),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fallback_input_config(
    device: &cpal::Device,
    preferred_sample_rate: u32,
) -> VoiceResult<cpal::SupportedStreamConfig> {
    let configs = device
        .supported_input_configs()
        .map_err(|e| format!("failed to enumerate microphone configurations: {e}"))?;
    choose_supported_config(configs, preferred_sample_rate)
        .ok_or_else(|| "no supported microphone configuration was found".to_string())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fallback_output_config(
    device: &cpal::Device,
    preferred_sample_rate: u32,
) -> VoiceResult<cpal::SupportedStreamConfig> {
    let configs = device
        .supported_output_configs()
        .map_err(|e| format!("failed to enumerate speaker configurations: {e}"))?;
    choose_supported_config(configs, preferred_sample_rate)
        .ok_or_else(|| "no supported speaker configuration was found".to_string())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn choose_supported_config(
    configs: impl IntoIterator<Item = cpal::SupportedStreamConfigRange>,
    preferred_sample_rate: u32,
) -> Option<cpal::SupportedStreamConfig> {
    let preferred_sample_rate = preferred_sample_rate.max(1);
    configs
        .into_iter()
        .filter(|config| config.channels() > 0 && supported_sample_format(config.sample_format()))
        .map(|range| {
            let sample_rate = bounded_sample_rate(&range, preferred_sample_rate);
            range.with_sample_rate(sample_rate)
        })
        .min_by_key(|config| stream_config_penalty(config, preferred_sample_rate))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn bounded_sample_rate(
    range: &cpal::SupportedStreamConfigRange,
    preferred_sample_rate: u32,
) -> cpal::SampleRate {
    let min = range.min_sample_rate().0;
    let max = range.max_sample_rate().0;
    cpal::SampleRate(preferred_sample_rate.clamp(min, max))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn stream_config_penalty(
    config: &cpal::SupportedStreamConfig,
    preferred_sample_rate: u32,
) -> (u32, u16, u8) {
    (
        config.sample_rate().0.abs_diff(preferred_sample_rate),
        config.channels().abs_diff(1),
        sample_format_penalty(config.sample_format()),
    )
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn supported_sample_format(format: cpal::SampleFormat) -> bool {
    matches!(
        format,
        cpal::SampleFormat::F32 | cpal::SampleFormat::I16 | cpal::SampleFormat::U16
    )
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn sample_format_penalty(format: cpal::SampleFormat) -> u8 {
    match format {
        cpal::SampleFormat::F32 => 0,
        cpal::SampleFormat::I16 => 1,
        cpal::SampleFormat::U16 => 2,
        _ => 3,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn build_output_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    output_queue: Arc<Mutex<AudioOutputQueue>>,
) -> VoiceResult<cpal::Stream> {
    let config = supported.config();
    match supported.sample_format() {
        cpal::SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| fill_output_f32(data, &output_queue),
                log_output_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build f32 speaker stream: {e}")),
        cpal::SampleFormat::I16 => device
            .build_output_stream(
                &config,
                move |data: &mut [i16], _| fill_output_i16(data, &output_queue),
                log_output_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build i16 speaker stream: {e}")),
        cpal::SampleFormat::U16 => device
            .build_output_stream(
                &config,
                move |data: &mut [u16], _| fill_output_u16(data, &output_queue),
                log_output_stream_error,
                None,
            )
            .map_err(|e| format!("Failed to build u16 speaker stream: {e}")),
        other => Err(format!("Unsupported speaker sample format: {other:?}")),
    }
}

/// Finite native PCM output used by iOS and desktop voice messages.
///
/// LXST calls and voice messages deliberately share CPAL's default output
/// device selection, sample-format negotiation, resampling, and output
/// leveling. The distinction is only ownership: a call receives frames from
/// the LXST stream while a memo incrementally fills one bounded PCM ring.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) struct NativeVoiceMemoOutput {
    stream: host_audio::HostStream,
    queue: Arc<Mutex<FiniteAudioOutput>>,
    progress: Arc<NativeVoiceMemoOutputProgress>,
    source_sample_rate: u32,
    output_sample_rate: u32,
    output_channels: usize,
    level: Mutex<PlaybackLevel>,
}

/// Android plays voice messages on the attached device.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) type NativeVoiceMemoOutput = remote::MemoOutput;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone)]
pub(crate) struct NativeVoiceMemoOutputMonitor {
    progress: Arc<NativeVoiceMemoOutputProgress>,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) type NativeVoiceMemoOutputMonitor = remote::MemoOutputMonitor;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl NativeVoiceMemoOutput {
    pub(crate) fn position_ms(&self) -> u32 {
        self.progress.position_ms()
    }

    pub(crate) fn finished(&self) -> bool {
        self.progress.finished()
    }

    pub(crate) fn monitor(&self) -> NativeVoiceMemoOutputMonitor {
        NativeVoiceMemoOutputMonitor {
            progress: Arc::clone(&self.progress),
        }
    }

    pub(crate) fn buffered_duration_ms(&self) -> u32 {
        let buffered_samples = self
            .queue
            .lock()
            .map(|queue| queue.len())
            .unwrap_or_default();
        let samples_per_second =
            u64::from(self.output_sample_rate) * self.output_channels.max(1) as u64;
        if samples_per_second == 0 {
            return 0;
        }
        ((buffered_samples as u64 * 1_000) / samples_per_second).min(u64::from(u32::MAX)) as u32
    }

    pub(crate) fn needs_refill(&self) -> bool {
        self.buffered_duration_ms() < crate::voice_memo::NATIVE_PLAYBACK_REFILL_TARGET_MS
    }

    pub(crate) fn enqueue_frame(&self, frame: &RawAudioFrame, skip_ms: u32) -> VoiceResult<()> {
        let mut samples = resample_output_frame(
            frame,
            self.source_sample_rate,
            self.output_sample_rate,
            self.output_channels,
        );
        self.level
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .process(&mut samples);
        let skip_samples = (u64::from(skip_ms)
            * u64::from(self.output_sample_rate)
            * self.output_channels.max(1) as u64
            / 1_000)
            .min(samples.len() as u64) as usize;
        if skip_samples > 0 {
            samples.drain(..skip_samples);
        }
        let submitted = samples.len() as u64;
        self.queue
            .lock()
            .map_err(|_| "Voice message output queue is unavailable".to_string())?
            .push_samples(samples)?;
        self.progress
            .submitted_samples
            .fetch_add(submitted, Ordering::AcqRel);
        Ok(())
    }

    pub(crate) fn finish_input(&self) -> VoiceResult<()> {
        let tail = self
            .level
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .flush();
        let submitted = tail.len() as u64;
        self.queue
            .lock()
            .map_err(|_| "Voice message output queue is unavailable".to_string())?
            .push_samples(tail)?;
        self.progress
            .submitted_samples
            .fetch_add(submitted, Ordering::AcqRel);
        self.progress.input_complete.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn play(&self) -> VoiceResult<()> {
        if self
            .queue
            .lock()
            .map(|queue| queue.is_empty())
            .unwrap_or(true)
        {
            return Err("Voice message decoded to empty PCM".to_string());
        }
        self.stream
            .run_blocking(host_audio::DEADLINE, |stream: &mut cpal::Stream| {
                stream.play().map_err(|error| {
                    format!("Failed to start voice message speaker stream: {error}")
                })
            })
    }

    pub(crate) fn healthy(&self) -> bool {
        true
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl NativeVoiceMemoOutputMonitor {
    pub(crate) fn position_ms(&self) -> u32 {
        self.progress.position_ms()
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct NativeVoiceMemoOutputProgress {
    rendered_samples: AtomicU64,
    submitted_samples: AtomicU64,
    input_complete: AtomicBool,
    output_sample_rate: u32,
    output_channels: usize,
    start_position_ms: u32,
    duration_ms: u32,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl NativeVoiceMemoOutputProgress {
    fn position_ms(&self) -> u32 {
        let samples_per_second =
            u64::from(self.output_sample_rate) * self.output_channels.max(1) as u64;
        let rendered_ms = (self.rendered_samples.load(Ordering::Acquire) * 1_000)
            .checked_div(samples_per_second)
            .unwrap_or(0);
        self.start_position_ms
            .saturating_add(rendered_ms.min(u64::from(u32::MAX)) as u32)
            .min(self.duration_ms)
    }

    fn finished(&self) -> bool {
        finite_output_finished(
            &self.input_complete,
            &self.submitted_samples,
            self.rendered_samples.load(Ordering::Acquire),
        )
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn finite_output_finished(
    input_complete: &AtomicBool,
    submitted_samples: &AtomicU64,
    rendered_samples: u64,
) -> bool {
    input_complete.load(Ordering::Acquire)
        && rendered_samples >= submitted_samples.load(Ordering::Acquire)
}

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
struct FiniteAudioOutput {
    samples: VecDeque<f32>,
    max_samples: usize,
}

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
impl FiniteAudioOutput {
    #[cfg(test)]
    fn new(samples: Vec<f32>, start_sample: usize) -> Self {
        let remaining = samples
            .len()
            .saturating_sub(start_sample.min(samples.len()));
        Self {
            samples: samples.into_iter().skip(start_sample).collect(),
            max_samples: remaining,
        }
    }

    fn bounded(max_samples: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(max_samples),
            max_samples,
        }
    }

    fn len(&self) -> usize {
        self.samples.len()
    }

    fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    fn push_samples(&mut self, samples: Vec<f32>) -> VoiceResult<()> {
        if self.samples.len().saturating_add(samples.len()) > self.max_samples {
            return Err("Voice message output exceeded its bounded PCM queue".to_string());
        }
        self.samples.extend(samples);
        Ok(())
    }

    fn fill_f32(&mut self, output: &mut [f32]) -> usize {
        let mut consumed = 0;
        for target in output.iter_mut() {
            let Some(sample) = self.samples.pop_front() else {
                break;
            };
            *target = sample;
            consumed += 1;
        }
        output[consumed..].fill(0.0);
        consumed
    }

    fn fill_i16(&mut self, output: &mut [i16]) -> usize {
        let mut consumed = 0;
        for target in output.iter_mut() {
            let Some(sample) = self.samples.pop_front() else {
                break;
            };
            *target = (sample * i16::MAX as f32) as i16;
            consumed += 1;
        }
        output[consumed..].fill(0);
        consumed
    }

    fn fill_u16(&mut self, output: &mut [u16]) -> usize {
        let mut consumed = 0;
        for target in output.iter_mut() {
            let Some(sample) = self.samples.pop_front() else {
                break;
            };
            *target = ((sample * 0.5 + 0.5) * u16::MAX as f32) as u16;
            consumed += 1;
        }
        output[consumed..].fill(u16::MAX / 2);
        consumed
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn start_voice_memo_output(
    devices: &AudioDevices,
    source_sample_rate: u32,
    start_position_ms: u32,
    duration_ms: u32,
) -> VoiceResult<NativeVoiceMemoOutput> {
    let _ = devices;
    host_audio::AudioThread::output()?.run_blocking(host_audio::DEADLINE, move |streams| {
        let host = cpal::default_host();
        let output_device = host
            .default_output_device()
            .ok_or_else(|| "No default speaker is available".to_string())?;
        let output_config = select_output_config(&output_device, source_sample_rate)?;
        let output_channels = usize::from(output_config.channels());
        let output_sample_rate = output_config.sample_rate().0;
        let start_position_ms = start_position_ms.min(duration_ms);
        let progress = Arc::new(NativeVoiceMemoOutputProgress {
            rendered_samples: AtomicU64::new(0),
            submitted_samples: AtomicU64::new(0),
            input_complete: AtomicBool::new(false),
            output_sample_rate,
            output_channels,
            start_position_ms,
            duration_ms,
        });
        let max_samples = (output_sample_rate as usize)
            .saturating_mul(output_channels.max(1))
            .saturating_mul(VOICE_MEMO_OUTPUT_BUFFER_MS)
            / 1_000;
        let queue = Arc::new(Mutex::new(FiniteAudioOutput::bounded(max_samples)));
        let stream = build_finite_output_stream(
            &output_device,
            &output_config,
            Arc::clone(&queue),
            Arc::clone(&progress),
        )?;
        Ok(NativeVoiceMemoOutput {
            stream: streams.keep(stream),
            queue,
            progress,
            source_sample_rate,
            output_sample_rate,
            output_channels,
            level: Mutex::new(PlaybackLevel::new(output_sample_rate, output_channels)),
        })
    })?
}

/// Plays on the attached device; fails as an unavailable speaker while none is.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn start_voice_memo_output(
    devices: &AudioDevices,
    source_sample_rate: u32,
    start_position_ms: u32,
    duration_ms: u32,
) -> VoiceResult<NativeVoiceMemoOutput> {
    remote::MemoOutput::start(devices, source_sample_rate, start_position_ms, duration_ms)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn build_finite_output_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    queue: Arc<Mutex<FiniteAudioOutput>>,
    progress: Arc<NativeVoiceMemoOutputProgress>,
) -> VoiceResult<cpal::Stream> {
    let config = supported.config();
    match supported.sample_format() {
        cpal::SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| fill_finite_output_f32(data, &queue, &progress),
                log_output_stream_error,
                None,
            )
            .map_err(|error| format!("Failed to build f32 voice message stream: {error}")),
        cpal::SampleFormat::I16 => device
            .build_output_stream(
                &config,
                move |data: &mut [i16], _| fill_finite_output_i16(data, &queue, &progress),
                log_output_stream_error,
                None,
            )
            .map_err(|error| format!("Failed to build i16 voice message stream: {error}")),
        cpal::SampleFormat::U16 => device
            .build_output_stream(
                &config,
                move |data: &mut [u16], _| fill_finite_output_u16(data, &queue, &progress),
                log_output_stream_error,
                None,
            )
            .map_err(|error| format!("Failed to build u16 voice message stream: {error}")),
        other => Err(format!(
            "Unsupported voice message speaker sample format: {other:?}"
        )),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_finite_output_f32(
    data: &mut [f32],
    queue: &Arc<Mutex<FiniteAudioOutput>>,
    progress: &Arc<NativeVoiceMemoOutputProgress>,
) {
    let consumed = queue
        .try_lock()
        .map(|mut queue| queue.fill_f32(data))
        .unwrap_or_else(|_| {
            data.fill(0.0);
            0
        });
    progress
        .rendered_samples
        .fetch_add(consumed as u64, Ordering::AcqRel);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_finite_output_i16(
    data: &mut [i16],
    queue: &Arc<Mutex<FiniteAudioOutput>>,
    progress: &Arc<NativeVoiceMemoOutputProgress>,
) {
    let consumed = queue
        .try_lock()
        .map(|mut queue| queue.fill_i16(data))
        .unwrap_or_else(|_| {
            data.fill(0);
            0
        });
    progress
        .rendered_samples
        .fetch_add(consumed as u64, Ordering::AcqRel);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_finite_output_u16(
    data: &mut [u16],
    queue: &Arc<Mutex<FiniteAudioOutput>>,
    progress: &Arc<NativeVoiceMemoOutputProgress>,
) {
    let consumed = queue
        .try_lock()
        .map(|mut queue| queue.fill_u16(data))
        .unwrap_or_else(|_| {
            data.fill(u16::MAX / 2);
            0
        });
    progress
        .rendered_samples
        .fetch_add(consumed as u64, Ordering::AcqRel);
}

/// What one push of microphone audio became.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Pushed {
    /// Codec frames the encoder's queue took, and those it had no room for.
    frames: usize,
    full: usize,
    /// Muted (sent as silence) or held by push-to-talk (dropped whole).
    muted: bool,
}

fn push_input_samples(
    samples: &[f32],
    builder: &Arc<Mutex<InputFrameBuilder>>,
    capture_tx: &mpsc::Sender<RawAudioFrame>,
) -> Pushed {
    let mut pushed = Pushed::default();
    let Ok(mut builder) = builder.try_lock() else {
        return pushed;
    };
    let serial = ptt::serial();
    if builder.ptt_serial != serial {
        builder.clear_pending_audio();
        builder.ptt_serial = serial;
    }
    // Released push-to-talk sends nothing, as Python's half-duplex squelch.
    if ptt::blocked() {
        builder.clear_pending_audio();
        pushed.muted = true;
        return pushed;
    }
    // Mute is Python's transmit mixer at gain 0: frames keep flowing, so the peer
    // hears a live call. No frame carries audio from both sides of a toggle.
    let muted = VOICE_MICROPHONE_MUTED.load(Ordering::Relaxed);
    if builder.muted != muted {
        builder.clear_pending_audio();
        builder.muted = muted;
    }
    for mut frame in builder.push_interleaved(samples) {
        if muted {
            frame.samples.fill(0.0);
        }
        match capture_tx.try_send(frame) {
            Ok(()) => pushed.frames += 1,
            Err(_) => pushed.full += 1,
        }
    }
    pushed.muted = muted;
    pushed
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct AudioOutputQueue {
    samples: VecDeque<f32>,
    max_samples: usize,
    prebuffer_samples_remaining: usize,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl AudioOutputQueue {
    fn new(max_samples: usize, prebuffer_samples: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(max_samples.min(prebuffer_samples).max(1)),
            max_samples: max_samples.max(1),
            prebuffer_samples_remaining: prebuffer_samples,
        }
    }

    fn push_samples(&mut self, samples: Vec<f32>) {
        if samples.len() >= self.max_samples {
            let keep_from = samples.len() - self.max_samples;
            self.samples.clear();
            self.samples.extend(samples.into_iter().skip(keep_from));
            return;
        }

        let projected = self.samples.len().saturating_add(samples.len());
        if projected > self.max_samples {
            let drop_count = projected - self.max_samples;
            self.samples.drain(..drop_count.min(self.samples.len()));
        }
        self.samples.extend(samples);
    }

    fn pop_sample(&mut self) -> f32 {
        if self.prebuffer_samples_remaining > 0 {
            self.prebuffer_samples_remaining -= 1;
            return 0.0;
        }
        self.samples.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_output_f32(data: &mut [f32], output_queue: &Arc<Mutex<AudioOutputQueue>>) {
    if let Ok(mut queue) = output_queue.lock() {
        for sample in data {
            *sample = queue.pop_sample();
        }
    } else {
        data.fill(0.0);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_output_i16(data: &mut [i16], output_queue: &Arc<Mutex<AudioOutputQueue>>) {
    if let Ok(mut queue) = output_queue.lock() {
        for sample in data {
            let value = queue.pop_sample();
            *sample = (value * i16::MAX as f32) as i16;
        }
    } else {
        data.fill(0);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn fill_output_u16(data: &mut [u16], output_queue: &Arc<Mutex<AudioOutputQueue>>) {
    if let Ok(mut queue) = output_queue.lock() {
        for sample in data {
            let value = queue.pop_sample();
            *sample = ((value * 0.5 + 0.5) * u16::MAX as f32) as u16;
        }
    } else {
        data.fill(u16::MAX / 2);
    }
}

fn resample_output_frame(
    frame: &RawAudioFrame,
    source_sample_rate: u32,
    output_sample_rate: u32,
    output_channels: usize,
) -> Vec<f32> {
    let source_channels = usize::from(frame.channels).max(1);
    let source_frames = frame.samples.len() / source_channels;
    if source_frames == 0 || source_channels == 0 || output_channels == 0 {
        return Vec::new();
    }

    let source_sample_rate = source_sample_rate.max(1);
    let output_sample_rate = output_sample_rate.max(1);
    let output_frames = ((source_frames as f64 * output_sample_rate as f64
        / source_sample_rate as f64)
        .round()
        .max(1.0)) as usize;
    let ratio = source_sample_rate as f64 / output_sample_rate as f64;
    let mut out = Vec::with_capacity(output_frames * output_channels);

    for output_frame in 0..output_frames {
        let source_position = output_frame as f64 * ratio;
        let source_index = (source_position.floor() as usize).min(source_frames.saturating_sub(1));
        let next_index = (source_index + 1).min(source_frames.saturating_sub(1));
        let fraction = (source_position - source_index as f64) as f32;
        let source_base = source_index * source_channels;
        let next_base = next_index * source_channels;
        let Some(source) = frame
            .samples
            .get(source_base..source_base + source_channels)
        else {
            break;
        };
        let Some(next) = frame.samples.get(next_base..next_base + source_channels) else {
            break;
        };
        for output_channel in 0..output_channels {
            let a = channel_sample(source, output_channel, output_channels);
            let b = channel_sample(next, output_channel, output_channels);
            out.push((a + (b - a) * fraction).clamp(-1.0, 1.0));
        }
    }

    out
}

fn fade_sample_count(sample_rate: u32, channels: usize) -> usize {
    (sample_rate.max(1) as usize * VOICE_AUDIO_FADE_IN_MS / 1000) * channels.max(1)
}

fn apply_fade_in(samples: &mut [f32], remaining: &mut usize, total: usize) {
    if samples.is_empty() || *remaining == 0 || total == 0 {
        return;
    }

    let already_faded = total.saturating_sub(*remaining);
    let count = samples.len().min(*remaining);
    for (index, sample) in samples.iter_mut().take(count).enumerate() {
        let position = already_faded + index + 1;
        let gain = (position as f32 / total as f32).clamp(0.0, 1.0);
        *sample *= gain;
    }
    *remaining -= count;
}

fn channel_sample(source: &[f32], target_channel: usize, target_channels: usize) -> f32 {
    if source.is_empty() {
        return 0.0;
    }
    if target_channels == 1 && source.len() > 1 {
        return source.iter().copied().sum::<f32>() / source.len() as f32;
    }
    if source.len() == 1 {
        return source[0];
    }
    source.get(target_channel).copied().unwrap_or(0.0)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn log_input_stream_error(_err: cpal::StreamError) {
    tracing::warn!(reason = "stream_error", "LXST microphone stream error");
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn log_output_stream_error(_err: cpal::StreamError) {
    tracing::warn!(reason = "stream_error", "LXST speaker stream error");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_telephony_has_no_autonomous_announce_schedule() {
        let config = coordinated_telephony_service_config();
        assert!(!config.announce_on_start);
        assert_eq!(config.announce_interval, None);
        assert_eq!(config.startup_announce_retry_interval, None);
        assert_eq!(config.startup_announce_retries, 0);
    }

    /// The contacts-only gate lets a directly heard caller through. A caller
    /// whose destination was restored without its hops is not known to be direct.
    #[test]
    fn a_caller_restored_without_its_hops_is_not_a_direct_caller() {
        let caller = rns_identity::identity::Identity::new();
        let entry = |hops: u8, facts_known: bool| {
            let mut entry = rns_transport::messages::AnnounceRpcEntry::default();
            entry.dest_hash = [0x51; 16];
            entry.public_key = Some(caller.get_public_key());
            entry.hops = hops;
            entry.facts_known = facts_known;
            entry
        };
        let restored = announce_info_for(vec![entry(0, false)], caller.hash);
        assert!(!restored.direct);
        assert_eq!(restored.public_key, Some(caller.get_public_key()));
        assert!(announce_info_for(vec![entry(0, true)], caller.hash).direct);
        assert!(!announce_info_for(vec![entry(1, true)], caller.hash).direct);
        assert!(!announce_info_for(vec![entry(0, true)], [0x52; 16]).direct);
    }

    #[test]
    fn a_caller_gives_up_after_thirty_seconds_and_may_take_them_all_to_ring() {
        let config = coordinated_telephony_service_config();
        assert_eq!(config.outgoing_call_timeout, Some(Duration::from_secs(30)));
        assert_eq!(config.connect_timeout, config.outgoing_call_timeout);
        // The callee's own ring lasts longer, so it is the caller who gives up.
        assert!(config.incoming_ring_timeout > config.outgoing_call_timeout);
    }

    #[test]
    fn microphone_capture_retries_are_short_and_bounded() {
        assert_eq!(MICROPHONE_CAPTURE_RETRY_DELAYS.len(), 3);
        assert_eq!(MICROPHONE_CAPTURE_RETRY_DELAYS[0], Duration::ZERO);
        assert!(
            MICROPHONE_CAPTURE_RETRY_DELAYS
                .windows(2)
                .all(|delays| delays[0] < delays[1])
        );
        assert!(
            MICROPHONE_CAPTURE_RETRY_DELAYS
                .iter()
                .copied()
                .sum::<Duration>()
                <= Duration::from_millis(750)
        );
    }

    use crate::config::DashboardConfig;
    use r2d2_sqlite::SqliteConnectionManager;

    #[test]
    fn lxst_termination_adapter_never_reports_non_success_as_clean_end() {
        assert!(matches!(
            lxst_call_termination_transition([1; 16], None),
            LxstTransition::Ended { .. }
        ));
        assert!(matches!(
            lxst_call_termination_transition([2; 16], Some(SignallingStatus::Rejected)),
            LxstTransition::Rejected { .. }
        ));
        assert!(matches!(
            lxst_call_termination_transition([3; 16], Some(SignallingStatus::Busy)),
            LxstTransition::Failed {
                peer: None,
                link: Some(_),
                reason: LxstCallReason::Busy,
            }
        ));
        assert!(matches!(
            lxst_call_termination_transition([4; 16], Some(SignallingStatus::Established)),
            LxstTransition::Failed {
                peer: None,
                link: Some(_),
                reason: LxstCallReason::Established,
            }
        ));
    }

    fn make_attention_state() -> AppState {
        let tmp = std::env::temp_dir().join(format!(
            "ratspeak-voice-attention-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = DashboardConfig::new(tmp);
        let mgr = SqliteConnectionManager::memory();
        let pool = r2d2::Pool::builder().max_size(2).build(mgr).unwrap();
        db::init_schema(&pool).unwrap();
        AppState::new(config, pool, Arc::new(ratspeak_common::NoopEmitter))
    }

    // Decline from an alert reaches only the call still ringing on its link.
    #[test]
    fn only_the_ringing_incoming_call_counts_as_unanswered() {
        let state = make_attention_state();
        let link = "77".repeat(16);
        assert!(call_unanswered(&state, &link), "before any snapshot");
        let set = |role: &str, status: &str, answered: bool, link_id: &str| {
            *state.voice_call_snapshot.lock().unwrap() = Some(ratspeak_api::voice::CallSnapshot {
                external_busy: false,
                pending_link_count: 0,
                audio: None,
                active_call: Some(ratspeak_api::voice::ActiveCall {
                    link_id: link_id.into(),
                    remote_identity: "r".into(),
                    remote_lxmf_destination: "d".into(),
                    role: role.into(),
                    status: status.into(),
                    profile: None,
                    push_to_talk: false,
                    ptt_input_serial: 0,
                    answered,
                    remote_name: None,
                }),
            });
        };
        set("incoming", "ringing", false, &link);
        assert!(call_unanswered(&state, &link));
        set("incoming", "established", false, &link);
        assert!(!call_unanswered(&state, &link), "established");
        set("incoming", "connecting", true, &link);
        assert!(!call_unanswered(&state, &link), "answered");
        set("incoming", "ringing", false, &"88".repeat(16));
        assert!(!call_unanswered(&state, &link), "another call");
        set("outgoing", "ringing", false, &link);
        assert!(!call_unanswered(&state, &link), "outgoing");
    }

    /// A ringing call is reported with the caller as the host knows them; the
    /// messenger words the alert.
    #[test]
    fn a_ringing_call_reports_the_caller_by_contact_name() {
        let state = make_attention_state();
        db::save_identity(&state.db, "identity-a", "lxmf-a", "Me", "Me");
        db::set_active_identity(&state.db, "identity-a").unwrap();
        let remote_lxmf_destination = lxmf_destination_for_identity([0x42; 16]);
        db::save_contact(
            &state.db,
            &remote_lxmf_destination,
            Some("Caller Alice"),
            "trusted",
            "identity-a",
        );
        assert_eq!(
            call_attention(&state, &remote_lxmf_destination, [0x77; 16]),
            ratspeak_api::attention::Attention::Call {
                link_id: "77".repeat(16),
                from: remote_lxmf_destination,
                name: "Caller Alice".into(),
            }
        );
    }

    #[derive(Default)]
    struct Emitted(std::sync::Mutex<Vec<(String, serde_json::Value)>>);

    impl ratspeak_common::Emitter for Emitted {
        fn try_emit(
            &self,
            event: &str,
            payload: serde_json::Value,
        ) -> Result<(), ratspeak_common::EmitError> {
            self.0.lock().unwrap().push((event.to_owned(), payload));
            Ok(())
        }
    }

    /// The device's other call makes the line busy; only a change reaches the call service.
    #[tokio::test]
    async fn another_call_on_the_device_makes_the_line_busy() {
        let tmp =
            std::env::temp_dir().join(format!("ratspeak-voice-busy-test-{}", std::process::id()));
        let pool = r2d2::Pool::builder()
            .max_size(2)
            .build(SqliteConnectionManager::memory())
            .unwrap();
        db::init_schema(&pool).unwrap();
        let state = Arc::new(AppState::new(
            DashboardConfig::new(tmp),
            pool,
            Arc::new(ratspeak_common::NoopEmitter),
        ));
        // Before the call service runs, the word is kept.
        set_external_busy(&state, true);
        assert!(state.voice_external_busy.load(Ordering::SeqCst));
        let (control_tx, mut control_rx) = mpsc::channel(4);
        let (audio_tx, _audio_rx) = mpsc::channel(1);
        let idle = || ratspeak_common::session::spawn(async {});
        *state.lxst_voice.lock().unwrap() = Some(LxstVoiceServiceHandle::new(
            control_tx,
            audio_tx,
            idle(),
            tokio::task::spawn_blocking(|| {}),
        ));
        let told = |rx: &mut mpsc::Receiver<TelephonyControl>| match rx.try_recv() {
            Ok(TelephonyControl::SetExternalBusy(busy)) => Some(busy),
            _ => None,
        };
        set_external_busy(&state, true);
        assert_eq!(told(&mut control_rx), None, "only a change is sent");
        set_external_busy(&state, false);
        assert_eq!(told(&mut control_rx), Some(false));
        set_external_busy(&state, true);
        assert_eq!(told(&mut control_rx), Some(true));
        state.lxst_voice.lock().unwrap().take();
    }

    /// Mute set while the call rings holds once its audio would start, and goes
    /// with the call; every snapshot of it and its ring name the peer.
    #[tokio::test]
    async fn mute_and_name_belong_to_the_call() {
        let _mute = MUTE_TESTS.lock().await;
        let emitted = Arc::new(Emitted::default());
        let tmp =
            std::env::temp_dir().join(format!("ratspeak-voice-mute-test-{}", std::process::id()));
        let pool = r2d2::Pool::builder()
            .max_size(2)
            .build(SqliteConnectionManager::memory())
            .unwrap();
        db::init_schema(&pool).unwrap();
        let state = Arc::new(AppState::new(
            DashboardConfig::new(tmp),
            pool,
            emitted.clone(),
        ));
        db::save_identity(&state.db, "identity-a", "lxmf-a", "Me", "Me");
        db::set_active_identity(&state.db, "identity-a").unwrap();
        let remote = [0x42; 16];
        db::save_contact(
            &state.db,
            &lxmf_destination_for_identity(remote),
            Some("Jo Lindqvist"),
            "trusted",
            "identity-a",
        );
        let (control_tx, _control_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(8);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let link = [0x77; 16];
        let ringing = |status| {
            TelephonyServiceEvent::Snapshot(TelephonyRuntimeSnapshot {
                external_busy: false,
                pending_link_count: 0,
                active_call: Some(ActiveCallSnapshot {
                    link_id: link,
                    remote_identity: remote,
                    role: CallRole::Outgoing,
                    status,
                    profile: None,
                    mode: None,
                    answered: false,
                    transmit_squelched: false,
                }),
            })
        };
        let snapshots = || {
            emitted
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, payload)| {
                    payload.get("type").and_then(|kind| kind.as_str()) == Some("snapshot")
                })
                .count()
        };
        let feed = async {
            VOICE_MICROPHONE_MUTED.store(true, Ordering::Relaxed);
            event_tx
                .send(ringing(SignallingStatus::Ringing))
                .await
                .unwrap();
            event_tx
                .send(ringing(SignallingStatus::Connecting))
                .await
                .unwrap();
            for _ in 0..1000 {
                if snapshots() == 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(microphone_muted(), "mute set while ringing holds");
            event_tx
                .send(TelephonyServiceEvent::CallTerminated {
                    link_id: link,
                    reason: None,
                })
                .await
                .unwrap();
            for _ in 0..1000 {
                if !microphone_muted() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(!microphone_muted(), "the call's end takes its mute");
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let names: Vec<Option<String>> = emitted
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, payload)| payload.get("active_call").filter(|c| !c.is_null()))
            .map(|call| call.get("remote_name")?.as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            names,
            [Some("Jo Lindqvist".into()), Some("Jo Lindqvist".into())]
        );
        assert!(
            state.voice_call_name.lock().unwrap().is_none(),
            "forgotten at the end"
        );
    }

    /// A control that met no call or another link's (the far side ended first, a
    /// second tap, both ends at once) shows the apps no error, hang-up or not;
    /// every other error still does.
    #[tokio::test]
    async fn a_control_that_met_no_call_shows_no_error() {
        let _mute = MUTE_TESTS.lock().await;
        let emitted = Arc::new(Emitted::default());
        let tmp =
            std::env::temp_dir().join(format!("ratspeak-voice-hangup-test-{}", std::process::id()));
        let pool = r2d2::Pool::builder()
            .max_size(2)
            .build(SqliteConnectionManager::memory())
            .unwrap();
        db::init_schema(&pool).unwrap();
        let state = Arc::new(AppState::new(
            DashboardConfig::new(tmp),
            pool,
            emitted.clone(),
        ));
        let (control_tx, _control_rx) = mpsc::channel(4);
        let (event_tx, event_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let no_call = lxst_telephony::Error::NoActiveCall.to_string();
        let other_link = lxst_telephony::Error::WrongActiveLink.to_string();
        let error = |message: &str| TelephonyServiceEvent::Error {
            message: message.into(),
        };
        let told = |message: &str| {
            emitted.0.lock().unwrap().iter().any(|(_, payload)| {
                payload.get("message").and_then(|text| text.as_str()) == Some(message)
            })
        };
        let feed = async {
            // No hang-up asked for: the far side's end landed first. A real error after them
            // shows they were handled before the hang-up below.
            event_tx.send(error(&no_call)).await.unwrap();
            event_tx.send(error(&other_link)).await.unwrap();
            event_tx.send(error("call failed")).await.unwrap();
            for _ in 0..1000 {
                if told("call failed") {
                    break;
                }
                tokio::task::yield_now().await;
            }
            state.voice_hangup_requested.store(true, Ordering::SeqCst);
            event_tx.send(error(&no_call)).await.unwrap();
            event_tx.send(error("line is busy")).await.unwrap();
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let errors: Vec<String> = emitted
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(event, payload)| {
                event == <events::VoiceCallUpdate as ratspeak_api::Event>::NAME
                    && payload.get("type").and_then(|kind| kind.as_str()) == Some("error")
            })
            .filter_map(|(_, payload)| payload.get("message")?.as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            errors,
            ["call failed".to_string(), "line is busy".to_string()]
        );
    }

    fn call_updates(emitted: &Emitted) -> Vec<serde_json::Value> {
        emitted
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(event, _)| event == <events::VoiceCallUpdate as ratspeak_api::Event>::NAME)
            .map(|(_, payload)| payload.clone())
            .collect()
    }

    fn voice_test_state(name: &str, emitted: Arc<Emitted>) -> Arc<AppState> {
        let tmp =
            std::env::temp_dir().join(format!("ratspeak-voice-{name}-{}", std::process::id()));
        let pool = r2d2::Pool::builder()
            .max_size(2)
            .build(SqliteConnectionManager::memory())
            .unwrap();
        db::init_schema(&pool).unwrap();
        Arc::new(AppState::new(DashboardConfig::new(tmp), pool, emitted))
    }

    /// Once a call is talking, its link's round trip and keepalive reach the
    /// diagnostics log, once per call.
    #[tokio::test]
    async fn an_established_call_logs_its_links_round_trip_and_keepalive() {
        use tracing_subscriber::Layer;
        use tracing_subscriber::layer::SubscriberExt;

        #[derive(Clone, Default)]
        struct Lines(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let lines = Lines::default();
        let writer = lines.clone();
        let _log = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(move || writer.clone())
                    .with_filter(tracing_subscriber::filter::filter_fn(
                        ratspeak_diagnostics::metadata_allowed,
                    )),
            ),
        );
        let logged = || {
            String::from_utf8(lines.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .filter(|line| line.contains("LXST call link established"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };

        let _mute = MUTE_TESTS.lock().await;
        let state = voice_test_state("link-timing", Arc::new(Emitted::default()));
        let (control_tx, mut control_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(8);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let (timed, untimed) = ([0x91; 16], [0x92; 16]);
        let established = |link| {
            TelephonyServiceEvent::Snapshot(TelephonyRuntimeSnapshot {
                external_busy: false,
                pending_link_count: 0,
                active_call: Some(ActiveCallSnapshot {
                    link_id: link,
                    remote_identity: [0x93; 16],
                    role: CallRole::Incoming,
                    status: SignallingStatus::Established,
                    profile: None,
                    mode: None,
                    answered: true,
                    transmit_squelched: false,
                }),
            })
        };
        let feed = async {
            for link in [timed, timed, untimed] {
                event_tx.send(established(link)).await.unwrap();
            }
            for _ in 0..10_000 {
                if logged().len() == 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            drop(event_tx);
        };
        let answer = async {
            let mut queried = Vec::new();
            while queried.len() < 2 {
                match control_rx.recv().await {
                    Some(TelephonyControl::QueryLinkTiming { link_id, reply }) => {
                        queried.push(link_id);
                        let _ =
                            reply.send((link_id == timed).then_some(lxst_telephony::LinkTiming {
                                rtt: Duration::from_millis(250),
                                keepalive: Duration::from_secs_f64(51.43),
                            }));
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            queried
        };
        let ((), (), queried) = tokio::join!(
            drive_voice_events(state, control_tx, event_rx, audio_rx),
            feed,
            answer
        );
        assert_eq!(queried, [timed, untimed], "once per call");
        let logged = logged();
        assert_eq!(logged.len(), 2, "{logged:#?}");
        assert!(logged[0].contains("rtt_ms=250"), "{}", logged[0]);
        assert!(logged[0].contains("keepalive_secs=51.4"), "{}", logged[0]);
        assert!(
            logged[1].contains("link_timing_unavailable"),
            "{}",
            logged[1]
        );
    }

    /// rsLXST refuses a dial on a busy line with an error alone; the apps hear
    /// the dial failed, so none waits on Calling… for a call that never began.
    #[tokio::test]
    async fn a_dial_the_call_service_refuses_fails_as_a_dial() {
        let emitted = Arc::new(Emitted::default());
        let state = voice_test_state("refused-dial", emitted.clone());
        let (control_tx, _control_rx) = mpsc::channel(4);
        let (event_tx, event_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let busy = || TelephonyServiceEvent::Error {
            message: lxst_telephony::Error::LineBusy.to_string(),
        };
        let (refused, taken) = ([0x51; 16], [0x52; 16]);
        let feed = async {
            *dial_request(&state) = Some(refused);
            event_tx.send(busy()).await.unwrap();
            for _ in 0..1000 {
                if !call_updates(&emitted).is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            // A dial taken up is no longer the one a later busy line refused.
            *dial_request(&state) = Some(taken);
            event_tx
                .send(TelephonyServiceEvent::OutgoingCallPending {
                    remote_identity: taken,
                })
                .await
                .unwrap();
            event_tx.send(busy()).await.unwrap();
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let kinds: Vec<(String, String)> = call_updates(&emitted)
            .iter()
            .map(|update| {
                (
                    update["type"].as_str().unwrap_or_default().to_owned(),
                    update["remote_identity"]
                        .as_str()
                        .or(update["message"].as_str())
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("outgoing_failed".into(), hex::encode(refused)),
                ("outgoing_pending".into(), hex::encode(taken)),
                ("error".into(), "line is busy".into()),
            ]
        );
        assert!(dial_request(&state).is_none());
    }

    /// A hang-up that met no call (the dial was refused, or the call had already
    /// gone) says the host has no call, to the apps and in `voice_status`.
    #[tokio::test]
    async fn a_hang_up_that_met_no_call_ends_it_for_the_apps() {
        let emitted = Arc::new(Emitted::default());
        let state = voice_test_state("empty-hangup", emitted.clone());
        let (control_tx, _control_rx) = mpsc::channel(4);
        let (event_tx, event_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let no_call = || TelephonyServiceEvent::Error {
            message: lxst_telephony::Error::NoActiveCall.to_string(),
        };
        let feed = async {
            // Not a hang-up's: nothing is said.
            event_tx.send(no_call()).await.unwrap();
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert!(call_updates(&emitted).is_empty());
            assert!(voice_status(&state).snapshot.is_none());
            state.voice_hangup_requested.store(true, Ordering::SeqCst);
            event_tx.send(no_call()).await.unwrap();
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let updates = call_updates(&emitted);
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(updates[0]["type"], "snapshot");
        assert!(updates[0]["active_call"].is_null());
        let status = voice_status(&state)
            .snapshot
            .expect("a snapshot with no call");
        assert!(status.active_call.is_none());
        assert!(!state.voice_hangup_requested.load(Ordering::SeqCst));
    }

    /// A caller turned away is hung up by the link it called on, so a hang-up
    /// that lands after it left can never end the next caller's ring.
    #[tokio::test]
    async fn a_refused_caller_is_hung_up_by_its_own_link() {
        let _mute = MUTE_TESTS.lock().await;
        let emitted = Arc::new(Emitted::default());
        let state = voice_test_state("refused-by-link", emitted.clone());
        db::save_identity(&state.db, "identity-a", "lxmf-a", "Me", "Me");
        db::set_active_identity(&state.db, "identity-a").unwrap();
        let (control_tx, mut control_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(8);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let link = [0x71; 16];
        let feed = async {
            event_tx
                .send(TelephonyServiceEvent::IncomingCall {
                    link_id: link,
                    remote_identity: [0x72; 16],
                })
                .await
                .unwrap();
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let mut hangups = Vec::new();
        while let Ok(control) = control_rx.try_recv() {
            match control {
                TelephonyControl::HangupExact {
                    expected_link_id, ..
                } => hangups.push(Some(expected_link_id)),
                TelephonyControl::Hangup { .. } => hangups.push(None),
                _ => {}
            }
        }
        assert_eq!(hangups, [Some(link)]);
    }

    /// Blocked callers meet Busy in rsLXST as they identify, never a ring: the
    /// call service hears of every block as it is made, and of nothing twice.
    #[tokio::test]
    async fn the_call_service_learns_each_block() {
        // On disk: the sync reads on its own connection.
        let root = tempfile::tempdir().unwrap();
        let pool = db::init_pool(root.path()).unwrap();
        db::init_schema(&pool).unwrap();
        let state = Arc::new(AppState::new(
            DashboardConfig::new(root.path().join("config")),
            pool,
            Arc::new(Emitted::default()),
        ));
        db::save_identity(&state.db, "identity-a", "lxmf-a", "Me", "Me");
        db::set_active_identity(&state.db, "identity-a").unwrap();
        let remote = [0x44; 16];
        let blocked_peer = lxmf_destination_for_identity(remote);
        let stranger = lxmf_destination_for_identity([0x45; 16]);
        db::save_contact(&state.db, &stranger, Some("Al"), "trusted", "identity-a");
        let (control_tx, mut control_rx) = mpsc::channel(8);
        let sync = ratspeak_common::session::spawn(sync_call_access(state.clone(), control_tx));
        async fn next_policy(
            rx: &mut mpsc::Receiver<TelephonyControl>,
        ) -> Option<CallerAccessPolicy> {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(TelephonyControl::SetAccessPolicy(policy))) => Some(policy),
                Ok(other) => panic!("unexpected control (closed: {})", other.is_none()),
                Err(_) => None,
            }
        }
        let first = next_policy(&mut control_rx)
            .await
            .expect("a policy at start");
        assert!(first.blocked.is_empty());

        db::block_contact(&state.db, &blocked_peer, "Jo", "identity-a");
        db::block_contact(
            &state.db,
            &lxmf_destination_for_identity([0x46; 16]),
            "Unseen",
            "identity-a",
        );
        db::touch_identity_activity_updates(
            &state.db,
            "identity-a",
            &[db::IdentityActivityUpdate {
                dest_hash: blocked_peer.clone(),
                timestamp: 1.0,
                display_name: None,
                status: None,
                last_interface: None,
                identity_hash: Some(hex::encode(remote)),
                services: vec![LXMF_DELIVERY_DESTINATION_NAME.to_string()],
                clear_ratspeak_services: false,
                lxmf_compression_support: None,
                announce_emitted: None,
            }],
        );
        state.call_access_changed();
        let policy = next_policy(&mut control_rx)
            .await
            .expect("a policy after the block");
        assert_eq!(policy.allowed, CallerAllowPolicy::All);
        assert_eq!(policy.blocked, [remote]);

        state.call_access_changed();
        assert!(
            tokio::time::timeout(Duration::from_millis(300), control_rx.recv())
                .await
                .is_err(),
            "an unchanged policy is not sent again"
        );
        drop(control_rx);
        tokio::time::timeout(Duration::from_secs(5), sync)
            .await
            .expect("the sync ends with the call service")
            .unwrap();
    }

    /// Calls that ring here are logged as they ended: one answered here (rsLXST
    /// reports it established at once) as answered, one that rang out as missed.
    #[tokio::test]
    async fn incoming_calls_are_logged_as_answered_or_missed() {
        let _mute = MUTE_TESTS.lock().await;
        let emitted = Arc::new(Emitted::default());
        let state = voice_test_state("incoming-log", emitted.clone());
        db::save_identity(&state.db, "identity-a", "lxmf-a", "Me", "Me");
        db::set_active_identity(&state.db, "identity-a").unwrap();
        let remote = [0x43; 16];
        let peer = lxmf_destination_for_identity(remote);
        db::save_contact(&state.db, &peer, Some("Jo"), "trusted", "identity-a");
        let (control_tx, _control_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(8);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let snapshot = |link, status, answered| {
            TelephonyServiceEvent::Snapshot(TelephonyRuntimeSnapshot {
                external_busy: false,
                pending_link_count: 0,
                active_call: Some(ActiveCallSnapshot {
                    link_id: link,
                    remote_identity: remote,
                    role: CallRole::Incoming,
                    status,
                    profile: None,
                    mode: None,
                    answered,
                    transmit_squelched: false,
                }),
            })
        };
        let (answered, rang_out) = ([0x61; 16], [0x62; 16]);
        let feed = async {
            for (link, answer) in [(answered, true), (rang_out, false)] {
                event_tx
                    .send(TelephonyServiceEvent::IncomingCall {
                        link_id: link,
                        remote_identity: remote,
                    })
                    .await
                    .unwrap();
                event_tx
                    .send(snapshot(link, SignallingStatus::Ringing, false))
                    .await
                    .unwrap();
                if answer {
                    event_tx
                        .send(snapshot(link, SignallingStatus::Established, true))
                        .await
                        .unwrap();
                }
                event_tx
                    .send(TelephonyServiceEvent::CallTerminated {
                        link_id: link,
                        reason: None,
                    })
                    .await
                    .unwrap();
            }
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        let logged: Vec<(String, String, String)> =
            db::call_history(&state.db, "identity-a", 10, None)
                .unwrap()
                .into_iter()
                .rev()
                .map(|call| (call.peer, call.direction, call.outcome))
                .collect();
        assert_eq!(
            logged,
            [
                (peer.clone(), "incoming".into(), "answered".into()),
                (peer.clone(), "incoming".into(), "missed".into()),
            ]
        );
        assert_eq!(db::missed_unseen_calls(&state.db, "identity-a"), 1);
    }

    #[test]
    fn output_resampler_uses_decoded_frame_channel_count() {
        let frame = RawAudioFrame::new(1, vec![0.0; 640]).unwrap();

        let converted = resample_output_frame(&frame, 24_000, 48_000, 2);

        assert_eq!(converted.len(), 1_280 * 2);
    }

    #[test]
    fn output_resampler_handles_medium_quality_frame_shape() {
        let frame = RawAudioFrame::new(
            1,
            vec![0.0; Profile::QualityMedium.sample_frames_per_packet()],
        )
        .unwrap();

        let converted = resample_output_frame(&frame, 24_000, 48_000, 2);

        assert_eq!(converted.len(), 2_880 * 2);
    }

    #[test]
    fn a_desktop_speaker_gets_the_decoded_level_on_every_channel() {
        let tone = test_signals::sine(1.0, 1_000.0, test_signals::linear(-12.0));
        let frame = RawAudioFrame::new(1, tone).unwrap();
        for (rate, channels) in [(48_000, 1), (48_000, 2), (44_100, 2), (96_000, 6)] {
            let converted = resample_output_frame(&frame, 48_000, rate, channels);
            for channel in 0..channels {
                let samples: Vec<f32> = converted
                    .iter()
                    .skip(channel)
                    .step_by(channels)
                    .copied()
                    .collect();
                let level = test_signals::level(&samples);
                assert!(
                    (level.rms_dbfs - (-15.05)).abs() < 0.1,
                    "{rate} Hz, channel {channel} of {channels}: {level}"
                );
            }
        }
    }

    #[test]
    fn profile_adaptation_prefers_high_quality_immediately() {
        let link_id = [0x42; 16];
        let mut adaptation = VoiceProfileAdaptation::new();

        assert_eq!(
            adaptation.next_profile(link_id, Profile::QualityMedium),
            Some(Profile::QualityHigh)
        );
        adaptation.mark_switch(Profile::QualityHigh);
        assert!(adaptation.pending_switch(link_id, Profile::QualityMedium));

        assert_eq!(
            adaptation.next_profile(link_id, Profile::QualityMedium),
            None
        );
        assert!(adaptation.pending_switch(link_id, Profile::QualityMedium));

        assert_eq!(adaptation.next_profile(link_id, Profile::QualityHigh), None);
        assert!(!adaptation.pending_switch(link_id, Profile::QualityHigh));
    }

    #[test]
    fn fade_in_ramps_once_without_changing_length() {
        let mut samples = vec![1.0; 4];
        let mut remaining = 4;

        apply_fade_in(&mut samples, &mut remaining, 4);

        assert_eq!(samples, vec![0.25, 0.5, 0.75, 1.0]);
        assert_eq!(remaining, 0);

        apply_fade_in(&mut samples, &mut remaining, 4);
        assert_eq!(samples, vec![0.25, 0.5, 0.75, 1.0]);
    }

    #[test]
    fn voice_input_processor_gates_low_level_room_noise() {
        let mut processor = VoiceInputProcessor::new(1, 48_000);
        let mut loudest = 0.0_f32;

        for _ in 0..8 {
            let mut samples = sine_samples(0.0025, 960, 64.0);
            processor.process(&mut samples);
            loudest = loudest.max(
                samples
                    .iter()
                    .map(|sample| sample.abs())
                    .fold(0.0, f32::max),
            );
        }

        assert!(loudest < 0.006, "noise gate allowed {loudest}");
        assert!(
            processor.agc_gain < 1.4,
            "AGC pumped noise to {}",
            processor.agc_gain
        );
    }

    #[test]
    fn voice_input_processor_preserves_close_speech_level() {
        let mut processor = VoiceInputProcessor::new(1, 48_000);
        let mut samples = sine_samples(0.08, 960, 64.0);

        processor.process(&mut samples);

        let rms = frame_rms(&samples);
        assert!(rms > 0.03, "speech RMS was gated too aggressively: {rms}");
    }

    #[test]
    fn voice_input_processor_keeps_sentence_tails_open() {
        let mut processor = VoiceInputProcessor::new(1, 48_000);

        for _ in 0..4 {
            let mut samples = sine_samples(0.08, 960, 64.0);
            processor.process(&mut samples);
        }

        let mut quiet_tail = sine_samples(0.01, 960, 64.0);
        processor.process(&mut quiet_tail);

        let rms = frame_rms(&quiet_tail);
        assert!(
            rms > 0.004,
            "sentence tail was gated too aggressively: {rms}"
        );
    }

    #[test]
    fn input_frame_builder_clear_pending_audio_drops_pre_mute_samples() {
        let mut builder = InputFrameBuilder::new(1, 48_000, 1, 48_000, 4);

        assert!(builder.push_interleaved(&[0.8, 0.8, 0.8]).is_empty());
        assert!(!builder.pending_frame.is_empty());

        builder.clear_pending_audio();
        assert!(builder.pending_frame.is_empty());
        assert!(builder.source_samples.is_empty());

        let frames = builder.push_interleaved(&[0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].samples.iter().all(|sample| sample.abs() < 0.0001));
    }

    /// Audio recorded muted never reaches a frame sent after unmuting.
    #[tokio::test]
    async fn unmuting_drops_audio_recorded_while_muted() {
        let _mute = MUTE_TESTS.lock().await;
        let builder = Arc::new(Mutex::new(InputFrameBuilder::new(1, 48_000, 1, 48_000, 4)));
        let (capture_tx, mut capture_rx) = mpsc::channel(4);

        VOICE_MICROPHONE_MUTED.store(true, Ordering::Relaxed);
        let pushed = push_input_samples(&[0.8, 0.8, 0.8], &builder, &capture_tx);
        VOICE_MICROPHONE_MUTED.store(false, Ordering::Relaxed);
        assert!(pushed.muted);
        assert_eq!(pushed.frames, 0, "not a whole frame yet");

        let pushed = push_input_samples(&[0.0; 5], &builder, &capture_tx);
        assert_eq!((pushed.frames, pushed.muted), (1, false));
        let frame = capture_rx.try_recv().unwrap();
        assert!(
            frame.samples.iter().all(|sample| sample.abs() < 0.0001),
            "{:?}",
            frame.samples
        );
    }

    fn sine_samples(amplitude: f32, len: usize, period_samples: f32) -> Vec<f32> {
        (0..len)
            .map(|index| {
                let phase = index as f32 * std::f32::consts::TAU / period_samples;
                phase.sin() * amplitude
            })
            .collect()
    }

    #[test]
    fn audio_output_queue_primes_with_silence_before_playback() {
        let mut queue = AudioOutputQueue::new(8, 3);
        queue.push_samples(vec![0.25, 0.5]);

        assert_eq!(queue.pop_sample(), 0.0);
        assert_eq!(queue.pop_sample(), 0.0);
        assert_eq!(queue.pop_sample(), 0.0);
        assert_eq!(queue.pop_sample(), 0.25);
        assert_eq!(queue.pop_sample(), 0.5);
        assert_eq!(queue.pop_sample(), 0.0);
    }

    #[test]
    fn audio_output_queue_caps_oldest_samples() {
        let mut queue = AudioOutputQueue::new(4, 0);
        queue.push_samples(vec![0.1, 0.2, 0.3]);
        queue.push_samples(vec![0.4, 0.5, 0.6]);

        assert_eq!(queue.pop_sample(), 0.3);
        assert_eq!(queue.pop_sample(), 0.4);
        assert_eq!(queue.pop_sample(), 0.5);
        assert_eq!(queue.pop_sample(), 0.6);
        assert_eq!(queue.pop_sample(), 0.0);
    }

    #[test]
    fn audio_output_queue_caps_single_large_batch() {
        let mut queue = AudioOutputQueue::new(3, 0);
        queue.push_samples(vec![0.1, 0.2, 0.3, 0.4, 0.5]);

        assert_eq!(queue.pop_sample(), 0.3);
        assert_eq!(queue.pop_sample(), 0.4);
        assert_eq!(queue.pop_sample(), 0.5);
        assert_eq!(queue.pop_sample(), 0.0);
    }

    #[test]
    fn full_audio_session_failures_retry_with_bounded_exact_link_backoff() {
        let now = Instant::now();
        let failure = VoiceAudioFailure {
            link_id: [0x44; 16],
            profile: Profile::QualityHigh,
            attempts: 1,
            next_retry_at: now + VOICE_AUDIO_RECOVERY_INITIAL_DELAY,
        };

        assert!(failure.matches([0x44; 16], Profile::QualityHigh));
        assert!(!failure.matches([0x45; 16], Profile::QualityHigh));
        assert!(!failure.ready_to_retry(now));
        assert!(
            failure.ready_to_retry(
                now + VOICE_AUDIO_RECOVERY_INITIAL_DELAY + Duration::from_millis(1)
            )
        );
        assert_eq!(audio_recovery_delay(0), VOICE_AUDIO_RECOVERY_INITIAL_DELAY);
        assert_eq!(
            audio_recovery_delay(u32::MAX),
            VOICE_AUDIO_RECOVERY_MAX_DELAY
        );
    }

    #[test]
    fn finite_memo_output_reports_only_pcm_consumed_by_the_device_callback() {
        let mut queue = FiniteAudioOutput::new(vec![0.25, -0.5, 0.75], 1);
        let mut output = [9.0; 4];

        let consumed = queue.fill_f32(&mut output);

        assert_eq!(consumed, 2);
        assert_eq!(output, [-0.5, 0.75, 0.0, 0.0]);
        assert!(queue.is_empty());
    }

    #[test]
    fn finite_memo_output_converts_without_allocating_in_the_audio_callback() {
        let mut signed = FiniteAudioOutput::new(vec![-1.0, 0.0, 1.0], 0);
        let mut signed_output = [7i16; 4];
        assert_eq!(signed.fill_i16(&mut signed_output), 3);
        assert_eq!(signed_output, [i16::MIN + 1, 0, i16::MAX, 0]);

        let mut unsigned = FiniteAudioOutput::new(vec![-1.0, 0.0, 1.0], 0);
        let mut unsigned_output = [7u16; 4];
        assert_eq!(unsigned.fill_u16(&mut unsigned_output), 3);
        assert_eq!(unsigned_output[0], 0);
        assert_eq!(unsigned_output[1], u16::MAX / 2);
        assert_eq!(unsigned_output[2], u16::MAX);
        assert_eq!(unsigned_output[3], u16::MAX / 2);
    }

    #[test]
    fn finite_memo_output_rejects_growth_past_its_pcm_budget() {
        let mut queue = FiniteAudioOutput::bounded(3);
        queue.push_samples(vec![0.1, 0.2]).unwrap();

        assert!(queue.push_samples(vec![0.3, 0.4]).is_err());
        assert_eq!(queue.len(), 2);
    }

    #[test]
    fn finite_memo_completion_uses_exact_submitted_samples_after_input_is_sealed() {
        let input_complete = AtomicBool::new(false);
        let submitted_samples = AtomicU64::new(1_608);

        assert!(!finite_output_finished(
            &input_complete,
            &submitted_samples,
            1_608
        ));
        input_complete.store(true, Ordering::Release);
        assert!(!finite_output_finished(
            &input_complete,
            &submitted_samples,
            1_607
        ));
        assert!(finite_output_finished(
            &input_complete,
            &submitted_samples,
            1_608
        ));

        // A seek may leave a non-millisecond-aligned tail as well. Completion
        // follows the actual enqueued PCM, not a rounded millisecond target.
        submitted_samples.store(1_296, Ordering::Release);
        assert!(finite_output_finished(
            &input_complete,
            &submitted_samples,
            1_296
        ));
    }

    async fn within(deadline: Duration, done: impl Fn() -> bool) -> bool {
        let until = Instant::now() + deadline;
        while !done() {
            if Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        true
    }

    /// Holds `thread` inside a device call until the sender is used.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn hold_audio_thread(
        thread: &'static host_audio::AudioThread,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _ = thread.run_blocking(Duration::from_secs(60), move |_| {
                let _ = started.send(());
                let _ = held.recv();
            });
        });
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        (release, holder)
    }

    /// On a Mac, a microphone whose CoreAudio open never returned
    /// wedged the call actor, so the call stayed ringing and hang-up did
    /// nothing. With both audio threads stuck, the call is established, ends
    /// at once, and nothing its devices open late is taken up.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[tokio::test]
    async fn a_device_that_never_opens_never_holds_up_the_call() {
        let emitted = Arc::new(Emitted::default());
        let state = voice_test_state("stuck-audio", emitted.clone());
        let (output_release, output_holder) =
            hold_audio_thread(host_audio::AudioThread::output().unwrap());
        let (input_release, input_holder) =
            hold_audio_thread(host_audio::AudioThread::input().unwrap());
        let (control_tx, _control_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(8);
        let (_audio_tx, audio_rx) = mpsc::channel(1);
        let link = [0x5a; 16];
        let established = TelephonyServiceEvent::Snapshot(TelephonyRuntimeSnapshot {
            external_busy: false,
            pending_link_count: 0,
            active_call: Some(ActiveCallSnapshot {
                link_id: link,
                remote_identity: [0x42; 16],
                role: CallRole::Incoming,
                status: SignallingStatus::Established,
                profile: Some(VOICE_INITIAL_PROFILE),
                mode: None,
                answered: true,
                transmit_squelched: false,
            }),
        });
        let count = |kind: &str| {
            call_updates(&emitted)
                .iter()
                .filter(|update| update.get("type").and_then(|kind| kind.as_str()) == Some(kind))
                .count()
        };
        let feed = async {
            event_tx.send(established).await.unwrap();
            assert!(
                within(Duration::from_secs(1), || count("snapshot") == 1).await,
                "the established call is reported while its devices open"
            );
            event_tx
                .send(TelephonyServiceEvent::CallTerminated {
                    link_id: link,
                    reason: None,
                })
                .await
                .unwrap();
            assert!(
                within(Duration::from_secs(1), || count("terminated") == 1).await,
                "the hang-up lands while the devices still have not answered"
            );
            drop(event_tx);
        };
        tokio::join!(
            drive_voice_events(state.clone(), control_tx, event_rx, audio_rx),
            feed
        );
        output_release.send(()).unwrap();
        input_release.send(()).unwrap();
        output_holder.join().unwrap();
        input_holder.join().unwrap();
        for thread in [
            host_audio::AudioThread::output().unwrap(),
            host_audio::AudioThread::input().unwrap(),
        ] {
            assert_eq!(thread.run(host_audio::DEADLINE, |_| ()).await, Ok(()));
        }
        assert_eq!(count("audio"), 0, "no late devices were taken up");
    }

    /// A call whose microphone is refused or never opens goes on listen-only,
    /// says so and retries it; one with neither side fails as audio.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[tokio::test]
    async fn a_call_without_its_microphone_goes_on_listen_only() {
        let devices = AudioDevices::default();
        let thread: &'static host_audio::AudioThread = Box::leak(Box::new(
            host_audio::AudioThread::spawn("test-call-audio").unwrap(),
        ));
        let speaker = || async {
            let stream = thread
                .run(host_audio::DEADLINE, |streams| streams.keep(()))
                .await
                .unwrap();
            Ok(OpenedSpeaker {
                stream,
                queue: Arc::new(Mutex::new(AudioOutputQueue::new(48_000, 0))),
                sample_rate: 48_000,
                channels: 1,
            })
        };
        let link = [0x61; 16];
        let (control_tx, mut control_rx) = mpsc::channel(8);
        let log = Arc::new(crate::audio_device::CallAudioLog::default());
        let session = VoiceAudioSession::start(
            &devices,
            link,
            Profile::QualityHigh,
            OpenedCallAudio {
                microphone: Some(Err(MICROPHONE_REFUSED.to_string())),
                speaker: Some(speaker().await),
            },
            control_tx.clone(),
            Arc::clone(&log),
        )
        .await
        .expect("listen-only");
        assert!(session.speaker && !session.microphone);
        assert_eq!(session.warnings, [MICROPHONE_REFUSED.to_string()]);
        assert!(matches!(
            control_rx.try_recv(),
            Ok(TelephonyControl::StartAudioReceiveStream { .. })
        ));
        assert!(control_rx.try_recv().is_err(), "no microphone stream");
        let later = Instant::now() + VOICE_AUDIO_RECOVERY_MAX_DELAY;
        assert_eq!(
            session.missing_sides_due(later),
            AudioSides {
                microphone: true,
                speaker: false,
            }
        );
        drop(session);

        let failed = VoiceAudioSession::start(
            &devices,
            link,
            Profile::QualityHigh,
            OpenedCallAudio {
                microphone: Some(Err(MICROPHONE_UNDECIDED.to_string())),
                speaker: Some(Err("The audio device is not responding".to_string())),
            },
            control_tx,
            log,
        )
        .await;
        let message = failed.err().expect("no audio at all");
        assert!(message.contains(MICROPHONE_UNDECIDED), "{message}");
        assert!(message.contains("not responding"), "{message}");
    }
}
