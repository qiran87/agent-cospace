//! Owner-only local control channel. The UI uses this rather than opening the
//! durable archive or reading native transcripts itself.

use crate::collector::{acquire_owner_lock, collection_loop, disable_source, enable_source};
use agent_cospace_archive::{ArchiveStore, CollectionIssue, CollectionSource};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{atomic::AtomicBool, atomic::Ordering, Mutex};
use std::time::Duration;
use wake_core::adapters::create_adapters;
use wake_core::models::{AgentId, SessionMeta};

const REQUEST_LIMIT: u64 = 16 * 1024;
const RESPONSE_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Request {
    Sources,
    StartDetected,
    Enable {
        agent: String,
        root: String,
    },
    Disable {
        agent: String,
        root: String,
    },
    Scan,
    LocalSessions,
    LocalHide {
        source_key: String,
    },
    LocalUnhide {
        source_key: String,
    },
    LocalDelete {
        source_key: String,
    },
    LocalRecollect {
        source_key: String,
    },
    ReadSession {
        source_key: String,
    },
    PreviewShare {
        directory: String,
    },
    CompanyStatus,
    CompanyLogin {
        server_url: String,
        username: String,
        password: String,
        new_password: Option<String>,
    },
    CompanyProjects,
    CompanyPublications {
        project_id: String,
    },
    CompanyDetail {
        publication_id: String,
    },
    CompanyExport {
        project_id: String,
        publication_id: String,
        destination: String,
    },
    CompanySearch {
        project_id: String,
        query: String,
    },
    CompanyValidate {
        project_id: Option<String>,
        publication_id: Option<String>,
    },
    CompanyConfirmShare {
        input: crate::connection::ConfirmShareInput,
    },
    CompanyReconfirmShare {
        old_binding_id: String,
        input: crate::connection::ConfirmShareInput,
    },
    CompanyWithdraw {
        publication_id: String,
    },
    CompanyReshare {
        input: crate::connection::ReshareInput,
    },
    CompanyManualInclude {
        input: crate::connection::ManualIncludeInput,
    },
    CompanyExclude {
        input: crate::connection::ExcludeInput,
    },
    CompanySyncNow,
    CompanyBindingState {
        binding_id: String,
        target_state: String,
    },
    CompanyLogout,
    ListArchived {
        offset: usize,
    },
    ReadNativeSession {
        agent: String,
        native_session_id: String,
        source_locator: String,
    },
    ExportNativeSession {
        agent: String,
        native_session_id: String,
        source_locator: String,
        destination: String,
        include_history: bool,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedSource {
    pub agent: String,
    pub root: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub detected: Vec<DetectedSource>,
    pub configured: Vec<CollectionSource>,
    pub issues: Vec<CollectionIssue>,
    pub archived_sessions: usize,
    pub parsed_session: Option<serde_json::Value>,
    pub archived_metas: Vec<SessionMeta>,
    pub local_sessions: Vec<agent_cospace_archive::ArchivedSessionSummary>,
    pub local_session_states: Vec<agent_cospace_archive::LocalSessionState>,
    pub share_preview: Option<crate::sharing::SharePreview>,
    pub company_status: Option<crate::connection::ConnectionStatus>,
    pub company_projects: Vec<crate::connection::Project>,
    pub company_sync: Option<crate::connection::SyncPull>,
    pub company_presence: Option<serde_json::Value>,
    pub company_publications: Vec<crate::connection::Publication>,
    pub company_detail: Option<serde_json::Value>,
    pub company_search_results: Option<serde_json::Value>,
    pub company_bindings: Vec<agent_cospace_archive::LocalShareBinding>,
    pub company_uploads: Vec<agent_cospace_archive::CompanyUploadStatus>,
    pub company_suppressed: Vec<agent_cospace_archive::SuppressedSource>,
    pub company_exclusions: Vec<agent_cospace_archive::ExcludedSource>,
}

pub fn default_data_root() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(root) = std::env::var_os("AGENT_COSPACE_TEST_DATA_ROOT") {
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            bail!("AGENT_COSPACE_TEST_DATA_ROOT must be an absolute path");
        }
        if std::env::var_os("AGENT_COSPACE_TEST_CONFIG_FILE").is_some() {
            return crate::relocation::selected_root(
                &crate::relocation::default_config_file()?,
                &root,
            );
        }
        return Ok(root);
    }
    #[cfg(target_os = "macos")]
    let base = dirs::data_dir();
    #[cfg(not(target_os = "macos"))]
    let base = dirs::data_local_dir();
    let default = base
        .context("OS application data directory is unavailable")?
        .join("agent-cospace");
    crate::relocation::selected_root(&crate::relocation::default_config_file()?, &default)
}

