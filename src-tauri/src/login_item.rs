//! Start at login. On macOS the host is a launchd agent the app registers
//! with SMAppService (`Contents/Library/LaunchAgents`): launchd starts it at
//! login and after a crash, while a clean exit (Stop) leaves it stopped until
//! the next login or Start. A second agent puts the app in the menu bar
//! (`ratspeak_shell::autostart`). Windows and Linux register the tray app,
//! which supervises the host. On Android the same switch is start at boot:
//! the network service reads it, on by default.

use std::path::Path;

#[cfg(not(target_os = "android"))]
use ratspeak_shell::autostart::LoginLaunch;
use ratspeak_shell::autostart::{self, Autostart, FirstLaunch};
use ratspeak_shell::{Shell, ShellError};
use serde_json::{json, Value};
use tauri::State;

use crate::host_control;

/// The agent's launchd label, and its plist under `Contents/Library/LaunchAgents`.
pub const AGENT_LABEL: &str = "org.ratspeak.core.host";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const AGENT_PLIST: &str = "org.ratspeak.core.host.plist";

/// This app at login, in the menu bar or tray with no window.
#[cfg(not(target_os = "android"))]
const APP: LoginLaunch = LoginLaunch {
    agent_plist: "org.ratspeak.core.app.plist",
    name: crate::PRODUCT_NAME,
    id: "org.ratspeak.core",
};

/// Serializes switching, the first-launch default included.
static SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// launchd's name for the agent in this user's GUI session.
pub fn agent_target() -> String {
    #[cfg(target_os = "macos")]
    // SAFETY: getuid has no failure mode.
    let uid = unsafe { libc::getuid() };
    #[cfg(not(target_os = "macos"))]
    let uid = 0;
    format!("gui/{uid}/{AGENT_LABEL}")
}

pub async fn state() -> Autostart {
    tauri::async_runtime::spawn_blocking(platform::state)
        .await
        .unwrap_or(Autostart::Unsupported)
}

async fn enable(shell: &Shell) -> Result<Autostart, ShellError> {
    let state = tauri::async_runtime::spawn_blocking(|| platform::switch(true))
        .await
        .map_err(|error| ShellError::internal(error.to_string()))??;
    if cfg!(target_os = "macos") && state == Autostart::On {
        host_control::hand_over_to_agent(shell).await;
    }
    Ok(state)
}

async fn disable(shell: &Shell) -> Result<Autostart, ShellError> {
    let running = shell.link.state().is_attached();
    let state = tauri::async_runtime::spawn_blocking(|| platform::switch(false))
        .await
        .map_err(|error| ShellError::internal(error.to_string()))??;
    if cfg!(target_os = "macos") && running && state != Autostart::On {
        host_control::take_over_from_agent(shell).await?;
    }
    Ok(state)
}

/// At each launch: an entry an update or a move left naming another copy
/// starts this one (Windows, Linux).
pub async fn refresh() {
    let _switch = SWITCH.lock().await;
    let _ = tauri::async_runtime::spawn_blocking(platform::refresh).await;
}

/// Turns Start at login on once, at the first launch the user started; a
/// login launch finds it decided.
pub async fn apply_default(shell: &Shell, marker: &Path) {
    let _switch = SWITCH.lock().await;
    match autostart::first_launch(marker.exists(), state().await) {
        FirstLaunch::Skip => return,
        FirstLaunch::Record => {}
        FirstLaunch::Enable => {
            // A host already running hands over to the agent's.
            if cfg!(target_os = "macos") {
                host_control::running(shell).await;
            }
            if let Err(error) = enable(shell).await {
                tracing::warn!(code = error.code, "start at login default failed");
                return;
            }
        }
    }
    autostart::record_default(marker);
}

/// What the switch follows: the phone's boot on Android.
#[cfg(target_os = "android")]
const START: &str = "boot";
#[cfg(not(target_os = "android"))]
const START: &str = "login";

fn reply(state: Autostart) -> Value {
    json!({ "state": state.as_str(), "start": START })
}

/// Waits out a switch in progress, the first-launch default included, so it
/// never reports the state from before it.
#[tauri::command]
pub async fn login_item_state() -> Result<Value, ShellError> {
    let _switch = SWITCH.lock().await;
    Ok(reply(state().await))
}

#[tauri::command]
pub async fn set_login_item(shell: State<'_, Shell>, enabled: bool) -> Result<Value, ShellError> {
    let _switch = SWITCH.lock().await;
    let state = match (enabled, state().await) {
        (true, Autostart::Off) => enable(&shell).await?,
        (false, Autostart::On) => disable(&shell).await?,
        (_, unchanged) => unchanged,
    };
    Ok(reply(state))
}

