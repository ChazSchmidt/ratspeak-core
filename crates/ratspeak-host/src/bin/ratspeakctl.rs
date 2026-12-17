//! `ratspeakctl`: the Ratspeak Core host from a terminal. It calls
//! commands, prints events and stops the host, as a CLI client over the same
//! socket the apps use.

use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use ratspeak_ipc_client::{
    CallReply, ClientKind, Endpoint, HostClient, Incoming, default_data_root, host_running,
};
use serde_json::Value;
use tokio::sync::mpsc::Receiver;

/// The contract this build speaks, for `commands` and `help`.
const CONTRACT: &str = include_str!("../../../../api/wire-contract.json");

/// How long `stop` waits for the host process to exit.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

const USAGE: &str = "\
ratspeakctl: the Ratspeak Core host from a terminal.

Usage:
  ratspeakctl [--data-dir PATH] <command> [JSON arguments]
  ratspeakctl [--data-dir PATH] events
  ratspeakctl [--data-dir PATH] stop
  ratspeakctl [--data-dir PATH] pair [--minutes N] [--approve-automatically]
  ratspeakctl commands
  ratspeakctl help [command]
  ratspeakctl --version

<command> calls a host command and prints its reply as JSON. Arguments are
one JSON object with the command's keys, as `help <command>` lists them:
  ratspeakctl set_diagnostic_log '{\"enabled\": true}'
A reply in bytes goes to standard output as it is, unless that is a terminal.
`host_info` and `host_clients` describe the host itself.

events prints each event as it happens: its name, a space, its payload. A
line `resync <reason>` means events were missed; reload what you track.

stop asks the host to stop and waits until its process has exited.

pair shares this device's page and prints a QR code that Ratspeak Core on an
iPhone or iPad scans to pair. Each phone that asks is shown with its six-digit
code, to approve or refuse here. --minutes keeps the code open longer (default
5, at most 43200); --approve-automatically pairs every phone that scans it
without asking, for an unattended host, and returns at once.

The host serves the profile in --data-dir, else RATSPEAK_DATA_DIR, else the
default one. Exit status: 0 on success, 1 when the host refused or could not
be reached, 2 for a usage error.
";

enum Action {
    Usage,
    Help(String),
    Version,
    Commands,
    Events,
    Stop,
    Pair {
        minutes: Option<u32>,
        approve_automatically: bool,
    },
    Call(String, Value),
}

