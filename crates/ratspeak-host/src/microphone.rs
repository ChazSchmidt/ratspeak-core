//! Microphone access for what the host records: calls and voice messages.
//! macOS asks once per app and attributes the capture to the process that
//! records, the host's helper, so the apps ask through the host.

use ratspeak_api::voice::MicrophoneAccess;

#[cfg(target_os = "macos")]
const ASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Whether the host may record, asking the user if nobody has decided.
pub async fn request_access() -> Result<MicrophoneAccess, String> {
    #[cfg(target_os = "macos")]
    {
        let (reply, answer) = tokio::sync::oneshot::channel();
        crate::main_thread::on_main_queue(move || macos::ask(reply));
        match tokio::time::timeout(ASK_TIMEOUT, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("Microphone access was not answered".into()),
            Err(_) => Err("Timed out waiting for microphone access".into()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(answered(true))
    }
}

/// A decision the system already had.
fn answered(granted: bool) -> MicrophoneAccess {
    MicrophoneAccess {
        granted,
        asked: false,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use tokio::sync::oneshot::Sender;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    use ratspeak_api::voice::MicrophoneAccess;
    use ratspeak_runtime::microphone::{MicrophoneAuthorization, authorization};

    pub(super) fn ask(reply: Sender<Result<MicrophoneAccess, String>>) {
        // The same reading the host's capture checks before it opens an input.
        match authorization() {
            MicrophoneAuthorization::Allowed => {
                let _ = reply.send(Ok(super::answered(true)));
                return;
            }
            MicrophoneAuthorization::Refused => {
                let _ = reply.send(Ok(super::answered(false)));
                return;
            }
            MicrophoneAuthorization::Undecided => {}
        }
        let (Some(device), Some(string)) = (
            AnyClass::get(c"AVCaptureDevice"),
            AnyClass::get(c"NSString"),
        ) else {
            let _ = reply.send(Err("AVFoundation is unavailable".into()));
            return;
        };
        // SAFETY: AVCaptureDevice's class methods with AVMediaTypeAudio, whose
        // value is "soun"; the completion block outlives the request.
        unsafe {
            let audio: *mut AnyObject = msg_send![string, stringWithUTF8String: c"soun".as_ptr()];
            if audio.is_null() {
                let _ = reply.send(Err("Could not name the audio media type".into()));
                return;
            }
            let reply = std::sync::Mutex::new(Some(reply));
            let completion = RcBlock::new(move |granted: Bool| {
                if let Some(reply) = reply.lock().ok().and_then(|mut reply| reply.take()) {
                    let _ = reply.send(Ok(MicrophoneAccess {
                        granted: granted.as_bool(),
                        asked: true,
                    }));
                }
            });
            let _: () = msg_send![
                device,
                requestAccessForMediaType: audio,
                completionHandler: &*completion
            ];
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_answer_the_system_already_had_was_not_asked_for() {
        let answer = super::answered(true);
        assert!(answer.granted && !answer.asked);
        let older_host: ratspeak_api::voice::MicrophoneAccess =
            serde_json::from_value(serde_json::json!({ "granted": true })).unwrap();
        assert!(!older_host.asked, "a reply without it reads as not asked");
    }
}
