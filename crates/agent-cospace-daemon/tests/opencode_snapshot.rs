use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::collector::{enable_source, scan_once};
use agent_cospace_daemon::import_opencode_session;
use rusqlite::{params, Connection};
use std::fs;
use wake_core::models::AgentId;

#[test]
fn open_database_snapshot_archives_only_the_selected_session() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("opencode.db");
    let db = Connection::open(&source).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    db.execute_batch(
        "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, title TEXT,
           time_created INTEGER, time_updated INTEGER, time_archived INTEGER,
           version TEXT, parent_id TEXT);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, data TEXT,
           time_created INTEGER, time_updated INTEGER);
         CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
           data TEXT);",
    )
    .unwrap();
    for (id, text) in [
        ("selected", "Selected conversation"),
        ("other", "Private other conversation"),
    ] {
        db.execute(
            "INSERT INTO session VALUES (?1,'/tmp/project',?2,1,2,NULL,'1.3.0',NULL)",
            params![id, text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO message VALUES (?1,?2,?3,1,2)",
            params![
                format!("message-{id}"),
                id,
                r#"{"role":"user","time":{"created":1}}"#
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO part VALUES (?1,?2,?3,?4)",
            params![
                format!("part-{id}"),
                format!("message-{id}"),
                id,
                serde_json::json!({"type":"text","text":text}).to_string()
            ],
        )
        .unwrap();
    }
    // Leave a writer transaction open. The online backup must contain the
    // committed rows, and must not see this uncommitted part.
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db.execute(
        "INSERT INTO part VALUES ('uncommitted','message-selected','selected',?1)",
        [r#"{"type":"text","text":"Uncommitted text"}"#],
    )
    .unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let receipt = import_opencode_session(&archive, &source, "selected").unwrap();
    db.execute_batch("ROLLBACK").unwrap();
    drop(db);
    enable_source(&archive, AgentId::Opencode, &source).unwrap();
    let scan = scan_once(&archive).unwrap();
    assert_eq!(scan.discovered_sessions, 2);
    assert_eq!(scan.created_revisions, 1); // other session is newly collected
    assert_eq!(scan.unchanged_sessions, 1); // selected was already imported
    assert_eq!(scan_once(&archive).unwrap().unchanged_sessions, 2);
    fs::remove_file(&source).unwrap();
    let revision = archive.latest(&receipt.source_key).unwrap().unwrap();
    assert_eq!(revision.metadata.trusted_created_at_ms, Some(1));
    let raw: serde_json::Value = serde_json::from_slice(&revision.raw).unwrap();
    assert_eq!(raw["format"], "opencode-sqlite-session-v1");
    for table in ["session", "message", "part"] {
        assert_eq!(raw["tables"][table].as_array().unwrap().len(), 1);
    }
    assert!(!String::from_utf8(revision.raw)
        .unwrap()
        .contains("Private other conversation"));
    let parsed: serde_json::Value = serde_json::from_slice(&revision.parsed).unwrap();
    assert_eq!(parsed["mainline"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["unknown_line_count"], 0);
}
