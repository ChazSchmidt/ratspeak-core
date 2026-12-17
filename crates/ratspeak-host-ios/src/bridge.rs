//! Your devices' packets between the tunnel and the host's bridge
//! ([`TunnelPort`](ratspeak_host::bridge::TunnelPort)): the provider hands
//! each IPv6 packet it reads to `bridge_input` and, once the wake callback
//! runs, pulls what to write with `bridge_output` until it returns 0.
#![cfg_attr(not(target_os = "ios"), allow(dead_code))]

use std::ffi::c_void;
use std::sync::{Arc, RwLock, Weak};

use ratspeak_host::state::AppState;

/// Runs on a host thread when packets wait after none did; it must only
/// schedule a read on the tunnel's queue and return.
pub type WakeCallback = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
struct Wake {
    callback: WakeCallback,
    context: usize,
}

static WAKE: RwLock<Option<Wake>> = RwLock::new(None);
static SERVING: RwLock<Option<Weak<AppState>>> = RwLock::new(None);

/// The host whose bridge the tunnel's packets reach, or none.
pub(crate) fn attach(state: Option<&Arc<AppState>>) {
    if let Some(state) = state {
        state.bridge.tunnel().set_wake(Some(Arc::new(wake)));
    }
    if let Ok(mut slot) = SERVING.write() {
        *slot = state.map(Arc::downgrade);
    }
}

/// Holds the read lock across the call, so clearing the wake waits out one
/// in flight and the tunnel may free its context once that returns.
fn wake() {
    let Ok(wake) = WAKE.read() else {
        return;
    };
    if let Some(wake) = *wake {
        // SAFETY: the tunnel registered this callback and context together.
        unsafe { (wake.callback)(wake.context as *mut c_void) };
    }
}

fn serving() -> Option<Arc<AppState>> {
    SERVING.read().ok()?.as_ref()?.upgrade()
}

/// Sets the wake callback and its context; NULL clears it. Returns once no
/// call of the previous callback is running.
#[unsafe(no_mangle)]
pub extern "C" fn ratspeak_host_ios_bridge_set_wake(
    callback: Option<WakeCallback>,
    context: *mut c_void,
) {
    if let Ok(mut slot) = WAKE.write() {
        *slot = callback.map(|callback| Wake {
            callback,
            context: context as usize,
        });
    }
}

/// One packet the tunnel read: 0 taken, 1 dropped (no host, the bridge not
/// running, or its queue full), -1 for an unusable argument.
///
/// # Safety
/// `packet` is NULL or valid for reads of `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ratspeak_host_ios_bridge_input(packet: *const u8, len: usize) -> i32 {
    if packet.is_null() || len == 0 {
        return -1;
    }
    // SAFETY: the caller's contract above.
    let packet = unsafe { std::slice::from_raw_parts(packet, len) };
    match serving() {
        Some(state) if state.bridge.tunnel().input(packet) => 0,
        _ => 1,
    }
}

/// The next packet to write, copied into `out`; its length, or 0 when none
/// waits. A `len` of the MTU (1280) always suffices.
///
/// # Safety
/// `out` is NULL or valid for writes of `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ratspeak_host_ios_bridge_output(out: *mut u8, len: usize) -> usize {
    if out.is_null() || len == 0 {
        return 0;
    }
    let Some(state) = serving() else {
        return 0;
    };
    // SAFETY: the caller's contract above.
    let out = unsafe { std::slice::from_raw_parts_mut(out, len) };
    state.bridge.tunnel().output(out)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use ratspeak_host::host::Host;

    use super::*;

    static WOKEN: AtomicUsize = AtomicUsize::new(0);
    /// The tests share the one wake slot.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    unsafe extern "C" fn woken(context: *mut c_void) {
        assert_eq!(context as usize, 7);
        WOKEN.fetch_add(1, Ordering::SeqCst);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn packets_reach_only_a_serving_bridge_and_the_wake_is_the_tunnels() {
        let _turn = TURN.lock().await;
        let packet = [0x60u8; 60];
        let mut out = [0u8; 1280];
        // SAFETY: valid buffers, or NULL to be refused.
        unsafe {
            assert_eq!(ratspeak_host_ios_bridge_input(std::ptr::null(), 4), -1);
            assert_eq!(ratspeak_host_ios_bridge_input(packet.as_ptr(), 0), -1);
            assert_eq!(
                ratspeak_host_ios_bridge_input(packet.as_ptr(), packet.len()),
                1
            );
            assert_eq!(ratspeak_host_ios_bridge_output(std::ptr::null_mut(), 9), 0);
            assert_eq!(
                ratspeak_host_ios_bridge_output(out.as_mut_ptr(), out.len()),
                0
            );
        }

        let root = tempfile::tempdir().unwrap();
        let host = Host::start(root.path().into(), "test").await.unwrap();
        attach(Some(&host.state));
        ratspeak_host_ios_bridge_set_wake(Some(woken), 7 as *mut c_void);
        // A desktop host runs no tunnel side, so its port takes nothing.
        // SAFETY: as above.
        unsafe {
            assert_eq!(
                ratspeak_host_ios_bridge_input(packet.as_ptr(), packet.len()),
                1
            );
            assert_eq!(
                ratspeak_host_ios_bridge_output(out.as_mut_ptr(), out.len()),
                0
            );
        }
        wake();
        assert_eq!(WOKEN.load(Ordering::SeqCst), 1);
        ratspeak_host_ios_bridge_set_wake(None, std::ptr::null_mut());
        wake();
        assert_eq!(WOKEN.load(Ordering::SeqCst), 1, "cleared");
        attach(None);
        assert!(serving().is_none());
        tokio::time::timeout(Duration::from_secs(30), host.stop())
            .await
            .unwrap();
    }

    static ENTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static FINISHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    unsafe extern "C" fn slow(_context: *mut c_void) {
        ENTERED.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        FINISHED.store(true, Ordering::SeqCst);
    }

    #[test]
    fn clearing_the_wake_waits_for_a_call_in_flight() {
        let _turn = TURN.blocking_lock();
        ratspeak_host_ios_bridge_set_wake(Some(slow), std::ptr::null_mut());
        let caller = std::thread::spawn(wake);
        while !ENTERED.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        ratspeak_host_ios_bridge_set_wake(None, std::ptr::null_mut());
        assert!(
            FINISHED.load(Ordering::SeqCst),
            "the tunnel could free the context under a running callback"
        );
        caller.join().unwrap();
    }
}
