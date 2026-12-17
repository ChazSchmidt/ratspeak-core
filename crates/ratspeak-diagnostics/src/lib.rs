//! Diagnostics policy for every Ratspeak process: stderr only when
//! `RATSPEAK_DIAGNOSTICS` opts in, a bounded file log only while it is on
//! (`RATSPEAK_DIAGNOSTIC_FILE`, or the host's setting at run time), and both
//! always behind the metadata allow-list.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod diagnostic_writer;
pub mod diagnostics;

pub use diagnostics::{field_allowed, metadata_allowed};

pub fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub fn diagnostics_enabled() -> bool {
    env_flag("RATSPEAK_DIAGNOSTICS")
}

/// The file log, switched at run time: the process's log directory, set once
/// by `init`, and the writer while the log is on.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod file_log {
    use std::io::{self, Read, Seek, SeekFrom};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::fmt::writer::EitherWriter;

    use crate::diagnostic_writer::{
        ACTIVE_LOG_NAME, DiagnosticFileRuntime, DiagnosticRecordWriter,
    };

    struct FileLog {
        dir: Option<PathBuf>,
        runtime: Option<DiagnosticFileRuntime>,
    }

    static FILE_LOG: Mutex<FileLog> = Mutex::new(FileLog {
        dir: None,
        runtime: None,
    });
    static ON: AtomicBool = AtomicBool::new(false);

    fn lock() -> std::sync::MutexGuard<'static, FileLog> {
        FILE_LOG
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn set_directory(dir: PathBuf) {
        lock().dir = Some(dir);
    }

    pub(crate) fn on() -> bool {
        ON.load(Ordering::Acquire)
    }

    /// Lines logged before a read are in the file it reads: the writer
    /// works behind a queue. Bounded, so a stuck writer never holds a reader.
    fn written() {
        let writer = lock()
            .runtime
            .as_ref()
            .map(DiagnosticFileRuntime::make_writer);
        if let Some(writer) = writer {
            let _ = writer.written(std::time::Duration::from_secs(1));
        }
    }

    pub fn directory() -> Option<PathBuf> {
        lock().dir.clone()
    }

    /// Turn the file log on or off. The writer starts and stops outside the
    /// lock, since it may itself log.
    pub fn set(enabled: bool) -> io::Result<()> {
        if enabled {
            if on() {
                return Ok(());
            }
            let dir = directory().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "no log directory for this process")
            })?;
            let runtime = DiagnosticFileRuntime::start(&dir)?;
            lock().runtime = Some(runtime);
            ON.store(true, Ordering::Release);
            Ok(())
        } else {
            ON.store(false, Ordering::Release);
            let runtime = lock().runtime.take();
            runtime.map_or(Ok(()), DiagnosticFileRuntime::shutdown)
        }
    }

    /// The end of each process's active log beside this one's, at most
    /// `max_bytes` each, from a line start, by folder name: this process's
    /// first, then the rest in name order, leaving out those with none.
    pub fn tails(max_bytes: usize) -> io::Result<Vec<(String, String)>> {
        written();
        let own = directory().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let own_name = own
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut others: Vec<(String, PathBuf)> = match own.parent().map(std::fs::read_dir) {
            Some(Ok(entries)) => entries
                .filter_map(Result::ok)
                // A folder another process logs to, never a link out of the logs.
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path(),
                    )
                })
                .filter(|(name, _)| *name != own_name)
                .collect(),
            _ => Vec::new(),
        };
        others.sort();
        let mut parts = Vec::new();
        for (name, dir) in std::iter::once((own_name, own)).chain(others) {
            let text = read_tail(&dir.join(ACTIVE_LOG_NAME), max_bytes)?;
            if !text.is_empty() {
                parts.push((name, text));
            }
        }
        Ok(parts)
    }

    /// The end of the active log, at most `max_bytes`, from a line start.
    pub fn tail(max_bytes: usize) -> io::Result<String> {
        written();
        let path = directory()
            .map(|dir| dir.join(ACTIVE_LOG_NAME))
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        read_tail(&path, max_bytes)
    }

    fn read_tail(path: &Path, max_bytes: usize) -> io::Result<String> {
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
            Err(error) => return Err(error),
        };
        let len = file.metadata()?.len();
        let start = len.saturating_sub(max_bytes as u64);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(max_bytes as u64).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(match (start > 0).then(|| text.find('\n')).flatten() {
            Some(cut) => text[cut + 1..].to_owned(),
            None => text.into_owned(),
        })
    }

    /// Records go to the writer while the log is on, nowhere otherwise.
    #[derive(Clone, Copy)]
    pub(crate) struct Switched;

    impl<'a> MakeWriter<'a> for Switched {
        type Writer = EitherWriter<DiagnosticRecordWriter, io::Sink>;

        fn make_writer(&'a self) -> Self::Writer {
            match lock().runtime.as_ref() {
                Some(runtime) => EitherWriter::A(runtime.make_writer().record_writer()),
                None => EitherWriter::B(io::sink()),
            }
        }
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tails_tests {
    use super::file_log;

    // One bug report: this process's log first, the others by folder, the empty left out.
    #[test]
    fn a_bundle_holds_every_processs_log_this_ones_first() {
        let root = tempfile::tempdir().unwrap();
        for (dir, text) in [
            ("host", "host line\n"),
            ("network", ""),
            ("messenger", "messenger line\n"),
            ("core-tui", "core tui line\n"),
        ] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
            std::fs::write(root.path().join(dir).join("ratspeak.log"), text).unwrap();
        }
        std::fs::create_dir_all(root.path().join("tui")).unwrap();
        file_log::set_directory(root.path().join("host"));
        let parts = file_log::tails(1024).unwrap();
        let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["host", "core-tui", "messenger"]);
        assert_eq!(parts[2].1, "messenger line\n");
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use file_log::{
    directory as file_log_directory, set as set_file_log, tail as file_log_tail,
    tails as file_log_tails,
};

/// Whether this process is writing its file log.
pub fn file_log_enabled() -> bool {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return file_log::on();
    #[cfg(any(target_os = "android", target_os = "ios"))]
    false
}

/// Keeps the file log flushed at exit: call `shutdown` before the process ends.
#[derive(Default)]
pub struct TracingGuard;

impl TracingGuard {
    pub fn shutdown(&mut self) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let _ = file_log::set(false);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
const LOG_FOLDER: &str = "Ratspeak";

/// Desktop setup. Each process logs to its own directory under
/// `<local data>/Ratspeak/logs`, so two
/// processes never share a file.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn init(log_directory: &str) -> TracingGuard {
    match dirs::data_local_dir() {
        Some(dir) => init_in(&dir.join(LOG_FOLDER).join("logs"), log_directory),
        None => {
            let guard = init_subscriber();
            tracing::warn!(
                reason = "file_writer_unavailable",
                "local data directory unavailable; no file log"
            );
            guard
        }
    }
}

/// As `init`, with the logs under `root`.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn init_in(root: &std::path::Path, log_directory: &str) -> TracingGuard {
    file_log::set_directory(root.join(log_directory));
    let guard = init_subscriber();
    // The file log is opt-in too: from the environment here, or at run time.
    if env_flag("RATSPEAK_DIAGNOSTIC_FILE") && file_log::set(true).is_err() {
        tracing::warn!(
            reason = "file_writer_unavailable",
            "diagnostic file logging unavailable; continuing with stderr"
        );
    }
    guard
}

