//! One bounded collection pass over sources explicitly enabled in DATA.
//! The UI/background owner can call this on startup and on a timer; a source
//! failure does not stop other enabled sources from being archived.

use crate::{import_file, import_opencode_session};
use agent_cospace_archive::ArchiveStore;
use anyhow::{bail, Context, Result};
use notify::{RecursiveMode, Watcher};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{atomic::AtomicBool, atomic::Ordering, Mutex};
use std::time::Duration;
use wake_core::adapters::create_adapters;
use wake_core::models::AgentId;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub enabled_sources: usize,
    pub discovered_sessions: usize,
    pub created_revisions: usize,
    pub unchanged_sessions: usize,
    pub failed_sessions: usize,
    pub failed_sources: usize,
}

pub fn enable_source(archive: &ArchiveStore, agent: AgentId, root: &Path) -> Result<()> {
    if !matches!(
        agent,
        AgentId::Codex | AgentId::ClaudeCode | AgentId::Opencode | AgentId::Workbuddy
    ) {
        bail!("this source has no Agent CoSpace archive importer");
    }
    let root = root
        .canonicalize()
        .context("source root is not accessible")?;
    if root == Path::new("/")
        || std::env::var_os("HOME").is_some_and(|home| root == Path::new(&home))
    {
        bail!("source root must identify a tool's session directory, not the whole home or disk");
    }
    let kind = std::fs::symlink_metadata(&root)?.file_type();
    if !kind.is_dir() && !(agent == AgentId::Opencode && kind.is_file()) {
        bail!("source root is not a supported directory or database file");
    }
    let adapter = create_adapters()
        .into_iter()
        .find(|adapter| adapter.agent() == agent)
        .context("source adapter unavailable")?
        .with_custom_root(root.clone());
    let data_roots = adapter.data_roots();
    if data_roots.is_empty() || data_roots.iter().any(|path| !path.starts_with(&root)) {
        bail!("source root does not contain a supported session location");
    }
    archive.set_collection_source(agent.as_str(), &root.to_string_lossy(), true)
}

pub fn disable_source(archive: &ArchiveStore, agent: AgentId, root: &Path) -> Result<()> {
    // The source may have been uninstalled or its volume detached. Disabling
    // must still be possible without touching the missing native directory.
    if !root.is_absolute()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        bail!("source root must be an absolute path without parent traversal");
    }
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(_) => {
            // macOS /var is commonly a symlink to /private/var. Preserve the
            // canonical identity saved on enable even after the source itself
            // disappears, by resolving the nearest surviving ancestor.
            let ancestor = root
                .ancestors()
                .find(|path| path.exists())
                .context("no accessible ancestor of source root")?;
            ancestor.canonicalize()?.join(root.strip_prefix(ancestor)?)
        }
    };
    archive.disable_collection_source(agent.as_str(), &root.to_string_lossy())
}

pub fn scan_once(archive: &ArchiveStore) -> Result<ScanReport> {
    let mut report = ScanReport::default();
    for source in archive
        .collection_sources()?
        .into_iter()
        .filter(|s| s.enabled)
    {
        report.enabled_sources += 1;
        if let Err(error) = scan_source(archive, &source.agent, &source.root, &mut report) {
            report.failed_sources += 1;
            archive.record_collection_issue(
                &source.agent,
                &source.root,
                "",
                issue_code(&error, "source_error"),
                &format!("{error:#}"),
            )?;
        }
    }
    Ok(report)
}

/// Development background owner. A separate lock ensures two collector loops
/// cannot scan the same DATA concurrently. File notifications prompt a bounded
/// scan after a short settle period; the periodic pass also recovers missed
/// notifications and discovers newly enabled roots. The product GUI and IPC
/// lifecycle still need to own its start and stop before this is a release flow.
#[cfg(unix)]
pub fn run_loop(archive: &ArchiveStore, interval: Duration) -> Result<()> {
    let _lock = acquire_owner_lock(archive)?;
    collection_loop(archive, interval, None, &Mutex::new(()))
}

