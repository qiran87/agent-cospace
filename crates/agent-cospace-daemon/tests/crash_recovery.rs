use agent_cospace_archive::ArchiveStore;
use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

#[test]
fn kill_after_objects_before_catalog_commit_leaves_no_false_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let marker = temp.path().join("objects-written");
    let client = env!("CARGO_BIN_EXE_agent-cospace-archive");
    let mut child = Command::new(client)
        .args([
            "import",
            data.to_str().unwrap(),
            "codex",
            root.to_str().unwrap(),
            source.to_str().unwrap(),
        ])
        .env("AGENT_COSPACE_TEST_PAUSE_BEFORE_COMMIT", &marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "import did not reach the commit boundary"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "import exited before the boundary"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();

    let archive = ArchiveStore::open(&data).unwrap();
    assert!(archive.source_keys().unwrap().is_empty());
    assert!(archive.cleanup_orphan_objects(Duration::ZERO).unwrap() > 0);
    let result = Command::new(client)
        .args([
            "import",
            data.to_str().unwrap(),
            "codex",
            root.to_str().unwrap(),
            source.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "retry failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(archive.source_keys().unwrap().len(), 1);
    let key = archive.source_keys().unwrap().pop().unwrap();
    assert_eq!(archive.revision_ids(&key).unwrap().len(), 1);
    assert!(archive.latest(&key).unwrap().is_some());
    assert_eq!(archive.cleanup_orphan_objects(Duration::ZERO).unwrap(), 0);
    assert!(archive.latest(&key).unwrap().is_some());
}
