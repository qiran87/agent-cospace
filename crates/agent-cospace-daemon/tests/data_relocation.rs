use agent_cospace_archive::{ArchiveMetadata, ArchiveStore, CompanyConnection, LocalShareBinding};
use agent_cospace_daemon::relocation::selected_root;
use std::path::Path;
use std::process::Command;

#[test]
fn interrupted_relocation_keeps_old_root_and_success_preserves_pending_queue() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old-data");
    let cancelled = temp.path().join("interrupted-target");
    let moved = temp.path().join("moved-data");
    let config = temp.path().join("config/data-root.json");
    let working = temp.path().join("project");
    std::fs::create_dir(&working).unwrap();
    let source = temp.path().join("native.jsonl");
    std::fs::write(&source, b"native source remains").unwrap();
    let archive = ArchiveStore::open(&old).unwrap();
    let metadata = ArchiveMetadata {
        source_key: "codex:relocation".into(),
        agent: "codex".into(),
        native_session_id: "relocation".into(),
        title: "Relocation".into(),
        initial_working_directory: Some(working.to_string_lossy().into_owned()),
        source_locator: source.to_string_lossy().into_owned(),
        parser_version: "test".into(),
        trusted_created_at_ms: None,
    };
    archive
        .commit(&metadata, b"raw before move", b"{\"mainline\":[]}", 1)
        .unwrap();
    let connection = CompanyConnection {
        server_url: "https://company.example".into(),
        server_instance_id: "server".into(),
        restore_epoch: "epoch".into(),
        username: "user".into(),
        user_id: "user-1".into(),
        device_id: "device-1".into(),
        credential_ref: "keychain-reference".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    archive.save_company_connection(&connection).unwrap();
    archive
        .save_company_binding(
            &LocalShareBinding {
                binding_id: "binding-1".into(),
                server_instance_id: "server".into(),
                restore_epoch: "epoch".into(),
                user_id: "user-1".into(),
                device_id: "device-1".into(),
                project_id: "project-1".into(),
                local_directory: working.to_string_lossy().into_owned(),
                history_mode: "all".into(),
                state: "active".into(),
                generation: 1,
                confirmed_at_ms: 1,
            },
            &[],
        )
        .unwrap();
    assert_eq!(archive.company_upload_status().unwrap().len(), 1);
    let queued = archive.company_upload_status().unwrap().remove(0);
    archive
        .mark_company_upload_error(
            &queued.binding_id,
            &queued.source_key,
            &queued.revision_id,
            "HTTP 507 insufficient_storage",
            false,
        )
        .unwrap();
    let queued = archive.company_upload_status().unwrap().remove(0);
    assert_eq!(queued.state, "pending");
    assert_eq!(queued.attempts, 1);
    assert!(queued.last_error.unwrap().contains("507"));
    drop(archive);
    let binary = env!("CARGO_BIN_EXE_agent-cospace-archive");
    let interrupted = Command::new(binary)
        .arg("relocate-data")
        .arg(&old)
        .arg(&cancelled)
        .arg(&config)
        .env("AGENT_COSPACE_TEST_RELOCATE_EXIT_AT", "marked")
        .status()
        .unwrap();
    assert_eq!(interrupted.code(), Some(91));
    assert_eq!(selected_root(&config, &old).unwrap(), old);
    assert!(ArchiveStore::open(&cancelled).is_err());
    let intact = ArchiveStore::open(&old).unwrap();
    assert_eq!(
        intact.latest("codex:relocation").unwrap().unwrap().raw,
        b"raw before move"
    );
    assert_eq!(intact.company_upload_status().unwrap()[0].state, "pending");
    drop(intact);
    let finished = Command::new(binary)
        .arg("relocate-data")
        .arg(&old)
        .arg(&moved)
        .arg(&config)
        .status()
        .unwrap();
    assert!(finished.success());
    assert_eq!(
        selected_root(&config, Path::new("/unused"))
            .unwrap()
            .canonicalize()
            .unwrap(),
        moved.canonicalize().unwrap()
    );
    assert!(ArchiveStore::open(&old).is_err());
    assert!(ArchiveStore::open(&cancelled).is_err());
    let restored = ArchiveStore::open(&moved).unwrap();
    assert_eq!(
        restored.latest("codex:relocation").unwrap().unwrap().raw,
        b"raw before move"
    );
    assert_eq!(restored.company_connection().unwrap(), Some(connection));
    assert_eq!(
        restored.company_upload_status().unwrap()[0].state,
        "pending"
    );
    assert!(source.exists());
    // Wake dispatches this operation on a relatively small background stack.
    let final_root = temp.path().join("moved-from-small-stack");
    let moved_again = moved.clone();
    let config_again = config.clone();
    let final_again = final_root.clone();
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            agent_cospace_daemon::relocation::relocate_data(
                &moved_again,
                &final_again,
                &config_again,
            )
        })
        .unwrap()
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(
        ArchiveStore::open(&final_root)
            .unwrap()
            .company_upload_status()
            .unwrap()[0]
            .state,
        "pending"
    );
    let revision = ArchiveStore::open(&final_root)
        .unwrap()
        .latest("codex:relocation")
        .unwrap()
        .unwrap();
    let destination = temp.path().join("interrupted-export");
    let checks = std::cell::Cell::new(0);
    let denied = agent_cospace_daemon::export::export_dataset_revisions(
        &[revision],
        "codex:relocation",
        &destination,
        Some(&final_root),
        false,
        &|| {
            checks.set(checks.get() + 1);
            if checks.get() >= 3 {
                anyhow::bail!("simulated interruption");
            }
            Ok(())
        },
    );
    assert!(denied.is_err());
    assert!(!destination.exists());
    assert!(!std::fs::read_dir(temp.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".agent-cospace-dataset-")
    }));
    let sqlite = rusqlite::Connection::open(final_root.join("state.sqlite")).unwrap();
    sqlite
        .execute(
            "UPDATE archive_meta SET value='999' WHERE key='layout_version'",
            [],
        )
        .unwrap();
    drop(sqlite);
    assert!(ArchiveStore::open(&final_root)
        .err()
        .unwrap()
        .to_string()
        .contains("unsupported archive layout"));
    let sqlite = rusqlite::Connection::open(final_root.join("state.sqlite")).unwrap();
    let version: String = sqlite
        .query_row(
            "SELECT value FROM archive_meta WHERE key='layout_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "999");
}
