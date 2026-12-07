//! Explicit development copy of committed archive bytes. The PRD dataset
//! export requires message lineage, turns and attachment manifests as well.

use agent_cospace_archive::{ArchiveStore, ArchivedRevision};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use wake_core::models::{MessageKind, SessionMeta, SidechainInfo, TranscriptMessage};

struct NativeRecord {
    reference: serde_json::Value,
    value: serde_json::Value,
    timestamp_ms: Option<i64>,
    role: Option<String>,
    group_key: Option<String>,
}

fn native_records(raw: &[u8], raw_hash: &str) -> Result<Vec<NativeRecord>> {
    let mut out = Vec::new();
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) {
        if value.get("format").and_then(|v| v.as_str()) == Some("opencode-sqlite-session-v1") {
            let tables = value
                .get("tables")
                .and_then(|v| v.as_object())
                .context("OpenCode raw tables missing")?;
            let mut message_identity = BTreeMap::<String, (Option<String>, Option<i64>)>::new();
            for row in tables
                .get("message")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                if let (Some(id), Some(data)) = (
                    row.get("id").and_then(|v| v.as_str()),
                    row.get("data").and_then(|v| v.as_str()),
                ) {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) {
                        message_identity.insert(
                            id.to_owned(),
                            (
                                parsed
                                    .get("role")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_owned),
                                parsed.pointer("/time/created").and_then(|v| v.as_i64()),
                            ),
                        );
                    }
                }
            }
            for table in [
                "session",
                "session_v2",
                "message",
                "part",
                "session_message",
            ] {
                for row in tables
                    .get(table)
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let key = row
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .or_else(|| {
                            row.get("__rowid")
                                .and_then(|v| v.as_i64())
                                .map(|n| n.to_string())
                        })
                        .context("OpenCode raw row has no stable record key")?;
                    let embedded = row
                        .get("data")
                        .and_then(|v| v.as_str())
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                    let group_key = if table == "message" {
                        Some(key.clone())
                    } else {
                        row.get("message_id")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                    };
                    let inherited = group_key.as_ref().and_then(|key| message_identity.get(key));
                    let timestamp_ms = embedded
                        .as_ref()
                        .and_then(|v| v.pointer("/time/created"))
                        .and_then(|v| v.as_i64())
                        .or_else(|| inherited.and_then(|(_, ts)| *ts))
                        .or_else(|| row.get("time_created").and_then(|v| v.as_i64()));
                    let role = embedded
                        .as_ref()
                        .and_then(|v| v.get("role"))
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .or_else(|| {
                            row.get("type")
                                .and_then(|v| v.as_str())
                                .filter(|s| {
                                    matches!(*s, "user" | "assistant" | "system" | "synthetic")
                                })
                                .map(|s| {
                                    if s == "synthetic" {
                                        "user".to_owned()
                                    } else {
                                        s.to_owned()
                                    }
                                })
                        })
                        .or_else(|| inherited.and_then(|(role, _)| role.clone()));
                    out.push(NativeRecord {
                        reference: serde_json::json!({"object_id":raw_hash,"table":table,"record_key":key,"record_type":row.get("type")}),
                        value: embedded.unwrap_or_else(|| row.clone()), timestamp_ms,
                        role, group_key,
                    });
                }
            }
            return Ok(out);
        }
    }
    let mut start = 0;
    for line in raw.split_inclusive(|byte| *byte == b'\n') {
        let end = start + line.len();
        if !line.iter().all(u8::is_ascii_whitespace) {
            // A complete but malformed native line is still an auditable
            // unknown event. Its exact byte interval remains in raw.bin.
            let value: serde_json::Value =
                serde_json::from_slice(line).unwrap_or(serde_json::Value::Null);
            let event_key = value
                .get("uuid")
                .or_else(|| value.get("id"))
                .or_else(|| value.pointer("/payload/id"))
                .and_then(|v| v.as_str());
            let timestamp_ms = value.get("timestamp").and_then(|v| {
                v.as_i64().or_else(|| {
                    v.as_str()
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .map(|v| v.timestamp_millis())
                })
            });
            let role = value
                .get("role")
                .or_else(|| value.pointer("/payload/role"))
                .or_else(|| value.pointer("/message/role"))
                .or_else(|| value.pointer("/payload/message/role"))
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .or_else(|| match value.get("type").and_then(|v| v.as_str()) {
                    Some("user" | "assistant" | "system") => {
                        value["type"].as_str().map(str::to_owned)
                    }
                    _ => None,
                });
            out.push(NativeRecord {
                reference: serde_json::json!({"object_id":raw_hash,"byte_start":start,"byte_end":end,"event_key":event_key}),
                value, timestamp_ms, role, group_key: None,
            });
        }
        start = end;
    }
    Ok(out)
}

