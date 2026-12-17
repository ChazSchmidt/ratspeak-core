use ratspeak_api::{ApiRange, ApiVersion};
use serde::{Deserialize, Serialize};

use crate::{ErrorBody, Update, codes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

/// Bump `major` for breaking changes; `minor` only for additions. 1.1 adds
/// stream frames.
pub const PROTOCOL: ProtocolVersion = ProtocolVersion { major: 1, minor: 1 };

impl ProtocolVersion {
    /// Whether a connection at this version may carry stream frames.
    pub fn has_streams(self) -> bool {
        (self.major, self.minor) >= (1, 1)
    }
}

/// Majors must match; the lower minor is what both sides speak.
pub fn negotiate(
    host: ProtocolVersion,
    client: ProtocolVersion,
) -> Result<ProtocolVersion, ErrorBody> {
    if host.major != client.major {
        let older = if host.major > client.major {
            Update::App
        } else {
            Update::Network
        };
        return Err(ErrorBody::new(
            codes::VERSION_MISMATCH,
            format!(
                "host speaks protocol {}.x, client {}.x",
                host.major, client.major
            ),
        )
        .with_update(older));
    }
    Ok(ProtocolVersion {
        major: host.major,
        minor: host.minor.min(client.minor),
    })
}

/// Whether a host speaking `host` API suits an app that works with `app`; if
/// not, the error names the app to update. Either side may predate API
/// versions, and that side is the one to update.
pub fn check_api(
    host: Option<ApiVersion>,
    host_version: &str,
    app: Option<ApiRange>,
) -> Result<(), ErrorBody> {
    let (update, message) = match (host, app) {
        (Some(host), Some(app)) if app.served_by(host) => return Ok(()),
        (Some(host), Some(app)) => (
            if host < app.min {
                Update::Network
            } else {
                Update::App
            },
            format!("Ratspeak Core {host_version} speaks API {host}; this app needs {app}"),
        ),
        (Some(host), None) => (
            Update::App,
            format!(
                "Ratspeak Core {host_version} speaks API {host}; this app predates API versions"
            ),
        ),
        (None, Some(app)) => (
            Update::Network,
            format!("Ratspeak Core {host_version} predates API versions; this app needs {app}"),
        ),
        (None, None) => return Ok(()),
    };
    Err(ErrorBody::new(codes::VERSION_MISMATCH, message).with_update(update))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u16, minor: u16) -> ProtocolVersion {
        ProtocolVersion { major, minor }
    }

    #[test]
    fn same_major_settles_on_the_lower_minor() {
        assert_eq!(negotiate(v(1, 3), v(1, 1)).unwrap(), v(1, 1));
        assert_eq!(negotiate(v(1, 0), v(1, 2)).unwrap(), v(1, 0));
    }

    #[test]
    fn streams_need_both_sides_at_one_point_one() {
        assert!(negotiate(PROTOCOL, v(1, 1)).unwrap().has_streams());
        assert!(!negotiate(PROTOCOL, v(1, 0)).unwrap().has_streams());
        assert!(!negotiate(v(1, 0), PROTOCOL).unwrap().has_streams());
    }

    #[test]
    fn different_major_is_a_version_mismatch() {
        let error = negotiate(v(2, 0), v(1, 9)).unwrap_err();
        assert_eq!(error.code, codes::VERSION_MISMATCH);
        assert_eq!(error.update, Some(Update::App));
        assert_eq!(
            negotiate(v(1, 0), v(2, 0)).unwrap_err().update,
            Some(Update::Network)
        );
    }

    fn api(minor: u16) -> ApiVersion {
        ApiVersion { major: 0, minor }
    }

    fn range(min: u16, max: u16) -> Option<ApiRange> {
        Some(ApiRange {
            min: api(min),
            max: api(max),
        })
    }

    #[test]
    fn an_api_outside_the_apps_range_names_the_older_side() {
        assert!(check_api(Some(api(2)), "1.0.0", range(1, 3)).is_ok());
        assert!(check_api(Some(api(1)), "1.0.0", range(1, 1)).is_ok());
        let older_host = check_api(Some(api(1)), "1.0.0", range(2, 2)).unwrap_err();
        assert_eq!(older_host.code, codes::VERSION_MISMATCH);
        assert_eq!(older_host.update, Some(Update::Network));
        assert_eq!(
            older_host.message,
            "Ratspeak Core 1.0.0 speaks API 0.1; this app needs 0.2"
        );
        let newer_host = check_api(Some(api(3)), "1.0.0", range(1, 2)).unwrap_err();
        assert_eq!(newer_host.update, Some(Update::App));
        assert!(newer_host.message.ends_with("this app needs 0.1 to 0.2"));
    }

    fn v1(minor: u16) -> ApiVersion {
        ApiVersion { major: 1, minor }
    }

    #[test]
    fn a_1x_host_serves_apps_of_its_minor_and_the_one_before() {
        let app = |minor| {
            Some(ApiRange {
                min: v1(minor),
                max: v1(minor),
            })
        };
        assert!(check_api(Some(v1(0)), "1.0.0", app(0)).is_ok());
        assert!(check_api(Some(v1(1)), "1.1.0", app(0)).is_ok(), "N-1");
        let two_behind = check_api(Some(v1(2)), "1.2.0", app(0)).unwrap_err();
        assert_eq!(two_behind.update, Some(Update::App));
        let newer_app = check_api(Some(v1(0)), "1.0.0", app(1)).unwrap_err();
        assert_eq!(newer_app.update, Some(Update::Network));
        let next_major = check_api(Some(ApiVersion { major: 2, minor: 0 }), "2.0.0", app(0));
        assert!(next_major.is_err(), "a major is a break");
        assert!(
            check_api(Some(api(9)), "0.9.0", range(8, 8)).is_err(),
            "0.x promised nothing"
        );
        assert_eq!(crate::API_VERSION, v1(1));
    }

    #[test]
    fn the_side_that_predates_api_versions_is_the_one_to_update() {
        assert_eq!(
            check_api(Some(api(1)), "1.0.0", None).unwrap_err().update,
            Some(Update::App)
        );
        assert_eq!(
            check_api(None, "1.0.0", range(1, 1)).unwrap_err().update,
            Some(Update::Network)
        );
    }
}
