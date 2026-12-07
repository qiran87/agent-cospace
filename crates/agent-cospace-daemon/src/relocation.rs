//! Offline DATA relocation. The source stays intact. A target marker blocks
//! opening a partially copied destination until the CONFIG pointer switches.

use agent_cospace_archive::ArchiveStore;
use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn default_config_file() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("AGENT_COSPACE_TEST_CONFIG_FILE") {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            bail!("test CONFIG file must be absolute");
        }
        return Ok(path);
    }
    Ok(dirs::config_dir()
        .context("OS config directory is unavailable")?
        .join("agent-cospace/config/data-root.json"))
}

pub fn selected_root(config_file: &Path, default_root: &Path) -> Result<PathBuf> {
    let bytes = match fs::read(config_file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(default_root.to_path_buf())
        }
        Err(error) => return Err(error.into()),
    };
    if !fs::symlink_metadata(config_file)?.file_type().is_file() {
        bail!("DATA root pointer must be a regular file");
    }
    let pointer: Value = serde_json::from_slice(&bytes)?;
    if pointer.get("version").and_then(Value::as_u64) != Some(1) {
        bail!("unsupported DATA root pointer version");
    }
    let path = PathBuf::from(
        pointer
            .get("data_root")
            .and_then(Value::as_str)
            .context("DATA root pointer has no path")?,
    );
    if !path.is_absolute() {
        bail!("DATA root pointer must contain an absolute path");
    }
    Ok(path)
}

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    if !fs::symlink_metadata(path)?.file_type().is_dir() {
        bail!("relocation directory must not be a symlink");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().context("DATA pointer has no parent")?;
    private_dir(parent)?;
    let temp = parent.join(format!(".data-root-{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&serde_json::to_vec(value)?)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn copy_checked(source: &Path, target: &Path, expected_hash: Option<&str>) -> Result<String> {
    if !fs::symlink_metadata(source)?.file_type().is_file() {
        bail!(
            "DATA source object must be a regular file: {}",
            source.display()
        );
    }
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    output.sync_all()?;
    let hash = format!("{:x}", digest.finalize());
    if expected_hash.is_some_and(|expected| expected != hash) {
        bail!("DATA object checksum mismatch: {}", source.display());
    }
    Ok(hash)
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(debug_assertions)]
fn abort_if_test_phase(phase: &str) {
    if std::env::var("AGENT_COSPACE_TEST_RELOCATE_EXIT_AT")
        .ok()
        .as_deref()
        == Some(phase)
    {
        std::process::exit(91);
    }
}
#[cfg(not(debug_assertions))]
fn abort_if_test_phase(_phase: &str) {}

pub fn relocate_data(from: &Path, to: &Path, config_file: &Path) -> Result<()> {
    if !from.is_absolute() || !to.is_absolute() || !config_file.is_absolute() {
        bail!("DATA relocation paths must be absolute");
    }
    let from = from
        .canonicalize()
        .context("source DATA root is unavailable")?;
    let parent = to
        .parent()
        .context("destination DATA root has no parent")?
        .canonicalize()?;
    let to = parent.join(
        to.file_name()
            .context("destination DATA root has no name")?,
    );
    if from == to || from.starts_with(&to) || to.starts_with(&from) {
        bail!("source and destination DATA roots must be separate");
    }
    if config_file.starts_with(&from) || config_file.starts_with(&to) {
        bail!("CONFIG must be independent of both DATA roots");
    }
    match fs::symlink_metadata(&to) {
        Ok(_) => bail!("destination DATA root must not exist"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let configured = selected_root(config_file, &from)?;
    if configured.exists() && configured.canonicalize()? != from {
        bail!("CONFIG points to a different DATA root");
    }
    // Acquire the same exclusive lock as the local daemon before opening the
    // database. A live collector or uploader makes relocation fail closed.
    let lock_path = from.join("collector.lock");
    if let Ok(meta) = fs::symlink_metadata(&lock_path) {
        if !meta.file_type().is_file() {
            bail!("collector lock must be a regular file");
        }
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&lock_path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("stop the local daemon before relocating DATA");
        }
    }
    let archive = ArchiveStore::open(&from)?;
    let hashes = archive.checkpoint_for_relocation()?;
    drop(archive);
    fs::create_dir(&to)?;
    private_dir(&to)?;
    let marker = json!({"version":1,"config_file":config_file,"source_root":from,"new_root":to});
    write_json_atomic(&to.join("relocation-target.json"), &marker)?;
    let state_hash = copy_checked(&from.join("state.sqlite"), &to.join("state.sqlite"), None)?;
    let source_objects = from.join("archive/objects/sha256");
    let target_objects = to.join("archive/objects/sha256");
    private_dir(&to.join("archive"))?;
    private_dir(&to.join("archive/objects"))?;
    private_dir(&target_objects)?;
    for hash in &hashes {
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            bail!("archive manifest contains invalid object hash");
        }
        let relative = Path::new(&hash[..2]).join(&hash[2..4]).join(hash);
        let target = target_objects.join(&relative);
        private_dir(&target_objects.join(&hash[..2]))?;
        private_dir(target.parent().unwrap())?;
        copy_checked(&source_objects.join(&relative), &target, Some(hash))?;
        sync_dir(target.parent().unwrap())?;
    }
    sync_dir(&target_objects)?;
    sync_dir(&to)?;
    let verify =
        Connection::open_with_flags(to.join("state.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = verify.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        bail!("relocated DATA integrity check failed: {integrity}");
    }
    let count: i64 = verify.query_row(
        "SELECT count(DISTINCT object_hash) FROM revision_objects",
        [],
        |row| row.get(0),
    )?;
    if count as usize != hashes.len() {
        bail!("relocated DATA object manifest changed");
    }
    drop(verify);
    if hash_file(&to.join("state.sqlite"))? != state_hash {
        bail!("relocated DATA database checksum changed");
    }
    abort_if_test_phase("copied");
    write_json_atomic(&from.join("relocation-intent.json"), &marker)?;
    abort_if_test_phase("marked");
    write_json_atomic(config_file, &json!({"version":1,"data_root":to}))?;
    abort_if_test_phase("switched");
    let selected = selected_root(config_file, &from)?;
    if selected.canonicalize()? != to {
        bail!("DATA pointer did not switch");
    }
    drop(lock);
    Ok(())
}
