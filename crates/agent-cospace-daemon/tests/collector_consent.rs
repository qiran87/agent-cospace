use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::collector::{disable_source, enable_source, scan_once};
use std::fs;
use std::io::Write;
use wake_core::models::AgentId;

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

#[test]
fn consent_pause_and_resume_control_native_reads_without_losing_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let archive = ArchiveStore::open(&data).unwrap();

    // Opening the archive and running a pass before consent cannot import.
    assert_eq!(scan_once(&archive).unwrap().enabled_sources, 0);
    assert!(archive.source_keys().unwrap().is_empty());

    enable_source(&archive, AgentId::Codex, &root).unwrap();
    let bad_db = temp.path().join("opencode.db");
    fs::write(&bad_db, b"not a SQLite database").unwrap();
    enable_source(&archive, AgentId::Opencode, &bad_db).unwrap();
    let first = scan_once(&archive).unwrap();
    assert_eq!((first.created_revisions, first.failed_sessions), (1, 0));
    assert_eq!(first.failed_sources, 1);
    let issues = archive.collection_issues().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].agent, "opencode");
    assert_eq!(issues[0].code, "source_error");
    assert!(!issues[0].detail.is_empty());
    disable_source(&archive, AgentId::Opencode, &bad_db).unwrap();
    let key = archive.source_keys().unwrap().pop().unwrap();
    drop(archive);
    let archive = ArchiveStore::open(&data).unwrap();
    assert_eq!(archive.collection_issues().unwrap().len(), 1);
    assert_eq!(scan_once(&archive).unwrap().unchanged_sessions, 1);

    disable_source(&archive, AgentId::Codex, &root).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(b"{\"type\":\"unknown\",\"payload\":{}}\n")
        .unwrap();
    assert_eq!(scan_once(&archive).unwrap().enabled_sources, 0);
    assert_eq!(archive.revision_ids(&key).unwrap().len(), 1);

    enable_source(&archive, AgentId::Codex, &root).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 1);
    assert_eq!(archive.revision_ids(&key).unwrap().len(), 2);
    fs::remove_file(source).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 0);
    assert!(archive.latest(&key).unwrap().is_some());
    fs::remove_dir_all(&root).unwrap();
    disable_source(&archive, AgentId::Codex, &root).unwrap();
    assert_eq!(scan_once(&archive).unwrap().enabled_sources, 0);
}

#[test]
fn an_empty_tool_home_can_be_enabled_before_its_first_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("new-codex-home");
    fs::create_dir_all(&root).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    enable_source(&archive, AgentId::Codex, &root).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 0);
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 1);
}