/// Android setup: logcat under `Ratspeak-<log_directory>`, behind the same
/// filter and allow-list, formatted as on desktop. Android keeps no file log.
#[cfg(target_os = "android")]
pub fn init(log_directory: &str) -> TracingGuard {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let tag = std::ffi::CString::new(format!("Ratspeak-{log_directory}"))
        .unwrap_or_else(|_| c"Ratspeak".to_owned());
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(metadata_allowed))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .without_time()
                .with_level(false)
                .with_writer(logcat::Logcat { tag }),
        )
        .try_init();
    TracingGuard
}

/// The unified-logging subsystem every Ratspeak process on iOS logs under.
#[cfg(target_os = "ios")]
pub const OS_LOG_SUBSYSTEM: &str = "org.ratspeak";

/// iOS setup: unified logging under [`OS_LOG_SUBSYSTEM`] with `log_directory`
/// as the category, behind the same filter and allow-list. iOS keeps no file
/// log: a packet tunnel may not write one.
#[cfg(target_os = "ios")]
pub fn init(log_directory: &str) -> TracingGuard {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(metadata_allowed))
        .with(tracing_oslog::OsLogger::new(
            OS_LOG_SUBSYSTEM,
            log_directory,
        ))
        .try_init();
    TracingGuard
}

/// One logcat entry per event, at the event's priority.
#[cfg(target_os = "android")]
mod logcat {
    use std::ffi::{CStr, CString};
    use std::io;

    use android_log_sys::{__android_log_write, LogPriority};
    use tracing::Level;
    use tracing_subscriber::fmt::MakeWriter;

    pub struct Logcat {
        pub tag: CString,
    }

    pub struct Entry<'a> {
        tag: &'a CStr,
        priority: LogPriority,
        line: Vec<u8>,
    }

    impl io::Write for Entry<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.line.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Entry<'_> {
        fn drop(&mut self) {
            while self.line.last() == Some(&b'\n') {
                self.line.pop();
            }
            self.line.retain(|&byte| byte != 0);
            if let Ok(text) = CString::new(std::mem::take(&mut self.line)) {
                // SAFETY: both strings are NUL-terminated and outlive the call.
                unsafe {
                    __android_log_write(self.priority as i32, self.tag.as_ptr(), text.as_ptr())
                };
            }
        }
    }

    impl<'a> MakeWriter<'a> for Logcat {
        type Writer = Entry<'a>;

        fn make_writer(&'a self) -> Self::Writer {
            self.entry(LogPriority::INFO)
        }

        fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
            self.entry(match *meta.level() {
                Level::ERROR => LogPriority::ERROR,
                Level::WARN => LogPriority::WARN,
                Level::INFO => LogPriority::INFO,
                Level::DEBUG => LogPriority::DEBUG,
                Level::TRACE => LogPriority::VERBOSE,
            })
        }
    }

    impl Logcat {
        fn entry(&self, priority: LogPriority) -> Entry<'_> {
            Entry {
                tag: &self.tag,
                priority,
                line: Vec::new(),
            }
        }
    }
}

/// Stderr only when `RATSPEAK_DIAGNOSTICS` opts in, the file only while it is
/// on, and both behind the immutable target policy.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn init_subscriber() -> TracingGuard {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::Layer;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = diagnostics_enabled().then(|| {
        tracing_subscriber::fmt::layer()
            .with_target(false)
            .with_ansi(true)
            .with_writer(std::io::stderr)
    });
    let file = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_ansi(false)
        .with_writer(file_log::Switched)
        .with_filter(filter_fn(|_| file_log::on()));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(metadata_allowed))
        .with(stderr)
        .with(file)
        .try_init();
    TracingGuard
}
