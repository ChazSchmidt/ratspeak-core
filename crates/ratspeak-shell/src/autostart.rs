//! Start at login, for either app. macOS registers the app's own launch agent
//! (`Contents/Library/LaunchAgents/<plist>`) with SMAppService; launchd ends a
//! job's process when its agent is unregistered, so the agent's `--login`
//! launch only relaunches the app through LaunchServices. Windows writes the
//! user's Run key and Linux an XDG autostart entry. Every form launches the
//! app with `--background`, which opens no window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::ShellError;

/// A launch with no window.
pub const BACKGROUND_ARG: &str = "--background";
/// From the macOS login agent, which only hands the launch on.
pub const LOGIN_ARG: &str = "--login";
/// Written once the first-launch default has been applied.
pub const DEFAULT_MARKER: &str = "start-at-login-default";

/// What a Start at login switch shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autostart {
    On,
    Off,
    /// Registered, but turned off in the system's settings.
    Approval,
    /// This copy runs from a disk image or a quarantined download.
    Move,
    /// An unbundled or development build, or a system without the API.
    Unsupported,
}

impl Autostart {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Approval => "approval",
            Self::Move => "move",
            Self::Unsupported => "unsupported",
        }
    }
}

/// What one app registers to start at login.
#[derive(Debug, Clone, Copy)]
pub struct LoginLaunch {
    /// macOS: the agent's plist in the bundle.
    pub agent_plist: &'static str,
    /// Windows: the Run value's name; Linux: the entry's `Name`.
    pub name: &'static str,
    /// Linux: the autostart entry's file stem.
    pub id: &'static str,
}

impl LoginLaunch {
    /// Blocking: it asks the system.
    pub fn state(&self) -> Autostart {
        platform::state(self)
    }

    /// Blocking: it asks the system.
    pub fn set(&self, on: bool) -> Result<Autostart, ShellError> {
        platform::set(self, on)
    }

    /// Blocking. Points an entry that is on at this copy when an update or a
    /// move left it naming another (Windows, Linux; a macOS agent runs the
    /// bundle that registered it).
    pub fn refresh(&self) {
        platform::refresh(self);
    }
}

/// A launch with no window, even one that finds the app running.
pub fn to_tray<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> bool {
    args.into_iter().any(|arg| arg.as_ref() == BACKGROUND_ARG)
}

/// Where the user allows a login item the system turned off.
pub fn open_settings() {
    platform::open_settings();
}

/// Start at login serves the default profile: a `RATSPEAK_DATA_DIR` profile
/// (a test or a second one) offers no switch, since a login launch would not
/// carry the variable.
pub fn serves_default_profile() -> bool {
    default_profile(std::env::var_os("RATSPEAK_DATA_DIR"))
}

fn default_profile(data_dir: Option<OsString>) -> bool {
    data_dir.is_none_or(|dir| dir.to_string_lossy().trim().is_empty())
}

/// macOS reopens what was running at logout ("Reopen windows when logging
/// back in") with no `--background`, so with a window; Start at login decides
/// instead. Main thread only.
#[cfg(target_os = "macos")]
pub fn disable_relaunch_on_login() {
    if let Some(main_thread) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(main_thread).disableRelaunchOnLogin();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FirstLaunch {
    /// Applied before, or not decidable here: wait for an installed copy.
    Skip,
    /// Already on, or turned off in the system's settings: leave it.
    Record,
    Enable,
}

/// On by default: once, at an installed copy's first launch, and
/// never over a later choice in the app or the system's settings.
pub fn first_launch(applied: bool, state: Autostart) -> FirstLaunch {
    match (applied, state) {
        (true, _) | (_, Autostart::Move | Autostart::Unsupported) => FirstLaunch::Skip,
        (_, Autostart::Off) => FirstLaunch::Enable,
        (_, Autostart::On | Autostart::Approval) => FirstLaunch::Record,
    }
}

pub fn record_default(marker: &Path) {
    let recorded = marker
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(marker, b""));
    if let Err(error) = recorded {
        tracing::warn!(
            reason = "default_not_recorded",
            kind = ?error.kind(),
            "could not record the start at login default"
        );
    }
}

