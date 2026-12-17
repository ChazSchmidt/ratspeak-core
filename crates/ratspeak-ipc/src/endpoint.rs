//! Where the host listens: one endpoint per data root, so a throwaway profile
//! under `RATSPEAK_DATA_DIR` never meets the real one.

use std::path::{Path, PathBuf};

/// Ratspeak 1.x's data folder, adopted in place. Ratspeak
/// 1.0.35 and later lock the same [`OWNER_LOCK_FILE`], so it and a host never
/// own the profile at once; the messenger keeps this as its app identifier.
pub const DATA_IDENTIFIER: &str = "org.ratspeak.desktop";

/// Ratspeak Core's own app identifier on a desktop: its window keeps its
/// preferences, its first-run agreement among them, in this app folder.
pub const CORE_IDENTIFIER: &str = "org.ratspeak.core";

/// Ratspeak Core's app folder on a desktop (its window's `app_data_dir`),
/// whatever profile a host serves: one install, one agreement.
pub fn core_app_dir() -> Option<PathBuf> {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        return None;
    }
    dirs::data_dir().map(|dir| dir.join(CORE_IDENTIFIER))
}

/// `RATSPEAK_DATA_DIR` when set, else the platform data directory for
/// [`DATA_IDENTIFIER`] (under `$HOME` when there is none). Android has no
/// default: every process there is handed the package's data directory.
pub fn default_data_root() -> std::io::Result<PathBuf> {
    if let Ok(dir) = std::env::var("RATSPEAK_DATA_DIR")
        && !dir.trim().is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    if cfg!(target_os = "android") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Android has no default profile; pass the package's data directory",
        ));
    }
    Ok(dirs::data_dir()
        .map(|dir| dir.join(DATA_IDENTIFIER))
        .unwrap_or_else(|| home().join(DATA_IDENTIFIER)))
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix socket the host creates at mode 0600.
    Socket(PathBuf),
    /// A Windows named pipe restricted to the current user.
    Pipe(String),
    /// A connection another process hands over, from the connector set with
    /// `transport::set_handoff_connector`; trust was settled where it came
    /// from, such as Android's binder.
    #[cfg(unix)]
    Handoff,
}

#[cfg(unix)]
const SOCKET_NAME: &str = ".ratspeak-host.sock";
// sockaddr_un holds 104 bytes on macOS and 108 on Linux, NUL included.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

impl Endpoint {
    #[cfg(unix)]
    pub fn for_data_root(data_root: &Path) -> Self {
        let path = data_root.join(SOCKET_NAME);
        if path.as_os_str().len() <= MAX_SOCKET_PATH {
            return Self::Socket(path);
        }
        let normalized: PathBuf = std::path::absolute(data_root)
            .unwrap_or_else(|_| data_root.to_path_buf())
            .components()
            .collect();
        let name = format!(
            "ratspeak-host-{:016x}.sock",
            fnv1a(normalized.as_os_str().as_encoded_bytes())
        );
        let mut last = None;
        for candidate in fallback_sockets(std::env::var_os("XDG_RUNTIME_DIR"), &name) {
            if candidate.as_os_str().len() <= MAX_SOCKET_PATH {
                return Self::Socket(candidate);
            }
            last = Some(candidate);
        }
        Self::Socket(last.expect("at least one candidate"))
    }

    /// Fails with [`EndpointTooLong`] when no socket can be bound at this path.
    pub fn usable(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        if let Self::Socket(path) = self
            && path.as_os_str().len() > MAX_SOCKET_PATH
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                EndpointTooLong,
            ));
        }
        Ok(())
    }

    /// [`host_running`] for the profile this endpoint reaches. A handed-over
    /// connection's host keeps its lock in another app's data, so it is false.
    pub fn host_running(&self, data_root: &Path) -> std::io::Result<bool> {
        match self {
            #[cfg(unix)]
            Self::Handoff => Ok(false),
            _ => host_running(data_root),
        }
    }

    /// Named for the signed-in user and the profile, so another user's
    /// process never holds this user's name before the host starts.
    #[cfg(windows)]
    pub fn for_data_root(data_root: &Path) -> Self {
        // Without a SID the name is the profile's alone, and the pipe's DACL still guards it.
        let user = crate::windows_user::current_user_sid().unwrap_or_default();
        Self::Pipe(pipe_name(&user, data_root))
    }
}

/// Deep roots fall back to the per-user runtime directory, then a folder of
/// this user's own in the temporary folder, then in `/tmp`: the caller takes
/// the first that fits. A relative or empty runtime directory is ignored, as
/// the XDG spec asks.
#[cfg(unix)]
fn fallback_sockets(
    runtime_dir: Option<std::ffi::OsString>,
    name: &str,
) -> impl Iterator<Item = PathBuf> {
    let private = private_dir_name();
    runtime_dir
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .into_iter()
        .chain(
            [std::env::temp_dir(), PathBuf::from("/tmp")].map(|dir| dir.join(&private).join(name)),
        )
}