/// Where the user allows a registered agent that System Settings turned off.
#[tauri::command]
pub async fn open_login_items() -> Result<Value, ShellError> {
    autostart::open_settings();
    Ok(json!({ "ok": true }))
}

#[cfg(target_os = "macos")]
mod platform {
    use ratspeak_shell::autostart::{launch_agent, Autostart};
    use ratspeak_shell::ShellError;

    use super::{AGENT_PLIST, APP};
    use crate::host_control;

    /// The agent serves only the default profile, from a bundle carrying it.
    fn offered() -> bool {
        host_control::bundled_helper().is_some()
            && launch_agent::carries(AGENT_PLIST)
            && ratspeak_shell::autostart::serves_default_profile()
    }

    pub(super) fn state() -> Autostart {
        launch_agent::state(AGENT_PLIST, offered())
    }

    /// A launch agent runs the bundle that registered it.
    pub(super) fn refresh() {}

    pub(super) fn switch(on: bool) -> Result<Autostart, ShellError> {
        let state = launch_agent::switch(AGENT_PLIST, offered(), on)?;
        // The menu-bar agent follows the host's; without it the app is only
        // in the menu bar once opened.
        if (state == Autostart::On) == on {
            if let Err(error) = APP.set(on) {
                tracing::warn!(code = error.code, on, "could not switch the menu-bar agent");
            }
        }
        Ok(state)
    }
}

/// The service's own setting, set from this window's process through the
/// shell; the service reads it at boot. Its default lives with the service.
#[cfg(target_os = "android")]
mod platform {
    use ratspeak_shell::android_host;
    use ratspeak_shell::autostart::Autostart;
    use ratspeak_shell::ShellError;

    fn shown(on: Option<bool>) -> Autostart {
        match on {
            Some(true) => Autostart::On,
            Some(false) => Autostart::Off,
            None => Autostart::Unsupported,
        }
    }

    pub(super) fn state() -> Autostart {
        shown(android_host::start_at_boot())
    }

    pub(super) fn switch(on: bool) -> Result<Autostart, ShellError> {
        Ok(shown(android_host::set_start_at_boot(on)))
    }

    pub(super) fn refresh() {}
}

#[cfg(not(any(target_os = "macos", target_os = "android")))]
mod platform {
    use ratspeak_shell::autostart::{serves_default_profile, Autostart};
    use ratspeak_shell::ShellError;

    use super::APP;

    /// A `RATSPEAK_DATA_DIR` profile offers no switch: a login launch would
    /// not carry it.
    pub(super) fn state() -> Autostart {
        if !serves_default_profile() {
            return Autostart::Unsupported;
        }
        APP.state()
    }

    pub(super) fn switch(on: bool) -> Result<Autostart, ShellError> {
        if !serves_default_profile() {
            return Ok(Autostart::Unsupported);
        }
        APP.set(on)
    }

