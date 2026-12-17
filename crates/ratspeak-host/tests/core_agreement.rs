//! Ratspeak Core's launchers start `ratspeakd --core-agreement`: before Core's
//! own first-run agreement (its window's record in Core's app folder) no host
//! runs and the profile is not touched, a launch agent's run included.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Its exit code, or `None` when it was still running after 20 s (a host that served).
fn ratspeakd(home: &Path, profile: &Path, extra: &[&str]) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ratspeakd"))
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env_remove("RATSPEAK_DATA_DIR")
        .arg("--data-dir")
        .arg(profile)
        .arg("--core-agreement")
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("ratspeakd runs");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("its status") {
            return Some(status.code().unwrap_or(-1));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[test]
fn a_core_launch_before_cores_agreement_runs_no_host_and_touches_nothing() {
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    assert_eq!(
        ratspeakd(home.path(), &profile, &[]),
        Some(7),
        "setup needed"
    );
    assert_eq!(
        ratspeakd(home.path(), &profile, &["--supervised"]),
        Some(0),
        "launchd leaves it stopped"
    );
    // Core's app folder as the child sees it, under its own HOME. A record without documents is no
    // acceptance; Ratspeak's own agreement lives in another app's folder.
    let app_dir = if cfg!(target_os = "macos") {
        home.path().join("Library/Application Support")
    } else {
        home.path().join(".local/share")
    }
    .join(ratspeak_ipc::CORE_IDENTIFIER);
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(
        app_dir.join("preferences.json"),
        br#"{"agreement":{"at":1}}"#,
    )
    .unwrap();
    assert_eq!(ratspeakd(home.path(), &profile, &[]), Some(7));
    assert_eq!(
        std::fs::read_dir(&profile).unwrap().count(),
        0,
        "nothing written in the profile"
    );
    // Accepted: the gate lets it by, and this host goes on to its profile (a file here, so it
    // stops there with an ordinary failure instead of serving).
    std::fs::write(
        app_dir.join("preferences.json"),
        br#"{"agreement":{"documents":{"terms":"2026-11-22"},"at":1}}"#,
    )
    .unwrap();
    let not_a_folder = home.path().join("not-a-folder");
    std::fs::write(&not_a_folder, b"").unwrap();
    let passed = ratspeakd(home.path(), &not_a_folder, &[]);
    assert!(
        passed.is_some_and(|code| code != 7 && code != 0),
        "past Core's agreement: {passed:?}"
    );
}
