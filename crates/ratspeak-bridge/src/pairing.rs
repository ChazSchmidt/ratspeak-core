//! Pairing a phone with a computer.
//!
//! The computer opens a [`PairingWindow`] and shows a [`PairingCode`] as a QR code. The phone
//! scans it, opens a Link to the destination it names, and polls `/pair` with the secret and
//! its name. Both screens show the same [`comparison_code`]; the owner approves on the
//! computer, and the next poll returns `approved`.
//!
//! # QR text
//!
//! `rsbridge1:` followed by RFC 4648 base32, lowercase and unpadded, of the 16-byte destination
//! hash and the 10-byte secret: 52 characters in all, for example
//! `rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li`. Parsing ignores case, so the
//! text may be uppercased to fit a QR code's alphanumeric mode. A future layout takes a new
//! scheme (`rsbridge2:`); this version refuses it.

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::PhoneId;
use crate::limits::{MAX_PAIRING_WINDOW_SECS, MAX_WINDOW_PHONES, PAIRING_WINDOW_SECS, SECRET_LEN};
use crate::wire::{ErrorCode, PairReply, PairRequest, PairState};

/// The QR text's scheme, version included.
pub const QR_SCHEME: &str = "rsbridge1:";
const COMPARISON_LABEL: &[u8] = b"ratspeak.bridge.pair.v1";

/// What a pairing QR code holds.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode {
    /// The computer's `ratspeak.bridge` destination hash.
    pub dest_hash: [u8; 16],
    pub secret: [u8; SECRET_LEN],
}

impl core::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PairingCode")
            .field("dest_hash", &crate::hex(&self.dest_hash))
            .finish_non_exhaustive()
    }
}

/// Why QR text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingCodeError {
    /// Not a Ratspeak Core pairing code at all.
    NotPairing,
    /// A pairing code from a newer version.
    Version,
    /// The right scheme, but damaged.
    Malformed,
}

impl core::fmt::Display for PairingCodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::NotPairing => "not a Ratspeak Core pairing code",
            Self::Version => "a pairing code from a newer Ratspeak Core",
            Self::Malformed => "a damaged pairing code",
        })
    }
}

impl std::error::Error for PairingCodeError {}

impl PairingCode {
    /// A code with a fresh random secret.
    pub fn generate(dest_hash: [u8; 16]) -> Self {
        Self {
            dest_hash,
            secret: crate::random(),
        }
    }

    pub fn to_text(&self) -> String {
        let mut payload = [0u8; 16 + SECRET_LEN];
        payload[..16].copy_from_slice(&self.dest_hash);
        payload[16..].copy_from_slice(&self.secret);
        format!("{QR_SCHEME}{}", crate::base32::encode(&payload))
    }

    pub fn parse(text: &str) -> Result<Self, PairingCodeError> {
        let text = text.trim();
        let Some((scheme, payload)) = text.split_once(':') else {
            return Err(PairingCodeError::NotPairing);
        };
        let scheme = scheme.to_ascii_lowercase();
        match scheme.strip_prefix("rsbridge") {
            Some("1") => {}
            Some(version) if !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()) => {
                return Err(PairingCodeError::Version);
            }
            _ => return Err(PairingCodeError::NotPairing),
        }
        let payload = crate::base32::decode::<{ 16 + SECRET_LEN }>(payload)
            .ok_or(PairingCodeError::Malformed)?;
        let mut code = Self {
            dest_hash: [0; 16],
            secret: [0; SECRET_LEN],
        };
        code.dest_hash.copy_from_slice(&payload[..16]);
        code.secret.copy_from_slice(&payload[16..]);
        Ok(code)
    }
}

