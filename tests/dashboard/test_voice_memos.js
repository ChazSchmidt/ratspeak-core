#!/usr/bin/env node
'use strict';

// Host side of voice messages: commands, the Ogg/Opus runtime and where the audio
// runs. Desktop hosts open the microphone and speaker themselves; Android and iOS
// hosts record and play through Ratspeak, the attached audio device. The
// recorder and player UI are covered with the messenger.

var assert = require('assert');
var fs = require('fs');
var path = require('path');

var root = path.join(__dirname, '..', '..');
function read(relative) {
    return fs.readFileSync(path.join(root, relative), 'utf8');
}

var capture = read('crates/ratspeak-runtime/src/voice.rs');
var runtime = read('crates/ratspeak-runtime/src/voice_memo.rs');
var oggOpus = read('crates/ratspeak-runtime/src/voice_memo/ogg_opus.rs');
var commands = read('crates/ratspeak-host/src/commands/voice.rs');
var messagingCommands = read('crates/ratspeak-host/src/commands/messaging.rs');
var registry = read('crates/ratspeak-host/src/registry.rs');
var systemCommands = read('crates/ratspeak-host/src/commands/system.rs');
var iosPlatform = read('crates/ratspeak-runtime/src/platform_ios.rs');
var remote = read('crates/ratspeak-runtime/src/voice/remote.rs');
var androidService = read('android/network-host/src/main/java/org/ratspeak/android/RatspeakService.kt');
var androidManifest = read('android/network-host/src/main/AndroidManifest.xml');
var iosInfo = read('src-tauri/Info.plist');

for (var command of [
    'voice_memo_start',
    'voice_memo_status',
    'voice_memo_pause',
    'voice_memo_stop',
    'voice_memo_cancel',
    'send_lxmf_voice_message',
    'voice_memo_playback_start',
    'voice_memo_playback_session_stop',
    'voice_memo_decode_data',
    'voice_memo_decode_stored',
    'voice_memo_inspect_stored',
]) {
    assert(commands.includes('fn ' + command), command + ' command must exist');
    assert(registry.includes('voice::' + command + ','), command + ' must be registered');
}

assert(commands.includes('begin_attachment_staging('));
assert(commands.includes('take_retryable_attachment_staging(&args.staging_token)'));
assert(commands.includes('crate::voice_memo::inspect_voice_memo_format(&inspection_bytes, format)'));
assert(commands.includes('crate::commands::messaging::queue_prepared_audio('));
assert(messagingCommands.includes('send_audio_message_with_preference_report(AudioMessageRequest'));
assert(!commands.includes('.lxvm') && !messagingCommands.includes('.lxvm'));

assert(runtime.includes('const PROFILE: Profile = Profile::QualityMedium'));
assert(runtime.includes('VOICE_MEMO_MAX_DURATION_MS: u32 = 5 * 60 * 1_000'));
assert(runtime.includes('VOICE_MEMO_MAX_GENERATED_OGG_BYTES < rns_protocol::resource::MAX_EFFICIENT_SIZE'));
assert(oggOpus.includes('b"OpusHead"') && oggOpus.includes('b"OpusTags"'));
assert(oggOpus.includes('maximum_recording_ogg_size_matches_the_compile_time_resource_bound'));
assert(oggOpus.includes('data.len() > VOICE_MEMO_MAX_AUDIO_BYTES'));
assert(runtime.includes('struct NativeVoiceMemoSource') &&
    runtime.includes('NATIVE_PLAYBACK_REFILL_TARGET_MS'),
    'native playback must incrementally decode the bounded Ogg/Opus packet stream');
assert(capture.includes('remote::start_capture(devices') &&
    capture.includes('remote::MemoOutput::start(devices') &&
    remote.includes('AudioPurpose::MemoRecord') &&
    remote.includes('AudioPurpose::MemoPlay'),
    'Android and iOS hosts record and play memos through the attached device');
assert(runtime.includes('runtime.block_on(drive_native_playback(') &&
    runtime.includes('command_tx: mpsc::Sender<PlaybackCommand>'),
    'native mobile audio objects must remain inside their dedicated blocking worker');
assert(capture.includes('MICROPHONE_CAPTURE_RETRY_DELAYS'));
assert(capture.includes('host.input_devices()'),
    'capture startup must fall back from a stale CoreAudio default device');
assert(capture.includes('reserve_call_audio'));
assert(capture.includes('release_call_audio'));
assert(capture.includes('VOICE_MEMO_OUTPUT_BUFFER_MS') &&
    capture.includes('FiniteAudioOutput::bounded(max_samples)') &&
    capture.includes('.try_lock()'),
    'iOS native memo output must use a fixed PCM ring without blocking its realtime callback');
assert(runtime.includes('call_audio_reserved'));
assert(runtime.includes('_platform_audio_session'));
assert(commands.includes('VOICE_MEMO_START_UNAVAILABLE'));
assert(commands.includes('reserve_call_audio'));
assert(commands.includes('release_call_audio'));
assert(commands.includes('let playback = tokio::task::spawn_blocking(move || {'));
assert(systemCommands.includes('mobile_background_voice_memo_cancel_failed'));
// The iOS host runs in the packet tunnel, which cannot use the microphone.
assert(!iosPlatform.includes('AVAudioSession'), 'the iOS host opens no audio session');

// Ratspeak Core for Android holds no microphone: Ratspeak records.
assert(!androidManifest.includes('android.permission.RECORD_AUDIO'));
assert(!androidService.includes('FOREGROUND_SERVICE_TYPE_MICROPHONE'));
for (var gone of ['RatspeakVoiceMemoAudio.kt', 'RatspeakVoiceAudio.kt', 'RatspeakCallAudio.kt', 'RatspeakRingtone.kt']) {
    assert(!fs.existsSync(path.join(root, 'android/network-host/src/main/java/org/ratspeak/android', gone)), gone);
}
assert(iosInfo.includes('voice messages'));

console.log('Voice memo host tests passed');
