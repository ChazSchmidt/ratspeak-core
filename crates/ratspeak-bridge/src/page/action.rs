//! Page actions: the form a button posts, what it asks for, the notice the page shows after,
//! and the per-phone rate limit.

use std::collections::{HashMap, VecDeque};

use crate::PhoneId;
use crate::limits::{ACTION_WINDOW_SECS, MAX_ACTIONS};

/// Longest value of one form field.
const MAX_FIELD: usize = 64;

/// What a page button asks the computer to do. Interfaces are named by the computer's own id
/// for them ([`super::InterfaceFacts::id`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Announce,
    Pause(String),
    Resume(String),
    Reconnect(String),
    LocalNetwork(bool),
    BluetoothPeer(bool),
    RestartNetwork,
}

impl Action {
    /// The button's `a` value: a verb, then `.` and the interface id where it names one, so it
    /// needs no percent-encoding.
    pub fn value(&self) -> String {
        match self {
            Self::Announce => "announce".into(),
            Self::Pause(id) => format!("pause.{id}"),
            Self::Resume(id) => format!("resume.{id}"),
            Self::Reconnect(id) => format!("reconnect.{id}"),
            Self::LocalNetwork(on) => format!("local.{}", on_off(*on)),
            Self::BluetoothPeer(on) => format!("bluetooth.{}", on_off(*on)),
            Self::RestartNetwork => "restart".into(),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let (verb, rest) = value.split_once('.').unwrap_or((value, ""));
        let id = || {
            (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| rest.to_owned())
        };
        let switch = || match rest {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        };
        match verb {
            "announce" if rest.is_empty() => Some(Self::Announce),
            "pause" => id().map(Self::Pause),
            "resume" => id().map(Self::Resume),
            "reconnect" => id().map(Self::Reconnect),
            "local" => switch().map(Self::LocalNetwork),
            "bluetooth" => switch().map(Self::BluetoothPeer),
            "restart" if rest.is_empty() => Some(Self::RestartNetwork),
            _ => None,
        }
    }

    /// The interface id it names, if any.
    pub fn interface(&self) -> Option<&str> {
        match self {
            Self::Pause(id) | Self::Resume(id) | Self::Reconnect(id) => Some(id),
            _ => None,
        }
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// A posted page form: its token and its action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub token: String,
    pub action: Action,
}

impl Form {
    /// `t=<token>&a=<action>`, in any order, each once and nothing else. Values are the
    /// characters a browser sends unencoded; anything it would encode is refused.
    pub fn parse(body: &[u8]) -> Option<Self> {
        let body = core::str::from_utf8(body).ok()?;
        let (mut token, mut action) = (None, None);
        for pair in body.split('&') {
            let (name, value) = pair.split_once('=')?;
            let plain = value.len() <= MAX_FIELD
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !plain {
                return None;
            }
            let slot = match name {
                "t" => &mut token,
                "a" => &mut action,
                _ => return None,
            };
            if slot.replace(value).is_some() {
                return None;
            }
        }
        Some(Self {
            token: token?.to_owned(),
            action: Action::parse(action?)?,
        })
    }
}

/// The line the page shows after an action, carried in `/?n=<code>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Announced,
    Paused,
    Resumed,
    Reconnecting,
    LocalNetworkOn,
    LocalNetworkOff,
    BluetoothPeerOn,
    BluetoothPeerOff,
    Restarting,
    /// Refused: it would cut the connection the phone reaches the page by.
    OwnConnection,
    /// Refused: the interface the form named is gone or changed.
    Stale,
    /// Refused: over [`MAX_ACTIONS`] in a minute.
    TooMany,
    /// The computer could not do it now (busy, locked, or the network is not running).
    Busy,
    Failed,
}

const NOTICES: [(Notice, &str); 14] = [
    (Notice::Announced, "an"),
    (Notice::Paused, "pa"),
    (Notice::Resumed, "re"),
    (Notice::Reconnecting, "rc"),
    (Notice::LocalNetworkOn, "l1"),
    (Notice::LocalNetworkOff, "l0"),
    (Notice::BluetoothPeerOn, "b1"),
    (Notice::BluetoothPeerOff, "b0"),
    (Notice::Restarting, "rs"),
    (Notice::OwnConnection, "own"),
    (Notice::Stale, "st"),
    (Notice::TooMany, "tm"),
    (Notice::Busy, "bz"),
    (Notice::Failed, "f"),
];

impl Notice {
    pub fn code(self) -> &'static str {
        NOTICES
            .iter()
            .find(|(notice, _)| *notice == self)
            .map_or("f", |(_, code)| code)
    }

    pub fn from_code(code: &str) -> Option<Self> {
        NOTICES
            .iter()
            .find(|(_, known)| *known == code)
            .map(|(notice, _)| *notice)
    }

