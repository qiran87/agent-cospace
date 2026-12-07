#![cfg(unix)]

use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::collector::enable_source;
use std::fs;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use wake_core::models::AgentId;

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

struct Collector(Child);

impl Drop for Collector {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn file_change_is_collected_without_waiting_for_periodic_pass() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let archive = ArchiveStore::open(&data).unwrap();
    enable_source(&archive, AgentId::Codex, &root).unwrap();

    let _collector = Collector(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["scan-loop", data.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let first_deadline = Instant::now() + Duration::from_secs(8);
    let key = loop {
        if let Some(key) = archive.source_keys().unwrap().into_iter().next() {
            break key;
        }
        assert!(
            Instant::now() < first_deadline,
            "initial collection timed out"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    // The loop registers watches immediately after its first pass.
    std::thread::sleep(Duration::from_millis(500));
    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(b"{\"type\":\"unknown\",\"payload\":{}}\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if archive.revision_ids(&key).unwrap().len() == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher missed the five-second window"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