#[cfg(unix)]
fn private_dir_name() -> String {
    // SAFETY: geteuid has no preconditions and cannot fail.
    format!("ratspeak-{}", unsafe { libc::geteuid() })
}

/// The per-user folder a fallback socket at `path` lives in, which the host
/// makes owner-only before it binds.
#[cfg(all(unix, any(feature = "transport", test)))]
pub(crate) fn private_socket_dir(path: &Path) -> Option<&Path> {
    let dir = path.parent()?;
    let fallback = path.file_name()?.to_str()?.starts_with("ratspeak-host-");
    (fallback && dir.file_name()? == private_dir_name().as_str()).then_some(dir)
}

#[cfg(any(windows, test))]
fn pipe_name(user_sid: &str, data_root: &Path) -> String {
    let hash = fnv1a(&pipe_key(data_root));
    if user_sid.is_empty() {
        format!(r"\\.\pipe\ratspeak-host-{hash:016x}")
    } else {
        format!(r"\\.\pipe\ratspeak-host-{user_sid}-{hash:016x}")
    }
}

/// One folder, one name, however a launcher spells it: relative or absolute,
/// `/` or `\`, 8.3 short names, a `\\?\` prefix, a trailing separator,
/// letter case.
#[cfg(any(windows, test))]
fn pipe_key(data_root: &Path) -> Vec<u8> {
    let absolute = std::path::absolute(data_root).unwrap_or_else(|_| data_root.to_path_buf());
    let mut key = on_disk(&absolute).into_os_string().into_encoded_bytes();
    for byte in &mut key {
        if *byte == b'/' {
            *byte = b'\\';
        }
    }
    key.make_ascii_lowercase();
    let mut key = without_verbatim_prefix(key);
    // A drive's root keeps its separator.
    while key.len() > 3 && key.ends_with(b"\\") {
        key.pop();
    }
    key
}

/// The longest existing ancestor as the file system names it, the rest as
/// given: a profile not yet made keeps the name it will have.
#[cfg(any(windows, test))]
fn on_disk(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            return rest
                .iter()
                .rev()
                .fold(resolved, |resolved, part| resolved.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(part)) => {
                rest.push(part);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// `\\?\C:\…` as `c:\…` and `\\?\UNC\host\…` as `\\host\…`; `key` is lowercase.
#[cfg(any(windows, test))]
fn without_verbatim_prefix(key: Vec<u8>) -> Vec<u8> {
    if let Some(share) = key.strip_prefix(br"\\?\unc\") {
        return [br"\\".as_slice(), share].concat();
    }
    match key.strip_prefix(br"\\?\") {
        Some(local) => local.to_vec(),
        None => key,
    }
}

/// Every place this profile's socket could go is longer than a socket path may be.
#[derive(Debug)]
pub struct EndpointTooLong;

impl std::fmt::Display for EndpointTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the profile folder and the temporary folder are too deep for a local socket")
    }
}

impl std::error::Error for EndpointTooLong {}

/// The file a host keeps locked for as long as its process owns the profile.
pub const OWNER_LOCK_FILE: &str = ".ratspeak-host.lock";

