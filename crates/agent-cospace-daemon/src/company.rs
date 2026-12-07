//! Explicit development client for testing the archive-to-server contract.

use agent_cospace_archive::{ArchiveStore, PushIdentity};
use agent_cospace_protocol::{ContentManifest, ContentStream};
use anyhow::{bail, Context, Result};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

const CHUNK_SIZE: usize = 4 * 1024 * 1024;

#[derive(Serialize)]
struct CreateBinding<'a> {
    project_id: &'a str,
}

#[derive(Deserialize)]
struct Binding {
    id: String,
    generation: i64,
}

#[derive(Serialize)]
struct CreateUpload<'a> {
    binding_id: &'a str,
    generation: i64,
    source_key: &'a str,
}

#[derive(Deserialize)]
struct Upload {
    id: String,
}

#[derive(Serialize)]
struct Commit<'a> {
    upload_id: &'a str,
    event_id: String,
    source_revision_id: &'a str,
    source_seq: i64,
    title: &'a str,
    object_hashes: Vec<String>,
    manifest: &'a ContentManifest,
    reshare_confirmed: bool,
}

#[derive(Deserialize)]
struct CommitReceipt {
    publication_id: String,
}

#[derive(Deserialize)]
struct Publication {
    manifest: ContentManifest,
}

#[derive(Deserialize)]
struct ServerInfo {
    server_instance_id: String,
    restore_epoch: String,
    protocol_min: u32,
    protocol_max: u32,
    capabilities: Vec<String>,
    required_capabilities: Vec<String>,
    development_only: bool,
    limits: ServerLimits,
}

#[derive(Deserialize)]
struct ServerLimits {
    max_attachment_bytes: u64,
}

#[derive(Deserialize)]
struct AccountDevice {
    user_id: String,
    device_id: String,
}

fn client() -> Result<Client> {
    Ok(Client::builder().timeout(Duration::from_secs(30)).build()?)
}

fn endpoint(base: &str, path: &str) -> Result<String> {
    let url = reqwest::Url::parse(base)?;
    match url.scheme() {
        "https" => {}
        "http" if matches!(url.host_str(), Some("127.0.0.1" | "::1" | "localhost")) => {}
        _ => bail!("company server requires HTTPS except for loopback development"),
    }
    if url.username() != ""
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("server URL must not contain credentials, query, or fragment");
    }
    Ok(format!("{}/api/v1{path}", base.trim_end_matches('/')))
}

fn stream(bytes: &[u8]) -> (ContentStream, Vec<(String, Vec<u8>)>) {
    let chunks = if bytes.is_empty() {
        vec![&[][..]]
    } else {
        bytes.chunks(CHUNK_SIZE).collect::<Vec<_>>()
    };
    let objects = chunks
        .into_iter()
        .map(|chunk| (format!("{:x}", Sha256::digest(chunk)), chunk.to_vec()))
        .collect::<Vec<_>>();
    (
        ContentStream {
            sha256: format!("{:x}", Sha256::digest(bytes)),
            size_bytes: bytes.len() as i64,
            chunks: objects.iter().map(|(hash, _)| hash.clone()).collect(),
        },
        objects,
    )
}

fn get_stream(
    http: &Client,
    base: &str,
    token: &str,
    publication_id: &str,
    stream: &ContentStream,
    cache_root: Option<&Path>,
) -> Result<Vec<u8>> {
    if stream.chunks.is_empty()
        || stream.chunks.len() > 1024
        || stream.size_bytes < 0
        || stream.size_bytes > 512 * 1024 * 1024
    {
        bail!("invalid content manifest size");
    }
    let mut out = Vec::new();
    for hash in &stream.chunks {
        if !crate::company_cache::valid_hash(hash) {
            bail!("invalid company object hash");
        }
        let bytes = if let Some(bytes) =
            cache_root.and_then(|root| crate::company_cache::read_object(root, hash))
        {
            bytes
        } else {
            let path = format!("/publications/{publication_id}/objects/{hash}");
            let bytes = http
                .get(endpoint(base, &path)?)
                .bearer_auth(token)
                .send()?
                .error_for_status()?
                .bytes()?
                .to_vec();
            if format!("{:x}", Sha256::digest(&bytes)) != *hash {
                bail!("downloaded object failed checksum");
            }
            if let Some(root) = cache_root {
                let _ = crate::company_cache::store_object(root, hash, &bytes);
            }
            bytes
        };
        if format!("{:x}", Sha256::digest(&bytes)) != *hash {
            bail!("downloaded object failed checksum");
        }
        out.extend_from_slice(&bytes);
        if out.len() > 512 * 1024 * 1024 {
            bail!("downloaded content exceeds client limit");
        }
    }
    if out.len() as i64 != stream.size_bytes
        || format!("{:x}", Sha256::digest(&out)) != stream.sha256
    {
        bail!("downloaded content does not match manifest");
    }
    Ok(out)
}

