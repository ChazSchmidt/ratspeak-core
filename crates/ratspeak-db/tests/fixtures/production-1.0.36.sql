-- A profile as production Ratspeak v1.0.36 (schema 46) writes it: its own init_schema
-- and save functions, then sqlite3 .dump. Two identities (Ada active), one
-- contact, an inbound message and a Markdown reply, a reaction, a setting.
/* WARNING: Script requires that SQLITE_DBCONFIG_DEFENSIVE be disabled */
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE schema_version (
    version INTEGER NOT NULL
);
INSERT INTO schema_version VALUES(46);
CREATE TABLE identities (
    hash TEXT PRIMARY KEY,
    lxmf_hash TEXT,
    nickname TEXT DEFAULT '',
    display_name TEXT DEFAULT '',
    status TEXT NOT NULL DEFAULT '',
    created_at REAL NOT NULL,
    last_used REAL,
    is_active INTEGER DEFAULT 0,
    propagation_node TEXT DEFAULT '',
    propagation_enabled INTEGER DEFAULT 0,
    propagation_mode TEXT NOT NULL DEFAULT 'auto',
    propagation_auto_favor_static INTEGER NOT NULL DEFAULT 1
);
INSERT INTO identities VALUES('a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1','a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2','Ada','Ada','',1793407442.750368118,1793407442.75051403,1,'',0,'auto',1);
INSERT INTO identities VALUES('b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1','b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2','Bea','Bea','',1793407442.750439883,0.0,0,'',0,'auto',1);
CREATE TABLE contacts (
    dest_hash TEXT NOT NULL,
    identity_id TEXT DEFAULT '',
    display_name TEXT,
    identity_pubkey TEXT,
    first_seen REAL,
    last_seen REAL,
    trust TEXT DEFAULT 'pending',
    notes TEXT DEFAULT '',
    UNIQUE(dest_hash, identity_id)
);
INSERT INTO contacts VALUES('c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3','a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1','Cy',NULL,1793407442.750554085,1793407442.750554085,'trusted','');
CREATE TABLE messages (
    id TEXT NOT NULL,
    source TEXT NOT NULL,
    destination TEXT NOT NULL,
    content TEXT DEFAULT '',
    title TEXT DEFAULT '',
    timestamp REAL NOT NULL,
    state TEXT DEFAULT 'unknown',
    direction TEXT DEFAULT 'outbound',
    rtt_ms REAL,
    hops INTEGER,
    path TEXT,
    identity_id TEXT NOT NULL DEFAULT '',
    attachment_name TEXT DEFAULT '',
    attachment_stored_name TEXT DEFAULT '',
    image_name TEXT DEFAULT '',
    image_stored_name TEXT DEFAULT '',
    reply_to_id TEXT DEFAULT '',
    reply_to_preview TEXT DEFAULT '',
    game_id TEXT DEFAULT '',
    game_action TEXT DEFAULT '',
    game_move_san TEXT DEFAULT '',
    delivery_method TEXT,
    audio_mode INTEGER CHECK (audio_mode IS NULL OR audio_mode BETWEEN 0 AND 255),
    audio_stored_name TEXT NOT NULL DEFAULT '',
    renderer INTEGER CHECK (renderer IS NULL OR renderer BETWEEN 0 AND 255),
    PRIMARY KEY (id, identity_id)
);
INSERT INTO messages VALUES('m1','c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3','a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2','hello from 1.0.36','',1761800000.0,'delivered','inbound',NULL,NULL,NULL,'a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1','','','','','','','','','','direct',NULL,'',NULL);
INSERT INTO messages VALUES('m2','a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2','c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3','**markdown** reply','',1761800060.0,'delivered','outbound',NULL,NULL,NULL,'a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1','','','','','m1','hello from 1.0.36','','','','opportunistic',NULL,'',2);
CREATE TABLE hidden_conversations (
    dest_hash TEXT NOT NULL,
    identity_id TEXT NOT NULL DEFAULT '',
    hidden_at REAL,
    PRIMARY KEY (dest_hash, identity_id)
);
CREATE TABLE blocked_contacts (
    dest_hash TEXT NOT NULL,
    identity_id TEXT NOT NULL DEFAULT '',
    display_name TEXT DEFAULT '',
    blocked_at REAL,
    PRIMARY KEY (dest_hash, identity_id)
);
CREATE TABLE pending_blackholes (
    dest_hash       TEXT NOT NULL,
    identity_id     TEXT NOT NULL DEFAULT '',
    reason_label    TEXT DEFAULT NULL,
    ttl_seconds     REAL DEFAULT NULL,
    queued_at       REAL NOT NULL,
    PRIMARY KEY (dest_hash, identity_id)
);
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT
);
INSERT INTO settings VALUES('auto_announce_interval','1800');
CREATE TABLE connection_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    name TEXT DEFAULT '',
    last_used REAL NOT NULL,
    times_used INTEGER DEFAULT 1,
    UNIQUE(host, port)
);
PRAGMA writable_schema=ON;
INSERT INTO sqlite_schema(type,name,tbl_name,rootpage,sql)VALUES('table','messages_fts','messages_fts',0,'CREATE VIRTUAL TABLE messages_fts USING fts5(
    content, title, id UNINDEXED, identity_id UNINDEXED,
    content=''messages'', content_rowid=''rowid''
)');
CREATE TABLE IF NOT EXISTS 'messages_fts_data'(id INTEGER PRIMARY KEY, block BLOB);
INSERT INTO messages_fts_data VALUES(1,X'0207000000');
INSERT INTO messages_fts_data VALUES(10,X'000000000102020002010101020101');
INSERT INTO messages_fts_data VALUES(137438953473,X'0000002a02303001020501013101020401023336010206010466726f6d010203010568656c6c6f0102020406060709');
INSERT INTO messages_fts_data VALUES(274877906945,X'0000001b09306d61726b646f776e02020201057265706c79020203040d');
CREATE TABLE IF NOT EXISTS 'messages_fts_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID;
INSERT INTO messages_fts_idx VALUES(1,X'',2);
INSERT INTO messages_fts_idx VALUES(2,X'',2);
CREATE TABLE IF NOT EXISTS 'messages_fts_docsize'(id INTEGER PRIMARY KEY, sz BLOB);
INSERT INTO messages_fts_docsize VALUES(1,X'05000000');
INSERT INTO messages_fts_docsize VALUES(2,X'02000000');
CREATE TABLE IF NOT EXISTS 'messages_fts_config'(k PRIMARY KEY, v) WITHOUT ROWID;
INSERT INTO messages_fts_config VALUES('version',4);
CREATE TABLE reactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    emoji TEXT NOT NULL,
    timestamp REAL NOT NULL,
    identity_id TEXT DEFAULT '',
    UNIQUE(message_id, sender, emoji, identity_id)
);
INSERT INTO reactions VALUES(1,'m1','a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2','👍',1793407442.751079083,'a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1');
CREATE TABLE games (
    game_id TEXT NOT NULL,
    game TEXT NOT NULL,
    contact_hash TEXT NOT NULL,
    identity_id TEXT DEFAULT '',
    challenger TEXT NOT NULL,
    state TEXT DEFAULT '',
    status TEXT DEFAULT 'pending',
    winner TEXT DEFAULT '',
    turn TEXT DEFAULT '',
    first_turn TEXT DEFAULT '',
    move_count INTEGER DEFAULT 0,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL,
    PRIMARY KEY (game_id, identity_id)
);
CREATE TABLE app_sessions (
    session_id    TEXT NOT NULL,
    identity_id   TEXT NOT NULL DEFAULT '',
    app_id        TEXT NOT NULL,
    app_version   INTEGER NOT NULL DEFAULT 1,
    contact_hash  TEXT NOT NULL,
    initiator     TEXT NOT NULL DEFAULT '',
    status        TEXT NOT NULL DEFAULT 'pending',
    metadata      TEXT NOT NULL DEFAULT '{}',
    unread        INTEGER NOT NULL DEFAULT 0,
    created_at    REAL NOT NULL DEFAULT 0,
    updated_at    REAL NOT NULL DEFAULT 0,
    last_action_at REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, identity_id)
);
CREATE TABLE app_actions (
    session_id    TEXT NOT NULL,
    identity_id   TEXT NOT NULL DEFAULT '',
    action_num    INTEGER NOT NULL,
    command       TEXT NOT NULL,
    payload_json  TEXT NOT NULL DEFAULT '{}',
    sender        TEXT NOT NULL,
    timestamp     REAL NOT NULL DEFAULT 0,
    -- Packed LRGP envelope, populated for outbound actions so the manual
    -- "Resend last move" path can re-transmit without re-dispatching.
    envelope_mp   BLOB,
    UNIQUE (session_id, identity_id, action_num)
);
CREATE TABLE identity_activity (
    dest_hash      TEXT PRIMARY KEY,
    identity_hash  TEXT NOT NULL DEFAULT '',
    last_seen      REAL NOT NULL,
    first_seen     REAL NOT NULL,
    announce_count INTEGER NOT NULL DEFAULT 1,
    display_name   TEXT NOT NULL DEFAULT '',
    status         TEXT NOT NULL DEFAULT '',
    last_interface TEXT NOT NULL DEFAULT '',
    services       TEXT NOT NULL DEFAULT '',
    lxmf_compression_support TEXT NOT NULL DEFAULT ''
);
CREATE TABLE channel_hubs (
    identity_id       TEXT NOT NULL,
    destination_hash  TEXT NOT NULL,
    label             TEXT NOT NULL DEFAULT '',
    nickname          TEXT NOT NULL DEFAULT '',
    added_at           REAL NOT NULL,
    last_connected    REAL NOT NULL DEFAULT 0,
    desired_connected INTEGER NOT NULL DEFAULT 0
        CHECK (desired_connected IN (0, 1)),
    PRIMARY KEY (identity_id, destination_hash),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE channel_rooms (
    identity_id          TEXT NOT NULL,
    hub_destination_hash TEXT NOT NULL,
    room_name            TEXT NOT NULL,
    added_at              REAL NOT NULL,
    last_joined           REAL NOT NULL DEFAULT 0,
    desired_joined        INTEGER NOT NULL DEFAULT 0
        CHECK (desired_joined IN (0, 1)),
    join_key_required     INTEGER NOT NULL DEFAULT 0
        CHECK (join_key_required IN (0, 1)),
    PRIMARY KEY (identity_id, hub_destination_hash, room_name),
    FOREIGN KEY (identity_id, hub_destination_hash)
        REFERENCES channel_hubs(identity_id, destination_hash) ON DELETE CASCADE
);
CREATE TABLE channel_room_secrets (
    identity_id          TEXT NOT NULL,
    hub_destination_hash TEXT NOT NULL,
    room_name            TEXT NOT NULL,
    seal_scheme          TEXT NOT NULL,
    seal_version         INTEGER NOT NULL CHECK (seal_version > 0),
    ciphertext           BLOB NOT NULL CHECK (length(ciphertext) > 0),
    updated_at           REAL NOT NULL,
    PRIMARY KEY (identity_id, hub_destination_hash, room_name),
    FOREIGN KEY (identity_id, hub_destination_hash, room_name)
        REFERENCES channel_rooms(identity_id, hub_destination_hash, room_name)
        ON DELETE CASCADE
);
CREATE TABLE channel_hub_rooms (
    identity_id      TEXT NOT NULL,
    room_name        TEXT NOT NULL,
    topic            TEXT NOT NULL DEFAULT '',
    key_salt         TEXT NOT NULL DEFAULT '',
    key_mac          TEXT NOT NULL DEFAULT '',
    key_pepper_id    TEXT NOT NULL DEFAULT '',
    moderated        INTEGER NOT NULL DEFAULT 0,
    invite_only      INTEGER NOT NULL DEFAULT 0,
    topic_ops_only   INTEGER NOT NULL DEFAULT 0,
    no_outside_msgs  INTEGER NOT NULL DEFAULT 0,
    private          INTEGER NOT NULL DEFAULT 0,
    created_at       REAL NOT NULL,
    last_used        REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (identity_id, room_name),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE channel_hub_grants (
    identity_id  TEXT NOT NULL,
    room_name    TEXT NOT NULL,
    kind         TEXT NOT NULL,
    subject      TEXT NOT NULL,
    granted_at   REAL NOT NULL,
    expires_at   REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (identity_id, room_name, kind, subject),
    FOREIGN KEY (identity_id, room_name)
        REFERENCES channel_hub_rooms(identity_id, room_name) ON DELETE CASCADE
);
CREATE TABLE channel_hub_klines (
    identity_id  TEXT NOT NULL,
    subject      TEXT NOT NULL,
    banned_at    REAL NOT NULL,
    PRIMARY KEY (identity_id, subject),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE lxmf_inbound_effects (
 identity_id TEXT NOT NULL, message_id BLOB NOT NULL CHECK(length(message_id)=32),
 stored_wire_hash BLOB NOT NULL CHECK(length(stored_wire_hash)=32),
 archive_path TEXT NOT NULL, media_manifest TEXT NOT NULL DEFAULT '[]', game_reference TEXT, game_identity TEXT, game_session TEXT, effect_kind TEXT NOT NULL,
 committed_at INTEGER NOT NULL, PRIMARY KEY(identity_id,message_id)
);
CREATE TABLE lxmf_inbound_receipts (
 identity_id TEXT NOT NULL, transient_id BLOB NOT NULL CHECK(length(transient_id)=32),
 node_hash BLOB NOT NULL CHECK(length(node_hash)=16),
 message_id BLOB NOT NULL CHECK(length(message_id)=32),
 received_wire_hash BLOB NOT NULL CHECK(length(received_wire_hash)=32),
 stored_message_wire_hash BLOB CHECK(stored_message_wire_hash IS NULL OR length(stored_message_wire_hash)=32),
 disposition TEXT NOT NULL CHECK(disposition IN ('committed','duplicate','policy_discard','user_deleted')),
 committed_at INTEGER NOT NULL, expires_at INTEGER,
 PRIMARY KEY(identity_id,transient_id)
);
CREATE TABLE lxmf_user_deleted (
 identity_id TEXT NOT NULL, message_id BLOB NOT NULL CHECK(length(message_id)=32),
 deleted_at INTEGER NOT NULL, PRIMARY KEY(identity_id,message_id)
);
CREATE TABLE lxmf_download_suppression (
 identity_id TEXT NOT NULL, node_hash BLOB NOT NULL CHECK(length(node_hash)=16),
 transient_id BLOB NOT NULL CHECK(length(transient_id)=32),
 record BLOB NOT NULL CHECK(length(record)<=512), expires_at INTEGER NOT NULL,
 PRIMARY KEY(identity_id,node_hash,transient_id)
);
CREATE TABLE lxmf_admission_barrier (
 singleton INTEGER PRIMARY KEY CHECK(singleton=1), nonce BLOB NOT NULL CHECK(length(nonce)=32)
);
CREATE TABLE lxmf_deleted_artifacts (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 identity_id TEXT NOT NULL CHECK(length(CAST(identity_id AS BLOB))<=128),
 kind TEXT NOT NULL CHECK(kind IN ('media','archive')),
 path TEXT NOT NULL CHECK(length(CAST(path AS BLOB))<=4096),
 UNIQUE(identity_id,kind,path)
);
CREATE TABLE lxmf_admission_epochs (
 identity_id TEXT PRIMARY KEY, storage_revision INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE conversation_voice_formats (
    identity_id TEXT NOT NULL,
    dest_hash TEXT NOT NULL CHECK (length(dest_hash) = 32),
    audio_mode INTEGER NOT NULL CHECK (audio_mode IN (3, 16)),
    PRIMARY KEY(identity_id, dest_hash)
);
CREATE TABLE channel_history (
    sequence             INTEGER PRIMARY KEY AUTOINCREMENT,
    identity_id          TEXT NOT NULL,
    hub_destination_hash TEXT NOT NULL,
    room_name            TEXT NOT NULL,
    event_id             TEXT NOT NULL,
    kind                 TEXT NOT NULL
        CHECK (kind IN ('message', 'notice', 'action', 'join', 'part', 'error', 'system')),
    timestamp_ms          INTEGER NOT NULL CHECK (timestamp_ms >= 0),
    recorded_at_ms        INTEGER NOT NULL CHECK (recorded_at_ms >= 0),
    source_hash           TEXT,
    nickname              TEXT,
    text                  TEXT NOT NULL,
    ours                  INTEGER NOT NULL CHECK (ours IN (0, 1)),
    mentioned             INTEGER NOT NULL DEFAULT 0 CHECK (mentioned IN (0, 1)),
    UNIQUE (identity_id, hub_destination_hash, room_name, event_id),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE channel_room_state (
    identity_id          TEXT NOT NULL,
    hub_destination_hash TEXT NOT NULL,
    room_name            TEXT NOT NULL,
    last_read_sequence   INTEGER NOT NULL DEFAULT 0 CHECK (last_read_sequence >= 0),
    notification_level   TEXT NOT NULL DEFAULT 'mentions'
        CHECK (notification_level IN ('all', 'mentions', 'mute')),
    topic                TEXT NOT NULL DEFAULT ''
        CHECK (length(CAST(topic AS BLOB)) <= 512),
    updated_at_ms        INTEGER NOT NULL CHECK (updated_at_ms >= 0),
    PRIMARY KEY (identity_id, hub_destination_hash, room_name),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE channel_participant_observations (
    identity_id              TEXT NOT NULL,
    hub_destination_hash     TEXT NOT NULL,
    room_name                TEXT NOT NULL,
    participant_identity_hash TEXT NOT NULL,
    nickname                 TEXT,
    last_observed_at_ms      INTEGER NOT NULL CHECK (last_observed_at_ms >= 0),
    PRIMARY KEY (
        identity_id, hub_destination_hash, room_name, participant_identity_hash
    ),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
CREATE TABLE channel_history_room_usage (
    identity_id          TEXT NOT NULL,
    hub_destination_hash TEXT NOT NULL,
    room_name            TEXT NOT NULL,
    event_count          INTEGER NOT NULL CHECK (event_count >= 0),
    payload_bytes        INTEGER NOT NULL CHECK (payload_bytes >= 0),
    PRIMARY KEY (identity_id, hub_destination_hash, room_name),
    FOREIGN KEY (identity_id) REFERENCES identities(hash) ON DELETE CASCADE
);
INSERT INTO sqlite_sequence VALUES('reactions',1);
CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, content, title, id, identity_id)
    VALUES (new.rowid, new.content, new.title, new.id, new.identity_id);
END;
CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content, title, id, identity_id)
    VALUES ('delete', old.rowid, old.content, old.title, old.id, old.identity_id);
END;
CREATE TRIGGER messages_au AFTER UPDATE OF content, title ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content, title, id, identity_id)
    VALUES ('delete', old.rowid, old.content, old.title, old.id, old.identity_id);
    INSERT INTO messages_fts(rowid, content, title, id, identity_id)
    VALUES (new.rowid, new.content, new.title, new.id, new.identity_id);
END;
CREATE TRIGGER channel_history_usage_after_insert
AFTER INSERT ON channel_history
BEGIN
    INSERT INTO channel_history_room_usage (
        identity_id, hub_destination_hash, room_name, event_count, payload_bytes
    ) VALUES (
        NEW.identity_id,
        NEW.hub_destination_hash,
        NEW.room_name,
        1,
        128
            + length(CAST(NEW.identity_id AS BLOB))
            + length(CAST(NEW.hub_destination_hash AS BLOB))
            + length(CAST(NEW.room_name AS BLOB))
            + length(CAST(NEW.event_id AS BLOB))
            + length(CAST(NEW.kind AS BLOB))
            + length(CAST(COALESCE(NEW.source_hash, '') AS BLOB))
            + length(CAST(COALESCE(NEW.nickname, '') AS BLOB))
            + length(CAST(NEW.text AS BLOB))
    )
    ON CONFLICT (identity_id, hub_destination_hash, room_name)
    DO UPDATE SET
        event_count = event_count + 1,
        payload_bytes = payload_bytes + excluded.payload_bytes;
END;
CREATE TRIGGER channel_history_usage_after_delete
AFTER DELETE ON channel_history
BEGIN
    UPDATE channel_history_room_usage
    SET
        event_count = event_count - 1,
        payload_bytes = payload_bytes - (
            128
                + length(CAST(OLD.identity_id AS BLOB))
                + length(CAST(OLD.hub_destination_hash AS BLOB))
                + length(CAST(OLD.room_name AS BLOB))
                + length(CAST(OLD.event_id AS BLOB))
                + length(CAST(OLD.kind AS BLOB))
                + length(CAST(COALESCE(OLD.source_hash, '') AS BLOB))
                + length(CAST(COALESCE(OLD.nickname, '') AS BLOB))
                + length(CAST(OLD.text AS BLOB))
        )
    WHERE identity_id = OLD.identity_id
      AND hub_destination_hash = OLD.hub_destination_hash
      AND room_name = OLD.room_name;

    DELETE FROM channel_history_room_usage
    WHERE identity_id = OLD.identity_id
      AND hub_destination_hash = OLD.hub_destination_hash
      AND room_name = OLD.room_name
      AND event_count = 0;
END;
CREATE INDEX idx_messages_dest ON messages(destination);
CREATE INDEX idx_messages_source ON messages(source);
CREATE INDEX idx_messages_timestamp ON messages(timestamp);
CREATE INDEX idx_messages_identity ON messages(identity_id);
CREATE INDEX idx_messages_identity_ts ON messages(identity_id, timestamp DESC);
CREATE INDEX idx_messages_unread ON messages(identity_id, direction, state, source);
CREATE INDEX idx_contacts_dest_identity ON contacts(dest_hash, identity_id);
CREATE INDEX idx_messages_identity_state ON messages(identity_id, state);
CREATE INDEX idx_messages_source_identity ON messages(source, identity_id, timestamp ASC);
CREATE INDEX idx_messages_dest_identity ON messages(destination, identity_id, timestamp ASC);
CREATE INDEX idx_pending_blackholes_dest ON pending_blackholes(dest_hash);
CREATE INDEX idx_pending_blackholes_identity ON pending_blackholes(identity_id);
CREATE INDEX idx_reactions_msg ON reactions(message_id);
CREATE INDEX idx_games_contact ON games(contact_hash, identity_id);
CREATE INDEX idx_games_status ON games(status);
CREATE INDEX idx_app_sessions_contact ON app_sessions(contact_hash, identity_id);
CREATE INDEX idx_app_sessions_status ON app_sessions(status);
CREATE INDEX idx_app_sessions_app ON app_sessions(app_id);
CREATE INDEX idx_identity_activity_last_seen ON identity_activity(last_seen);
CREATE INDEX idx_identity_activity_identity_hash
    ON identity_activity(identity_hash) WHERE identity_hash <> '';
CREATE INDEX idx_channel_hubs_identity_recent
    ON channel_hubs(identity_id, last_connected DESC);
CREATE UNIQUE INDEX idx_channel_hubs_identity_desired
    ON channel_hubs(identity_id) WHERE desired_connected = 1;
CREATE INDEX idx_channel_rooms_identity_hub
    ON channel_rooms(identity_id, hub_destination_hash, room_name);
CREATE INDEX idx_contacts_identity ON contacts(identity_id);
CREATE INDEX idx_contacts_identity_name ON contacts(identity_id, display_name);
CREATE INDEX idx_blocked_identity ON blocked_contacts(identity_id);
CREATE INDEX idx_identities_active ON identities(is_active) WHERE is_active = 1;
CREATE INDEX lxmf_receipts_message ON lxmf_inbound_receipts(identity_id,message_id);
CREATE INDEX idx_channel_history_room_sequence
    ON channel_history(
        identity_id, hub_destination_hash, room_name, sequence DESC
    );
CREATE INDEX idx_channel_history_identity_sequence
    ON channel_history(identity_id, sequence DESC);
CREATE INDEX idx_channel_history_identity_unread
    ON channel_history(identity_id, ours, sequence);
CREATE INDEX idx_channel_history_recorded_at
    ON channel_history(recorded_at_ms);
CREATE INDEX idx_channel_participant_observations_room_recent
    ON channel_participant_observations(
        identity_id, hub_destination_hash, room_name, last_observed_at_ms DESC
    );
CREATE INDEX idx_channel_participant_observations_age
    ON channel_participant_observations(last_observed_at_ms);
PRAGMA writable_schema=OFF;
COMMIT;