/// The six digits both screens show: the first four bytes, big-endian, of
/// SHA-256(`"ratspeak.bridge.pair.v1"` ‖ device public key ‖ phone public key ‖ secret),
/// modulo 1,000,000. Public keys are the 64-byte Reticulum identity keys.
pub fn comparison_code(
    device_public_key: &[u8; 64],
    phone_public_key: &[u8; 64],
    secret: &[u8; SECRET_LEN],
) -> u32 {
    let digest = Sha256::new()
        .chain_update(COMPARISON_LABEL)
        .chain_update(device_public_key)
        .chain_update(phone_public_key)
        .chain_update(secret)
        .finalize();
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000
}

/// `482913` as `"482 913"`.
pub fn format_comparison_code(code: u32) -> String {
    let code = code % 1_000_000;
    format!("{:03} {:03}", code / 1000, code % 1000)
}

/// Compares two secrets in constant time.
pub fn secrets_match(a: &[u8; SECRET_LEN], b: &[u8; SECRET_LEN]) -> bool {
    a.ct_eq(b).into()
}

/// Something the computer's owner (or the host's lists) should hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairEvent {
    /// A phone presented the secret and waits for approval.
    Requested { phone: PhoneId, name: String },
    /// A window that approves automatically took a phone; store it as paired.
    Approved { phone: PhoneId, name: String },
}

#[derive(Debug, Clone)]
struct Entry {
    phone: PhoneId,
    name: String,
    state: PairState,
}

/// One open pairing window on the computer.
///
/// A window accepts phones that present its secret until `until`. Each waits for
/// [`answer`](Self::answer), one at a time, unless the window approves automatically, as an
/// unattended host's does. A phone keeps learning its answer by polling, also after the
/// window runs out. Times are the host's wall clock in seconds.
#[derive(Clone)]
pub struct PairingWindow {
    secret: [u8; SECRET_LEN],
    device_name: String,
    expires_at: u64,
    approve_automatically: bool,
    entries: Vec<Entry>,
}

impl core::fmt::Debug for PairingWindow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PairingWindow")
            .field("expires_at", &self.expires_at)
            .field("approve_automatically", &self.approve_automatically)
            .field("entries", &self.entries)
            .finish_non_exhaustive()
    }
}

impl PairingWindow {
    /// A window for `code`'s secret that accepts phones until `until`, at most
    /// [`MAX_PAIRING_WINDOW_SECS`] from `now`.
    pub fn new(
        code: &PairingCode,
        device_name: impl Into<String>,
        now: u64,
        until: u64,
        approve_automatically: bool,
    ) -> Self {
        Self {
            secret: code.secret,
            device_name: device_name.into(),
            expires_at: until.min(now.saturating_add(MAX_PAIRING_WINDOW_SECS)),
            approve_automatically,
            entries: Vec::new(),
        }
    }

    /// The owner's window: [`PAIRING_WINDOW_SECS`] from `now`, each phone approved by hand.
    pub fn open(code: &PairingCode, device_name: impl Into<String>, now: u64) -> Self {
        Self::new(
            code,
            device_name,
            now,
            now.saturating_add(PAIRING_WINDOW_SECS),
            false,
        )
    }

    pub fn secret(&self) -> &[u8; SECRET_LEN] {
        &self.secret
    }

