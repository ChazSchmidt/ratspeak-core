//! Ratspeak Core's installed host, as Ratspeak starts it while Core is off:
//! `--offline`, serving storage alone until a full host displaces it. On a
//! Mac it is Core's helper app, opened through LaunchServices as Core opens
//! it; elsewhere the `ratspeakd` installed beside Core. Ratspeak never links
//! the host, so its schema is always Core's own.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

pub const OFFLINE_ARG: &str = "--offline";
pub const PROBE_ARG: &str = "--probe";
/// The helper under Ratspeak Core's `Contents/Helpers`.
pub const HELPER_APP: &str = "Ratspeak Core Host.app";
#[cfg(windows)]
const HOST_BINARY: &str = "ratspeakd.exe";
#[cfg(not(windows))]
const HOST_BINARY: &str = "ratspeakd";

/// Whether the person turned Ratspeak Core off on this computer
/// (`.ratspeak-host.off`): quiet and login starts leave it off, and only
/// Turn on clears it.
pub fn core_turned_off(data_root: &Path) -> bool {
    ratspeak_ipc_client::owner::turned_off(data_root)
}

/// Turn on's alone: the next quiet or login start runs Ratspeak Core again.
pub fn clear_core_turned_off(data_root: &Path) -> std::io::Result<()> {
    ratspeak_ipc_client::owner::clear_turned_off(data_root)
}

/// Where Ratspeak Core's host is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreHost {
    /// macOS: `Ratspeak Core Host.app` inside `Ratspeak Core.app`.
    Helper(PathBuf),
    /// Windows and Linux: the `ratspeakd` beside Ratspeak Core.
    Binary(PathBuf),
}

impl CoreHost {
    /// The host that ships with Ratspeak Core at `core`: its `.app` on a Mac,
    /// its executable elsewhere. `None` when it is not there.
    pub fn of_core(core: &Path) -> Option<Self> {
        let host = Self::planned(core)?;
        let present = match &host {
            Self::Helper(helper) => helper.is_dir(),
            Self::Binary(binary) => binary.is_file(),
        };
        present.then_some(host)
    }

    fn planned(core: &Path) -> Option<Self> {
        if core.extension().is_some_and(|extension| extension == "app") {
            return Some(Self::Helper(
                core.join("Contents").join("Helpers").join(HELPER_APP),
            ));
        }
        Some(Self::Binary(core.parent()?.join(HOST_BINARY)))
    }

    /// Starts the offline host on `data_root`; the caller detaches it.
    pub fn offline_command(&self, data_root: &Path) -> Command {
        match self {
            Self::Helper(helper) => {
                let mut command = Command::new("/usr/bin/open");
                command
                    .args(["-n", "-g", "-j", "-a"])
                    .arg(helper)
                    .args(["--args", "--data-dir"])
                    .arg(data_root)
                    .arg(OFFLINE_ARG);
                command
            }
            Self::Binary(binary) => {
                let mut command = Command::new(binary);
                command.arg("--data-dir").arg(data_root).arg(OFFLINE_ARG);
                no_console_window(&mut command);
                command
            }
        }
    }

    /// Asks whether an offline host could serve `data_root`, writing nothing;
    /// run directly, so its answer comes back on stdout.
    pub fn probe_command(&self, data_root: &Path) -> Command {
        let binary = match self {
            Self::Helper(helper) => helper.join("Contents").join("MacOS").join(HOST_BINARY),
            Self::Binary(binary) => binary.clone(),
        };
        let mut command = Command::new(binary);
        command
            .arg("--data-dir")
            .arg(data_root)
            .args([OFFLINE_ARG, PROBE_ARG]);
        no_console_window(&mut command);
        command
    }

    /// [`Self::probe_command`]'s answer; one that never came reads as not possible.
    pub fn probe(&self, data_root: &Path) -> Probe {
        self.probe_command(data_root)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| parse_probe(&output.stdout))
            .unwrap_or_else(Probe::unanswered)
    }
}

/// `ratspeakd` is a console program: without this each start from a GUI app
/// flashes a console window.
#[cfg(windows)]
fn no_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_console_window(_command: &mut Command) {}

/// `ratspeakd --offline --probe`'s answer: `reason` is `ok`, `agreement`,
/// `no_identity`, `locked`, `busy` or `schema`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Probe {
    pub ok: bool,
    pub reason: String,
}

impl Probe {
    fn unanswered() -> Self {
        Self {
            ok: false,
            reason: "unavailable".into(),
        }
    }
}

