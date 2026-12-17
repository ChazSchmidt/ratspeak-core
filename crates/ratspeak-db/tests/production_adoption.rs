//! A profile production Ratspeak 1.0.36 left behind is adopted in place: schema 46
//! goes through the split's identity-scoped outbox and discovery schema to the 2.x
//! space in one step, and everything it wrote reads back.
use ratspeak_db::{self as db, DbPool};

const ADA: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const BEA: &str = "b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1";
const PEER: &str = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
const HEARD: &str = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";

/// The fixture written where production keeps its database.
fn production_profile(root: &std::path::Path) {
    let dir = root.join(".ratspeak");
    std::fs::create_dir_all(&dir).unwrap();
    let conn = rusqlite::Connection::open(dir.join("ratspeak.db")).unwrap();
    conn.execute_batch(include_str!("fixtures/production-1.0.36.sql"))
        .unwrap();
}

fn version(pool: &DbPool) -> i64 {
    pool.get()
        .unwrap()
        .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_production_1_0_36_profile_migrates_in_place_and_reads_back() {
    let root = tempfile::tempdir().unwrap();
    production_profile(root.path());

    let pool = db::init_pool(root.path()).unwrap();
    assert_eq!(version(&pool), 46, "the fixture is production's schema");
    // Production's peer cache and server history are shared by its identities.
    pool.get()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO identity_activity (dest_hash, last_seen, first_seen, display_name, services)
             VALUES ('{PEER}', 5.0, 1.0, 'Cy', 'lxmf.delivery'),
                    ('{HEARD}', 5.0, 1.0, 'Stranger', 'lxmf.delivery');
             INSERT INTO connection_history (host, port, name, last_used)
             VALUES ('hub.example', 4242, 'Hub', 1.0);"
        ))
        .unwrap();
    drop(pool);
    let record = db::adoption::adopt(root.path(), &mut |_| {})
        .unwrap()
        .expect("adopted");
    assert_eq!(record.from_schema, 46);
    let pool = db::init_pool(root.path()).unwrap();
    db::init_schema(&pool).unwrap();
    assert_eq!(version(&pool), db::adoption::FIRST_2X_SCHEMA);

    let active = db::get_active_identity(&pool)
        .unwrap()
        .expect("Ada stays active");
    assert_eq!(active.hash, ADA);
    let mut all: Vec<_> = db::get_all_identities(&pool)
        .into_iter()
        .map(|identity| (identity.hash, identity.nickname))
        .collect();
    all.sort();
    assert_eq!(
        all,
        [(ADA.into(), "Ada".into()), (BEA.into(), "Bea".into())]
    );

    // Each identity keeps only the peers its own data names.
    assert_eq!(db::get_peers_by_hashes(&pool, &[PEER.into()], ADA).len(), 1);
    assert!(db::get_peers_by_hashes(&pool, &[PEER.into()], BEA).is_empty());
    assert!(db::get_peers_by_hashes(&pool, &[HEARD.into()], ADA).is_empty());
    assert!(db::get_connection_history(&pool, ADA, 10).is_empty());
    assert!(db::has_unassigned_connection_history(&pool));

    let contact = db::get_contact(&pool, PEER, ADA).expect("Ada's contact");
    assert_eq!(contact.display_name.as_deref(), Some("Cy"));
    assert_eq!(contact.trust, "trusted");

    let messages = db::get_conversation(&pool, PEER, ADA, 50);
    let read: Vec<_> = messages
        .iter()
        .map(|message| {
            (
                message.id.as_str(),
                message.content.as_str(),
                message.renderer,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("m1", "hello from 1.0.36", None),
            ("m2", "**markdown** reply", Some(2))
        ]
    );
    assert!(
        messages
            .iter()
            .all(|message| message.client_msg_id.is_none())
    );
    assert_eq!(messages[1].reply_to_id, "m1");
    assert_eq!(db::get_reactions_for_message(&pool, "m1", ADA).len(), 1);
    assert_eq!(
        db::get_setting(&pool, "auto_announce_interval").as_deref(),
        Some("1800")
    );

    let outbox: i64 = pool
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM lxmf_outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(outbox, 0, "the outbox starts empty");
}
