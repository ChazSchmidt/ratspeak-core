//! iOS: a file the page saves (identity backups and keys, a private network,
//! diagnostic logs, QR images) leaves through the system's exporter, since
//! WKWebView cancels a page's downloads. The copy waits in a private folder
//! only while the exporter is open.

/// A name the exporter may save under: no folders, no characters Files
/// refuses, not hidden.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn file_name_for(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut name = cleaned.trim().trim_start_matches('.').trim().to_owned();
    while name.len() > 200 {
        name.pop();
    }
    if name.is_empty() {
        "Ratspeak Core export".to_owned()
    } else {
        name
    }
}

#[cfg(target_os = "ios")]
pub mod ios {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::sync::atomic::{AtomicBool, Ordering};

    use base64::Engine;
    use ratspeak_shell::ShellError;

    static OPEN: AtomicBool = AtomicBool::new(false);

    /// `saved` or `cancelled`, as the person answered the exporter.
    #[tauri::command]
    pub async fn save_file(
        file_name: String,
        data_base64: String,
    ) -> Result<&'static str, ShellError> {
        let name = super::file_name_for(&file_name);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data_base64.trim())
            .map_err(|_| ShellError::bad_request("Invalid file data"))?;
        if OPEN.swap(true, Ordering::AcqRel) {
            return Err(ShellError::new("busy", "A save is already open"));
        }
        let saved = tauri::async_runtime::spawn_blocking(move || export(&name, &bytes)).await;
        OPEN.store(false, Ordering::Release);
        saved.map_err(|_| ShellError::internal("The exporter task failed"))?
    }

    fn export(name: &str, bytes: &[u8]) -> Result<&'static str, ShellError> {
        let folder = std::env::temp_dir().join("exports");
        // Whatever an interrupted export left goes first.
        let _ = std::fs::remove_dir_all(&folder);
        let path = folder.join(name);
        let written = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .and_then(|()| {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)?;
                file.write_all(bytes)?;
                file.sync_all()
            });
        let outcome = match written {
            Ok(()) => ratspeak_shell::ios_host::export_file(&path)
                .map(|saved| if saved { "saved" } else { "cancelled" })
                .ok_or_else(|| ShellError::internal("Couldn’t open Save to Files")),
            Err(_) => Err(ShellError::internal("Couldn’t prepare the file")),
        };
        let _ = std::fs::remove_dir_all(&folder);
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::file_name_for;

    #[test]
    fn an_exported_name_has_no_folders_and_is_never_hidden() {
        assert_eq!(
            file_name_for("abcd-ratspeak-identity.rsi"),
            "abcd-ratspeak-identity.rsi"
        );
        assert_eq!(file_name_for("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(
            file_name_for("a/b\\c:d*e?f\"g<h>i|j\nk"),
            "a_b_c_d_e_f_g_h_i_j_k"
        );
        assert_eq!(file_name_for(".hidden.rsi"), "hidden.rsi");
        assert_eq!(file_name_for("  ..  "), "Ratspeak Core export");
        assert_eq!(file_name_for(""), "Ratspeak Core export");
        let long = file_name_for(&"é".repeat(300));
        assert!(long.len() <= 200 && long.chars().all(|c| c == 'é'));
    }
}
