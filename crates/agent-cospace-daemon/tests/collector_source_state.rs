use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::collector::{enable_source, scan_once};
use std::fs;
use wake_core::models::AgentId;

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

#[test]
fn missing_and_empty_native_file_keep_the_last_archive_and_recover() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    enable_source(&archive, AgentId::Codex, &root).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 1);
    let key = archive.source_keys().unwrap().pop().unwrap();
    let first = archive.latest(&key).unwrap().unwrap().receipt.revision_id;

    fs::remove_file(&source).unwrap();
    assert_eq!(scan_once(&archive).unwrap().failed_sessions, 0);
    let issues = archive.collection_issues().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].code, "source_unavailable");
    assert_eq!(
        archive.latest(&key).unwrap().unwrap().receipt.revision_id,
        first
    );

    fs::write(&source, b"").unwrap();
    let truncated = scan_once(&archive).unwrap();
    assert_eq!(truncated.created_revisions, 0);
    assert_eq!(truncated.failed_sessions, 1);
    assert_eq!(
        archive.latest(&key).unwrap().unwrap().receipt.revision_id,
        first
    );
    let issues = archive.collection_issues().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].code, "source_truncated");

    let rewritten = String::from_utf8(FIXTURE.to_vec())
        .unwrap()
        .replace("这个按钮颜色不对", "这个按钮颜色已改");
    fs::write(&source, rewritten).unwrap();
    assert_eq!(scan_once(&archive).unwrap().created_revisions, 1);
    assert!(archive.collection_issues().unwrap().is_empty());
    assert_eq!(archive.revision_ids(&key).unwrap().len(), 2);
    assert_eq!(archive.revision(&first).unwrap().unwrap().raw, FIXTURE);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o000)).unwrap();
        let report = scan_once(&archive).unwrap();
        assert!(report.failed_sessions + report.failed_sources > 0);
        assert!(archive
            .collection_issues()
            .unwrap()
            .iter()
            .any(|issue| issue.code == "missing_permission"));
        assert_eq!(archive.revision_ids(&key).unwrap().len(), 2);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
        scan_once(&archive).unwrap();
        assert!(archive.collection_issues().unwrap().is_empty());
    }
}
