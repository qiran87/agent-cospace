//! Company account boundary. Wake submits a password once over the owner-only
//! socket; the daemon keeps refresh credentials in the macOS Keychain and DATA
//! stores only a lookup reference and non-secret company identity.

use agent_cospace_archive::{
    ArchiveMetadata, ArchiveStore, ArchivedRevision, CompanyConnection, LocalShareBinding,
    RevisionReceipt,
};
use agent_cospace_protocol::{ContentManifest, ContentStream};
use anyhow::{bail, Context, Result};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const KEYCHAIN_SERVICE: &str = "agent-cospace-company-refresh";
const BASELINE_CAPABILITIES: [&str; 3] = [
    "project_sharing_v1",
    "immutable_revisions_v1",
    "publication_withdrawal_v1",
];

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginInput {
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub new_password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionStatus {
    pub server_url: String,
    pub server_instance_id: String,
    pub restore_epoch: String,
    pub username: String,
    pub user_id: String,
    pub device_id: String,
    pub state: String,
    #[serde(default)]
    pub company_role: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub role: String,
    pub archived: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Publication {
    pub id: String,
    pub project_id: String,
    pub publisher_user_id: String,
    pub source_key: String,
    pub latest_revision_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SyncEvent {
    pub project_id: String,
    pub publication_id: String,
    pub revision_id: Option<String>,
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SyncPull {
    pub resync_required: bool,
    pub reason: Option<String>,
    pub visible_scope_version: String,
    pub events: Vec<SyncEvent>,
    pub next_cursor: String,
    pub has_more: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ConfirmShareInput {
    pub project_id: String,
    pub local_directory: String,
    pub history_mode: String,
    pub excluded_source_keys: Vec<String>,
    pub preview_snapshot_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReshareInput {
    pub project_id: String,
    pub local_directory: String,
    pub source_key: String,
    pub preview_snapshot_id: String,
}

pub type ManualIncludeInput = ReshareInput;
pub type ExcludeInput = ReshareInput;

#[derive(Deserialize)]
struct BindingResponse {
    id: String,
    generation: i64,
    state: String,
}

#[derive(Deserialize)]
struct BindingStatusResponse {
    id: String,
    project_id: String,
    generation: i64,
    state: String,
    project_archived: bool,
}

#[derive(Debug, Deserialize)]
struct Info {
    server_instance_id: String,
    restore_epoch: String,
    protocol_min: u32,
    protocol_max: u32,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    required_capabilities: Vec<String>,
    recovery_isolated: bool,
    recovery_gap: Option<String>,
    development_only: bool,
}

#[derive(Debug, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_in_seconds: u64,
    must_change_password: bool,
    device_registered: bool,
}

#[derive(Debug, Deserialize)]
struct Device {
    device_id: String,
}

#[derive(Debug, Deserialize)]
struct Identity {
    user_id: String,
    device_id: String,
}

#[derive(Deserialize)]
struct ExportView {
    project_id: String,
    publisher_user_id: String,
    source_key: String,
    title: String,
    manifest: ContentManifest,
}

struct Access {
    token: String,
    valid_until: Instant,
    credential_ref: String,
}

pub struct CompanyRuntime {
    http: Client,
    access: Mutex<Option<Access>>,
    write_gate: Mutex<()>,
    last_heartbeat: Mutex<Option<(String, Instant)>>,
    pull_cursor: Mutex<Option<(String, String)>>,
}

fn endpoint(base: &str, path: &str) -> Result<String> {
    let url = reqwest::Url::parse(base)?;
    match url.scheme() {
        "https" => {}
        "http" if matches!(url.host_str(), Some("127.0.0.1" | "::1" | "localhost")) => {}
        _ => bail!("company server requires HTTPS except loopback development"),
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        bail!("server URL must be an origin without credentials or path");
    }
    Ok(format!("{}/api/v1{path}", base.trim_end_matches('/')))
}

fn validate_protocol(info: &Info) -> Result<()> {
    validate_protocol_fields(
        info.protocol_min,
        info.protocol_max,
        info.development_only,
        &info.capabilities,
        &info.required_capabilities,
    )
}

pub(crate) fn validate_protocol_fields(
    protocol_min: u32,
    protocol_max: u32,
    development_only: bool,
    capabilities: &[String],
    required_capabilities: &[String],
) -> Result<()> {
    let development_range = development_only && protocol_min == 0 && protocol_max == 0;
    if !development_range && (protocol_min > protocol_max || protocol_min > 1 || protocol_max < 1) {
        bail!(
            "company protocol is incompatible: client supports 1–1, server supports {}–{}",
            protocol_min,
            protocol_max
        );
    }
    for capability in BASELINE_CAPABILITIES {
        if !capabilities.iter().any(|item| item == capability) {
            bail!("company server lacks required V1 capability {capability}");
        }
    }
    for required in required_capabilities {
        if !BASELINE_CAPABILITIES.contains(&required.as_str()) {
            bail!("company server requires unsupported capability {required}");
        }
    }
    Ok(())
}

fn keychain_set(account: &str, value: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        security_framework::passwords::set_generic_password(
            KEYCHAIN_SERVICE,
            account,
            value.as_bytes(),
        )?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (account, value);
        bail!("company credentials require OS secure storage on this platform")
    }
}

fn keychain_get(account: &str) -> Result<String> {
    #[cfg(target_os = "macos")]
    {
        Ok(String::from_utf8(
            security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, account)?,
        )?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = account;
        bail!("company credentials require OS secure storage on this platform")
    }
}

fn keychain_delete(account: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, account)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = account;
        Ok(())
    }
}

fn clear_company_cache(profile: &CompanyConnection) {
    let _ = crate::company_cache::clear_profile(
        &profile.server_instance_id,
        &profile.user_id,
        &profile.restore_epoch,
    );
}

impl CompanyRuntime {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: Client::builder().timeout(Duration::from_secs(12)).build()?,
            access: Mutex::new(None),
            write_gate: Mutex::new(()),
            last_heartbeat: Mutex::new(None),
            pull_cursor: Mutex::new(None),
        })
    }

    fn heartbeat_if_due(&self, archive: &ArchiveStore, profile: &CompanyConnection) -> Result<()> {
        {
            let last = self
                .last_heartbeat
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.as_ref().is_some_and(|(credential_ref, sent_at)| {
                credential_ref == &profile.credential_ref
                    && sent_at.elapsed() < Duration::from_secs(60)
            }) {
                return Ok(());
            }
        }
        let (_, token) = self.authorized(archive)?;
        let sent_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        self.http
            .post(endpoint(&profile.server_url, "/devices/heartbeat")?)
            .bearer_auth(token)
            .json(&serde_json::json!({"sent_at_ms":sent_at_ms}))
            .send()?
            .error_for_status()?;
        *self
            .last_heartbeat
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((profile.credential_ref.clone(), Instant::now()));
        Ok(())
    }

    fn info(&self, base: &str) -> Result<Info> {
        let info: Info = self
            .http
            .get(endpoint(base, "/info")?)
            .send()?
            .error_for_status()?
            .json()?;
        if info.recovery_isolated {
            bail!(
                "recovery isolation: {}",
                info.recovery_gap
                    .as_deref()
                    .unwrap_or("server safety replay is pending")
            );
        }
        validate_protocol(&info)?;
        Ok(info)
    }

    fn login_once(
        &self,
        base: &str,
        username: &str,
        password: &str,
        device_id: Option<&str>,
    ) -> Result<Tokens> {
        Ok(self
            .http
            .post(endpoint(base, "/auth/login")?)
            .json(
                &serde_json::json!({"username":username,"password":password,"device_id":device_id}),
            )
            .send()?
            .error_for_status()?
            .json()?)
    }

    pub fn login(&self, archive: &ArchiveStore, input: LoginInput) -> Result<ConnectionStatus> {
        let previous = archive.company_connection()?;
        // Stop the prior account's queue before any credential is replaced.
        if previous.is_some() {
            self.logout(archive)?;
        }
        let base = input.server_url.trim_end_matches('/').to_owned();
        let info = self.info(&base)?;
        let username = input.username.trim();
        if username.is_empty() || input.password.is_empty() {
            bail!("company username and password are required");
        }
        let known_device = archive.known_company_device(&info.server_instance_id, username)?;
        let prior_device = known_device.as_deref().or_else(|| {
            previous
                .as_ref()
                .filter(|profile| {
                    profile.server_instance_id == info.server_instance_id
                        && profile.username == username
                })
                .map(|profile| profile.device_id.as_str())
        });
        let mut password = input.password;
        let mut tokens = self
            .login_once(&base, username, &password, prior_device)
            .or_else(|_| self.login_once(&base, username, &password, None))?;
        if tokens.must_change_password {
            let new_password = input
                .new_password
                .context("first login requires a new password")?;
            self.http
                .post(endpoint(&base, "/auth/change-password")?)
                .bearer_auth(&tokens.access_token)
                .json(&serde_json::json!({"current_password":password,"new_password":new_password}))
                .send()?
                .error_for_status()?;
            password = new_password;
            tokens = self
                .login_once(&base, username, &password, prior_device)
                .or_else(|_| self.login_once(&base, username, &password, None))?;
        }
        if !tokens.device_registered {
            let device: Device = self
                .http
                .post(endpoint(&base, "/devices")?)
                .bearer_auth(&tokens.access_token)
                .json(&serde_json::json!({"label":"Agent CoSpace desktop"}))
                .send()?
                .error_for_status()?
                .json()?;
            tokens = self.login_once(&base, username, &password, Some(&device.device_id))?;
        }
        let identity: Identity = self
            .http
            .get(endpoint(&base, "/auth/me")?)
            .bearer_auth(&tokens.access_token)
            .send()?
            .error_for_status()?
            .json()?;
        let credential_ref = format!(
            "{}:{}:{}",
            info.server_instance_id, identity.user_id, identity.device_id
        );
        keychain_set(&credential_ref, &tokens.refresh_token)
            .context("could not save company credential in the OS Keychain")?;
        let profile = CompanyConnection {
            server_url: base,
            server_instance_id: info.server_instance_id,
            restore_epoch: info.restore_epoch,
            username: username.to_owned(),
            user_id: identity.user_id,
            device_id: identity.device_id,
            credential_ref: credential_ref.clone(),
            reconnect_required: false,
            reconnect_reason: String::new(),
        };
        if let Err(error) = archive.save_company_connection(&profile) {
            let _ = keychain_delete(&credential_ref);
            return Err(error);
        }
        *self
            .access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Access {
            token: tokens.access_token,
            valid_until: Instant::now()
                + Duration::from_secs(tokens.expires_in_seconds.saturating_sub(30)),
            credential_ref,
        });
        Ok(Self::public_status(&profile, "online"))
    }

    fn public_status(profile: &CompanyConnection, state: &str) -> ConnectionStatus {
        ConnectionStatus {
            server_url: profile.server_url.clone(),
            server_instance_id: profile.server_instance_id.clone(),
            restore_epoch: profile.restore_epoch.clone(),
            username: profile.username.clone(),
            user_id: profile.user_id.clone(),
            device_id: profile.device_id.clone(),
            state: state.into(),
            company_role: None,
        }
    }

    pub fn status(&self, archive: &ArchiveStore) -> Result<Option<ConnectionStatus>> {
        let Some(profile) = archive.company_connection()? else {
            return Ok(None);
        };
        let state = if profile.reconnect_required {
            match profile.reconnect_reason.as_str() {
                "instance_changed" => "instance_changed",
                "restore_changed" => "restore_changed",
                _ => "confirmation_required",
            }
        } else {
            "saved"
        };
        Ok(Some(Self::public_status(&profile, state)))
    }

    pub fn authorized(&self, archive: &ArchiveStore) -> Result<(CompanyConnection, String)> {
        let profile = archive
            .company_connection()?
            .context("company login is required")?;
        if profile.reconnect_required {
            bail!("company connection requires confirmation");
        }
        let info = match self.info(&profile.server_url) {
            Ok(info) => info,
            Err(error) => {
                clear_company_cache(&profile);
                return Err(error);
            }
        };
        if info.server_instance_id != profile.server_instance_id
            || info.restore_epoch != profile.restore_epoch
        {
            let reason = if info.server_instance_id != profile.server_instance_id {
                "instance_changed"
            } else {
                "restore_changed"
            };
            archive.freeze_company_connection(&profile, reason)?;
            clear_company_cache(&profile);
            *self
                .access
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            *self
                .pull_cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            *self
                .last_heartbeat
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            if info.server_instance_id != profile.server_instance_id {
                bail!("company instance changed; old sharing is frozen until account and scope are confirmed again");
            }
            bail!("company restore epoch changed; old sharing is frozen until recovery sync is confirmed");
        }
        let mut guard = self
            .access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(access) = guard.as_ref().filter(|access| {
            access.credential_ref == profile.credential_ref && Instant::now() < access.valid_until
        }) {
            return Ok((profile, access.token.clone()));
        }
        let refresh = keychain_get(&profile.credential_ref).context("company login is required")?;
        let tokens: Tokens = self
            .http
            .post(endpoint(&profile.server_url, "/auth/refresh")?)
            .json(&serde_json::json!({"refresh_token":refresh}))
            .send()?
            .error_for_status()?
            .json()?;
        if tokens.must_change_password || !tokens.device_registered {
            bail!("company login is required");
        }
        keychain_set(&profile.credential_ref, &tokens.refresh_token)
            .context("could not rotate company credential in the OS Keychain")?;
        let token = tokens.access_token;
        *guard = Some(Access {
            token: token.clone(),
            valid_until: Instant::now()
                + Duration::from_secs(tokens.expires_in_seconds.saturating_sub(30)),
            credential_ref: profile.credential_ref.clone(),
        });
        Ok((profile, token))
    }

    pub fn projects(&self, archive: &ArchiveStore) -> Result<Vec<Project>> {
        let (profile, token) = self.authorized(archive)?;
        let mut projects = Vec::new();
        loop {
            let offset_string = projects.len().to_string();
            let page: Vec<Project> = self
                .http
                .get(endpoint(&profile.server_url, "/projects")?)
                .query(&[("limit", "500"), ("offset", offset_string.as_str())])
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json()?;
            let complete = page.len() < 500;
            projects.extend(page);
            if complete {
                break;
            }
            if projects.len() > 1_000_000 {
                bail!("company project list exceeds the supported pagination range");
            }
        }
        Ok(projects)
    }

    pub fn pull_changes(&self, archive: &ArchiveStore) -> Result<SyncPull> {
        let (profile, token) = self.authorized(archive)?;
        let cursor = self
            .pull_cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|(credential_ref, cursor)| {
                (credential_ref == &profile.credential_ref).then(|| cursor.clone())
            });
        let mut url = reqwest::Url::parse(&endpoint(&profile.server_url, "/sync/pull")?)?;
        if let Some(cursor) = cursor {
            url.query_pairs_mut().append_pair("cursor", &cursor);
        }
        let mut latest: SyncPull = self
            .http
            .get(url)
            .bearer_auth(token.clone())
            .send()?
            .error_for_status()?
            .json()?;
        for _ in 0..100 {
            if !latest.has_more {
                break;
            }
            let mut next = reqwest::Url::parse(&endpoint(&profile.server_url, "/sync/pull")?)?;
            next.query_pairs_mut()
                .append_pair("cursor", &latest.next_cursor);
            let page: SyncPull = self
                .http
                .get(next)
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json()?;
            if page.resync_required {
                latest = page;
                break;
            }
            latest.events.extend(page.events);
            latest.next_cursor = page.next_cursor;
            latest.has_more = page.has_more;
        }
        if latest.has_more {
            bail!("company change backlog exceeds one pull cycle; retry before advancing cursor");
        }
        // A normal incremental event may revoke a publication or change its
        // current revision. Drop derived bytes before any subsequent view.
        if latest.resync_required || !latest.events.is_empty() {
            clear_company_cache(&profile);
        }
        *self
            .pull_cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((profile.credential_ref, latest.next_cursor.clone()));
        Ok(latest)
    }

    pub fn publications(
        &self,
        archive: &ArchiveStore,
        project_id: &str,
    ) -> Result<Vec<Publication>> {
        uuid::Uuid::parse_str(project_id).context("invalid company project ID")?;
        let (profile, token) = self.authorized(archive)?;
        let path = format!("/projects/{project_id}/publications");
        let mut publications = Vec::new();
        loop {
            let offset = publications.len();
            let offset_string = offset.to_string();
            let page: Vec<Publication> = self
                .http
                .get(endpoint(&profile.server_url, &path)?)
                .query(&[("limit", "500"), ("offset", offset_string.as_str())])
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json()?;
            let complete = page.len() < 500;
            publications.extend(page);
            if complete {
                break;
            }
            if publications.len() > 1_000_000 {
                bail!("company publication list exceeds the supported pagination range");
            }
        }
        Ok(publications)
    }

    pub fn detail(
        &self,
        archive: &ArchiveStore,
        publication_id: &str,
    ) -> Result<serde_json::Value> {
        uuid::Uuid::parse_str(publication_id).context("invalid company publication ID")?;
        let (profile, token) = self.authorized(archive)?;
        let cache = crate::company_cache::profile_root(
            &profile.server_instance_id,
            &profile.user_id,
            &profile.restore_epoch,
        )
        .ok();
        let result = crate::company::fetch_with_cache(
            &profile.server_url,
            &token,
            publication_id,
            cache.as_deref(),
        );
        if result.is_err() {
            clear_company_cache(&profile);
        }
        result
    }

    pub fn export_dataset(
        &self,
        archive: &ArchiveStore,
        project_id: &str,
        publication_id: &str,
        destination: &Path,
    ) -> Result<()> {
        uuid::Uuid::parse_str(project_id).context("invalid company project ID")?;
        uuid::Uuid::parse_str(publication_id).context("invalid company publication ID")?;
        let view_path = format!("/publications/{publication_id}");
        let current = || -> Result<(CompanyConnection, String, ExportView)> {
            let (profile, token) = self.authorized(archive)?;
            let view: ExportView = self
                .http
                .get(endpoint(&profile.server_url, &view_path)?)
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json()?;
            if view.project_id != project_id {
                bail!("publication is outside the selected company project");
            }
            Ok((profile, token, view))
        };
        let (_, _, first) = current()?;
        if first.manifest.version != 1 {
            bail!("unsupported company content manifest");
        }
        let expected_revision = first.manifest.source_revision_id.clone();
        let checked = || -> Result<(CompanyConnection, String)> {
            let (profile, token, view) = current()?;
            if view.manifest.source_revision_id != expected_revision
                || view.source_key != first.source_key
            {
                bail!("company publication changed during export; retry the selected revision");
            }
            Ok((profile, token))
        };
        let download = |stream: &ContentStream| -> Result<Vec<u8>> {
            if stream.chunks.is_empty()
                || stream.chunks.len() > 1024
                || stream.size_bytes < 0
                || stream.size_bytes > 512 * 1024 * 1024
            {
                bail!("invalid company content size");
            }
            let mut out = Vec::new();
            for hash in &stream.chunks {
                let (profile, token) = checked()?;
                let path = format!("/publications/{publication_id}/objects/{hash}");
                let bytes = self
                    .http
                    .get(endpoint(&profile.server_url, &path)?)
                    .bearer_auth(token)
                    .send()?
                    .error_for_status()?
                    .bytes()?;
                if format!("{:x}", Sha256::digest(&bytes)) != *hash {
                    bail!("company object checksum mismatch");
                }
                out.extend_from_slice(&bytes);
                if out.len() > 512 * 1024 * 1024 {
                    bail!("company export size limit exceeded");
                }
            }
            if out.len() as i64 != stream.size_bytes
                || format!("{:x}", Sha256::digest(&out)) != stream.sha256
            {
                bail!("company content does not match manifest");
            }
            Ok(out)
        };
        let raw = download(&first.manifest.raw)?;
        let parsed = download(&first.manifest.parsed)?;
        let parsed_value: serde_json::Value = serde_json::from_slice(&parsed)?;
        let native_id = parsed_value
            .pointer("/session_meta/id")
            .and_then(|value| value.as_str())
            .context("company session identity missing")?;
        let revision = ArchivedRevision {
            receipt: RevisionReceipt {
                source_key: first.source_key.clone(),
                session_id: first.manifest.archive_session_id.clone(),
                revision_id: expected_revision.clone(),
                source_seq: 1,
                created: false,
            },
            metadata: ArchiveMetadata {
                source_key: first.source_key.clone(),
                agent: first
                    .source_key
                    .split(':')
                    .next()
                    .unwrap_or("unknown")
                    .to_owned(),
                native_session_id: native_id.to_owned(),
                title: first.title.clone(),
                initial_working_directory: parsed_value
                    .pointer("/session_meta/project_path")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned),
                source_locator: String::new(),
                parser_version: first.manifest.parser_version.clone(),
                trusted_created_at_ms: None,
            },
            captured_at_ms: 0,
            raw,
            parsed,
        };
        crate::export::export_dataset_revisions(
            &[revision],
            &first.source_key,
            destination,
            Some(archive.data_root()),
            true,
            &|| {
                checked()?;
                Ok(())
            },
        )
    }

    pub fn search(
        &self,
        archive: &ArchiveStore,
        project_id: &str,
        query: &str,
    ) -> Result<serde_json::Value> {
        uuid::Uuid::parse_str(project_id).context("invalid company project ID")?;
        if query.trim().is_empty() || query.len() > 200 {
            bail!("search query must have 1–200 characters");
        }
        let (profile, token) = self.authorized(archive)?;
        Ok(self
            .http
            .get(endpoint(&profile.server_url, "/search")?)
            .query(&[("project_id", project_id), ("q", query)])
            .bearer_auth(token)
            .send()?
            .error_for_status()?
            .json()?)
    }

    pub fn validate(&self, archive: &ArchiveStore) -> Result<ConnectionStatus> {
        let (profile, token) = self.authorized(archive)?;
        let me: serde_json::Value = self
            .http
            .get(endpoint(&profile.server_url, "/auth/me")?)
            .bearer_auth(token)
            .send()?
            .error_for_status()?
            .json()?;
        let mut status = Self::public_status(&profile, "online");
        status.company_role = me
            .get("company_role")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Ok(status)
    }

    pub fn presence(&self, archive: &ArchiveStore) -> Result<Option<serde_json::Value>> {
        let (profile, token) = self.authorized(archive)?;
        let response = self
            .http
            .get(endpoint(&profile.server_url, "/admin/presence")?)
            .bearer_auth(token)
            .send()?;
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            return Ok(None);
        }
        Ok(Some(response.error_for_status()?.json()?))
    }

    pub fn confirm_share(
        &self,
        archive: &ArchiveStore,
        input: ConfirmShareInput,
    ) -> Result<LocalShareBinding> {
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !["all", "new"].contains(&input.history_mode.as_str()) {
            bail!("choose a valid sharing history mode");
        }
        uuid::Uuid::parse_str(&input.project_id).context("invalid company project ID")?;
        let (profile, token) = self.authorized(archive)?;
        let directory = Path::new(&input.local_directory)
            .canonicalize()
            .context("sharing directory is not accessible")?;
        if archive.company_bindings()?.iter().any(|binding| {
            binding.server_instance_id == profile.server_instance_id
                && binding.restore_epoch == profile.restore_epoch
                && binding.user_id == profile.user_id
                && binding.device_id == profile.device_id
                && binding.state != "cancelled"
                && Path::new(&binding.local_directory) == directory
        }) {
            bail!("this account already has a binding for this local directory; reconnect or cancel it before creating another");
        }
        let projects = self.projects(archive)?;
        let project = projects
            .iter()
            .find(|project| project.id == input.project_id)
            .context("company project is not visible")?;
        if project.archived || !matches!(project.role.as_str(), "manager" | "member") {
            bail!("publishing rights are required for an active company project");
        }
        let scan = crate::collector::scan_once(archive)?;
        if scan.failed_sources > 0 || scan.failed_sessions > 0 {
            bail!("source baseline scan has errors; repair sources and preview again");
        }
        let preview = crate::sharing::preview_directory(archive, &directory)?;
        if preview.snapshot_id != input.preview_snapshot_id {
            bail!("sharing preview changed after the source scan; review the updated session list");
        }
        for excluded in &input.excluded_source_keys {
            if !preview
                .candidates
                .iter()
                .any(|item| item.source_key == *excluded)
            {
                bail!("an excluded session is outside this sharing preview");
            }
        }
        if input.history_mode == "all" {
            let owned: std::collections::HashMap<_, _> = archive
                .company_bindings()?
                .into_iter()
                .filter(|binding| {
                    binding.server_instance_id == profile.server_instance_id
                        && binding.user_id == profile.user_id
                })
                .map(|binding| {
                    (
                        binding.binding_id,
                        (binding.state, binding.project_id, binding.restore_epoch),
                    )
                })
                .collect();
            if let Some(conflict) = archive.company_upload_status()?.into_iter().find(|item| {
                owned
                    .get(&item.binding_id)
                    .is_some_and(|(state, project_id, epoch)| {
                        (epoch == &profile.restore_epoch && state != "cancelled")
                            || (project_id != &input.project_id
                                && item.last_confirmed_revision_id.is_some())
                    })
                    && preview
                        .candidates
                        .iter()
                        .any(|candidate| candidate.source_key == item.source_key)
                    && !input.excluded_source_keys.contains(&item.source_key)
            }) {
                bail!("session {} has another binding or a prior publication in another project; exclude it from automatic sharing and review the existing company copy before manually including it", conflict.source_key);
            }
        }
        let response: BindingResponse = self
            .http
            .post(endpoint(&profile.server_url, "/bindings")?)
            .bearer_auth(&token)
            .json(&serde_json::json!({"project_id":input.project_id}))
            .send()?
            .error_for_status()?
            .json()?;
        if response.state != "active" || response.generation < 1 {
            bail!("company server did not activate the binding");
        }
        let binding = LocalShareBinding {
            binding_id: response.id,
            server_instance_id: profile.server_instance_id,
            restore_epoch: profile.restore_epoch,
            user_id: profile.user_id,
            device_id: profile.device_id,
            project_id: input.project_id,
            local_directory: preview.directory,
            history_mode: input.history_mode,
            state: "active".into(),
            generation: response.generation,
            confirmed_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as i64,
        };
        if let Err(error) = archive.save_company_binding(&binding, &input.excluded_source_keys) {
            let path = format!("/bindings/{}/transition", binding.binding_id);
            let _ = self.http.post(endpoint(&profile.server_url, &path)?)
                .bearer_auth(&token)
                .json(&serde_json::json!({"operation_id":uuid::Uuid::new_v4().to_string(),"expected_generation":binding.generation,"target_state":"paused"}))
                .send();
            return Err(error);
        }
        Ok(binding)
    }

    pub fn reconfirm_share(
        &self,
        archive: &ArchiveStore,
        old_binding_id: &str,
        input: ConfirmShareInput,
    ) -> Result<LocalShareBinding> {
        uuid::Uuid::parse_str(old_binding_id).context("invalid company binding ID")?;
        let (profile, _) = self.authorized(archive)?;
        let directory = Path::new(&input.local_directory)
            .canonicalize()
            .context("sharing directory is not accessible")?;
        let old = archive
            .company_bindings()?
            .into_iter()
            .find(|binding| binding.binding_id == old_binding_id)
            .context("company binding not found")?;
        if old.state != "suspended"
            || old.server_instance_id != profile.server_instance_id
            || old.restore_epoch != profile.restore_epoch
            || old.user_id != profile.user_id
            || old.device_id != profile.device_id
            || old.project_id != input.project_id
            || Path::new(&old.local_directory) != directory
        {
            bail!("only this account's suspended directory binding can be reconfirmed");
        }
        // Do all scope checks before closing the old binding. The ordinary
        // confirmation repeats them after the server acknowledges the close.
        if !["all", "new"].contains(&input.history_mode.as_str()) {
            bail!("choose a valid sharing history mode");
        }
        let projects = self.projects(archive)?;
        if !projects.iter().any(|project| {
            project.id == input.project_id
                && !project.archived
                && matches!(project.role.as_str(), "manager" | "member")
        }) {
            bail!("publishing rights are required for an active company project");
        }
        let scan = crate::collector::scan_once(archive)?;
        if scan.failed_sources > 0 || scan.failed_sessions > 0 {
            bail!("source baseline scan has errors; repair sources and preview again");
        }
        let preview = crate::sharing::preview_directory(archive, &directory)?;
        if preview.snapshot_id != input.preview_snapshot_id
            || input.excluded_source_keys.iter().any(|key| {
                !preview
                    .candidates
                    .iter()
                    .any(|candidate| candidate.source_key == *key)
            })
        {
            bail!("sharing preview changed; review the updated session list");
        }
        // A logout can race an in-flight resume. Reconcile its durable
        // operation (including the compensating pause) before cancelling.
        for _ in 0..3 {
            if !archive
                .pending_binding_operations()?
                .iter()
                .any(|operation| operation.binding_id == old_binding_id)
            {
                break;
            }
            self.sync_once(archive)?;
        }
        if archive
            .pending_binding_operations()?
            .iter()
            .any(|operation| operation.binding_id == old_binding_id)
        {
            bail!("old binding transition is still pending server confirmation");
        }
        {
            let _gate = self
                .write_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current = archive
                .company_bindings()?
                .into_iter()
                .find(|binding| binding.binding_id == old_binding_id)
                .context("old company binding disappeared")?;
            if current.state != "suspended" {
                bail!("old company binding changed; review sharing again");
            }
            archive.request_binding_transition(
                old_binding_id,
                &uuid::Uuid::new_v4().to_string(),
                "cancelled",
            )?;
        }
        self.sync_once(archive)?;
        if archive
            .pending_binding_operations()?
            .iter()
            .any(|operation| operation.binding_id == old_binding_id)
        {
            bail!("old binding cancellation is awaiting server confirmation");
        }
        self.confirm_share(archive, input)
    }

    pub fn withdraw_publication(
        &self,
        archive: &ArchiveStore,
        publication_id: &str,
    ) -> Result<String> {
        uuid::Uuid::parse_str(publication_id).context("invalid company publication ID")?;
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (profile, token) = self.authorized(archive)?;
        let path = format!("/publications/{publication_id}");
        let view: ExportView = self
            .http
            .get(endpoint(&profile.server_url, &path)?)
            .bearer_auth(&token)
            .send()?
            .error_for_status()?
            .json()?;
        if view.publisher_user_id != profile.user_id {
            bail!("only this account's own publication can be withdrawn here");
        }
        // The local write gate prevents a concurrent background upload while
        // the server decides this withdrawal. Only a confirmed withdrawal may
        // be shown locally as suppressed. On a lost response, a later upload
        // receives the server's withdrawn-source rejection and suppresses it.
        self.http
            .post(endpoint(&profile.server_url, &format!("{path}/withdraw"))?)
            .bearer_auth(&token)
            .json(&serde_json::json!({"operation_id":uuid::Uuid::new_v4().to_string()}))
            .send()?
            .error_for_status()?;
        archive.suppress_company_source(
            &profile,
            &view.project_id,
            &view.source_key,
            Some(publication_id),
        )?;
        Ok(view.project_id)
    }

    pub fn confirm_reshare(&self, archive: &ArchiveStore, input: ReshareInput) -> Result<()> {
        uuid::Uuid::parse_str(&input.project_id).context("invalid company project ID")?;
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (profile, _) = self.authorized(archive)?;
        let scan = crate::collector::scan_once(archive)?;
        if scan.failed_sources > 0 || scan.failed_sessions > 0 {
            bail!("source scan has errors; repair and preview again");
        }
        let directory = Path::new(&input.local_directory).canonicalize()?;
        let preview = crate::sharing::preview_directory(archive, &directory)?;
        if preview.snapshot_id != input.preview_snapshot_id
            || !preview
                .candidates
                .iter()
                .any(|candidate| candidate.source_key == input.source_key)
        {
            bail!("sharing scope changed; review the full session again");
        }
        if !archive
            .suppressed_company_sources(&profile)?
            .iter()
            .any(|item| item.project_id == input.project_id && item.source_key == input.source_key)
        {
            bail!("this session is not awaiting explicit re-sharing");
        }
        let projects = self.projects(archive)?;
        if !projects.iter().any(|project| {
            project.id == input.project_id
                && !project.archived
                && matches!(project.role.as_str(), "manager" | "member")
        }) {
            bail!("publishing rights are required for an active project");
        }
        let binding = archive
            .company_bindings()?
            .into_iter()
            .find(|binding| {
                binding.server_instance_id == profile.server_instance_id
                    && binding.restore_epoch == profile.restore_epoch
                    && binding.user_id == profile.user_id
                    && binding.device_id == profile.device_id
                    && binding.project_id == input.project_id
                    && binding.state == "active"
                    && Path::new(&binding.local_directory) == directory
            })
            .context("an active confirmed directory binding is required before re-sharing")?;
        archive.approve_company_reshare(
            &profile,
            &input.project_id,
            &input.source_key,
            &binding.binding_id,
            &uuid::Uuid::new_v4().to_string(),
        )?;
        Ok(())
    }

    pub fn confirm_manual_include(
        &self,
        archive: &ArchiveStore,
        input: ManualIncludeInput,
    ) -> Result<()> {
        uuid::Uuid::parse_str(&input.project_id).context("invalid company project ID")?;
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (profile, _) = self.authorized(archive)?;
        let scan = crate::collector::scan_once(archive)?;
        if scan.failed_sources > 0 || scan.failed_sessions > 0 {
            bail!("source scan has errors; repair and preview again");
        }
        let directory = Path::new(&input.local_directory).canonicalize()?;
        let preview = crate::sharing::preview_directory(archive, &directory)?;
        if preview.snapshot_id != input.preview_snapshot_id
            || !preview
                .candidates
                .iter()
                .any(|candidate| candidate.source_key == input.source_key)
        {
            bail!("sharing scope changed; review the full session again");
        }
        let projects = self.projects(archive)?;
        if !projects.iter().any(|project| {
            project.id == input.project_id
                && !project.archived
                && matches!(project.role.as_str(), "manager" | "member")
        }) {
            bail!("publishing rights are required for an active project");
        }
        let binding = archive
            .company_bindings()?
            .into_iter()
            .find(|binding| {
                binding.server_instance_id == profile.server_instance_id
                    && binding.restore_epoch == profile.restore_epoch
                    && binding.user_id == profile.user_id
                    && binding.device_id == profile.device_id
                    && binding.project_id == input.project_id
                    && binding.state == "active"
                    && Path::new(&binding.local_directory) == directory
            })
            .context("an active confirmed directory binding is required")?;
        archive.include_company_source(&profile, &binding.binding_id, &input.source_key)
    }

    pub fn confirm_exclude(&self, archive: &ArchiveStore, input: ExcludeInput) -> Result<()> {
        uuid::Uuid::parse_str(&input.project_id).context("invalid company project ID")?;
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (profile, _) = self.authorized(archive)?;
        let scan = crate::collector::scan_once(archive)?;
        if scan.failed_sources > 0 || scan.failed_sessions > 0 {
            bail!("source scan has errors; repair and preview again");
        }
        let directory = Path::new(&input.local_directory).canonicalize()?;
        let preview = crate::sharing::preview_directory(archive, &directory)?;
        if preview.snapshot_id != input.preview_snapshot_id
            || !preview
                .candidates
                .iter()
                .any(|candidate| candidate.source_key == input.source_key)
        {
            bail!("sharing scope changed; review the full session again");
        }
        let binding = archive
            .company_bindings()?
            .into_iter()
            .find(|binding| {
                binding.server_instance_id == profile.server_instance_id
                    && binding.restore_epoch == profile.restore_epoch
                    && binding.user_id == profile.user_id
                    && binding.device_id == profile.device_id
                    && binding.project_id == input.project_id
                    && binding.state == "active"
                    && Path::new(&binding.local_directory) == directory
            })
            .context("an active confirmed directory binding is required")?;
        archive.begin_company_exclusion(
            &profile,
            &binding.binding_id,
            &input.source_key,
            &uuid::Uuid::new_v4().to_string(),
        )
    }

    pub fn sync_once(&self, archive: &ArchiveStore) -> Result<usize> {
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(profile) = archive.company_connection()? else {
            return Ok(0);
        };
        if profile.reconnect_required {
            return Ok(0);
        }
        self.heartbeat_if_due(archive, &profile)?;
        // Server-side archive, role reduction or device action can invalidate
        // a binding without a local command. Check it before using the queue.
        let (_, token) = self.authorized(archive)?;
        for binding in archive.company_bindings()?.into_iter().filter(|binding| {
            binding.server_instance_id == profile.server_instance_id
                && binding.restore_epoch == profile.restore_epoch
                && binding.user_id == profile.user_id
                && binding.device_id == profile.device_id
                && binding.state == "active"
        }) {
            let path = format!("/bindings/{}", binding.binding_id);
            let remote: BindingStatusResponse = self
                .http
                .get(endpoint(&profile.server_url, &path)?)
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json()?;
            if remote.id != binding.binding_id || remote.project_id != binding.project_id {
                bail!("company binding identity changed on the server");
            }
            archive.reconcile_company_binding_status(
                &profile,
                &binding.binding_id,
                binding.generation,
                remote.generation,
                &remote.state,
                remote.project_archived,
            )?;
        }
        for operation in archive.pending_binding_operations()? {
            let owned = archive.company_bindings()?.into_iter().find(|binding| {
                binding.binding_id == operation.binding_id
                    && binding.server_instance_id == profile.server_instance_id
                    && binding.restore_epoch == profile.restore_epoch
                    && binding.user_id == profile.user_id
                    && binding.device_id == profile.device_id
            });
            let Some(binding) = owned else {
                continue;
            };
            let (_, token) = self.authorized(archive)?;
            let path = format!("/bindings/{}/transition", operation.binding_id);
            let response: BindingResponse = self
                .http
                .post(endpoint(&profile.server_url, &path)?)
                .bearer_auth(&token)
                .json(&serde_json::json!({
                    "operation_id":operation.operation_id,
                    "expected_generation":operation.expected_generation,
                    "target_state":operation.target_state,
                }))
                .send()?
                .error_for_status()?
                .json()?;
            if response.id != operation.binding_id || response.state != operation.target_state {
                bail!("company binding transition response mismatch");
            }
            if binding.state == "suspended" && operation.target_state == "active" {
                archive.abort_resume_after_logout(
                    &operation,
                    response.generation,
                    &uuid::Uuid::new_v4().to_string(),
                )?;
            } else {
                archive.confirm_binding_transition(&operation, response.generation)?;
            }
        }
        for binding_id in archive.pending_company_exclusion_bindings()? {
            archive
                .resume_after_company_exclusion(&binding_id, &uuid::Uuid::new_v4().to_string())?;
        }
        let pending = archive.pending_company_uploads(&profile, 8)?;
        if pending.is_empty() {
            return Ok(0);
        }
        let (_, token) = self.authorized(archive)?;
        let mut confirmed = 0;
        for item in pending {
            let result = crate::company::push_bound(
                archive,
                &item.source_key,
                &profile.server_url,
                &token,
                &item.binding.project_id,
                &item.binding.binding_id,
                item.binding.generation,
            );
            match result {
                Ok(_) => {
                    archive.mark_company_upload_confirmed(
                        &item.binding.binding_id,
                        &item.source_key,
                        &item.revision_id,
                    )?;
                    confirmed += 1;
                }
                Err(error) => {
                    let withdrawn = error.to_string().contains("withdrawn_source")
                        || error.to_string().contains("publication_withdrawn")
                        || error
                            .to_string()
                            .contains("previous publication is no longer readable");
                    if withdrawn {
                        archive.suppress_company_source(
                            &profile,
                            &item.binding.project_id,
                            &item.source_key,
                            None,
                        )?;
                    }
                    let blocked = error
                        .chain()
                        .filter_map(|cause| cause.downcast_ref::<reqwest::Error>())
                        .filter_map(reqwest::Error::status)
                        .any(|status| {
                            matches!(
                                status.as_u16(),
                                400 | 401 | 403 | 404 | 409 | 410 | 413 | 422
                            )
                        });
                    archive.mark_company_upload_error(
                        &item.binding.binding_id,
                        &item.source_key,
                        &item.revision_id,
                        &format!("{error:#}"),
                        blocked,
                    )?;
                }
            }
        }
        Ok(confirmed)
    }

    pub fn delete_local_session(&self, archive: &ArchiveStore, source_key: &str) -> Result<()> {
        // Serialize deletion with the upload worker. A commit that already won
        // the gate is an existing company copy; deletion prevents later ones.
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        archive.delete_local_session(source_key)
    }

    pub fn request_binding_state(
        &self,
        archive: &ArchiveStore,
        binding_id: &str,
        target: &str,
    ) -> Result<()> {
        uuid::Uuid::parse_str(binding_id).context("invalid company binding ID")?;
        let profile = archive
            .company_connection()?
            .context("company login is required")?;
        {
            let _gate = self
                .write_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let binding = archive
                .company_bindings()?
                .into_iter()
                .find(|binding| binding.binding_id == binding_id)
                .context("company binding not found")?;
            if binding.server_instance_id != profile.server_instance_id
                || binding.user_id != profile.user_id
                || binding.device_id != profile.device_id
            {
                bail!("company binding belongs to another connection");
            }
            archive.request_binding_transition(
                binding_id,
                &uuid::Uuid::new_v4().to_string(),
                target,
            )?;
        }
        let _ = self.sync_once(archive);
        Ok(())
    }

    pub fn logout(&self, archive: &ArchiveStore) -> Result<()> {
        let _gate = self
            .write_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(profile) = archive.company_connection()? else {
            return Ok(());
        };
        *self
            .last_heartbeat
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        *self
            .pull_cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        if let Ok((_, token)) = self.authorized(archive) {
            let _ = self
                .http
                .post(endpoint(&profile.server_url, "/auth/logout")?)
                .bearer_auth(token)
                .send();
        }
        archive.suspend_company_bindings(
            &profile.server_instance_id,
            &profile.user_id,
            &profile.device_id,
        )?;
        archive.clear_company_connection()?;
        clear_company_cache(&profile);
        *self
            .access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let _ = keychain_delete(&profile.credential_ref);
        Ok(())
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::{validate_protocol, Info};
    use serde_json::json;

    fn info(value: serde_json::Value) -> Info {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn v1_ignores_optional_fields_but_requires_known_authorization_capabilities() {
        let baseline = json!({
            "server_instance_id":"instance","restore_epoch":"epoch",
            "protocol_min":1,"protocol_max":1,"development_only":false,
            "recovery_isolated":false,"recovery_gap":null,
            "capabilities":["project_sharing_v1","immutable_revisions_v1",
                "publication_withdrawal_v1","future_optional_feature"],
            "required_capabilities":["project_sharing_v1"],
            "future_optional_field":{"name":"ignored"}
        });
        validate_protocol(&info(baseline.clone())).unwrap();
        let mut mandatory = baseline.clone();
        mandatory["required_capabilities"] = json!(["future_permission_rule"]);
        assert!(validate_protocol(&info(mandatory))
            .unwrap_err()
            .to_string()
            .contains("unsupported capability"));
        let mut missing = baseline;
        missing["capabilities"] = json!(["project_sharing_v1"]);
        assert!(validate_protocol(&info(missing))
            .unwrap_err()
            .to_string()
            .contains("lacks required V1 capability"));
    }

    #[test]
    fn protocol_without_an_intersection_reports_both_ranges() {
        let future = info(json!({
            "server_instance_id":"instance","restore_epoch":"epoch",
            "protocol_min":2,"protocol_max":3,"development_only":false,
            "recovery_isolated":false,"recovery_gap":null
        }));
        assert!(validate_protocol(&future)
            .unwrap_err()
            .to_string()
            .contains("client supports 1–1, server supports 2–3"));
    }

    #[test]
    fn development_connection_still_checks_authorization_capabilities() {
        let mut development = json!({
            "server_instance_id":"instance","restore_epoch":"epoch",
            "protocol_min":0,"protocol_max":0,"development_only":true,
            "recovery_isolated":false,"recovery_gap":null,
            "capabilities":["project_sharing_v1","immutable_revisions_v1",
                "publication_withdrawal_v1"],
            "required_capabilities":["project_sharing_v1"]
        });
        validate_protocol(&info(development.clone())).unwrap();
        development["required_capabilities"] = json!(["unknown_auth_rule"]);
        assert!(validate_protocol(&info(development))
            .unwrap_err()
            .to_string()
            .contains("unsupported capability"));
    }
}
