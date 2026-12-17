//! Ratspeak beside Ratspeak Core on iPhone and iPad: what it handed over
//! (its profile, staged in the host's data root, and the receipt the host
//! left), whether it is installed and opening it, and permission for the
//! alerts the tunnel posts for it. On Android, whether Ratspeak holds a
//! profile the host's first start will take; on a desktop, whether the
//! profile in place holds identities it will adopt or serve.

use ratspeak_shell::ios_group::Handover;
use ratspeak_shell::{Shell, ShellError};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

/// Whether the profile holds an identity, read without a host: an agreed iOS
/// phone whose tunnel never served starts at the welcome while it holds none.
#[tauri::command]
pub fn profile_has_identity(shell: State<'_, Shell>) -> bool {
    ratspeak_common::agreement::has_identity_material(&shell.data_root().join(".ratspeak"))
}

/// Read from the data root without a host, so a first run can say that
/// Ratspeak's identities wait to move in.
#[tauri::command]
pub async fn ratspeak_handover(
    app: AppHandle,
    shell: State<'_, Shell>,
) -> Result<Value, ShellError> {
    #[cfg(target_os = "ios")]
    let installed = ratspeak_shell::ios_group::messenger_installed(&app).await;
    #[cfg(not(target_os = "ios"))]
    let installed = {
        let _ = app;
        Some(false)
    };
    // Android, before this app's agreement: Ratspeak keeps its profile until the
    // host's first start takes it whole, so the first run says it will.
    // `RatspeakMessenger.holds` binds Ratspeak's hand-over service, so never on the main thread.
    #[cfg(target_os = "android")]
    let holds = tauri::async_runtime::spawn_blocking(|| {
        ratspeak_shell::android_host::static_int_with_context(
            "org.ratspeak.android.RatspeakMessenger",
            "holds",
        )
    })
    .await
    .ok()
    .flatten()
    .and_then(|answer| match answer {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    });
    #[cfg(target_os = "ios")]
    let holds: Option<bool> = None;
    // Desktop, before this app's agreement: the profile is adopted in place on the first Start.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let holds = Some(ratspeak_common::agreement::has_identity_material(
        &shell.data_root().join(".ratspeak"),
    ));
    #[cfg(target_os = "ios")]
    let group = ratspeak_shell::ios_group::paths();
    #[cfg(not(target_os = "ios"))]
    let group: Option<ratspeak_shell::ios_group::GroupPaths> = None;
    // Only an answer that Ratspeak is gone clears what it left unfinished.
    if let (Some(group), Some(false)) = (group.as_ref(), installed) {
        match group.clear_orphaned_stage(false, std::time::SystemTime::now()) {
            Ok(true) => tracing::info!("cleared a move Ratspeak never finished"),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not clear an unfinished move")
            }
        }
    }
    let handover = Handover::read(shell.data_root());
    let installed = installed.unwrap_or(false);
    // iOS: 2.0 declares `ratspeak-2:` from its install; 1.x never writes the group's state.
    #[cfg(target_os = "ios")]
    let two = if installed {
        ratspeak_shell::ios_group::messenger_two_installed(&app).await
    } else {
        None
    };
    #[cfg(not(target_os = "ios"))]
    let two: Option<bool> = None;
    let state = group
        .as_ref()
        .filter(|_| installed && two != Some(false))
        .and_then(|group| group.read_messenger_state());
    #[cfg(target_os = "android")]
    let older = tauri::async_runtime::spawn_blocking(|| {
        ratspeak_shell::android_host::static_int_with_context(MESSENGER_CLASS, "older")
    })
    .await
    .ok()
    .flatten();
    #[cfg(target_os = "ios")]
    let waiting = ios_waiting(installed, two, state.is_some()).map(Waiting::into_json);
    #[cfg(target_os = "android")]
    let waiting = android_waiting(older).map(Waiting::into_json);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let waiting: Option<Value> = None;
    let ratspeak = state.filter(|state| state.has_profile && !state.identities.is_empty());
    Ok(json!({
        "staged": handover.staged || holds == Some(true),
        "received": handover.received,
        "ratspeak_installed": installed,
        "ratspeak": ratspeak,
        "ratspeak_waiting": waiting,
    }))
}

#[cfg(target_os = "android")]
const MESSENGER_CLASS: &str = "org.ratspeak.android.RatspeakMessenger";
#[cfg(any(target_os = "android", test))]
const PLAY_LISTING: &str = "https://play.google.com/store/apps/details?id=org.ratspeak.android";
#[cfg(any(target_os = "android", target_os = "ios", test))]
const DOWNLOAD_PAGE: &str = "https://ratspeak.org/download.html";

