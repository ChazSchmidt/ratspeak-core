//! Who holds a profile, beside its owner lock. A Ratspeak 2 host writes an
//! [`OwnerRecord`] right after it takes the lock and removes it when it stops,
//! so a held lock with no live record is a Ratspeak 1.x app. A host that could
//! not open the profile leaves a [`FailureRecord`] saying why, which every
//! launcher reads, whoever started the host.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The holding host's record, in the data root beside [`crate::OWNER_LOCK_FILE`].
pub const OWNER_RECORD_FILE: &str = ".ratspeak-host.owner";
/// Why the last host could not open the profile, in the data root.
pub const FAILURE_RECORD_FILE: &str = ".ratspeak-host.failure";
/// The person turned Ratspeak Core off on this computer; only Turn on clears it.
pub const OFF_MARKER_FILE: &str = ".ratspeak-host.off";
/// The stop a full host asks of an offline one before it takes the profile.
pub const YIELD_REASON: &str = "yield";

/// What the holding host is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    /// Adopting a Ratspeak 1.x profile, once.
    Adopting,
    Serving,
    /// Serving storage alone while Ratspeak Core is off; a full host may
    /// displace it.
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRecord {
    /// `ratspeakd`, or the app embedding the host.
    pub app: String,
    pub version: String,
    pub pid: u32,
    pub phase: Phase,
    /// While adopting: `copy`, `update` or `check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// While adopting: the database's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// Why a host could not open the profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureRecord {
    /// `newer_schema`, `legacy_profile`, `no_space` or `adoption_failed`.
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<i64>,
    /// `no_space`: bytes still to free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_by: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(
        &partial,
        serde_json::to_vec(value).map_err(io::Error::other)?,
    )?;
    std::fs::rename(partial, path)
}

fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

pub fn read_owner(data_root: &Path) -> Option<OwnerRecord> {
    read_json(&data_root.join(OWNER_RECORD_FILE))
}

/// Written only by the process that holds the owner lock.
pub fn write_owner(data_root: &Path, record: &OwnerRecord) -> io::Result<()> {
    write_json(&data_root.join(OWNER_RECORD_FILE), record)
}

pub fn remove_owner(data_root: &Path) -> io::Result<()> {
    remove(&data_root.join(OWNER_RECORD_FILE))
}

pub fn read_failure(data_root: &Path) -> Option<FailureRecord> {
    read_json(&data_root.join(FAILURE_RECORD_FILE))
}

/// Written only by the process that holds the owner lock.
pub fn write_failure(data_root: &Path, record: &FailureRecord) -> io::Result<()> {
    write_json(&data_root.join(FAILURE_RECORD_FILE), record)
}

pub fn remove_failure(data_root: &Path) -> io::Result<()> {
    remove(&data_root.join(FAILURE_RECORD_FILE))
}

/// Whether a host stopped for `reason` leaves Ratspeak Core off: Turn off and
/// Ratspeak's Shut down.
pub fn stop_turns_off(reason: &str) -> bool {
    matches!(reason, "turn off" | "shut_down")
}

pub fn turned_off(data_root: &Path) -> bool {
    data_root.join(OFF_MARKER_FILE).exists()
}

pub fn mark_turned_off(data_root: &Path) -> io::Result<()> {
    std::fs::write(data_root.join(OFF_MARKER_FILE), b"")
}

/// Turn on's alone.
pub fn clear_turned_off(data_root: &Path) -> io::Result<()> {
    remove(&data_root.join(OFF_MARKER_FILE))
}

/// Who holds a profile's owner lock.
#[cfg(feature = "transport")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    Nobody,
    /// A Ratspeak 2 host, whose record names its process.
    Host(OwnerRecord),
    /// A process with no live record: Ratspeak 1.x running the network itself,
    /// or a host in the instant between its lock and its record.
    OldApp,
}

#[cfg(feature = "transport")]
pub fn holder(data_root: &Path) -> io::Result<Holder> {
    if !crate::host_running(data_root)? {
        return Ok(Holder::Nobody);
    }
    Ok(match read_owner(data_root) {
        Some(record) if process_alive(record.pid) => Holder::Host(record),
        _ => Holder::OldApp,
    })
}

/// Whether a process with this id runs now.
#[cfg(feature = "transport")]
pub fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        alive || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: a handle opened here is closed here.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code) != 0;
            CloseHandle(handle);
            ok && code == STILL_ACTIVE as u32
        }
    }
}

#[cfg(all(test, feature = "transport"))]
mod tests {
    use super::*;

    fn record(pid: u32) -> OwnerRecord {
        OwnerRecord {
            app: "ratspeakd".into(),
            version: "1.0.0".into(),
            pid,
            phase: Phase::Serving,
            stage: None,
            bytes: None,
        }
    }

    #[test]
    fn a_held_lock_without_a_live_record_is_an_old_app() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(holder(root.path()).unwrap(), Holder::Nobody);
        let lock = std::fs::File::create(root.path().join(crate::OWNER_LOCK_FILE)).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(holder(root.path()).unwrap(), Holder::OldApp);

        let live = record(std::process::id());
        write_owner(root.path(), &live).unwrap();
        assert_eq!(holder(root.path()).unwrap(), Holder::Host(live));

        // A record a crashed host left names a process that is gone.
        let mut gone = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                &["/C", "exit"][..]
            } else {
                &[][..]
            })
            .spawn()
            .unwrap();
        let dead = gone.id();
        gone.wait().unwrap();
        write_owner(root.path(), &record(dead)).unwrap();
        assert_eq!(holder(root.path()).unwrap(), Holder::OldApp);

        drop(lock);
        assert_eq!(
            holder(root.path()).unwrap(),
            Holder::Nobody,
            "a stale record is no holder"
        );
    }

    #[test]
    fn records_round_trip_and_go() {
        let root = tempfile::tempdir().unwrap();
        let failure = FailureRecord {
            reason: "no_space".into(),
            schema: Some(54),
            short_by: Some(120),
            detail: None,
        };
        write_failure(root.path(), &failure).unwrap();
        assert_eq!(read_failure(root.path()), Some(failure));
        remove_failure(root.path()).unwrap();
        remove_failure(root.path()).unwrap();
        assert_eq!(read_failure(root.path()), None);
    }

    #[test]
    fn turn_off_holds_until_it_is_cleared_and_only_its_reasons_mark_it() {
        let root = tempfile::tempdir().unwrap();
        assert!(!turned_off(root.path()));
        clear_turned_off(root.path()).unwrap();
        mark_turned_off(root.path()).unwrap();
        mark_turned_off(root.path()).unwrap();
        assert!(turned_off(root.path()));
        clear_turned_off(root.path()).unwrap();
        assert!(!turned_off(root.path()));
        assert!(stop_turns_off("turn off") && stop_turns_off("shut_down"));
        for reason in [YIELD_REASON, "test", "ratspeakctl", "restart", ""] {
            assert!(!stop_turns_off(reason), "{reason}");
        }
        let offline = OwnerRecord {
            phase: Phase::Offline,
            ..record(1)
        };
        let json = serde_json::to_string(&offline).unwrap();
        assert!(json.contains("\"phase\":\"offline\""), "{json}");
        assert_eq!(serde_json::from_str::<OwnerRecord>(&json).unwrap(), offline);
    }
}
