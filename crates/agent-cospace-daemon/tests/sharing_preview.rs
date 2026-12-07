use agent_cospace_archive::{ArchiveMetadata, ArchiveStore, CompanyConnection, LocalShareBinding};
use agent_cospace_daemon::sharing::preview_directory;
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn preview_matches_directory_components_and_only_reads_archived_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("work/app");
    let nested = app.join("src");
    let apple = temp.path().join("work/apple");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&apple).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    for (key, working_directory) in [
        ("app", Some(app.as_path())),
        ("nested", Some(nested.as_path())),
        ("apple", Some(apple.as_path())),
        ("unknown", None),
    ] {
        let metadata = ArchiveMetadata {
            source_key: key.into(),
            agent: "codex".into(),
            native_session_id: key.into(),
            title: format!("{key} complete session"),
            initial_working_directory: working_directory
                .map(|path| path.to_string_lossy().into_owned()),
            source_locator: temp
                .path()
                .join(format!("deleted-{key}.jsonl"))
                .to_string_lossy()
                .into_owned(),
            parser_version: "fixture-1".into(),
            trusted_created_at_ms: None,
        };
        archive.commit(&metadata, key.as_bytes(), b"{}", 1).unwrap();
    }
    let raw_hash = format!("{:x}", Sha256::digest(b"app"));
    fs::remove_file(
        archive
            .data_root()
            .join("archive/objects/sha256")
            .join(&raw_hash[..2])
            .join(&raw_hash[2..4])
            .join(raw_hash),
    )
    .unwrap();
    assert!(archive.latest("app").is_err());
    let preview = preview_directory(&archive, &app).unwrap();
    assert_eq!(
        preview
            .candidates
            .iter()
            .map(|item| item.source_key.as_str())
            .collect::<Vec<_>>(),
        vec!["app", "nested"]
    );
    assert_eq!(preview.unclassified_sessions, 1);
    assert_eq!(preview.outside_directory_sessions, 1);
    assert!(preview.entire_session_warning.contains("complete session"));
    assert!(preview
        .candidates
        .iter()
        .all(|item| item.revision_count == 1));
    assert!(preview_directory(&archive, temp.path()).is_ok());
    assert!(preview_directory(&archive, std::path::Path::new("relative")).is_err());
    assert!(preview_directory(&archive, std::path::Path::new("/")).is_err());
}

