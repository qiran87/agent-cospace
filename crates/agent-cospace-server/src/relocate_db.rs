//! Stopped-server PostgreSQL target relocation with a fenced active-config
//! pointer. The source and target never both pass the serve startup check.

use super::{connect, recovery, Config};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

const SOURCE_FENCE: &str = "database-relocation-intent.json";
const TARGET_FENCE: &str = "database-relocation-target.json";
const COMPLETE: &str = "database-relocation-complete.json";

fn normalized_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        bail!(
            "database relocation path must be absolute without parent traversal: {}",
            path.display()
        );
    }
    let mut existing = path;
    let mut missing = Vec::new();
    while fs::symlink_metadata(existing)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        missing.push(
            existing
                .file_name()
                .context("invalid database relocation path")?,
        );
        existing = existing
            .parent()
            .context("invalid database relocation path")?;
    }
    let mut resolved = existing.canonicalize()?;
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn regular_json(path: &Path) -> Result<Value> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        bail!(
            "database relocation file must be regular: {}",
            path.display()
        );
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub(super) fn selected_config(pointer: &Path) -> Result<PathBuf> {
    let value = regular_json(pointer)?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        bail!("unsupported active company configuration pointer");
    }
    let selected = value
        .get("selected_config")
        .and_then(Value::as_str)
        .context("active company configuration has no selected path")?;
    let path = PathBuf::from(selected);
    if !path.is_absolute() {
        bail!("active company configuration path must be absolute");
    }
    path.canonicalize().map_err(Into::into)
}

