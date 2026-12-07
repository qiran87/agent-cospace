//! Offline recovery commands. The independent safety directory is never restored
//! from the database/object backup. Its journal is the authority for actions
//! performed after the backup checkpoint.

use super::{collab, connect, read_secret, Client, Config};
use anyhow::{bail, Context, Result};
use argon2::password_hash::{PasswordHasher, SaltString};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

pub(super) const QUARANTINE_MARKER: &str = "restore-quarantine.json";
const JOURNALS: [&str; 3] = [
    "withdrawals.jsonl",
    "access-reductions.jsonl",
    "credential-reductions.jsonl",
];

#[derive(Clone, Serialize, Deserialize)]
struct FileRecord {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct JournalCheckpoint {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
struct BackupManifest {
    format: String,
    server_instance_id: String,
    restore_epoch: String,
    schema_version: String,
    database: FileRecord,
    objects: Vec<FileRecord>,
    safety_checkpoint: Vec<JournalCheckpoint>,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn checked_regular(path: &Path) -> Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        bail!("recovery file is not regular: {}", path.display());
    }
    Ok(fs::read(path)?)
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn record(root: &Path, path: &Path) -> Result<FileRecord> {
    let bytes = checked_regular(path)?;
    let relative = path.strip_prefix(root)?;
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        bail!("unsafe backup path");
    }
    Ok(FileRecord {
        path: relative.to_string_lossy().into_owned(),
        size: bytes.len() as u64,
        sha256: hash(&bytes),
    })
}

fn verify_record(root: &Path, entry: &FileRecord) -> Result<Vec<u8>> {
    let relative = Path::new(&entry.path);
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        bail!("unsafe backup manifest path");
    }
    let bytes = checked_regular(&root.join(relative))?;
    if bytes.len() as u64 != entry.size || hash(&bytes) != entry.sha256 {
        bail!("backup checksum mismatch: {}", entry.path);
    }
    Ok(bytes)
}

fn visit_files(root: &Path, current: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for item in fs::read_dir(current)? {
        let item = item?;
        let path = item.path();
        let kind = fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            visit_files(root, &path, out)?;
        } else if kind.is_file() {
            out.push(path);
        } else {
            bail!(
                "object root contains a symlink or special file: {}",
                path.display()
            );
        }
    }
    if !current.starts_with(root) {
        bail!("object path escaped root");
    }
    Ok(())
}

fn pg_command(config: &Config, tool: &str) -> Result<Command> {
    let binary = match tool {
        "pg_dump" => std::env::var_os("AGENT_COSPACE_PG_DUMP").unwrap_or_else(|| "pg_dump".into()),
        "pg_restore" => {
            std::env::var_os("AGENT_COSPACE_PG_RESTORE").unwrap_or_else(|| "pg_restore".into())
        }
        _ => bail!("unsupported PostgreSQL tool"),
    };
    let mut command = Command::new(binary);
    command
        .arg("--host")
        .arg(&config.database.host)
        .arg("--port")
        .arg(config.database.port.to_string())
        .arg("--username")
        .arg(&config.database.user)
        .arg("--dbname")
        .arg(&config.database.name)
        .env("PGPASSWORD", read_secret(&config.database.password_file)?);
    Ok(command)
}