/// The probe's last line, as JSON.
pub fn parse_probe(stdout: &[u8]) -> Option<Probe> {
    let text = std::str::from_utf8(stdout).ok()?;
    serde_json::from_str(text.trim().lines().last()?).ok()
}

/// Ratspeak Core's app as LaunchServices knows it (`org.ratspeak.core`).
#[cfg(target_os = "macos")]
pub fn registered_core_app() -> Option<PathBuf> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    let workspace = NSWorkspace::sharedWorkspace();
    let url = workspace
        .URLForApplicationWithBundleIdentifier(&NSString::from_str("org.ratspeak.core"))?;
    Some(PathBuf::from(url.path()?.to_string()))
}

#[cfg(not(target_os = "macos"))]
pub fn registered_core_app() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_mac_opens_cores_helper_offline_as_core_opens_it() {
        let core = Path::new("/Applications/Ratspeak Core.app");
        let host = CoreHost::planned(core).unwrap();
        // Paths compare by component, so this holds with Windows' separator too.
        let helper = core.join("Contents/Helpers/Ratspeak Core Host.app");
        assert_eq!(host, CoreHost::Helper(helper.clone()));
        let CoreHost::Helper(planned) = &host else {
            unreachable!()
        };
        let command = host.offline_command(Path::new("/profile"));
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(
            args(&command),
            [
                "-n",
                "-g",
                "-j",
                "-a",
                planned.to_str().unwrap(),
                "--args",
                "--data-dir",
                "/profile",
                "--offline"
            ]
        );
        // No adoption and no agreement: Ratspeak starts it, not Core.
        assert!(!args(&command).iter().any(|arg| arg == "--adopt"));
        let probe = host.probe_command(Path::new("/profile"));
        assert_eq!(
            Path::new(probe.get_program()),
            helper.join("Contents/MacOS").join(HOST_BINARY)
        );
        assert_eq!(
            args(&probe),
            ["--data-dir", "/profile", "--offline", "--probe"]
        );
    }

    #[test]
    fn elsewhere_the_ratspeakd_beside_core_runs_offline() {
        let core = Path::new("/usr/bin/ratspeak-core");
        let host = CoreHost::planned(core).unwrap();
        let binary = Path::new("/usr/bin").join(HOST_BINARY);
        assert_eq!(host, CoreHost::Binary(binary.clone()));
        let command = host.offline_command(Path::new("/profile"));
        assert_eq!(command.get_program(), binary);
        assert_eq!(args(&command), ["--data-dir", "/profile", "--offline"]);
        assert_eq!(
            args(&host.probe_command(Path::new("/profile"))),
            ["--data-dir", "/profile", "--offline", "--probe"]
        );
    }

    #[test]
    fn a_host_that_is_not_installed_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            CoreHost::of_core(&dir.path().join("Ratspeak Core.app")),
            None
        );
        assert_eq!(CoreHost::of_core(&dir.path().join("ratspeak-core")), None);
        std::fs::write(dir.path().join(HOST_BINARY), b"").unwrap();
        assert_eq!(
            CoreHost::of_core(&dir.path().join("ratspeak-core")),
            Some(CoreHost::Binary(dir.path().join(HOST_BINARY)))
        );
    }

    #[test]
    fn the_probe_reads_the_hosts_json_and_nothing_else() {
        assert_eq!(
            parse_probe(b"{\"ok\":true,\"reason\":\"ok\"}\n"),
            Some(Probe {
                ok: true,
                reason: "ok".into()
            })
        );
        assert_eq!(
            parse_probe(b"{\"ok\":false,\"reason\":\"locked\"}"),
            Some(Probe {
                ok: false,
                reason: "locked".into()
            })
        );
        assert_eq!(
            parse_probe(b"ratspeakd: starting\n{\"ok\":false,\"reason\":\"busy\"}\n")
                .map(|probe| probe.reason),
            Some("busy".into()),
            "the answer is the last line"
        );
        assert_eq!(parse_probe(b"usage: ratspeakd"), None);
        assert_eq!(parse_probe(b""), None);
        let missing = CoreHost::Binary(PathBuf::from("/nonexistent/ratspeakd"));
        assert_eq!(missing.probe(Path::new("/profile")), Probe::unanswered());
    }

    #[test]
    fn the_off_marker_is_read_from_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!core_turned_off(dir.path()));
        std::fs::write(dir.path().join(".ratspeak-host.off"), b"").unwrap();
        assert!(core_turned_off(dir.path()));
        clear_core_turned_off(dir.path()).unwrap();
        assert!(!core_turned_off(dir.path()));
        clear_core_turned_off(dir.path()).unwrap();
    }
}
