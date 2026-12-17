//! The page's HTML: inline CSS, no script, light and dark. Actions are buttons in one form.

use core::fmt::Write;

use super::{
    Action, DeviceFacts, FormToken, InterfaceFacts, InterfaceKind, InterfaceState, Notice,
};

/// What a phone without "Can change settings" sees in place of the buttons.
pub(super) const CHANGES_OFF: &str =
    "Changes are off for this iPhone. Turn on Can change settings for it on this computer.";

const STYLE: &str = "\
:root{color-scheme:light dark;--bg:#eceff4;--card:#fff;--text:#2e3440;--muted:#5b6475;--line:#dde2ea;--ok:#2f7d4f;--warn:#9a6700}\
@media (prefers-color-scheme:dark){:root{--bg:#242933;--card:#2e3440;--text:#eceff4;--muted:#a7b0c0;--line:#3b4252;--ok:#a3be8c;--warn:#ebcb8b}}\
*{box-sizing:border-box}\
body{margin:0;background:var(--bg);color:var(--text);font:17px/1.45 -apple-system,system-ui,sans-serif;font-variant-numeric:tabular-nums;padding:28px 16px}\
main{max-width:560px;margin:0 auto}\
.k,h2{margin:0;color:var(--muted);font-size:13px;font-weight:600;letter-spacing:.08em;text-transform:uppercase}\
h1{font-size:30px;line-height:1.15;margin:6px 0 8px;overflow-wrap:anywhere}\
.ok{margin:0 0 24px;color:var(--ok);font-weight:600}\
.d{display:inline-block;flex:none;width:9px;height:9px;border-radius:50%;background:var(--ok);margin-right:8px;vertical-align:1px}\
.d.c{background:var(--warn)}.d.o{background:var(--muted)}li .d{align-self:flex-start;margin-top:8px}\
h2{margin-bottom:8px}\
section{margin-bottom:20px}\
dl,ul{background:var(--card);border:1px solid var(--line);border-radius:12px;margin:0;padding:4px 16px;list-style:none}\
dl div,li{display:flex;justify-content:space-between;align-items:center;gap:8px 16px;padding:12px 0;border-top:1px solid var(--line)}\
dl div:first-child,li:first-child{border-top:0}\
li{justify-content:flex-start;flex-wrap:wrap}\
dt{color:var(--muted)}\
dd{margin:0;text-align:right;overflow-wrap:anywhere}\
.m{flex:1 1 55%;min-width:0;overflow-wrap:anywhere}\
small{display:block;color:var(--muted);font-size:14px}\
.b{display:flex;gap:8px;flex-wrap:wrap;margin-left:auto}\
button{font:inherit;font-size:15px;font-weight:600;min-height:44px;padding:0 14px;border-radius:10px;border:1px solid var(--line);background:var(--bg);color:var(--text)}\
dd button{margin-left:8px}\
.a{display:flex;gap:12px;margin:0 0 24px}\
.a button{flex:1;min-height:50px;font-size:17px;background:var(--card);border-radius:12px}\
.n{margin:0 0 20px;padding:12px 16px;border-radius:12px;background:var(--card);border:1px solid var(--line);font-weight:600}\
.n.w{color:var(--warn)}\
.f{margin:0 0 24px;color:var(--muted)}\
footer{color:var(--muted);font-size:15px;margin-top:4px}\
a{color:inherit}";

fn document(title: &str, body: &str) -> String {
    // The empty icon stops a browser asking for one over the mesh.
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<link rel=\"icon\" href=\"data:,\"><title>{}</title><style>{STYLE}</style></head>\
<body><main>{body}</main></body></html>",
        escape(title)
    )
}

/// A page with one heading and one line.
pub(super) fn message(title: &str, line: &str) -> String {
    document(
        title,
        &format!(
            "<p class=\"k\">Ratspeak Core</p><h1>{}</h1><p>{}</p>",
            escape(title),
            escape(line)
        ),
    )
}

/// One `dl` row; `extra` is markup after the value.
fn row(rows: &mut String, label: &str, value: &str, extra: &str) {
    let _ = write!(
        rows,
        "<div><dt>{label}</dt><dd>{}{extra}</dd></div>",
        escape(value)
    );
}

fn button(action: &Action, label: &str) -> String {
    format!(
        "<button name=\"a\" value=\"{}\">{label}</button>",
        action.value()
    )
}

/// `1.2 MB`, in powers of 1,000 as iOS counts.
fn bytes(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{:.0} KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.1} GB", n as f64 / 1e9),
    }
}