/// `open` arguments that relaunch the bundle in the background through
/// LaunchServices. `-n` lets the new instance hand over to a running one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn relaunch_args(bundle: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-n", "-g", "-j", "-a"].map(Into::into).into();
    args.push(bundle.into());
    args.push("--args".into());
    args.push(BACKGROUND_ARG.into());
    args
}

/// The login agent's launch: relaunch through LaunchServices and exit, so
/// unregistering the agent never ends the app. Call first thing in `main`.
#[cfg(target_os = "macos")]
pub fn relaunch_from_login() -> bool {
    if !std::env::args().any(|arg| arg == LOGIN_ARG) {
        return false;
    }
    let Some(bundle) = launch_agent::bundle() else {
        return false;
    };
    // Nothing logs this early; a failed relaunch waits for the next login.
    let _ = std::process::Command::new("/usr/bin/open")
        .args(relaunch_args(&bundle))
        .status();
    true
}

/// Windows: the Run value, quoted for a path with spaces.
#[cfg_attr(not(windows), allow(dead_code))]
fn run_command(exe: &Path) -> String {
    format!("\"{}\" {BACKGROUND_ARG}", exe.display())
}

/// Windows' Startup apps settings keep a flag beside the Run value; an odd
/// first byte means the user turned the app off there.
#[cfg_attr(not(windows), allow(dead_code))]
fn startup_approved(flag: Option<&[u8]>) -> bool {
    flag.and_then(|flag| flag.first())
        .is_none_or(|first| first % 2 == 0)
}

/// Linux: an XDG autostart entry. `Exec` quotes the path as the desktop entry
/// spec requires: quoting escapes `"`, `` ` ``, `$` and `\` with a backslash,
/// the value's own escaping then doubles every backslash, and `%` doubles for
/// field codes. `TryExec` skips the entry once that file is gone; `icon` is the
/// installed binary's name, which Tauri's packages name their icon after.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn desktop_entry(name: &str, exe: &Path, icon: &str) -> String {
    let mut quoted = String::new();
    for character in exe.to_string_lossy().chars() {
        match character {
            '"' | '`' | '$' => quoted.push_str("\\\\"),
            '\\' => quoted.push_str("\\\\\\"),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(character);
    }
    let try_exec = string_value(&exe.to_string_lossy());
    let icon = string_value(icon);
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nTryExec={try_exec}\nExec=\"{quoted}\" {BACKGROUND_ARG}\nIcon={icon}\nX-GNOME-Autostart-enabled=true\n"
    )
}

/// A desktop entry `string` value: only the spec's escapes, no quoting.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn string_value(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// The AppImage this process runs from; an empty `APPIMAGE` names none.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn appimage(var: Option<OsString>) -> Option<PathBuf> {
    var.filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// The entry's `Exec`, which tells whether it still runs this copy.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn exec_line(contents: &str) -> Option<&str> {
    contents
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("Exec="))
}

