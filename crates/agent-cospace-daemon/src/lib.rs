//! Explicit source importer. Automatic collection and IPC are added only after
//! source consent and ownership have a durable product flow.

pub mod collector;
pub mod company;
mod company_cache;
pub mod connection;
pub mod export;
#[cfg(unix)]
pub mod ipc;
pub mod relocation;
pub mod sharing;

use agent_cospace_archive::{ArchiveMetadata, ArchiveStore, RevisionReceipt};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use wake_core::adapters::{capture_attachment_diagnostics, create_adapters, AttachmentDiagnostics};
use wake_core::models::{AgentId, SessionMeta, SidechainInfo, TranscriptMessage};

#[derive(Serialize)]
struct ParsedArchive<'a> {
    session_meta: &'a SessionMeta,
    mainline: &'a [TranscriptMessage],
    sidechains: &'a [SidechainInfo],
    sidechain_messages: &'a BTreeMap<String, Vec<TranscriptMessage>>,
    sidechain_raw_base64: &'a BTreeMap<String, String>,
    unknown_line_count: u32,
    attachment_diagnostics: AttachmentDiagnostics,
}

pub fn import_file(
    archive: &ArchiveStore,
    agent: AgentId,
    source_root: &Path,
    source: &Path,
) -> Result<RevisionReceipt> {
    let source_root = source_root
        .canonicalize()
        .with_context(|| format!("resolve source root {}", source_root.display()))?;
    let path = source
        .canonicalize()
        .with_context(|| format!("resolve {}", source.display()))?;
    let file_type = fs::symlink_metadata(source)?.file_type();
    if !file_type.is_file() {
        bail!("source must be a regular, non-symlink file");
    }
    let path_str = path.to_string_lossy();
    let adapter = create_adapters()
        .into_iter()
        .filter(|adapter| adapter.agent() == agent)
        .map(|adapter| adapter.with_custom_root(source_root.clone()))
        .find(|adapter| {
            adapter
                .data_roots()
                .iter()
                .any(|root| path.starts_with(root))
                && adapter.file_ref(&path).is_some()
        })
        .with_context(|| format!("no {} adapter accepts this source", agent.as_str()))?;
    if !adapter
        .data_roots()
        .iter()
        .any(|root| path.starts_with(root))
    {
        bail!("source is outside the configured {} roots", agent.as_str());
    }
    let reference = adapter
        .file_ref(&path)
        .context("source is not a supported session file")?;
    let raw = fs::read(&path)?;
    if raw.is_empty() {
        bail!("native session is empty; keeping the previous archived revision");
    }
    let (capture, mut attachment_diagnostics) = capture_attachment_diagnostics(|| -> Result<_> {
        if agent == AgentId::Codex && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            // Codex appends JSONL events. The final line can be a half-written
            // event, so parse a private snapshot of only complete event bytes.
            let prefix = complete_jsonl_prefix(&raw)?;
            let snapshot_root = tempfile::tempdir_in(archive.data_root().join("archive/staging"))?;
            let relative = path.strip_prefix(&source_root)?;
            let snapshot = snapshot_root.path().join(relative);
            fs::create_dir_all(snapshot.parent().context("snapshot has no parent")?)?;
            fs::write(&snapshot, prefix)?;
            let snapshot_adapter = adapter.with_custom_root(snapshot_root.path().to_path_buf());
            let snapshot_ref = snapshot_adapter
                .file_ref(&snapshot)
                .context("Codex adapter rejected a complete snapshot")?;
            Ok((
                prefix.to_vec(),
                snapshot_adapter.parse_transcript(&snapshot_ref)?,
            ))
        } else {
            Ok((raw.clone(), adapter.parse_transcript(&reference)?))
        }
    });
    let (captured_raw, parsed) = capture?;
    let after = fs::read(&path)?;
    // Codex was parsed from the captured prefix, so a later append is safe.
    // Other adapters still parse the live path: even an append can otherwise
    // leave parsed messages ahead of the raw bytes stored in this revision.
    if (agent == AgentId::Codex && !after.starts_with(&raw))
        || (agent != AgentId::Codex && after != raw)
    {
        bail!("source changed during archive capture; retry");
    }
    let meta = parsed.meta;
    let mut session_meta = meta.clone();
    session_meta.file_path = path_str.to_string();
    // SidechainInfo only describes native child transcripts. Keep their parsed
    // messages in the immutable revision too, so removing the source tree does
    // not turn an archived conversation into dangling links.
    let mut sidechain_messages = BTreeMap::new();
    let mut sidechain_raw_base64 = BTreeMap::new();
    for sidechain in &parsed.sidechains {
        let id = Path::new(&sidechain.id);
        if id.components().count() != 1
            || !matches!(
                id.components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            bail!("unsafe sidechain identifier");
        }
        let child = path
            .parent()
            .context("source has no parent")?
            .join(&meta.id)
            .join("subagents")
            .join(format!("{}.jsonl", sidechain.id));
        let before = if child.exists() {
            let kind = fs::symlink_metadata(&child)?.file_type();
            if !kind.is_file() || !child.canonicalize()?.starts_with(&source_root) {
                bail!("sidechain source is not a regular file inside the configured root");
            }
            Some(fs::read(&child)?)
        } else {
            None
        };
        let (messages, diagnostics) =
            capture_attachment_diagnostics(|| adapter.load_sidechain(&reference, &sidechain.id));
        attachment_diagnostics.add(diagnostics);
        let messages = messages?;
        if let Some(before) = before {
            if fs::read(&child)? != before {
                bail!("sidechain changed during capture; retry");
            }
            sidechain_raw_base64.insert(
                sidechain.id.clone(),
                base64::engine::general_purpose::STANDARD.encode(before),
            );
        } else if !messages.is_empty() {
            bail!("sidechain raw source is missing");
        }
        sidechain_messages.insert(sidechain.id.clone(), messages);
    }
    let root_hash = format!(
        "{:x}",
        Sha256::digest(source_root.to_string_lossy().as_bytes())
    );
    let trusted_created_at_ms = (agent == AgentId::Codex)
        .then(|| trusted_codex_creation(&captured_raw, &meta.id))
        .flatten();
    let metadata = ArchiveMetadata {
        source_key: format!("{}:{}:{}", agent.as_str(), root_hash, meta.id),
        agent: agent.as_str().to_owned(),
        native_session_id: meta.id,
        title: meta.title,
        initial_working_directory: (!meta.project_path.is_empty()).then_some(meta.project_path),
        source_locator: path_str.into_owned(),
        parser_version: env!("CARGO_PKG_VERSION").to_owned(),
        trusted_created_at_ms,
    };
    let body = serde_json::to_vec(&ParsedArchive {
        session_meta: &session_meta,
        mainline: &parsed.mainline,
        sidechains: &parsed.sidechains,
        sidechain_messages: &sidechain_messages,
        sidechain_raw_base64: &sidechain_raw_base64,
        unknown_line_count: parsed.unknown_line_count,
        attachment_diagnostics,
    })?;
    let captured_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    archive.commit(&metadata, &captured_raw, &body, captured_at_ms)
}