fn unknown_native_records(
    agent: &str,
    records: &[NativeRecord],
    expected: u64,
) -> Result<Vec<(usize, usize, serde_json::Value)>> {
    if expected == 0 {
        return Ok(Vec::new());
    }
    let mut unknown = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let value = &record.value;
        let typ = value.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let is_unknown = match agent {
            "codex" => {
                if value.is_null() {
                    true
                } else if value.get("record_type").is_some() {
                    false
                } else if value.get("payload").is_none() {
                    !matches!(typ, "compacted" | "world_state")
                } else {
                    !matches!(
                        typ,
                        "session_meta"
                            | "turn_context"
                            | "response_item"
                            | "event_msg"
                            | "compacted"
                            | "world_state"
                            | "inter_agent_communication_metadata"
                            | "token_usage_record"
                    ) && !(typ == "realtime_item"
                        && matches!(
                            value.pointer("/payload/type").and_then(|v| v.as_str()),
                            Some("realtime_session_started" | "realtime_session_closed")
                        ))
                }
            }
            "claude-code" => {
                value.is_null()
                    || !matches!(
                        typ,
                        "user"
                            | "assistant"
                            | "system"
                            | "custom-title"
                            | "ai-title"
                            | "queue-operation"
                            | "mode"
                            | "last-prompt"
                            | "permission-mode"
                            | "file-history-snapshot"
                            | "file-history-delta"
                            | "pr-link"
                            | "frame-link"
                            | "attachment"
                            | "summary"
                            | "atis-latch"
                            | "bridge-session"
                            | "agent-name"
                            | "cost-state"
                            | "api-request"
                            | "api-request-blob"
                            | "api-request-shape"
                            | "relocated"
                            | "worktree-state"
                    ) && !(typ == "progress"
                        && value.pointer("/data/type").and_then(|v| v.as_str())
                            == Some("hook_progress"))
            }
            "workbuddy" => {
                value.is_null()
                    || (typ == "message"
                        && !matches!(
                            value.get("role").and_then(|v| v.as_str()),
                            Some("user" | "assistant" | "system")
                        ))
                    || !matches!(
                        typ,
                        "message"
                            | "reasoning"
                            | "function_call"
                            | "function_call_result"
                            | "custom-title"
                            | "ai-title"
                            | "topic"
                            | "file-history-snapshot"
                            | "summary"
                            | "turn-metrics"
                            | "goal-result"
                            | "goal-progress"
                            | "resend-fork-notice"
                            | "acp-terminal-state"
                            | "model-usage"
                            | "credit-usage"
                            | "session-meta"
                            | "context-usage"
                            | "request-recovery"
                    )
            }
            "opencode" => {
                match record.reference.get("table").and_then(|v| v.as_str()) {
                    Some("message") => {
                        value
                            .get("data")
                            .and_then(|v| v.as_str())
                            .is_some_and(|data| {
                                serde_json::from_str::<serde_json::Value>(data).is_err()
                            })
                    }
                    Some("part") => {
                        // Invalid JSON parts are skipped by the source parser;
                        // only parsed, unrecognized part types count as unknown.
                        if value.get("data").is_some() {
                            false
                        } else {
                            !matches!(
                                typ,
                                "text"
                                    | "reasoning"
                                    | "tool"
                                    | "image"
                                    | "subtask"
                                    | "step-start"
                                    | "step-finish"
                                    | "snapshot"
                                    | "patch"
                                    | "agent"
                                    | "retry"
                                    | "compaction"
                                    | "timeline"
                                    | "checkpoint"
                                    | "file"
                            )
                        }
                    }
                    Some("session_message") => {
                        let kind = record
                            .reference
                            .get("record_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if value.get("data").is_some() {
                            true
                        } else {
                            !matches!(
                                kind,
                                "user"
                                    | "synthetic"
                                    | "system"
                                    | "shell"
                                    | "assistant"
                                    | "compaction"
                                    | "agent-switched"
                                    | "model-switched"
                            )
                        }
                    }
                    _ => false,
                }
            }
            _ => bail!("unknown-event lineage is unavailable for {agent}"),
        };
        if is_unknown {
            unknown.push((index, 0, record.reference.clone()));
        }
        if agent == "opencode"
            && record.reference.get("table").and_then(|v| v.as_str()) == Some("session_message")
            && record.reference.get("record_type").and_then(|v| v.as_str()) == Some("assistant")
        {
            for (part_index, part) in value
                .get("content")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .enumerate()
            {
                let kind = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if !matches!(
                    kind,
                    "text"
                        | "reasoning"
                        | "tool"
                        | "image"
                        | "subtask"
                        | "step-start"
                        | "step-finish"
                        | "snapshot"
                        | "patch"
                        | "agent"
                        | "retry"
                        | "compaction"
                        | "timeline"
                        | "checkpoint"
                        | "file"
                ) {
                    let mut reference = record.reference.clone();
                    reference["part_index"] = serde_json::json!(part_index);
                    unknown.push((index, part_index + 1, reference));
                }
            }
        }
    }
    if unknown.len() as u64 != expected {
        bail!("native unknown-event count does not match archived parser diagnostics: expected {expected}, located {}; formal export stopped", unknown.len());
    }
    Ok(unknown)
}

