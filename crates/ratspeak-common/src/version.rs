//! Display versions. Each product embeds its own from its release tag or
//! `VERSION` file at build time; this crate's is Ratspeak Core's, which the
//! host and the network app report.

/// Ratspeak Core's display version.
pub fn display_version() -> &'static str {
    from_build(
        option_env!("RATSPEAK_DISPLAY_VERSION"),
        env!("CARGO_PKG_VERSION"),
    )
}

/// The display version a product's build embedded, else its crate version.
pub fn from_build(embedded: Option<&'static str>, crate_version: &'static str) -> &'static str {
    embedded
        .map(|value| value.strip_prefix('v').unwrap_or(value))
        .filter(|value| value.as_bytes().first().is_some_and(u8::is_ascii_digit))
        .unwrap_or(crate_version)
}

#[cfg(test)]
mod tests {
    use super::from_build;

    #[test]
    fn the_display_version_names_a_version() {
        let version = super::display_version();
        assert!(version.as_bytes()[0].is_ascii_digit(), "{version}");
        assert!(!version.starts_with('v'));
    }

    #[test]
    fn an_embedded_tag_wins_unless_it_names_no_version() {
        assert_eq!(from_build(Some("v1.2.3b"), "1.0.0"), "1.2.3b");
        assert_eq!(from_build(Some("1.2.3"), "1.0.0"), "1.2.3");
        assert_eq!(from_build(Some("main"), "1.0.0"), "1.0.0");
        assert_eq!(from_build(None, "1.0.0"), "1.0.0");
    }
}