#[test]
fn overlapping_bindings_keep_existing_assignment_and_choose_longest_prefix_for_new_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("work");
    let child = parent.join("app");
    fs::create_dir_all(&child).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let metadata = |key: &str| ArchiveMetadata {
        source_key: key.into(),
        agent: "codex".into(),
        native_session_id: key.into(),
        title: key.into(),
        initial_working_directory: Some(child.to_string_lossy().into_owned()),
        source_locator: format!("/missing/{key}.jsonl"),
        parser_version: "fixture-1".into(),
        trusted_created_at_ms: Some(200),
    };
    archive
        .commit(&metadata("existing"), b"existing", b"{}", 1)
        .unwrap();
    let binding = |id: &str, directory: &std::path::Path| LocalShareBinding {
        binding_id: id.into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        user_id: "user".into(),
        device_id: "device".into(),
        project_id: id.into(),
        local_directory: directory.to_string_lossy().into_owned(),
        history_mode: "all".into(),
        state: "active".into(),
        generation: 1,
        confirmed_at_ms: 100,
    };
    archive
        .save_company_binding(&binding("parent", &parent), &[])
        .unwrap();
    assert!(archive
        .save_company_binding(&binding("child", &child), &[])
        .is_err());
    assert_eq!(archive.company_bindings().unwrap().len(), 1);
    archive
        .save_company_binding(&binding("child", &child), &["existing".into()])
        .unwrap();
    archive
        .commit(&metadata("existing"), b"existing edit", b"{}", 2)
        .unwrap();
    archive.commit(&metadata("new"), b"new", b"{}", 2).unwrap();
    let uploads = archive.company_upload_status().unwrap();
    assert!(uploads
        .iter()
        .any(|item| item.source_key == "existing" && item.binding_id == "parent"));
    assert!(!uploads
        .iter()
        .any(|item| item.source_key == "existing" && item.binding_id == "child"));
    assert!(uploads
        .iter()
        .any(|item| item.source_key == "new" && item.binding_id == "child"));
    assert!(!uploads
        .iter()
        .any(|item| item.source_key == "new" && item.binding_id == "parent"));
    let profile = CompanyConnection {
        server_url: "http://127.0.0.1:1".into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        username: "user".into(),
        user_id: "user".into(),
        device_id: "device".into(),
        credential_ref: "ref".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    assert!(archive
        .include_company_source(&profile, "parent", "new")
        .is_err());
    archive
        .request_binding_transition("parent", "pause-parent", "paused")
        .unwrap();
    let pause = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&pause, 2).unwrap();
    archive
        .request_binding_transition("parent", "resume-parent", "active")
        .unwrap();
    let resume = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&resume, 3).unwrap();
    assert!(!archive
        .company_upload_status()
        .unwrap()
        .iter()
        .any(|item| item.source_key == "new" && item.binding_id == "parent"));
    archive
        .request_binding_transition("parent", "cancel-parent", "cancelled")
        .unwrap();
    assert!(!archive
        .company_upload_status()
        .unwrap()
        .iter()
        .any(|item| item.binding_id == "parent" && item.state != "confirmed"));
    assert_eq!(
        archive
            .company_bindings()
            .unwrap()
            .iter()
            .find(|binding| binding.binding_id == "parent")
            .unwrap()
            .state,
        "pending_cancel"
    );
    let cancel = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&cancel, 4).unwrap();
    assert_eq!(
        archive
            .company_bindings()
            .unwrap()
            .iter()
            .find(|binding| binding.binding_id == "parent")
            .unwrap()
            .state,
        "cancelled"
    );
    assert!(!archive
        .company_upload_status()
        .unwrap()
        .iter()
        .any(|item| item.binding_id == "parent" && item.state == "pending"));
}

#[test]
fn cancelled_binding_with_a_published_copy_cannot_auto_disclose_to_another_project() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("project");
    fs::create_dir(&directory).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let metadata = ArchiveMetadata {
        source_key: "codex:published".into(),
        agent: "codex".into(),
        native_session_id: "published".into(),
        title: "published".into(),
        initial_working_directory: Some(directory.to_string_lossy().into_owned()),
        source_locator: "/missing/published.jsonl".into(),
        parser_version: "fixture-1".into(),
        trusted_created_at_ms: Some(200),
    };
    let revision = archive.commit(&metadata, b"old", b"{}", 1).unwrap();
    let binding = |id: &str, mode: &str| LocalShareBinding {
        binding_id: id.into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        user_id: "user".into(),
        device_id: "device".into(),
        project_id: id.into(),
        local_directory: directory.to_string_lossy().into_owned(),
        history_mode: mode.into(),
        state: "active".into(),
        generation: 1,
        confirmed_at_ms: 100,
    };
    archive
        .save_company_binding(&binding("old", "all"), &[])
        .unwrap();
    archive
        .mark_company_upload_confirmed("old", &metadata.source_key, &revision.revision_id)
        .unwrap();
    archive
        .request_binding_transition("old", "cancel-old", "cancelled")
        .unwrap();
    let cancel = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&cancel, 2).unwrap();
    assert!(archive
        .save_company_binding(&binding("new", "all"), &[])
        .is_err());
    archive
        .save_company_binding(&binding("new", "new"), &[])
        .unwrap();
    assert!(!archive
        .company_upload_status()
        .unwrap()
        .iter()
        .any(|item| item.binding_id == "new"));
    let profile = CompanyConnection {
        server_url: "http://127.0.0.1:1".into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        username: "user".into(),
        user_id: "user".into(),
        device_id: "device".into(),
        credential_ref: "ref".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    archive
        .include_company_source(&profile, "new", &metadata.source_key)
        .unwrap();
    assert!(archive
        .company_upload_status()
        .unwrap()
        .iter()
        .any(|item| item.binding_id == "new" && item.state == "pending"));
}