/// A Ratspeak that may hold identities this app cannot read yet: one to
/// update (1.x publishes nothing), or a 2.0 that has not run since.
#[cfg(any(target_os = "android", target_os = "ios", test))]
#[derive(Debug, PartialEq, Eq)]
enum Waiting {
    Update(&'static str),
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Open,
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
impl Waiting {
    fn into_json(self) -> Value {
        match self {
            Waiting::Update(url) => json!({ "action": "update", "url": url }),
            Waiting::Open => json!({ "action": "open" }),
        }
    }
}

/// iOS: `installed` answers `ratspeak:`, `two` answers `ratspeak-2:`, and
/// `state` is whether Ratspeak 2.0 wrote what it holds into the group.
#[cfg(any(target_os = "ios", test))]
fn ios_waiting(installed: bool, two: Option<bool>, state: bool) -> Option<Waiting> {
    match (installed, two) {
        (true, Some(false)) => Some(Waiting::Update(DOWNLOAD_PAGE)),
        (true, Some(true)) if !state => Some(Waiting::Open),
        _ => None,
    }
}

/// Android: `RatspeakMessenger.older`'s code (`RatspeakHostPolicy.OLDER_*`).
#[cfg(any(target_os = "android", test))]
fn android_waiting(code: Option<i32>) -> Option<Waiting> {
    match code {
        Some(1) => Some(Waiting::Update(PLAY_LISTING)),
        Some(2) => Some(Waiting::Update(DOWNLOAD_PAGE)),
        _ => None,
    }
}

/// The person chose to start fresh beside an older Ratspeak. Android's
/// service then starts without waiting for its update; its identities are
/// offered beside the new ones once it is updated.
#[tauri::command]
pub async fn ratspeak_start_fresh() -> Result<Value, ShellError> {
    #[cfg(target_os = "android")]
    {
        let recorded = tauri::async_runtime::spawn_blocking(|| {
            ratspeak_shell::android_host::static_int_with_context(MESSENGER_CLASS, "startFresh")
        })
        .await
        .ok()
        .flatten();
        if recorded != Some(1) {
            return Err(ShellError::new("storage", "Could not save the choice"));
        }
    }
    Ok(json!({ "ok": true }))
}

/// Opens Ratspeak with `ratspeak://move`, which starts its Move (i-core-first).
#[tauri::command]
pub async fn bring_ratspeak_data() -> Result<Value, ShellError> {
    #[cfg(target_os = "ios")]
    if ratspeak_shell::ios_host::open_link("ratspeak://move") {
        return Ok(json!({ "ok": true }));
    }
    Err(ShellError::new(
        "unsupported",
        "Ratspeak could not be opened",
    ))
}

/// Opens Ratspeak where it was.
#[tauri::command]
pub async fn open_ratspeak() -> Result<Value, ShellError> {
    #[cfg(target_os = "ios")]
    if ratspeak_shell::ios_host::open_messenger() {
        return Ok(json!({ "ok": true }));
    }
    #[cfg(target_os = "android")]
    if ratspeak_shell::android_host::static_int_with_context(MESSENGER_CLASS, "open") == Some(1) {
        return Ok(json!({ "ok": true }));
    }
    Err(ShellError::new(
        "unsupported",
        "Ratspeak could not be opened",
    ))
}

/// Asks for permission to show the alerts the tunnel posts for Ratspeak; the
/// system asks the person once. With `wait`, replies once they have answered.
#[tauri::command]
pub async fn request_alert_permission(wait: Option<bool>) -> Result<Value, ShellError> {
    #[cfg(target_os = "ios")]
    if wait == Some(true) {
        let code = tauri::async_runtime::spawn_blocking(
            ratspeak_shell::ios_host::request_alert_permission_and_wait,
        )
        .await
        .unwrap_or(-1);
        return Ok(json!({ "asked": code >= 0, "state": alert_permission_name(code) }));
    }
    #[cfg(target_os = "ios")]
    let asked = ratspeak_shell::ios_host::request_alert_permission();
    #[cfg(not(target_os = "ios"))]
    let asked = {
        let _ = wait;
        false
    };
    Ok(json!({ "asked": asked }))
}

/// What iOS decided about those alerts: `not_determined` until the person is
/// asked, then `granted` or `denied`; `unknown` where it cannot tell.
#[tauri::command]
pub async fn alert_permission_state() -> Result<Value, ShellError> {
    #[cfg(target_os = "ios")]
    let code =
        tauri::async_runtime::spawn_blocking(ratspeak_shell::ios_host::alert_permission_status)
            .await
            .unwrap_or(-1);
    #[cfg(not(target_os = "ios"))]
    let code = -1;
    Ok(json!({ "state": alert_permission_name(code) }))
}

/// iOS: what the host keeps for Ratspeak of Ratspeak Core's alerts. Each time
/// this window attaches or comes on screen, it says whether iOS lets Ratspeak
/// Core post them, which Ratspeak's Settings shows, and drops the
/// registration of a Ratspeak that was deleted, so its alerts stop.
#[cfg(target_os = "ios")]
pub fn watch(app: &AppHandle) {
    use tauri::Manager;
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    ratspeak_shell::on_visibility(app, |app, visible| {
        if visible {
            tauri::async_runtime::spawn(check(app.clone()));
        }
    });
    let mut states = shell.link.subscribe_state();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut attached = false;
        loop {
            let now = states.borrow_and_update().is_attached();
            if now && !attached {
                check(app.clone()).await;
            }
            attached = now;
            if states.changed().await.is_err() {
                break;
            }
        }
    });
}

