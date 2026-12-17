//! Ratspeak Core's host adopts a profile production Ratspeak 1.0.36 left
//! behind and serves it in place: the apps see its identities and
//! conversations over IPC.
use std::time::Duration;

use ratspeak_host::host::Host;
use ratspeak_ipc_client::{CallReply, ClientKind, HostClient};
use serde_json::{Value, json};

const ADA: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const BEA: &str = "b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1";
const PEER: &str = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";

async fn json(client: &HostClient, name: &str, payload: Value) -> Value {
    match client.call(name, payload).await.unwrap() {
        CallReply::Json(value) => value,
        CallReply::Binary(_) => panic!("{name} replied with bytes"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_serves_a_production_1_0_36_profile_in_place() {
    let root = tempfile::tempdir().unwrap();
    {
        let pool = ratspeak_db::init_pool(root.path()).unwrap();
        pool.get()
            .unwrap()
            .execute_batch(include_str!(
                "../../ratspeak-db/tests/fixtures/production-1.0.36.sql"
            ))
            .unwrap();
    }

    let host = Host::start_with_options(
        root.path().to_path_buf(),
        "test",
        ratspeak_host::HostLimits::desktop(),
        ratspeak_host::HostOptions {
            adopt_legacy: true,
            ..ratspeak_host::HostOptions::at(ratspeak_ipc::Endpoint::for_data_root(root.path()))
        },
    )
    .await
    .unwrap();
    let (client, _events) = HostClient::connect(host.endpoint(), ClientKind::NetworkApp, "test")
        .await
        .unwrap();

    let identities = json(&client, "api_list_identities", Value::Null).await;
    let mut hashes: Vec<&str> = identities
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|identity| identity["hash"].as_str())
        .collect();
    hashes.sort_unstable();
    assert_eq!(hashes, [ADA, BEA]);
    let active = json(&client, "api_identity", Value::Null).await;
    assert_eq!(active["hash"], ADA, "{active}");
    assert_eq!(active["nickname"], "Ada");

    let conversations = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let reply = client.call("api_lxmf_conversations", json!({})).await;
            if let Ok(CallReply::Json(value)) = reply {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("conversations");
    assert!(conversations.to_string().contains(PEER), "{conversations}");

    host.stop().await;
}
