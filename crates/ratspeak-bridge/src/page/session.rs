//! Page sessions and one-time login codes, each bound to one phone.
//!
//! Stores keep only SHA-256 hashes; the token or code itself exists once, in the reply that
//! carries it. Times are the host's wall clock in Unix seconds.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::PhoneId;
use crate::limits::{
    FORM_TOKEN_LEN, LOGIN_CODE_LEN, LOGIN_CODE_TTL_SECS, MAX_LOGIN_CODES, MAX_SESSIONS,
    MAX_SESSIONS_PER_PHONE, SESSION_IDLE_SECS, SESSION_MAX_AGE_SECS, SESSION_TOKEN_LEN,
};

/// A session cookie's value.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken([u8; SESSION_TOKEN_LEN]);

impl core::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SessionToken(..)")
    }
}

impl SessionToken {
    pub fn generate() -> Self {
        Self(crate::random())
    }

    /// Unpadded base64url, as the cookie carries it.
    pub fn to_cookie_value(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn from_cookie_value(value: &str) -> Option<Self> {
        if value.len() != SESSION_TOKEN_LEN.div_ceil(3) * 4 - 1 {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }

    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

/// A session's form token: every page action carries it, and only the session's own page shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct FormToken([u8; FORM_TOKEN_LEN]);

impl core::fmt::Debug for FormToken {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("FormToken(..)")
    }
}

impl FormToken {
    pub fn generate() -> Self {
        Self(crate::random())
    }

    /// Unpadded base64url, as the form carries it.
    pub fn to_text(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    /// Whether a form's `t` is this token, in constant time.
    pub fn matches(&self, text: &str) -> bool {
        let Ok(bytes) = URL_SAFE_NO_PAD.decode(text) else {
            return false;
        };
        bytes.len() == FORM_TOKEN_LEN && bool::from(bytes.ct_eq(&self.0))
    }
}

impl Serialize for FormToken {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&crate::hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for FormToken {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::from_hex(deserializer).map(Self)
    }
}

/// A one-time login code.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginCode(pub [u8; LOGIN_CODE_LEN]);

impl core::fmt::Debug for LoginCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("LoginCode(..)")
    }
}

impl LoginCode {
    pub fn generate() -> Self {
        Self(crate::random())
    }

    /// Lowercase unpadded base32, as `/login?c=` carries it.
    pub fn to_text(&self) -> String {
        crate::base32::encode(&self.0)
    }

    pub fn parse(text: &str) -> Option<Self> {
        crate::base32::decode(text).map(Self)
    }

    fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

/// Where the computer keeps page sessions.
pub trait SessionStore {
    /// Starts a session for `phone` and returns the only copy of its token.
    fn create(&mut self, phone: PhoneId, now: u64) -> SessionToken;
    /// The form token of `token`'s session when it is a live session of `phone`; a live one
    /// counts as used.
    fn check(&mut self, token: &SessionToken, phone: &PhoneId, now: u64) -> Option<FormToken>;
    /// Ends every session of `phone`.
    fn revoke_phone(&mut self, phone: &PhoneId);
}

/// Where the computer keeps unredeemed login codes.
pub trait LoginCodeStore {
    /// A fresh code for `phone`, valid for [`LOGIN_CODE_TTL_SECS`].
    fn issue(&mut self, phone: PhoneId, now: u64) -> LoginCode;
    /// Whether `code` is live and was issued to `phone`. Any match uses the code up.
    fn redeem(&mut self, code: &LoginCode, phone: &PhoneId, now: u64) -> bool;
}

/// One stored session, as the host persists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    /// SHA-256 of the token.
    #[serde(serialize_with = "hex32", deserialize_with = "crate::from_hex")]
    pub hash: [u8; 32],
    pub phone: PhoneId,
    pub created: u64,
    pub last_used: u64,
    /// Kept as it is: it only guards the session's own forms. Sessions stored before forms
    /// existed get a new one.
    #[serde(default = "FormToken::generate")]
    pub form: FormToken,
}

fn hex32<S: Serializer>(bytes: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&crate::hex(bytes))
}