/// Whether a host process owns `data_root`. The probe holds the lock for an
/// instant, so a host starting at that moment finds the profile busy.
pub fn host_running(data_root: &Path) -> std::io::Result<bool> {
    let file = match std::fs::File::open(data_root.join(OWNER_LOCK_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    held_elsewhere(&file)
}

#[cfg(not(all(target_os = "android", feature = "transport")))]
fn held_elsewhere(file: &std::fs::File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// `std`'s file locks are unsupported on Android, where hosts lock with
/// `flock` as everywhere else; closing the file lets the probe's lock go.
#[cfg(all(target_os = "android", feature = "transport"))]
fn held_elsewhere(file: &std::fs::File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns the descriptor for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(false);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock {
        Ok(true)
    } else {
        Err(error)
    }
}

/// Stable across builds and platforms, unlike `std`'s hasher.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_pipe_is_named_for_its_user_and_profile() {
        let root = Path::new(r"C:\Users\a\AppData\Roaming\org.ratspeak.desktop");
        let named = pipe_name("S-1-5-21-1-2-3-1001", root);
        assert!(
            named.starts_with(r"\\.\pipe\ratspeak-host-S-1-5-21-1-2-3-1001-"),
            "{named}"
        );
        assert_ne!(
            named,
            pipe_name("S-1-5-21-1-2-3-1002", root),
            "another user"
        );
        assert_ne!(
            named,
            pipe_name("S-1-5-21-1-2-3-1001", Path::new("D:\\other"))
        );
        assert!(!pipe_name("", root).contains("--"));
        for spelling in [
            r"C:/Users/A/AppData/Roaming/org.ratspeak.desktop/",
            r"c:\users\a\appdata\roaming\org.ratspeak.desktop\\",
        ] {
            assert_eq!(
                pipe_name("S-1-5-21-1-2-3-1001", Path::new(spelling)),
                named,
                "{spelling}"
            );
        }
        let relative = Path::new("profile");
        assert_eq!(
            pipe_name("", relative),
            pipe_name("", &std::env::current_dir().unwrap().join(relative))
        );
    }

    #[test]
    fn a_windows_pipe_name_ignores_verbatim_prefixes_and_links() {
        assert_eq!(without_verbatim_prefix(br"\\?\c:\x".to_vec()), br"c:\x");
        assert_eq!(
            without_verbatim_prefix(br"\\?\unc\host\share\x".to_vec()),
            br"\\host\share\x"
        );
        assert_eq!(without_verbatim_prefix(br"c:\x".to_vec()), br"c:\x");

        // A link stands in for an 8.3 short name: another spelling of one folder.
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        #[cfg(unix)]
        {
            let short = root.path().join("short");
            std::os::unix::fs::symlink(&real, &short).unwrap();
            assert_eq!(pipe_name("", &short), pipe_name("", &real));
            assert_eq!(
                pipe_name("", &short.join("profile")),
                pipe_name("", &real.join("profile")),
                "a profile not yet made"
            );
        }
        let before = pipe_name("", &real.join("profile"));
        std::fs::create_dir(real.join("profile")).unwrap();
        assert_eq!(pipe_name("", &real.join("profile")), before, "once made");
    }

    #[cfg(unix)]
    #[test]
    fn a_fallback_socket_skips_an_empty_or_relative_runtime_dir() {
        let name = "ratspeak-host-0.sock";
        for runtime in ["", "run/user"] {
            let first = fallback_sockets(Some(runtime.into()), name).next().unwrap();
            assert!(first.is_absolute(), "{runtime:?}");
            assert_eq!(private_socket_dir(&first), first.parent());
        }
        let first = fallback_sockets(Some("/run/user/1000".into()), name)
            .next()
            .unwrap();
        assert_eq!(first, Path::new("/run/user/1000").join(name));
        assert_eq!(private_socket_dir(&first), None);
        assert_eq!(
            private_socket_dir(&Path::new("/data/ratspeak-0").join(SOCKET_NAME)),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_deep_root_names_one_socket_however_it_is_spelled() {
        let deep = PathBuf::from("/").join("d".repeat(120));
        let mut trailing = deep.clone().into_os_string();
        trailing.push("/");
        assert_eq!(
            Endpoint::for_data_root(&deep),
            Endpoint::for_data_root(Path::new(&trailing))
        );
    }

    #[test]
    fn the_host_serves_production_ratspeaks_data_folder() {
        assert_eq!(DATA_IDENTIFIER, "org.ratspeak.desktop");
    }

    #[test]
    fn each_root_gets_its_own_stable_endpoint() {
        let a = Endpoint::for_data_root(Path::new("/tmp/profile-a"));
        let b = Endpoint::for_data_root(Path::new("/tmp/profile-b"));
        assert_ne!(a, b);
        assert_eq!(a, Endpoint::for_data_root(Path::new("/tmp/profile-a")));
    }

    #[cfg(unix)]
    #[test]
    fn a_handed_over_connection_never_reads_this_data_roots_lock() {
        let root = tempfile::tempdir().unwrap();
        let owner = std::fs::File::create(root.path().join(OWNER_LOCK_FILE)).unwrap();
        owner.try_lock().unwrap();
        let socket = Endpoint::for_data_root(root.path());
        assert!(socket.host_running(root.path()).unwrap());
        assert!(!Endpoint::Handoff.host_running(root.path()).unwrap());
        assert!(Endpoint::Handoff.usable().is_ok());
    }

    #[test]
    fn a_held_owner_lock_means_a_host_is_running() {
        let root = tempfile::tempdir().unwrap();
        assert!(!host_running(root.path()).unwrap(), "no lock file, no host");
        let owner = std::fs::File::create(root.path().join(OWNER_LOCK_FILE)).unwrap();
        assert!(!host_running(root.path()).unwrap(), "a file nobody holds");
        owner.try_lock().unwrap();
        assert!(host_running(root.path()).unwrap());
        drop(owner);
        assert!(!host_running(root.path()).unwrap(), "released at exit");
    }

    #[cfg(unix)]
    #[test]
    fn deep_roots_fall_back_to_a_short_hashed_socket() {
        let deep = PathBuf::from("/").join("d".repeat(120));
        let Endpoint::Socket(path) = Endpoint::for_data_root(&deep) else {
            unreachable!()
        };
        assert!(path.as_os_str().len() <= MAX_SOCKET_PATH);
        assert!(!path.starts_with(&deep));
        assert!(Endpoint::Socket(path).usable().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_path_past_the_limit_is_refused_by_name() {
        let error = Endpoint::Socket(PathBuf::from("/").join("s".repeat(MAX_SOCKET_PATH)))
            .usable()
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(
            error
                .get_ref()
                .is_some_and(|inner| inner.is::<EndpointTooLong>())
        );
    }
}