fn write_atomic(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().context("relocation file has no parent")?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".relocation-{}", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&serde_json::to_vec(value)?)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub(super) fn check_guard(config: &Config) -> Result<()> {
    let safety = &config.storage.safety;
    for (name, source) in [(SOURCE_FENCE, true), (TARGET_FENCE, false)] {
        let path = safety.join(name);
        let marker = match regular_json(&path) {
            Ok(marker) => marker,
            Err(error)
                if error
                    .root_cause()
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        let pointer = Path::new(
            marker
                .get("active_config")
                .and_then(Value::as_str)
                .context("relocation fence has no active config pointer")?,
        );
        let target = Path::new(
            marker
                .get("target_config")
                .and_then(Value::as_str)
                .context("relocation fence has no target config")?,
        );
        let selected = match selected_config(pointer) {
            Ok(selected) => selected,
            Err(error)
                if source
                    && error
                        .root_cause()
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        let target_selected = selected == target.canonicalize()?;
        if source && target_selected {
            bail!("old PostgreSQL target is fenced after relocation");
        }
        if !source && !target_selected {
            bail!("new PostgreSQL target is waiting for relocation cutover");
        }
        if !source {
            let complete = safety.join(COMPLETE);
            if !complete.exists() {
                bail!("new PostgreSQL target is waiting for relocation finalization");
            }
            let record = regular_json(&complete)?;
            if record != marker {
                bail!("database relocation completion marker does not match target fence");
            }
        }
    }
    Ok(())
}

fn copy_safety(source: &Path, target: &Path) -> Result<()> {
    if target.exists() {
        bail!("target safety root must not exist");
    }
    fs::create_dir(target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(target, fs::Permissions::from_mode(0o700))?;
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == SOURCE_FENCE || name == TARGET_FENCE || name == COMPLETE {
            continue;
        }
        let kind = entry.file_type()?;
        let destination = target.join(name);
        if kind.is_dir() {
            copy_safety(&entry.path(), &destination)?;
        } else if kind.is_file() {
            let mut input = File::open(entry.path())?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                output.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            std::io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        } else {
            bail!("safety root contains a symlink or special file");
        }
    }
    File::open(target)?.sync_all()?;
    Ok(())
}

#[cfg(debug_assertions)]
fn stop_at(phase: &str) {
    if std::env::var("AGENT_COSPACE_TEST_DB_RELOCATE_EXIT_AT")
        .ok()
        .as_deref()
        == Some(phase)
    {
        std::process::exit(91);
    }
}
#[cfg(not(debug_assertions))]
fn stop_at(_phase: &str) {}

pub(super) async fn relocate(
    source_config_file: &Path,
    target_config_file: &Path,
    active_config_file: &Path,
    backup: &Path,
    admin_user: &str,
    admin_password_file: &Path,
) -> Result<()> {
    if ![
        source_config_file,
        target_config_file,
        active_config_file,
        backup,
    ]
    .iter()
    .all(|p| p.is_absolute())
    {
        bail!("database relocation paths must be absolute");
    }
    let source_config_file = source_config_file.canonicalize()?;
    let target_config_file = target_config_file.canonicalize()?;
    if source_config_file == target_config_file {
        bail!("source and target configs must differ");
    }
    let source = super::read_config(&source_config_file)?;
    let target = super::read_config(&target_config_file)?;
    if source.database.host == target.database.host
        && source.database.port == target.database.port
        && source.database.name == target.database.name
    {
        bail!("target PostgreSQL database must differ from source");
    }
    let roots = [
        normalized_path(&source.storage.objects)?,
        normalized_path(&source.storage.safety)?,
        normalized_path(&target.storage.objects)?,
        normalized_path(&target.storage.safety)?,
    ];
    for (index, root) in roots.iter().enumerate() {
        if roots
            .iter()
            .skip(index + 1)
            .any(|other| overlaps(root, other))
        {
            bail!("source and target object and safety roots must be independent");
        }
    }
    for path in [
        source_config_file.as_path(),
        target_config_file.as_path(),
        active_config_file,
        backup,
    ] {
        let path = normalized_path(path)?;
        if roots.iter().any(|root| path.starts_with(root)) {
            bail!("relocation config, pointer and backup paths must be outside storage roots");
        }
    }
    check_guard(&source)?;
    if active_config_file.exists() {
        if selected_config(active_config_file)? != source_config_file {
            bail!("active configuration does not select the source database");
        }
    } else {
        write_atomic(
            active_config_file,
            &json!({"version":1,"selected_config":source_config_file}),
        )?;
    }
    let db_source = connect(&source).await?;
    recovery::writer_lock(&db_source)
        .await
        .context("source writer lock")?;
    recovery::backup_locked(&source, backup, &db_source)
        .await
        .context("source backup")?;
    stop_at("backed_up");
    copy_safety(&source.storage.safety, &target.storage.safety)?;
    let fence =
        json!({"version":1,"active_config":active_config_file,"target_config":target_config_file});
    write_atomic(&target.storage.safety.join(TARGET_FENCE), &fence)?;
    recovery::restore(&target, backup)
        .await
        .context("target restore")?;
    recovery::replay(&target, backup)
        .await
        .context("target safety replay")?;
    recovery::reset_admin(&target, admin_user, admin_password_file)
        .await
        .context("target admin reset")?;
    recovery::release(&target, backup)
        .await
        .context("target recovery release")?;
    let db_target = connect(&target).await?;
    let source_id: String = db_source
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let source_epoch: String = db_source
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    let target_id: String = db_target
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let target_epoch: String = db_target
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    if target_id != source_id || target_epoch == source_epoch {
        bail!("target instance identity or recovery epoch is invalid");
    }
    for table in [
        "projects",
        "project_members",
        "publications",
        "publication_revisions",
        "event_receipts",
        "sync_events",
    ] {
        let sql = format!("SELECT count(*) FROM {table}");
        let a: i64 = db_source.query_one(&sql, &[]).await?.get(0);
        let b: i64 = db_target.query_one(&sql, &[]).await?.get(0);
        if a != b {
            bail!("target {table} count differs from source");
        }
    }
    stop_at("restored");
    write_atomic(&source.storage.safety.join(SOURCE_FENCE), &fence)?;
    stop_at("fenced");
    write_atomic(
        active_config_file,
        &json!({"version":1,"selected_config":target_config_file}),
    )?;
    stop_at("switched");
    drop(db_source);
    finalize(&source_config_file, &target_config_file, active_config_file).await?;
    check_guard(&target)?;
    if check_guard(&source).is_ok() {
        bail!("old PostgreSQL target was not fenced");
    }
    println!("PostgreSQL target relocated; restore epoch {target_epoch}");
    Ok(())
}

pub(super) async fn finalize(
    source_config_file: &Path,
    target_config_file: &Path,
    active_config_file: &Path,
) -> Result<()> {
    let source_config_file = source_config_file.canonicalize()?;
    let target_config_file = target_config_file.canonicalize()?;
    if selected_config(active_config_file)? != target_config_file {
        bail!("active configuration does not select relocation target");
    }
    let source = super::read_config(&source_config_file)?;
    let target = super::read_config(&target_config_file)?;
    let fence =
        json!({"version":1,"active_config":active_config_file,"target_config":target_config_file});
    if regular_json(&source.storage.safety.join(SOURCE_FENCE))? != fence
        || regular_json(&target.storage.safety.join(TARGET_FENCE))? != fence
    {
        bail!("database relocation fences do not match");
    }
    let db_source = connect(&source).await?;
    recovery::writer_lock(&db_source).await?;
    let db_target = connect(&target).await?;
    let source_id: String = db_source
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let target_id: String = db_target
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let source_epoch: String = db_source
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    let target_epoch: String = db_target
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    if source_id != target_id || source_epoch == target_epoch {
        bail!("target identity or restore epoch does not match relocation");
    }
    for table in [
        "projects",
        "project_members",
        "publications",
        "publication_revisions",
        "event_receipts",
        "sync_events",
    ] {
        let sql = format!("SELECT count(*) FROM {table}");
        let a: i64 = db_source.query_one(&sql, &[]).await?.get(0);
        let b: i64 = db_target.query_one(&sql, &[]).await?.get(0);
        if a != b {
            bail!("target {table} count differs from source");
        }
    }
    write_atomic(&target.storage.safety.join(COMPLETE), &fence)?;
    Ok(())
}
