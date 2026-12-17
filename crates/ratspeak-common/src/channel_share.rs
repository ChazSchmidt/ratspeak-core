//! Canonical, key-free `ratspeak://channel` share links. The messenger builds
//! them for QR codes and pasted text and vets native deep links with the same
//! parser before anything retains them. The host checks the hub and room
//! again when the channel is joined.

use crate::room::normalize_room;
use serde::{Deserialize, Serialize};
use url::Url;

const SCHEME: &str = "ratspeak";
const HOST: &str = "channel";
const VERSION: &str = "1";
pub const FORMAT: &str = "ratspeak.channel.v1";
// Every accepted target fits the version-13 QR byte budget of the shared
// contact and channel renderer, with room left for the encoder's mode, count
// and terminator bits, so a link that pastes can also be re-shared as QR.
const MAX_BYTES: usize = 230;
const MAX_ROOM_BYTES: usize = 64;

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelShareArgs {
    pub hub_destination_hash: String,
    #[serde(default)]
    pub room: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelShareTarget {
    pub format: &'static str,
    pub payload: String,
    pub hub_destination_hash: String,
    pub room: Option<String>,
}

/// The canonical link for a hub, and optionally one of its rooms.
pub fn build(hub_destination_hash: &str, room: Option<&str>) -> Result<ChannelShareTarget, String> {
    let hub_destination_hash = hub_destination_hash.trim().to_ascii_lowercase();
    if hub_destination_hash.len() != 32
        || !hub_destination_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Channel share hub must be a 16-byte hexadecimal destination".into());
    }
    let room = match room {
        Some(room) => {
            let room = normalize_room(room, MAX_ROOM_BYTES).map_err(|error| error.to_string())?;
            if room.chars().any(char::is_control) {
                return Err("Channel share room contains a control character".into());
            }
            Some(room)
        }
        None => None,
    };

    let mut url = Url::parse("ratspeak://channel")
        .map_err(|_| "Could not create a channel share".to_string())?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("v", VERSION)
            .append_pair("hub", &hub_destination_hash);
        if let Some(room) = room.as_deref() {
            query.append_pair("room", room);
        }
    }
    let payload = url.to_string();
    if payload.len() > MAX_BYTES {
        return Err("Channel share exceeds the supported size".into());
    }
    Ok(ChannelShareTarget {
        format: FORMAT,
        payload,
        hub_destination_hash,
        room,
    })
}

/// The target when `payload` is exactly a canonical link; anything else,
/// including a link that would build differently, is refused.
pub fn parse(payload: &str) -> Result<ChannelShareTarget, String> {
    if payload != payload.trim() {
        return Err("Channel share is not in canonical form".into());
    }
    if payload.is_empty() || payload.len() > MAX_BYTES {
        return Err("Channel share is empty or too large".into());
    }
    let url = Url::parse(payload).map_err(|_| "Not a valid Ratspeak channel share".to_string())?;
    if url.scheme() != SCHEME
        || url.host_str() != Some(HOST)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !matches!(url.path(), "" | "/")
        || url.fragment().is_some()
    {
        return Err("Not a valid Ratspeak channel share target".into());
    }

    let mut version = None;
    let mut hub = None;
    let mut room = None;
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "v" => &mut version,
            "hub" => &mut hub,
            "room" => &mut room,
            _ => return Err("Channel share contains an unsupported field".into()),
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err("Channel share repeats a field".into());
        }
    }
    if version.as_deref() != Some(VERSION) {
        return Err("Channel share version is not supported".into());
    }
    let hub = hub.ok_or_else(|| "Channel share is missing its hub".to_string())?;
    let target = build(&hub, room.as_deref())?;
    if target.payload != payload {
        return Err("Channel share is not in canonical form".into());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_round_trips_as_one_canonical_key_free_target() {
        let hub = "00112233445566778899AABBCCDDEEFF";
        let target = build(hub, Some(" #Field Team ")).unwrap();
        assert_eq!(
            target.payload,
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff&room=%23field+team"
        );
        assert_eq!(parse(&target.payload).unwrap(), target);
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["format"], FORMAT);
        assert_eq!(value["room"], "#field team");
        assert!(value.get("key").is_none());
        assert!(value.get("join_key").is_none());

        let hub_only = build(hub, None).unwrap();
        assert_eq!(
            hub_only.payload,
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff"
        );
        assert_eq!(parse(&hub_only.payload).unwrap(), hub_only);
    }

    #[test]
    fn the_parser_rejects_ambiguous_mutating_or_noncanonical_forms() {
        let hub = "00112233445566778899aabbccddeeff";
        for invalid in [
            "",
            " ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff",
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff ",
            "https://channel?v=1&hub=00112233445566778899aabbccddeeff",
            "ratspeak://channel/join?v=1&hub=00112233445566778899aabbccddeeff",
            "ratspeak://user@channel?v=1&hub=00112233445566778899aabbccddeeff",
            "ratspeak://channel?v=2&hub=00112233445566778899aabbccddeeff",
            "ratspeak://channel?hub=00112233445566778899aabbccddeeff&v=1",
            "ratspeak://channel?v=1&hub=00112233445566778899AABBCCDDEEFF",
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff&hub=00112233445566778899aabbccddeeff",
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff&key=secret",
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff&room=general#join",
            "ratspeak://channel?v=1&hub=00112233445566778899aabbccddeeff&room=bad%0Aroom",
        ] {
            assert!(
                parse(invalid).is_err(),
                "{invalid} must not become a channel target"
            );
        }
        assert_eq!(build(hub, Some("")).unwrap_err(), "room name is empty");
        assert!(build(hub, Some("bad\nroom")).is_err());
        assert_eq!(
            build(hub, Some(&"x".repeat(MAX_ROOM_BYTES + 1))).unwrap_err(),
            "room name exceeds the hub's 64-byte limit"
        );
        assert!(
            build(hub, Some(&"é".repeat(MAX_ROOM_BYTES / 2))).is_err(),
            "percent-encoded UTF-8 must still fit the shared QR budget"
        );
    }
}
