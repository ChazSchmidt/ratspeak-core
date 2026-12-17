//! Save-dialog names for files a WebView downloads.

/// The WebView's suggested destination keeps a link's `download` name, which a
/// `blob:` URL cannot carry. Stored files drop their "1693824532000_" prefix.
pub fn dialog_name(url: &tauri::Url, destination: &std::path::Path) -> String {
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            url.path_segments()
                .and_then(|mut segments| segments.next_back())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or("download");
    name.split_once('_')
        .filter(|(stamp, rest)| {
            !stamp.is_empty() && !rest.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit())
        })
        .map_or(name, |(_, rest)| rest)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::dialog_name;

    fn name(url: &str, destination: &str) -> String {
        dialog_name(
            &tauri::Url::parse(url).unwrap(),
            std::path::Path::new(destination),
        )
    }

    #[test]
    fn blob_downloads_keep_the_links_file_name() {
        assert_eq!(
            name(
                "blob:tauri://localhost/5f0c2a",
                "/Users/me/Downloads/0123456789abcdef-reticulum-identity.identity"
            ),
            "0123456789abcdef-reticulum-identity.identity"
        );
        assert_eq!(
            name(
                "blob:http://tauri.localhost/5f0c2a",
                "/home/me/Downloads/0123456789abcdef-ratspeak-identity.rsi"
            ),
            "0123456789abcdef-ratspeak-identity.rsi"
        );
    }

    #[test]
    fn only_a_numeric_stored_file_prefix_is_dropped() {
        assert_eq!(
            name(
                "asset://localhost/files/1693824532000_doc.pdf",
                "/d/1693824532000_doc.pdf"
            ),
            "doc.pdf"
        );
        assert_eq!(
            name("blob:tauri://localhost/1", "/d/my_notes.txt"),
            "my_notes.txt"
        );
        assert_eq!(name("blob:tauri://localhost/1", "/d/2026_"), "2026_");
    }

    #[test]
    fn without_a_suggestion_the_url_then_download_names_the_file() {
        assert_eq!(name("asset://localhost/files/report.pdf", ""), "report.pdf");
        assert_eq!(name("blob:tauri://localhost/1", ""), "download");
    }
}