fn parse(mut args: Vec<String>) -> Result<(PathBuf, Action), String> {
    let mut data_root = None;
    if args.first().is_some_and(|arg| arg == "--data-dir") {
        if args.len() < 2 {
            return Err("--data-dir needs a path".into());
        }
        data_root = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    let data_root = data_root
        .map_or_else(default_data_root, Ok)
        .map_err(|error| error.to_string())?;
    let mut args = args.into_iter();
    let action = match args.next().as_deref() {
        None => return Err("no command given".into()),
        Some("-h" | "--help") => Action::Usage,
        Some("help") => match args.next() {
            Some(command) => Action::Help(command),
            None => Action::Usage,
        },
        Some("-V" | "--version") => Action::Version,
        Some("commands") => Action::Commands,
        Some("events") => Action::Events,
        Some("stop") => Action::Stop,
        Some("pair") => {
            let (mut minutes, mut approve_automatically) = (None, false);
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--minutes" => {
                        let value = args.next().ok_or("--minutes needs a number")?;
                        minutes = Some(
                            value
                                .parse::<u32>()
                                .ok()
                                .filter(|minutes| (1..=43_200).contains(minutes))
                                .ok_or("--minutes takes 1 to 43200")?,
                        );
                    }
                    "--approve-automatically" => approve_automatically = true,
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            Action::Pair {
                minutes,
                approve_automatically,
            }
        }
        Some(name) if name.starts_with('-') => return Err(format!("unknown option {name}")),
        Some(name) => {
            let payload = match args.next() {
                Some(raw) => serde_json::from_str(&raw)
                    .map_err(|error| format!("arguments must be JSON: {error}"))?,
                None => Value::Object(Default::default()),
            };
            Action::Call(name.to_owned(), payload)
        }
    };
    match args.next() {
        Some(extra) => Err(format!("unexpected argument {extra}")),
        None => Ok((data_root, action)),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let (data_root, action) = match parse(std::env::args().skip(1).collect()) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("ratspeakctl: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let contract = || serde_json::from_str::<Value>(CONTRACT).expect("the contract is JSON");
    match action {
        Action::Usage => print!("{USAGE}"),
        Action::Version => println!("ratspeakctl {}", env!("CARGO_PKG_VERSION")),
        Action::Commands => {
            let contract = contract();
            let names = contract["commands"].as_object().into_iter().flatten();
            names.for_each(|(name, _)| println!("{name}"));
        }
        Action::Help(name) => match describe(&contract(), &name) {
            Some(text) => print!("{text}"),
            None => {
                eprintln!("ratspeakctl: no command {name}; `ratspeakctl commands` lists them");
                return ExitCode::from(2);
            }
        },
        Action::Events | Action::Stop | Action::Pair { .. } | Action::Call(..) => {
            return run(&data_root, action).await;
        }
    }
    ExitCode::SUCCESS
}

async fn run(data_root: &Path, action: Action) -> ExitCode {
    let endpoint = Endpoint::for_data_root(data_root);
    let version = env!("CARGO_PKG_VERSION");
    let (client, mut incoming) =
        match HostClient::connect(&endpoint, ClientKind::Cli, version).await {
            Ok(connected) => connected,
            Err(error) => {
                eprintln!("ratspeakctl: {error}");
                return ExitCode::FAILURE;
            }
        };
    match action {
        Action::Events => {
            if let Err(error) = client.subscribe(None).await {
                eprintln!("ratspeakctl: {error}");
                return ExitCode::FAILURE;
            }
            if relay_events(&mut incoming, &mut std::io::stdout()).await {
                eprintln!("ratspeakctl: the host closed the connection");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Action::Stop => {
            if let Err(error) = client.shutdown_host("ratspeakctl").await {
                eprintln!("ratspeakctl: {error}");
                return ExitCode::FAILURE;
            }
            match tokio::time::timeout(STOP_TIMEOUT, exited(data_root, incoming)).await {
                Ok(Ok(())) => ExitCode::SUCCESS,
                Ok(Err(error)) => {
                    eprintln!("ratspeakctl: {error}");
                    ExitCode::FAILURE
                }
                Err(_) => {
                    eprintln!("ratspeakctl: the host is still stopping after {STOP_TIMEOUT:?}");
                    ExitCode::FAILURE
                }
            }
        }
        Action::Pair {
            minutes,
            approve_automatically,
        } => match pair(&client, &mut incoming, minutes, approve_automatically).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ratspeakctl: {error}");
                ExitCode::FAILURE
            }
        },
        Action::Call(name, payload) => match client.call(&name, payload).await {
            Ok(CallReply::Json(value)) => {
                let text = serde_json::to_string_pretty(&value).unwrap_or_default();
                let _ = writeln!(std::io::stdout(), "{text}");
                ExitCode::SUCCESS
            }
            Ok(CallReply::Binary(bytes)) => {
                let mut stdout = std::io::stdout();
                if stdout.is_terminal() {
                    let _ = writeln!(stdout, "<{} bytes>", bytes.len());
                } else if stdout.write_all(&bytes).is_err() {
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("ratspeakctl: {}: {}", error.code, error.message);
                ExitCode::FAILURE
            }
        },
        Action::Usage | Action::Help(_) | Action::Version | Action::Commands => {
            unreachable!("answered without a host")
        }
    }
}

/// Opens a pairing window, prints its QR code and answers the phones that ask.
async fn pair(
    client: &HostClient,
    incoming: &mut Receiver<Incoming>,
    minutes: Option<u32>,
    approve_automatically: bool,
) -> Result<(), String> {
    client
        .subscribe(None)
        .await
        .map_err(|error| error.to_string())?;
    let mut args = serde_json::Map::new();
    if let Some(minutes) = minutes {
        args.insert("minutes".into(), minutes.into());
    }
    if approve_automatically {
        args.insert("approveAutomatically".into(), true.into());
    }
    let code = call_json(client, "open_bridge_pairing", Value::Object(args)).await?;
    let text = code["text"].as_str().unwrap_or_default();
    let seconds = code["expires_in_seconds"].as_u64().unwrap_or_default();
    print!("{}", qr_text(text)?);
    println!("{text}");
    if approve_automatically {
        println!(
            "Phones that scan this code are paired without asking for {}.",
            duration_text(seconds)
        );
        return Ok(());
    }
    println!(
        "Scan it in Ratspeak Core on an iPhone or iPad: Network, Your devices, Add a device. Open for {}.",
        duration_text(seconds)
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    loop {
        let message = tokio::time::timeout_at(deadline, incoming.recv())
            .await
            .map_err(|_| "the pairing code ran out".to_owned())?;
        let request = match message {
            Some(Incoming::Event(event)) if event.name == "bridge_pair_request" => event.payload,
            Some(Incoming::Closed) | None => return Err("the host closed the connection".into()),
            Some(_) => continue,
        };
        let name = request["name"].as_str().unwrap_or("A phone");
        let comparison = request["comparison_code"].as_str().unwrap_or_default();
        print!("{name} wants to pair. Check that it shows {comparison}. Approve? [y/N] ");
        let _ = std::io::stdout().flush();
        let answer = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).map(|_| line)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let approve = matches!(answer.trim(), "y" | "Y" | "yes" | "Yes");
        call_json(
            client,
            "answer_bridge_pairing",
            serde_json::json!({ "requestId": request["request_id"], "approve": approve }),
        )
        .await?;
        println!("{}", if approve { "Paired." } else { "Refused." });
        return Ok(());
    }
}

async fn call_json(client: &HostClient, name: &str, args: Value) -> Result<Value, String> {
    match client.call(name, args).await {
        Ok(CallReply::Json(value)) => Ok(value),
        Ok(CallReply::Binary(_)) => Err(format!("{name} answered in bytes")),
        Err(error) => Err(format!("{}: {}", error.code, error.message)),
    }
}

/// The QR code in half blocks, light on the terminal's dark, with its quiet zone.
fn qr_text(text: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(text.to_ascii_uppercase().as_bytes())
        .map_err(|error| error.to_string())?;
    Ok(code
        .render::<qrcode::render::unicode::Dense1x2>()
        .dark_color(qrcode::render::unicode::Dense1x2::Light)
        .light_color(qrcode::render::unicode::Dense1x2::Dark)
        .build()
        + "\n")
}

fn duration_text(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match minutes {
        1 => "1 minute".to_owned(),
        m if m < 120 => format!("{m} minutes"),
        m if m < 48 * 60 => format!("{} hours", m / 60),
        m => format!("{} days", m / (24 * 60)),
    }
}

/// Prints events until the connection closes (true) or the output does
/// (false). A resync is a line of its own, never the end.
async fn relay_events(incoming: &mut Receiver<Incoming>, out: &mut impl Write) -> bool {
    while let Some(message) = incoming.recv().await {
        let line = match message {
            Incoming::Event(event) => format!("{} {}", event.name, event.payload),
            Incoming::Resync { reason, .. } => match serde_json::to_value(reason) {
                Ok(Value::String(reason)) => format!("resync {reason}"),
                _ => "resync".to_owned(),
            },
            // The CLI never attaches an audio device.
            Incoming::Stream { .. } => continue,
            Incoming::Closed => break,
        };
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            return false;
        }
    }
    true
}

/// The host closes every connection as it stops, and its profile lock goes
/// only when its process exits.
async fn exited(data_root: &Path, mut incoming: Receiver<Incoming>) -> std::io::Result<()> {
    while !matches!(incoming.recv().await, None | Some(Incoming::Closed)) {}
    while host_running(data_root)? {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// A command's arguments and reply, from the wire contract.
fn describe(contract: &Value, name: &str) -> Option<String> {
    let command = contract["commands"].get(name)?;
    let reply = match &command["reply"] {
        Value::String(kind) => kind.clone(),
        schema => type_name(schema),
    };
    let mut text = format!("{name} -> {reply}\n");
    let args = resolve(contract, &command["args"]);
    if !fields(contract, args, 1, &mut text) {
        text.push_str("  no arguments\n");
    } else {
        // The keys nest as listed, so show one call with every required key.
        let _ = writeln!(
            text,
            "  e.g. ratspeakctl {name} '{}'",
            example(contract, args)
        );
    }
    Some(text)
}

/// An argument object holding each required key, with a placeholder value.
fn example(contract: &Value, schema: &Value) -> Value {
    let required = schema["required"].as_array().cloned().unwrap_or_default();
    let mut object = serde_json::Map::new();
    for key in required.iter().filter_map(Value::as_str) {
        let field = &schema["properties"][key];
        let resolved = resolve(contract, field);
        let value = if resolved["properties"].is_object() {
            example(contract, resolved)
        } else {
            match type_name(field).split(' ').next().unwrap_or_default() {
                "string" => Value::from("…"),
                "integer" | "number" => Value::from(0),
                "boolean" => Value::from(false),
                "array" => Value::Array(Vec::new()),
                _ => Value::from("…"),
            }
        };
        object.insert(key.to_owned(), value);
    }
    Value::Object(object)
}

/// Lists an object's fields, a nested object's one level deep; false if none.
fn fields(contract: &Value, schema: &Value, depth: usize, text: &mut String) -> bool {
    let Some(properties) = schema["properties"]
        .as_object()
        .filter(|map| !map.is_empty())
    else {
        return false;
    };
    let required = schema["required"].as_array().cloned().unwrap_or_default();
    for (key, field) in properties {
        let optional = if required.iter().any(|name| name == key) {
            ""
        } else {
            " (optional)"
        };
        let _ = writeln!(
            text,
            "{:indent$}{key}: {}{optional}",
            "",
            type_name(field),
            indent = depth * 2
        );
        if depth == 1 && field.get("$ref").is_some() {
            fields(contract, resolve(contract, field), depth + 1, text);
        }
    }
    true
}

fn resolve<'a>(contract: &'a Value, schema: &'a Value) -> &'a Value {
    match schema["$ref"]
        .as_str()
        .and_then(|path| path.strip_prefix('#'))
    {
        Some(pointer) => contract.pointer(pointer).unwrap_or(schema),
        None => schema,
    }
}

fn type_name(schema: &Value) -> String {
    if let Some(path) = schema["$ref"].as_str() {
        return path.rsplit('/').next().unwrap_or(path).to_owned();
    }
    match &schema["type"] {
        Value::String(kind) if kind == "array" => {
            format!("array of {}", type_name(&schema["items"]))
        }
        Value::String(kind) => kind.clone(),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | "),
        _ => ["anyOf", "oneOf"]
            .iter()
            .find_map(|key| schema[key].as_array())
            .map(|options| {
                options
                    .iter()
                    .map(type_name)
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_else(|| "any".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratspeak_ipc_client::{EventEnvelope, ResyncReason};
    use serde_json::json;

    fn event(name: &str) -> Incoming {
        Incoming::Event(EventEnvelope {
            epoch: "e".into(),
            seq: 1,
            igen: 1,
            rgen: 1,
            name: name.into(),
            payload: json!({ "n": 1 }),
        })
    }

    #[tokio::test]
    async fn events_go_on_after_a_resync() {
        let (sender, mut incoming) = tokio::sync::mpsc::channel(8);
        for message in [
            event("unread_total"),
            Incoming::Resync {
                epoch: "e".into(),
                igen: 2,
                reason: ResyncReason::Gap,
            },
            event("stats_update"),
            Incoming::Closed,
        ] {
            sender.send(message).await.unwrap();
        }
        let mut out = Vec::new();
        assert!(
            relay_events(&mut incoming, &mut out).await,
            "closed by the host"
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "unread_total {\"n\":1}\nresync gap\nstats_update {\"n\":1}\n"
        );
    }

    #[test]
    fn help_lists_a_commands_arguments_from_the_contract() {
        let contract: Value = serde_json::from_str(CONTRACT).unwrap();
        assert_eq!(
            describe(&contract, "set_diagnostic_log").unwrap(),
            "set_diagnostic_log -> DiagnosticLog\n  enabled: boolean\n  e.g. ratspeakctl set_diagnostic_log '{\"enabled\":false}'\n"
        );
        let nested = describe(&contract, "api_set_foreground").unwrap();
        assert!(
            nested
                .contains("  args: SetForegroundArgs\n    foreground: boolean | null (optional)\n")
        );
        assert!(
            describe(&contract, "api_version")
                .unwrap()
                .ends_with("  no arguments\n")
        );
        // A call shows the nesting its listing implies.
        assert!(
            describe(&contract, "api_create_identity")
                .unwrap()
                .ends_with("  e.g. ratspeakctl api_create_identity '{\"args\":{}}'\n")
        );
        assert!(
            describe(&contract, "send_lxmf_message").unwrap().ends_with(
                "  e.g. ratspeakctl send_lxmf_message '{\"args\":{\"content\":\"…\",\"dest_hash\":\"…\"}}'\n"
            )
        );
        assert!(describe(&contract, "no_such_command").is_none());
    }

    #[test]
    fn arguments_are_parsed_or_refused() {
        let parsed = |args: &[&str]| parse(args.iter().map(|arg| arg.to_string()).collect());
        let Ok((root, Action::Call(name, payload))) = parsed(&[
            "--data-dir",
            "/tmp/p",
            "set_diagnostic_log",
            "{\"enabled\":true}",
        ]) else {
            panic!("a call with arguments");
        };
        assert_eq!(root, PathBuf::from("/tmp/p"));
        assert_eq!(
            (name.as_str(), payload),
            ("set_diagnostic_log", json!({ "enabled": true }))
        );
        assert!(matches!(
            parsed(&["api_version"]),
            Ok((_, Action::Call(_, Value::Object(_))))
        ));
        assert!(parsed(&["api_version", "not json"]).is_err());
        assert!(parsed(&["api_version", "{}", "extra"]).is_err());
        assert!(parsed(&["--data-dir"]).is_err());
        assert!(parsed(&[]).is_err());
        assert!(parsed(&["--verbose"]).is_err());

        assert!(matches!(
            parsed(&["pair", "--minutes", "60", "--approve-automatically"]),
            Ok((
                _,
                Action::Pair {
                    minutes: Some(60),
                    approve_automatically: true
                }
            ))
        ));
        assert!(matches!(
            parsed(&["pair"]),
            Ok((
                _,
                Action::Pair {
                    minutes: None,
                    approve_automatically: false
                }
            ))
        ));
        assert!(parsed(&["pair", "--minutes", "0"]).is_err());
        assert!(parsed(&["pair", "--minutes", "43201"]).is_err());
        assert!(parsed(&["pair", "--minutes"]).is_err());
        assert!(parsed(&["pair", "--later"]).is_err());
    }

    #[test]
    fn the_pairing_qr_prints_in_half_blocks() {
        let qr = qr_text("rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li").unwrap();
        assert!(qr.lines().count() > 10);
        assert!(qr.contains('▀') || qr.contains('▄'));
        assert_eq!(duration_text(300), "5 minutes");
        assert_eq!(duration_text(43_200 * 60), "30 days");
    }
}
