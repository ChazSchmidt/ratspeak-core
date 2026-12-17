//! What the host process holds stays in it: no core dumps (on Windows, no
//! crash report or dump of a fault), no panic report that quotes its message,
//! and on Linux no other process of the same user reading its memory. On
//! Windows, a closing console, sign-out or shutdown stops the host first.

/// Call once at startup, before any secret is in memory.
pub fn harden() {
    #[cfg(all(unix, not(target_os = "ios")))]
    {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: plain syscalls on this process; failure leaves the defaults.
        unsafe {
            libc::setrlimit(libc::RLIMIT_CORE, &none);
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
            SetUnhandledExceptionFilter,
        };
        use windows_sys::Win32::System::ErrorReporting::{
            WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags,
        };
        // SAFETY: process-wide settings on this process; failure leaves the defaults.
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
            // A fail-fast abort still reaches Windows Error Reporting: without the heap.
            WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
            SetUnhandledExceptionFilter(Some(end_without_report));
        }
    }
    std::panic::set_hook(Box::new(|info| {
        // Never the message: it can quote whatever was at hand, a secret included.
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()));
        tracing::error!(
            location = location.as_deref().unwrap_or("unknown"),
            "the host panicked"
        );
    }));
}

/// A fault ends the host with its exception code, as Windows would, but
/// before Windows Error Reporting can dump its memory.
#[cfg(windows)]
unsafe extern "system" fn end_without_report(
    exception: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: Windows passes valid exception pointers to a top-level filter.
    let code = unsafe {
        exception
            .as_ref()
            .and_then(|pointers| pointers.ExceptionRecord.as_ref())
            .map_or(1, |record| record.ExceptionCode as u32)
    };
    // SAFETY: ends this process; the pseudo-handle needs no closing.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    0
}

/// Windows ends the host soon after its console closes, the user signs out
/// or the system shuts down. Each asks the host to stop, then holds Windows
/// off until it has, within the time Windows allows. A host with no console,
/// or one that loads user32, hears of sign-out and shutdown only through a
/// window, so a hidden one listens for the session's end.
#[cfg(windows)]
pub mod console {
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::Duration;

    use tokio::sync::Notify;
    use windows_sys::Win32::Foundation::{FALSE, HWND, LPARAM, LRESULT, TRUE, WPARAM};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
        SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW,
        WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
    };
    use windows_sys::core::BOOL;

    /// Windows ends a closing console's process, or a session's apps, after five seconds.
    const GRACE: Duration = Duration::from_millis(4500);

    static REQUESTED: OnceLock<Notify> = OnceLock::new();
    static STOPPED: Mutex<bool> = Mutex::new(false);
    static STOPPED_CHANGED: Condvar = Condvar::new();

    fn requested() -> &'static Notify {
        REQUESTED.get_or_init(Notify::new)
    }

    /// Takes over Ctrl+C, Ctrl+Break, closing the console, sign-out and shutdown.
    pub fn install() {
        requested();
        // SAFETY: registers a handler with the signature Windows expects.
        unsafe { SetConsoleCtrlHandler(Some(handler), TRUE) };
        let _ = std::thread::Builder::new()
            .name("session-end".into())
            .spawn(watch_session_end);
    }

    /// Resolves once Windows has asked the process to end.
    pub async fn stop_requested() {
        requested().notified().await
    }

    /// The host has stopped: a waiting handler lets Windows go on.
    pub fn stopped() {
        *STOPPED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        STOPPED_CHANGED.notify_all();
    }

    fn stop_and_wait() {
        requested().notify_one();
        let stopped = STOPPED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = STOPPED_CHANGED.wait_timeout_while(stopped, GRACE, |stopped| !*stopped);
    }

    unsafe extern "system" fn handler(event: u32) -> BOOL {
        match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT => {
                requested().notify_one();
                TRUE
            }
            // Windows ends the process as soon as this returns.
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
                stop_and_wait();
                TRUE
            }
            _ => FALSE,
        }
    }

    /// A hidden top-level window (a message-only one gets no session messages)
    /// and its message loop.
    fn watch_session_end() {
        let class: Vec<u16> = "RatspeakHostSession\0".encode_utf16().collect();
        // SAFETY: the class name outlives registration and the window; every
        // pointer passed is valid or null where Windows allows it.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let window_class = WNDCLASSW {
                lpfnWndProc: Some(session_window),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            if RegisterClassW(&window_class) == 0 {
                return;
            }
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if window.is_null() {
                return;
            }
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    }

    unsafe extern "system" fn session_window(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_QUERYENDSESSION => TRUE as LRESULT,
            // The session may end once this returns.
            WM_ENDSESSION => {
                if wparam != 0 {
                    stop_and_wait();
                }
                0
            }
            // SAFETY: the arguments are the ones Windows passed in.
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    }
}
