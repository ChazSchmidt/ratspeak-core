//! The Ratspeak Core bridge, without Reticulum.
//!
//! A paired phone opens a computer's device page in Safari. Inside the phone's packet tunnel,
//! [`phone::PhoneStack`] (feature `phone`) ends Safari's TCP connection to the computer's
//! [`addr::device_address`] and yields each HTTP request head; the host carries it to the
//! computer as one Link request to [`wire::PATH_PAGE`] on its `ratspeak.bridge` destination.
//! The computer answers with [`page::PageServer::handle`], which returns the whole HTTP
//! response. Pairing ([`pairing`]) and the one-time login code travel as [`wire`] requests on
//! the same destination. Every bound lives in [`limits`].
//!
//! Nothing here touches the network, storage or a clock: the host supplies identities, times
//! and persistence.

pub mod addr;
mod base32;
pub mod limits;
pub mod page;
pub mod pairing;
#[cfg(feature = "phone")]
pub mod phone;
pub mod wire;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A paired phone: the identity hash its Link identifies with.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PhoneId(pub [u8; 16]);

impl core::fmt::Debug for PhoneId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "PhoneId({})", hex(&self.0))
    }
}

impl Serialize for PhoneId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for PhoneId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        from_hex(deserializer).map(PhoneId)
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use core::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

pub(crate) fn from_hex<'de, D: Deserializer<'de>, const N: usize>(
    deserializer: D,
) -> Result<[u8; N], D::Error> {
    let text = String::deserialize(deserializer)?;
    let invalid = || serde::de::Error::custom("expected lowercase hex");
    if text.len() != N * 2 {
        return Err(invalid());
    }
    let mut out = [0u8; N];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        let digit = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        *slot = digit(pair[0])
            .zip(digit(pair[1]))
            .map(|(h, l)| h << 4 | l)
            .ok_or_else(invalid)?;
    }
    Ok(out)
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("system random source");
    out
}