fn contains_text(value: &serde_json::Value, text: &str) -> bool {
    match value {
        serde_json::Value::String(s) => s.contains(text),
        serde_json::Value::Array(items) => items.iter().any(|item| contains_text(item, text)),
        serde_json::Value::Object(fields) => fields.values().any(|item| contains_text(item, text)),
        _ => false,
    }
}

fn matches_message_text(value: &serde_json::Value, text: &str) -> bool {
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() < 24 {
        return !chars.is_empty() && contains_text(value, text);
    }
    let sample_len = 24;
    let starts = [
        0,
        chars.len() / 4,
        chars.len() / 2,
        chars.len() * 3 / 4,
        chars.len() - sample_len,
    ];
    let hits = starts
        .iter()
        .filter(|start| {
            let start = (**start).min(chars.len() - sample_len);
            contains_text(
                value,
                &chars[start..start + sample_len].iter().collect::<String>(),
            )
        })
        .count();
    hits >= if chars.len() >= 80 { 2 } else { 1 }
}

fn message_ref(
    records: &[NativeRecord],
    message: &TranscriptMessage,
    last: usize,
) -> Result<(usize, serde_json::Value)> {
    let text = message.text.trim();
    if message.kind == MessageKind::Meta
        && message.role == wake_core::models::Role::System
        && text.starts_with("── ")
        && text.contains("inherited from the parent thread")
    {
        let boundary = records
            .iter()
            .position(|record| {
                record.value.get("type").and_then(|value| value.as_str()) == Some("response_item")
                    && record
                        .value
                        .pointer("/payload/type")
                        .and_then(|value| value.as_str())
                        == Some("agent_message")
            })
            .context("cannot locate Codex inherited-history boundary")?;
        if boundary == 0 {
            bail!("empty Codex inherited-history prefix");
        }
        let refs = records[..boundary]
            .iter()
            .map(|record| record.reference.clone())
            .collect();
        return Ok((boundary - 1, serde_json::Value::Array(refs)));
    }
    let mut best: Option<(i32, usize)> = None;
    for (index, record) in records.iter().enumerate().skip(last) {
        let role_ok = record.role.as_deref() == Some(message.role.as_str());
        let time_ok = message.timestamp.is_some_and(|time| {
            record
                .timestamp_ms
                .is_some_and(|native| time.abs_diff(native) <= 1000)
        });
        let content_ok = matches_message_text(&record.value, text);
        let image_ok = (!message.images.is_empty() || text == "[image]")
            && record.value.to_string().contains("image");
        let compact_boundary_ok = message.role == wake_core::models::Role::System
            && message.kind == MessageKind::CompactSummary
            && record.value.get("type").and_then(|v| v.as_str()) == Some("system")
            && record.value.get("subtype").and_then(|v| v.as_str()) == Some("compact_boundary");
        let tool_ok = !message.tool_calls.is_empty()
            && message
                .tool_calls
                .iter()
                .any(|call| !call.id.is_empty() && record.value.to_string().contains(&call.id));
        // A matching timestamp and role alone can select the wrong native
        // event when an adapter emits several messages in one millisecond.
        if !(content_ok || image_ok || tool_ok || compact_boundary_ok) {
            continue;
        }
        if !((time_ok && (role_ok || content_ok || image_ok || tool_ok))
            || (role_ok && (content_ok || image_ok || tool_ok))
            || (content_ok && message.timestamp.is_none()))
        {
            continue;
        }
        let score = (if time_ok { 100 } else { 0 })
            + (if content_ok { 50 } else { 0 })
            + (if role_ok { 20 } else { 0 })
            + (if image_ok && role_ok { 10 } else { 0 })
            + (if compact_boundary_ok { 50 } else { 0 })
            + (if tool_ok { 30 } else { 0 });
        if score >= 50 && best.is_none_or(|(old, _)| score > old) {
            best = Some((score, index));
        }
    }
    let index = best.map(|(_, index)| index).context(format!(
        "cannot locate native event for message {} ({}); formal export stopped",
        message.seq,
        message.role.as_str()
    ))?;
    let mut references = vec![records[index].reference.clone()];
    if let Some(group) = &records[index].group_key {
        for record in records {
            if record.group_key.as_ref() == Some(group) && !references.contains(&record.reference) {
                references.push(record.reference.clone());
            }
        }
    }
    for call in &message.tool_calls {
        if call.id.is_empty() {
            continue;
        }
        for record in records {
            if record.value.to_string().contains(&call.id)
                && !references.contains(&record.reference)
            {
                references.push(record.reference.clone());
            }
        }
    }
    Ok((index, serde_json::Value::Array(references)))
}

