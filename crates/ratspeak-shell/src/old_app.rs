//! Ratspeak 1.x still open on the profile (`Blocked::ProfileInUse`): asking it
//! to quit. On macOS the processes holding the owner lock open are asked as a
//! user's Quit asks; elsewhere the gate only says to quit it.

use serde_json::{Value, json};
use tauri::State;

use crate::Shell;

/// Whether this system can ask the old app to quit.
pub const CAN_QUIT: bool = cfg!(target_os = "macos");

/// Ask every process that holds the profile's owner lock open, except this
/// one, to quit. `asked` counts them; the lock frees once each has quit.
#[tauri::command]
pub fn quit_old_app(shell: State<'_, Shell>) -> Value {
    #[cfg(target_os = "macos")]
    {
        let asked = holders(shell.data_root())
            .into_iter()
            .filter(|pid| *pid != std::process::id())
            .filter(|pid| ask_to_quit(*pid))
            .count();
        json!({ "supported": true, "asked": asked })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = shell;
        json!({ "supported": false, "asked": 0 })
    }
}

/// The processes with the owner lock open, as `lsof` lists them.
#[cfg(target_os = "macos")]
fn holders(data_root: &std::path::Path) -> Vec<u32> {
    let lock = data_root.join(ratspeak_ipc_client::OWNER_LOCK_FILE);
    let Ok(output) = std::process::Command::new("/usr/sbin/lsof")
        .arg("-t")
        .arg("--")
        .arg(&lock)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    parse_pids(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn parse_pids(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

/// A Quit as the Dock sends it, so the app saves and closes as usual.
#[cfg(target_os = "macos")]
fn ask_to_quit(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .is_some_and(|app| app.terminate())
}

#[cfg(test)]
mod tests {
    #[test]
    fn lsof_lists_one_process_per_line() {
        assert_eq!(super::parse_pids("812\n 9001\nx\n"), [812, 9001]);
    }
}