impl SessionRecord {
    fn live(&self, now: u64) -> bool {
        now.saturating_sub(self.created) < SESSION_MAX_AGE_SECS
            && now.saturating_sub(self.last_used) < SESSION_IDLE_SECS
    }
}

/// Sessions in memory, with the 7-day and 12-hour limits and per-phone caps.
///
/// The host persists [`records`](Self::records) when [`take_changed`](Self::take_changed)
/// says so, and restores them with [`from_records`](Self::from_records).
#[derive(Debug, Default)]
pub struct MemorySessions {
    records: Vec<SessionRecord>,
    changed: bool,
}

impl MemorySessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Restores persisted sessions, dropping ended ones and anything over the caps.
    pub fn from_records(records: Vec<SessionRecord>, now: u64) -> Self {
        let mut sessions = Self::default();
        for record in records {
            if record.live(now) {
                sessions.insert(record);
            }
        }
        sessions.changed = false;
        sessions
    }

    pub fn records(&self) -> &[SessionRecord] {
        &self.records
    }

    /// Whether anything changed since the last call.
    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    /// Drops ended sessions.
    pub fn prune(&mut self, now: u64) {
        let before = self.records.len();
        self.records.retain(|r| r.live(now));
        self.changed |= self.records.len() != before;
    }

    fn insert(&mut self, record: SessionRecord) {
        let phone = record.phone;
        while self.records.iter().filter(|r| r.phone == phone).count() >= MAX_SESSIONS_PER_PHONE {
            self.remove_oldest(|r| r.phone == phone);
        }
        while self.records.len() >= MAX_SESSIONS {
            self.remove_oldest(|_| true);
        }
        self.records.push(record);
        self.changed = true;
    }

    fn remove_oldest(&mut self, filter: impl Fn(&SessionRecord) -> bool) {
        if let Some(at) = self
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| filter(r))
            .min_by_key(|(_, r)| r.last_used)
            .map(|(at, _)| at)
        {
            self.records.remove(at);
        }
    }
}

impl SessionStore for MemorySessions {
    fn create(&mut self, phone: PhoneId, now: u64) -> SessionToken {
        self.prune(now);
        let token = SessionToken::generate();
        self.insert(SessionRecord {
            hash: token.hash(),
            phone,
            created: now,
            last_used: now,
            form: FormToken::generate(),
        });
        token
    }

    fn check(&mut self, token: &SessionToken, phone: &PhoneId, now: u64) -> Option<FormToken> {
        let hash = token.hash();
        let at = self
            .records
            .iter()
            .position(|r| bool::from(r.hash.ct_eq(&hash)))?;
        if !self.records[at].live(now) {
            self.records.remove(at);
            self.changed = true;
            return None;
        }
        let record = &mut self.records[at];
        if record.phone != *phone {
            return None;
        }
        if record.last_used != now {
            record.last_used = record.last_used.max(now);
            self.changed = true;
        }
        Some(record.form.clone())
    }

    fn revoke_phone(&mut self, phone: &PhoneId) {
        let before = self.records.len();
        self.records.retain(|r| r.phone != *phone);
        self.changed |= self.records.len() != before;
    }
}

#[derive(Debug)]
struct CodeRecord {
    hash: [u8; 32],
    phone: PhoneId,
    expires: u64,
}

/// Login codes in memory; they outlive no restart.
#[derive(Debug, Default)]
pub struct MemoryLoginCodes {
    codes: Vec<CodeRecord>,
}

impl MemoryLoginCodes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.codes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.codes.is_empty()
    }

    /// Ends every code of `phone`, as removing the phone does.
    pub fn revoke_phone(&mut self, phone: &PhoneId) {
        self.codes.retain(|c| c.phone != *phone);
    }
}