/// Render only committed parsed archive content. The native source may have
/// disappeared; a missing child transcript must not trigger a native reread.
pub fn markdown_from_parsed(
    parsed: &serde_json::Value,
    fallback_meta: &SessionMeta,
) -> Result<String> {
    let meta = parsed
        .get("session_meta")
        .cloned()
        .map(serde_json::from_value::<SessionMeta>)
        .transpose()?
        .unwrap_or_else(|| fallback_meta.clone());
    let mainline: Vec<TranscriptMessage> = serde_json::from_value(
        parsed
            .get("mainline")
            .cloned()
            .context("archive has no mainline")?,
    )?;
    let sidechains: Vec<SidechainInfo> = serde_json::from_value(
        parsed
            .get("sidechains")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )?;
    let children: std::collections::BTreeMap<String, Vec<TranscriptMessage>> =
        serde_json::from_value(
            parsed
                .get("sidechain_messages")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )?;
    let sidechains = sidechains
        .into_iter()
        .map(|sidechain| {
            let messages = children.get(&sidechain.id).cloned().unwrap_or_default();
            (sidechain, messages)
        })
        .collect::<Vec<_>>();
    Ok(safe_conversation_markdown(&meta, &mainline, &sidechains))
}

fn safe_conversation_markdown(
    meta: &SessionMeta,
    mainline: &[TranscriptMessage],
    sidechains: &[(SidechainInfo, Vec<TranscriptMessage>)],
) -> String {
    let mut out = String::from("# Agent CoSpace conversation\n\n");
    out.push_str("## Title\n\n");
    fenced_text(&mut out, &meta.title);
    out.push_str("## Source\n\n");
    fenced_text(
        &mut out,
        &format!(
            "agent: {}\nnative session: {}\nsource: {}",
            meta.agent.as_str(),
            meta.id,
            meta.file_path
        ),
    );
    out.push_str("## Mainline\n\n");
    for message in mainline {
        render_safe_message(&mut out, message);
    }
    for (sidechain, messages) in sidechains {
        out.push_str("## Sidechain\n\n");
        fenced_text(
            &mut out,
            &format!("id: {}\nlabel: {}", sidechain.id, sidechain.label()),
        );
        for message in messages {
            render_safe_message(&mut out, message);
        }
    }
    out
}

fn render_safe_message(out: &mut String, message: &TranscriptMessage) {
    out.push_str(&format!(
        "### {} · {}\n\n",
        message.role.title(),
        message.seq
    ));
    if !message.text.is_empty() {
        fenced_text(out, &message.text);
    }
    if let Some(thinking) = &message.thinking {
        out.push_str("Thinking:\n\n");
        fenced_text(out, thinking);
    }
    for (index, tool) in message.tool_calls.iter().enumerate() {
        out.push_str(&format!("Tool event {}:\n\n", index + 1));
        fenced_text(
            out,
            &serde_json::to_string_pretty(tool).unwrap_or_else(|_| "<unavailable>".into()),
        );
    }
    for image in &message.images {
        let hash = format!("{:x}", Sha256::digest(&image.bytes));
        out.push_str("Archived image:\n\n");
        fenced_text(
            out,
            &format!(
                "sha256: {hash}\nmedia type: {}\nbytes: {}",
                image.media_type,
                image.bytes.len()
            ),
        );
    }
}

fn fenced_text(out: &mut String, value: &str) {
    let mut run = 0usize;
    let mut longest = 0usize;
    for byte in value.bytes() {
        if byte == b'~' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "~".repeat(longest.max(2) + 1);
    out.push_str(&fence);
    out.push_str("text\n");
    for ch in value.chars() {
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        } else {
            out.push('�');
        }
    }
    out.push('\n');
    out.push_str(&fence);
    out.push_str("\n\n");
}

#[derive(Serialize)]
struct ExportManifest {
    format: &'static str,
    source_key: String,
    revision_count: usize,
    revisions: Vec<ExportRevision>,
}

#[derive(Serialize)]
struct ExportRevision {
    archive_session_id: String,
    archive_revision_id: String,
    source_seq: i64,
    parser_version: String,
    raw_sha256: String,
    parsed_sha256: String,
    raw_bytes: usize,
    parsed_bytes: usize,
    directory: String,
}