    /// When the window stops accepting phones.
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }

    pub fn approves_automatically(&self) -> bool {
        self.approve_automatically
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    /// The phone waiting for approval, with its name.
    pub fn pending(&self, now: u64) -> Option<(PhoneId, &str)> {
        if self.is_expired(now) {
            return None;
        }
        self.entries
            .iter()
            .find(|e| e.state == PairState::Pending)
            .map(|e| (e.phone, e.name.as_str()))
    }

    /// Handles one `/pair` request from `phone`.
    pub fn submit(
        &mut self,
        phone: PhoneId,
        request: &PairRequest,
        now: u64,
    ) -> (PairReply, Option<PairEvent>) {
        if !secrets_match(&request.secret, &self.secret) {
            return (PairReply::Error(ErrorCode::Bad), None);
        }
        let expired = self.is_expired(now);
        if let Some(entry) = self.entries.iter_mut().find(|e| e.phone == phone) {
            if expired && entry.state == PairState::Pending {
                entry.state = PairState::Expired;
            }
            let state = entry.state;
            return (self.reply(state), None);
        }
        if expired {
            return (self.reply(PairState::Expired), None);
        }
        if !self.approve_automatically && self.pending(now).is_some() {
            return (PairReply::Error(ErrorCode::Busy), None);
        }
        if self.entries.len() >= MAX_WINDOW_PHONES {
            match self
                .entries
                .iter()
                .position(|e| e.state != PairState::Pending)
            {
                Some(at) => {
                    self.entries.remove(at);
                }
                None => return (PairReply::Error(ErrorCode::Full), None),
            }
        }
        let name = request.name.clone();
        let (state, event) = if self.approve_automatically {
            (
                PairState::Approved,
                PairEvent::Approved {
                    phone,
                    name: name.clone(),
                },
            )
        } else {
            (
                PairState::Pending,
                PairEvent::Requested {
                    phone,
                    name: name.clone(),
                },
            )
        };
        self.entries.push(Entry { phone, name, state });
        (self.reply(state), Some(event))
    }

    /// The owner approves or refuses the waiting phone; `false` if `phone` is not waiting or
    /// the window has run out.
    pub fn answer(&mut self, phone: &PhoneId, approve: bool, now: u64) -> bool {
        if self.is_expired(now) {
            return false;
        }
        match self
            .entries
            .iter_mut()
            .find(|e| e.phone == *phone && e.state == PairState::Pending)
        {
            Some(entry) => {
                entry.state = if approve {
                    PairState::Approved
                } else {
                    PairState::Refused
                };
                true
            }
            None => false,
        }
    }

    /// Forgets `phone`, as removing it on the computer does, so it may pair again.
    pub fn forget(&mut self, phone: &PhoneId) {
        self.entries.retain(|e| e.phone != *phone);
    }

    fn reply(&self, state: PairState) -> PairReply {
        PairReply::State {
            state,
            name: self.device_name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

    fn code() -> PairingCode {
        PairingCode {
            dest_hash: HASH,
            secret: [0xaa; SECRET_LEN],
        }
    }

    fn request(secret: [u8; SECRET_LEN]) -> PairRequest {
        PairRequest {
            secret,
            name: "Phone".into(),
        }
    }

    #[test]
    fn qr_text_round_trips_in_either_case() {
        let code = code();
        let text = code.to_text();
        assert!(text.starts_with("rsbridge1:"));
        assert_eq!(text.len(), 52);
        assert_eq!(text, text.to_ascii_lowercase());
        assert_eq!(PairingCode::parse(&text), Ok(code.clone()));
        assert_eq!(
            PairingCode::parse(&text.to_ascii_uppercase()),
            Ok(code.clone())
        );
        assert_eq!(PairingCode::parse(&format!("  {text}\n")), Ok(code));
        let generated = PairingCode::generate(HASH);
        assert_eq!(
            PairingCode::parse(&generated.to_text()),
            Ok(generated.clone())
        );
        assert_ne!(generated.secret, PairingCode::generate(HASH).secret);
    }

    #[test]
    fn qr_doc_example_parses() {
        let parsed =
            PairingCode::parse("rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li").unwrap();
        assert_eq!(parsed.dest_hash, HASH);
        assert_eq!(parsed.secret, [0x5a; SECRET_LEN]);
        assert_eq!(
            parsed.to_text(),
            "rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li"
        );
    }

    #[test]
    fn qr_text_refusals() {
        let text = code().to_text();
        assert_eq!(
            PairingCode::parse("https://ratspeak.org"),
            Err(PairingCodeError::NotPairing)
        );
        assert_eq!(
            PairingCode::parse("hello"),
            Err(PairingCodeError::NotPairing)
        );
        assert_eq!(
            PairingCode::parse("rsbridgex:abc"),
            Err(PairingCodeError::NotPairing)
        );
        assert_eq!(
            PairingCode::parse(&text.replace("rsbridge1:", "rsbridge2:")),
            Err(PairingCodeError::Version)
        );
        assert_eq!(
            PairingCode::parse(&text[..text.len() - 1]),
            Err(PairingCodeError::Malformed)
        );
        assert_eq!(
            PairingCode::parse(&format!("{text}a")),
            Err(PairingCodeError::Malformed)
        );
        assert_eq!(
            PairingCode::parse("rsbridge1:"),
            Err(PairingCodeError::Malformed)
        );
        assert_eq!(
            PairingCode::parse("rsbridge1:é"),
            Err(PairingCodeError::Malformed)
        );
        assert!(
            !format!("{:?}", code()).contains("aa, aa"),
            "Debug hides the secret"
        );
    }

    #[test]
    fn comparison_code_vector_and_format() {
        let device = [1u8; 64];
        let phone = [2u8; 64];
        let secret = [3u8; SECRET_LEN];
        let mut hasher = Sha256::new();
        hasher.update(b"ratspeak.bridge.pair.v1");
        hasher.update(device);
        hasher.update(phone);
        hasher.update(secret);
        let digest = hasher.finalize();
        let expected = u32::from_be_bytes(digest[..4].try_into().unwrap()) % 1_000_000;
        assert_eq!(comparison_code(&device, &phone, &secret), expected);
        assert_ne!(
            comparison_code(&phone, &device, &secret),
            expected,
            "order matters"
        );
        assert_ne!(comparison_code(&device, &phone, &[4; SECRET_LEN]), expected);
        assert!(comparison_code(&device, &phone, &secret) < 1_000_000);
        assert_eq!(format_comparison_code(482_913), "482 913");
        assert_eq!(format_comparison_code(7), "000 007");
        assert_eq!(format_comparison_code(999_999), "999 999");
    }

    #[test]
    fn secrets_compare() {
        assert!(secrets_match(&[1; 10], &[1; 10]));
        let mut other = [1; 10];
        other[9] = 2;
        assert!(!secrets_match(&[1; 10], &other));
    }

    #[test]
    fn owner_window_is_polled_to_approval() {
        let phone = PhoneId([9; 16]);
        let mut window = PairingWindow::open(&code(), "Studio Mac", 1000);
        let (reply, event) = window.submit(phone, &request([0xaa; 10]), 1001);
        assert_eq!(
            reply,
            PairReply::State {
                state: PairState::Pending,
                name: "Studio Mac".into()
            }
        );
        assert_eq!(
            event,
            Some(PairEvent::Requested {
                phone,
                name: "Phone".into()
            })
        );
        assert_eq!(window.pending(1002), Some((phone, "Phone")));

        let (reply, event) = window.submit(phone, &request([0xaa; 10]), 1010);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Pending,
                ..
            }
        ));
        assert_eq!(event, None, "a repeat is not a new request");

        let other = PhoneId([8; 16]);
        assert_eq!(
            window.submit(other, &request([0xaa; 10]), 1011).0,
            PairReply::Error(ErrorCode::Busy)
        );
        assert!(!window.answer(&other, true, 1012));

        assert!(window.answer(&phone, true, 1020));
        assert!(!window.answer(&phone, false, 1021), "answered once");
        assert_eq!(window.pending(1021), None);
        let (reply, _) = window.submit(phone, &request([0xaa; 10]), 1030);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Approved,
                ..
            }
        ));
        // The phone still learns it was approved after the window runs out.
        let (reply, _) = window.submit(phone, &request([0xaa; 10]), 1000 + PAIRING_WINDOW_SECS + 5);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Approved,
                ..
            }
        ));
    }

    #[test]
    fn owner_window_refuses_bad_secrets_refusal_and_expiry() {
        let phone = PhoneId([9; 16]);
        let mut window = PairingWindow::open(&code(), "Mac", 0);
        assert_eq!(
            window.submit(phone, &request([0xab; 10]), 1).0,
            PairReply::Error(ErrorCode::Bad)
        );
        assert_eq!(window.pending(1), None, "a wrong secret creates nothing");

        window.submit(phone, &request([0xaa; 10]), 2);
        assert!(window.answer(&phone, false, 3));
        let (reply, _) = window.submit(phone, &request([0xaa; 10]), 4);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Refused,
                ..
            }
        ));

        let mut late = PairingWindow::open(&code(), "Mac", 0);
        late.submit(phone, &request([0xaa; 10]), 1);
        assert!(!late.is_expired(PAIRING_WINDOW_SECS - 1));
        assert!(late.is_expired(PAIRING_WINDOW_SECS));
        assert_eq!(late.pending(PAIRING_WINDOW_SECS), None);
        assert!(!late.answer(&phone, true, PAIRING_WINDOW_SECS));
        let (reply, _) = late.submit(phone, &request([0xaa; 10]), PAIRING_WINDOW_SECS + 1);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Expired,
                ..
            }
        ));
        let (reply, event) =
            late.submit(PhoneId([1; 16]), &request([0xaa; 10]), PAIRING_WINDOW_SECS);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Expired,
                ..
            }
        ));
        assert_eq!(event, None);
    }

    #[test]
    fn unattended_window_approves_every_phone_until_it_closes() {
        let until = 1000 + 30 * 86_400;
        let mut window = PairingWindow::new(&code(), "Review Mac", 1000, until, true);
        assert!(window.approves_automatically());
        for i in 0..(MAX_WINDOW_PHONES as u8 + 3) {
            let phone = PhoneId([i; 16]);
            let (reply, event) = window.submit(phone, &request([0xaa; 10]), until - 1);
            assert!(matches!(
                reply,
                PairReply::State {
                    state: PairState::Approved,
                    ..
                }
            ));
            assert_eq!(
                event,
                Some(PairEvent::Approved {
                    phone,
                    name: "Phone".into()
                })
            );
            let (_, again) = window.submit(phone, &request([0xaa; 10]), until - 1);
            assert_eq!(again, None);
        }
        assert_eq!(window.entries.len(), MAX_WINDOW_PHONES);
        assert_eq!(
            window.pending(until - 1),
            None,
            "nothing waits for the owner"
        );
        assert!(window.is_expired(until));
        let (reply, event) = window.submit(PhoneId([200; 16]), &request([0xaa; 10]), until);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Expired,
                ..
            }
        ));
        assert_eq!(event, None);
        assert_eq!(
            window.submit(PhoneId([0; 16]), &request([0; 10]), 0).0,
            PairReply::Error(ErrorCode::Bad)
        );
    }

    #[test]
    fn a_window_takes_phones_one_at_a_time_and_lasts_at_most_30_days() {
        let mut window = PairingWindow::new(&code(), "Mac", 0, u64::MAX, false);
        assert_eq!(window.expires_at(), MAX_PAIRING_WINDOW_SECS);
        let (a, b) = (PhoneId([1; 16]), PhoneId([2; 16]));
        window.submit(a, &request([0xaa; 10]), 1);
        assert_eq!(
            window.submit(b, &request([0xaa; 10]), 2).0,
            PairReply::Error(ErrorCode::Busy)
        );
        assert!(window.answer(&a, true, 3));
        let (reply, event) = window.submit(b, &request([0xaa; 10]), 4);
        assert!(matches!(
            reply,
            PairReply::State {
                state: PairState::Pending,
                ..
            }
        ));
        assert!(matches!(event, Some(PairEvent::Requested { phone, .. }) if phone == b));
        assert_eq!(window.pending(5), Some((b, "Phone")));

        window.forget(&a);
        let (_, event) = window.submit(a, &request([0xaa; 10]), 6);
        assert_eq!(event, None, "busy again while b waits");
        assert!(window.answer(&b, false, 7));
        let (_, event) = window.submit(a, &request([0xaa; 10]), 8);
        assert!(event.is_some(), "a forgotten phone may pair again");
    }
}
