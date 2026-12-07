use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::export::export_dev;
use agent_cospace_daemon::import_file;
use std::fs;
use std::io::Write;
use wake_core::models::AgentId;

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

#[test]
fn half_written_codex_event_waits_for_completion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let tail_start = b"{\"type\":\"unknown\"";
    let tail_end = b",\"payload\":{}}\n";
    let mut input = FIXTURE.to_vec();
    input.extend_from_slice(tail_start);
    fs::write(&source, &input).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let first = import_file(&archive, AgentId::Codex, &root, &source).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_slice(&archive.latest(&first.source_key).unwrap().unwrap().parsed)
            .unwrap();
    assert_eq!(parsed["attachment_diagnostics"]["unavailable"], 1);
    assert_eq!(parsed["attachment_diagnostics"]["oversized"], 0);
    assert_eq!(
        archive.latest(&first.source_key).unwrap().unwrap().raw,
        FIXTURE
    );
    assert_eq!(first.source_seq, 1);
    assert!(
        !import_file(&archive, AgentId::Codex, &root, &source)
            .unwrap()
            .created
    );

    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(tail_end)
        .unwrap();
    let second = import_file(&archive, AgentId::Codex, &root, &source).unwrap();
    assert!(second.created);
    assert_eq!(second.source_seq, 2);
    let parsed: serde_json::Value =
        serde_json::from_slice(&archive.latest(&second.source_key).unwrap().unwrap().parsed)
            .unwrap();
    assert_eq!(parsed["unknown_line_count"], 1);
    assert_eq!(
        archive.latest(&second.source_key).unwrap().unwrap().raw,
        [FIXTURE, tail_start, tail_end].concat()
    );
    assert_eq!(archive.revision_ids(&second.source_key).unwrap().len(), 2);
    fs::remove_file(&source).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_slice(&archive.latest(&second.source_key).unwrap().unwrap().parsed)
            .unwrap();
    let meta: wake_core::models::SessionMeta =
        serde_json::from_value(parsed["session_meta"].clone()).unwrap();
    let markdown = agent_cospace_daemon::export::markdown_from_parsed(&parsed, &meta).unwrap();
    assert!(markdown.contains("取的是 accent，应该走 primary"));
    assert!(markdown.contains("这个按钮颜色不对"));
    let mut hostile = parsed.clone();
    hostile["mainline"][0]["text"] =
        serde_json::json!("~~~\n<script>alert(1)</script>\n# forged heading");
    let escaped = agent_cospace_daemon::export::markdown_from_parsed(&hostile, &meta).unwrap();
    assert!(escaped.contains("~~~~text\n~~~\n<script>alert(1)</script>\n# forged heading\n~~~~"));
    let output = temp.path().join("exported");
    export_dev(&archive, &second.source_key, &output, true).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "development-archive-copy-v1");
    assert_eq!(manifest["revision_count"], 2);
    assert_eq!(
        fs::read(output.join("revision-000001/raw.bin")).unwrap(),
        FIXTURE
    );
    assert_eq!(
        fs::read(output.join("revision-000002/raw.bin")).unwrap(),
        [FIXTURE, tail_start, tail_end].concat()
    );
    assert!(export_dev(&archive, &second.source_key, &output, false).is_err());
    assert!(export_dev(
        &archive,
        &second.source_key,
        &archive.data_root().join("exported"),
        false
    )
    .is_err());
    let dataset = temp.path().join("dataset");
    agent_cospace_daemon::export::export_dataset_draft(
        &archive,
        &second.source_key,
        &dataset,
        true,
    )
    .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(dataset.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "agent-cospace-dataset-draft-v1");
    assert_eq!(manifest["lineage_granularity"], "revision_snapshot");
    assert_eq!(manifest["revision_count"], 2);
    let latest = dataset.join("revision-000002");
    assert_eq!(
        fs::read(latest.join("raw.bin")).unwrap(),
        [FIXTURE, tail_start, tail_end].concat()
    );
    let messages = fs::read_to_string(latest.join("messages.jsonl")).unwrap();
    let rows = messages
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert!(rows
        .iter()
        .any(|row| row["role"] == "unknown" && row["native_order_known"] == false));
    assert!(rows.iter().any(|row| row["text"]
        .as_str()
        .is_some_and(|text| text.contains("这个按钮颜色不对"))));
    let turns = fs::read_to_string(latest.join("turns.jsonl")).unwrap();
    let turn: serde_json::Value = serde_json::from_str(turns.lines().next().unwrap()).unwrap();
    assert_eq!(turn["final_response_detection"], "unknown");
    assert!(turn["final_response_message_ids"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!turn["candidate_response_message_ids"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(latest.join("conversation.md").is_file());
    assert!(agent_cospace_daemon::export::export_dataset_draft(
        &archive,
        &second.source_key,
        &dataset,
        false
    )
    .is_err());
}