    pub(super) fn refresh() {
        if serves_default_profile() {
            APP.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{config, macos_config, packaged};

    fn agent(path: &str) -> plist::Dictionary {
        plist::Value::from_file(packaged(path))
            .unwrap()
            .into_dictionary()
            .unwrap()
    }

    /// The app's identifier and where its agents' plists come from.
    fn channel() -> (String, &'static str) {
        let identifier = config("tauri.conf.json")["identifier"]
            .as_str()
            .unwrap()
            .to_owned();
        (identifier, "macos")
    }

    fn bundled_files() -> serde_json::Map<String, Value> {
        macos_config()["bundle"]["macOS"]["files"]
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn launchd_runs_the_bundled_helper_and_restarts_it_only_after_a_failure() {
        let (identifier, folder) = channel();
        let agent = agent(&format!("{folder}/{AGENT_PLIST}"));
        assert_eq!(agent["Label"].as_string(), Some(AGENT_LABEL));
        assert_eq!(AGENT_LABEL, format!("{identifier}.host"));
        assert_eq!(
            agent["BundleProgram"].as_string(),
            Some(
                format!(
                    "Contents/Helpers/{}/Contents/MacOS/ratspeakd",
                    host_control::HELPER_APP
                )
                .as_str()
            )
        );
        let args: Vec<&str> = agent["ProgramArguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_string().unwrap())
            .collect();
        // A profile another host serves ends launchd's run cleanly, so launchd
        // does not restart it for as long as the other host runs. Ratspeak
        // Core's host adopts a 1.x profile, once Core's own agreement is accepted.
        assert_eq!(
            args,
            [
                "ratspeakd",
                "--wait",
                host_control::HANDOVER_SECS,
                "--supervised",
                host_control::ADOPT_ARG,
                host_control::CORE_AGREEMENT_ARG
            ]
        );
        assert_eq!(agent["RunAtLoad"].as_boolean(), Some(true));
        // Stop and logout exit cleanly and stay stopped; a crash comes back.
        let keep_alive = agent["KeepAlive"].as_dictionary().unwrap();
        assert_eq!(keep_alive["SuccessfulExit"].as_boolean(), Some(false));
        // launchd waits for a stopping host as long as a new one would.
        assert_eq!(
            agent["ExitTimeOut"]
                .as_signed_integer()
                .map(|secs| secs.to_string()),
            Some(host_control::HANDOVER_SECS.to_owned())
        );
        let associated = agent["AssociatedBundleIdentifiers"].as_array().unwrap();
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].as_string(), Some(identifier.as_str()));
        // The bundle carries it where SMAppService looks for AGENT_PLIST.
        assert_eq!(
            bundled_files()[&format!("Library/LaunchAgents/{AGENT_PLIST}")],
            format!("{folder}/{AGENT_PLIST}")
        );
    }

    #[test]
    fn launchd_puts_the_app_in_the_menu_bar_at_login_and_never_keeps_it_alive() {
        let (identifier, folder) = channel();
        let agent = agent(&format!("{folder}/{}", APP.agent_plist));
        assert_eq!(
            agent["Label"].as_string(),
            Some(format!("{identifier}.app").as_str())
        );
        let program = concat!("Contents/MacOS/", env!("CARGO_PKG_NAME"));
        assert_eq!(agent["BundleProgram"].as_string(), Some(program));
        let args: Vec<&str> = agent["ProgramArguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_string().unwrap())
            .collect();
        assert_eq!(args, [env!("CARGO_PKG_NAME"), autostart::LOGIN_ARG]);
        assert_eq!(agent["RunAtLoad"].as_boolean(), Some(true));
        // A quit from the menu stays quit.
        assert!(agent.get("KeepAlive").is_none());
        assert_eq!(agent["LimitLoadToSessionType"].as_string(), Some("Aqua"));
        assert_eq!(APP.id, identifier);
        assert_eq!(APP.name, crate::PRODUCT_NAME);
        assert_eq!(macos_config()["productName"], crate::PRODUCT_NAME);
        let associated = agent["AssociatedBundleIdentifiers"].as_array().unwrap();
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].as_string(), Some(identifier.as_str()));
        assert_eq!(
            bundled_files()[&format!("Library/LaunchAgents/{}", APP.agent_plist)],
            format!("{folder}/{}", APP.agent_plist)
        );
    }

    /// The switch never reports a state from before a change in progress, and
    /// macOS never relaunches the app at login without `--background`.
    #[test]
    fn the_switch_waits_out_a_change_and_macos_never_relaunches_the_app() {
        assert!(include_str!("login_item.rs").contains(
            "pub async fn login_item_state() -> Result<Value, ShellError> {\n    let _switch = SWITCH.lock().await;"
        ));
        assert!(include_str!("lib.rs").contains(
            "app.set_activation_policy(tauri::ActivationPolicy::Accessory);\n                ratspeak_shell::autostart::disable_relaunch_on_login();"
        ));
    }

    /// Windows and Linux register only the tray app, which starts and
    /// supervises the host; launchd's handover is macOS's alone.
    #[test]
    fn windows_and_linux_register_only_the_tray_app() {
        let source = include_str!("login_item.rs");
        let other = &source[source
            .find("#[cfg(not(any(target_os = \"macos\", target_os = \"android\")))]\nmod platform")
            .unwrap()..source.find("#[cfg(test)]\nmod tests").unwrap()];
        assert!(other.contains("APP.set(on)"));
        assert!(other.contains("APP.state()"));
        assert!(other.contains("APP.refresh()"));
        assert_eq!(other.matches("if !serves_default_profile()").count(), 2);
        assert!(source.contains(
            "if cfg!(target_os = \"macos\") && state == Autostart::On {\n        host_control::hand_over_to_agent"
        ));
        assert!(source
            .contains("if cfg!(target_os = \"macos\") && running && state != Autostart::On {"));
        assert!(include_str!("lib.rs").contains(
            "login_item::refresh().await;\n                if !agreed {\n                    return;\n                }\n                if let Some(marker) = default_marker {"
        ));
    }

    #[test]
    fn the_app_has_no_dock_icon() {
        let info = plist::Value::from_file(packaged("Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(info["LSUIElement"].as_boolean(), Some(true));
    }
}
