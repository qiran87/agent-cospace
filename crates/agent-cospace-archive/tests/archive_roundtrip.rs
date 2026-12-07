use agent_cospace_archive::index::CacheIndex;
use agent_cospace_archive::{
    ArchiveMetadata, ArchiveStore, CompanyConnection, LocalShareBinding, PushIdentity,
};

fn metadata(source: &std::path::Path) -> ArchiveMetadata {
    ArchiveMetadata {
        source_key: "codex:session-1".into(),
        agent: "codex".into(),
        native_session_id: "session-1".into(),
        title: "First title".into(),
        initial_working_directory: Some("/work/app".into()),
        source_locator: source.to_string_lossy().into_owned(),
        parser_version: "test-1".into(),
        trusted_created_at_ms: None,
    }
}

#[test]
fn low_free_space_preserves_committed_revision_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("archive");
    let source = dir.path().join("native.jsonl");
    let first = {
        let store = ArchiveStore::open(&data).unwrap();
        store
            .commit(&metadata(&source), b"first", b"first parsed", 1)
            .unwrap()
    };
    let blocked = ArchiveStore::open_with_min_free_bytes(&data, u64::MAX).unwrap();
    let error = blocked
        .commit(&metadata(&source), b"second", b"second parsed", 2)
        .unwrap_err();
    assert!(
        error.to_string().contains("free-space reserve"),
        "{error:#}"
    );
    let latest = blocked.latest("codex:session-1").unwrap().unwrap();
    assert_eq!(latest.receipt.revision_id, first.revision_id);
    assert_eq!(latest.raw, b"first");
    drop(blocked);
    let store = ArchiveStore::open(&data).unwrap();
    let retried = store
        .commit(&metadata(&source), b"second", b"second parsed", 3)
        .unwrap();
    assert_ne!(retried.revision_id, first.revision_id);
    assert_eq!(
        store.latest("codex:session-1").unwrap().unwrap().raw,
        b"second"
    );
}

#[test]
fn hiding_and_local_deletion_preserve_native_source_and_require_explicit_recollection() {
    let dir = tempfile::tempdir().unwrap();
    let native = dir.path().join("native.jsonl");
    std::fs::write(&native, b"native source stays here").unwrap();
    let data = dir.path().join("archive");
    let store = ArchiveStore::open(&data).unwrap();
    store
        .commit(&metadata(&native), b"raw", b"parsed", 1)
        .unwrap();
    store.hide_local_session("codex:session-1").unwrap();
    assert!(store.visible_source_keys().unwrap().is_empty());
    assert!(store.latest("codex:session-1").unwrap().is_some());
    store.unhide_local_session("codex:session-1").unwrap();
    assert_eq!(store.visible_source_keys().unwrap(), ["codex:session-1"]);
    store.delete_local_session("codex:session-1").unwrap();
    assert!(native.exists());
    assert!(store.latest("codex:session-1").unwrap().is_none());
    assert!(store.local_session_deleted("codex:session-1").unwrap());
    assert!(store
        .commit(&metadata(&native), b"raw", b"parsed", 2)
        .is_err());
    drop(store);
    let store = ArchiveStore::open(&data).unwrap();
    assert!(store.local_session_deleted("codex:session-1").unwrap());
    store.recollect_local_session("codex:session-1").unwrap();
    assert!(
        store
            .commit(&metadata(&native), b"raw", b"parsed", 3)
            .unwrap()
            .created
    );
    assert_eq!(store.visible_source_keys().unwrap(), ["codex:session-1"]);
}

