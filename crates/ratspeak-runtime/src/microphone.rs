//! Whether this process may record. macOS keeps the decision per app, and
//! CoreAudio can block for good opening an input it has no answer for, so the
//! host reads it first and opens no input until it is allowed.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicrophoneAuthorization {
    /// Nobody has decided; only asking (`AVCaptureDevice`) can show the prompt.
    Undecided,
    Allowed,
    /// Denied, restricted, or a status this build does not know.
    Refused,
}

impl MicrophoneAuthorization {
    /// From `AVAuthorizationStatus`.
    pub fn from_status(status: isize) -> Self {
        const NOT_DETERMINED: isize = 0;
        const AUTHORIZED: isize = 3;
        match status {
            NOT_DETERMINED => Self::Undecided,
            AUTHORIZED => Self::Allowed,
            _ => Self::Refused,
        }
    }
}

/// The system's decision, without asking. Other desktops have none to read.
pub fn authorization() -> MicrophoneAuthorization {
    #[cfg(target_os = "macos")]
    {
        macos::status().map_or(
            MicrophoneAuthorization::Undecided,
            MicrophoneAuthorization::from_status,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        MicrophoneAuthorization::Allowed
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: &'static AnyObject;
    }

    pub(super) fn status() -> Option<isize> {
        let device = AnyClass::get(c"AVCaptureDevice")?;
        // SAFETY: a class method that reads TCC on any thread, with the media
        // type constant AVFoundation exports.
        Some(unsafe { msg_send![device, authorizationStatusForMediaType: AVMediaTypeAudio] })
    }
}

#[cfg(test)]
mod tests {
    use super::MicrophoneAuthorization::{self, Allowed, Refused, Undecided};

    #[test]
    fn only_an_authorized_microphone_records_and_an_undecided_one_asks() {
        let read = MicrophoneAuthorization::from_status;
        assert_eq!(read(0), Undecided);
        assert_eq!(read(1), Refused);
        assert_eq!(read(2), Refused);
        assert_eq!(read(3), Allowed);
        assert_eq!(read(7), Refused);
    }

    #[test]
    fn reading_the_decision_never_asks() {
        // Returns without a prompt in a process with no main run loop.
        let _ = super::authorization();
    }
}