pub(super) async fn writer_lock(db: &Client) -> Result<()> {
    // A previous local connection can take a moment to close after its Client
    // drops. Still fail if another server retains the writer lease.
    for attempt in 0..30 {
        let acquired: bool = db
            .query_one("SELECT pg_try_advisory_lock(624709215)", &[])
            .await?
            .get(0);
        if acquired {
            return Ok(());
        }
        if attempt < 29 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    bail!("stop the running server before backup or recovery")
}

fn checkpoint(safety: &Path) -> Result<Vec<JournalCheckpoint>> {
    let mut result = Vec::new();
    for name in JOURNALS {
        let path = safety.join("recovery-journal").join(name);
        let bytes = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => fs::read(&path)?,
            Ok(_) => bail!("safety journal is not a regular file: {name}"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        result.push(JournalCheckpoint {
            name: name.into(),
            size: bytes.len() as u64,
            sha256: hash(&bytes),
        });
    }
    Ok(result)
}

fn read_manifest(backup: &Path) -> Result<(BackupManifest, String)> {
    let bytes = checked_regular(&backup.join("manifest.json"))?;
    let digest = hash(&bytes);
    let manifest: BackupManifest = serde_json::from_slice(&bytes)?;
    if manifest.format != "agent-cospace-server-backup-v1"
        || manifest.schema_version != "8"
        || manifest.database.path != "database.dump"
    {
        bail!("unsupported recovery backup format");
    }
    Ok((manifest, digest))
}

fn journal_suffix(safety: &Path, manifest: &BackupManifest) -> Result<Vec<serde_json::Value>> {
    collab::verify_recovery_coverage(safety, &manifest.server_instance_id)?;
    let mut records = Vec::new();
    for name in JOURNALS {
        let checkpoint = manifest
            .safety_checkpoint
            .iter()
            .find(|entry| entry.name == name)
            .with_context(|| format!("backup has no {name} safety checkpoint"))?;
        let path = safety.join("recovery-journal").join(name);
        let bytes = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => fs::read(&path)?,
            Ok(_) => bail!("safety journal is not regular: {name}"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        if bytes.len() < checkpoint.size as usize
            || hash(&bytes[..checkpoint.size as usize]) != checkpoint.sha256
        {
            bail!("recovery isolation required: safety journal checkpoint gap in {name}");
        }
        let suffix = &bytes[checkpoint.size as usize..];
        if !suffix.is_empty() && !suffix.ends_with(b"\n") {
            bail!("recovery isolation required: incomplete {name} safety record");
        }
        for line in suffix
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let record: serde_json::Value = serde_json::from_slice(line)
                .with_context(|| format!("invalid {name} safety record"))?;
            if record.get("server_instance_id").and_then(|v| v.as_str())
                != Some(&manifest.server_instance_id)
            {
                bail!("recovery isolation required: safety record belongs to another instance");
            }
            records.push(record);
        }
    }
    Ok(records)
}

fn marker(safety: &Path, manifest_hash: &str) -> Result<()> {
    let path = safety.join(QUARANTINE_MARKER);
    if path.exists() {
        return verify_marker(safety, manifest_hash);
    }
    write_synced(
        &path,
        &serde_json::to_vec(&serde_json::json!({
            "format":"agent-cospace-restore-quarantine-v1", "backup_manifest_sha256":manifest_hash
        }))?,
    )?;
    fs::File::open(safety)?.sync_all()?;
    Ok(())
}

fn verify_marker(safety: &Path, manifest_hash: &str) -> Result<()> {
    let value: serde_json::Value =
        serde_json::from_slice(&checked_regular(&safety.join(QUARANTINE_MARKER))?)?;
    if value.get("backup_manifest_sha256").and_then(|v| v.as_str()) != Some(manifest_hash) {
        bail!("quarantine marker does not match this backup");
    }
    Ok(())
}

pub(super) async fn restore(config: &Config, backup: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    let (manifest, manifest_hash) = read_manifest(&backup)?;
    verify_record(&backup, &manifest.database)?;
    for entry in &manifest.objects {
        verify_record(&backup, entry)?;
    }
    super::ensure_storage(config)?;
    let objects = config.storage.objects.canonicalize()?;
    let safety = config.storage.safety.canonicalize()?;
    if backup.starts_with(&objects) || backup.starts_with(&safety) {
        bail!("backup overlaps storage roots");
    }
    if fs::read_dir(&objects)?.next().is_some() {
        bail!("restore object root must be empty");
    }
    journal_suffix(&safety, &manifest)?;
    let db = connect(config).await?;
    writer_lock(&db).await?;
    let initialized: bool = db
        .query_one(
            "SELECT to_regclass('public.instance_metadata') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if initialized {
        bail!("restore target PostgreSQL database must be empty");
    }
    // The separate, synced marker precedes any recovered SQL or object content.
    // A crash after this point cannot open the old authorization snapshot.
    marker(&safety, &manifest_hash)?;
    for entry in &manifest.objects {
        let relative = Path::new(&entry.path).strip_prefix("objects")?;
        let target = objects.join(relative);
        fs::create_dir_all(target.parent().unwrap())?;
        write_synced(&target, &verify_record(&backup, entry)?)?;
    }
    let output = pg_command(config, "pg_restore")?
        .args([
            "--single-transaction",
            "--exit-on-error",
            "--no-owner",
            "--no-acl",
        ])
        .arg(backup.join("database.dump"))
        .output()?;
    if !output.status.success() {
        bail!(
            "pg_restore failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let restored_id: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let restored_epoch: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    if restored_id != manifest.server_instance_id || restored_epoch != manifest.restore_epoch {
        bail!("restored database identity does not match the backup");
    }
    verify_objects(&db, &objects).await?;
    let new_epoch = Uuid::new_v4().to_string();
    db.execute(
        "UPDATE instance_metadata SET value=$1 WHERE key='restore_epoch'",
        &[&new_epoch],
    )
    .await?;
    db.execute("INSERT INTO instance_metadata(key,value) VALUES('recovery_isolated','true') ON CONFLICT(key) DO UPDATE SET value='true'", &[]).await?;
    db.execute("UPDATE auth_sessions SET revoked=TRUE", &[])
        .await?;
    db.execute(
        "UPDATE share_bindings SET state='paused',generation=generation+1 WHERE state='active'",
        &[],
    )
    .await?;
    db.execute("INSERT INTO audit_events(id,action,object_id,details_json) VALUES($1,'recovery.isolate',$2,$3)",
        &[&Uuid::new_v4(),&restored_id,&serde_json::json!({"restore_epoch":new_epoch}).to_string()]).await?;
    println!("recovery isolated: {}", manifest.server_instance_id);
    Ok(())
}

async fn verify_objects(db: &Client, root: &Path) -> Result<()> {
    let rows = db.query("SELECT DISTINCT o.object_hash FROM publication_objects o JOIN publication_revisions r ON r.id=o.revision_id JOIN publications p ON p.id=r.publication_id WHERE NOT p.withdrawn", &[]).await?;
    for row in rows {
        let digest: String = row.get(0);
        if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            bail!("invalid object reference in database");
        }
        let path = root
            .join("objects/sha256")
            .join(&digest[..2])
            .join(&digest[2..4])
            .join(&digest);
        if hash(&checked_regular(&path)?) != digest {
            bail!("restored object has wrong checksum: {digest}");
        }
    }
    Ok(())
}

fn required_uuid(record: &serde_json::Value, key: &str) -> Result<Uuid> {
    let text = record
        .get(key)
        .and_then(|value| value.as_str())
        .with_context(|| format!("safety record missing {key}"))?;
    Ok(Uuid::parse_str(text)?)
}

fn required_text<'a>(record: &'a serde_json::Value, key: &str) -> Result<&'a str> {
    record
        .get(key)
        .and_then(|value| value.as_str())
        .with_context(|| format!("safety record missing {key}"))
}

