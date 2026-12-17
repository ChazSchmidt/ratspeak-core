//! `ratspeakd` runs the host beside the main run loop, so what macOS queues on
//! the main dispatch queue (CoreBluetooth's callbacks) still runs. No test
//! harness: the check needs the process's real main thread.

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::mpsc;
    use std::time::Duration;

    use ratspeak_host::main_thread::run_beside_main_loop;

    // A loop that never stops would hang the run; fail it instead.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        eprintln!("main_run_loop: the main run loop never stopped");
        std::process::exit(1);
    });

    let ran_on_main = run_beside_main_loop(|| {
        let (tx, rx) = mpsc::channel();
        main_queue::send(tx);
        rx.recv_timeout(Duration::from_secs(10))
    })
    .expect("host thread");
    assert_eq!(
        ran_on_main,
        Ok(true),
        "work queued on the main dispatch queue did not run on the main thread"
    );

    // The host's own main-queue work (microphone authorization) runs there too.
    let host_work_on_main = run_beside_main_loop(|| {
        let (tx, rx) = mpsc::channel();
        ratspeak_host::main_thread::on_main_queue(move || {
            let _ = tx.send(std::thread::current().name() == Some("main"));
        });
        rx.recv_timeout(Duration::from_secs(10))
    })
    .expect("host thread");
    assert_eq!(
        host_work_on_main,
        Ok(true),
        "on_main_queue did not run its work on the main thread"
    );

    // Work that ends before the loop starts still stops it.
    assert_eq!(run_beside_main_loop(|| 7).expect("host thread"), 7);

    // A panicking host stops the loop too, and the panic reaches main.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let outcome = std::panic::catch_unwind(|| run_beside_main_loop(|| panic!("host panicked")));
    std::panic::set_hook(hook);
    assert!(outcome.is_err());
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod main_queue {
    use std::ffi::c_void;
    use std::sync::mpsc::Sender;

    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }

    unsafe extern "C" {
        #[allow(non_upper_case_globals)]
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(
            queue: *const DispatchQueue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    /// Queues work on the main dispatch queue, as CoreBluetooth does with a
    /// manager's callbacks; it reports whether it ran on the main thread.
    pub fn send(tx: Sender<bool>) {
        let context = Box::into_raw(Box::new(tx)).cast::<c_void>();
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, context, report) };
    }

    extern "C" fn report(context: *mut c_void) {
        let tx = unsafe { Box::from_raw(context.cast::<Sender<bool>>()) };
        let _ = tx.send(std::thread::current().name() == Some("main"));
    }
}
