//! Durable, source-independent session archive. The Wake search index is never
//! used as the authority for transcript content.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

pub mod index;

const LAYOUT_VERSION: &str = "9";
const CHUNK_SIZE: usize = 4 * 1024 * 1024;
const DEFAULT_MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS archive_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
  session_id TEXT PRIMARY KEY,
  source_key TEXT NOT NULL UNIQUE,
  latest_revision_id TEXT,
  created_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS revisions (
  revision_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(session_id),
  revision_seq INTEGER NOT NULL DEFAULT 0,
  metadata_json TEXT NOT NULL,
  captured_at_ms INTEGER NOT NULL,
  raw_hash TEXT NOT NULL,
  parsed_hash TEXT NOT NULL,
  raw_size INTEGER NOT NULL,
  parsed_size INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS revisions_by_session
  ON revisions(session_id, captured_at_ms);
CREATE TABLE IF NOT EXISTS revision_objects (
  revision_id TEXT NOT NULL REFERENCES revisions(revision_id),
  kind TEXT NOT NULL CHECK (kind IN ('raw', 'parsed')),
  ordinal INTEGER NOT NULL,
  object_hash TEXT NOT NULL,
  PRIMARY KEY (revision_id, kind, ordinal)
);
CREATE TABLE IF NOT EXISTS company_push_jobs (
  job_key TEXT PRIMARY KEY,
  server_url TEXT NOT NULL,
  server_instance_id TEXT NOT NULL,
  restore_epoch TEXT NOT NULL,
  user_id TEXT NOT NULL,
  device_id TEXT NOT NULL,
  project_id TEXT NOT NULL,
  source_key TEXT NOT NULL,
  revision_id TEXT NOT NULL,
  event_id TEXT NOT NULL,
  binding_id TEXT,
  binding_generation INTEGER,
  upload_id TEXT,
  publication_id TEXT
);
CREATE TABLE IF NOT EXISTS company_connection (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  server_url TEXT NOT NULL,
  server_instance_id TEXT NOT NULL,
  restore_epoch TEXT NOT NULL,
  username TEXT NOT NULL,
  user_id TEXT NOT NULL,
  device_id TEXT NOT NULL,
  credential_ref TEXT NOT NULL,
  reconnect_required INTEGER NOT NULL DEFAULT 0 CHECK (reconnect_required IN (0,1)),
  reconnect_reason TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS company_known_devices (
  server_instance_id TEXT NOT NULL,
  username TEXT NOT NULL,
  device_id TEXT NOT NULL,
  PRIMARY KEY(server_instance_id,username)
);
CREATE TABLE IF NOT EXISTS company_share_bindings (
  binding_id TEXT PRIMARY KEY,
  server_instance_id TEXT NOT NULL,
  restore_epoch TEXT NOT NULL,
  user_id TEXT NOT NULL,
  device_id TEXT NOT NULL,
  project_id TEXT NOT NULL,
  local_directory TEXT NOT NULL,
  history_mode TEXT NOT NULL CHECK (history_mode IN ('all','new')),
  state TEXT NOT NULL CHECK (state IN ('active','suspended','paused','cancelled')),
  generation INTEGER NOT NULL,
  confirmed_at_ms INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS active_company_binding_directory ON company_share_bindings(server_instance_id,restore_epoch,user_id,device_id,local_directory) WHERE state!='cancelled';
CREATE TABLE IF NOT EXISTS company_share_exclusions (
  binding_id TEXT NOT NULL REFERENCES company_share_bindings(binding_id),
  source_key TEXT NOT NULL,
  PRIMARY KEY(binding_id,source_key)
);
CREATE TABLE IF NOT EXISTS company_scope_exclusion_requests (
  binding_id TEXT PRIMARY KEY REFERENCES company_share_bindings(binding_id),
  source_key TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS company_source_suppression (
  server_instance_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  project_id TEXT NOT NULL,
  source_key TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('suppressed','approved')),
  previous_publication_id TEXT,
  approval_id TEXT,
  PRIMARY KEY(server_instance_id,user_id,project_id,source_key)
);
CREATE TABLE IF NOT EXISTS company_share_baseline (
  binding_id TEXT NOT NULL REFERENCES company_share_bindings(binding_id),
  source_key TEXT NOT NULL,
  PRIMARY KEY(binding_id,source_key)
);
CREATE TABLE IF NOT EXISTS company_binding_operations (
  binding_id TEXT PRIMARY KEY REFERENCES company_share_bindings(binding_id),
  operation_id TEXT NOT NULL UNIQUE,
  expected_generation INTEGER NOT NULL,
  target_state TEXT NOT NULL CHECK (target_state IN ('active','paused','cancelled'))
);
CREATE TABLE IF NOT EXISTS company_upload_queue (
  binding_id TEXT NOT NULL REFERENCES company_share_bindings(binding_id),
  source_key TEXT NOT NULL,
  revision_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending','confirmed','blocked')),
  last_error TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  next_attempt_ms INTEGER NOT NULL DEFAULT 0,
  last_confirmed_revision_id TEXT,
  last_confirmed_at_ms INTEGER,
  PRIMARY KEY(binding_id,source_key)
);
CREATE TABLE IF NOT EXISTS collection_sources (
  agent TEXT NOT NULL,
  root TEXT NOT NULL,
  enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
  PRIMARY KEY (agent, root)
);
CREATE TABLE IF NOT EXISTS collection_seen (
  agent TEXT NOT NULL,
  root TEXT NOT NULL,
  locator TEXT NOT NULL,
  mtime_ms INTEGER NOT NULL,
  size_bytes INTEGER NOT NULL,
  revision_id TEXT NOT NULL,
  PRIMARY KEY (agent, root, locator)
);
CREATE TABLE IF NOT EXISTS collection_issues (
  agent TEXT NOT NULL,
  root TEXT NOT NULL,
  locator TEXT NOT NULL,
  code TEXT NOT NULL,
  detail TEXT NOT NULL,
  observed_at_ms INTEGER NOT NULL,
  PRIMARY KEY (agent, root, locator)
);
CREATE TABLE IF NOT EXISTS local_session_state (
  source_key TEXT PRIMARY KEY,
  agent TEXT NOT NULL,
  native_session_id TEXT NOT NULL,
  source_locator TEXT NOT NULL,
  title TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('hidden','deleted')),
  changed_at_ms INTEGER NOT NULL
);
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveMetadata {
    pub source_key: String,
    pub agent: String,
    pub native_session_id: String,
    pub title: String,
    pub initial_working_directory: Option<String>,
    pub source_locator: String,
    pub parser_version: String,
    /// Native session creation time verified by the importer; never file mtime.
    #[serde(default)]
    pub trusted_created_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionReceipt {
    pub source_key: String,
    pub session_id: String,
    pub revision_id: String,
    pub source_seq: i64,
    pub created: bool,
}

#[derive(Debug, Clone)]
pub struct ArchivedRevision {
    pub receipt: RevisionReceipt,
    pub metadata: ArchiveMetadata,
    pub captured_at_ms: i64,
    pub raw: Vec<u8>,
    pub parsed: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedSessionSummary {
    pub source_key: String,
    pub latest_revision_id: String,
    pub metadata: ArchiveMetadata,
    pub revision_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalSessionState {
    pub source_key: String,
    pub agent: String,
    pub native_session_id: String,
    pub source_locator: String,
    pub title: String,
    pub state: String,
    pub changed_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectionSource {
    pub agent: String,
    pub root: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectionIssue {
    pub agent: String,
    pub root: String,
    pub locator: String,
    pub code: String,
    pub detail: String,
    pub observed_at_ms: i64,
}

pub struct PushIdentity<'a> {
    pub server_url: &'a str,
    pub server_instance_id: &'a str,
    pub restore_epoch: &'a str,
    pub user_id: &'a str,
    pub device_id: &'a str,
    pub project_id: &'a str,
    pub source_key: &'a str,
    pub revision_id: &'a str,
}

pub struct PushJob {
    pub job_key: String,
    pub event_id: String,
    pub binding_id: Option<String>,
    pub binding_generation: Option<i64>,
    pub upload_id: Option<String>,
    pub publication_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompanyConnection {
    pub server_url: String,
    pub server_instance_id: String,
    pub restore_epoch: String,
    pub username: String,
    pub user_id: String,
    pub device_id: String,
    /// Only a Keychain lookup key. No token is stored in DATA.
    pub credential_ref: String,
    pub reconnect_required: bool,
    #[serde(default)]
    pub reconnect_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalShareBinding {
    pub binding_id: String,
    pub server_instance_id: String,
    pub restore_epoch: String,
    pub user_id: String,
    pub device_id: String,
    pub project_id: String,
    pub local_directory: String,
    pub history_mode: String,
    pub state: String,
    pub generation: i64,
    pub confirmed_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct PendingBindingOperation {
    pub binding_id: String,
    pub operation_id: String,
    pub expected_generation: i64,
    pub target_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedUpload {
    pub binding: LocalShareBinding,
    pub source_key: String,
    pub revision_id: String,
    pub attempts: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanyUploadStatus {
    pub binding_id: String,
    pub source_key: String,
    pub revision_id: String,
    pub state: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub last_confirmed_revision_id: Option<String>,
    pub last_confirmed_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuppressedSource {
    pub project_id: String,
    pub source_key: String,
    pub previous_publication_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExcludedSource {
    pub binding_id: String,
    pub source_key: String,
}

pub struct ArchiveStore {
    data_root: PathBuf,
    min_free_bytes: u64,
    conn: Mutex<Connection>,
    object_gate: Mutex<()>,
}

impl ArchiveStore {
    pub fn company_connection(&self) -> Result<Option<CompanyConnection>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT server_url,server_instance_id,restore_epoch,username,user_id,device_id,credential_ref,reconnect_required,reconnect_reason FROM company_connection WHERE singleton=1",
            [],
            |r| Ok(CompanyConnection {
                server_url:r.get(0)?,server_instance_id:r.get(1)?,restore_epoch:r.get(2)?,username:r.get(3)?,user_id:r.get(4)?,device_id:r.get(5)?,credential_ref:r.get(6)?,reconnect_required:r.get::<_,i64>(7)? != 0,reconnect_reason:r.get(8)?,
            }),
        ).optional().map_err(Into::into)
    }

    pub fn save_company_connection(&self, profile: &CompanyConnection) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO company_connection(singleton,server_url,server_instance_id,restore_epoch,username,user_id,device_id,credential_ref,reconnect_required,reconnect_reason) VALUES(1,?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(singleton) DO UPDATE SET server_url=excluded.server_url,server_instance_id=excluded.server_instance_id,restore_epoch=excluded.restore_epoch,username=excluded.username,user_id=excluded.user_id,device_id=excluded.device_id,credential_ref=excluded.credential_ref,reconnect_required=excluded.reconnect_required,reconnect_reason=excluded.reconnect_reason",
            params![profile.server_url,profile.server_instance_id,profile.restore_epoch,profile.username,profile.user_id,profile.device_id,profile.credential_ref,profile.reconnect_required as i64,profile.reconnect_reason],
        )?;
        tx.execute(
            "INSERT INTO company_known_devices(server_instance_id,username,device_id) VALUES(?1,?2,?3) ON CONFLICT(server_instance_id,username) DO UPDATE SET device_id=excluded.device_id",
            params![profile.server_instance_id, profile.username, profile.device_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn known_company_device(
        &self,
        server_instance_id: &str,
        username: &str,
    ) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT device_id FROM company_known_devices WHERE server_instance_id=?1 AND username=?2",
            params![server_instance_id,username],
            |row| row.get(0),
        ).optional().map_err(Into::into)
    }

    pub fn freeze_company_connection(
        &self,
        profile: &CompanyConnection,
        reason: &str,
    ) -> Result<()> {
        if !matches!(reason, "instance_changed" | "restore_changed") {
            bail!("invalid company reconnection reason");
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE company_connection SET reconnect_required=1,reconnect_reason=?7 WHERE singleton=1 AND server_url=?1 AND server_instance_id=?2 AND restore_epoch=?3 AND user_id=?4 AND device_id=?5 AND credential_ref=?6",
            params![profile.server_url,profile.server_instance_id,profile.restore_epoch,profile.user_id,profile.device_id,profile.credential_ref,reason],
        )?;
        if changed != 1 {
            bail!("company connection changed while freezing old sharing state");
        }
        tx.execute(
            "UPDATE company_share_bindings SET state='suspended' WHERE server_instance_id=?1 AND restore_epoch=?2 AND user_id=?3 AND device_id=?4 AND state='active'",
            params![profile.server_instance_id,profile.restore_epoch,profile.user_id,profile.device_id],
        )?;
        tx.execute(
            "DELETE FROM company_binding_operations WHERE target_state='active' AND binding_id IN (SELECT binding_id FROM company_share_bindings WHERE server_instance_id=?1 AND restore_epoch=?2 AND user_id=?3 AND device_id=?4)",
            params![profile.server_instance_id,profile.restore_epoch,profile.user_id,profile.device_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear_company_connection(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("DELETE FROM company_connection WHERE singleton=1", [])?;
        Ok(())
    }

    pub fn suppressed_company_sources(
        &self,
        profile: &CompanyConnection,
    ) -> Result<Vec<SuppressedSource>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT project_id,source_key,previous_publication_id FROM company_source_suppression WHERE server_instance_id=?1 AND user_id=?2 AND state='suppressed' ORDER BY project_id,source_key")?;
        let rows = stmt
            .query_map(
                params![profile.server_instance_id, profile.user_id],
                |row| {
                    Ok(SuppressedSource {
                        project_id: row.get(0)?,
                        source_key: row.get(1)?,
                        previous_publication_id: row.get(2)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn suppress_company_source(
        &self,
        profile: &CompanyConnection,
        project_id: &str,
        source_key: &str,
        publication_id: Option<&str>,
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO company_source_suppression(server_instance_id,user_id,project_id,source_key,state,previous_publication_id,approval_id) VALUES(?1,?2,?3,?4,'suppressed',?5,NULL) ON CONFLICT(server_instance_id,user_id,project_id,source_key) DO UPDATE SET state='suppressed',previous_publication_id=COALESCE(excluded.previous_publication_id,company_source_suppression.previous_publication_id),approval_id=NULL",
            params![profile.server_instance_id,profile.user_id,project_id,source_key,publication_id])?;
        tx.execute("UPDATE company_upload_queue SET state='blocked',last_error=NULL WHERE source_key=?1 AND binding_id IN (SELECT binding_id FROM company_share_bindings WHERE server_instance_id=?2 AND user_id=?3 AND project_id=?4)",
            params![source_key,profile.server_instance_id,profile.user_id,project_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn company_reshare_approval(
        &self,
        profile: &CompanyConnection,
        project_id: &str,
        source_key: &str,
    ) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row: Option<(String,Option<String>)> = conn.query_row("SELECT state,approval_id FROM company_source_suppression WHERE server_instance_id=?1 AND user_id=?2 AND project_id=?3 AND source_key=?4",
            params![profile.server_instance_id,profile.user_id,project_id,source_key], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
        match row {
            Some((state, _)) if state == "suppressed" => {
                bail!("withdrawn session requires explicit desktop confirmation")
            }
            Some((state, approval)) if state == "approved" => Ok(approval),
            _ => Ok(None),
        }
    }

    pub fn approve_company_reshare(
        &self,
        profile: &CompanyConnection,
        project_id: &str,
        source_key: &str,
        binding_id: &str,
        approval_id: &str,
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let revision_id: String = tx
            .query_row(
                "SELECT latest_revision_id FROM sessions WHERE source_key=?1",
                [source_key],
                |row| row.get(0),
            )
            .context("archived session is unavailable")?;
        let binding: Option<i64> = tx.query_row("SELECT 1 FROM company_share_bindings WHERE binding_id=?1 AND server_instance_id=?2 AND restore_epoch=?3 AND user_id=?4 AND device_id=?5 AND project_id=?6 AND state='active'",
            params![binding_id,profile.server_instance_id,profile.restore_epoch,profile.user_id,profile.device_id,project_id], |row| row.get(0)).optional()?;
        if binding.is_none() {
            bail!("an active confirmed binding is required before re-sharing");
        }
        let changed = tx.execute("UPDATE company_source_suppression SET state='approved',approval_id=?5 WHERE server_instance_id=?1 AND user_id=?2 AND project_id=?3 AND source_key=?4 AND state='suppressed'",
            params![profile.server_instance_id,profile.user_id,project_id,source_key,approval_id])?;
        if changed != 1 {
            bail!("this session is not awaiting explicit re-sharing");
        }
        tx.execute("INSERT INTO company_upload_queue(binding_id,source_key,revision_id,state,attempts,last_error,next_attempt_ms) VALUES(?1,?2,?3,'pending',0,NULL,0) ON CONFLICT(binding_id,source_key) DO UPDATE SET revision_id=excluded.revision_id,state='pending',attempts=0,last_error=NULL,next_attempt_ms=0",
            params![binding_id,source_key,revision_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn include_company_source(
        &self,
        profile: &CompanyConnection,
        binding_id: &str,
        source_key: &str,
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let directory: String = tx.query_row(
            "SELECT local_directory FROM company_share_bindings WHERE binding_id=?1 AND server_instance_id=?2 AND restore_epoch=?3 AND user_id=?4 AND device_id=?5 AND state='active'",
            params![binding_id, profile.server_instance_id, profile.restore_epoch, profile.user_id, profile.device_id],
            |row| row.get(0),
        ).context("an active confirmed binding is required")?;
        let excluded: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM company_share_exclusions WHERE binding_id=?1 AND source_key=?2",
                params![binding_id, source_key],
                |row| row.get(0),
            )
            .optional()?;
        if excluded.is_some() {
            bail!("this session is excluded from sharing");
        }
        let suppressed: Option<i64> = tx.query_row(
            "SELECT 1 FROM company_source_suppression s JOIN company_share_bindings b ON b.server_instance_id=s.server_instance_id AND b.user_id=s.user_id AND b.project_id=s.project_id WHERE b.binding_id=?1 AND s.source_key=?2 AND s.state='suppressed'",
            params![binding_id, source_key], |row| row.get(0),
        ).optional()?;
        if suppressed.is_some() {
            bail!("withdrawn session requires the re-share confirmation");
        }
        let existing: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM company_upload_queue WHERE binding_id=?1 AND source_key=?2",
                params![binding_id, source_key],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            bail!("this session is already included in sharing");
        }
        let other_assignment: Option<i64> = tx.query_row(
            "SELECT 1 FROM company_upload_queue q JOIN company_share_bindings b ON b.binding_id=q.binding_id WHERE q.source_key=?1 AND q.binding_id!=?2 AND b.server_instance_id=?3 AND b.user_id=?4 AND b.restore_epoch=?5 AND b.state!='cancelled' LIMIT 1",
            params![source_key,binding_id,profile.server_instance_id,profile.user_id,profile.restore_epoch],
            |row| row.get(0),
        ).optional()?;
        if other_assignment.is_some() {
            bail!("this session already belongs to another company binding");
        }
        let (revision_id, metadata_json): (String, String) = tx.query_row(
            "SELECT r.revision_id,r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id WHERE s.source_key=?1",
            [source_key], |row| Ok((row.get(0)?,row.get(1)?)),
        ).context("archived session is unavailable")?;
        let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
        if !directory_matches(&metadata, Path::new(&directory)) {
            bail!("session is outside the confirmed directory");
        }
        tx.execute(
            "INSERT INTO company_upload_queue(binding_id,source_key,revision_id,state,attempts,last_error,next_attempt_ms) VALUES(?1,?2,?3,'pending',0,NULL,0)",
            params![binding_id, source_key, revision_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn company_exclusions(&self) -> Result<Vec<ExcludedSource>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT binding_id,source_key FROM company_share_exclusions ORDER BY binding_id,source_key")?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ExcludedSource {
                    binding_id: row.get(0)?,
                    source_key: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Stop this source locally in the same transaction that requests a
    /// server-side generation block. Other sources resume automatically only
    /// after the server confirms the block.
    pub fn begin_company_exclusion(
        &self,
        profile: &CompanyConnection,
        binding_id: &str,
        source_key: &str,
        pause_operation_id: &str,
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let (directory, generation): (String, i64) = tx.query_row(
            "SELECT local_directory,generation FROM company_share_bindings WHERE binding_id=?1 AND server_instance_id=?2 AND restore_epoch=?3 AND user_id=?4 AND device_id=?5 AND state='active'",
            params![binding_id,profile.server_instance_id,profile.restore_epoch,profile.user_id,profile.device_id],
            |row| Ok((row.get(0)?,row.get(1)?)),
        ).context("an active confirmed binding is required")?;
        let metadata_json: String = tx.query_row(
            "SELECT r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id WHERE s.source_key=?1",
            [source_key], |row| row.get(0),
        ).context("archived session is unavailable")?;
        let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
        if !directory_matches(&metadata, Path::new(&directory)) {
            bail!("session is outside the confirmed directory");
        }
        let existing: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM company_share_exclusions WHERE binding_id=?1 AND source_key=?2",
                params![binding_id, source_key],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            bail!("this session is already excluded");
        }
        tx.execute(
            "INSERT INTO company_share_exclusions(binding_id,source_key) VALUES(?1,?2)",
            params![binding_id, source_key],
        )?;
        tx.execute("UPDATE company_upload_queue SET state='blocked',last_error=NULL WHERE binding_id=?1 AND source_key=?2", params![binding_id,source_key])?;
        tx.execute(
            "INSERT INTO company_scope_exclusion_requests(binding_id,source_key) VALUES(?1,?2)",
            params![binding_id, source_key],
        )?;
        tx.execute(
            "UPDATE company_share_bindings SET state='paused' WHERE binding_id=?1",
            [binding_id],
        )?;
        tx.execute("INSERT INTO company_binding_operations(binding_id,operation_id,expected_generation,target_state) VALUES(?1,?2,?3,'paused')",
            params![binding_id,pause_operation_id,generation])?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending_company_exclusion_bindings(&self) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT binding_id FROM company_scope_exclusion_requests ORDER BY binding_id",
        )?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn resume_after_company_exclusion(
        &self,
        binding_id: &str,
        operation_id: &str,
    ) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let generation: Option<i64> = tx.query_row(
            "SELECT b.generation FROM company_share_bindings b JOIN company_scope_exclusion_requests r ON r.binding_id=b.binding_id WHERE b.binding_id=?1 AND b.state='paused' AND NOT EXISTS(SELECT 1 FROM company_binding_operations o WHERE o.binding_id=b.binding_id)",
            [binding_id], |row| row.get(0),
        ).optional()?;
        let Some(generation) = generation else {
            return Ok(false);
        };
        tx.execute("INSERT INTO company_binding_operations(binding_id,operation_id,expected_generation,target_state) VALUES(?1,?2,?3,'active')",
            params![binding_id,operation_id,generation])?;
        tx.execute(
            "DELETE FROM company_scope_exclusion_requests WHERE binding_id=?1",
            [binding_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn save_company_binding(
        &self,
        binding: &LocalShareBinding,
        excluded: &[String],
    ) -> Result<()> {
        if binding.state != "active" || !["all", "new"].contains(&binding.history_mode.as_str()) {
            bail!("invalid confirmed company binding");
        }
        let directory = Path::new(&binding.local_directory);
        if !directory.is_absolute() || directory == Path::new("/") {
            bail!("company binding needs a specific absolute directory");
        }
        let directory = directory
            .canonicalize()
            .context("company binding directory is not accessible")?;
        let directory_text = directory.to_string_lossy().into_owned();
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO company_share_bindings(binding_id,server_instance_id,restore_epoch,user_id,device_id,project_id,local_directory,history_mode,state,generation,confirmed_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![binding.binding_id,binding.server_instance_id,binding.restore_epoch,binding.user_id,binding.device_id,binding.project_id,directory_text,binding.history_mode,binding.state,binding.generation,binding.confirmed_at_ms],
        )?;
        for key in excluded {
            tx.execute("INSERT OR IGNORE INTO company_share_exclusions(binding_id,source_key) VALUES(?1,?2)", params![binding.binding_id,key])?;
        }
        let mut stmt = tx.prepare("SELECT s.source_key,r.revision_id,r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for (key, revision_id, metadata_json) in rows {
            tx.execute(
                "INSERT OR IGNORE INTO company_share_baseline(binding_id,source_key) VALUES(?1,?2)",
                params![binding.binding_id, key],
            )?;
            if binding.history_mode != "all" || excluded.contains(&key) {
                continue;
            }
            let suppressed: Option<i64> = tx.query_row("SELECT 1 FROM company_source_suppression WHERE server_instance_id=?1 AND user_id=?2 AND project_id=?3 AND source_key=?4 AND state='suppressed'",
                params![binding.server_instance_id,binding.user_id,binding.project_id,key], |row| row.get(0)).optional()?;
            if suppressed.is_some() {
                continue;
            }
            let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
            if directory_matches(&metadata, &directory) {
                let already_assigned: Option<i64> = tx.query_row(
                    "SELECT 1 FROM company_upload_queue q JOIN company_share_bindings b ON b.binding_id=q.binding_id WHERE q.source_key=?1 AND b.server_instance_id=?2 AND b.user_id=?3 AND ((b.restore_epoch=?4 AND b.state!='cancelled') OR (b.project_id!=?5 AND q.last_confirmed_revision_id IS NOT NULL)) LIMIT 1",
                    params![key,binding.server_instance_id,binding.user_id,binding.restore_epoch,binding.project_id],
                    |row| row.get(0),
                ).optional()?;
                if already_assigned.is_some() {
                    bail!("session has another binding or a prior publication in another project; exclude it from automatic sharing and review the existing company copy before manually including it");
                }
                tx.execute("INSERT INTO company_upload_queue(binding_id,source_key,revision_id,state) VALUES(?1,?2,?3,'pending')", params![binding.binding_id,key,revision_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn company_bindings(&self) -> Result<Vec<LocalShareBinding>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT binding_id,server_instance_id,restore_epoch,user_id,device_id,project_id,local_directory,history_mode,state,generation,confirmed_at_ms FROM company_share_bindings ORDER BY confirmed_at_ms DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(LocalShareBinding {
                binding_id: r.get(0)?,
                server_instance_id: r.get(1)?,
                restore_epoch: r.get(2)?,
                user_id: r.get(3)?,
                device_id: r.get(4)?,
                project_id: r.get(5)?,
                local_directory: r.get(6)?,
                history_mode: r.get(7)?,
                state: r.get(8)?,
                generation: r.get(9)?,
                confirmed_at_ms: r.get(10)?,
            })
        })?;
        let mut bindings = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut operations =
            conn.prepare("SELECT binding_id,target_state FROM company_binding_operations")?;
        let pending = operations
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, target) in pending {
            if let Some(binding) = bindings.iter_mut().find(|binding| binding.binding_id == id) {
                if binding.state != "suspended" {
                    binding.state = match target.as_str() {
                        "paused" => "pending_pause",
                        "cancelled" => "pending_cancel",
                        _ => "pending_resume",
                    }
                    .into();
                }
            }
        }
        Ok(bindings)
    }

    pub fn reconcile_company_binding_status(
        &self,
        profile: &CompanyConnection,
        binding_id: &str,
        expected_generation: i64,
        remote_generation: i64,
        remote_state: &str,
        project_archived: bool,
    ) -> Result<bool> {
        if !matches!(remote_state, "active" | "paused" | "cancelled")
            || remote_generation < expected_generation
        {
            bail!("company server binding state or generation is invalid");
        }
        if remote_state == "active" && remote_generation == expected_generation && !project_archived
        {
            return Ok(false);
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let new_state = if remote_state == "cancelled" {
            "cancelled"
        } else {
            "suspended"
        };
        let changed = tx.execute(
            "UPDATE company_share_bindings SET state=?1,generation=?2 WHERE binding_id=?3 AND server_instance_id=?4 AND restore_epoch=?5 AND user_id=?6 AND device_id=?7 AND state='active' AND generation=?8",
            params![new_state, remote_generation, binding_id, profile.server_instance_id,
                profile.restore_epoch, profile.user_id, profile.device_id, expected_generation],
        )?;
        if changed != 1 {
            bail!("company binding changed while checking server state");
        }
        if remote_state == "cancelled" {
            tx.execute(
                "DELETE FROM company_upload_queue WHERE binding_id=?1 AND state!='confirmed'",
                [binding_id],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn request_binding_transition(
        &self,
        binding_id: &str,
        operation_id: &str,
        target: &str,
    ) -> Result<()> {
        if !matches!(target, "active" | "paused" | "cancelled") {
            bail!("invalid binding target state");
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let (state, generation): (String, i64) = tx.query_row(
            "SELECT state,generation FROM company_share_bindings WHERE binding_id=?1",
            [binding_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if (target == "paused" && state != "active")
            || (target == "active" && state != "paused")
            || (target == "cancelled"
                && !matches!(state.as_str(), "active" | "paused" | "suspended"))
        {
            bail!("binding cannot make this transition from {state}");
        }
        let pending: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM company_binding_operations WHERE binding_id=?1",
                [binding_id],
                |r| r.get(0),
            )
            .optional()?;
        if pending.is_some() {
            bail!("binding transition already pending");
        }
        if target == "paused" || target == "cancelled" {
            tx.execute(
                "UPDATE company_share_bindings SET state=?1 WHERE binding_id=?2",
                params![target, binding_id],
            )?;
        }
        if target == "cancelled" {
            tx.execute(
                "DELETE FROM company_upload_queue WHERE binding_id=?1 AND state!='confirmed'",
                [binding_id],
            )?;
        }
        tx.execute("INSERT INTO company_binding_operations(binding_id,operation_id,expected_generation,target_state) VALUES(?1,?2,?3,?4)",
            params![binding_id,operation_id,generation,target])?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending_binding_operations(&self) -> Result<Vec<PendingBindingOperation>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT binding_id,operation_id,expected_generation,target_state FROM company_binding_operations ORDER BY rowid")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PendingBindingOperation {
                    binding_id: r.get(0)?,
                    operation_id: r.get(1)?,
                    expected_generation: r.get(2)?,
                    target_state: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn confirm_binding_transition(
        &self,
        operation: &PendingBindingOperation,
        generation: i64,
    ) -> Result<()> {
        if generation != operation.expected_generation + 1 {
            bail!("server binding generation is unexpected");
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let affected = tx.execute("UPDATE company_share_bindings SET state=?1,generation=?2 WHERE binding_id=?3 AND generation=?4 AND EXISTS(SELECT 1 FROM company_binding_operations WHERE binding_id=?3 AND operation_id=?5)",
            params![operation.target_state,generation,operation.binding_id,operation.expected_generation,operation.operation_id])?;
        if affected != 1 {
            bail!("binding operation changed while confirming");
        }
        if operation.target_state == "active" {
            let (directory, mode, confirmed_at): (String,String,i64) = tx.query_row(
                "SELECT local_directory,history_mode,confirmed_at_ms FROM company_share_bindings WHERE binding_id=?1",
                [&operation.binding_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            )?;
            let mut other_stmt = tx.prepare("SELECT b.local_directory FROM company_share_bindings b JOIN company_share_bindings current ON current.binding_id=?1 WHERE b.binding_id!=current.binding_id AND b.server_instance_id=current.server_instance_id AND b.restore_epoch=current.restore_epoch AND b.user_id=current.user_id AND b.state='active'")?;
            let other_directories = other_stmt
                .query_map([&operation.binding_id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(other_stmt);
            let mut stmt = tx.prepare("SELECT s.source_key,r.revision_id,r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            for (source_key, revision_id, metadata_json) in rows {
                let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
                if !directory_matches(&metadata, Path::new(&directory)) {
                    continue;
                }
                let assigned_elsewhere: Option<i64> = tx.query_row(
                    "SELECT 1 FROM company_upload_queue q JOIN company_share_bindings b ON b.binding_id=q.binding_id JOIN company_share_bindings current ON current.binding_id=?2 WHERE q.source_key=?1 AND q.binding_id!=current.binding_id AND b.server_instance_id=current.server_instance_id AND b.user_id=current.user_id AND ((b.restore_epoch=current.restore_epoch AND b.state!='cancelled') OR (b.project_id!=current.project_id AND q.last_confirmed_revision_id IS NOT NULL)) LIMIT 1",
                    params![source_key,operation.binding_id],
                    |row| row.get(0),
                ).optional()?;
                if assigned_elsewhere.is_some()
                    || other_directories.iter().any(|other| {
                        Path::new(other).components().count()
                            > Path::new(&directory).components().count()
                            && directory_matches(&metadata, Path::new(other))
                    })
                {
                    continue;
                }
                let excluded: Option<i64> = tx.query_row("SELECT 1 FROM company_share_exclusions WHERE binding_id=?1 AND source_key=?2",
                    params![operation.binding_id,source_key], |r| r.get(0)).optional()?;
                if excluded.is_some() {
                    continue;
                }
                let suppressed: Option<i64> = tx.query_row("SELECT 1 FROM company_source_suppression s JOIN company_share_bindings b ON b.server_instance_id=s.server_instance_id AND b.user_id=s.user_id AND b.project_id=s.project_id WHERE b.binding_id=?1 AND s.source_key=?2 AND s.state='suppressed'",
                    params![operation.binding_id,source_key], |row| row.get(0)).optional()?;
                if suppressed.is_some() {
                    continue;
                }
                let already_included: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM company_upload_queue WHERE binding_id=?1 AND source_key=?2",
                        params![operation.binding_id, source_key],
                        |r| r.get(0),
                    )
                    .optional()?;
                let baseline: Option<i64> = tx.query_row("SELECT 1 FROM company_share_baseline WHERE binding_id=?1 AND source_key=?2",
                    params![operation.binding_id,source_key], |r| r.get(0)).optional()?;
                if mode == "all"
                    || already_included.is_some()
                    || (baseline.is_none()
                        && metadata
                            .trusted_created_at_ms
                            .is_some_and(|created| created > confirmed_at))
                {
                    tx.execute("INSERT INTO company_upload_queue(binding_id,source_key,revision_id,state,attempts,last_error,next_attempt_ms) VALUES(?1,?2,?3,'pending',0,NULL,0) ON CONFLICT(binding_id,source_key) DO UPDATE SET revision_id=excluded.revision_id,state='pending',attempts=0,last_error=NULL,next_attempt_ms=0",
                        params![operation.binding_id,source_key,revision_id])?;
                }
            }
        }
        tx.execute(
            "DELETE FROM company_binding_operations WHERE binding_id=?1 AND operation_id=?2",
            params![operation.binding_id, operation.operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn abort_resume_after_logout(
        &self,
        operation: &PendingBindingOperation,
        generation: i64,
        pause_operation_id: &str,
    ) -> Result<()> {
        if operation.target_state != "active" || generation != operation.expected_generation + 1 {
            bail!("invalid resume receipt after logout");
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let affected = tx.execute("UPDATE company_share_bindings SET state='suspended',generation=?1 WHERE binding_id=?2 AND state='suspended' AND generation=?3",
            params![generation,operation.binding_id,operation.expected_generation])?;
        if affected != 1 {
            bail!("signed-out binding changed while reconciling resume");
        }
        tx.execute("DELETE FROM company_binding_operations WHERE binding_id=?1 AND operation_id=?2 AND target_state='active'",
            params![operation.binding_id,operation.operation_id])?;
        tx.execute("INSERT INTO company_binding_operations(binding_id,operation_id,expected_generation,target_state) VALUES(?1,?2,?3,'paused')",
            params![operation.binding_id,pause_operation_id,generation])?;
        tx.commit()?;
        Ok(())
    }

    pub fn suspend_company_bindings(
        &self,
        server_instance_id: &str,
        user_id: &str,
        device_id: &str,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("UPDATE company_share_bindings SET state='suspended' WHERE server_instance_id=?1 AND user_id=?2 AND device_id=?3 AND (state='active' OR EXISTS(SELECT 1 FROM company_binding_operations o WHERE o.binding_id=company_share_bindings.binding_id AND o.target_state='active'))", params![server_instance_id,user_id,device_id])?;
        Ok(())
    }

    pub fn pending_company_uploads(
        &self,
        profile: &CompanyConnection,
        limit: usize,
    ) -> Result<Vec<QueuedUpload>> {
        let bindings = self.company_bindings()?;
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        let mut stmt = conn.prepare("SELECT q.binding_id,q.source_key,q.revision_id,q.attempts,q.last_error FROM company_upload_queue q WHERE q.state='pending' AND q.next_attempt_ms<=?1 AND NOT EXISTS(SELECT 1 FROM company_source_suppression s JOIN company_share_bindings b ON b.binding_id=q.binding_id WHERE s.server_instance_id=b.server_instance_id AND s.user_id=b.user_id AND s.project_id=b.project_id AND s.source_key=q.source_key AND s.state='suppressed') ORDER BY q.attempts,q.rowid LIMIT ?2")?;
        let rows = stmt.query_map(params![now_ms, limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (binding_id, source_key, revision_id, attempts, last_error) = row?;
            if let Some(binding) = bindings.iter().find(|binding| {
                binding.binding_id == binding_id
                    && binding.state == "active"
                    && binding.server_instance_id == profile.server_instance_id
                    && binding.restore_epoch == profile.restore_epoch
                    && binding.user_id == profile.user_id
                    && binding.device_id == profile.device_id
            }) {
                out.push(QueuedUpload {
                    binding: binding.clone(),
                    source_key,
                    revision_id,
                    attempts,
                    last_error,
                });
            }
        }
        Ok(out)
    }

    pub fn company_upload_status(&self) -> Result<Vec<CompanyUploadStatus>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT binding_id,source_key,revision_id,state,attempts,last_error,last_confirmed_revision_id,last_confirmed_at_ms FROM company_upload_queue ORDER BY rowid LIMIT 500")?;
        let rows = stmt.query_map([], |r| {
            Ok(CompanyUploadStatus {
                binding_id: r.get(0)?,
                source_key: r.get(1)?,
                revision_id: r.get(2)?,
                state: r.get(3)?,
                attempts: r.get(4)?,
                last_error: r.get(5)?,
                last_confirmed_revision_id: r.get(6)?,
                last_confirmed_at_ms: r.get(7)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn mark_company_upload_confirmed(
        &self,
        binding_id: &str,
        source_key: &str,
        revision_id: &str,
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        let tx = conn.transaction()?;
        tx.execute("UPDATE company_upload_queue SET state='confirmed',last_error=NULL,last_confirmed_revision_id=?3,last_confirmed_at_ms=?4 WHERE binding_id=?1 AND source_key=?2 AND revision_id=?3 AND state='pending'", params![binding_id,source_key,revision_id,now_ms])?;
        tx.execute("DELETE FROM company_source_suppression WHERE state='approved' AND source_key=?2 AND EXISTS(SELECT 1 FROM company_share_bindings b WHERE b.binding_id=?1 AND b.server_instance_id=company_source_suppression.server_instance_id AND b.user_id=company_source_suppression.user_id AND b.project_id=company_source_suppression.project_id)", params![binding_id,source_key])?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_company_upload_error(
        &self,
        binding_id: &str,
        source_key: &str,
        revision_id: &str,
        error: &str,
        blocked: bool,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        let attempts: i64 = conn
            .query_row(
                "SELECT attempts FROM company_upload_queue WHERE binding_id=?1 AND source_key=?2",
                params![binding_id, source_key],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let delay_secs = (1_i64 << attempts.min(5)).min(30);
        conn.execute("UPDATE company_upload_queue SET state=?4,last_error=?5,attempts=attempts+1,next_attempt_ms=?6 WHERE binding_id=?1 AND source_key=?2 AND revision_id=?3 AND state='pending'", params![binding_id,source_key,revision_id,if blocked {"blocked"} else {"pending"},error.chars().take(512).collect::<String>(),now_ms + delay_secs*1000])?;
        Ok(())
    }
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_min_free_bytes(data_root, DEFAULT_MIN_FREE_BYTES)
    }

    pub fn open_with_min_free_bytes(
        data_root: impl AsRef<Path>,
        min_free_bytes: u64,
    ) -> Result<Self> {
        let data_root = data_root.as_ref().to_path_buf();
        private_dir(&data_root)?;
        reject_relocated_root(&data_root)?;
        private_dir(&data_root.join("archive"))?;
        private_dir(&data_root.join("archive/staging"))?;
        private_dir(&data_root.join("archive/objects"))?;
        private_dir(&data_root.join("archive/objects/sha256"))?;
        let db_path = data_root.join("state.sqlite");
        match fs::symlink_metadata(&db_path) {
            Ok(meta) if !meta.file_type().is_file() => bail!("state.sqlite must be a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            _ => {}
        }
        let mut conn = Connection::open(db_path)?;
        let has_layout_table: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='archive_meta')",
            [],
            |row| row.get(0),
        )?;
        if has_layout_table {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT value FROM archive_meta WHERE key='layout_version'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(version) = existing {
                if !matches!(
                    version.as_str(),
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | LAYOUT_VERSION
                ) {
                    bail!("unsupported archive layout {version}");
                }
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                data_root.join("state.sqlite"),
                fs::Permissions::from_mode(0o600),
            )?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        conn.execute_batch(SCHEMA)?;
        match conn
            .query_row(
                "SELECT value FROM archive_meta WHERE key='layout_version'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            Some(version) if version == "1" => {
                let tx = conn.transaction()?;
                tx.execute_batch(
                    "ALTER TABLE revisions ADD COLUMN revision_seq INTEGER NOT NULL DEFAULT 0;",
                )?;
                tx.execute_batch(
                    "WITH ranked AS (SELECT revision_id,ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY captured_at_ms,revision_id) AS seq FROM revisions) UPDATE revisions SET revision_seq=(SELECT seq FROM ranked WHERE ranked.revision_id=revisions.revision_id);",
                )?;
                tx.execute(
                    "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                    ["6"],
                )?;
                tx.commit()?;
            }
            Some(version) if version == "2" => {
                conn.execute(
                    "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                    ["6"],
                )?;
            }
            Some(version) if version == "3" => {
                // Layout 3 accidentally made a directory exclusive to one
                // account per server. Rebuild that table so a newly confirmed
                // account cannot inherit or be blocked by the old account.
                let needs_receipts =
                    !has_sqlite_column(&conn, "company_upload_queue", "last_confirmed_at_ms")?;
                conn.execute_batch("PRAGMA foreign_keys=OFF")?;
                let result = (|| -> Result<()> {
                    let tx = conn.transaction()?;
                    tx.execute_batch(
                        "CREATE TABLE company_share_bindings_v4 (
                      binding_id TEXT PRIMARY KEY,
                      server_instance_id TEXT NOT NULL,
                      restore_epoch TEXT NOT NULL,
                      user_id TEXT NOT NULL,
                      device_id TEXT NOT NULL,
                      project_id TEXT NOT NULL,
                      local_directory TEXT NOT NULL,
                      history_mode TEXT NOT NULL CHECK (history_mode IN ('all','new')),
                      state TEXT NOT NULL CHECK (state IN ('active','suspended','paused')),
                      generation INTEGER NOT NULL,
                      confirmed_at_ms INTEGER NOT NULL,
                      UNIQUE(server_instance_id,user_id,device_id,local_directory)
                    );
                    INSERT INTO company_share_bindings_v4 SELECT * FROM company_share_bindings;
                    DROP TABLE company_share_bindings;
                    ALTER TABLE company_share_bindings_v4 RENAME TO company_share_bindings;",
                    )?;
                    if needs_receipts {
                        tx.execute_batch("ALTER TABLE company_upload_queue ADD COLUMN last_confirmed_revision_id TEXT;
                          ALTER TABLE company_upload_queue ADD COLUMN last_confirmed_at_ms INTEGER;")?;
                    }
                    tx.execute(
                        "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                        ["6"],
                    )?;
                    tx.commit()?;
                    Ok(())
                })();
                conn.execute_batch("PRAGMA foreign_keys=ON")?;
                result?;
                let violations: i64 =
                    conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                        r.get(0)
                    })?;
                if violations != 0 {
                    bail!("company binding migration left broken references");
                }
            }
            Some(version) if version == "4" => {
                let tx = conn.transaction()?;
                if !has_sqlite_column(&tx, "company_upload_queue", "last_confirmed_at_ms")? {
                    tx.execute_batch("ALTER TABLE company_upload_queue ADD COLUMN last_confirmed_revision_id TEXT;
                      ALTER TABLE company_upload_queue ADD COLUMN last_confirmed_at_ms INTEGER;")?;
                }
                tx.execute(
                    "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                    ["6"],
                )?;
                tx.commit()?;
            }
            Some(version) if version == "5" => {
                conn.execute(
                    "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                    ["6"],
                )?;
            }
            Some(version) if version == "6" || version == "7" || version == "8" => {}
            Some(version) if version != LAYOUT_VERSION => {
                bail!("unsupported archive layout {version}")
            }
            None => {
                conn.execute(
                    "INSERT INTO archive_meta(key,value) VALUES('layout_version',?1)",
                    [LAYOUT_VERSION],
                )?;
            }
            _ => {}
        }
        let version: String = conn.query_row(
            "SELECT value FROM archive_meta WHERE key='layout_version'",
            [],
            |row| row.get(0),
        )?;
        if version == "6" {
            conn.execute_batch("PRAGMA foreign_keys=OFF")?;
            let result = (|| -> Result<()> {
                let tx = conn.transaction()?;
                tx.execute_batch("CREATE TABLE company_share_bindings_v7 (
                  binding_id TEXT PRIMARY KEY,
                  server_instance_id TEXT NOT NULL,
                  restore_epoch TEXT NOT NULL,
                  user_id TEXT NOT NULL,
                  device_id TEXT NOT NULL,
                  project_id TEXT NOT NULL,
                  local_directory TEXT NOT NULL,
                  history_mode TEXT NOT NULL CHECK (history_mode IN ('all','new')),
                  state TEXT NOT NULL CHECK (state IN ('active','suspended','paused','cancelled')),
                  generation INTEGER NOT NULL,
                  confirmed_at_ms INTEGER NOT NULL
                );
                INSERT INTO company_share_bindings_v7 SELECT * FROM company_share_bindings;
                DROP TABLE company_share_bindings;
                ALTER TABLE company_share_bindings_v7 RENAME TO company_share_bindings;
                CREATE UNIQUE INDEX active_company_binding_directory ON company_share_bindings(server_instance_id,user_id,device_id,local_directory) WHERE state!='cancelled';
                CREATE TABLE company_binding_operations_v7 (
                  binding_id TEXT PRIMARY KEY REFERENCES company_share_bindings(binding_id),
                  operation_id TEXT NOT NULL UNIQUE,
                  expected_generation INTEGER NOT NULL,
                  target_state TEXT NOT NULL CHECK (target_state IN ('active','paused','cancelled'))
                );
                INSERT INTO company_binding_operations_v7 SELECT * FROM company_binding_operations;
                DROP TABLE company_binding_operations;
                ALTER TABLE company_binding_operations_v7 RENAME TO company_binding_operations;")?;
                tx.execute(
                    "UPDATE archive_meta SET value=?1 WHERE key='layout_version'",
                    ["7"],
                )?;
                tx.commit()?;
                Ok(())
            })();
            conn.execute_batch("PRAGMA foreign_keys=ON")?;
            result?;
            let violations: i64 =
                conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                    row.get(0)
                })?;
            if violations != 0 {
                bail!("company binding cancellation migration left broken references");
            }
        }
        conn.execute(
            "UPDATE archive_meta SET value=?1 WHERE key='layout_version' AND value='7'",
            ["8"],
        )?;
        let version: String = conn.query_row(
            "SELECT value FROM archive_meta WHERE key='layout_version'",
            [],
            |row| row.get(0),
        )?;
        if version == "8" {
            let tx = conn.transaction()?;
            if !has_sqlite_column(&tx, "company_connection", "reconnect_reason")? {
                tx.execute_batch("ALTER TABLE company_connection ADD COLUMN reconnect_reason TEXT NOT NULL DEFAULT '';")?;
            }
            tx.execute_batch(
                "DROP INDEX IF EXISTS active_company_binding_directory;
                 CREATE UNIQUE INDEX active_company_binding_directory ON company_share_bindings(server_instance_id,restore_epoch,user_id,device_id,local_directory) WHERE state!='cancelled';",
            )?;
            tx.execute(
                "UPDATE archive_meta SET value=?1 WHERE key='layout_version' AND value='8'",
                [LAYOUT_VERSION],
            )?;
            tx.commit()?;
        }
        conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS revisions_by_sequence ON revisions(session_id,revision_seq);")?;
        Ok(Self {
            data_root,
            min_free_bytes,
            conn: Mutex::new(conn),
            object_gate: Mutex::new(()),
        })
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn checkpoint_for_relocation(&self) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy != 0 {
            bail!("archive WAL is busy; stop all writers before relocating DATA");
        }
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if integrity != "ok" {
            bail!("archive database integrity check failed: {integrity}");
        }
        let mut stmt =
            conn.prepare("SELECT DISTINCT object_hash FROM revision_objects ORDER BY object_hash")?;
        let hashes = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(hashes)
    }

    /// Reclaim complete, unreferenced content objects after a crash. Call only
    /// while holding the product's exclusive DATA owner lock. A grace period
    /// leaves objects from a separate in-flight writer untouched.
    pub fn cleanup_orphan_objects(&self, min_age: Duration) -> Result<usize> {
        let _object_guard = self
            .object_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT DISTINCT object_hash FROM revision_objects")?;
        let referenced = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        drop(stmt);
        drop(conn);
        let root = self.data_root.join("archive/objects/sha256");
        let mut removed = 0;
        for first in fs::read_dir(&root)? {
            let first = first?;
            if !first.file_type()?.is_dir() {
                bail!("archive object prefix is not a directory");
            }
            for second in fs::read_dir(first.path())? {
                let second = second?;
                if !second.file_type()?.is_dir() {
                    bail!("archive object subprefix is not a directory");
                }
                for object in fs::read_dir(second.path())? {
                    let object = object?;
                    let name = object.file_name().to_string_lossy().into_owned();
                    if name.len() != 64
                        || !name.bytes().all(|byte| byte.is_ascii_hexdigit())
                        || !name.starts_with(&first.file_name().to_string_lossy().to_string())
                        || &name[2..4] != second.file_name().to_string_lossy().as_ref()
                    {
                        bail!("invalid archive object name");
                    }
                    let meta = fs::symlink_metadata(object.path())?;
                    if !meta.file_type().is_file() {
                        bail!("archive object is not a regular file");
                    }
                    if referenced.contains(&name)
                        || SystemTime::now()
                            .duration_since(meta.modified()?)
                            .map_or(true, |age| age < min_age)
                    {
                        continue;
                    }
                    fs::remove_file(object.path())?;
                    sync_dir(&second.path())?;
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            sync_dir(&root)?;
        }
        Ok(removed)
    }

    /// Source authorization is durable and opt-in. Merely opening DATA never
    /// populates this table or reads a native transcript.
    pub fn set_collection_source(&self, agent: &str, root: &str, enabled: bool) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO collection_sources(agent,root,enabled) VALUES(?1,?2,?3)
             ON CONFLICT(agent,root) DO UPDATE SET enabled=excluded.enabled",
            params![agent, root, i64::from(enabled)],
        )?;
        Ok(())
    }

    pub fn disable_collection_source(&self, agent: &str, root: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if conn.execute(
            "UPDATE collection_sources SET enabled=0 WHERE agent=?1 AND root=?2",
            params![agent, root],
        )? == 0
        {
            bail!("configured source not found");
        }
        Ok(())
    }

    pub fn collection_sources(&self) -> Result<Vec<CollectionSource>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt =
            conn.prepare("SELECT agent,root,enabled FROM collection_sources ORDER BY agent,root")?;
        let sources = stmt
            .query_map([], |row| {
                Ok(CollectionSource {
                    agent: row.get(0)?,
                    root: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(sources)
    }

    pub fn collection_source_enabled(&self, agent: &str, root: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn
            .query_row(
                "SELECT enabled FROM collection_sources WHERE agent=?1 AND root=?2",
                params![agent, root],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            == Some(1))
    }

    pub fn collection_seen(
        &self,
        agent: &str,
        root: &str,
        locator: &str,
        mtime_ms: i64,
        size_bytes: i64,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn
            .query_row(
                "SELECT 1 FROM collection_seen c JOIN revisions r ON r.revision_id=c.revision_id
             WHERE c.agent=?1 AND c.root=?2 AND c.locator=?3 AND c.mtime_ms=?4 AND c.size_bytes=?5",
                params![agent, root, locator, mtime_ms, size_bytes],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn collection_seen_locators(&self, agent: &str, root: &str) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT locator FROM collection_seen WHERE agent=?1 AND root=?2 ORDER BY locator",
        )?;
        let locators = stmt
            .query_map(params![agent, root], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(locators)
    }

    pub fn mark_collection_seen(
        &self,
        agent: &str,
        root: &str,
        locator: &str,
        mtime_ms: i64,
        size_bytes: i64,
        revision_id: &str,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO collection_seen(agent,root,locator,mtime_ms,size_bytes,revision_id)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(agent,root,locator) DO UPDATE SET
               mtime_ms=excluded.mtime_ms,size_bytes=excluded.size_bytes,revision_id=excluded.revision_id",
            params![agent, root, locator, mtime_ms, size_bytes, revision_id],
        )?;
        Ok(())
    }

    pub fn clear_collection_issues(&self, agent: &str, root: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "DELETE FROM collection_issues WHERE agent=?1 AND root=?2",
            params![agent, root],
        )?;
        Ok(())
    }

    pub fn record_collection_issue(
        &self,
        agent: &str,
        root: &str,
        locator: &str,
        code: &str,
        detail: &str,
    ) -> Result<()> {
        let observed_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO collection_issues(agent,root,locator,code,detail,observed_at_ms)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(agent,root,locator) DO UPDATE SET
               code=excluded.code, detail=excluded.detail,
               observed_at_ms=excluded.observed_at_ms",
            params![agent, root, locator, code, detail, observed_at_ms],
        )?;
        Ok(())
    }

    pub fn collection_issues(&self) -> Result<Vec<CollectionIssue>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT agent,root,locator,code,detail,observed_at_ms
             FROM collection_issues ORDER BY agent,root,locator",
        )?;
        let issues = stmt
            .query_map([], |row| {
                Ok(CollectionIssue {
                    agent: row.get(0)?,
                    root: row.get(1)?,
                    locator: row.get(2)?,
                    code: row.get(3)?,
                    detail: row.get(4)?,
                    observed_at_ms: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(issues)
    }

    pub fn begin_push_job(&self, identity: &PushIdentity<'_>, event_id: &str) -> Result<PushJob> {
        let job_key = digest(&serde_json::to_vec(&(
            identity.server_instance_id,
            identity.restore_epoch,
            identity.user_id,
            identity.device_id,
            identity.project_id,
            identity.source_key,
            identity.revision_id,
        ))?);
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let prior: Option<(String,String)> = tx.query_row(
            "SELECT server_instance_id,restore_epoch FROM company_push_jobs WHERE server_url=?1 LIMIT 1",
            params![identity.server_url],
            |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        if let Some((instance, epoch)) = prior {
            if instance != identity.server_instance_id || epoch != identity.restore_epoch {
                bail!("company instance or restore epoch changed; verify server and sharing scope before retrying");
            }
        }
        // One source stream must keep its confirmed binding across revisions.
        // A paused/revoked binding is deliberately reused so the server rejects
        // later uploads; creating a fresh binding here would bypass pause.
        let prior_binding: Option<(String, i64)> = tx.query_row(
            "SELECT binding_id,binding_generation FROM company_push_jobs WHERE server_instance_id=?1 AND restore_epoch=?2 AND user_id=?3 AND device_id=?4 AND project_id=?5 AND source_key=?6 AND binding_id IS NOT NULL AND binding_generation IS NOT NULL ORDER BY rowid DESC LIMIT 1",
            params![identity.server_instance_id,identity.restore_epoch,identity.user_id,identity.device_id,identity.project_id,identity.source_key],
            |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        tx.execute(
            "INSERT OR IGNORE INTO company_push_jobs(job_key,server_url,server_instance_id,restore_epoch,user_id,device_id,project_id,source_key,revision_id,event_id,binding_id,binding_generation) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![job_key,identity.server_url,identity.server_instance_id,identity.restore_epoch,identity.user_id,identity.device_id,identity.project_id,identity.source_key,identity.revision_id,event_id,prior_binding.as_ref().map(|v| v.0.as_str()),prior_binding.as_ref().map(|v| v.1)],
        )?;
        let job = tx.query_row("SELECT event_id,binding_id,binding_generation,upload_id,publication_id FROM company_push_jobs WHERE job_key=?1", [&job_key], |r| Ok(PushJob {
            job_key:job_key.clone(),event_id:r.get(0)?,binding_id:r.get(1)?,binding_generation:r.get(2)?,upload_id:r.get(3)?,publication_id:r.get(4)?,
        }))?;
        tx.commit()?;
        Ok(job)
    }

    pub fn begin_bound_push_job(
        &self,
        identity: &PushIdentity<'_>,
        event_id: &str,
        binding_id: &str,
        generation: i64,
        approval_id: Option<&str>,
    ) -> Result<PushJob> {
        if generation < 1 {
            bail!("invalid confirmed binding generation");
        }
        let base = serde_json::to_vec(&(
            identity.server_instance_id,
            identity.restore_epoch,
            identity.user_id,
            identity.device_id,
            identity.project_id,
            identity.source_key,
            identity.revision_id,
            binding_id,
            generation,
        ))?;
        let job_key = if let Some(approval_id) = approval_id {
            digest(&serde_json::to_vec(&(base, approval_id))?)
        } else {
            digest(&base)
        };
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute("INSERT OR IGNORE INTO company_push_jobs(job_key,server_url,server_instance_id,restore_epoch,user_id,device_id,project_id,source_key,revision_id,event_id,binding_id,binding_generation) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![job_key,identity.server_url,identity.server_instance_id,identity.restore_epoch,identity.user_id,identity.device_id,identity.project_id,identity.source_key,identity.revision_id,event_id,binding_id,generation])?;
        let job = tx.query_row("SELECT event_id,binding_id,binding_generation,upload_id,publication_id FROM company_push_jobs WHERE job_key=?1", [&job_key], |r| Ok(PushJob {
            job_key:job_key.clone(),event_id:r.get(0)?,binding_id:r.get(1)?,binding_generation:r.get(2)?,upload_id:r.get(3)?,publication_id:r.get(4)?,
        }))?;
        tx.commit()?;
        Ok(job)
    }

    pub fn save_push_binding(
        &self,
        job_key: &str,
        binding_id: &str,
        generation: i64,
    ) -> Result<(String, i64)> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("UPDATE company_push_jobs SET binding_id=?2,binding_generation=?3 WHERE job_key=?1 AND binding_id IS NULL", params![job_key,binding_id,generation])?;
        conn.query_row(
            "SELECT binding_id,binding_generation FROM company_push_jobs WHERE job_key=?1",
            [job_key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .context("push job not found")
    }

    pub fn save_push_upload(&self, job_key: &str, upload_id: &str) -> Result<String> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE company_push_jobs SET upload_id=?2 WHERE job_key=?1 AND upload_id IS NULL",
            params![job_key, upload_id],
        )?;
        conn.query_row(
            "SELECT upload_id FROM company_push_jobs WHERE job_key=?1",
            [job_key],
            |r| r.get(0),
        )
        .context("push job not found")
    }

    pub fn save_push_receipt(&self, job_key: &str, publication_id: &str) -> Result<String> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("UPDATE company_push_jobs SET publication_id=?2 WHERE job_key=?1 AND publication_id IS NULL", params![job_key,publication_id])?;
        let stored: String = conn
            .query_row(
                "SELECT publication_id FROM company_push_jobs WHERE job_key=?1",
                [job_key],
                |r| r.get(0),
            )
            .context("push job not found")?;
        if stored != publication_id {
            bail!("push receipt changed unexpectedly");
        }
        Ok(stored)
    }

    /// Objects are durable before the transaction publishes their references.
    /// A failed transaction can only leave unreferenced objects for later GC.
    pub fn commit(
        &self,
        metadata: &ArchiveMetadata,
        raw: &[u8],
        parsed: &[u8],
        captured_at_ms: i64,
    ) -> Result<RevisionReceipt> {
        let _object_guard = self
            .object_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if metadata.source_key.is_empty() || metadata.native_session_id.is_empty() {
            bail!("source identity is required");
        }
        if parsed.is_empty() {
            bail!("parsed transcript is empty");
        }
        if self.local_session_deleted(&metadata.source_key)? {
            bail!("local archive was deleted; use Recollect to remove its exclusion marker");
        }
        let session_id = digest(metadata.source_key.as_bytes());
        let raw_hash = digest(raw);
        let parsed_hash = digest(parsed);
        let metadata_json = serde_json::to_string(metadata)?;
        let metadata_hash = digest(metadata_json.as_bytes());
        let raw_objects = self.put_chunks(raw)?;
        let parsed_objects = self.put_chunks(parsed)?;
        #[cfg(debug_assertions)]
        if let Some(marker) = std::env::var_os("AGENT_COSPACE_TEST_PAUSE_BEFORE_COMMIT") {
            fs::write(marker, b"objects-written")?;
            loop {
                std::thread::park();
            }
        }
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let latest: Option<(String, String, String, String, i64)> = tx
            .query_row(
                "SELECT r.revision_id,r.raw_hash,r.parsed_hash,r.metadata_json,r.revision_seq FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id WHERE s.session_id=?1",
                [&session_id],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
            )
            .optional()?;
        if let Some((revision_id, old_raw, old_parsed, old_metadata, source_seq)) = latest {
            if old_raw == raw_hash && old_parsed == parsed_hash && old_metadata == metadata_json {
                return Ok(RevisionReceipt {
                    source_key: metadata.source_key.clone(),
                    session_id,
                    revision_id,
                    source_seq,
                    created: false,
                });
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO sessions(session_id,source_key,created_at_ms) VALUES(?1,?2,?3)",
            params![session_id, metadata.source_key, captured_at_ms],
        )?;
        let stored_source: String = tx.query_row(
            "SELECT source_key FROM sessions WHERE session_id=?1",
            [&session_id],
            |r| r.get(0),
        )?;
        if stored_source != metadata.source_key {
            bail!("source identity collision");
        }
        let source_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(revision_seq),0)+1 FROM revisions WHERE session_id=?1",
            [&session_id],
            |r| r.get(0),
        )?;
        let revision_id = digest(
            format!("{session_id}:{source_seq}:{raw_hash}:{parsed_hash}:{metadata_hash}")
                .as_bytes(),
        );
        tx.execute(
            "INSERT INTO revisions(revision_id,session_id,revision_seq,metadata_json,captured_at_ms,raw_hash,parsed_hash,raw_size,parsed_size) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![revision_id, session_id, source_seq, metadata_json, captured_at_ms, raw_hash, parsed_hash, raw.len() as i64, parsed.len() as i64],
        )?;
        for (kind, objects) in [("raw", &raw_objects), ("parsed", &parsed_objects)] {
            for (ordinal, object_hash) in objects.iter().enumerate() {
                tx.execute("INSERT INTO revision_objects(revision_id,kind,ordinal,object_hash) VALUES(?1,?2,?3,?4)", params![revision_id, kind, ordinal as i64, object_hash])?;
            }
        }
        tx.execute(
            "UPDATE sessions SET latest_revision_id=?1 WHERE session_id=?2",
            params![revision_id, session_id],
        )?;
        let mut binding_stmt = tx.prepare("SELECT binding_id,local_directory,history_mode FROM company_share_bindings WHERE state='active'")?;
        let bindings = binding_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(binding_stmt);
        let matching = bindings
            .into_iter()
            .filter(|(_, directory, _)| directory_matches(metadata, Path::new(directory)))
            .collect::<Vec<_>>();
        let mut existing_owner = None;
        for (binding_id, _, _) in &matching {
            let assigned: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM company_upload_queue WHERE binding_id=?1 AND source_key=?2",
                    params![binding_id, metadata.source_key],
                    |row| row.get(0),
                )
                .optional()?;
            if assigned.is_some() {
                existing_owner = Some(binding_id.as_str());
                break;
            }
        }
        let selected = if let Some(owner) = existing_owner {
            matching.iter().find(|(id, _, _)| id == owner)
        } else {
            matching.iter().max_by_key(|(id, directory, _)| {
                (
                    Path::new(directory).components().count(),
                    std::cmp::Reverse(id),
                )
            })
        };
        if let Some((binding_id, _, mode)) = selected {
            let prior_other_project: Option<i64> = tx.query_row(
                "SELECT 1 FROM company_upload_queue q JOIN company_share_bindings old ON old.binding_id=q.binding_id JOIN company_share_bindings current ON current.binding_id=?2 WHERE q.source_key=?1 AND old.server_instance_id=current.server_instance_id AND old.user_id=current.user_id AND old.project_id!=current.project_id AND q.last_confirmed_revision_id IS NOT NULL LIMIT 1",
                params![metadata.source_key,binding_id], |row| row.get(0),
            ).optional()?;
            let excluded: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM company_share_exclusions WHERE binding_id=?1 AND source_key=?2",
                    params![binding_id, metadata.source_key],
                    |r| r.get(0),
                )
                .optional()?;
            let suppressed: Option<i64> = tx.query_row("SELECT 1 FROM company_source_suppression s JOIN company_share_bindings b ON b.server_instance_id=s.server_instance_id AND b.user_id=s.user_id AND b.project_id=s.project_id WHERE b.binding_id=?1 AND s.source_key=?2 AND s.state='suppressed'",
                params![binding_id, metadata.source_key], |row| row.get(0)).optional()?;
            let admitted =
                if mode == "all" {
                    true
                } else {
                    let existing: Option<i64> = tx.query_row(
                    "SELECT 1 FROM company_upload_queue WHERE binding_id=?1 AND source_key=?2",
                    params![binding_id, metadata.source_key], |r| r.get(0),
                ).optional()?;
                    let baseline: Option<i64> = tx.query_row(
                    "SELECT 1 FROM company_share_baseline WHERE binding_id=?1 AND source_key=?2",
                    params![binding_id, metadata.source_key], |r| r.get(0),
                ).optional()?;
                    let confirmed_at: i64 = tx.query_row(
                        "SELECT confirmed_at_ms FROM company_share_bindings WHERE binding_id=?1",
                        [&binding_id],
                        |r| r.get(0),
                    )?;
                    existing.is_some()
                        || (baseline.is_none()
                            && metadata
                                .trusted_created_at_ms
                                .is_some_and(|created| created > confirmed_at))
                };
            if excluded.is_none()
                && suppressed.is_none()
                && admitted
                && (prior_other_project.is_none() || existing_owner.is_some())
            {
                tx.execute(
                    "INSERT INTO company_upload_queue(binding_id,source_key,revision_id,state,attempts,last_error,next_attempt_ms) VALUES(?1,?2,?3,'pending',0,NULL,0) ON CONFLICT(binding_id,source_key) DO UPDATE SET revision_id=excluded.revision_id,state='pending',attempts=0,last_error=NULL,next_attempt_ms=0",
                    params![binding_id,metadata.source_key,revision_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(RevisionReceipt {
            source_key: metadata.source_key.clone(),
            session_id,
            revision_id,
            source_seq,
            created: true,
        })
    }

    pub fn latest(&self, source_key: &str) -> Result<Option<ArchivedRevision>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let revision_id = conn
            .query_row(
                "SELECT latest_revision_id FROM sessions WHERE source_key=?1",
                [source_key],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let Some(revision_id) = revision_id else {
            return Ok(None);
        };
        self.read_revision(&conn, &revision_id)
    }

    /// Resolve a UI session using its native identity and exact source path.
    /// A native ID alone is insufficient when two enabled roots contain the
    /// same copied session. Any committed revision can provide the path after
    /// a rename or native source removal; the caller then reads the latest.
    pub fn source_key_for_native(
        &self,
        agent: &str,
        native_session_id: &str,
        source_locator: &str,
    ) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT DISTINCT s.source_key FROM sessions s JOIN revisions r ON r.session_id=s.session_id \
             WHERE json_extract(r.metadata_json,'$.agent')=?1 \
               AND json_extract(r.metadata_json,'$.native_session_id')=?2 \
               AND json_extract(r.metadata_json,'$.source_locator')=?3 LIMIT 2",
        )?;
        let keys = stmt
            .query_map(params![agent, native_session_id, source_locator], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if keys.len() > 1 {
            bail!("native session identity is ambiguous");
        }
        Ok(keys.into_iter().next())
    }

    pub fn revision(&self, revision_id: &str) -> Result<Option<ArchivedRevision>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.read_revision(&conn, revision_id)
    }

    pub fn revision_ids(&self, source_key: &str) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT r.revision_id FROM revisions r JOIN sessions s ON s.session_id=r.session_id WHERE s.source_key=?1 ORDER BY r.revision_seq")?;
        let ids = stmt
            .query_map([source_key], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    pub fn source_keys(&self) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT source_key FROM sessions WHERE latest_revision_id IS NOT NULL ORDER BY source_key")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(keys)
    }

    pub fn visible_source_keys(&self) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT s.source_key FROM sessions s LEFT JOIN local_session_state l ON l.source_key=s.source_key WHERE s.latest_revision_id IS NOT NULL AND l.state IS NULL ORDER BY s.source_key")?;
        let keys = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(keys)
    }

    pub fn local_session_states(&self) -> Result<Vec<LocalSessionState>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare("SELECT source_key,agent,native_session_id,source_locator,title,state,changed_at_ms FROM local_session_state ORDER BY changed_at_ms DESC,source_key")?;
        let states = stmt
            .query_map([], |row| {
                Ok(LocalSessionState {
                    source_key: row.get(0)?,
                    agent: row.get(1)?,
                    native_session_id: row.get(2)?,
                    source_locator: row.get(3)?,
                    title: row.get(4)?,
                    state: row.get(5)?,
                    changed_at_ms: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(states)
    }

    pub fn local_session_deleted(&self, source_key: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM local_session_state WHERE source_key=?1 AND state='deleted')", [source_key], |row| row.get(0))?)
    }

    pub fn hide_local_session(&self, source_key: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let metadata_json: String = conn.query_row("SELECT r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id WHERE s.source_key=?1", [source_key], |row| row.get(0))?;
        let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
        let changed_at_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_millis() as i64;
        conn.execute("INSERT INTO local_session_state(source_key,agent,native_session_id,source_locator,title,state,changed_at_ms) VALUES(?1,?2,?3,?4,?5,'hidden',?6) ON CONFLICT(source_key) DO UPDATE SET state='hidden',changed_at_ms=excluded.changed_at_ms WHERE local_session_state.state='hidden'", params![source_key,metadata.agent,metadata.native_session_id,metadata.source_locator,metadata.title,changed_at_ms])?;
        Ok(())
    }

    pub fn unhide_local_session(&self, source_key: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "DELETE FROM local_session_state WHERE source_key=?1 AND state='hidden'",
            [source_key],
        )?;
        Ok(())
    }

    pub fn delete_local_session(&self, source_key: &str) -> Result<()> {
        let _object_guard = self
            .object_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let row: Option<(String,String)> = tx.query_row("SELECT s.session_id,r.metadata_json FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id WHERE s.source_key=?1", [source_key], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
        let Some((session_id, metadata_json)) = row else {
            let already_deleted: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM local_session_state WHERE source_key=?1 AND state='deleted')", [source_key], |row| row.get(0))?;
            if already_deleted {
                return Ok(());
            }
            bail!("local session is not archived");
        };
        let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
        let changed_at_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_millis() as i64;
        tx.execute("INSERT INTO local_session_state(source_key,agent,native_session_id,source_locator,title,state,changed_at_ms) VALUES(?1,?2,?3,?4,?5,'deleted',?6) ON CONFLICT(source_key) DO UPDATE SET state='deleted',changed_at_ms=excluded.changed_at_ms", params![source_key,metadata.agent,metadata.native_session_id,metadata.source_locator,metadata.title,changed_at_ms])?;
        tx.execute("INSERT OR IGNORE INTO company_share_exclusions(binding_id,source_key) SELECT binding_id,?1 FROM company_share_bindings WHERE state!='cancelled'", [source_key])?;
        tx.execute(
            "DELETE FROM company_upload_queue WHERE source_key=?1",
            [source_key],
        )?;
        tx.execute(
            "DELETE FROM company_push_jobs WHERE source_key=?1 AND publication_id IS NULL",
            [source_key],
        )?;
        tx.execute(
            "DELETE FROM collection_seen WHERE agent=?1 AND locator=?2",
            params![metadata.agent, metadata.source_locator],
        )?;
        tx.execute(
            "DELETE FROM collection_issues WHERE agent=?1 AND locator=?2",
            params![metadata.agent, metadata.source_locator],
        )?;
        tx.execute("DELETE FROM revision_objects WHERE revision_id IN (SELECT revision_id FROM revisions WHERE session_id=?1)", [&session_id])?;
        tx.execute("DELETE FROM revisions WHERE session_id=?1", [&session_id])?;
        tx.execute("DELETE FROM sessions WHERE session_id=?1", [&session_id])?;
        tx.commit()?;
        drop(conn);
        drop(_object_guard);
        self.cleanup_orphan_objects(Duration::ZERO)?;
        Ok(())
    }

    pub fn recollect_local_session(&self, source_key: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (agent,locator): (String,String) = conn.query_row("SELECT agent,source_locator FROM local_session_state WHERE source_key=?1 AND state='deleted'", [source_key], |row| Ok((row.get(0)?,row.get(1)?)))?;
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM local_session_state WHERE source_key=?1 AND state='deleted'",
            [source_key],
        )?;
        tx.execute(
            "DELETE FROM collection_seen WHERE agent=?1 AND locator=?2",
            params![agent, locator],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore_deleted_marker(&self, state: &LocalSessionState) -> Result<()> {
        if state.state != "deleted" || self.latest(&state.source_key)?.is_some() {
            bail!("cannot restore a deleted marker for an active archive");
        }
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("INSERT OR REPLACE INTO local_session_state(source_key,agent,native_session_id,source_locator,title,state,changed_at_ms) VALUES(?1,?2,?3,?4,?5,'deleted',?6)",
            params![state.source_key,state.agent,state.native_session_id,state.source_locator,state.title,state.changed_at_ms])?;
        Ok(())
    }

    /// Read only catalog metadata for a sharing preview. No raw or parsed
    /// archive object is opened until the user explicitly requests detail.
    pub fn session_summaries(&self) -> Result<Vec<ArchivedSessionSummary>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT s.source_key,r.revision_id,r.metadata_json,\
             (SELECT count(*) FROM revisions history WHERE history.session_id=s.session_id) \
             FROM sessions s JOIN revisions r ON r.revision_id=s.latest_revision_id ORDER BY s.source_key",
        )?;
        let rows = stmt.query_map([], |row| {
            let metadata_json: String = row.get(2)?;
            let metadata = serde_json::from_str(&metadata_json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(ArchivedSessionSummary {
                source_key: row.get(0)?,
                latest_revision_id: row.get(1)?,
                metadata,
                revision_count: row.get::<_, i64>(3)? as usize,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    fn read_revision(
        &self,
        conn: &Connection,
        revision_id: &str,
    ) -> Result<Option<ArchivedRevision>> {
        let row = conn.query_row(
            "SELECT session_id,revision_id,revision_seq,metadata_json,captured_at_ms,raw_hash,parsed_hash,raw_size,parsed_size FROM revisions WHERE revision_id=?1",
            [revision_id], |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, i64>(2)?,r.get::<_, String>(3)?,r.get::<_, i64>(4)?,r.get::<_, String>(5)?,r.get::<_, String>(6)?,r.get::<_, i64>(7)?,r.get::<_, i64>(8)?)),
        ).optional()?;
        let Some((
            session_id,
            revision_id,
            source_seq,
            metadata_json,
            captured_at_ms,
            raw_hash,
            parsed_hash,
            raw_size,
            parsed_size,
        )) = row
        else {
            return Ok(None);
        };
        let raw = self.read_chunks(&conn, &revision_id, "raw", &raw_hash, raw_size)?;
        let parsed = self.read_chunks(&conn, &revision_id, "parsed", &parsed_hash, parsed_size)?;
        let metadata: ArchiveMetadata = serde_json::from_str(&metadata_json)?;
        Ok(Some(ArchivedRevision {
            receipt: RevisionReceipt {
                source_key: metadata.source_key.clone(),
                session_id,
                revision_id,
                source_seq,
                created: false,
            },
            metadata,
            captured_at_ms,
            raw,
            parsed,
        }))
    }

    fn put_chunks(&self, bytes: &[u8]) -> Result<Vec<String>> {
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes.chunks(CHUNK_SIZE).collect()
        };
        let mut hashes = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let hash = digest(chunk);
            let path = self.object_path(&hash);
            if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                let free = free_bytes(&self.data_root)?;
                if free
                    < self
                        .min_free_bytes
                        .saturating_add(chunk.len() as u64)
                        .saturating_add(64 * 1024)
                {
                    bail!("local storage is below the configured free-space reserve; archive revision remains pending");
                }
                private_dir(
                    &self
                        .data_root
                        .join("archive/objects/sha256")
                        .join(&hash[..2]),
                )?;
                private_dir(path.parent().unwrap())?;
                let nonce = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
                let staging = self.data_root.join(format!(
                    "archive/staging/{}-{nonce}-{hash}",
                    std::process::id()
                ));
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&staging)
                    .with_context(|| format!("create staging object {}", staging.display()))?;
                file.write_all(chunk)?;
                file.sync_all()?;
                match fs::hard_link(&staging, &path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => {
                        let _ = fs::remove_file(&staging);
                        return Err(e.into());
                    }
                }
                fs::remove_file(&staging)?;
                sync_dir(path.parent().unwrap())?;
            }
            let object_meta = fs::symlink_metadata(&path)?;
            if !object_meta.file_type().is_file() {
                bail!("archive object is not a regular file");
            }
            let mut check = Vec::new();
            OpenOptions::new()
                .read(true)
                .open(&path)?
                .read_to_end(&mut check)?;
            if digest(&check) != hash {
                bail!("archive object {hash} failed checksum before commit");
            }
            hashes.push(hash);
        }
        Ok(hashes)
    }

    fn read_chunks(
        &self,
        conn: &Connection,
        revision_id: &str,
        kind: &str,
        expected_hash: &str,
        expected_size: i64,
    ) -> Result<Vec<u8>> {
        let mut stmt = conn.prepare("SELECT object_hash FROM revision_objects WHERE revision_id=?1 AND kind=?2 ORDER BY ordinal")?;
        let hashes = stmt
            .query_map(params![revision_id, kind], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if hashes.is_empty() {
            bail!("revision has no {kind} objects");
        }
        let mut out = Vec::new();
        for hash in hashes {
            let mut chunk = Vec::new();
            let path = self.object_path(&hash);
            if !fs::symlink_metadata(&path)?.file_type().is_file() {
                bail!("archive object is not a regular file");
            }
            OpenOptions::new()
                .read(true)
                .open(path)?
                .read_to_end(&mut chunk)?;
            if digest(&chunk) != hash {
                bail!("corrupt archive object {hash}");
            }
            out.extend(chunk);
        }
        if out.len() as i64 != expected_size || digest(&out) != expected_hash {
            bail!("corrupt {kind} manifest");
        }
        Ok(out)
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        self.data_root
            .join("archive/objects/sha256")
            .join(&hash[..2])
            .join(&hash[2..4])
            .join(hash)
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn directory_matches(metadata: &ArchiveMetadata, directory: &Path) -> bool {
    let Some(initial) = metadata.initial_working_directory.as_deref() else {
        return false;
    };
    let initial = Path::new(initial);
    initial.is_absolute()
        && initial
            .canonicalize()
            .is_ok_and(|canonical| canonical.starts_with(directory))
}

fn has_sqlite_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM pragma_table_info(?1) WHERE name=?2",
            params![table, column],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .is_some())
}

fn free_bytes(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs initializes the output on success and only reads the NUL-terminated path.
    if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { stat.assume_init() };
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

fn reject_relocated_root(root: &Path) -> Result<()> {
    for (name, is_target) in [
        ("relocation-intent.json", false),
        ("relocation-target.json", true),
    ] {
        let intent = root.join(name);
        let meta = match fs::symlink_metadata(&intent) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !meta.file_type().is_file() {
            bail!("DATA relocation intent must be a regular file");
        }
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&intent)?)?;
        let config = value
            .get("config_file")
            .and_then(serde_json::Value::as_str)
            .context("DATA relocation intent has no config file")?;
        let pointer = match fs::read(config) {
            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !is_target => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("relocation target is not yet selected")
            }
            Err(error) => return Err(error.into()),
        };
        let Some(selected) = pointer.get("data_root").and_then(serde_json::Value::as_str) else {
            bail!("DATA root pointer is invalid");
        };
        if Path::new(selected).canonicalize()? != root.canonicalize()? {
            bail!("this DATA root is not the configured authoritative root");
        }
    }
    Ok(())
}

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    if !fs::symlink_metadata(path)?.file_type().is_dir() {
        bail!(
            "archive directory must not be a symlink: {}",
            path.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