fn write_checked(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub fn export_dev(
    archive: &ArchiveStore,
    source_key: &str,
    destination: &Path,
    include_history: bool,
) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => bail!("export destination already exists"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = destination
        .parent()
        .context("export destination needs a parent directory")?;
    let parent = parent.canonicalize()?;
    let name = destination
        .file_name()
        .context("export destination needs a directory name")?;
    let destination = parent.join(name);
    let data_root = archive.data_root().canonicalize()?;
    if destination.starts_with(&data_root) || data_root.starts_with(&destination) {
        bail!("export destination cannot overlap the archive data root");
    }
    let ids = archive.revision_ids(source_key)?;
    let selected = if include_history {
        ids
    } else {
        ids.into_iter().rev().take(1).collect()
    };
    if selected.is_empty() {
        bail!("archived session not found");
    }
    let temporary = tempfile::Builder::new()
        .prefix(".agent-cospace-export-")
        .tempdir_in(&parent)?;
    let mut revisions = Vec::new();
    for (index, id) in selected.iter().enumerate() {
        let revision = archive
            .revision(id)?
            .context("archived revision disappeared")?;
        let folder = format!("revision-{:06}", index + 1);
        let path = temporary.path().join(&folder);
        fs::create_dir(&path)?;
        write_checked(&path.join("raw.bin"), &revision.raw)?;
        write_checked(&path.join("parsed.json"), &revision.parsed)?;
        let raw_sha256 = format!("{:x}", Sha256::digest(&revision.raw));
        let parsed_sha256 = format!("{:x}", Sha256::digest(&revision.parsed));
        revisions.push(ExportRevision {
            archive_session_id: revision.receipt.session_id,
            archive_revision_id: revision.receipt.revision_id,
            source_seq: revision.receipt.source_seq,
            parser_version: revision.metadata.parser_version,
            raw_sha256,
            parsed_sha256,
            raw_bytes: revision.raw.len(),
            parsed_bytes: revision.parsed.len(),
            directory: folder,
        });
        File::open(&path)?.sync_all()?;
    }
    let manifest = ExportManifest {
        format: "development-archive-copy-v1",
        source_key: source_key.to_owned(),
        revision_count: revisions.len(),
        revisions,
    };
    write_checked(
        &temporary.path().join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    File::open(temporary.path())?.sync_all()?;
    fs::rename(temporary.path(), &destination)?;
    File::open(&parent)?.sync_all()?;
    Ok(())
}

/// A durable, explicitly marked draft of the PRD dataset. Draft source_refs
/// identify the checked raw revision as a whole. Consumers must inspect
/// `lineage_granularity` before treating a row as training evidence.
pub fn export_dataset_draft(
    archive: &ArchiveStore,
    source_key: &str,
    destination: &Path,
    include_history: bool,
) -> Result<()> {
    export_dataset_archive(archive, source_key, destination, include_history, false)
}

pub fn export_dataset(
    archive: &ArchiveStore,
    source_key: &str,
    destination: &Path,
    include_history: bool,
) -> Result<()> {
    export_dataset_archive(archive, source_key, destination, include_history, true)
}

fn export_dataset_archive(
    archive: &ArchiveStore,
    source_key: &str,
    destination: &Path,
    include_history: bool,
    formal: bool,
) -> Result<()> {
    let mut ids = archive.revision_ids(source_key)?;
    if ids.is_empty() {
        bail!("archived session not found");
    }
    if !include_history {
        ids = ids.into_iter().rev().take(1).collect();
    }
    let revisions = ids
        .iter()
        .map(|id| archive.revision(id)?.context("revision disappeared"))
        .collect::<Result<Vec<_>>>()?;
    export_dataset_revisions(
        &revisions,
        source_key,
        destination,
        Some(archive.data_root()),
        formal,
        &|| Ok(()),
    )
}

pub fn export_dataset_revisions(
    revisions: &[ArchivedRevision],
    source_key: &str,
    destination: &Path,
    data_root: Option<&Path>,
    formal: bool,
    access_check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => bail!("export destination already exists"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = destination
        .parent()
        .context("export destination needs a parent")?
        .canonicalize()?;
    let name = destination
        .file_name()
        .context("export destination needs a name")?;
    let destination = parent.join(name);
    if let Some(data_root) = data_root {
        let data_root = data_root.canonicalize()?;
        if destination.starts_with(&data_root) || data_root.starts_with(&destination) {
            bail!("export destination cannot overlap archive DATA");
        }
    }
    if revisions.is_empty() {
        bail!("no revisions selected for export");
    }
    let temporary = tempfile::Builder::new()
        .prefix(".agent-cospace-dataset-")
        .tempdir_in(&parent)?;
    let mut manifest_revisions = Vec::new();
    let mut has_native_final = false;
    for (ordinal, revision) in revisions.iter().enumerate() {
        access_check()?;
        let parsed: serde_json::Value = serde_json::from_slice(&revision.parsed)?;
        let folder = format!("revision-{:06}", ordinal + 1);
        let root = temporary.path().join(&folder);
        fs::create_dir(&root)?;
        let attachments_dir = root.join("attachments");
        fs::create_dir(&attachments_dir)?;
        access_check()?;
        write_checked(&root.join("raw.bin"), &revision.raw)?;
        access_check()?;
        write_checked(&root.join("parsed.json"), &revision.parsed)?;
        let raw_hash = format!("{:x}", Sha256::digest(&revision.raw));
        let parsed_hash = format!("{:x}", Sha256::digest(&revision.parsed));
        let records = if formal {
            native_records(&revision.raw, &raw_hash)?
        } else {
            Vec::new()
        };
        let refs = serde_json::json!([{
            "object_id": raw_hash,
            "byte_start": 0,
            "byte_end": revision.raw.len(),
            "granularity": "revision_snapshot"
        }]);
        let mainline: Vec<TranscriptMessage> = serde_json::from_value(
            parsed
                .get("mainline")
                .cloned()
                .context("parsed mainline missing")?,
        )?;
        let sidechains: Vec<SidechainInfo> = serde_json::from_value(
            parsed
                .get("sidechains")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )?;
        let children: BTreeMap<String, Vec<TranscriptMessage>> = serde_json::from_value(
            parsed
                .get("sidechain_messages")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )?;
        let sidechain_raws: BTreeMap<String, String> = serde_json::from_value(
            parsed
                .get("sidechain_raw_base64")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )?;
        let mut message_rows = Vec::new();
        let mut turn_rows = Vec::new();
        let mut attachment_rows = BTreeMap::<String, serde_json::Value>::new();
        let mut branches = vec![("mainline".to_string(), mainline, records)];
        let mut sidechain_objects = Vec::new();
        for sidechain in sidechains {
            let id = Path::new(&sidechain.id);
            if id.components().count() != 1
                || !matches!(
                    id.components().next(),
                    Some(std::path::Component::Normal(_))
                )
            {
                bail!("unsafe sidechain export identifier");
            }
            let messages = children.get(&sidechain.id).cloned().unwrap_or_default();
            let child_records = if formal && !messages.is_empty() {
                let encoded = sidechain_raws.get(&sidechain.id)
                    .context("formal export requires archived sidechain raw bytes; recapture the native session")?;
                let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)?;
                let hash = format!("{:x}", Sha256::digest(&bytes));
                let relative = format!("sidechains/{}/raw.bin", sidechain.id);
                let path = root.join(&relative);
                fs::create_dir_all(
                    path.parent()
                        .context("sidechain export path has no parent")?,
                )?;
                access_check()?;
                write_checked(&path, &bytes)?;
                sidechain_objects.push(serde_json::json!({"branch_id":sidechain.id,"path":relative,"sha256":hash,"size_bytes":bytes.len()}));
                native_records(&bytes, &hash)?
            } else {
                Vec::new()
            };
            branches.push((
                format!("sidechain:{}", sidechain.id),
                messages,
                child_records,
            ));
        }
        for (branch, messages, branch_records) in &branches {
            let mut message_ids = Vec::new();
            let mut turn_refs = Vec::new();
            let mut native_finals = Vec::new();
            let mut native_turns = Vec::new();
            let mut last_native = 0;
            for message in messages {
                let mut native_order = None;
                let message_refs = if formal {
                    let (index, located) = message_ref(branch_records, message, last_native)?;
                    native_order = Some(index);
                    last_native = if message.kind == MessageKind::Meta {
                        index
                    } else {
                        index + 1
                    };
                    native_finals.push(
                        revision.metadata.agent == "codex"
                            && message.role == wake_core::models::Role::Assistant
                            && !message.truncated
                            && !message.text.trim().is_empty()
                            && message.tool_calls.is_empty()
                            && branch_records[index]
                                .value
                                .pointer("/payload/phase")
                                .and_then(|v| v.as_str())
                                == Some("final_answer")
                            && branch_records[index]
                                .value
                                .pointer("/payload/status")
                                .and_then(|v| v.as_str())
                                == Some("completed"),
                    );
                    native_turns.push(
                        branch_records[index]
                            .value
                            .pointer("/providerData/conversationRequestId")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned),
                    );
                    turn_refs.push(located[0].clone());
                    located
                } else {
                    native_finals.push(false);
                    native_turns.push(None);
                    refs.clone()
                };
                let stable = format!(
                    "{}:{}:{}:{}",
                    revision.receipt.session_id,
                    branch,
                    message.seq,
                    message.role.as_str()
                );
                let message_id = format!("{:x}", Sha256::digest(stable.as_bytes()));
                let mut images = Vec::new();
                for image in &message.images {
                    let hash = format!("{:x}", Sha256::digest(&image.bytes));
                    let relative = format!("attachments/{hash}.bin");
                    if !attachment_rows.contains_key(&hash) {
                        access_check()?;
                        write_checked(&root.join(&relative), &image.bytes)?;
                        attachment_rows.insert(
                            hash.clone(),
                            serde_json::json!({
                                "sha256":hash,"media_type":image.media_type,
                                "size_bytes":image.bytes.len(),"path":relative
                            }),
                        );
                    }
                    images.push(serde_json::json!({
                        "sha256":hash,"media_type":image.media_type,
                        "size_bytes":image.bytes.len(),"text_offset":image.text_offset
                    }));
                }
                message_rows.push(serde_json::json!({
                    "schema_version":1,
                    "archive_session_id":revision.receipt.session_id,
                    "archive_revision_id":revision.receipt.revision_id,
                    "parser_version":revision.metadata.parser_version,
                    "message_id":message_id,
                    "branch_id":branch,
                    "seq":message.seq,
                    "role":message.role.as_str(),
                    "origin_kind":"unknown",
                    "kind":message.kind,
                    "text":message.text,
                    "truncated":message.truncated,
                    "timestamp_ms":message.timestamp,
                    "model":message.model,
                    "tool_calls":message.tool_calls,
                    "attachments":images,
                    "native_order":native_order,
                    "native_suborder":0,
                    "order_basis":if formal && revision.metadata.agent == "opencode" { "sqlite_snapshot_record_order" } else if formal { "raw_jsonl_line_order" } else { "revision_snapshot" },
                    "source_refs":message_refs
                }));
                message_ids.push(message_id);
            }
            turn_rows.extend(heuristic_turns(
                &revision.receipt.session_id,
                &revision.receipt.revision_id,
                &revision.metadata.parser_version,
                branch,
                messages,
                &message_ids,
                &native_finals,
                &native_turns,
                &if formal {
                    serde_json::Value::Array(turn_refs)
                } else {
                    refs.clone()
                },
            ));
            has_native_final |= native_finals.iter().any(|value| *value);
        }
        let unknown_count = parsed
            .get("unknown_line_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if unknown_count > 0 {
            if formal {
                for (native_order, native_suborder, reference) in
                    unknown_native_records(&revision.metadata.agent, &branches[0].2, unknown_count)?
                {
                    let stable = format!(
                        "{}:mainline:unknown:{}:{}",
                        revision.receipt.session_id, native_order, native_suborder
                    );
                    message_rows.push(serde_json::json!({
                        "schema_version":1,
                        "archive_session_id":revision.receipt.session_id,
                        "archive_revision_id":revision.receipt.revision_id,
                        "parser_version":revision.metadata.parser_version,
                        "message_id":format!("{:x}", Sha256::digest(stable.as_bytes())),
                        "branch_id":"mainline",
                        "role":"unknown",
                        "kind":"unmapped_native_event",
                        "native_order":native_order,
                        "native_suborder":native_suborder,
                        "order_basis":if revision.metadata.agent == "opencode" { "sqlite_snapshot_record_order" } else { "raw_jsonl_line_order" },
                        "source_refs":[reference]
                    }));
                }
            } else {
                message_rows.push(serde_json::json!({
                    "schema_version":1,
                    "archive_session_id":revision.receipt.session_id,
                    "archive_revision_id":revision.receipt.revision_id,
                    "role":"unknown",
                    "kind":"unmapped_native_events",
                    "count":unknown_count,
                    "native_order_known":false,
                    "source_refs":refs,
                    "source_scope":"revision_snapshot"
                }));
            }
        }
        if formal {
            message_rows.sort_by_key(|row| {
                let branch = row.get("branch_id").and_then(|v| v.as_str()).unwrap_or("");
                (
                    branches
                        .iter()
                        .position(|(name, _, _)| name == branch)
                        .unwrap_or(usize::MAX),
                    row.get("native_order")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(u64::MAX),
                    row.get("native_suborder")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    row.get("seq").and_then(|v| v.as_u64()).unwrap_or(0),
                )
            });
        }
        access_check()?;
        write_jsonl(&root.join("messages.jsonl"), &message_rows)?;
        access_check()?;
        write_jsonl(&root.join("turns.jsonl"), &turn_rows)?;
        let fallback: SessionMeta = serde_json::from_value(
            parsed
                .get("session_meta")
                .cloned()
                .context("session metadata missing")?,
        )?;
        let mut conversation = markdown_from_parsed(&parsed, &fallback)?;
        if unknown_count > 0 {
            conversation.push_str(&format!(
                "\n\n> Unrecognized native events: {unknown_count}. See raw.bin.\n"
            ));
        }
        access_check()?;
        write_checked(&root.join("conversation.md"), conversation.as_bytes())?;
        let attachment_rows = attachment_rows.into_values().collect::<Vec<_>>();
        access_check()?;
        write_checked(
            &root.join("attachments.json"),
            &serde_json::to_vec_pretty(&attachment_rows)?,
        )?;
        File::open(&attachments_dir)?.sync_all()?;
        File::open(&root)?.sync_all()?;
        manifest_revisions.push(serde_json::json!({
            "directory":folder,
            "archive_session_id":revision.receipt.session_id,
            "archive_revision_id":revision.receipt.revision_id,
            "source_seq":revision.receipt.source_seq,
            "parser_version":revision.metadata.parser_version,
            "raw_sha256":raw_hash,
            "parsed_sha256":parsed_hash,
            "raw_size_bytes":revision.raw.len(),
            "parsed_size_bytes":revision.parsed.len(),
            "attachment_count":attachment_rows.len(),
            "sidechain_objects":sidechain_objects,
            "attachment_diagnostics":parsed.get("attachment_diagnostics"),
            "unknown_line_count":unknown_count
        }));
    }
    access_check()?;
    let manifest = serde_json::json!({
        "format":if formal { "agent-cospace-dataset-v1" } else { "agent-cospace-dataset-draft-v1" },
        "source_key":source_key,
        "lineage_granularity":if formal { "native_record" } else { "revision_snapshot" },
        "native_final_response_mapping":if has_native_final { "codex_final_answer_phase" } else { "unavailable" },
        "revision_count":manifest_revisions.len(),
        "revisions":manifest_revisions
    });
    access_check()?;
    write_checked(
        &temporary.path().join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    File::open(temporary.path())?.sync_all()?;
    access_check()?;
    fs::rename(temporary.path(), &destination)?;
    File::open(&parent)?.sync_all()?;
    Ok(())
}

fn write_jsonl(path: &Path, rows: &[serde_json::Value]) -> Result<()> {
    let mut file = File::create(path)?;
    for row in rows {
        serde_json::to_writer(&mut file, row)?;
        file.write_all(b"\n")?;
    }
    file.sync_all()?;
    Ok(())
}

fn heuristic_turns(
    session_id: &str,
    revision_id: &str,
    parser_version: &str,
    branch: &str,
    messages: &[TranscriptMessage],
    ids: &[String],
    native_finals: &[bool],
    native_turns: &[Option<String>],
    source_refs: &serde_json::Value,
) -> Vec<serde_json::Value> {
    let mut groups = Vec::<Vec<usize>>::new();
    for (index, message) in messages.iter().enumerate() {
        let new_turn = groups.is_empty()
            || (message.role == wake_core::models::Role::User
                && groups.last().is_some_and(|group| {
                    group
                        .iter()
                        .any(|ix| messages[*ix].role != wake_core::models::Role::User)
                }));
        if new_turn {
            groups.push(Vec::new());
        }
        groups.last_mut().unwrap().push(index);
    }
    let mut rows = Vec::new();
    for (ordinal, group) in groups.iter().enumerate() {
        let users = group
            .iter()
            .filter(|ix| messages[**ix].role == wake_core::models::Role::User)
            .map(|ix| ids[*ix].clone())
            .collect::<Vec<_>>();
        let assistants = group
            .iter()
            .rev()
            .take_while(|ix| {
                let m = &messages[**ix];
                m.role == wake_core::models::Role::Assistant
                    && !m.truncated
                    && !m.text.trim().is_empty()
            })
            .map(|ix| ids[*ix].clone())
            .collect::<Vec<_>>();
        let mut candidate = assistants;
        candidate.reverse();
        let confirmed = !candidate.is_empty()
            && group
                .iter()
                .rev()
                .take(candidate.len())
                .all(|ix| native_finals.get(*ix).copied().unwrap_or(false));
        let native_turn = group
            .first()
            .and_then(|ix| native_turns.get(*ix))
            .and_then(Option::as_deref)
            .filter(|id| {
                group
                    .iter()
                    .all(|ix| native_turns.get(*ix).and_then(Option::as_deref) == Some(*id))
            });
        let following = groups
            .get(ordinal + 1)
            .map(|next| {
                next.iter()
                    .take_while(|ix| messages[**ix].role == wake_core::models::Role::User)
                    .map(|ix| ids[*ix].clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        rows.push(serde_json::json!({
            "schema_version":1,
            "archive_session_id":session_id,
            "archive_revision_id":revision_id,
            "parser_version":parser_version,
            "turn_id":format!("{:x}", Sha256::digest(format!("{session_id}:{branch}:{}", native_turn.unwrap_or(&ordinal.to_string())).as_bytes())),
            "branch_id":branch,
            "turn_detection":if native_turn.is_some() { "native" } else { "heuristic" },
            "user_message_ids":users,
            "candidate_response_message_ids":if confirmed { Vec::<String>::new() } else { candidate.clone() },
            "candidate_reason":if confirmed || candidate.is_empty() { serde_json::Value::Null } else { serde_json::Value::String("last_assistant_group".into()) },
            "final_response_message_ids":if confirmed { candidate } else { Vec::<String>::new() },
            "final_response_detection":if confirmed { "native_confirmed" } else { "unknown" },
            "following_user_message_ids":following,
            "feedback_interpretation":"unclassified",
            "source_refs":source_refs
        }));
    }
    rows
}