pub(super) async fn verify_credential_journal(
    db: &Client,
    safety: &Path,
    instance_id: &str,
) -> Result<()> {
    let path = safety.join("recovery-journal/credential-reductions.jsonl");
    let bytes = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => fs::read(path)?,
        Ok(_) => bail!("credential safety journal is not a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bail!("incomplete credential safety record");
    }
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let record: serde_json::Value = serde_json::from_slice(line)?;
        if required_text(&record, "server_instance_id")? != instance_id {
            bail!("credential safety record belongs to another instance");
        }
        let action = required_text(&record, "action")?;
        let object_id = match action {
            "credential.changed" => required_uuid(&record, "user_id")?,
            "device.revoke" => required_uuid(&record, "device_id")?,
            _ => bail!("unsupported credential safety action"),
        };
        let operation_id = required_uuid(&record, "operation_id")?;
        if db
            .query_opt(
                "SELECT 1 FROM audit_events WHERE request_id=$1 AND action=$2 AND object_id=$3 LIMIT 1",
                &[&operation_id, &action, &object_id.to_string()],
            )
            .await?
            .is_none()
        {
            bail!("credential safety action is absent from the database: {action}");
        }
    }
    Ok(())
}

pub(super) async fn report(config: &Config, backup: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    let (manifest, digest) = read_manifest(&backup)?;
    let db = connect(config).await?;
    let isolated = is_isolated(&db, &config.storage.safety).await?;
    let gap = journal_suffix(&config.storage.safety, &manifest)
        .err()
        .map(|error| error.to_string());
    let pending = if gap.is_none() {
        journal_suffix(&config.storage.safety, &manifest)?.len()
    } else {
        0
    };
    let replayed = db
        .query_opt(
            "SELECT value FROM instance_metadata WHERE key='recovery_replay_complete'",
            &[],
        )
        .await?
        .is_some_and(|row| row.get::<_, String>(0) == digest);
    println!(
        "{}",
        serde_json::json!({"recovery_isolated":isolated,"backup_manifest_sha256":digest,
        "pending_safety_records":pending,"replay_complete":replayed,"gap":gap})
    );
    Ok(())
}