#[test]
fn source_deletion_restart_and_revision_history() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("native.jsonl");
    std::fs::write(&source, b"{\"message\":\"first\"}\n").unwrap();
    let data = dir.path().join("my-archive");
    let original = std::fs::read(&source).unwrap();
    let first = {
        let store = ArchiveStore::open(&data).unwrap();
        let receipt = store
            .commit(&metadata(&source), &original, b"[{\"text\":\"first\"}]", 1)
            .unwrap();
        assert!(receipt.created);
        assert!(
            !store
                .commit(&metadata(&source), &original, b"[{\"text\":\"first\"}]", 2)
                .unwrap()
                .created
        );
        receipt
    };
    std::fs::remove_file(&source).unwrap();
    let store = ArchiveStore::open(&data).unwrap();
    let restored = store.latest("codex:session-1").unwrap().unwrap();
    assert_eq!(restored.raw, original);
    assert_eq!(restored.parsed, b"[{\"text\":\"first\"}]");
    assert_eq!(restored.receipt.revision_id, first.revision_id);

    let second = store
        .commit(
            &metadata(&source),
            b"{\"message\":\"second\"}\n",
            b"[{\"text\":\"second\"}]",
            3,
        )
        .unwrap();
    assert_ne!(second.revision_id, first.revision_id);
    assert_eq!(
        store.latest("codex:session-1").unwrap().unwrap().parsed,
        b"[{\"text\":\"second\"}]"
    );
    assert_eq!(store.revision_ids("codex:session-1").unwrap().len(), 2);
    assert_eq!(
        store.revision(&first.revision_id).unwrap().unwrap().raw,
        original
    );
    let mut renamed = metadata(&source);
    renamed.title = "Updated title".into();
    let third = store
        .commit(
            &renamed,
            b"{\"message\":\"second\"}\n",
            b"[{\"text\":\"second\"}]",
            4,
        )
        .unwrap();
    assert!(third.created);
    assert_eq!(
        store
            .latest("codex:session-1")
            .unwrap()
            .unwrap()
            .metadata
            .title,
        "Updated title"
    );
}

#[test]
fn corrupt_object_is_never_returned_as_a_complete_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let store = ArchiveStore::open(dir.path()).unwrap();
    let source = dir.path().join("native.jsonl");
    store
        .commit(&metadata(&source), b"raw", b"parsed", 1)
        .unwrap();
    let objects = dir.path().join("archive/objects/sha256");
    fn files(path: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut paths = Vec::new();
    files(&objects, &mut paths);
    std::fs::write(&paths[0], b"corrupt").unwrap();
    assert!(store.latest("codex:session-1").is_err());
}

#[test]
fn large_raw_record_is_split_and_reassembled() {
    let dir = tempfile::tempdir().unwrap();
    let store = ArchiveStore::open(dir.path()).unwrap();
    let source = dir.path().join("native.jsonl");
    let raw = vec![b'x'; 4 * 1024 * 1024 + 17];
    store.commit(&metadata(&source), &raw, b"[]", 1).unwrap();
    assert_eq!(store.latest("codex:session-1").unwrap().unwrap().raw, raw);
}

#[cfg(unix)]
#[test]
fn data_root_symlink_is_rejected_without_touching_target() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("outside");
    std::fs::create_dir(&target).unwrap();
    let link = dir.path().join("data-link");
    symlink(&target, &link).unwrap();
    assert!(ArchiveStore::open(&link).is_err());
    assert!(!target.join("state.sqlite").exists());
}