pub fn push(
    archive: &ArchiveStore,
    source_key: &str,
    base: &str,
    token: &str,
    project_id: &str,
) -> Result<String> {
    push_inner(archive, source_key, base, token, project_id, None)
}

pub fn push_bound(
    archive: &ArchiveStore,
    source_key: &str,
    base: &str,
    token: &str,
    project_id: &str,
    binding_id: &str,
    generation: i64,
) -> Result<String> {
    push_inner(
        archive,
        source_key,
        base,
        token,
        project_id,
        Some((binding_id, generation)),
    )
}

fn push_inner(
    archive: &ArchiveStore,
    source_key: &str,
    base: &str,
    token: &str,
    project_id: &str,
    confirmed_binding: Option<(&str, i64)>,
) -> Result<String> {
    let revision = archive
        .latest(source_key)?
        .context("archived session not found")?;
    let sequence = revision.receipt.source_seq;
    let http = client()?;
    let info: ServerInfo = http
        .get(endpoint(base, "/info")?)
        .send()?
        .error_for_status()?
        .json()?;
    crate::connection::validate_protocol_fields(
        info.protocol_min,
        info.protocol_max,
        info.development_only,
        &info.capabilities,
        &info.required_capabilities,
    )?;
    if confirmed_binding.is_some() {
        let profile = archive
            .company_connection()?
            .context("company connection is required for a confirmed upload")?;
        if info.server_instance_id != profile.server_instance_id
            || info.restore_epoch != profile.restore_epoch
        {
            let reason = if info.server_instance_id != profile.server_instance_id {
                "instance_changed"
            } else {
                "restore_changed"
            };
            archive.freeze_company_connection(&profile, reason)?;
            bail!("company instance or restore epoch changed before upload");
        }
    }
    // The legacy manual push command is development-only. Confirmed binding
    // uploads can use a negotiated V1 server.
    if confirmed_binding.is_none() && !info.development_only {
        bail!("push-dev requires a development server");
    }
    let (shareable_parsed, _) = agent_cospace_protocol::project_attachments(
        &revision.parsed,
        info.limits.max_attachment_bytes,
    )?;
    let (raw, raw_objects) = stream(&revision.raw);
    let (parsed, parsed_objects) = stream(&shareable_parsed);
    let manifest = ContentManifest {
        version: 1,
        archive_session_id: revision.receipt.session_id.clone(),
        source_revision_id: revision.receipt.revision_id.clone(),
        parser_version: revision.metadata.parser_version.clone(),
        raw,
        parsed,
    };
    let mut objects = HashMap::new();
    for (hash, bytes) in raw_objects.into_iter().chain(parsed_objects) {
        objects.entry(hash).or_insert(bytes);
    }
    let account: AccountDevice = http
        .get(endpoint(base, "/auth/me")?)
        .bearer_auth(token)
        .send()?
        .error_for_status()?
        .json()?;
    let server_url = base.trim_end_matches('/');
    let identity = PushIdentity {
        server_url,
        server_instance_id: &info.server_instance_id,
        restore_epoch: &info.restore_epoch,
        user_id: &account.user_id,
        device_id: &account.device_id,
        project_id,
        source_key,
        revision_id: &revision.receipt.revision_id,
    };
    let event_id = Uuid::new_v4().to_string();
    let approval_id = if confirmed_binding.is_some() {
        let profile = archive
            .company_connection()?
            .context("company login is required")?;
        if profile.server_instance_id != info.server_instance_id
            || profile.user_id != account.user_id
        {
            bail!("company connection changed before upload");
        }
        archive.company_reshare_approval(&profile, project_id, source_key)?
    } else {
        None
    };
    let job = if let Some((binding_id, generation)) = confirmed_binding {
        archive.begin_bound_push_job(
            &identity,
            &event_id,
            binding_id,
            generation,
            approval_id.as_deref(),
        )?
    } else {
        archive.begin_push_job(&identity, &event_id)?
    };
    if let Some((binding_id, generation)) = confirmed_binding {
        match (&job.binding_id, job.binding_generation) {
            (Some(stored), Some(stored_generation))
                if stored == binding_id && stored_generation == generation => {}
            (None, None) => {
                archive.save_push_binding(&job.job_key, binding_id, generation)?;
            }
            _ => bail!("queued upload binding no longer matches the confirmed scope"),
        }
    }
    if let Some(publication_id) = job.publication_id {
        let path = format!("/publications/{publication_id}");
        http.get(endpoint(base, &path)?)
            .bearer_auth(token)
            .send()?
            .error_for_status()
            .context(
                "previous publication is no longer readable; inspect its current sharing state",
            )?;
        return Ok(publication_id);
    }
    let (binding_id, generation) =
        if let (Some(id), Some(generation)) = (job.binding_id, job.binding_generation) {
            (id, generation)
        } else if let Some((binding_id, generation)) = confirmed_binding {
            (binding_id.to_owned(), generation)
        } else {
            let binding: Binding = http
                .post(endpoint(base, "/bindings")?)
                .bearer_auth(token)
                .json(&CreateBinding { project_id })
                .send()?
                .error_for_status()?
                .json()?;
            archive.save_push_binding(&job.job_key, &binding.id, binding.generation)?
        };
    let retry_upload = job.upload_id.is_some();
    let upload_id = if let Some(id) = job.upload_id {
        id
    } else {
        let upload: Upload = http
            .post(endpoint(base, "/uploads")?)
            .bearer_auth(token)
            .json(&CreateUpload {
                binding_id: &binding_id,
                generation,
                source_key,
            })
            .send()?
            .error_for_status()?
            .json()?;
        archive.save_push_upload(&job.job_key, &upload.id)?
    };
    let hashes = manifest.object_hashes();
    let commit = Commit {
        upload_id: &upload_id,
        event_id: job.event_id,
        source_revision_id: &revision.receipt.revision_id,
        source_seq: sequence,
        title: &revision.metadata.title,
        object_hashes: hashes.clone(),
        manifest: &manifest,
        reshare_confirmed: approval_id.is_some(),
    };
    if retry_upload {
        let response = http
            .post(endpoint(base, "/publications/commit")?)
            .bearer_auth(token)
            .json(&commit)
            .send()?;
        if response.status().is_success() {
            let receipt: CommitReceipt = response.json()?;
            return archive.save_push_receipt(&job.job_key, &receipt.publication_id);
        }
        if response.status() == reqwest::StatusCode::CONFLICT {
            let failure: serde_json::Value = response.json()?;
            if failure.get("code").and_then(|value| value.as_str()) != Some("upload_incomplete") {
                bail!(
                    "commit retry rejected: {}",
                    failure
                        .get("code")
                        .and_then(|value| value.as_str())
                        .unwrap_or("conflict")
                );
            }
        } else {
            response.error_for_status()?;
        }
    }
    for hash in &hashes {
        let bytes = objects
            .get(hash)
            .context("manifest object missing in local archive")?;
        let path = format!("/uploads/{upload_id}/objects/{hash}");
        http.put(endpoint(base, &path)?)
            .bearer_auth(token)
            .body(bytes.clone())
            .send()?
            .error_for_status()?;
    }
    let response = http
        .post(endpoint(base, "/publications/commit")?)
        .bearer_auth(token)
        .json(&commit)
        .send()?;
    if response.status() == reqwest::StatusCode::CONFLICT {
        let failure: serde_json::Value = response.json()?;
        bail!(
            "company commit rejected: {}",
            failure
                .get("code")
                .and_then(|value| value.as_str())
                .unwrap_or("conflict")
        );
    }
    let receipt: CommitReceipt = response.error_for_status()?.json()?;
    archive.save_push_receipt(&job.job_key, &receipt.publication_id)
}

pub fn fetch(base: &str, token: &str, publication_id: &str) -> Result<serde_json::Value> {
    fetch_with_cache(base, token, publication_id, None)
}

pub(crate) fn fetch_with_cache(
    base: &str,
    token: &str,
    publication_id: &str,
    cache_root: Option<&Path>,
) -> Result<serde_json::Value> {
    let http = client()?;
    let path = format!("/publications/{publication_id}");
    let publication: Publication = http
        .get(endpoint(base, &path)?)
        .bearer_auth(token)
        .send()?
        .error_for_status()?
        .json()?;
    if publication.manifest.version != 1 {
        bail!("unsupported content manifest version");
    }
    let parsed = get_stream(
        &http,
        base,
        token,
        publication_id,
        &publication.manifest.parsed,
        cache_root,
    )?;
    Ok(serde_json::from_slice(&parsed)?)
}
