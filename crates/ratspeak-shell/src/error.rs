use ratspeak_ipc_client::{ErrorBody, Update};
use serde::Serialize;

/// The `{code, message, update?}` shape every WebView call rejects with, so
/// `.code` checks in the UI read the same for local and forwarded commands.
#[derive(Debug, Clone, Serialize)]
pub struct ShellError {
    pub code: String,
    pub message: String,
    /// Which app an update fixes, when one would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<Update>,
    /// PIN tries left before the identity is erased, once few are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tries_left: Option<u8>,
}

impl ShellError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            update: None,
            tries_left: None,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new("bad_request", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal_error", message)
    }
}

impl From<ErrorBody> for ShellError {
    fn from(error: ErrorBody) -> Self {
        Self {
            code: error.code,
            message: error.message,
            update: error.update,
            tries_left: error.tries_left,
        }
    }
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ShellError {}

#[cfg(test)]
mod tests {
    use ratspeak_ipc_client::codes;

    use super::*;

    #[test]
    fn the_webview_learns_which_app_an_update_fixes() {
        let plain = serde_json::to_value(ShellError::new(codes::NOT_FOUND, "gone")).unwrap();
        assert_eq!(
            plain,
            serde_json::json!({"code": "not_found", "message": "gone"})
        );
        let behind: ShellError = ErrorBody::new(codes::UNKNOWN_COMMAND, "unknown command")
            .with_update(Update::Network)
            .into();
        assert_eq!(serde_json::to_value(behind).unwrap()["update"], "network");
        let warned: ShellError = ErrorBody::new(codes::UNAUTHORIZED, "Incorrect PIN.")
            .with_tries_left(Some(2))
            .into();
        assert_eq!(serde_json::to_value(warned).unwrap()["tries_left"], 2);
    }
}