#[test]
fn search_index_rebuilds_from_archive_after_cache_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    let source = dir.path().join("deleted-native.jsonl");
    let project_dir = dir.path().join("project");
    std::fs::create_dir(&project_dir).unwrap();
    let project_dir = project_dir.canonicalize().unwrap();
    let store = ArchiveStore::open(&data).unwrap();
    store
        .set_collection_source("codex", "/missing/native/root", true)
        .unwrap();
    let profile = CompanyConnection {
        server_url: "https://example.invalid".into(),
        server_instance_id: "instance-1".into(),
        restore_epoch: "epoch-1".into(),
        username: "publisher".into(),
        user_id: "user-1".into(),
        device_id: "device-1".into(),
        credential_ref: "keychain-reference".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    store.save_company_connection(&profile).unwrap();
    let mut first_meta = metadata(&source);
    first_meta.initial_working_directory = Some(project_dir.to_string_lossy().into_owned());
    store
        .commit(
            &first_meta,
            b"native source is gone",
            br#"{"mainline":[{"text":"unique searchable phrase"}]}"#,
            1,
        )
        .unwrap();
    let mut second_meta = first_meta.clone();
    second_meta.source_key = "codex:session-2".into();
    second_meta.native_session_id = "session-2".into();
    second_meta.title = "Second title".into();
    let confirmed = store
        .commit(&second_meta, b"second raw", b"second parsed", 2)
        .unwrap();
    let binding = LocalShareBinding {
        binding_id: "binding-1".into(),
        server_instance_id: profile.server_instance_id.clone(),
        restore_epoch: profile.restore_epoch.clone(),
        user_id: profile.user_id.clone(),
        device_id: profile.device_id.clone(),
        project_id: "project-1".into(),
        local_directory: project_dir.to_string_lossy().into_owned(),
        history_mode: "all".into(),
        state: "active".into(),
        generation: 1,
        confirmed_at_ms: 1,
    };
    store
        .save_company_binding(&binding, &[first_meta.source_key.clone()])
        .unwrap();
    store
        .mark_company_upload_confirmed(
            &binding.binding_id,
            &second_meta.source_key,
            &confirmed.revision_id,
        )
        .unwrap();
    let pending = store
        .commit(&second_meta, b"second changed", b"second parsed changed", 3)
        .unwrap();
    {
        let mut index = CacheIndex::open(&cache).unwrap();
        assert_eq!(index.rebuild(&store).unwrap(), 2);
        assert_eq!(index.search("unique searchable", 10).unwrap().len(), 1);
    }
    std::fs::write(cache.join("index.sqlite"), b"corrupt index").unwrap();
    assert!(CacheIndex::open(&cache).is_err());
    drop(store);
    std::fs::remove_dir_all(&cache).unwrap();
    let store = ArchiveStore::open(&data).unwrap();
    let mut index = CacheIndex::open(&cache).unwrap();
    assert_eq!(index.rebuild(&store).unwrap(), 2);
    assert_eq!(index.search("unique searchable", 10).unwrap().len(), 1);
    assert!(!source.exists());
    assert_eq!(
        store.latest(&first_meta.source_key).unwrap().unwrap().raw,
        b"native source is gone"
    );
    assert_eq!(store.company_connection().unwrap().unwrap(), profile);
    assert_eq!(
        store
            .known_company_device("instance-1", "publisher")
            .unwrap()
            .as_deref(),
        Some("device-1")
    );
    assert!(store
        .collection_source_enabled("codex", "/missing/native/root")
        .unwrap());
    assert_eq!(store.company_bindings().unwrap(), [binding]);
    assert_eq!(
        store.company_exclusions().unwrap()[0].source_key,
        first_meta.source_key
    );
    let uploads = store.company_upload_status().unwrap();
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0].state, "pending");
    assert_eq!(uploads[0].revision_id, pending.revision_id);
    assert_eq!(
        uploads[0].last_confirmed_revision_id.as_deref(),
        Some(confirmed.revision_id.as_str())
    );
}

#[test]
fn revision_sequence_is_monotonic_when_content_returns_to_an_older_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = ArchiveStore::open(dir.path().join("data")).unwrap();
    let source = dir.path().join("native.jsonl");
    let meta = metadata(&source);
    let a = store.commit(&meta, b"A", b"{\"text\":\"A\"}", 100).unwrap();
    let b = store.commit(&meta, b"B", b"{\"text\":\"B\"}", 100).unwrap();
    let returned = store.commit(&meta, b"A", b"{\"text\":\"A\"}", 100).unwrap();
    assert_eq!((a.source_seq, b.source_seq, returned.source_seq), (1, 2, 3));
    assert_ne!(a.revision_id, returned.revision_id);
    assert_eq!(
        store.revision_ids(&meta.source_key).unwrap(),
        vec![a.revision_id, b.revision_id, returned.revision_id.clone()]
    );
    assert_eq!(
        store
            .latest(&meta.source_key)
            .unwrap()
            .unwrap()
            .receipt
            .revision_id,
        returned.revision_id
    );
    assert!(
        !store
            .commit(&meta, b"A", b"{\"text\":\"A\"}", 100)
            .unwrap()
            .created
    );
}

