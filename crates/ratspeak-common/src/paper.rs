//! LXMF paper links (`lxm://`). One rule for the host, which decodes them, and
//! the apps, which hold links handed to them by the platform.

/// Raw input bound; a full QR is 2,953 characters.
pub const PAPER_URI_INPUT_LIMIT: usize = 16 * 1024;
const URI_PREFIX: &str = "lxm://";

/// Canonical `lxm://` form: case-insensitive scheme, surrounding whitespace,
/// `/`, line breaks and padding removed, as upstream ingestion tolerates.
pub fn normalize_paper_uri(input: &str) -> Option<String> {
    if input.len() > PAPER_URI_INPUT_LIMIT {
        return None;
    }
    let trimmed = input.trim();
    let scheme = trimmed.get(..URI_PREFIX.len())?;
    if !scheme.eq_ignore_ascii_case(URI_PREFIX) {
        return None;
    }
    let data: String = trimmed[URI_PREFIX.len()..]
        .chars()
        .filter(|c| *c != '/' && !c.is_ascii_whitespace())
        .collect();
    let data = data.trim_end_matches('=');
    (!data.is_empty()).then(|| format!("{URI_PREFIX}{data}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_take_one_canonical_form() {
        assert_eq!(
            normalize_paper_uri("  LXM://Ab/C_d\n-9==  ").as_deref(),
            Some("lxm://AbC_d-9")
        );
        assert_eq!(normalize_paper_uri("lxm://"), None);
        assert_eq!(normalize_paper_uri("lxm://=="), None);
        assert_eq!(normalize_paper_uri("https://example.org"), None);
        assert_eq!(
            normalize_paper_uri(&format!("lxm://{}", "a".repeat(PAPER_URI_INPUT_LIMIT))),
            None
        );
    }
}