fn interface(out: &mut String, facts: &InterfaceFacts, can_change: bool) {
    let dot = match facts.state {
        InterfaceState::Up => "d",
        InterfaceState::Connecting => "d c",
        InterfaceState::Paused | InterfaceState::Off => "d o",
    };
    // Sent before received, as Ratspeak Core's own Network view shows traffic.
    let detail = format!(
        "{} · {} · ↑{} ↓{}",
        facts.kind.label(),
        facts.state.label(),
        bytes(facts.tx),
        bytes(facts.rx)
    );
    let _ = write!(
        out,
        "<li id=\"i-{}\"><span class=\"{dot}\"></span><span class=\"m\">{}<small>{}</small></span>",
        escape(&facts.id),
        escape(&clean(&facts.name)),
        escape(&detail)
    );
    if can_change && !facts.phone_uses && facts.kind.per_interface() {
        let id = &facts.id;
        let buttons = match facts.state {
            InterfaceState::Up | InterfaceState::Connecting => [
                button(&Action::Pause(id.clone()), "Pause"),
                button(&Action::Reconnect(id.clone()), "Reconnect"),
            ]
            .concat(),
            InterfaceState::Paused => button(&Action::Resume(id.clone()), "Resume"),
            InterfaceState::Off => String::new(),
        };
        if !buttons.is_empty() {
            let _ = write!(out, "<span class=\"b\">{buttons}</span>");
        }
    }
    out.push_str("</li>");
}

