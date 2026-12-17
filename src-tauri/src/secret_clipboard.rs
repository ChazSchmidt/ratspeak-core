//! Keys and phrases the user copies stay out of clipboard history and are
//! cleared after a minute, or when the app quits, unless something else was
//! copied since.

use ratspeak_shell::ShellError;
use zeroize::Zeroizing;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
pub async fn copy_secret(app: tauri::AppHandle, text: String) -> Result<(), ShellError> {
    #[cfg(target_os = "linux")]
    return linux::copy(&app, Zeroizing::new(text)).await;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        desktop::copy(Zeroizing::new(text))
    }
}

/// Mobile copies through the WebView, inside the user's gesture.
#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
pub async fn copy_secret(text: String) -> Result<(), ShellError> {
    drop(Zeroizing::new(text));
    Err(ShellError::new(
        "unsupported",
        "Secrets are copied through the WebView here",
    ))
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_os = "linux")))]
pub use desktop::forget_now;
#[cfg(target_os = "linux")]
pub use linux::forget_now;

#[cfg(not(any(target_os = "android", target_os = "ios", target_os = "linux")))]
mod desktop {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use arboard::Clipboard;
    use ratspeak_shell::ShellError;
    use zeroize::Zeroizing;

    const CLEAR_AFTER: Duration = Duration::from_secs(60);

    struct Copied {
        id: u64,
        // Kept open: on X11 the copy lives only while its owner does.
        clipboard: Clipboard,
        #[cfg(target_os = "macos")]
        change_count: isize,
        #[cfg(not(target_os = "macos"))]
        text: Zeroizing<String>,
    }

    /// The newest secret copied, until it is cleared.
    static COPIED: Mutex<Option<Copied>> = Mutex::new(None);
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    pub(super) fn copy(text: Zeroizing<String>) -> Result<(), ShellError> {
        let unavailable = |_| ShellError::new("unavailable", "The clipboard is unavailable");
        let mut clipboard = Clipboard::new().map_err(unavailable)?;
        let set = clipboard.set();
        #[cfg(target_os = "macos")]
        let set = arboard::SetExtApple::exclude_from_history(set);
        #[cfg(windows)]
        let set = arboard::SetExtWindows::exclude_from_monitoring(set);
        #[cfg(all(unix, not(target_os = "macos")))]
        let set = arboard::SetExtLinux::exclude_from_history(set);
        set.text(text.as_str()).map_err(unavailable)?;

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        *COPIED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Copied {
            id,
            clipboard,
            #[cfg(target_os = "macos")]
            change_count: change_count(),
            #[cfg(not(target_os = "macos"))]
            text,
        });
        std::thread::spawn(move || {
            std::thread::sleep(CLEAR_AFTER);
            forget(Some(id));
        });
        Ok(())
    }

    /// Clears the newest secret now, if it is still on the clipboard.
    pub fn forget_now() {
        forget(None);
    }

    fn forget(id: Option<u64>) {
        let mut copied = COPIED.lock().unwrap_or_else(PoisonError::into_inner);
        if id.is_some_and(|id| copied.as_ref().is_none_or(|copied| copied.id != id)) {
            return;
        }
        let Some(mut copied) = copied.take() else {
            return;
        };
        if still_on_clipboard(&mut copied) {
            let _ = copied.clipboard.clear();
        }
    }

    // Reading the pasteboard can prompt about another app's content; its
    // change count never does.
    #[cfg(target_os = "macos")]
    fn still_on_clipboard(copied: &mut Copied) -> bool {
        change_count() == copied.change_count
    }

    #[cfg(not(target_os = "macos"))]
    fn still_on_clipboard(copied: &mut Copied) -> bool {
        copied
            .clipboard
            .get()
            .text()
            .is_ok_and(|text| Zeroizing::new(text) == copied.text)
    }

    #[cfg(target_os = "macos")]
    fn change_count() -> isize {
        objc2_app_kit::NSPasteboard::generalPasteboard().changeCount()
    }
}

/// GTK's own clipboard, which follows the window onto Wayland or X11: an X11
/// copy from an unfocused XWayland client may never reach a Wayland session.
#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use gtk::gdk::{Atom, SELECTION_CLIPBOARD};
    use gtk::{Clipboard, TargetEntry, TargetFlags};
    use ratspeak_shell::ShellError;
    use tauri::AppHandle;
    use zeroize::Zeroizing;

    const CLEAR_AFTER: Duration = Duration::from_secs(60);
    const TEXT_TARGETS: [&str; 6] = [
        "text/plain;charset=utf-8",
        "UTF8_STRING",
        "text/plain",
        "STRING",
        "TEXT",
        "COMPOUND_TEXT",
    ];
    /// Keeps the copy out of clipboard managers' history (KDE's convention).
    const HISTORY_HINT: &str = "x-kde-passwordManagerHint";

    /// The copy this app still owns, 0 for none; touched on the main thread only.
    static OWNED: AtomicU64 = AtomicU64::new(0);
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    /// Lives as long as GTK keeps the copy, which ends when anything else is copied.
    struct Owned(u64);

    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = OWNED.compare_exchange(self.0, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
    }

    fn unavailable() -> ShellError {
        ShellError::new("unavailable", "The clipboard is unavailable")
    }

    pub(super) async fn copy(app: &AppHandle, text: Zeroizing<String>) -> Result<(), ShellError> {
        let (sent, set) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = sent.send(set_secret(text));
        })
        .map_err(|_| unavailable())?;
        let id = set.await.map_err(|_| unavailable())??;
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(CLEAR_AFTER).await;
            let _ = app.run_on_main_thread(move || forget(Some(id)));
        });
        Ok(())
    }

    fn set_secret(text: Zeroizing<String>) -> Result<u64, ShellError> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let hint = TEXT_TARGETS.len() as u32;
        let mut targets: Vec<TargetEntry> = TEXT_TARGETS
            .iter()
            .map(|target| TargetEntry::new(target, TargetFlags::empty(), 0))
            .collect();
        targets.push(TargetEntry::new(HISTORY_HINT, TargetFlags::empty(), hint));
        // Before setting: replacing an earlier copy drops its `Owned` there.
        OWNED.store(id, Ordering::SeqCst);
        let owned = Owned(id);
        let set =
            Clipboard::get(&SELECTION_CLIPBOARD).set_with_data(&targets, move |_, data, info| {
                let _ = &owned;
                if info == hint {
                    data.set(&Atom::intern(HISTORY_HINT), 8, b"secret");
                } else {
                    data.set_text(&text);
                }
            });
        if set {
            Ok(id)
        } else {
            Err(unavailable())
        }
    }

    /// Clears the newest secret now, if it is still on the clipboard. Main thread.
    pub fn forget_now() {
        forget(None);
    }

    fn forget(id: Option<u64>) {
        let owned = OWNED.load(Ordering::SeqCst);
        if owned == 0 || id.is_some_and(|id| id != owned) {
            return;
        }
        Clipboard::get(&SELECTION_CLIPBOARD).clear();
    }
}