/// Capture one OpenCode session from a consistent SQLite online backup.
/// The archive raw stream contains only that session's rows; storing or
/// uploading the entire native database would disclose unrelated sessions.
pub fn import_opencode_session(
    archive: &ArchiveStore,
    source: &Path,
    native_id: &str,
) -> Result<RevisionReceipt> {
    let kind = fs::symlink_metadata(source)?.file_type();
    if !kind.is_file() {
        bail!("source database must be a regular, non-symlink file");
    }
    let source = source.canonicalize()?;
    let staging = tempfile::tempdir_in(archive.data_root().join("archive/staging"))?;
    let snapshot = staging.path().join(
        source
            .file_name()
            .context("source database has no file name")?,
    );
    let live = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    live.busy_timeout(Duration::from_secs(5))?;
    let mut copy = Connection::open(&snapshot)?;
    {
        let backup = Backup::new(&live, &mut copy)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if Instant::now() >= deadline {
                bail!("source database snapshot timed out; retry");
            }
            match backup.step(128)? {
                StepResult::Done => break,
                StepResult::More => {}
                StepResult::Busy | StepResult::Locked => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => bail!("source database snapshot did not complete"),
            }
        }
    }
    drop(live);

    let adapter = create_adapters()
        .into_iter()
        .find(|adapter| adapter.agent() == AgentId::Opencode)
        .context("OpenCode adapter unavailable")?
        .with_custom_root(snapshot.clone());
    let reference = adapter
        .list_session_files()?
        .into_iter()
        .find(|reference| reference.native_id == native_id)
        .context("OpenCode session not found or has no content in the snapshot")?;
    let (parsed, attachment_diagnostics) =
        capture_attachment_diagnostics(|| adapter.parse_transcript(&reference));
    let parsed = parsed?;
    let raw = raw_opencode_rows(&copy, native_id)?;
    let source_locator = format!("{}#{native_id}", source.display());
    let trusted_created_at_ms = trusted_opencode_creation(&copy, native_id);
    let mut session_meta = parsed.meta.clone();
    session_meta.file_path = source_locator.clone();
    let metadata = ArchiveMetadata {
        source_key: format!(
            "opencode:{:x}:{}",
            Sha256::digest(source.to_string_lossy().as_bytes()),
            parsed.meta.id
        ),
        agent: AgentId::Opencode.as_str().to_owned(),
        native_session_id: parsed.meta.id,
        title: parsed.meta.title,
        initial_working_directory: (!parsed.meta.project_path.is_empty())
            .then_some(parsed.meta.project_path),
        source_locator,
        parser_version: env!("CARGO_PKG_VERSION").to_owned(),
        trusted_created_at_ms,
    };
    let sidechain_messages = BTreeMap::<String, Vec<TranscriptMessage>>::new();
    let sidechain_raw_base64 = BTreeMap::<String, String>::new();
    let body = serde_json::to_vec(&ParsedArchive {
        session_meta: &session_meta,
        mainline: &parsed.mainline,
        sidechains: &parsed.sidechains,
        sidechain_messages: &sidechain_messages,
        sidechain_raw_base64: &sidechain_raw_base64,
        unknown_line_count: parsed.unknown_line_count,
        attachment_diagnostics,
    })?;
    let captured_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    archive.commit(&metadata, &raw, &body, captured_at_ms)
}

