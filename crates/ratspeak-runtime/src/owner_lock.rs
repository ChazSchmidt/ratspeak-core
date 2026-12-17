//! One owner per profile. Storage init takes an exclusive lock on
//! `<data root>/.ratspeak-host.lock` and the process keeps it until exit, or
//! until a host whose state is gone gives it back, so a second host, CLI or
//! stale app instance can never reconcile or open the same profile
//! concurrently.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rns_identity::persistence::try_lock_exclusive;

// In the root, not `.ratspeak/`: Windows storage init may republish
// `.ratspeak` by renaming it, which an open handle inside would block.
const LOCK_FILE: &str = ".ratspeak-host.lock";

/// Another process owns the profile.
#[derive(Debug, thiserror::Error)]
#[error("another process already owns this profile")]
pub struct ProfileInUse;

#[derive(Default)]
struct Held {
    // Closing a handle releases its lock, so each is kept until released.
    files: HashMap<PathBuf, File>,
    // Profiles on a filesystem that cannot lock, opened without exclusion.
    unenforced: HashSet<PathBuf>,
}

fn held() -> &'static Mutex<Held> {
    static HELD: OnceLock<Mutex<Held>> = OnceLock::new();
    HELD.get_or_init(Mutex::default)
}

/// Acquire the owner lock for an existing data root: `ResourceBusy` carrying
/// [`ProfileInUse`] while another process owns it. Re-entrant within the
/// owning process, because a second handle in the same process would contend
/// with the first. A filesystem that cannot lock is accepted; [`unenforced`]
/// then reports it.
pub fn acquire_owner_lock(data_root: &Path) -> io::Result<()> {
    let path = data_root.canonicalize()?.join(LOCK_FILE);
    let mut held = held().lock().unwrap_or_else(|e| e.into_inner());
    if held.files.contains_key(&path) || held.unenforced.contains(&path) {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    if let Err(error) = try_lock_exclusive(&file) {
        return match classify(&error) {
            LockFailure::Busy => Err(io::Error::new(io::ErrorKind::ResourceBusy, ProfileInUse)),
            LockFailure::Unsupported => {
                tracing::warn!(
                    reason = "profile_lock_unsupported",
                    "profile filesystem cannot lock; another owner is not excluded"
                );
                held.unenforced.insert(path);
                Ok(())
            }
            LockFailure::Failed => Err(error),
        };
    }
    held.files.insert(path, file);
    Ok(())
}

/// Give back the owner lock for `data_root`, once nothing in this process
/// holds the profile open, so another process can take it.
pub fn release_owner_lock(data_root: &Path) {
    let Ok(root) = data_root.canonicalize() else {
        return;
    };
    let path = root.join(LOCK_FILE);
    let mut held = held().lock().unwrap_or_else(|e| e.into_inner());
    held.files.remove(&path);
    held.unenforced.remove(&path);
}

/// Whether this profile's filesystem could not take the owner lock, so
/// another host may open the profile at the same time.
pub fn unenforced(data_root: &Path) -> bool {
    let Ok(root) = data_root.canonicalize() else {
        return false;
    };
    let held = held().lock().unwrap_or_else(|e| e.into_inner());
    held.unenforced.contains(&root.join(LOCK_FILE))
}

#[derive(Debug, PartialEq, Eq)]
enum LockFailure {
    Busy,
    Unsupported,
    Failed,
}

fn classify(error: &io::Error) -> LockFailure {
    // Network and FUSE filesystems without lock support. ENOTSUP is distinct
    // from EOPNOTSUPP on Apple platforms, where flock reports it.
    #[cfg(unix)]
    const UNSUPPORTED: &[i32] = &[libc::ENOLCK, libc::EOPNOTSUPP, libc::ENOTSUP, libc::ENOSYS];
    // ERROR_INVALID_FUNCTION and ERROR_NOT_SUPPORTED.
    #[cfg(windows)]
    const UNSUPPORTED: &[i32] = &[1, 50];
    if error.kind() == io::ErrorKind::WouldBlock {
        LockFailure::Busy
    } else if error
        .raw_os_error()
        .is_some_and(|code| UNSUPPORTED.contains(&code))
    {
        LockFailure::Unsupported
    } else {
        LockFailure::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reentrant_in_owner_and_exclusive_across_handles() {
        let root = tempfile::tempdir().unwrap();
        acquire_owner_lock(root.path()).unwrap();
        acquire_owner_lock(root.path()).unwrap();

        // An independent handle stands in for a second process.
        let other = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join(LOCK_FILE))
            .unwrap();
        let error = try_lock_exclusive(&other).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(!unenforced(root.path()));

        // Released, another owner may take it, and this one again after.
        release_owner_lock(root.path());
        try_lock_exclusive(&other).unwrap();
        drop(other);
        acquire_owner_lock(root.path()).unwrap();
        let third = File::open(root.path().join(LOCK_FILE)).unwrap();
        assert_eq!(
            try_lock_exclusive(&third).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        release_owner_lock(root.path());
    }

    #[test]
    fn lock_failures_refuse_accept_unlockable_drives_or_fail() {
        #[cfg(unix)]
        let (unsupported, failed) = (
            [libc::ENOLCK, libc::EOPNOTSUPP, libc::ENOTSUP, libc::ENOSYS],
            [libc::EACCES, libc::EIO, libc::EBADF],
        );
        // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED; ERROR_ACCESS_DENIED,
        // ERROR_INVALID_HANDLE, ERROR_SHARING_VIOLATION.
        #[cfg(windows)]
        let (unsupported, failed) = ([1, 50], [5, 6, 32]);
        for code in unsupported {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(classify(&error), LockFailure::Unsupported, "{error}");
        }
        for code in failed {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(classify(&error), LockFailure::Failed, "{error}");
        }
        let held = io::Error::new(io::ErrorKind::WouldBlock, "file is locked by another owner");
        assert_eq!(classify(&held), LockFailure::Busy);
        // Android's flock reports contention as the raw errno.
        #[cfg(unix)]
        assert_eq!(
            classify(&io::Error::from_raw_os_error(libc::EWOULDBLOCK)),
            LockFailure::Busy
        );
    }

    #[test]
    fn storage_init_touches_nothing_while_another_process_owns_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let other = File::create(root.path().join(LOCK_FILE)).unwrap();
        try_lock_exclusive(&other).unwrap();

        let error = crate::lxmf::initialize_storage_namespace(root.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
        assert!(
            error
                .get_ref()
                .is_some_and(|inner| inner.is::<ProfileInUse>())
        );
        assert!(!root.path().join(".ratspeak").exists());
    }
}