/// Whether the desktop's own startup settings left the entry on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn entry_enabled(contents: &str) -> bool {
    !contents.lines().map(str::trim).any(|line| {
        line.eq_ignore_ascii_case("Hidden=true")
            || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn entry_path(config_home: Option<OsString>, home: Option<OsString>, id: &str) -> Option<PathBuf> {
    let config = config_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("autostart").join(format!("{id}.desktop")))
}

/// SMAppService launch agents, for this app's own and for the network's host.
#[cfg(target_os = "macos")]
pub mod launch_agent {
    use std::path::{Path, PathBuf};

    use objc2::rc::Retained;
    use objc2_foundation::NSString;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    use super::Autostart;
    use crate::ShellError;

    fn agent(plist: &str) -> Option<Retained<SMAppService>> {
        if !objc2::available!(macos = 13.0) {
            return None;
        }
        let name = NSString::from_str(plist);
        // SAFETY: a class method that takes any plist name.
        Some(unsafe { SMAppService::agentServiceWithPlistName(&name) })
    }

    /// The `.app` this process runs from.
    pub fn bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let bundle = exe.parent()?.parent()?.parent()?.to_path_buf();
        bundle
            .extension()
            .is_some_and(|ext| ext == "app")
            .then_some(bundle)
    }

    /// Whether this bundle carries `plist` where SMAppService looks for it.
    pub fn carries(plist: &str) -> bool {
        bundle().is_some_and(|bundle| {
            bundle
                .join("Contents/Library/LaunchAgents")
                .join(plist)
                .is_file()
        })
    }

    /// Disk images and App Translocation both mount read-only.
    pub fn read_only(path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: a NUL-terminated path, and a buffer statfs fills on success.
        unsafe {
            libc::statfs(path.as_ptr(), stats.as_mut_ptr()) == 0
                && (stats.assume_init().f_flags & libc::MNT_RDONLY as u32) != 0
        }
    }

    /// `offered`: the app offers this agent here at all. A copy on a disk
    /// image or translocated reads Move even when an installed copy registered
    /// the agent: launchd would run that copy, or nothing once it is gone.
    pub fn classify(offered: bool, read_only: bool, status: SMAppServiceStatus) -> Autostart {
        if !offered {
            return Autostart::Unsupported;
        }
        if read_only {
            return Autostart::Move;
        }
        match status {
            SMAppServiceStatus::Enabled => Autostart::On,
            SMAppServiceStatus::RequiresApproval => Autostart::Approval,
            // Some systems report a never-registered agent as not found.
            _ => Autostart::Off,
        }
    }

    fn current(agent: &SMAppService, offered: bool) -> Autostart {
        let read_only = bundle().as_deref().is_some_and(read_only);
        // SAFETY: a status read.
        classify(offered, read_only, unsafe { agent.status() })
    }

    /// Blocking.
    pub fn state(plist: &str, offered: bool) -> Autostart {
        agent(plist).map_or(Autostart::Unsupported, |agent| current(&agent, offered))
    }

    /// Blocking. Leaves a copy that cannot register as it is.
    pub fn switch(plist: &str, offered: bool, on: bool) -> Result<Autostart, ShellError> {
        let agent = agent(plist).ok_or_else(|| {
            ShellError::new("unsupported", "Start at login needs macOS 13 or later")
        })?;
        let before = current(&agent, offered);
        if matches!(before, Autostart::Move | Autostart::Unsupported) {
            return Ok(before);
        }
        // SAFETY: registration calls on a service for this bundle's plist.
        let result = unsafe {
            if on {
                agent.registerAndReturnError()
            } else {
                agent.unregisterAndReturnError()
            }
        };
        let after = current(&agent, offered);
        match result {
            Ok(()) => Ok(after),
            // Already as asked, or waiting for the user's approval.
            Err(_) if (after == Autostart::On) == on || after == Autostart::Approval => Ok(after),
            Err(error) => Err(ShellError::new(
                "login_item_failed",
                error.localizedDescription().to_string(),
            )),
        }
    }

    pub(super) fn open_settings() {
        if objc2::available!(macos = 13.0) {
            // SAFETY: opens System Settings; no arguments.
            unsafe { SMAppService::openSystemSettingsLoginItems() };
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Autostart, LoginLaunch, launch_agent};
    use crate::ShellError;

    pub(super) fn state(launch: &LoginLaunch) -> Autostart {
        launch_agent::state(
            launch.agent_plist,
            launch_agent::carries(launch.agent_plist),
        )
    }

    pub(super) fn set(launch: &LoginLaunch, on: bool) -> Result<Autostart, ShellError> {
        launch_agent::switch(
            launch.agent_plist,
            launch_agent::carries(launch.agent_plist),
            on,
        )
    }

    pub(super) fn refresh(_: &LoginLaunch) {}

    pub(super) fn open_settings() {
        launch_agent::open_settings();
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::HSTRING;

    use super::{Autostart, LoginLaunch, run_command, startup_approved};
    use crate::ShellError;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Where Task Manager and Settings › Apps › Startup turn an entry off.
    const APPROVED_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    /// A value of the user's `key`, or `None` when there is none.
    fn read(key: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let mut data = [0u8; 4096];
        let mut size = data.len() as u32;
        // SAFETY: writes at most `size` bytes into `data` and the length to `size`.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                kind,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        read.is_ok()
            .then(|| data[..(size as usize).min(data.len())].to_vec())
    }

    fn run_value(launch: &LoginLaunch) -> Option<String> {
        let bytes = read(RUN_KEY, launch.name, RRF_RT_REG_SZ)?;
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&wide))
    }

    fn write_run(launch: &LoginLaunch, command: &str) -> WIN32_ERROR {
        let command: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a NUL-terminated UTF-16 string and its length in bytes.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(launch.name),
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                (command.len() * 2) as u32,
            )
        }
    }

    pub(super) fn state(launch: &LoginLaunch) -> Autostart {
        // A development build never starts at login.
        if cfg!(debug_assertions) {
            return Autostart::Unsupported;
        }
        if run_value(launch).is_none() {
            return Autostart::Off;
        }
        // Turned off in Windows' Startup apps: off here too, and switching on
        // clears it.
        if startup_approved(read(APPROVED_KEY, launch.name, RRF_RT_REG_BINARY).as_deref()) {
            Autostart::On
        } else {
            Autostart::Off
        }
    }

    pub(super) fn set(launch: &LoginLaunch, on: bool) -> Result<Autostart, ShellError> {
        if state(launch) == Autostart::Unsupported {
            return Ok(Autostart::Unsupported);
        }
        let result = if on {
            let exe =
                std::env::current_exe().map_err(|error| ShellError::internal(error.to_string()))?;
            let written = write_run(launch, &run_command(&exe));
            // SAFETY: deletes one value under the user's own key; a missing one is fine.
            let _ = unsafe {
                RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(APPROVED_KEY),
                    &HSTRING::from(launch.name),
                )
            };
            written
        } else {
            // SAFETY: deletes one value of the user's Run key.
            unsafe {
                RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(RUN_KEY),
                    &HSTRING::from(launch.name),
                )
            }
        };
        let after = state(launch);
        if result.is_ok() || (after == Autostart::On) == on {
            Ok(after)
        } else {
            Err(ShellError::new(
                "login_item_failed",
                format!("Could not change the Run key: {}", result.0),
            ))
        }
    }

    pub(super) fn refresh(launch: &LoginLaunch) {
        if state(launch) != Autostart::On {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let command = run_command(&exe);
        if run_value(launch).as_deref() != Some(command.as_str()) {
            let _ = write_run(launch, &command);
        }
    }

    pub(super) fn open_settings() {}
}

