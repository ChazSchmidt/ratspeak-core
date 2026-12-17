//! Wrong PINs, counted by a real `ratspeakd` on disk: killing the host gives no
//! new tries, from three left the refusal warns, and the tenth in a row erases
//! the identity as removing it does. A right PIN starts the count over.

use std::path::Path;

use ratspeak_ipc_client::{CallReply, ClientKind, ErrorBody, HostClient};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
mod hosts;
use hosts::{CALL, SETUP, call, connect, daemon, set_up};

const PIN: &str = "right-pin-1";
const WRONG: &str = "wrong-pin-1";
const ERASED: &str =
    "Too many wrong PINs, so this identity was erased. Its recovery phrase restores it.";

fn quiet_root() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config"),
        "[reticulum]\nenable_transport = False\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n",
    )
    .unwrap();
    root
}

async fn refused(client: &HostClient, name: &str, payload: Value) -> ErrorBody {
    match timeout(CALL, client.call(name, payload)).await {
        Ok(Err(error)) => error,
        Ok(Ok(CallReply::Json(value))) => panic!("{name} answered {value}"),
        Ok(Ok(CallReply::Binary(_))) => panic!("{name} answered in bytes"),
        Err(_) => panic!("{name} did not answer within {CALL:?}"),
    }
}

async fn reveal(client: &HostClient, hash: &str, passcode: &str) -> ErrorBody {
    refused(
        client,
        "reveal_identity_mnemonic",
        json!({ "args": { "hash": hash, "passcode": passcode } }),
    )
    .await
}

async fn unlock(client: &HostClient, secret: &str) -> Result<Value, ErrorBody> {
    match timeout(
        CALL,
        client.call("unlock_identity", json!({ "secret": secret })),
    )
    .await
    {
        Ok(Ok(CallReply::Json(value))) => Ok(value),
        Ok(Ok(CallReply::Binary(_))) => panic!("unlock answered in bytes"),
        Ok(Err(error)) => Err(error),
        Err(_) => panic!("unlock did not answer within {CALL:?}"),
    }
}

/// A protected identity with a phrase, active and unlocked; its hash.
async fn protected_identity(client: &HostClient) -> String {
    set_up(client, "Sam").await;
    let hash = call(client, "api_identity", json!({})).await["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        client,
        "set_identity_passcode",
        json!({ "args": { "hash": hash, "passcode": PIN } }),
    )
    .await;
    hash
}

/// A fresh host on `root` after a kill, once its identity waits for the PIN.
async fn restarted(root: &Path) -> (hosts::Daemon, HostClient) {
    let host = daemon(root);
    let (client, _events) = connect(root, ClientKind::NetworkApp).await;
    let deadline = Instant::now() + SETUP;
    loop {
        let progress = call(&client, "api_startup_progress", json!({})).await;
        if progress["stage"] == "hw_locked" {
            return (host, client);
        }
        assert!(Instant::now() < deadline, "never locked: {progress}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

fn plain_refusal(error: &ErrorBody) {
    assert_eq!(error.code, "unauthorized", "{}", error.message);
    assert_eq!(error.message, "Incorrect PIN");
    assert_eq!(error.tries_left, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_pins_outlive_a_killed_host_and_the_tenth_erases_the_identity() {
    let root = quiet_root();
    let host = daemon(root.path());
    let (client, _events) = connect(root.path(), ClientKind::NetworkApp).await;
    let hash = protected_identity(&client).await;
    for _ in 0..6 {
        plain_refusal(&reveal(&client, &hash, WRONG).await);
    }

    // SIGKILL, as a crash or a force quit: the count is on disk already.
    drop(host);
    let (host, client) = restarted(root.path()).await;
    let first = unlock(&client, WRONG).await.unwrap();
    assert_eq!(first["ok"], false);
    assert_eq!(first["remaining"], 3, "{first}");
    assert_eq!(
        first["error"],
        "Incorrect PIN. 3 tries left before this identity is erased. Its recovery phrase restores it."
    );

    drop(host);
    let (_host, client) = restarted(root.path()).await;
    assert_eq!(unlock(&client, WRONG).await.unwrap()["remaining"], 2);
    let last = unlock(&client, WRONG).await.unwrap();
    assert_eq!(last["remaining"], 1);
    assert_eq!(
        last["error"],
        "Incorrect PIN. 1 try left before this identity is erased. Its recovery phrase restores it."
    );

    let erased = unlock(&client, WRONG).await.unwrap_err();
    assert_eq!(erased.code, "identity_erased", "{}", erased.message);
    assert_eq!(erased.message, ERASED);
    let identities = call(&client, "api_list_identities", json!({})).await;
    assert_eq!(identities, json!([]), "{identities}");
    let progress = call(&client, "api_startup_progress", json!({})).await;
    assert_eq!(progress["stage"], "ready", "{progress}");
    assert!(
        !root
            .path()
            .join(".ratspeak/identities")
            .join(&hash)
            .exists(),
        "the identity's folder goes with it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_right_pin_starts_over_and_an_erase_hands_over_to_the_next_identity() {
    let root = quiet_root();
    let _host = daemon(root.path());
    let (client, _events) = connect(root.path(), ClientKind::NetworkApp).await;
    let hash = protected_identity(&client).await;
    let other = call(
        &client,
        "api_create_identity",
        json!({ "args": { "nickname": "Kit" } }),
    )
    .await["hash"]
        .as_str()
        .unwrap()
        .to_owned();

    for _ in 0..6 {
        plain_refusal(&reveal(&client, &hash, WRONG).await);
    }
    let warned = reveal(&client, &hash, WRONG).await;
    assert_eq!(warned.tries_left, Some(3), "{}", warned.message);
    call(
        &client,
        "reveal_identity_mnemonic",
        json!({ "args": { "hash": hash, "passcode": PIN } }),
    )
    .await;
    plain_refusal(&reveal(&client, &hash, WRONG).await);

    // Every PIN entry counts: a key export and changing the PIN too.
    let exported = refused(
        &client,
        "api_export_identity_reticulum_base64",
        json!({ "hashHex": hash, "passcode": WRONG }),
    )
    .await;
    plain_refusal(&exported);
    for _ in 0..7 {
        let changed = refused(
            &client,
            "set_identity_passcode",
            json!({ "args": { "hash": hash, "passcode": "new-pin-1", "current": WRONG } }),
        )
        .await;
        assert_eq!(changed.code, "unauthorized", "{}", changed.message);
    }
    let erased = reveal(&client, &hash, WRONG).await;
    assert_eq!(erased.code, "identity_erased", "{}", erased.message);
    let active = call(&client, "api_identity", json!({})).await;
    assert_eq!(active["hash"], other, "{active}");
    let identities = call(&client, "api_list_identities", json!({})).await;
    assert_eq!(identities.as_array().unwrap().len(), 1, "{identities}");
}