#[cfg(unix)]
pub fn acquire_owner_lock(archive: &ArchiveStore) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let lock_path = archive.data_root().join("collector.lock");
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
        if !meta.file_type().is_file() {
            bail!("collector lock path must be a regular file");
        }
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("another collector owns this DATA root");
    }
    Ok(lock)
}

#[cfg(unix)]
pub(crate) fn collection_loop(
    archive: &ArchiveStore,
    interval: Duration,
    wake: Option<&AtomicBool>,
    scan_gate: &Mutex<()>,
) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx)?;
    let mut watched = std::collections::BTreeSet::new();
    let mut next_cleanup = std::time::Instant::now() + Duration::from_secs(3600);
    loop {
        let report = {
            let _guard = scan_gate.lock().unwrap();
            scan_once(archive)?
        };
        eprintln!(
            "collection pass: enabled={} created={} failed_sources={} failed_sessions={}",
            report.enabled_sources,
            report.created_revisions,
            report.failed_sources,
            report.failed_sessions
        );
        if std::time::Instant::now() >= next_cleanup {
            if let Err(error) = archive.cleanup_orphan_objects(Duration::from_secs(3600)) {
                eprintln!("archive orphan cleanup failed: {error:#}");
            }
            next_cleanup = std::time::Instant::now() + Duration::from_secs(3600);
        }
        // Refresh after every pass because source consent can change while the
        // owner is running. Failed watches are retried on the next pass.
        let current: std::collections::BTreeSet<_> = archive
            .collection_sources()?
            .into_iter()
            .filter(|source| source.enabled)
            .map(|source| {
                let root = std::path::PathBuf::from(source.root);
                if root.is_file() {
                    root.parent().unwrap_or(&root).to_path_buf()
                } else {
                    root
                }
            })
            .collect();
        for old in watched.difference(&current) {
            let _ = watcher.unwatch(old);
        }
        watched.retain(|root| current.contains(root));
        for root in current.difference(&watched).cloned().collect::<Vec<_>>() {
            if watcher.watch(&root, RecursiveMode::Recursive).is_ok() {
                watched.insert(root);
            }
        }
        let next_periodic = std::time::Instant::now() + interval;
        let first = loop {
            if wake.is_some_and(|flag| flag.swap(false, Ordering::SeqCst)) {
                break None;
            }
            let remaining = next_periodic.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break None;
            }
            let timeout = if wake.is_some() {
                remaining.min(Duration::from_millis(250))
            } else {
                remaining
            };
            match rx.recv_timeout(timeout) {
                Ok(event) => break Some(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("collection watcher disconnected")
                }
            }
        };
        let Some(first) = first else {
            continue;
        };
        if first.is_err() {
            continue; // The periodic pass remains the recovery path.
        }
        // Coalesce bursts, but never wait indefinitely on a busy writer.
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("collection watcher disconnected")
                }
            }
        }
    }
}