pub(super) async fn replay(config: &Config, backup: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    let (manifest, digest) = read_manifest(&backup)?;
    verify_marker(&config.storage.safety, &digest)?;
    let records = journal_suffix(&config.storage.safety, &manifest)?;
    let mut db = connect(config).await?;
    writer_lock(&db).await?;
    if !is_isolated(&db, &config.storage.safety).await? {
        bail!("recovery is not isolated");
    }
    let id: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    if id != manifest.server_instance_id {
        bail!("recovery instance identity mismatch");
    }
    verify_objects(&db, &config.storage.objects).await?;
    let tx = db.transaction().await?;
    for record in &records {
        let action = required_text(record, "action")?;
        let operation_id = required_uuid(record, "operation_id")?;
        let actor = record
            .get("actor_user_id")
            .and_then(|value| value.as_str())
            .map(Uuid::parse_str)
            .transpose()?;
        let mut project = None;
        let (audit_action, object_id) = match action {
            "withdraw" => {
                let publication = required_uuid(record, "publication_id")?;
                let changed = tx
                    .execute(
                        "UPDATE publications SET withdrawn=TRUE WHERE id=$1",
                        &[&publication],
                    )
                    .await?;
                // A publication created after the backup is absent from the
                // restored snapshot. Absence is already stricter than withdrawal.
                let _ = changed;
                ("publication.withdraw", publication.to_string())
            }
            "member.role_reduced" => {
                let project_id = required_uuid(record, "project_id")?;
                let user = required_uuid(record, "user_id")?;
                let role = required_text(record, "new_role")?;
                if !matches!(role, "member" | "viewer") {
                    bail!("invalid safety role reduction");
                }
                tx.execute("UPDATE project_members SET role=$3 WHERE project_id=$1 AND user_id=$2 AND (role='manager' OR (role='member' AND $3='viewer'))", &[&project_id,&user,&role]).await?;
                tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND user_id=$2 AND state='active'", &[&project_id,&user]).await?;
                project = Some(project_id);
                ("member.role_change", format!("{project_id}:{user}:{role}"))
            }
            "member.remove" => {
                let project_id = required_uuid(record, "project_id")?;
                let user = required_uuid(record, "user_id")?;
                tx.execute(
                    "DELETE FROM project_members WHERE project_id=$1 AND user_id=$2",
                    &[&project_id, &user],
                )
                .await?;
                tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND user_id=$2 AND state='active'", &[&project_id,&user]).await?;
                project = Some(project_id);
                ("member.remove", format!("{project_id}:{user}"))
            }
            "project.archive" => {
                let project_id = required_uuid(record, "project_id")?;
                tx.execute(
                    "UPDATE projects SET archived=TRUE WHERE id=$1",
                    &[&project_id],
                )
                .await?;
                tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND state='active'", &[&project_id]).await?;
                project = Some(project_id);
                ("project.archive", project_id.to_string())
            }
            "user.disable" | "credential.changed" => {
                let user = required_uuid(record, "user_id")?;
                tx.execute("UPDATE users SET enabled=FALSE WHERE id=$1", &[&user])
                    .await?;
                if action == "credential.changed" {
                    let key = format!("credential_reset_required:{user}");
                    tx.execute("INSERT INTO instance_metadata(key,value) VALUES($1,'true') ON CONFLICT(key) DO UPDATE SET value='true'", &[&key]).await?;
                }
                tx.execute(
                    "UPDATE auth_sessions SET revoked=TRUE WHERE user_id=$1",
                    &[&user],
                )
                .await?;
                (
                    if action == "user.disable" {
                        "user.disable"
                    } else {
                        "credential.changed"
                    },
                    user.to_string(),
                )
            }
            "device.revoke" => {
                let device = required_uuid(record, "device_id")?;
                tx.execute("UPDATE devices SET revoked=TRUE WHERE id=$1", &[&device])
                    .await?;
                tx.execute(
                    "UPDATE auth_sessions SET revoked=TRUE WHERE device_id=$1",
                    &[&device],
                )
                .await?;
                ("device.revoke", device.to_string())
            }
            _ => bail!("recovery isolation required: unsupported safety action {action}"),
        };
        tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id,details_json) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(request_id) DO NOTHING",
            &[&Uuid::new_v4(),&actor,&project,&operation_id,&audit_action,&object_id,&serde_json::json!({"replayed_after_restore":true}).to_string()]).await?;
    }
    // Even if a safety record was prepared but its original SQL commit failed,
    // replay applies the restrictive action and records it as such.
    let head = serde_json::to_string(&checkpoint(&config.storage.safety)?)?;
    tx.execute("INSERT INTO instance_metadata(key,value) VALUES('recovery_replay_complete',$1) ON CONFLICT(key) DO UPDATE SET value=$1", &[&digest]).await?;
    tx.execute("INSERT INTO instance_metadata(key,value) VALUES('recovery_replay_head',$1) ON CONFLICT(key) DO UPDATE SET value=$1", &[&head]).await?;
    tx.execute("INSERT INTO audit_events(id,action,object_id,details_json) VALUES($1,'recovery.replay',$2,$3)",
        &[&Uuid::new_v4(),&id,&serde_json::json!({"record_count":records.len(),"manifest_sha256":digest}).to_string()]).await?;
    tx.commit().await?;
    println!(
        "safety replay checked {} records; instance remains isolated",
        records.len()
    );
    Ok(())
}

