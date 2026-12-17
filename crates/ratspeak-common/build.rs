// Embeds Ratspeak Core's display version: a release tag, else the repo's VERSION.
fn main() {
    println!("cargo::rerun-if-changed=../../VERSION");
    println!("cargo::rerun-if-env-changed=RATSPEAK_DISPLAY_VERSION");
    println!("cargo::rerun-if-env-changed=GITHUB_REF_NAME");
    if let Some(version) = display_version() {
        println!("cargo::rustc-env=RATSPEAK_DISPLAY_VERSION={version}");
    }
}

// The first candidate that names a version wins, so a branch build still reads VERSION.
fn display_version() -> Option<String> {
    let version_file =
        std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
            .join("../../VERSION");
    ["RATSPEAK_DISPLAY_VERSION", "GITHUB_REF_NAME"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .chain(std::fs::read_to_string(version_file).ok())
        .find_map(|value| normalize_display_version(&value))
}

fn normalize_display_version(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let version = trimmed.strip_prefix('v').unwrap_or(trimmed).trim();
    version
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_digit())
        .then(|| version.to_string())
}