    /// Whether the action was done (or begun), rather than refused.
    pub fn done(self) -> bool {
        !matches!(
            self,
            Self::OwnConnection | Self::Stale | Self::TooMany | Self::Busy | Self::Failed
        )
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Announced => "Announced.",
            Self::Paused => "Paused.",
            Self::Resumed => "Resumed.",
            Self::Reconnecting => "Reconnecting.",
            Self::LocalNetworkOn => "Local Network is on.",
            Self::LocalNetworkOff => "Local Network is off.",
            Self::BluetoothPeerOn => "Bluetooth Peer is on.",
            Self::BluetoothPeerOff => "Bluetooth Peer is off.",
            Self::Restarting => "The network is restarting. Refresh in a few seconds.",
            Self::OwnConnection => "This is the connection your iPhone uses to reach this page.",
            Self::Stale => "That connection changed. Refresh and try again.",
            Self::TooMany => "That’s 10 changes this minute. Try again in a moment.",
            Self::Busy => "This computer is busy. Try again in a moment.",
            Self::Failed => "That didn’t work. Check Ratspeak Core on this computer.",
        }
    }
}

/// At most [`MAX_ACTIONS`] actions per phone in any [`ACTION_WINDOW_SECS`].
#[derive(Debug, Default)]
pub struct ActionLimits {
    taken: HashMap<PhoneId, VecDeque<u64>>,
}

impl ActionLimits {
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one action by `phone` at `now`; `false`, uncounted, when it is over the limit.
    pub fn take(&mut self, phone: PhoneId, now: u64) -> bool {
        self.taken
            .retain(|_, times| times.back().is_some_and(|&at| fresh(at, now)));
        let times = self.taken.entry(phone).or_default();
        while times.front().is_some_and(|&at| !fresh(at, now)) {
            times.pop_front();
        }
        if times.len() >= MAX_ACTIONS {
            return false;
        }
        times.push_back(now);
        true
    }

    /// Forgets a removed phone.
    pub fn forget(&mut self, phone: &PhoneId) {
        self.taken.remove(phone);
    }
}

fn fresh(at: u64, now: u64) -> bool {
    now.saturating_sub(at) < ACTION_WINDOW_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_round_trip_their_values() {
        for action in [
            Action::Announce,
            Action::Pause("0a1b2c3d4e5f".into()),
            Action::Resume("0a1b2c3d4e5f".into()),
            Action::Reconnect("0a1b2c3d4e5f".into()),
            Action::LocalNetwork(true),
            Action::LocalNetwork(false),
            Action::BluetoothPeer(true),
            Action::BluetoothPeer(false),
            Action::RestartNetwork,
        ] {
            assert_eq!(Action::parse(&action.value()), Some(action.clone()));
        }
        for bad in [
            "",
            "pause",
            "pause.",
            "pause.xyz",
            "announce.1",
            "local.maybe",
            "restart.now",
            "shutdown",
            "Pause.ab",
        ] {
            assert_eq!(Action::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn forms_take_a_token_and_an_action_only() {
        let form = Form::parse(b"t=abc-_9&a=pause.0a1b").unwrap();
        assert_eq!(form.token, "abc-_9");
        assert_eq!(form.action, Action::Pause("0a1b".into()));
        assert_eq!(
            Form::parse(b"a=announce&t=x").map(|f| f.action),
            Some(Action::Announce)
        );
        for bad in [
            &b""[..],
            b"t=x",
            b"a=announce",
            b"t=x&a=announce&a=restart",
            b"t=x&t=y&a=announce",
            b"t=x&a=announce&i=1",
            b"t=x&a=announce&",
            b"t=x&a",
            b"t=%41&a=announce",
            b"t=a+b&a=announce",
            b"t=x&a=shutdown",
            b"t=\xff&a=announce",
        ] {
            assert_eq!(Form::parse(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        let long = format!("t={}&a=announce", "a".repeat(MAX_FIELD + 1));
        assert_eq!(Form::parse(long.as_bytes()), None);
    }

    #[test]
    fn notices_have_short_codes() {
        for (notice, code) in NOTICES {
            assert_eq!(notice.code(), code);
            assert_eq!(Notice::from_code(code), Some(notice));
            assert!(!notice.text().is_empty());
        }
        assert_eq!(Notice::from_code("zz"), None);
        assert!(Notice::Paused.done() && !Notice::OwnConnection.done());
    }

    #[test]
    fn ten_actions_a_minute_per_phone() {
        let (a, b) = (PhoneId([1; 16]), PhoneId([2; 16]));
        let mut limits = ActionLimits::new();
        for second in 0..MAX_ACTIONS as u64 {
            assert!(limits.take(a, 100 + second));
        }
        assert!(!limits.take(a, 110), "the eleventh");
        assert!(limits.take(b, 110), "another phone has its own");
        assert!(!limits.take(a, 159));
        assert!(limits.take(a, 160), "the first has left the window");
        limits.forget(&a);
        for _ in 0..MAX_ACTIONS {
            assert!(limits.take(a, 161));
        }
        assert!(!limits.take(a, 161));
    }
}