pub(super) async fn release(config: &Config, backup: &Path) -> Result<()> {
    let backup = backup.canonicalize()?;
    let (manifest, digest) = read_manifest(&backup)?;
    verify_marker(&config.storage.safety, &digest)?;
    journal_suffix(&config.storage.safety, &manifest)?;
    let mut db = connect(config).await?;
    writer_lock(&db).await?;
    let replayed = db
        .query_opt(
            "SELECT value FROM instance_metadata WHERE key='recovery_replay_complete'",
            &[],
        )
        .await?
        .map(|row| row.get::<_, String>(0));
    if replayed.as_deref() != Some(&digest) {
        bail!("safety replay has not completed for this backup");
    }
    let head: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='recovery_replay_head'",
            &[],
        )
        .await?
        .get(0);
    if head != serde_json::to_string(&checkpoint(&config.storage.safety)?)? {
        bail!("new safety records arrived; run recovery replay again");
    }
    verify_objects(&db, &config.storage.objects).await?;
    super::verify_withdrawal_journal(&db, &config.storage.safety, &manifest.server_instance_id)
        .await?;
    super::verify_access_reduction_journal(
        &db,
        &config.storage.safety,
        &manifest.server_instance_id,
    )
    .await?;
    verify_credential_journal(&db, &config.storage.safety, &manifest.server_instance_id).await?;
    let admins: i64 = db
        .query_one(
            "SELECT count(*) FROM users WHERE company_role='admin' AND enabled",
            &[],
        )
        .await?
        .get(0);
    if admins == 0 {
        bail!("no enabled administrator remains; reset an administrator locally before release");
    }
    let tx = db.transaction().await?;
    tx.execute(
        "UPDATE instance_metadata SET value='false' WHERE key='recovery_isolated'",
        &[],
    )
    .await?;
    tx.execute("INSERT INTO audit_events(id,action,object_id,details_json) VALUES($1,'recovery.release',$2,$3)",
        &[&Uuid::new_v4(),&manifest.server_instance_id,&serde_json::json!({"manifest_sha256":digest}).to_string()]).await?;
    tx.commit().await?;
    fs::remove_file(config.storage.safety.join(QUARANTINE_MARKER))?;
    fs::File::open(&config.storage.safety)?.sync_all()?;
    println!("recovery released; restart the company server");
    Ok(())
}

