//! The file log writes only while it is on, only what the target policy
//! allows, and reads back its own tail.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

// One callsite, so its first use (while off) cannot keep it off later.
fn note(text: &str) {
    tracing::info!(target: "ratspeak_runtime", "{text}");
}

#[test]
fn the_file_log_records_only_while_on() {
    let root = tempfile::tempdir().unwrap();
    let mut guard = ratspeak_diagnostics::init_in(root.path(), "test");
    let log = root.path().join("test").join("ratspeak.log");
    assert!(!ratspeak_diagnostics::file_log_enabled(), "off until asked");

    note("before it was on");
    ratspeak_diagnostics::set_file_log(true).unwrap();
    assert!(ratspeak_diagnostics::file_log_enabled());
    note("while it was on");
    tracing::info!(target: "rns_transport", "outside the policy");
    ratspeak_diagnostics::set_file_log(false).unwrap();
    note("after it was off");

    let written = std::fs::read_to_string(&log).unwrap();
    assert!(written.contains("while it was on"));
    for absent in ["before it was on", "outside the policy", "after it was off"] {
        assert!(!written.contains(absent), "{absent:?} reached the file");
    }
    let tail = ratspeak_diagnostics::file_log_tail(1024).unwrap();
    assert!(tail.contains("while it was on"));
    assert_eq!(
        ratspeak_diagnostics::file_log_tail(10)
            .unwrap()
            .lines()
            .count(),
        0,
        "a cut tail starts at a line"
    );
    guard.shutdown();
}