#[test]
fn simultaneous_local_revisions_keep_both_contents_and_unique_sequences() {
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(ArchiveStore::open(dir.path().join("data")).unwrap());
    let meta = metadata(&dir.path().join("native.jsonl"));
    let start = std::sync::Arc::new(std::sync::Barrier::new(3));
    let handles = [b"first".as_slice(), b"second".as_slice()]
        .into_iter()
        .map(|raw| {
            let store = store.clone();
            let meta = meta.clone();
            let start = start.clone();
            let raw = raw.to_vec();
            std::thread::spawn(move || {
                start.wait();
                store.commit(&meta, &raw, &raw, 100).unwrap()
            })
        })
        .collect::<Vec<_>>();
    start.wait();
    let mut receipts = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    receipts.sort_by_key(|receipt| receipt.source_seq);
    assert_eq!(
        receipts
            .iter()
            .map(|receipt| receipt.source_seq)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(receipts.iter().all(|receipt| receipt.created));
    let revisions = store.revision_ids(&meta.source_key).unwrap();
    assert_eq!(
        revisions,
        receipts
            .iter()
            .map(|receipt| receipt.revision_id.clone())
            .collect::<Vec<_>>()
    );
    let contents = revisions
        .iter()
        .map(|revision_id| store.revision(revision_id).unwrap().unwrap().raw)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(contents, [b"first".to_vec(), b"second".to_vec()].into());
}

#[test]
fn layout_one_revision_history_migrates_to_ordered_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE archive_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
         CREATE TABLE sessions(session_id TEXT PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,latest_revision_id TEXT,created_at_ms INTEGER NOT NULL);
         CREATE TABLE revisions(revision_id TEXT PRIMARY KEY,session_id TEXT NOT NULL,metadata_json TEXT NOT NULL,captured_at_ms INTEGER NOT NULL,raw_hash TEXT NOT NULL,parsed_hash TEXT NOT NULL,raw_size INTEGER NOT NULL,parsed_size INTEGER NOT NULL);
         INSERT INTO archive_meta VALUES('layout_version','1');
         INSERT INTO sessions VALUES('s','old-source','b',1);
         INSERT INTO revisions VALUES('a','s','{}',1,'x','y',0,0),('b','s','{}',2,'x','y',0,0);",
    ).unwrap();
    drop(db);
    let store = ArchiveStore::open(&data).unwrap();
    assert_eq!(store.revision_ids("old-source").unwrap(), vec!["a", "b"]);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    let seq: i64 = db
        .query_row(
            "SELECT revision_seq FROM revisions WHERE revision_id='b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seq, 2);
}

#[test]
fn company_push_event_survives_restart_and_epoch_change_freezes_retry() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let identity = PushIdentity {
        server_url: "http://127.0.0.1:18000",
        server_instance_id: "instance-1",
        restore_epoch: "epoch-1",
        user_id: "user-1",
        device_id: "device-1",
        project_id: "project-1",
        source_key: "codex:one",
        revision_id: "revision-1",
    };
    let key = {
        let archive = ArchiveStore::open(&data).unwrap();
        let job = archive.begin_push_job(&identity, "event-1").unwrap();
        assert_eq!(job.event_id, "event-1");
        let (binding, generation) = archive
            .save_push_binding(&job.job_key, "binding-1", 1)
            .unwrap();
        assert_eq!((binding, generation), ("binding-1".to_owned(), 1));
        assert_eq!(
            archive.save_push_upload(&job.job_key, "upload-1").unwrap(),
            "upload-1"
        );
        job.job_key
    };
    let archive = ArchiveStore::open(&data).unwrap();
    let restored = archive.begin_push_job(&identity, "event-2").unwrap();
    assert_eq!(restored.job_key, key);
    assert_eq!(restored.event_id, "event-1");
    assert_eq!(restored.binding_id.as_deref(), Some("binding-1"));
    assert_eq!(restored.upload_id.as_deref(), Some("upload-1"));
    assert_eq!(
        archive.save_push_receipt(&key, "publication-1").unwrap(),
        "publication-1"
    );
    let changed = PushIdentity {
        restore_epoch: "epoch-2",
        ..identity
    };
    assert!(archive.begin_push_job(&changed, "event-3").is_err());
    let next_revision = PushIdentity {
        server_url: "http://127.0.0.1:18001",
        server_instance_id: "instance-1",
        restore_epoch: "epoch-1",
        user_id: "user-1",
        device_id: "device-1",
        project_id: "project-1",
        source_key: "codex:one",
        revision_id: "revision-2",
    };
    let next = archive.begin_push_job(&next_revision, "event-4").unwrap();
    assert_ne!(next.job_key, key);
    assert_eq!(next.event_id, "event-4");
    assert_eq!(next.binding_id.as_deref(), Some("binding-1"));
    assert_eq!(next.binding_generation, Some(1));
    assert!(next.upload_id.is_none());
}