pub fn socket_path(data: &Path) -> PathBuf {
    let preferred = data.join("run/daemon.sock");
    if preferred.as_os_str().as_bytes().len() < 100 {
        return preferred;
    }
    // macOS sun_path is short. Keep the runtime endpoint in a private,
    // per-user /tmp directory when DATA is too deeply nested.
    // Hash the caller's absolute path as supplied. Canonicalizing here would
    // change the endpoint between before and after the DATA directory exists.
    let hash = format!("{:x}", Sha256::digest(data.as_os_str().as_bytes()));
    PathBuf::from(format!(
        "/tmp/agent-cospace-{}-{}",
        unsafe { libc::geteuid() },
        &hash[..16]
    ))
    .join("daemon.sock")
}

pub fn send(data: &Path, request: &Request) -> Result<Response> {
    let mut stream =
        UnixStream::connect(socket_path(data)).context("local archive daemon is not running")?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    serde_json::to_writer(&mut stream, request)?;
    stream.write_all(b"\n")?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut response = Vec::new();
    stream.take(RESPONSE_LIMIT).read_to_end(&mut response)?;
    let response: Response = serde_json::from_slice(&response)?;
    if !response.ok {
        bail!(
            "{}",
            response
                .error
                .as_deref()
                .unwrap_or("local archive operation failed")
        );
    }
    Ok(response)
}

fn detected_sources() -> Vec<DetectedSource> {
    let mut out = Vec::new();
    for adapter in create_adapters() {
        let agent = adapter.agent();
        if !matches!(
            agent,
            AgentId::Codex | AgentId::ClaudeCode | AgentId::Opencode | AgentId::Workbuddy
        ) {
            continue;
        }
        let roots = if agent == AgentId::Opencode {
            adapter.data_roots()
        } else {
            adapter.homes()
        };
        for root in roots.into_iter().filter(|root| root.exists()) {
            let root = root.canonicalize().unwrap_or(root);
            out.push(DetectedSource {
                agent: agent.as_str().to_string(),
                root: root.to_string_lossy().to_string(),
                content: if agent == AgentId::Opencode {
                    "session rows from SQLite; no credentials or unrelated sessions".into()
                } else {
                    "native session transcripts and referenced sidechains".into()
                },
            });
        }
    }
    out.sort_by(|a, b| (&a.agent, &a.root).cmp(&(&b.agent, &b.root)));
    out.dedup_by(|a, b| a.agent == b.agent && a.root == b.root);
    out
}

fn visible_sources(archive: &ArchiveStore) -> Result<Vec<DetectedSource>> {
    let mut out = detected_sources();
    for source in archive.collection_sources()? {
        if Path::new(&source.root).exists()
            && !out
                .iter()
                .any(|item| item.agent == source.agent && item.root == source.root)
        {
            out.push(DetectedSource {
                agent: source.agent.clone(),
                root: source.root.clone(),
                content: if source.agent == "opencode" {
                    "session rows from SQLite; no credentials or unrelated sessions".into()
                } else {
                    "native session transcripts and referenced sidechains".into()
                },
            });
        }
    }
    out.sort_by(|a, b| (&a.agent, &a.root).cmp(&(&b.agent, &b.root)));
    Ok(out)
}