#[test]
fn only_confirmed_full_history_scope_queues_latest_revision_and_survives_restart() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let data = temp.path().join("data");
    let archive = ArchiveStore::open(&data).unwrap();
    let metadata = ArchiveMetadata {
        source_key: "codex:fixture".into(),
        agent: "codex".into(),
        native_session_id: "fixture".into(),
        title: "private until confirmed".into(),
        initial_working_directory: Some(project.to_string_lossy().into_owned()),
        source_locator: "/missing/source.jsonl".into(),
        parser_version: "fixture-1".into(),
        trusted_created_at_ms: None,
    };
    let first = archive.commit(&metadata, b"first", b"{}", 1).unwrap();
    let profile = CompanyConnection {
        server_url: "http://127.0.0.1:1".into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        username: "user".into(),
        user_id: "user-id".into(),
        device_id: "device-id".into(),
        credential_ref: "keychain-ref".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    archive.save_company_connection(&profile).unwrap();
    assert!(archive
        .pending_company_uploads(&profile, 10)
        .unwrap()
        .is_empty());
    let binding = LocalShareBinding {
        binding_id: "binding".into(),
        server_instance_id: profile.server_instance_id.clone(),
        restore_epoch: profile.restore_epoch.clone(),
        user_id: profile.user_id.clone(),
        device_id: profile.device_id.clone(),
        project_id: "project-id".into(),
        local_directory: project.to_string_lossy().into_owned(),
        history_mode: "all".into(),
        state: "active".into(),
        generation: 1,
        confirmed_at_ms: 2,
    };
    archive.save_company_binding(&binding, &[]).unwrap();
    assert_eq!(
        archive.pending_company_uploads(&profile, 10).unwrap()[0].revision_id,
        first.revision_id
    );
    let second = archive.commit(&metadata, b"second", b"{}", 3).unwrap();
    drop(archive);
    let archive = ArchiveStore::open(&data).unwrap();
    let pending = archive.pending_company_uploads(&profile, 10).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].revision_id, second.revision_id);
    archive
        .mark_company_upload_confirmed("binding", "codex:fixture", &first.revision_id)
        .unwrap();
    assert_eq!(
        archive.pending_company_uploads(&profile, 10).unwrap().len(),
        1
    );
    archive
        .request_binding_transition("binding", "pause-op", "paused")
        .unwrap();
    assert_eq!(
        archive.company_bindings().unwrap()[0].state,
        "pending_pause"
    );
    assert!(archive
        .pending_company_uploads(&profile, 10)
        .unwrap()
        .is_empty());
    drop(archive);
    let archive = ArchiveStore::open(&data).unwrap();
    let pause = archive.pending_binding_operations().unwrap().remove(0);
    assert_eq!(pause.operation_id, "pause-op");
    archive.confirm_binding_transition(&pause, 2).unwrap();
    assert_eq!(archive.company_bindings().unwrap()[0].state, "paused");
    archive
        .request_binding_transition("binding", "resume-op", "active")
        .unwrap();
    assert_eq!(
        archive.company_bindings().unwrap()[0].state,
        "pending_resume"
    );
    let resume = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&resume, 3).unwrap();
    assert_eq!(
        archive.pending_company_uploads(&profile, 10).unwrap()[0].revision_id,
        second.revision_id
    );
    archive
        .mark_company_upload_confirmed("binding", "codex:fixture", &second.revision_id)
        .unwrap();
    let receipt = archive.company_upload_status().unwrap().remove(0);
    assert_eq!(
        receipt.last_confirmed_revision_id.as_deref(),
        Some(second.revision_id.as_str())
    );
    assert!(receipt.last_confirmed_at_ms.is_some_and(|time| time > 0));
    archive
        .request_binding_transition("binding", "pause-again", "paused")
        .unwrap();
    let pause_again = archive.pending_binding_operations().unwrap().remove(0);
    archive.confirm_binding_transition(&pause_again, 4).unwrap();
    archive
        .request_binding_transition("binding", "resume-lost", "active")
        .unwrap();
    archive
        .suspend_company_bindings("instance", "user-id", "device-id")
        .unwrap();
    assert_eq!(archive.company_bindings().unwrap()[0].state, "suspended");
    let lost = archive.pending_binding_operations().unwrap().remove(0);
    archive
        .abort_resume_after_logout(&lost, 5, "reblock")
        .unwrap();
    let reblock = archive.pending_binding_operations().unwrap().remove(0);
    assert_eq!(reblock.target_state, "paused");
    archive.confirm_binding_transition(&reblock, 6).unwrap();
    assert_eq!(archive.company_bindings().unwrap()[0].state, "paused");
    assert!(archive
        .pending_company_uploads(&profile, 10)
        .unwrap()
        .is_empty());
}