#[test]
fn layout_two_upgrades_to_company_push_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = ArchiveStore::open(&data).unwrap();
    let source = dir.path().join("native.jsonl");
    store.commit(&metadata(&source), b"raw", b"{}", 1).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE archive_meta SET value='2' WHERE key='layout_version'",
        [],
    )
    .unwrap();
    drop(db);
    let upgraded = ArchiveStore::open(&data).unwrap();
    assert!(upgraded.latest("codex:session-1").unwrap().is_some());
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    let version: String = db
        .query_row(
            "SELECT value FROM archive_meta WHERE key='layout_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, "9");
}

#[test]
fn layout_six_binding_migrates_to_cancellable_state_without_losing_assignments() {
    use agent_cospace_archive::LocalShareBinding;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let store = ArchiveStore::open(&data).unwrap();
    store
        .save_company_binding(
            &LocalShareBinding {
                binding_id: "old-binding".into(),
                server_instance_id: "instance".into(),
                restore_epoch: "epoch".into(),
                user_id: "user".into(),
                device_id: "device".into(),
                project_id: "project".into(),
                local_directory: project.to_string_lossy().into_owned(),
                history_mode: "all".into(),
                state: "active".into(),
                generation: 1,
                confirmed_at_ms: 1,
            },
            &[],
        )
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE archive_meta SET value='6' WHERE key='layout_version'",
        [],
    )
    .unwrap();
    drop(db);
    let store = ArchiveStore::open(&data).unwrap();
    assert_eq!(store.company_bindings().unwrap().len(), 1);
    store
        .request_binding_transition("old-binding", "cancel-op", "cancelled")
        .unwrap();
    assert_eq!(store.company_bindings().unwrap()[0].state, "pending_cancel");
    let operation = store.pending_binding_operations().unwrap().remove(0);
    store.confirm_binding_transition(&operation, 2).unwrap();
    assert_eq!(store.company_bindings().unwrap()[0].state, "cancelled");
    store
        .save_company_binding(
            &LocalShareBinding {
                binding_id: "new-binding".into(),
                server_instance_id: "instance".into(),
                restore_epoch: "epoch".into(),
                user_id: "user".into(),
                device_id: "device".into(),
                project_id: "project".into(),
                local_directory: project.to_string_lossy().into_owned(),
                history_mode: "new".into(),
                state: "active".into(),
                generation: 1,
                confirmed_at_ms: 3,
            },
            &[],
        )
        .unwrap();
    assert_eq!(store.company_bindings().unwrap().len(), 2);
}