/// A Local Network or Bluetooth Peer row: its state, and a switch unless the phone's Link
/// arrived on it (then the row only shows it is on).
fn switch(
    rows: &mut String,
    label: &str,
    on: Option<bool>,
    phone_uses: bool,
    can_change: bool,
    action: fn(bool) -> Action,
) {
    let Some(on) = on else {
        return;
    };
    let state = if on { "On" } else { "Off" };
    if can_change && !(on && phone_uses) {
        let control = button(&action(!on), if on { "Turn off" } else { "Turn on" });
        row(rows, label, state, &control);
    } else {
        row(rows, label, state, "");
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => "Just now".to_owned(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// The device page; `form` is the session's token when the phone may change settings.
pub(super) fn device(
    facts: &DeviceFacts,
    form: Option<&FormToken>,
    notice: Option<Notice>,
) -> String {
    let can_change = form.is_some();
    let name = clean(&facts.name);
    let rtt = facts
        .path
        .as_ref()
        .and_then(|path| path.rtt)
        .map(|rtt| format!("{} ms", rtt.as_millis().max(1)));
    let mut connection = String::new();
    if let Some(rtt) = &rtt {
        row(&mut connection, "Round trip", rtt, "");
    }
    let route = facts.path.as_ref().map(|path| {
        let hops = path.hops.map(|hops| match hops {
            1 => "Direct".to_owned(),
            hops => format!("{hops} hops"),
        });
        match (hops, path.interface.as_deref().map(clean)) {
            (Some(hops), Some(via)) => format!("{hops} via {via}"),
            (Some(hops), None) => hops,
            (None, Some(via)) => format!("Via {via}"),
            (None, None) => "A Reticulum Link".to_owned(),
        }
    });
    row(
        &mut connection,
        "Route",
        route.as_deref().unwrap_or("Unknown"),
        "",
    );
    let mut network = String::new();
    for facts in &facts.interfaces {
        interface(&mut network, facts, can_change);
    }
    if network.is_empty() {
        network.push_str("<li>No interfaces</li>");
    }
    let mut computer = String::new();
    row(&mut computer, "Up for", &uptime(facts.uptime.as_secs()), "");
    let announced = facts
        .last_announce
        .map_or_else(|| "Not yet".to_owned(), |ago_| ago(ago_.as_secs()));
    row(&mut computer, "Last announce", &announced, "");
    switch(
        &mut computer,
        "Local Network",
        facts.local_network,
        facts.phone_kind == Some(InterfaceKind::LocalNetwork),
        can_change,
        Action::LocalNetwork,
    );
    switch(
        &mut computer,
        "Bluetooth Peer",
        facts.bluetooth_peer,
        facts.phone_kind == Some(InterfaceKind::Bluetooth),
        can_change,
        Action::BluetoothPeer,
    );
    row(&mut computer, "Ratspeak Core", &clean(&facts.version), "");
    // The two whole-device actions sit under the status, where they are seen first.
    let controls = if can_change {
        format!(
            "<div class=\"a\">{}{}</div>",
            button(&Action::Announce, "Announce"),
            button(&Action::RestartNetwork, "Restart")
        )
    } else {
        format!("<p class=\"f\">{CHANGES_OFF}</p>")
    };
    let notice = notice.map_or_else(String::new, |notice| {
        format!(
            "<p class=\"n{}\" role=\"status\">{}</p>",
            if notice.done() { "" } else { " w" },
            escape(notice.text())
        )
    });
    let sections = format!(
        "<section><h2>Connection</h2><dl>{connection}</dl></section>\
<section><h2>Network</h2><ul>{network}</ul></section>\
<section><h2>This computer</h2><dl>{computer}</dl></section>"
    );
    let sections = match form {
        Some(form) => format!(
            "<form method=\"post\" action=\"/action\"><input type=\"hidden\" name=\"t\" value=\"{}\">{controls}{sections}</form>",
            form.to_text()
        ),
        None => format!("{controls}{sections}"),
    };
    document(
        &format!("{name} · Ratspeak Core"),
        &format!(
            "<header><p class=\"k\">Ratspeak Core</p><h1>{}</h1>\
<p class=\"ok\"><span class=\"d\"></span>Online</p></header>{notice}{sections}\
<footer><a href=\"/\">Refresh</a></footer>",
            escape(&name)
        ),
    )
}

fn uptime(secs: u64) -> String {
    let (days, hours, minutes) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    let unit = |n: u64, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    match (days, hours) {
        (0, 0) if minutes == 0 => "Less than a minute".to_owned(),
        (0, 0) => unit(minutes, "minute"),
        (0, _) => format!("{}, {}", unit(hours, "hour"), unit(minutes, "minute")),
        _ => format!("{}, {}", unit(days, "day"), unit(hours, "hour")),
    }
}

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

const HIDDEN: &str = "…";

/// A caller-supplied name with anything that looks like an IP address or a hash or key
/// (long hex) replaced, since names are free text: an interface may be called
/// `TCP 192.168.1.20:4242`.
pub(super) fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if sensitive(run) {
            out.push_str(HIDDEN);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_hexdigit() || matches!(c, ':' | '.' | '[' | ']' | '%' | '/') {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn sensitive(run: &str) -> bool {
    let core = run.trim_matches(|c: char| matches!(c, '.' | ':' | '[' | ']' | '/' | '%'));
    let longest_hex = core
        .split(|c: char| !c.is_ascii_hexdigit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    let ipv4_like = core.split([':', '/', '%', '[', ']']).any(|part| {
        let groups = part.split('.').collect::<Vec<_>>();
        groups.len() >= 4
            && groups
                .iter()
                .all(|g| (1..=3).contains(&g.len()) && g.bytes().all(|b| b.is_ascii_digit()))
    });
    let colons = core.matches(':').count();
    longest_hex >= 16
        || ipv4_like
        || (colons >= 2 && core.chars().any(|c| c.is_ascii_hexdigit()))
        || core.parse::<std::net::IpAddr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_addresses_and_hashes() {
        for (input, expected) in [
            ("TCP 192.168.1.20:4242", "TCP …"),
            ("Hub (10.0.0.1)", "Hub (…)"),
            ("Backbone [2001:db8::1]:4242", "Backbone …"),
            ("fe80::1%en0 link", "…n0 link"),
            ("node 0123456789abcdef0123", "node …"),
            ("RNS Testnet Dublin", "RNS Testnet Dublin"),
            ("Ada's MacBook", "Ada's MacBook"),
            ("Café 2.4 GHz", "Café 2.4 GHz"),
            ("Ratspeak Core 1.5.1", "Ratspeak Core 1.5.1"),
            ("LoRa 915.0 MHz", "LoRa 915.0 MHz"),
            ("deadbeef", "deadbeef"),
            ("::ffff:10.1.2.3", "…"),
        ] {
            assert_eq!(clean(input), expected, "{input}");
        }
    }

    #[test]
    fn escapes_markup() {
        assert_eq!(
            escape("<b a=\"1\">&'\u{0}"),
            "&lt;b a=&quot;1&quot;&gt;&amp;&#39;"
        );
    }

    #[test]
    fn byte_and_age_phrases() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(12_345), "12 KB");
        assert_eq!(bytes(1_240_000), "1.2 MB");
        assert_eq!(bytes(3_400_000_000), "3.4 GB");
        assert_eq!(ago(5), "Just now");
        assert_eq!(ago(600), "10 min ago");
        assert_eq!(ago(7200), "2 h ago");
        assert_eq!(ago(200_000), "2 d ago");
    }

    #[test]
    fn uptime_phrases() {
        assert_eq!(uptime(30), "Less than a minute");
        assert_eq!(uptime(60), "1 minute");
        assert_eq!(uptime(3600 + 120), "1 hour, 2 minutes");
        assert_eq!(uptime(86_400 * 3 + 3600 * 4 + 5), "3 days, 4 hours");
    }
}