#[test]
fn new_only_scope_admits_only_proven_new_sessions_and_keeps_their_revisions() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let archive = ArchiveStore::open(temp.path().join("data")).unwrap();
    let profile = CompanyConnection {
        server_url: "http://127.0.0.1:1".into(),
        server_instance_id: "instance".into(),
        restore_epoch: "epoch".into(),
        username: "user".into(),
        user_id: "user-id".into(),
        device_id: "device-id".into(),
        credential_ref: "keychain-ref".into(),
        reconnect_required: false,
        reconnect_reason: String::new(),
    };
    let metadata = |key: &str, created| ArchiveMetadata {
        source_key: key.into(),
        agent: "codex".into(),
        native_session_id: key.into(),
        title: key.into(),
        initial_working_directory: Some(project.to_string_lossy().into_owned()),
        source_locator: format!("/missing/{key}.jsonl"),
        parser_version: "fixture-1".into(),
        trusted_created_at_ms: created,
    };
    archive
        .commit(&metadata("baseline", Some(50)), b"old", b"{}", 90)
        .unwrap();
    archive
        .save_company_binding(
            &LocalShareBinding {
                binding_id: "binding".into(),
                server_instance_id: profile.server_instance_id.clone(),
                restore_epoch: profile.restore_epoch.clone(),
                user_id: profile.user_id.clone(),
                device_id: profile.device_id.clone(),
                project_id: "project-id".into(),
                local_directory: project.to_string_lossy().into_owned(),
                history_mode: "new".into(),
                state: "active".into(),
                generation: 1,
                confirmed_at_ms: 100,
            },
            &[],
        )
        .unwrap();
    archive
        .commit(&metadata("baseline", Some(50)), b"old edit", b"{}", 110)
        .unwrap();
    archive
        .commit(&metadata("late-old", Some(80)), b"late old", b"{}", 110)
        .unwrap();
    archive
        .commit(&metadata("unknown", None), b"unknown", b"{}", 110)
        .unwrap();
    let first = archive
        .commit(&metadata("new", Some(101)), b"new", b"{}", 110)
        .unwrap();
    let pending = archive.pending_company_uploads(&profile, 10).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].source_key, "new");
    assert_eq!(pending[0].revision_id, first.revision_id);
    let second = archive
        .commit(&metadata("new", Some(101)), b"new edit", b"{}", 120)
        .unwrap();
    assert_eq!(
        archive.pending_company_uploads(&profile, 10).unwrap()[0].revision_id,
        second.revision_id
    );
}