#[test]
fn restored_company_epoch_freezes_old_binding_and_allows_fresh_confirmation() {
    use agent_cospace_archive::{CompanyConnection, LocalShareBinding};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let old = CompanyConnection {
        server_url: "http://127.0.0.1:12345".into(),
        server_instance_id: "instance".into(),
        restore_epoch: "before-restore".into(),
        username: "publisher".into(),
        user_id: "user".into(),
        device_id: "device".into(),
        credential_ref: "ref".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    let store = ArchiveStore::open(&data).unwrap();
    store.save_company_connection(&old).unwrap();
    let binding = LocalShareBinding {
        binding_id: "old-binding".into(),
        server_instance_id: old.server_instance_id.clone(),
        restore_epoch: old.restore_epoch.clone(),
        user_id: old.user_id.clone(),
        device_id: old.device_id.clone(),
        project_id: "project".into(),
        local_directory: project.to_string_lossy().into_owned(),
        history_mode: "all".into(),
        state: "active".into(),
        generation: 1,
        confirmed_at_ms: 1,
    };
    store.save_company_binding(&binding, &[]).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE archive_meta SET value='8' WHERE key='layout_version'",
        [],
    )
    .unwrap();
    db.execute_batch("DROP INDEX active_company_binding_directory;
        CREATE UNIQUE INDEX active_company_binding_directory ON company_share_bindings(server_instance_id,user_id,device_id,local_directory) WHERE state!='cancelled';")
        .unwrap();
    drop(db);
    let store = ArchiveStore::open(&data).unwrap();
    store
        .freeze_company_connection(&old, "restore_changed")
        .unwrap();
    assert!(
        store
            .company_connection()
            .unwrap()
            .unwrap()
            .reconnect_required
    );
    assert_eq!(store.company_bindings().unwrap()[0].state, "suspended");
    drop(store);
    let store = ArchiveStore::open(&data).unwrap();
    let mut new = old.clone();
    new.restore_epoch = "after-restore".into();
    store.save_company_connection(&new).unwrap();
    let mut new_binding = binding.clone();
    new_binding.binding_id = "new-binding".into();
    new_binding.restore_epoch = new.restore_epoch;
    new_binding.confirmed_at_ms = 2;
    store.save_company_binding(&new_binding, &[]).unwrap();
    assert_eq!(store.company_bindings().unwrap().len(), 2);
    assert_eq!(store.company_bindings().unwrap()[1].state, "suspended");
}

#[test]
fn incompatible_future_layout_is_rejected_before_schema_changes() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    drop(ArchiveStore::open(&data).unwrap());
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute(
        "UPDATE archive_meta SET value='999' WHERE key='layout_version'",
        [],
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(data.join("state.sqlite")).unwrap();
    assert!(ArchiveStore::open(&data).is_err());
    assert_eq!(std::fs::read(data.join("state.sqlite")).unwrap(), before);
}

#[test]
fn layout_three_binding_migration_preserves_old_account_and_allows_new_account() {
    use agent_cospace_archive::LocalShareBinding;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let store = ArchiveStore::open(&data).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=OFF;
      DROP TABLE company_share_bindings;
      CREATE TABLE company_share_bindings (
        binding_id TEXT PRIMARY KEY, server_instance_id TEXT NOT NULL,
        restore_epoch TEXT NOT NULL, user_id TEXT NOT NULL, device_id TEXT NOT NULL,
        project_id TEXT NOT NULL, local_directory TEXT NOT NULL,
        history_mode TEXT NOT NULL CHECK (history_mode IN ('all','new')),
        state TEXT NOT NULL CHECK (state IN ('active','suspended','paused')),
        generation INTEGER NOT NULL, confirmed_at_ms INTEGER NOT NULL,
        UNIQUE(server_instance_id,local_directory));
      UPDATE archive_meta SET value='3' WHERE key='layout_version';",
    )
    .unwrap();
    db.execute("INSERT INTO company_share_bindings VALUES('old','instance','epoch','old-user','old-device','project',?1,'new','suspended',1,100)",
        [project.to_string_lossy().as_ref()]).unwrap();
    db.execute(
        "INSERT INTO company_share_exclusions VALUES('old','codex:private')",
        [],
    )
    .unwrap();
    drop(db);
    let store = ArchiveStore::open(&data).unwrap();
    assert_eq!(store.company_bindings().unwrap()[0].binding_id, "old");
    store
        .save_company_binding(
            &LocalShareBinding {
                binding_id: "new".into(),
                server_instance_id: "instance".into(),
                restore_epoch: "epoch".into(),
                user_id: "new-user".into(),
                device_id: "new-device".into(),
                project_id: "project".into(),
                local_directory: project.to_string_lossy().into_owned(),
                history_mode: "new".into(),
                state: "active".into(),
                generation: 1,
                confirmed_at_ms: 200,
            },
            &[],
        )
        .unwrap();
    assert_eq!(store.company_bindings().unwrap().len(), 2);
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    let preserved: String = db
        .query_row(
            "SELECT source_key FROM company_share_exclusions WHERE binding_id='old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preserved, "codex:private");
}

#[test]
fn layout_four_queue_migration_adds_last_confirmed_receipt_fields() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    drop(ArchiveStore::open(&data).unwrap());
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=OFF;
      DROP TABLE company_upload_queue;
      CREATE TABLE company_upload_queue (
        binding_id TEXT NOT NULL REFERENCES company_share_bindings(binding_id),
        source_key TEXT NOT NULL,revision_id TEXT NOT NULL,
        state TEXT NOT NULL CHECK (state IN ('pending','confirmed','blocked')),
        last_error TEXT, attempts INTEGER NOT NULL DEFAULT 0,
        next_attempt_ms INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(binding_id,source_key));
      UPDATE archive_meta SET value='4' WHERE key='layout_version';",
    )
    .unwrap();
    drop(db);
    let store = ArchiveStore::open(&data).unwrap();
    assert!(store.company_upload_status().unwrap().is_empty());
    let db = rusqlite::Connection::open(data.join("state.sqlite")).unwrap();
    let version: String = db
        .query_row(
            "SELECT value FROM archive_meta WHERE key='layout_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, "9");
}
