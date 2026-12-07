//! Read-only local preview for the explicit company sharing confirmation.
//! A preview never registers a binding, queues an upload, or reads the native
//! source again. The caller must still authenticate and confirm the exact
//! company instance, account, project, history mode, and exclusion list.

use agent_cospace_archive::ArchiveStore;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareCandidate {
    pub source_key: String,
    pub archive_revision_id: String,
    pub agent: String,
    pub title: String,
    pub initial_working_directory: String,
    pub revision_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharePreview {
    pub snapshot_id: String,
    pub directory: String,
    pub candidates: Vec<ShareCandidate>,
    pub unclassified_sessions: usize,
    pub outside_directory_sessions: usize,
    pub entire_session_warning: String,
}

pub fn preview_directory(archive: &ArchiveStore, directory: &Path) -> Result<SharePreview> {
    if !directory.is_absolute() {
        bail!("local project directory must be absolute");
    }
    let directory = directory
        .canonicalize()
        .context("local project directory is not accessible")?;
    if !directory.is_dir() || directory == Path::new("/") {
        bail!("local project must be a specific directory");
    }
    let mut candidates = Vec::new();
    let mut unclassified_sessions = 0;
    let mut outside_directory_sessions = 0;
    for summary in archive.session_summaries()? {
        let Some(initial) = summary.metadata.initial_working_directory.as_deref() else {
            unclassified_sessions += 1;
            continue;
        };
        let initial = Path::new(initial);
        if !initial.is_absolute() {
            unclassified_sessions += 1;
            continue;
        }
        let Ok(initial) = initial.canonicalize() else {
            unclassified_sessions += 1;
            continue;
        };
        if !initial.starts_with(&directory) {
            outside_directory_sessions += 1;
            continue;
        }
        candidates.push(ShareCandidate {
            source_key: summary.source_key,
            archive_revision_id: summary.latest_revision_id,
            agent: summary.metadata.agent,
            title: summary.metadata.title,
            initial_working_directory: initial.to_string_lossy().into_owned(),
            revision_count: summary.revision_count,
        });
    }
    candidates.sort_by(|a, b| a.source_key.cmp(&b.source_key));
    let snapshot_id = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            directory.to_string_lossy().as_ref(),
            &candidates,
            unclassified_sessions,
            outside_directory_sessions,
        ))?)
    );
    Ok(SharePreview {
        snapshot_id,
        directory: directory.to_string_lossy().into_owned(),
        candidates,
        unclassified_sessions,
        outside_directory_sessions,
        entire_session_warning: "Directory matching includes each complete session; its content may involve other directories or projects. Review and exclude individual sessions before confirming company sharing.".into(),
    })
}