fn handle(
    archive: &ArchiveStore,
    company: &crate::connection::CompanyRuntime,
    request: Request,
    wake: &AtomicBool,
    scan_gate: &Mutex<()>,
) -> Result<Response> {
    let mut warnings = Vec::new();
    let mut parsed_session = None;
    let mut archived_metas = Vec::new();
    let mut local_sessions = Vec::new();
    let mut local_session_states = Vec::new();
    let mut archived_count = None;
    let mut share_preview = None;
    let mut company_status = None;
    let mut company_projects = Vec::new();
    let mut company_sync = None;
    let mut company_presence = None;
    let mut company_publications = Vec::new();
    let mut company_detail = None;
    let mut company_search_results = None;
    match request {
        Request::Sources => {}
        Request::StartDetected => {
            for source in detected_sources() {
                let Some(agent) = AgentId::from_str(&source.agent) else {
                    continue;
                };
                if let Err(error) = enable_source(archive, agent, Path::new(&source.root)) {
                    warnings.push(format!("{} {}: {error}", source.agent, source.root));
                }
            }
            wake.store(true, Ordering::SeqCst);
        }
        Request::Enable { agent, root } => {
            let agent = AgentId::from_str(&agent).context("unsupported source")?;
            enable_source(archive, agent, Path::new(&root))?;
            wake.store(true, Ordering::SeqCst);
        }
        Request::Disable { agent, root } => {
            let agent = AgentId::from_str(&agent).context("unsupported source")?;
            disable_source(archive, agent, Path::new(&root))?;
            wake.store(true, Ordering::SeqCst);
        }
        Request::Scan => {
            let _guard = scan_gate.lock().unwrap();
            crate::collector::scan_once(archive)?;
        }
        Request::LocalSessions => {
            local_sessions = archive.session_summaries()?;
            local_session_states = archive.local_session_states()?;
        }
        Request::LocalHide { source_key } => {
            archive.hide_local_session(&source_key)?;
            local_sessions = archive.session_summaries()?;
            local_session_states = archive.local_session_states()?;
        }
        Request::LocalUnhide { source_key } => {
            archive.unhide_local_session(&source_key)?;
            local_sessions = archive.session_summaries()?;
            local_session_states = archive.local_session_states()?;
        }
        Request::LocalDelete { source_key } => {
            company.delete_local_session(archive, &source_key)?;
            local_sessions = archive.session_summaries()?;
            local_session_states = archive.local_session_states()?;
        }
        Request::LocalRecollect { source_key } => {
            let state = archive
                .local_session_states()?
                .into_iter()
                .find(|state| state.source_key == source_key && state.state == "deleted")
                .context("local deletion marker not found")?;
            let native = if state.agent == "opencode" {
                Path::new(
                    state
                        .source_locator
                        .split('#')
                        .next()
                        .unwrap_or(&state.source_locator),
                )
            } else {
                Path::new(&state.source_locator)
            };
            if !native.is_file()
                || !archive.collection_sources()?.iter().any(|source| {
                    source.enabled
                        && source.agent == state.agent
                        && native.starts_with(&source.root)
                })
            {
                bail!("enable the original source and make its native session available before recollecting");
            }
            let result = (|| -> Result<()> {
                archive.recollect_local_session(&source_key)?;
                let _guard = scan_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                crate::collector::scan_once(archive)?;
                if archive.latest(&source_key)?.is_none() {
                    bail!(
                        "native session could not be recollected; inspect source errors and retry"
                    );
                }
                Ok(())
            })();
            if let Err(error) = result {
                if archive.latest(&source_key)?.is_some() {
                    warnings.push(format!(
                        "another source failed after this session was recollected: {error}"
                    ));
                } else {
                    archive.restore_deleted_marker(&state).context(
                        "recollection failed and its deletion marker could not be restored",
                    )?;
                    return Err(error);
                }
            }
            wake.store(true, Ordering::SeqCst);
            local_sessions = archive.session_summaries()?;
            local_session_states = archive.local_session_states()?;
        }
        Request::ReadSession { source_key } => {
            let revision = archive
                .latest(&source_key)?
                .context("session is not archived yet")?;
            parsed_session = Some(serde_json::from_slice(&revision.parsed)?);
        }
        Request::PreviewShare { directory } => {
            share_preview = Some(crate::sharing::preview_directory(
                archive,
                Path::new(&directory),
            )?);
        }
        Request::CompanyStatus => {
            company_status = company.status(archive)?;
        }
        Request::CompanyLogin {
            server_url,
            username,
            password,
            new_password,
        } => {
            company_status = Some(company.login(
                archive,
                crate::connection::LoginInput {
                    server_url,
                    username,
                    password,
                    new_password,
                },
            )?);
        }
        Request::CompanyProjects => {
            company_projects = company.projects(archive)?;
            let status = company.validate(archive)?;
            if status.company_role.as_deref() == Some("admin") {
                company_presence = company.presence(archive)?;
            }
            company_status = Some(status);
        }
        Request::CompanyPublications { project_id } => {
            company_publications = company.publications(archive, &project_id)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyDetail { publication_id } => {
            company_detail = Some(company.detail(archive, &publication_id)?);
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyExport {
            project_id,
            publication_id,
            destination,
        } => {
            company.export_dataset(
                archive,
                &project_id,
                &publication_id,
                Path::new(&destination),
            )?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanySearch { project_id, query } => {
            company_search_results = Some(company.search(archive, &project_id, &query)?);
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyValidate {
            project_id,
            publication_id,
        } => {
            company_sync = Some(company.pull_changes(archive)?);
            company_projects = company.projects(archive)?;
            if let Some(project_id) = project_id {
                company_publications = company.publications(archive, &project_id)?;
            }
            if let Some(publication_id) = publication_id {
                company_detail = Some(company.detail(archive, &publication_id)?);
            }
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyConfirmShare { input } => {
            let _guard = scan_gate.lock().unwrap();
            company.confirm_share(archive, input)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyReconfirmShare {
            old_binding_id,
            input,
        } => {
            let _guard = scan_gate.lock().unwrap();
            company.reconfirm_share(archive, &old_binding_id, input)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyWithdraw { publication_id } => {
            let project_id = company.withdraw_publication(archive, &publication_id)?;
            company_publications = company.publications(archive, &project_id)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyReshare { input } => {
            let _guard = scan_gate.lock().unwrap();
            company.confirm_reshare(archive, input)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyManualInclude { input } => {
            let _guard = scan_gate.lock().unwrap();
            company.confirm_manual_include(archive, input)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyExclude { input } => {
            let _guard = scan_gate.lock().unwrap();
            company.confirm_exclude(archive, input)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanySyncNow => {
            company.sync_once(archive)?;
            company_status = Some(company.validate(archive)?);
        }
        Request::CompanyBindingState {
            binding_id,
            target_state,
        } => {
            company.request_binding_state(archive, &binding_id, &target_state)?;
            company_status = company.status(archive)?;
        }
        Request::CompanyLogout => {
            company.logout(archive)?;
        }
        Request::ListArchived { offset } => {
            let keys = archive.visible_source_keys()?;
            archived_count = Some(keys.len());
            for key in keys.into_iter().skip(offset).take(25) {
                let revision = archive
                    .latest(&key)?
                    .context("archived revision is missing")?;
                let parsed: serde_json::Value = serde_json::from_slice(&revision.parsed)?;
                archived_metas.push(match parsed.get("session_meta") {
                    Some(value) => serde_json::from_value::<SessionMeta>(value.clone())?,
                    None => archive_index_fallback(&revision, &parsed)?,
                });
            }
        }
        Request::ReadNativeSession {
            agent,
            native_session_id,
            source_locator,
        } => {
            let key = archive
                .source_key_for_native(&agent, &native_session_id, &source_locator)?
                .context("session is not archived yet")?;
            let revision = archive
                .latest(&key)?
                .context("archived revision is missing")?;
            parsed_session = Some(serde_json::from_slice(&revision.parsed)?);
        }
        Request::ExportNativeSession {
            agent,
            native_session_id,
            source_locator,
            destination,
            include_history,
        } => {
            let key = archive
                .source_key_for_native(&agent, &native_session_id, &source_locator)?
                .context("session is not archived yet")?;
            crate::export::export_dataset(archive, &key, Path::new(&destination), include_history)?;
        }
        Request::Shutdown => {}
    }
    if company_status.is_none() {
        company_status = company.status(archive)?;
    }
    Ok(Response {
        ok: true,
        error: None,
        warnings,
        detected: visible_sources(archive)?,
        configured: archive.collection_sources()?,
        issues: archive.collection_issues()?,
        archived_sessions: archived_count.unwrap_or(archive.source_keys()?.len()),
        parsed_session,
        archived_metas,
        local_sessions,
        local_session_states,
        share_preview,
        company_status,
        company_projects,
        company_sync,
        company_presence,
        company_publications,
        company_detail,
        company_search_results,
        company_bindings: archive.company_bindings()?,
        company_uploads: archive.company_upload_status()?,
        company_suppressed: archive
            .company_connection()?
            .map(|profile| archive.suppressed_company_sources(&profile))
            .transpose()?
            .unwrap_or_default(),
        company_exclusions: archive.company_exclusions()?,
    })
}

fn archive_index_fallback(
    revision: &agent_cospace_archive::ArchivedRevision,
    parsed: &serde_json::Value,
) -> Result<SessionMeta> {
    let archived = &revision.metadata;
    let agent = AgentId::from_str(&archived.agent).context("unsupported archived agent")?;
    let project_path = archived
        .initial_working_directory
        .clone()
        .unwrap_or_default();
    let project_name = std::path::Path::new(&project_path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(SessionMeta {
        key: wake_core::models::session_key(agent, "", &archived.native_session_id),
        id: archived.native_session_id.clone(),
        host: String::new(),
        agent,
        title: archived.title.clone(),
        project_path,
        project_name,
        file_path: archived.source_locator.clone(),
        created_at: revision.captured_at_ms,
        updated_at: revision.captured_at_ms,
        message_count: parsed
            .get("mainline")
            .and_then(serde_json::Value::as_array)
            .map_or(0, |messages| messages.len() as i64),
        size_bytes: revision.raw.len() as i64,
        git_branch: None,
        model: None,
        tokens_used: None,
        archived: false,
        source: None,
        spawned: false,
        favorite: false,
        pinned: false,
    })
}

fn peer_is_owner(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    {
        let mut uid = 0;
        let mut gid = 0;
        unsafe {
            libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid()
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut credentials as *mut _ as *mut _,
                &mut size,
            ) == 0
                && credentials.uid == libc::geteuid()
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

pub fn serve(data: &Path) -> Result<()> {
    let archive = Arc::new(ArchiveStore::open(data)?);
    let company = Arc::new(crate::connection::CompanyRuntime::new()?);
    let _lock = acquire_owner_lock(&archive)?;
    // A killed import can leave complete objects before SQLite publishes the
    // revision. Reclaim only objects older than the in-flight grace period.
    archive.cleanup_orphan_objects(Duration::from_secs(3600))?;
    let socket = socket_path(data);
    let run = socket
        .parent()
        .context("local daemon socket has no parent")?;
    fs::create_dir_all(&run)?;
    let run_meta = fs::symlink_metadata(run)?;
    if !run_meta.file_type().is_dir() || run_meta.uid() != unsafe { libc::geteuid() } {
        bail!("local daemon runtime directory is not owned by this user");
    }
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    if let Ok(meta) = fs::symlink_metadata(&socket) {
        if !meta.file_type().is_socket() {
            bail!("local daemon socket path is occupied by a non-socket file");
        }
        if UnixStream::connect(&socket).is_ok() {
            bail!("local archive daemon is already running");
        }
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let scan_archive = archive.clone();
    let wake = Arc::new(AtomicBool::new(false));
    let scan_gate = Arc::new(Mutex::new(()));
    let thread_wake = wake.clone();
    let thread_gate = scan_gate.clone();
    std::thread::spawn(move || {
        if let Err(error) = collection_loop(
            &scan_archive,
            Duration::from_secs(30),
            Some(&thread_wake),
            &thread_gate,
        ) {
            eprintln!("local collection stopped: {error}");
        }
    });
    let sync_archive = archive.clone();
    let sync_company = company.clone();
    std::thread::spawn(move || loop {
        if let Err(error) = sync_company.sync_once(&sync_archive) {
            eprintln!("company sync is waiting: {error}");
        }
        std::thread::sleep(Duration::from_secs(5));
    });
    for connection in listener.incoming() {
        let mut stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("local archive accept failed: {error}");
                continue;
            }
        };
        if !peer_is_owner(&stream) {
            continue;
        }
        let mut shutting_down = false;
        let result = (|| -> Result<Response> {
            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
            stream.set_write_timeout(Some(Duration::from_secs(10)))?;
            let mut body = Vec::new();
            BufReader::new(Read::by_ref(&mut stream).take(REQUEST_LIMIT + 1))
                .read_until(b'\n', &mut body)
                .context("reading local request")?;
            if body.len() as u64 > REQUEST_LIMIT {
                bail!("local request exceeds limit");
            }
            let request =
                serde_json::from_slice::<Request>(&body).context("invalid local request")?;
            shutting_down = matches!(request, Request::Shutdown);
            handle(&archive, &company, request, &wake, &scan_gate)
        })();
        let response = match result {
            Ok(response) => response,
            Err(error) => Response {
                ok: false,
                error: Some(error.to_string()),
                warnings: Vec::new(),
                detected: Vec::new(),
                configured: Vec::new(),
                issues: Vec::new(),
                archived_sessions: 0,
                parsed_session: None,
                archived_metas: Vec::new(),
                local_sessions: Vec::new(),
                local_session_states: Vec::new(),
                share_preview: None,
                company_status: None,
                company_projects: Vec::new(),
                company_sync: None,
                company_presence: None,
                company_publications: Vec::new(),
                company_detail: None,
                company_search_results: None,
                company_bindings: Vec::new(),
                company_uploads: Vec::new(),
                company_suppressed: Vec::new(),
                company_exclusions: Vec::new(),
            },
        };
        // A client can time out or close mid-request. Its failure must not
        // terminate the owner process or stop collection for every window.
        if serde_json::to_writer(&mut stream, &response).is_err()
            || stream.write_all(b"\n").is_err()
        {
            continue;
        }
        if shutting_down && response.ok {
            break;
        }
    }
    fs::remove_file(&socket)?;
    if run != data.join("run") {
        let _ = fs::remove_dir(run);
    }
    Ok(())
}
