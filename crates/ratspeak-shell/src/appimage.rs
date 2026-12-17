//! What an AppImage's `AppRun` and its hooks put in the environment: library,
//! data and plugin paths into its mount, and its own variables. A program from
//! outside the mount, or another AppImage launch, must not inherit them.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::Command;

/// Set by the runtime or the GTK and GStreamer hooks, never by the user.
const APPIMAGE_ONLY: [&str; 7] = [
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "GTK_THEME",
    "GST_REGISTRY_REUSE_PLUGIN_SCANNER",
    "PYTHONDONTWRITEBYTECODE",
];

/// Clears `command`'s environment of this AppImage's, when this process runs from one.
pub fn clean_env(command: &mut Command) {
    let Some(appdir) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) else {
        return;
    };
    for (key, value) in cleaned(std::env::vars_os(), &appdir) {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
}

/// The variables to change: `None` removes one, `Some` keeps only its
/// `:`-separated entries outside `appdir`.
fn cleaned(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    appdir: &OsStr,
) -> Vec<(OsString, Option<OsString>)> {
    let appdir = appdir
        .as_bytes()
        .strip_suffix(b"/")
        .unwrap_or(appdir.as_bytes());
    let inside = |entry: &[u8]| {
        entry
            .strip_prefix(appdir)
            .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
    };
    vars.into_iter()
        .filter_map(|(key, value)| {
            if APPIMAGE_ONLY.iter().any(|name| key == *name) {
                return Some((key, None));
            }
            let entries: Vec<&[u8]> = value.as_bytes().split(|byte| *byte == b':').collect();
            if !entries.iter().any(|entry| inside(entry)) {
                return None;
            }
            let kept: Vec<&[u8]> = entries
                .into_iter()
                .filter(|entry| !entry.is_empty() && !inside(entry))
                .collect();
            Some(if kept.is_empty() {
                (key, None)
            } else {
                (key, Some(OsString::from_vec(kept.join(&b':'))))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(vars: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        let vars = vars.iter().map(|(key, value)| (key.into(), value.into()));
        cleaned(vars, OsStr::new("/tmp/.mount_RatspeAbC"))
            .into_iter()
            .map(|(key, value)| {
                (
                    key.into_string().unwrap(),
                    value.map(|value| value.into_string().unwrap()),
                )
            })
            .collect()
    }

    #[test]
    fn mount_paths_and_appimage_variables_go() {
        let changed = run(&[
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_RatspeAbC/usr/lib/:/tmp/.mount_RatspeAbC/usr/lib64/:",
            ),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_RatspeAbC/usr/share/:/usr/share:/usr/local/share/:/usr/share/",
            ),
            ("GTK_PATH", "/tmp/.mount_RatspeAbC//usr/lib/gtk-3.0"),
            (
                "PATH",
                "/tmp/.mount_RatspeAbC/usr/bin/:/home/u/bin:/usr/bin",
            ),
            ("GTK_THEME", "Adwaita:dark"),
            ("APPIMAGE", "/home/u/Ratspeak.AppImage"),
            ("HOME", "/home/u"),
            ("OTHER", "/tmp/.mount_RatspeAbCdef/usr/lib"),
        ]);
        assert_eq!(
            changed,
            [
                ("LD_LIBRARY_PATH".into(), None),
                (
                    "XDG_DATA_DIRS".into(),
                    Some("/usr/share:/usr/local/share/:/usr/share/".into())
                ),
                ("GTK_PATH".into(), None),
                ("PATH".into(), Some("/home/u/bin:/usr/bin".into())),
                ("GTK_THEME".into(), None),
                ("APPIMAGE".into(), None),
            ]
        );
    }
}