impl LoginCodeStore for MemoryLoginCodes {
    fn issue(&mut self, phone: PhoneId, now: u64) -> LoginCode {
        self.codes.retain(|c| now < c.expires);
        if self.codes.len() >= MAX_LOGIN_CODES {
            self.codes.remove(0);
        }
        let code = LoginCode::generate();
        self.codes.push(CodeRecord {
            hash: code.hash(),
            phone,
            expires: now.saturating_add(LOGIN_CODE_TTL_SECS),
        });
        code
    }

    fn redeem(&mut self, code: &LoginCode, phone: &PhoneId, now: u64) -> bool {
        let hash = code.hash();
        let Some(at) = self
            .codes
            .iter()
            .position(|c| bool::from(c.hash.ct_eq(&hash)))
        else {
            return false;
        };
        let record = self.codes.remove(at);
        record.phone == *phone && now < record.expires
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: PhoneId = PhoneId([1; 16]);
    const B: PhoneId = PhoneId([2; 16]);

    #[test]
    fn token_cookie_text() {
        let token = SessionToken::generate();
        let text = token.to_cookie_value();
        assert_eq!(text.len(), 43);
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(SessionToken::from_cookie_value(&text), Some(token.clone()));
        assert_eq!(SessionToken::from_cookie_value(&text[1..]), None);
        assert_eq!(SessionToken::from_cookie_value(&format!("{text}=")), None);
        assert_eq!(SessionToken::from_cookie_value(&"*".repeat(43)), None);
        assert_ne!(token, SessionToken::generate());
        assert_eq!(format!("{token:?}"), "SessionToken(..)");
    }

    #[test]
    fn sessions_are_bound_to_their_phone_and_age_out() {
        let mut store = MemorySessions::new();
        let token = store.create(A, 100);
        assert!(
            store.records().iter().all(|r| r.hash == token.hash()),
            "only the hash is kept"
        );
        assert!(store.check(&token, &A, 101).is_some());
        assert!(
            store.check(&token, &B, 101).is_none(),
            "another phone's cookie is useless"
        );
        assert!(
            store.check(&token, &A, 102).is_some(),
            "a wrong phone does not end it"
        );
        assert!(store.check(&SessionToken::generate(), &A, 102).is_none());

        assert!(
            store
                .check(&token, &A, 102 + SESSION_IDLE_SECS - 1)
                .is_some(),
            "use refreshes idle time"
        );
        assert!(
            store
                .check(&token, &A, 102 + 2 * SESSION_IDLE_SECS)
                .is_none(),
            "idle"
        );
        assert!(store.records().is_empty(), "an ended session is dropped");

        let token = store.create(A, 0);
        let mut now = 0;
        while now + SESSION_IDLE_SECS / 2 < SESSION_MAX_AGE_SECS {
            now += SESSION_IDLE_SECS / 2;
            assert!(store.check(&token, &A, now).is_some());
        }
        assert!(
            store.check(&token, &A, SESSION_MAX_AGE_SECS).is_none(),
            "seven days, however active"
        );
    }

    #[test]
    fn revoke_caps_and_persistence() {
        let mut store = MemorySessions::new();
        let a = store.create(A, 10);
        let b = store.create(B, 10);
        assert!(store.take_changed());
        assert!(!store.take_changed());
        store.revoke_phone(&A);
        assert!(store.take_changed());
        assert!(store.check(&a, &A, 11).is_none());
        assert!(store.check(&b, &B, 11).is_some());

        let first = store.create(A, 20);
        let tokens: Vec<_> = (0..MAX_SESSIONS_PER_PHONE)
            .map(|i| store.create(A, 21 + i as u64))
            .collect();
        assert!(
            store.check(&first, &A, 40).is_none(),
            "the oldest beyond the per-phone cap ends"
        );
        assert!(tokens.iter().all(|t| store.check(t, &A, 40).is_some()));
        assert!(
            store.check(&b, &B, 40).is_some(),
            "other phones keep theirs"
        );

        let json = serde_json::to_string(store.records()).unwrap();
        assert!(json.contains(&crate::hex(&b.hash())));
        let records: Vec<SessionRecord> = serde_json::from_str(&json).unwrap();
        let mut restored = MemorySessions::from_records(records.clone(), 41);
        assert!(!restored.take_changed());
        assert!(restored.check(&b, &B, 42).is_some());
        assert!(
            MemorySessions::from_records(records, 41 + SESSION_MAX_AGE_SECS)
                .records()
                .is_empty()
        );
        assert!(
            serde_json::from_str::<Vec<SessionRecord>>(
                r#"[{"hash":"zz","phone":"00","created":0,"last_used":0}]"#
            )
            .is_err()
        );

        let mut full = MemorySessions::new();
        for i in 0..(MAX_SESSIONS + 5) {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(i as u64).to_be_bytes());
            full.create(PhoneId(id), i as u64);
        }
        assert_eq!(full.records().len(), MAX_SESSIONS);
    }