fn scan_source(
    archive: &ArchiveStore,
    agent_name: &str,
    root_name: &str,
    report: &mut ScanReport,
) -> Result<()> {
    archive.clear_collection_issues(agent_name, root_name)?;
    let agent = AgentId::from_str(agent_name).context("unsupported configured source")?;
    let root = Path::new(root_name);
    let adapter = create_adapters()
        .into_iter()
        .find(|adapter| adapter.agent() == agent)
        .context("source adapter unavailable")?
        .with_custom_root(root.to_path_buf());
    let references = adapter.list_session_files()?;
    let current_locators: std::collections::BTreeSet<_> = references
        .iter()
        .map(|reference| reference.file_path.as_str())
        .collect();
    for locator in archive.collection_seen_locators(agent_name, root_name)? {
        if !current_locators.contains(locator.as_str()) {
            let native_path = if agent == AgentId::Opencode {
                Path::new(locator.split('#').next().unwrap_or(&locator))
            } else {
                Path::new(&locator)
            };
            let (code, detail) = if agent != AgentId::Opencode && native_path.exists() {
                match std::fs::metadata(native_path) {
                    Ok(meta) if meta.len() == 0 => (
                        "source_truncated",
                        "Native session is empty; its previous archive remains readable",
                    ),
                    Ok(_) if std::fs::File::open(native_path).is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied) => (
                        "missing_permission",
                        "Native session cannot be read; its previous archive remains readable",
                    ),
                    _ => (
                        "source_unavailable",
                        "Previously archived native session is no longer discoverable; its archive remains readable",
                    ),
                }
            } else {
                (
                    "source_unavailable",
                    "Previously archived native session is no longer available; its archive remains readable",
                )
            };
            archive.record_collection_issue(agent_name, root_name, &locator, code, detail)?;
            if matches!(code, "missing_permission" | "source_truncated") {
                report.failed_sessions += 1;
            }
        }
    }
    let db_roots = adapter.data_roots();
    for reference in references {
        if !archive.collection_source_enabled(agent_name, root_name)? {
            break;
        }
        let identity_root = if agent == AgentId::Opencode {
            reference
                .file_path
                .split('#')
                .next()
                .unwrap_or(&reference.file_path)
        } else {
            root_name
        };
        let source_key = format!(
            "{}:{:x}:{}",
            agent_name,
            Sha256::digest(identity_root.as_bytes()),
            reference.native_id
        );
        if archive.local_session_deleted(&source_key)? {
            continue;
        }
        report.discovered_sessions += 1;
        let native_path = if agent == AgentId::Opencode {
            Path::new(
                reference
                    .file_path
                    .split('#')
                    .next()
                    .unwrap_or(&reference.file_path),
            )
        } else {
            Path::new(&reference.file_path)
        };
        if let Err(error) = std::fs::File::open(native_path) {
            report.failed_sessions += 1;
            let code = match error.kind() {
                std::io::ErrorKind::PermissionDenied => "missing_permission",
                std::io::ErrorKind::NotFound => "source_unavailable",
                _ => "source_error",
            };
            archive.record_collection_issue(
                agent_name,
                root_name,
                &reference.file_path,
                code,
                &format!("native session is unreadable: {error}"),
            )?;
            continue;
        }
        if archive.collection_seen(
            agent_name,
            root_name,
            &reference.file_path,
            reference.mtime_ms,
            reference.size,
        )? {
            report.unchanged_sessions += 1;
            continue;
        }
        let result = if agent == AgentId::Opencode {
            let suffix = format!("#{}", reference.native_id);
            let db_name = reference.file_path.strip_suffix(&suffix);
            let db =
                db_name.and_then(|name| db_roots.iter().find(|db| db.as_path() == Path::new(name)));
            match db {
                Some(db) => import_opencode_session(archive, db, &reference.native_id),
                None => {
                    report.failed_sessions += 1;
                    archive.record_collection_issue(
                        agent_name,
                        root_name,
                        &reference.file_path,
                        "source_unavailable",
                        "OpenCode database for this session is unavailable",
                    )?;
                    continue;
                }
            }
        } else {
            import_file(archive, agent, root, Path::new(&reference.file_path))
        };
        match result {
            Ok(receipt) => {
                archive.mark_collection_seen(
                    agent_name,
                    root_name,
                    &reference.file_path,
                    reference.mtime_ms,
                    reference.size,
                    &receipt.revision_id,
                )?;
                if receipt.created {
                    report.created_revisions += 1;
                } else {
                    report.unchanged_sessions += 1;
                }
            }
            Err(error) => {
                report.failed_sessions += 1;
                archive.record_collection_issue(
                    agent_name,
                    root_name,
                    &reference.file_path,
                    issue_code(&error, "parse_error"),
                    &format!("{error:#}"),
                )?;
            }
        }
    }
    Ok(())
}

fn issue_code(error: &anyhow::Error, default: &'static str) -> &'static str {
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return match io.kind() {
                std::io::ErrorKind::PermissionDenied => "missing_permission",
                std::io::ErrorKind::NotFound => "source_unavailable",
                _ => default,
            };
        }
    }
    default
}