#[cfg(target_os = "linux")]
mod platform {
    use std::path::PathBuf;

    use super::{
        Autostart, LoginLaunch, appimage, desktop_entry, entry_enabled, entry_path, exec_line,
    };
    use crate::ShellError;

    /// An AppImage runs from a mount that changes each launch, so the entry
    /// names the AppImage itself.
    fn command() -> std::io::Result<PathBuf> {
        match appimage(std::env::var_os("APPIMAGE")) {
            Some(appimage) => Ok(appimage),
            None => std::env::current_exe(),
        }
    }

    /// The running binary's name, inside an AppImage too.
    fn icon() -> String {
        std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    }

    fn entry(launch: &LoginLaunch, exe: &std::path::Path) -> String {
        desktop_entry(launch.name, exe, &icon())
    }

    fn path(launch: &LoginLaunch) -> Option<PathBuf> {
        entry_path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
            launch.id,
        )
    }

    pub(super) fn state(launch: &LoginLaunch) -> Autostart {
        // A development build never starts at login.
        let Some(path) = path(launch).filter(|_| !cfg!(debug_assertions)) else {
            return Autostart::Unsupported;
        };
        // An entry the desktop turned off counts as off: switching on rewrites it.
        match std::fs::read_to_string(path) {
            Ok(contents) if entry_enabled(&contents) => Autostart::On,
            _ => Autostart::Off,
        }
    }

    pub(super) fn set(launch: &LoginLaunch, on: bool) -> Result<Autostart, ShellError> {
        if state(launch) == Autostart::Unsupported {
            return Ok(Autostart::Unsupported);
        }
        let path = path(launch)
            .ok_or_else(|| ShellError::new("unsupported", "No folder for autostart entries"))?;
        let result = if on {
            let exe = command().map_err(|error| ShellError::internal(error.to_string()))?;
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, entry(launch, &exe)))
        } else {
            std::fs::remove_file(&path).or_else(|error| match error.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            })
        };
        result.map_err(|error| {
            ShellError::new(
                "login_item_failed",
                format!("Could not change the autostart entry: {error}"),
            )
        })?;
        Ok(state(launch))
    }

    pub(super) fn refresh(launch: &LoginLaunch) {
        if state(launch) != Autostart::On {
            return;
        }
        let (Some(path), Ok(exe)) = (path(launch), command()) else {
            return;
        };
        let wanted = entry(launch, &exe);
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if exec_line(&current) != exec_line(&wanted) {
            let _ = std::fs::write(&path, wanted);
        }
    }

    pub(super) fn open_settings() {}
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod platform {
    use super::{Autostart, LoginLaunch};
    use crate::ShellError;

    pub(super) fn state(_: &LoginLaunch) -> Autostart {
        Autostart::Unsupported
    }

    pub(super) fn set(_: &LoginLaunch, _: bool) -> Result<Autostart, ShellError> {
        Ok(Autostart::Unsupported)
    }

    pub(super) fn refresh(_: &LoginLaunch) {}

    pub(super) fn open_settings() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_login_launch_opens_no_window() {
        assert!(to_tray(["ratspeak", BACKGROUND_ARG]));
        assert!(!to_tray(["ratspeak"]));
        assert!(!to_tray(["ratspeak", LOGIN_ARG]));
    }

    #[test]
    fn the_default_applies_once_and_only_from_an_installed_copy() {
        assert_eq!(first_launch(false, Autostart::Off), FirstLaunch::Enable);
        assert_eq!(first_launch(true, Autostart::Off), FirstLaunch::Skip);
        assert_eq!(first_launch(false, Autostart::Move), FirstLaunch::Skip);
        assert_eq!(
            first_launch(false, Autostart::Unsupported),
            FirstLaunch::Skip
        );
    }

    #[test]
    fn the_default_never_overrides_a_choice_made_in_system_settings() {
        assert_eq!(
            first_launch(false, Autostart::Approval),
            FirstLaunch::Record
        );
        assert_eq!(first_launch(false, Autostart::On), FirstLaunch::Record);
    }

    #[test]
    fn a_macos_login_launch_hands_over_to_launchservices_in_the_background() {
        let args = relaunch_args(Path::new("/Applications/Ratspeak.app"));
        let args: Vec<&str> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "-n",
                "-g",
                "-j",
                "-a",
                "/Applications/Ratspeak.app",
                "--args",
                BACKGROUND_ARG
            ]
        );
        // The relaunched app must not hand over again.
        assert_ne!(BACKGROUND_ARG, LOGIN_ARG);
    }

    #[test]
    fn windows_runs_the_quoted_app_in_the_background() {
        assert_eq!(
            run_command(Path::new(r"C:\Program Files\Ratspeak\Ratspeak.exe")),
            r#""C:\Program Files\Ratspeak\Ratspeak.exe" --background"#
        );
    }

    #[test]
    fn windows_startup_apps_can_turn_the_entry_off() {
        assert!(startup_approved(None));
        assert!(startup_approved(Some(&[])));
        assert!(startup_approved(Some(&[2, 0, 0, 0])));
        assert!(startup_approved(Some(&[6])));
        assert!(!startup_approved(Some(&[3, 0, 0, 0, 7, 7, 7, 7])));
        assert!(!startup_approved(Some(&[7])));
    }

    #[test]
    fn only_the_default_profile_starts_at_login() {
        assert!(default_profile(None));
        assert!(default_profile(Some("".into())));
        assert!(default_profile(Some("  ".into())));
        assert!(!default_profile(Some("/tmp/test-profile".into())));
    }

    /// The desktop entry spec read back: the value's escapes first, then the
    /// quoted argument's, then `%%`.
    fn exec_path(entry: &str) -> String {
        let value = exec_line(entry).unwrap();
        let mut unescaped = String::new();
        let mut chars = value.chars();
        while let Some(character) = chars.next() {
            if character == '\\' {
                match chars.next() {
                    Some('\\') => unescaped.push('\\'),
                    other => panic!("invalid value escape before {other:?}"),
                }
            } else {
                unescaped.push(character);
            }
        }
        let quoted = unescaped
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix(&format!("\" {BACKGROUND_ARG}")))
            .unwrap();
        let mut path = String::new();
        let mut chars = quoted.chars();
        while let Some(character) = chars.next() {
            match character {
                '\\' => path.push(chars.next().unwrap()),
                '"' | '`' | '$' => panic!("{character} must be escaped"),
                '%' => {
                    assert_eq!(chars.next(), Some('%'));
                    path.push('%');
                }
                _ => path.push(character),
            }
        }
        path
    }

    #[test]
    fn linux_autostarts_the_quoted_app_in_the_background() {
        let exe = "/opt/Rat speak/$app\"x`y\\z%1";
        let entry = desktop_entry("Ratspeak", Path::new(exe), "ratspeak");
        assert!(entry.starts_with("[Desktop Entry]\nType=Application\nName=Ratspeak\n"));
        // A string value, not a command line: only backslashes are escaped.
        assert!(entry.contains("\nTryExec=/opt/Rat speak/$app\"x`y\\\\z%1\n"));
        assert!(entry.contains("\nIcon=ratspeak\n"));
        assert_eq!(
            exec_line(&entry),
            Some(r#""/opt/Rat speak/\\$app\\"x\\`y\\\\z%%1" --background"#)
        );
        assert_eq!(exec_path(&entry), exe);
        assert!(entry_enabled(&entry));
        assert!(!entry_enabled(&format!("{entry}Hidden=true\n")));
        assert!(!entry_enabled(&format!(
            "{entry}X-GNOME-Autostart-enabled=false\n"
        )));
    }

    #[test]
    fn an_entry_for_another_copy_is_rewritten_and_one_the_desktop_edited_is_not() {
        let installed = desktop_entry(
            "Ratspeak",
            Path::new("/home/u/Ratspeak-1.AppImage"),
            "ratspeak",
        );
        let moved = desktop_entry(
            "Ratspeak",
            Path::new("/home/u/Apps/Ratspeak-2.AppImage"),
            "ratspeak",
        );
        assert_ne!(exec_line(&installed), exec_line(&moved));
        let edited = format!("{installed}X-GNOME-Autostart-Delay=5\n");
        assert_eq!(exec_line(&edited), exec_line(&installed));
    }

    #[test]
    fn the_appimage_entry_starts_the_appimage_itself() {
        let entry = desktop_entry(
            "Ratspeak Core",
            Path::new("/home/u/Ratspeak-Core.AppImage"),
            "ratspeak-core",
        );
        assert_eq!(
            exec_line(&entry),
            Some(r#""/home/u/Ratspeak-Core.AppImage" --background"#)
        );
        assert!(entry.contains("\nTryExec=/home/u/Ratspeak-Core.AppImage\n"));
    }

    #[test]
    fn an_empty_appimage_variable_names_no_appimage() {
        assert_eq!(appimage(None), None);
        assert_eq!(appimage(Some("".into())), None);
        assert_eq!(
            appimage(Some("/home/u/Ratspeak.AppImage".into())),
            Some(PathBuf::from("/home/u/Ratspeak.AppImage"))
        );
    }

    #[test]
    fn linux_entries_live_in_the_xdg_config_home() {
        assert_eq!(
            entry_path(
                Some("/x".into()),
                Some("/home/u".into()),
                "org.ratspeak.desktop"
            ),
            Some(PathBuf::from("/x/autostart/org.ratspeak.desktop.desktop"))
        );
        assert_eq!(
            entry_path(Some("".into()), Some("/home/u".into()), "id"),
            Some(PathBuf::from("/home/u/.config/autostart/id.desktop"))
        );
        assert_eq!(entry_path(None, None, "id"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_switch_follows_launchd_and_where_this_copy_runs() {
        use objc2_service_management::SMAppServiceStatus as Status;
        let classify = launch_agent::classify;
        assert_eq!(classify(true, false, Status::Enabled), Autostart::On);
        assert_eq!(classify(true, false, Status::NotRegistered), Autostart::Off);
        assert_eq!(classify(true, false, Status::NotFound), Autostart::Off);
        assert_eq!(
            classify(true, false, Status::RequiresApproval),
            Autostart::Approval
        );
        assert_eq!(classify(true, true, Status::NotRegistered), Autostart::Move);
        // A registration made from an installed copy is not this copy's.
        assert_eq!(classify(true, true, Status::Enabled), Autostart::Move);
        assert_eq!(
            classify(true, true, Status::RequiresApproval),
            Autostart::Move
        );
        assert_eq!(
            classify(false, false, Status::Enabled),
            Autostart::Unsupported
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_read_only_volume_is_not_an_installed_copy() {
        // The sealed system volume mounts read-only, as a disk image does.
        assert!(launch_agent::read_only(Path::new("/System/Library")));
        assert!(!launch_agent::read_only(&std::env::temp_dir()));
    }
}
