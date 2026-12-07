//! Owner-only performance cache. Every caller must complete an online server
//! authorization before reading a cached company object.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_OBJECT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 2048;

pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn private_dir(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o700))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_dir()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.permissions().mode() & 0o077 != 0
    {
        bail!("company cache directory is not private to the current user");
    }
    Ok(())
}

pub(crate) fn profile_root(
    instance_id: &str,
    user_id: &str,
    restore_epoch: &str,
) -> Result<PathBuf> {
    for value in [instance_id, user_id, restore_epoch] {
        uuid::Uuid::parse_str(value).context("invalid company cache identity")?;
    }
    #[cfg(debug_assertions)]
    let base = if let Some(value) = std::env::var_os("AGENT_COSPACE_TEST_CACHE_ROOT") {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            bail!("AGENT_COSPACE_TEST_CACHE_ROOT must be absolute");
        }
        fs::create_dir_all(&path)?;
        private_dir(&path)?;
        path
    } else {
        dirs::cache_dir()
            .context("OS cache directory is unavailable")?
            .join("agent-cospace")
    };
    #[cfg(not(debug_assertions))]
    let base = dirs::cache_dir()
        .context("OS cache directory is unavailable")?
        .join("agent-cospace");
    private_dir(&base)?;
    let company = base.join("company");
    private_dir(&company)?;
    let instance = company.join(instance_id);
    private_dir(&instance)?;
    let user = instance.join(user_id);
    private_dir(&user)?;
    let epoch = user.join(restore_epoch);
    private_dir(&epoch)?;
    let objects = epoch.join("objects");
    private_dir(&objects)?;
    Ok(epoch)
}

pub(crate) fn clear_profile(instance_id: &str, user_id: &str, restore_epoch: &str) -> Result<()> {
    let root = profile_root(instance_id, user_id, restore_epoch)?;
    fs::remove_dir_all(root)?;
    Ok(())
}

pub(crate) fn read_object(root: &Path, hash: &str) -> Option<Vec<u8>> {
    if !valid_hash(hash) {
        return None;
    }
    let path = root.join("objects").join(hash);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.permissions().mode() & 0o077 != 0
        || meta.len() > MAX_OBJECT_BYTES
    {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    if format!("{:x}", Sha256::digest(&bytes)) != hash {
        let _ = fs::remove_file(path);
        return None;
    }
    Some(bytes)
}

pub(crate) fn store_object(root: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    if !valid_hash(hash)
        || bytes.len() as u64 > MAX_OBJECT_BYTES
        || format!("{:x}", Sha256::digest(bytes)) != hash
    {
        bail!("invalid company cache object");
    }
    let objects = root.join("objects");
    private_dir(&objects)?;
    let temporary = objects.join(format!(".{hash}.{}", uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, objects.join(hash))?;
        File::open(&objects)?.sync_all()?;
        prune(&objects)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn prune(objects: &Path) -> Result<()> {
    let mut entries = Vec::new();
    let mut total = 0u64;
    for entry in fs::read_dir(objects)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(hash) = name.to_str() else { continue };
        if !valid_hash(hash) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if !meta.file_type().is_file() {
            continue;
        }
        total = total.saturating_add(meta.len());
        entries.push((
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
            entry.path(),
        ));
    }
    entries.sort_by_key(|item| item.0);
    let mut remaining = entries.len();
    for (_, size, path) in entries {
        if total <= MAX_CACHE_BYTES && remaining <= MAX_FILES {
            break;
        }
        fs::remove_file(path)?;
        total = total.saturating_sub(size);
        remaining -= 1;
    }
    Ok(())
}
