use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::import_file;
use std::fs;
use wake_core::models::AgentId;

#[test]
fn archived_workbuddy_child_transcript_survives_source_removal() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wake-core/tests/fixtures/codebuddy/projects/Users-fixture-src-wakefx");
    let root = temp.path().join("workbuddy/projects");
    let project = root.join("Users-fixture-src-wakefx");
    let name = "cb000001-aaaa-bbbb-cccc-000000000001";
    let source = project.join(format!("{name}.jsonl"));
    let child = project.join(name).join("subagents/agent-deadbeef.jsonl");
    fs::create_dir_all(child.parent().unwrap()).unwrap();
    fs::copy(fixture.join(format!("{name}.jsonl")), &source).unwrap();
    fs::copy(
        fixture.join(name).join("subagents/agent-deadbeef.jsonl"),
        &child,
    )
    .unwrap();
    fs::copy(
        fixture.join(format!("{name}.meta.json")),
        project.join(format!("{name}.meta.json")),
    )
    .unwrap();

    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let receipt = import_file(&archive, AgentId::Workbuddy, &root, &source).unwrap();
    fs::remove_dir_all(temp.path().join("workbuddy")).unwrap();

    let revision = archive.latest(&receipt.source_key).unwrap().unwrap();
    let body: serde_json::Value = serde_json::from_slice(&revision.parsed).unwrap();
    assert!(body["mainline"].as_array().unwrap().len() > 0);
    assert!(body["sidechains"].as_array().unwrap().len() > 0);
    assert!(
        body["sidechain_messages"]["agent-deadbeef"]
            .as_array()
            .unwrap()
            .len()
            > 0
    );
}
