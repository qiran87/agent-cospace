#![cfg(unix)]

use agent_cospace_archive::ArchiveStore;
use agent_cospace_daemon::ipc::{send, socket_path, Request};
use std::fs;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FIXTURE: &[u8] = include_bytes!("../../wake-core/tests/fixtures/codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until_ready(data: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while send(data, &Request::Sources).is_err() {
        assert!(
            Instant::now() < deadline,
            "local daemon did not accept requests"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn isolated_install_keeps_native_and_legacy_wake_roots_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let native_root = home.join(".codex");
    let source = native_root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let wake_legacy = home.join("Library/Application Support/wake");
    let vibex_legacy = home.join("Library/Application Support/vibex");
    fs::create_dir_all(&wake_legacy).unwrap();
    fs::create_dir_all(&vibex_legacy).unwrap();
    fs::write(wake_legacy.join("sentinel"), b"old Wake state").unwrap();
    fs::write(vibex_legacy.join("sentinel"), b"old Vibex state").unwrap();
    let data = temp.path().join("agent-data");
    let cache = temp.path().join("agent-cache");
    let service = Service(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["serve-local", data.to_str().unwrap()])
            .env("HOME", &home)
            .env("CODEX_HOME", &native_root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until_ready(&data);
    assert_eq!(send(&data, &Request::Sources).unwrap().archived_sessions, 0);
    send(
        &data,
        &Request::Enable {
            agent: "codex".into(),
            root: native_root.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    send(&data, &Request::Scan).unwrap();
    assert_eq!(
        send(&data, &Request::ListArchived { offset: 0 })
            .unwrap()
            .archived_sessions,
        1
    );
    assert_eq!(fs::read(&source).unwrap(), FIXTURE);
    assert_eq!(
        fs::read(wake_legacy.join("sentinel")).unwrap(),
        b"old Wake state"
    );
    assert_eq!(
        fs::read(vibex_legacy.join("sentinel")).unwrap(),
        b"old Vibex state"
    );
    assert_eq!(fs::read_dir(&wake_legacy).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&vibex_legacy).unwrap().count(), 1);
    assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(
        fs::metadata(data.join("state.sqlite"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    let archive = ArchiveStore::open(&data).unwrap();
    let mut index = agent_cospace_archive::index::CacheIndex::open(&cache).unwrap();
    assert_eq!(index.rebuild(&archive).unwrap(), 1);
    assert_eq!(
        fs::metadata(&cache).unwrap().permissions().mode() & 0o077,
        0
    );
    assert_eq!(
        fs::metadata(cache.join("index.sqlite"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    assert_eq!(index.search("按钮颜色", 10).unwrap().len(), 1);
    drop(index);
    fs::remove_dir_all(&cache).unwrap();
    let mut rebuilt = agent_cospace_archive::index::CacheIndex::open(&cache).unwrap();
    assert_eq!(rebuilt.rebuild(&archive).unwrap(), 1);
    assert_eq!(rebuilt.search("按钮颜色", 10).unwrap().len(), 1);
    assert_eq!(fs::read(&source).unwrap(), FIXTURE);
    assert_eq!(fs::read_dir(&wake_legacy).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&vibex_legacy).unwrap().count(), 1);
    send(&data, &Request::Shutdown).unwrap();
    drop(service);
}

#[test]
fn local_hide_delete_and_recollect_cross_the_real_daemon_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let start = || {
        Service(
            Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
                .args(["serve-local", data.to_str().unwrap()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let service = start();
    wait_until_ready(&data);
    send(
        &data,
        &Request::Enable {
            agent: "codex".into(),
            root: root.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    send(&data, &Request::Scan).unwrap();
    let key = send(&data, &Request::LocalSessions).unwrap().local_sessions[0]
        .source_key
        .clone();
    let hidden = send(
        &data,
        &Request::LocalHide {
            source_key: key.clone(),
        },
    )
    .unwrap();
    assert_eq!(hidden.local_session_states[0].state, "hidden");
    assert!(send(&data, &Request::ListArchived { offset: 0 })
        .unwrap()
        .archived_metas
        .is_empty());
    assert!(send(
        &data,
        &Request::ReadSession {
            source_key: key.clone()
        }
    )
    .unwrap()
    .parsed_session
    .is_some());
    send(
        &data,
        &Request::LocalUnhide {
            source_key: key.clone(),
        },
    )
    .unwrap();
    assert_eq!(
        send(&data, &Request::ListArchived { offset: 0 })
            .unwrap()
            .archived_metas
            .len(),
        1
    );
    send(
        &data,
        &Request::LocalDelete {
            source_key: key.clone(),
        },
    )
    .unwrap();
    assert!(source.exists());
    assert!(send(
        &data,
        &Request::ReadSession {
            source_key: key.clone()
        }
    )
    .is_err());
    send(&data, &Request::Scan).unwrap();
    assert!(send(&data, &Request::LocalSessions)
        .unwrap()
        .local_sessions
        .is_empty());
    send(&data, &Request::Shutdown).unwrap();
    drop(service);
    let service = start();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if send(&data, &Request::Sources).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&data, &Request::Scan).unwrap();
    assert!(send(&data, &Request::LocalSessions)
        .unwrap()
        .local_sessions
        .is_empty());
    let parked = source.with_extension("parked");
    fs::rename(&source, &parked).unwrap();
    assert!(send(
        &data,
        &Request::LocalRecollect {
            source_key: key.clone()
        }
    )
    .is_err());
    assert!(send(&data, &Request::LocalSessions)
        .unwrap()
        .local_session_states
        .iter()
        .any(|state| state.source_key == key && state.state == "deleted"));
    fs::rename(&parked, &source).unwrap();
    fs::write(&source, b"").unwrap();
    assert!(send(
        &data,
        &Request::LocalRecollect {
            source_key: key.clone()
        }
    )
    .is_err());
    assert!(send(&data, &Request::LocalSessions)
        .unwrap()
        .local_session_states
        .iter()
        .any(|state| state.source_key == key && state.state == "deleted"));
    fs::write(&source, FIXTURE).unwrap();
    send(
        &data,
        &Request::LocalRecollect {
            source_key: key.clone(),
        },
    )
    .unwrap();
    send(&data, &Request::Scan).unwrap();
    assert_eq!(
        send(&data, &Request::LocalSessions)
            .unwrap()
            .local_sessions
            .len(),
        1
    );
    send(&data, &Request::Shutdown).unwrap();
    drop(service);
}

#[test]
fn local_owner_controls_consent_and_persists_archives() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("codex-home");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let service = Service(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["serve-local", data.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until_ready(&data);
    // A broken local client must not take down the only archive owner.
    let mut aborted = UnixStream::connect(socket_path(&data)).unwrap();
    aborted.write_all(b"{\"command\":").unwrap();
    aborted.shutdown(Shutdown::Write).unwrap();
    drop(aborted);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if send(&data, &Request::Sources).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "broken client stopped the daemon"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // A newline completes one request even if the client keeps its write side
    // open while waiting for the response.
    let mut open_writer = UnixStream::connect(socket_path(&data)).unwrap();
    open_writer
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    open_writer
        .write_all(b"{\"command\":\"sources\"}\n")
        .unwrap();
    let mut framed_response = Vec::new();
    open_writer.read_to_end(&mut framed_response).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&framed_response).unwrap()["ok"],
        true
    );
    let archive = ArchiveStore::open(&data).unwrap();
    let before = send(&data, &Request::Sources).unwrap();
    assert!(before.configured.is_empty());
    assert_eq!(before.archived_sessions, 0);
    assert!(archive.source_keys().unwrap().is_empty());

    let second = Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
        .args(["serve-local", data.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!second.status.success(), "second owner must be rejected");
    let competing_import = Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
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
        !competing_import.status.success(),
        "direct import must not bypass the active owner"
    );

    let enabled = send(
        &data,
        &Request::Enable {
            agent: "codex".into(),
            root: root.to_string_lossy().to_string(),
        },
    )
    .unwrap();
    assert!(enabled.detected.iter().any(|source| {
        source.agent == "codex" && source.root == root.canonicalize().unwrap().to_string_lossy()
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while archive.source_keys().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "consent did not wake the collector"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let key = archive.source_keys().unwrap().pop().unwrap();
    let locator = source.canonicalize().unwrap().to_string_lossy().to_string();
    let listed = send(&data, &Request::ListArchived { offset: 0 }).unwrap();
    assert_eq!(listed.archived_metas.len(), 1);
    assert_eq!(listed.archived_metas[0].file_path, locator);
    assert_eq!(listed.archived_metas[0].message_count, 6);
    let preview = send(
        &data,
        &Request::PreviewShare {
            directory: temp.path().to_string_lossy().into_owned(),
        },
    )
    .unwrap()
    .share_preview
    .unwrap();
    assert_eq!(
        preview.candidates.len()
            + preview.unclassified_sessions
            + preview.outside_directory_sessions,
        1
    );
    assert!(preview.entire_session_warning.contains("complete session"));
    assert!(send(&data, &Request::ListArchived { offset: 1 })
        .unwrap()
        .archived_metas
        .is_empty());
    let native_request = Request::ReadNativeSession {
        agent: "codex".into(),
        native_session_id: "55555555-aaaa-bbbb-cccc-000000000005".into(),
        source_locator: locator.clone(),
    };
    assert!(send(&data, &native_request)
        .unwrap()
        .parsed_session
        .is_some());
    assert!(send(
        &data,
        &Request::ReadNativeSession {
            agent: "codex".into(),
            native_session_id: "55555555-aaaa-bbbb-cccc-000000000005".into(),
            source_locator: "/wrong/source.jsonl".into(),
        }
    )
    .is_err());
    let read = send(
        &data,
        &Request::ReadSession {
            source_key: key.clone(),
        },
    )
    .unwrap();
    assert!(read
        .parsed_session
        .as_ref()
        .and_then(|json| json.get("mainline"))
        .is_some());
    let disabled = send(
        &data,
        &Request::Disable {
            agent: "codex".into(),
            root: root.to_string_lossy().to_string(),
        },
    )
    .unwrap();
    assert_eq!(disabled.configured.len(), 1);
    assert!(!disabled.configured[0].enabled);
    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(b"{\"type\":\"unknown\",\"payload\":{}}\n")
        .unwrap();
    send(&data, &Request::Scan).unwrap();
    assert_eq!(archive.revision_ids(&key).unwrap().len(), 1);
    fs::remove_file(&source).unwrap();
    assert!(send(&data, &native_request)
        .unwrap()
        .parsed_session
        .is_some());
    assert!(send(
        &data,
        &Request::ReadSession {
            source_key: key.clone()
        }
    )
    .unwrap()
    .parsed_session
    .is_some());
    drop(service);

    // A fresh owner sees the saved pause state and the durable revision.
    let restarted = Service(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["serve-local", data.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(response) = send(&data, &Request::Sources) {
            assert!(!response.configured[0].enabled);
            assert_eq!(response.archived_sessions, 1);
            break;
        }
        assert!(Instant::now() < deadline, "local owner did not restart");
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&data, &Request::Shutdown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while socket_path(&data).exists() {
        assert!(
            Instant::now() < deadline,
            "shutdown left the local socket active"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(restarted);
}

#[test]
fn long_data_path_uses_short_owner_runtime_socket() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("d".repeat(100));
    let socket = socket_path(&data);
    assert!(socket.to_string_lossy().starts_with("/tmp/agent-cospace-"));
    assert!(socket.as_os_str().len() < 100);
    let service = Service(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["serve-local", data.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until_ready(&data);
    assert_eq!(
        fs::metadata(socket.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(send(&data, &Request::Sources)
        .unwrap()
        .configured
        .is_empty());
    send(&data, &Request::Shutdown).unwrap();
    drop(service);
}

#[test]
fn start_detected_requires_consent_and_archives_only_after_it() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root = home.join(".codex");
    let source = root.join("sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, FIXTURE).unwrap();
    let data = temp.path().join("data");
    let service = Service(
        Command::new(env!("CARGO_BIN_EXE_agent-cospace-archive"))
            .args(["serve-local", data.to_str().unwrap()])
            .env("HOME", &home)
            .env("CODEX_HOME", &root)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until_ready(&data);
    let archive = ArchiveStore::open(&data).unwrap();
    let before = send(&data, &Request::Sources).unwrap();
    assert!(before.configured.is_empty());
    assert_eq!(before.archived_sessions, 0);
    assert!(before
        .detected
        .iter()
        .any(|candidate| candidate.agent == "codex"));
    send(&data, &Request::Scan).unwrap();
    assert!(archive.source_keys().unwrap().is_empty());

    let after = send(&data, &Request::StartDetected).unwrap();
    assert!(after
        .configured
        .iter()
        .any(|source| source.agent == "codex" && source.enabled));
    let deadline = Instant::now() + Duration::from_secs(5);
    while archive.source_keys().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "consent did not trigger collection"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(archive.source_keys().unwrap().len(), 1);
    drop(service);
}
