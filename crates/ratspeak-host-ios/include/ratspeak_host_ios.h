// Ratspeak Core's host inside the iOS packet tunnel (libratspeak_host_ios.a).
#ifndef RATSPEAK_HOST_IOS_H
#define RATSPEAK_HOST_IOS_H

#include <stddef.h>
#include <stdint.h>

// ratspeak_host_ios_state(): the host's phase, Android's codes.
#define RATSPEAK_HOST_STARTING 0
#define RATSPEAK_HOST_SERVING 1
#define RATSPEAK_HOST_FAILED 2
#define RATSPEAK_HOST_STOPPED 3

// Starts the host on its own thread and returns at once: 0 when it starts,
// 1 when one already runs, -1 for an unusable argument. `version` may be NULL
// for the library's own. The outcome is ratspeak_host_ios_state().
int32_t ratspeak_host_ios_start(const char *data_root, const char *socket_path, const char *version);

// Stops the host and waits for it, at most 5 s.
void ratspeak_host_ios_stop(void);

int32_t ratspeak_host_ios_state(void);

// Why the host failed or stopped, a static string, or NULL: "storage",
// "profile_busy", "newer_schema", "socket_path", "client_stop", and for
// Ratspeak 1.x data "no_space", "adoption_failed" (the one-time update did not
// finish; the data is unchanged) or "legacy_profile" (left alone).
const char *ratspeak_host_ios_failure(void);

// 0 normal, 1 warning, 2 critical (DISPATCH_MEMORYPRESSURE_*).
void ratspeak_host_ios_memory_pressure(int32_t level);

// What this build opens, {"schema_max": <schema>, "api": "<major.minor>"},
// NUL-terminated in `out`, with or without a host; returns its length, or 0
// when it does not fit in `len`. The tunnel publishes it in host-state.json.
size_t ratspeak_host_ios_build(char *out, size_t len);

// The host's counters as one JSON object, NUL-terminated in `out`; returns its
// length, or 0 when no host serves or it does not fit in `len`.
size_t ratspeak_host_ios_counters(char *out, size_t len);

// The oldest call audio summary after `after` (0 for the first) as one JSON
// object, NUL-terminated in `out`, with its sequence number in `seq`; returns
// its length, or 0 when there is none, no host serves, or it does not fit in
// `len` (`seq` still moves past it).
size_t ratspeak_host_ios_call_audio(uint64_t after, uint64_t *seq, char *out, size_t len);

// The token Ratspeak Core's app presents this run, which no other app can
// read: 64 hex digits, NUL-terminated in `out` (65 bytes suffice); returns its
// length, or 0 when no host serves or it does not fit in `len`.
size_t ratspeak_host_ios_app_token(char *out, size_t len);

// Where the alerts the host posts for an app that cannot post its own go
// (Ratspeak's messages and calls). Each callback gets one NUL-terminated JSON
// string, valid only during the call, and runs under the host's alert lock:
// copy it and return at once, never calling into the host. `post` gets
// {"id", "app", "app_name"?, "title"?, "kind": "message"|"call"|"missed",
// "text", "hint"?, "tap", "answer"?, "decline", "sound"?, "call_back"?,
// "message"?}, where a call's "hint" is a second line under "text", "title"
// (a missed call's caller) titles it in place of "app_name", and a missed
// call's "call_back" and "message" are its actions' links; a later post with
// the same id replaces the alert. `withdraw`
// gets an array of ids. NULL for either clears both.
typedef void (*ratspeak_host_ios_alert_fn)(const char *json);
void ratspeak_host_ios_set_alert_handlers(ratspeak_host_ios_alert_fn post,
                                          ratspeak_host_ios_alert_fn withdraw);

// The app's action on a posted alert: "decline" rejects the call the alert is
// about while it still rings; "seen" (the person tapped it or swiped it away)
// withdraws a counted message alert, whose count starts over. Waits for the
// host, at most 5 s; call it from the tunnel's own queue. 1 declined, 0
// nothing more to do, -1 no host serves, an argument is unusable, or the host
// did not answer.
int32_t ratspeak_host_ios_alert_action(const char *alert_id, const char *action);

// Your devices: the tunnel's IPv6 packets for fdce:b51e:968f::/48. Hand each
// packet read from the tunnel to bridge_input: 0 taken, 1 dropped (no host,
// the bridge not running, or its queue full), -1 for an unusable argument.
// The wake callback runs on a host thread when packets wait after none did;
// it must only schedule a read on the tunnel's queue, which then calls
// bridge_output until it returns 0. bridge_output copies one packet into
// `out` and returns its length; `len` of 1280 (the MTU) always suffices.
// NULL clears the callback.
typedef void (*ratspeak_host_ios_wake_fn)(void *context);
void ratspeak_host_ios_bridge_set_wake(ratspeak_host_ios_wake_fn wake, void *context);
int32_t ratspeak_host_ios_bridge_input(const uint8_t *packet, size_t len);
size_t ratspeak_host_ios_bridge_output(uint8_t *out, size_t len);

#endif