fn trusted_opencode_creation(db: &Connection, native_id: &str) -> Option<i64> {
    // These are native session rows from the consistent SQLite snapshot.
    // Older schemas without time_created remain unclassified.
    for table in ["session_v2", "session"] {
        let sql = format!("SELECT time_created FROM {table} WHERE id=?1");
        let Ok(mut statement) = db.prepare(&sql) else {
            continue;
        };
        let value = statement
            .query_row([native_id], |row| row.get::<_, Option<i64>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        if let Some(value) = value.filter(|value| *value > 0) {
            return Some(value);
        }
    }
    None
}

fn trusted_codex_creation(raw: &[u8], native_id: &str) -> Option<i64> {
    let first = raw.split(|byte| *byte == b'\n').next()?;
    let row: serde_json::Value = serde_json::from_slice(first).ok()?;
    let (id, timestamp) = if row.get("type")?.as_str()? == "session_meta" {
        (
            row.pointer("/payload/id")?.as_str()?,
            row.get("timestamp")?.as_str()?,
        )
    } else {
        return None;
    };
    if id != native_id {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|date| date.timestamp_millis())
}

fn raw_opencode_rows(db: &Connection, native_id: &str) -> Result<Vec<u8>> {
    let mut tables = serde_json::Map::new();
    for (table, key) in [
        ("session", "id"),
        ("session_v2", "id"),
        ("message", "session_id"),
        ("part", "session_id"),
        ("session_message", "session_id"),
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            continue;
        }
        // Table and key are fixed literals above; the session ID is bound.
        let mut stmt = db.prepare(&format!(
            "SELECT rowid AS __rowid,* FROM {table} WHERE {key}=?1 ORDER BY rowid"
        ))?;
        let columns: Vec<String> = stmt
            .column_names()
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let rows = stmt.query_map([native_id], |row| {
            let mut fields = serde_json::Map::new();
            for (i, name) in columns.iter().enumerate() {
                let value = match row.get_ref(i)? {
                    ValueRef::Null => serde_json::Value::Null,
                    ValueRef::Integer(v) => v.into(),
                    ValueRef::Real(v) => serde_json::json!(v),
                    ValueRef::Text(v) => String::from_utf8_lossy(v).into_owned().into(),
                    ValueRef::Blob(v) => serde_json::json!({
                        "hex": v.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
                    }),
                };
                fields.insert(name.clone(), value);
            }
            Ok(serde_json::Value::Object(fields))
        })?;
        tables.insert(
            table.to_owned(),
            serde_json::Value::Array(rows.collect::<rusqlite::Result<Vec<_>>>()?),
        );
    }
    if tables
        .get("session")
        .or_else(|| tables.get("session_v2"))
        .and_then(serde_json::Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        bail!("snapshot does not contain the requested OpenCode session");
    }
    Ok(serde_json::to_vec(&serde_json::json!({
        "format": "opencode-sqlite-session-v1",
        "native_session_id": native_id,
        "tables": tables,
    }))?)
}

fn complete_jsonl_prefix(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.is_empty() {
        bail!("source has no complete events yet");
    }
    let after_last_newline = bytes
        .rsplit(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    if after_last_newline.is_empty()
        || serde_json::from_slice::<serde_json::Value>(after_last_newline).is_ok()
    {
        return Ok(bytes);
    }
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if end == 0 {
        bail!("source has no complete events yet");
    }
    Ok(&bytes[..end])
}