#[cfg(target_os = "ios")]
async fn check(app: AppHandle) {
    use ratspeak_ipc_client::api::settings::{GetNotificationSettings, SetCoreAlertsAllowed};
    use ratspeak_ipc_client::api::system::{GetClientAlerts, UnregisterClientAlerts};
    use tauri::Manager;
    let shell = app.state::<Shell>();
    let code =
        tauri::async_runtime::spawn_blocking(ratspeak_shell::ios_host::alert_permission_status)
            .await
            .unwrap_or(-1);
    if let Some(allowed) = core_alerts(code) {
        let known = shell
            .link
            .invoke(&GetNotificationSettings {})
            .await
            .ok()
            .and_then(|settings| settings.core_alerts);
        if known != Some(allowed) {
            let _ = shell.link.invoke(&SetCoreAlertsAllowed { allowed }).await;
        }
    }
    if ratspeak_shell::ios_group::messenger_installed(&app).await == Some(false) {
        let registered = shell
            .link
            .invoke(&GetClientAlerts {})
            .await
            .is_ok_and(|alerts| alerts.apps.iter().any(|app| app.app == MESSENGER));
        if registered {
            let deleted = UnregisterClientAlerts {
                app: Some(MESSENGER.into()),
            };
            if shell.link.invoke(&deleted).await.is_ok() {
                tracing::info!(reason = "messenger_deleted", "alerts unregistered");
            }
        }
    }
}

/// The app kind Ratspeak's alerts are registered under.
#[cfg(target_os = "ios")]
const MESSENGER: &str = "messenger";

/// Whether Ratspeak Core may post, from the Swift code: undecided counts as
/// not yet; unknown says nothing.
#[cfg(any(target_os = "ios", test))]
fn core_alerts(code: isize) -> Option<bool> {
    match code {
        0 | 1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

fn alert_permission_name(code: isize) -> &'static str {
    match code {
        0 => "not_determined",
        1 => "denied",
        2 => "granted",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        alert_permission_name, android_waiting, core_alerts, ios_waiting, Waiting, DOWNLOAD_PAGE,
        PLAY_LISTING,
    };

    #[test]
    fn an_older_ratspeak_is_updated_and_a_new_one_that_never_ran_is_opened() {
        // 1.x declares only `ratspeak:`; whatever the group holds, it is to update.
        assert_eq!(
            ios_waiting(true, Some(false), false),
            Some(Waiting::Update(DOWNLOAD_PAGE))
        );
        assert_eq!(
            ios_waiting(true, Some(false), true),
            Some(Waiting::Update(DOWNLOAD_PAGE))
        );
        // 2.0 says what it holds once it runs; before that, open it.
        assert_eq!(ios_waiting(true, Some(true), false), Some(Waiting::Open));
        assert_eq!(ios_waiting(true, Some(true), true), None);
        assert_eq!(ios_waiting(false, None, false), None, "no Ratspeak");
        assert_eq!(
            ios_waiting(true, None, false),
            None,
            "no answer says nothing"
        );
        assert_eq!(
            android_waiting(Some(1)),
            Some(Waiting::Update(PLAY_LISTING))
        );
        assert_eq!(
            android_waiting(Some(2)),
            Some(Waiting::Update(DOWNLOAD_PAGE))
        );
        for code in [Some(0), Some(-1), None] {
            assert_eq!(android_waiting(code), None);
        }
        assert_eq!(
            Waiting::Update(PLAY_LISTING).into_json(),
            serde_json::json!({ "action": "update", "url": PLAY_LISTING })
        );
        assert_eq!(
            Waiting::Open.into_json(),
            serde_json::json!({ "action": "open" })
        );
    }

    #[test]
    fn ratspeak_hears_alerts_are_off_until_ios_grants_them() {
        assert_eq!(core_alerts(0), Some(false), "not asked yet");
        assert_eq!(core_alerts(1), Some(false));
        assert_eq!(core_alerts(2), Some(true));
        assert_eq!(core_alerts(-1), None, "unknown changes nothing");
    }

    #[test]
    fn alert_permission_names_follow_the_swift_codes() {
        assert_eq!(alert_permission_name(0), "not_determined");
        assert_eq!(alert_permission_name(1), "denied");
        assert_eq!(alert_permission_name(2), "granted");
        assert_eq!(alert_permission_name(-1), "unknown");
        assert_eq!(alert_permission_name(7), "unknown");
    }
}