    #[test]
    fn each_session_has_its_own_form_token() {
        let mut store = MemorySessions::new();
        let a = store.create(A, 10);
        let b = store.create(A, 10);
        let form = store.check(&a, &A, 11).unwrap();
        assert_eq!(store.check(&a, &A, 12), Some(form.clone()), "stable");
        assert_ne!(
            store.check(&b, &A, 12),
            Some(form.clone()),
            "another session's"
        );
        assert!(form.matches(&form.to_text()));
        assert_eq!(form.to_text().len(), 22);
        assert!(!form.matches(&FormToken::generate().to_text()));
        assert!(!form.matches(""));
        assert!(!form.matches(&form.to_text()[1..]));
        assert!(!form.matches(&format!("{}A", form.to_text())));
        assert_eq!(format!("{form:?}"), "FormToken(..)");

        let json = serde_json::to_string(store.records()).unwrap();
        let restored = MemorySessions::from_records(serde_json::from_str(&json).unwrap(), 12);
        assert_eq!(restored.records(), store.records(), "kept across a restart");
        let before: Vec<SessionRecord> = serde_json::from_str(&format!(
            r#"[{{"hash":"{}","phone":"{}","created":10,"last_used":10}}]"#,
            crate::hex(&a.hash()),
            crate::hex(&A.0)
        ))
        .unwrap();
        let mut older = MemorySessions::from_records(before, 12);
        assert!(
            older.check(&a, &A, 13).is_some(),
            "a session from before forms gets a token"
        );
    }

    #[test]
    fn login_codes_work_once_for_their_phone() {
        let mut codes = MemoryLoginCodes::new();
        let code = codes.issue(A, 100);
        assert_eq!(LoginCode::parse(&code.to_text()), Some(code.clone()));
        assert_eq!(code.to_text().len(), 26);
        assert!(codes.redeem(&code, &A, 100 + LOGIN_CODE_TTL_SECS - 1));
        assert!(!codes.redeem(&code, &A, 101), "once");

        let code = codes.issue(A, 100);
        assert!(!codes.redeem(&code, &B, 101), "another phone");
        assert!(!codes.redeem(&code, &A, 101), "a wrong phone uses it up");

        let code = codes.issue(A, 100);
        assert!(
            !codes.redeem(&code, &A, 100 + LOGIN_CODE_TTL_SECS),
            "expired"
        );
        assert!(!codes.redeem(&LoginCode::generate(), &A, 100));

        let code = codes.issue(A, 100);
        codes.revoke_phone(&A);
        assert!(!codes.redeem(&code, &A, 101));

        let first = codes.issue(B, 200);
        for _ in 0..MAX_LOGIN_CODES {
            codes.issue(B, 200);
        }
        assert_eq!(codes.len(), MAX_LOGIN_CODES);
        assert!(!codes.redeem(&first, &B, 201), "the oldest goes first");
        codes.issue(B, 1000);
        assert_eq!(codes.len(), 1, "expired codes are dropped");
    }
}