pub(super) async fn reset_admin(
    config: &Config,
    username: &str,
    password_file: &Path,
) -> Result<()> {
    if !config.storage.safety.join(QUARANTINE_MARKER).exists() {
        bail!("administrator recovery is available only during isolation");
    }
    let password = read_secret(password_file)?;
    if password.len() < 12 {
        bail!("administrator password must have at least 12 characters");
    }
    let db = connect(config).await?;
    writer_lock(&db).await?;
    let salt = SaltString::generate(&mut OsRng);
    let password_hash = argon2::Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| anyhow::anyhow!("password hashing failed: {error}"))?
        .to_string();
    let changed = db.query_opt("UPDATE users SET password_hash=$1,enabled=TRUE,must_change_password=FALSE WHERE username=$2 AND company_role='admin' RETURNING id",
        &[&password_hash,&username]).await?;
    let admin: Uuid = changed
        .context("administrator account is not present in the backup")?
        .get(0);
    db.execute(
        "UPDATE auth_sessions SET revoked=TRUE WHERE user_id=$1",
        &[&admin],
    )
    .await?;
    let reset_key = format!("credential_reset_required:{admin}");
    db.execute("DELETE FROM instance_metadata WHERE key=$1", &[&reset_key])
        .await?;
    db.execute("INSERT INTO audit_events(id,action,object_id,details_json) VALUES($1,'recovery.admin_reset',$2,$3)",
        &[&Uuid::new_v4(),&admin.to_string(),&serde_json::json!({"local_only":true}).to_string()]).await?;
    println!("administrator credential reset while isolated");
    Ok(())
}

pub(super) async fn backup(config: &Config, destination: &Path) -> Result<()> {
    let db = connect(config).await?;
    writer_lock(&db).await?;
    backup_locked(config, destination, &db).await
}

pub(super) async fn backup_locked(config: &Config, destination: &Path, db: &Client) -> Result<()> {
    if destination.exists() {
        bail!("backup destination already exists");
    }
    let parent = destination
        .parent()
        .context("backup destination needs a parent")?
        .canonicalize()?;
    let destination = parent.join(
        destination
            .file_name()
            .context("backup destination needs a name")?,
    );
    let objects = config.storage.objects.canonicalize()?;
    let safety = config.storage.safety.canonicalize()?;
    if destination.starts_with(&objects) || destination.starts_with(&safety) {
        bail!("backup destination overlaps a storage root");
    }
    if is_isolated(&db, &safety).await? {
        bail!("cannot back up a quarantined instance");
    }
    let id: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let epoch: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    collab::verify_recovery_coverage(&safety, &id)?;
    super::verify_withdrawal_journal(&db, &safety, &id).await?;
    super::verify_access_reduction_journal(&db, &safety, &id).await?;
    verify_credential_journal(&db, &safety, &id).await?;
    let safety_checkpoint = checkpoint(&safety)?;
    let temporary = tempfile::Builder::new()
        .prefix(".agent-cospace-backup-")
        .tempdir_in(&parent)?;
    let dump = temporary.path().join("database.dump");
    let output = pg_command(config, "pg_dump")?
        .args(["--format=custom", "--no-owner", "--no-acl", "--file"])
        .arg(&dump)
        .output()?;
    if !output.status.success() {
        bail!(
            "pg_dump failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::File::open(&dump)?.sync_all()?;
    let database = record(temporary.path(), &dump)?;
    let mut source_files = Vec::new();
    visit_files(&objects, &objects, &mut source_files)?;
    source_files.sort();
    let mut copied = Vec::new();
    for source in source_files {
        let relative = source.strip_prefix(&objects)?;
        let target = temporary.path().join("objects").join(relative);
        fs::create_dir_all(target.parent().unwrap())?;
        write_synced(&target, &checked_regular(&source)?)?;
        copied.push(record(temporary.path(), &target)?);
    }
    let manifest = BackupManifest {
        format: "agent-cospace-server-backup-v1".into(),
        server_instance_id: id,
        restore_epoch: epoch,
        schema_version: "8".into(),
        database,
        objects: copied,
        safety_checkpoint,
    };
    write_synced(
        &temporary.path().join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    fs::File::open(temporary.path())?.sync_all()?;
    fs::rename(temporary.path(), &destination)?;
    fs::File::open(&parent)?.sync_all()?;
    Ok(())
}

pub(super) async fn is_isolated(db: &Client, safety: &Path) -> Result<bool> {
    if safety.join(QUARANTINE_MARKER).exists() {
        return Ok(true);
    }
    let state = db
        .query_opt(
            "SELECT value FROM instance_metadata WHERE key='recovery_isolated'",
            &[],
        )
        .await?;
    Ok(state.is_some_and(|row| row.get::<_, String>(0) == "true"))
}
