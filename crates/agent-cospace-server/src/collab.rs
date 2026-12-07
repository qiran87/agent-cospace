use super::{api_internal, connect, free_bytes, identity, ApiError, AppState};
use agent_cospace_protocol::{ContentManifest, ContentStream};
use axum::{
    body::Bytes,
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

static JOURNAL_LOCK: Mutex<()> = Mutex::new(());

const COVERAGE_FILE: &str = "recovery-coverage.json";

pub(super) fn initialize_recovery_coverage(safety: &Path, instance_id: &str) -> anyhow::Result<()> {
    let path = safety.join(COVERAGE_FILE);
    if path.exists() {
        anyhow::bail!("safety coverage already belongs to an initialized instance");
    }
    let coverage = serde_json::json!({
        "server_instance_id": instance_id,
        "files": {}
    });
    write_coverage(safety, &coverage)?;
    Ok(())
}

fn load_coverage(safety: &Path, instance_id: &str) -> anyhow::Result<serde_json::Value> {
    let path = safety.join(COVERAGE_FILE);
    if !fs::symlink_metadata(&path)?.file_type().is_file() {
        anyhow::bail!("safety coverage must be a regular file");
    }
    let coverage: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    if coverage.get("server_instance_id").and_then(|v| v.as_str()) != Some(instance_id)
        || !coverage.get("files").is_some_and(|v| v.is_object())
    {
        anyhow::bail!("safety coverage identity or format mismatch");
    }
    Ok(coverage)
}

fn write_coverage(safety: &Path, coverage: &serde_json::Value) -> anyhow::Result<()> {
    let path = safety.join(COVERAGE_FILE);
    let temporary = safety.join(format!(".{COVERAGE_FILE}.{}", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(&serde_json::to_vec(coverage)?)?;
    file.sync_all()?;
    fs::rename(&temporary, &path)?;
    fs::File::open(safety)?.sync_all()?;
    Ok(())
}

pub(super) fn verify_recovery_coverage(safety: &Path, instance_id: &str) -> anyhow::Result<()> {
    let coverage = load_coverage(safety, instance_id)?;
    let dir = safety.join("recovery-journal");
    let files = coverage["files"].as_object().unwrap();
    for name in [
        "withdrawals.jsonl",
        "access-reductions.jsonl",
        "credential-reductions.jsonl",
    ] {
        let path = dir.join(name);
        let actual = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => {
                format!("{:x}", Sha256::digest(fs::read(&path)?))
            }
            Ok(_) => anyhow::bail!("recovery journal must be a regular file: {name}"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let expected = files.get(name).and_then(|v| v.as_str()).unwrap_or("");
        if actual != expected {
            anyhow::bail!(
                "recovery isolation required: safety journal coverage mismatch for {name}"
            );
        }
    }
    Ok(())
}

pub(super) fn project_lock_key(project_id: Uuid) -> i64 {
    i64::from_be_bytes(project_id.as_bytes()[..8].try_into().unwrap()) ^ 0x434f5350414345
}

pub(super) fn append_security_event(
    state: &AppState,
    file_name: &str,
    record: serde_json::Value,
) -> Result<(), ApiError> {
    let _guard = JOURNAL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = state.config.storage.safety.join("recovery-journal");
    fs::create_dir_all(&dir).map_err(|_| api_internal())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|_| api_internal())?;
    }
    let path = dir.join(file_name);
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .map_err(|_| api_internal())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .map_err(|_| api_internal())?;
    }
    let mut line = serde_json::to_vec(&record).map_err(|_| api_internal())?;
    line.push(b'\n');
    file.write_all(&line).map_err(|_| api_internal())?;
    file.sync_all().map_err(|_| api_internal())?;
    let mut coverage =
        load_coverage(&state.safety, &state.server_instance_id).map_err(|_| api_internal())?;
    let digest = format!(
        "{:x}",
        Sha256::digest(fs::read(&path).map_err(|_| api_internal())?)
    );
    coverage["files"][file_name] = serde_json::Value::String(digest);
    write_coverage(&state.safety, &coverage).map_err(|_| api_internal())?;
    #[cfg(unix)]
    {
        fs::File::open(&dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| api_internal())?;
    }
    Ok(())
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct BindingRequest {
    project_id: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct BindingResponse {
    id: String,
    generation: i64,
    state: &'static str,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
pub(super) struct TransitionRequest {
    operation_id: String,
    expected_generation: i64,
    target_state: String,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
pub(super) struct TransitionResponse {
    id: String,
    generation: i64,
    state: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct BindingStatusResponse {
    id: String,
    project_id: String,
    generation: i64,
    state: String,
    project_archived: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct UploadRequest {
    binding_id: String,
    generation: i64,
    source_key: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct UploadResponse {
    id: String,
    expires_in_seconds: u32,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct ObjectResponse {
    object_hash: String,
    size_bytes: usize,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
pub(super) struct CommitRequest {
    upload_id: String,
    event_id: String,
    source_revision_id: String,
    source_seq: i64,
    title: String,
    object_hashes: Vec<String>,
    manifest: ContentManifest,
    #[serde(default)]
    reshare_confirmed: bool,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
pub(super) struct CommitResponse {
    publication_id: String,
    revision_id: String,
    source_seq: i64,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct PublicationView {
    id: String,
    project_id: String,
    publisher_user_id: String,
    source_key: String,
    latest_revision_id: String,
    title: String,
    object_hashes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest: Option<ContentManifest>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct RevisionView {
    revision_id: String,
    source_revision_id: String,
    source_seq: i64,
    title: String,
    manifest: ContentManifest,
    object_hashes: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct SearchQuery {
    project_id: String,
    q: String,
    limit: Option<i64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct PublicationPage {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct SearchHit {
    publication_id: String,
    title: String,
    snippet: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct WithdrawRequest {
    operation_id: String,
}

fn denied() -> ApiError {
    ApiError(
        StatusCode::FORBIDDEN,
        "publication_denied",
        "Project publishing rights are required",
    )
}
fn conflict(code: &'static str, message: &'static str) -> ApiError {
    ApiError(StatusCode::CONFLICT, code, message)
}

fn validate_stream_shape(stream: &ContentStream) -> Result<(), ApiError> {
    if stream.size_bytes < 0 || stream.chunks.is_empty() || stream.chunks.len() > 1024 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_manifest",
            "Invalid content stream",
        ));
    }
    checked_hash(&stream.sha256)?;
    for hash in &stream.chunks {
        checked_hash(hash)?;
    }
    Ok(())
}

fn verify_staged_stream(
    root: &Path,
    upload_id: Uuid,
    stream: &ContentStream,
    collect: bool,
) -> Result<Vec<u8>, ApiError> {
    if collect && stream.size_bytes > 64 * 1024 * 1024 {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "parsed_stream_too_large",
            "Parsed stream exceeds the development search limit",
        ));
    }
    let mut digest = Sha256::new();
    let mut size = 0_i64;
    let mut collected = Vec::new();
    for hash in &stream.chunks {
        let path = staging_path(root, upload_id, hash);
        if !fs::symlink_metadata(&path)
            .map_err(|_| api_internal())?
            .file_type()
            .is_file()
        {
            return Err(api_internal());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|_| conflict("object_missing", "Upload object is missing"))?;
        let mut chunk_digest = Sha256::new();
        let mut buf = [0_u8; 64 * 1024];
        loop {
            let count = file.read(&mut buf).map_err(|_| api_internal())?;
            if count == 0 {
                break;
            }
            chunk_digest.update(&buf[..count]);
            digest.update(&buf[..count]);
            if collect {
                collected.extend_from_slice(&buf[..count]);
            }
            size = size.checked_add(count as i64).ok_or_else(api_internal)?;
        }
        if format!("{:x}", chunk_digest.finalize()) != *hash {
            return Err(conflict("object_corrupt", "Upload object checksum failed"));
        }
    }
    if size != stream.size_bytes || format!("{:x}", digest.finalize()) != stream.sha256 {
        return Err(conflict(
            "manifest_mismatch",
            "Content stream does not match its manifest",
        ));
    }
    Ok(collected)
}

fn search_text_from_parsed(bytes: &[u8]) -> Result<String, ApiError> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_parsed_content",
            "Parsed transcript must be valid JSON",
        )
    })?;
    fn visit(value: &serde_json::Value, text: &mut String) {
        match value {
            serde_json::Value::Object(fields) => {
                for (name, child) in fields {
                    if matches!(name.as_str(), "images" | "bytes" | "image_url") {
                        continue;
                    }
                    if name == "text" {
                        if let Some(line) = child.as_str() {
                            text.push_str(line);
                            text.push('\n');
                            continue;
                        }
                    }
                    visit(child, text);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    visit(child, text);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    visit(&value, &mut text);
    Ok(text)
}

pub(super) async fn create_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BindingRequest>,
) -> Result<(StatusCode, Json<BindingResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = Uuid::parse_str(&req.project_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_id",
            "Invalid project identifier",
        )
    })?;
    let device_id = ident.device_id.ok_or_else(denied)?;
    let id = Uuid::new_v4();
    let created=state.db.query_opt(
        "INSERT INTO share_bindings(id,project_id,user_id,device_id,generation,state) SELECT $1,$2,$3,$4,1,'active' FROM projects p JOIN project_members m ON m.project_id=p.id WHERE p.id=$2 AND NOT p.archived AND m.user_id=$3 AND m.role IN ('manager','member') AND EXISTS (SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$5 AND s.user_id=$3 AND s.device_id=$4 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND NOT d.revoked) RETURNING id",
        &[&id,&project_id,&ident.user_id,&device_id,&ident.session_id],
    ).await.map_err(|_|api_internal())?;
    if created.is_none() {
        return Err(denied());
    }
    Ok((
        StatusCode::CREATED,
        Json(BindingResponse {
            id: id.to_string(),
            generation: 1,
            state: "active",
        }),
    ))
}

pub(super) async fn binding_status(
    State(state): State<AppState>,
    AxumPath(binding_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<BindingStatusResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let binding_id = Uuid::parse_str(&binding_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_binding_id",
            "Invalid binding identifier",
        )
    })?;
    let row = state.db.query_opt(
        "SELECT b.project_id,b.generation,b.state,p.archived FROM share_bindings b JOIN projects p ON p.id=b.project_id WHERE b.id=$1 AND b.user_id=$2 AND b.device_id=$3",
        &[&binding_id,&ident.user_id,&ident.device_id],
    ).await.map_err(|_|api_internal())?.ok_or_else(denied)?;
    Ok(Json(BindingStatusResponse {
        id: binding_id.to_string(),
        project_id: row.get::<_, Uuid>(0).to_string(),
        generation: row.get(1),
        state: row.get(2),
        project_archived: row.get(3),
    }))
}

pub(super) async fn transition_binding(
    State(state): State<AppState>,
    AxumPath(binding_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<TransitionRequest>,
) -> Result<Json<TransitionResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let binding_id = Uuid::parse_str(&binding_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_binding_id",
            "Invalid binding identifier",
        )
    })?;
    let operation_id = Uuid::parse_str(&req.operation_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_operation_id",
            "Invalid operation identifier",
        )
    })?;
    if !["active", "paused", "cancelled"].contains(&req.target_state.as_str())
        || req.expected_generation < 1
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_transition",
            "Invalid binding transition",
        ));
    }
    let request_hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&req).map_err(|_| api_internal())?)
    );
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    if let Some(row)=tx.query_opt("SELECT o.binding_id,o.request_hash,o.response_json,b.user_id,b.device_id FROM binding_operations o JOIN share_bindings b ON b.id=o.binding_id WHERE o.operation_id=$1 FOR UPDATE OF o", &[&operation_id]).await.map_err(|_|api_internal())? {
        let old_binding:Uuid=row.get(0); let old_hash:String=row.get(1); let response:String=row.get(2);
        let owner:Uuid=row.get(3); let device:Uuid=row.get(4);
        if owner!=ident.user_id || Some(device)!=ident.device_id { return Err(denied()); }
        if old_binding!=binding_id || old_hash!=request_hash { return Err(conflict("operation_conflict","Operation identifier was used for another transition")); }
        return Ok(Json(serde_json::from_str(&response).map_err(|_|api_internal())?));
    }
    let row=tx.query_opt(
        "SELECT b.user_id,b.device_id,b.generation,b.state,p.archived,m.role FROM share_bindings b JOIN projects p ON p.id=b.project_id LEFT JOIN project_members m ON m.project_id=b.project_id AND m.user_id=b.user_id WHERE b.id=$1 FOR UPDATE OF b",
        &[&binding_id],
    ).await.map_err(|_|api_internal())?.ok_or_else(denied)?;
    let owner: Uuid = row.get(0);
    let device: Uuid = row.get(1);
    let generation: i64 = row.get(2);
    let current: String = row.get(3);
    let archived: bool = row.get(4);
    let role: Option<String> = row.get(5);
    if owner != ident.user_id || Some(device) != ident.device_id {
        return Err(denied());
    }
    if generation != req.expected_generation {
        return Err(conflict(
            "binding_generation_conflict",
            "Refresh binding state before retrying",
        ));
    }
    if current == "cancelled" || current == req.target_state {
        return Err(conflict(
            "binding_state_conflict",
            "Binding is already in that state or cancelled",
        ));
    }
    if req.target_state == "active"
        && (archived || !matches!(role.as_deref(), Some("manager" | "member")))
    {
        return Err(denied());
    }
    let new_generation = generation + 1;
    tx.execute(
        "UPDATE share_bindings SET state=$1,generation=$2 WHERE id=$3",
        &[&req.target_state, &new_generation, &binding_id],
    )
    .await
    .map_err(|_| api_internal())?;
    let response = TransitionResponse {
        id: binding_id.to_string(),
        generation: new_generation,
        state: req.target_state,
    };
    let response_json = serde_json::to_string(&response).map_err(|_| api_internal())?;
    tx.execute("INSERT INTO binding_operations(operation_id,binding_id,request_hash,response_json) VALUES($1,$2,$3,$4)", &[&operation_id,&binding_id,&request_hash,&response_json]).await.map_err(|_|api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(response))
}

pub(super) async fn create_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UploadRequest>,
) -> Result<(StatusCode, Json<UploadResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    if req.source_key.is_empty() || req.source_key.len() > 512 || req.generation < 1 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_upload_request",
            "Invalid source or generation",
        ));
    }
    let binding_id = Uuid::parse_str(&req.binding_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_binding_id",
            "Invalid binding identifier",
        )
    })?;
    let device_id = ident.device_id.ok_or_else(denied)?;
    let id = Uuid::new_v4();
    let created=state.db.query_opt(
        "INSERT INTO upload_sessions(id,binding_id,user_id,device_id,source_key,generation,expires_at) SELECT $1,b.id,$2,$3,$4,$5,now()+interval '24 hours' FROM share_bindings b JOIN projects p ON p.id=b.project_id JOIN project_members m ON m.project_id=p.id WHERE b.id=$6 AND b.user_id=$2 AND b.device_id=$3 AND b.state='active' AND b.generation=$5 AND NOT p.archived AND m.user_id=$2 AND m.role IN ('manager','member') AND EXISTS (SELECT 1 FROM auth_sessions s WHERE s.id=$7 AND NOT s.revoked AND s.expires_at>now()) RETURNING id",
        &[&id,&ident.user_id,&device_id,&req.source_key,&req.generation,&binding_id,&ident.session_id],
    ).await.map_err(|_|api_internal())?;
    if created.is_none() {
        return Err(denied());
    }
    Ok((
        StatusCode::CREATED,
        Json(UploadResponse {
            id: id.to_string(),
            expires_in_seconds: 86400,
        }),
    ))
}

fn checked_hash(hash: &str) -> Result<(), ApiError> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_object_hash",
            "Invalid SHA-256 object identifier",
        ));
    }
    Ok(())
}

fn staging_path(root: &Path, upload_id: Uuid, hash: &str) -> PathBuf {
    root.join("staging/uploads")
        .join(upload_id.to_string())
        .join(hash)
}
fn object_path(root: &Path, hash: &str) -> PathBuf {
    root.join("objects/sha256")
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(hash)
}

fn write_staging(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let dir = path.parent().ok_or_else(api_internal)?;
    fs::create_dir_all(dir).map_err(|_| api_internal())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|_| api_internal())?;
    }
    if path.exists() {
        let existing = fs::read(path).map_err(|_| api_internal())?;
        return if existing == bytes {
            Ok(())
        } else {
            Err(conflict(
                "object_conflict",
                "Uploaded object content changed",
            ))
        };
    }
    let temporary = dir.join(format!(".upload-{}", Uuid::new_v4()));
    let result = (|| -> Result<(), ApiError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(storage_write_error)?;
        file.write_all(bytes).map_err(storage_write_error)?;
        file.sync_all().map_err(storage_write_error)?;
        match fs::hard_link(&temporary, path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if fs::read(path).map_err(|_| api_internal())? != bytes {
                    return Err(conflict(
                        "object_conflict",
                        "Uploaded object content changed",
                    ));
                }
            }
            Err(error) => return Err(storage_write_error(error)),
        }
        fs::File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(storage_write_error)?;
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result?;
    Ok(())
}

fn storage_write_error(error: std::io::Error) -> ApiError {
    if error.raw_os_error() == Some(libc::ENOSPC) {
        ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "Server storage is full; upload remains pending",
        )
    } else {
        api_internal()
    }
}

pub(super) async fn put_object(
    State(state): State<AppState>,
    AxumPath((upload_id, hash)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ObjectResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let upload_id = Uuid::parse_str(&upload_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_upload_id",
            "Invalid upload identifier",
        )
    })?;
    checked_hash(&hash)?;
    if body.len() as u64 > state.config.storage.max_object_bytes {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "object_too_large",
            "Object exceeds the configured server limit",
        ));
    }
    if format!("{:x}", Sha256::digest(&body)) != hash {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "object_hash_mismatch",
            "Object checksum does not match",
        ));
    }
    let authorized=state.db.query_opt(
        "SELECT 1 FROM upload_sessions u JOIN share_bindings b ON b.id=u.binding_id JOIN projects p ON p.id=b.project_id JOIN project_members m ON m.project_id=p.id JOIN auth_sessions s ON s.user_id=u.user_id AND s.device_id=u.device_id WHERE u.id=$1 AND u.user_id=$2 AND u.device_id=$3 AND s.id=$4 AND s.expires_at>now() AND NOT s.revoked AND u.expires_at>now() AND NOT u.committed AND b.state='active' AND b.generation=u.generation AND NOT p.archived AND m.user_id=$2 AND m.role IN ('manager','member')",
        &[&upload_id,&ident.user_id,&ident.device_id,&ident.session_id],
    ).await.map_err(|_|api_internal())?;
    if authorized.is_none() {
        return Err(denied());
    }
    let free = free_bytes(&state.config.storage.objects).map_err(|_| api_internal())?;
    if free
        < state
            .config
            .storage
            .min_free_bytes
            .saturating_add(body.len() as u64)
            .saturating_add(64 * 1024)
    {
        return Err(ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "Server storage is below the configured free-space reserve; upload remains pending",
        ));
    }
    let path = staging_path(&state.config.storage.objects, upload_id, &hash);
    write_staging(&path, &body)?;
    let inserted=state.db.execute(
        "INSERT INTO upload_objects(upload_id,object_hash,size_bytes) SELECT $1,$2,$3 FROM upload_sessions u JOIN share_bindings b ON b.id=u.binding_id JOIN projects p ON p.id=b.project_id JOIN project_members m ON m.project_id=p.id JOIN auth_sessions s ON s.user_id=u.user_id AND s.device_id=u.device_id WHERE u.id=$1 AND u.user_id=$4 AND u.device_id=$5 AND s.id=$6 AND s.expires_at>now() AND NOT s.revoked AND u.expires_at>now() AND NOT u.committed AND b.state='active' AND b.generation=u.generation AND NOT p.archived AND m.user_id=$4 AND m.role IN ('manager','member') ON CONFLICT DO NOTHING",
        &[&upload_id,&hash,&(body.len() as i64),&ident.user_id,&ident.device_id,&ident.session_id],
    ).await.map_err(|_|api_internal())?;
    if inserted == 0 {
        // An identical retry can hit the unique row; the eventual commit still rechecks rights.
        let exists = state
            .db
            .query_opt(
                "SELECT 1 FROM upload_objects o JOIN upload_sessions u ON u.id=o.upload_id JOIN share_bindings b ON b.id=u.binding_id JOIN projects p ON p.id=b.project_id JOIN project_members m ON m.project_id=p.id JOIN auth_sessions s ON s.user_id=u.user_id AND s.device_id=u.device_id WHERE o.upload_id=$1 AND o.object_hash=$2 AND u.user_id=$3 AND u.device_id=$4 AND s.id=$5 AND s.expires_at>now() AND NOT s.revoked AND u.expires_at>now() AND NOT u.committed AND b.state='active' AND b.generation=u.generation AND NOT p.archived AND m.user_id=$3 AND m.role IN ('manager','member')",
                &[&upload_id, &hash,&ident.user_id,&ident.device_id,&ident.session_id],
            )
            .await
            .map_err(|_| api_internal())?;
        if exists.is_none() {
            return Err(denied());
        }
    }
    Ok((
        StatusCode::CREATED,
        Json(ObjectResponse {
            object_hash: hash,
            size_bytes: body.len(),
        }),
    ))
}

fn publish_object(root: &Path, upload_id: Uuid, hash: &str) -> Result<(), ApiError> {
    let staged = staging_path(root, upload_id, hash);
    let mut data = Vec::new();
    OpenOptions::new()
        .read(true)
        .open(&staged)
        .map_err(|_| conflict("object_missing", "Upload object is missing"))?
        .read_to_end(&mut data)
        .map_err(|_| api_internal())?;
    if format!("{:x}", Sha256::digest(&data)) != hash {
        return Err(conflict("object_corrupt", "Upload object checksum failed"));
    }
    let final_path = object_path(root, hash);
    let dir = final_path.parent().ok_or_else(api_internal)?;
    fs::create_dir_all(dir).map_err(|_| api_internal())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|_| api_internal())?;
    }
    match fs::hard_link(&staged, &final_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(&final_path).map_err(|_| api_internal())? != data {
                return Err(conflict("object_corrupt", "Stored object checksum failed"));
            }
        }
        Err(_) => return Err(api_internal()),
    }
    #[cfg(unix)]
    {
        fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| api_internal())?;
    }
    Ok(())
}

pub(super) async fn commit_publication(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CommitRequest>,
) -> Result<(StatusCode, Json<CommitResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let upload_id = Uuid::parse_str(&req.upload_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_upload_id",
            "Invalid upload identifier",
        )
    })?;
    let event_id = Uuid::parse_str(&req.event_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_event_id",
            "Invalid event identifier",
        )
    })?;
    if req.source_revision_id.is_empty()
        || req.source_revision_id.len() > 200
        || req.source_seq < 1
        || req.title.len() > 500
        || req.object_hashes.is_empty()
        || req.object_hashes.len() > 1024
        || req.manifest.version != 1
        || req.manifest.source_revision_id != req.source_revision_id
        || req.manifest.archive_session_id.is_empty()
        || req.manifest.archive_session_id.len() > 200
        || req.manifest.parser_version.is_empty()
        || req.manifest.parser_version.len() > 100
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_commit",
            "Invalid revision or object list",
        ));
    }
    for hash in &req.object_hashes {
        checked_hash(hash)?;
    }
    validate_stream_shape(&req.manifest.raw)?;
    validate_stream_shape(&req.manifest.parsed)?;
    let referenced: HashSet<String> = req.manifest.object_hashes().into_iter().collect();
    let listed: HashSet<String> = req.object_hashes.iter().cloned().collect();
    if referenced != listed || listed.len() != req.object_hashes.len() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_manifest",
            "Object list does not match content manifest",
        ));
    }
    let request_hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&req).map_err(|_| api_internal())?)
    );
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    // Serialize duplicate event identifiers before checking the receipt. A unique
    // constraint alone would turn a concurrent retry into an internal error.
    let event_lock = i64::from_be_bytes(event_id.as_bytes()[..8].try_into().unwrap());
    tx.query_one("SELECT pg_advisory_xact_lock($1)", &[&event_lock])
        .await
        .map_err(|_| api_internal())?;
    if let Some(row)=tx.query_opt("SELECT user_id,request_hash,response_json FROM event_receipts WHERE event_id=$1 FOR UPDATE", &[&event_id]).await.map_err(|_|api_internal())? {
        let owner:Uuid=row.get(0); let stored_hash:String=row.get(1); let stored_json:String=row.get(2);
        if owner!=ident.user_id { return Err(ApiError(StatusCode::NOT_FOUND,"event_not_found","Event not found")); }
        if stored_hash!=request_hash { return Err(conflict("event_conflict","Event identifier was used for different content")); }
        let response: CommitResponse=serde_json::from_str(&stored_json).map_err(|_|api_internal())?;
        let publication_id = Uuid::parse_str(&response.publication_id).map_err(|_|api_internal())?;
        let withdrawn = tx.query_opt("SELECT withdrawn FROM publications WHERE id=$1", &[&publication_id])
            .await.map_err(|_|api_internal())?;
        if withdrawn.is_none_or(|row| row.get::<_, bool>(0)) {
            return Err(conflict("publication_withdrawn", "The previous publication was withdrawn; confirm a new share"));
        }
        return Ok((StatusCode::OK,Json(response)));
    }
    let project_id_for_lock: Uuid = tx.query_opt(
        "SELECT b.project_id FROM upload_sessions u JOIN share_bindings b ON b.id=u.binding_id WHERE u.id=$1",
        &[&upload_id],
    ).await.map_err(|_| api_internal())?.ok_or_else(denied)?.get(0);
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1)",
        &[&project_lock_key(project_id_for_lock)],
    )
    .await
    .map_err(|_| api_internal())?;
    let row=tx.query_opt(
        "SELECT u.user_id,u.device_id,u.source_key,u.generation,u.committed,b.project_id,b.state,b.generation,p.archived,m.role FROM upload_sessions u JOIN share_bindings b ON b.id=u.binding_id JOIN projects p ON p.id=b.project_id LEFT JOIN project_members m ON m.project_id=p.id AND m.user_id=u.user_id WHERE u.id=$1 AND u.expires_at>now() FOR UPDATE OF u,b",
        &[&upload_id],
    ).await.map_err(|_|api_internal())?.ok_or_else(denied)?;
    let owner: Uuid = row.get(0);
    let device: Uuid = row.get(1);
    let source_key: String = row.get(2);
    let generation: i64 = row.get(3);
    let committed: bool = row.get(4);
    let project_id: Uuid = row.get(5);
    let binding_state: String = row.get(6);
    let binding_generation: i64 = row.get(7);
    let archived: bool = row.get(8);
    let role: Option<String> = row.get(9);
    if owner != ident.user_id
        || Some(device) != ident.device_id
        || committed
        || binding_state != "active"
        || generation != binding_generation
        || archived
        || !matches!(role.as_deref(), Some("manager" | "member"))
    {
        return Err(denied());
    }
    // Credential reductions update user/device rows before their sessions.
    // Lock those rows in the same order before checking the project scope;
    // a multi-table FOR SHARE join lets PostgreSQL choose an opposite order
    // and can deadlock against a simultaneous revoke.
    let valid_user = tx
        .query_opt(
            "SELECT 1 FROM users WHERE id=$1 AND enabled AND NOT must_change_password FOR SHARE",
            &[&ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if valid_user.is_none() {
        return Err(denied());
    }
    let valid_device = tx
        .query_opt(
            "SELECT 1 FROM devices WHERE id=$1 AND user_id=$2 AND NOT revoked FOR SHARE",
            &[&device, &ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if valid_device.is_none() {
        return Err(denied());
    }
    let valid_session = tx.query_opt(
        "SELECT 1 FROM auth_sessions WHERE id=$1 AND user_id=$2 AND device_id=$3 AND expires_at>now() AND NOT revoked FOR SHARE",
        &[&ident.session_id, &ident.user_id, &device],
    ).await.map_err(|_| api_internal())?;
    if valid_session.is_none() {
        return Err(denied());
    }
    let valid_scope = tx.query_opt(
        "SELECT 1 FROM project_members m JOIN projects p ON p.id=m.project_id WHERE m.project_id=$1 AND m.user_id=$2 AND m.role IN ('manager','member') AND NOT p.archived FOR SHARE OF m,p",
        &[&project_id, &ident.user_id],
    ).await.map_err(|_| api_internal())?;
    if valid_scope.is_none() {
        return Err(denied());
    }
    let rows = tx
        .query(
            "SELECT object_hash FROM upload_objects WHERE upload_id=$1",
            &[&upload_id],
        )
        .await
        .map_err(|_| api_internal())?;
    let uploaded: HashSet<String> = rows.into_iter().map(|r| r.get(0)).collect();
    if uploaded != req.object_hashes.iter().cloned().collect() {
        return Err(conflict(
            "upload_incomplete",
            "Upload all revision objects before commit",
        ));
    }
    verify_staged_stream(
        &state.config.storage.objects,
        upload_id,
        &req.manifest.raw,
        false,
    )?;
    let parsed_bytes = verify_staged_stream(
        &state.config.storage.objects,
        upload_id,
        &req.manifest.parsed,
        true,
    )?;
    if agent_cospace_protocol::has_oversized_attachment(
        &parsed_bytes,
        state.config.storage.max_attachment_bytes,
    )
    .map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_parsed",
            "Parsed stream is invalid",
        )
    })? {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "attachment_too_large",
            "Attachment exceeds the configured company limit",
        ));
    }
    let search_text = search_text_from_parsed(&parsed_bytes)?;
    for hash in &req.object_hashes {
        publish_object(&state.config.storage.objects, upload_id, hash)?;
    }
    // The active-publication index cannot serialize two transactions that both
    // observe no row yet. Lock the logical source before selecting/inserting it.
    let source_lock_hash =
        Sha256::digest(format!("publication:{project_id}:{owner}:{source_key}").as_bytes());
    let source_lock = i64::from_be_bytes(source_lock_hash[..8].try_into().unwrap());
    tx.query_one("SELECT pg_advisory_xact_lock($1)", &[&source_lock])
        .await
        .map_err(|_| api_internal())?;
    let existing=tx.query_opt("SELECT id,latest_source_seq FROM publications WHERE project_id=$1 AND publisher_user_id=$2 AND source_key=$3 AND NOT withdrawn FOR UPDATE", &[&project_id,&owner,&source_key]).await.map_err(|_|api_internal())?;
    let first_publication = existing.is_none();
    let publication_id = if let Some(row) = existing {
        let current: i64 = row.get(1);
        if req.source_seq <= current {
            return Err(conflict(
                "revision_conflict",
                "A newer or equal source revision is already published",
            ));
        }
        row.get::<_, Uuid>(0)
    } else {
        let withdrawn_before=tx.query_opt("SELECT 1 FROM publications WHERE project_id=$1 AND publisher_user_id=$2 AND source_key=$3 AND withdrawn LIMIT 1", &[&project_id,&owner,&source_key]).await.map_err(|_|api_internal())?;
        if withdrawn_before.is_some() && !req.reshare_confirmed {
            return Err(conflict(
                "withdrawn_source",
                "Explicitly confirm sharing this withdrawn session again",
            ));
        }
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO publications(id,project_id,publisher_user_id,source_key) VALUES($1,$2,$3,$4)", &[&id,&project_id,&owner,&source_key]).await.map_err(|_|api_internal())?;
        id
    };
    let revision_id = Uuid::new_v4();
    let manifest_json = serde_json::to_string(&req.manifest).map_err(|_| api_internal())?;
    tx.execute("INSERT INTO publication_revisions(id,publication_id,source_revision_id,source_seq,title,manifest_json,search_text) VALUES($1,$2,$3,$4,$5,$6,$7)", &[&revision_id,&publication_id,&req.source_revision_id,&req.source_seq,&req.title,&manifest_json,&search_text]).await.map_err(|_|api_internal())?;
    for (ordinal, hash) in req.object_hashes.iter().enumerate() {
        tx.execute(
            "INSERT INTO publication_objects(revision_id,ordinal,object_hash) VALUES($1,$2,$3)",
            &[&revision_id, &(ordinal as i32), hash],
        )
        .await
        .map_err(|_| api_internal())?;
    }
    tx.execute(
        "UPDATE publications SET latest_revision_id=$1,latest_source_seq=$2 WHERE id=$3",
        &[&revision_id, &req.source_seq, &publication_id],
    )
    .await
    .map_err(|_| api_internal())?;
    tx.execute(
        "UPDATE upload_sessions SET committed=TRUE WHERE id=$1",
        &[&upload_id],
    )
    .await
    .map_err(|_| api_internal())?;
    let response = CommitResponse {
        publication_id: publication_id.to_string(),
        revision_id: revision_id.to_string(),
        source_seq: req.source_seq,
    };
    let response_json = serde_json::to_string(&response).map_err(|_| api_internal())?;
    tx.execute("INSERT INTO event_receipts(event_id,user_id,request_hash,response_json) VALUES($1,$2,$3,$4)", &[&event_id,&owner,&request_hash,&response_json]).await.map_err(|_|api_internal())?;
    // Serialize event inserts with commit order. A cursor can then advance
    // past committed events without losing an earlier uncommitted sequence.
    tx.query_one("SELECT pg_advisory_xact_lock(624709216)", &[])
        .await
        .map_err(|_| api_internal())?;
    tx.execute("INSERT INTO sync_events(project_id,publication_id,revision_id,kind) VALUES($1,$2,$3,'publication_committed')", &[&project_id,&publication_id,&revision_id]).await.map_err(|_|api_internal())?;
    if first_publication {
        tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id) VALUES($1,$2,$3,$4,'publication.create',$5)", &[&Uuid::new_v4(),&owner,&project_id,&event_id,&publication_id.to_string()]).await.map_err(|_|api_internal())?;
    }
    tx.commit().await.map_err(|_| api_internal())?;
    Ok((StatusCode::CREATED, Json(response)))
}

pub(super) async fn list_publications(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
    Query(page): Query<PublicationPage>,
) -> Result<Json<Vec<PublicationView>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = Uuid::parse_str(&project_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_id",
            "Invalid project identifier",
        )
    })?;
    let member = state
        .db
        .query_opt(
            "SELECT 1 FROM project_members WHERE project_id=$1 AND user_id=$2",
            &[&project_id, &ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if member.is_none() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "project_access_denied",
            "Project access is required",
        ));
    }
    let limit = page.limit.unwrap_or(100).clamp(1, 500);
    let offset = page.offset.unwrap_or(0);
    if !(0..=1_000_000).contains(&offset) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_offset",
            "Invalid page offset",
        ));
    }
    let rows=state.db.query(
        "SELECT p.id,p.project_id,p.publisher_user_id,p.source_key,r.id,r.title FROM publications p JOIN project_members m ON m.project_id=p.project_id AND m.user_id=$2 JOIN publication_revisions r ON r.id=p.latest_revision_id WHERE p.project_id=$1 AND NOT p.withdrawn ORDER BY p.created_at DESC,p.id DESC LIMIT $3 OFFSET $4",
        &[&project_id,&ident.user_id,&limit,&offset],
    ).await.map_err(|_|api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|r| PublicationView {
                id: r.get::<_, Uuid>(0).to_string(),
                project_id: r.get::<_, Uuid>(1).to_string(),
                publisher_user_id: r.get::<_, Uuid>(2).to_string(),
                source_key: r.get(3),
                latest_revision_id: r.get::<_, Uuid>(4).to_string(),
                title: r.get(5),
                object_hashes: Vec::new(),
                manifest: None,
            })
            .collect(),
    ))
}

pub(super) async fn get_publication(
    State(state): State<AppState>,
    AxumPath(publication_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<PublicationView>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let publication_id = Uuid::parse_str(&publication_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_publication_id",
            "Invalid publication identifier",
        )
    })?;
    let row=state.db.query_opt(
        "SELECT p.id,p.project_id,p.publisher_user_id,p.source_key,r.id,r.title,r.manifest_json FROM publications p JOIN project_members m ON m.project_id=p.project_id JOIN publication_revisions r ON r.id=p.latest_revision_id WHERE p.id=$1 AND m.user_id=$2 AND NOT p.withdrawn",
        &[&publication_id,&ident.user_id],
    ).await.map_err(|_|api_internal())?.ok_or(ApiError(StatusCode::NOT_FOUND,"publication_not_found","Publication not found or access denied"))?;
    let revision_id: Uuid = row.get(4);
    let objects = state
        .db
        .query(
            "SELECT object_hash FROM publication_objects WHERE revision_id=$1 ORDER BY ordinal",
            &[&revision_id],
        )
        .await
        .map_err(|_| api_internal())?;
    Ok(Json(PublicationView {
        id: row.get::<_, Uuid>(0).to_string(),
        project_id: row.get::<_, Uuid>(1).to_string(),
        publisher_user_id: row.get::<_, Uuid>(2).to_string(),
        source_key: row.get(3),
        latest_revision_id: revision_id.to_string(),
        title: row.get(5),
        object_hashes: objects.into_iter().map(|r| r.get(0)).collect(),
        manifest: Some(serde_json::from_str(&row.get::<_, String>(6)).map_err(|_| api_internal())?),
    }))
}

pub(super) async fn event_receipt(
    State(state): State<AppState>,
    AxumPath(event_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<CommitResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let event_id = Uuid::parse_str(&event_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_event_id",
            "Invalid event identifier",
        )
    })?;
    let row = state
        .db
        .query_opt(
            "SELECT response_json FROM event_receipts WHERE event_id=$1 AND user_id=$2",
            &[&event_id, &ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "event_not_found",
            "Event not found",
        ))?;
    let response: CommitResponse =
        serde_json::from_str(&row.get::<_, String>(0)).map_err(|_| api_internal())?;
    Ok(Json(response))
}

pub(super) async fn list_revisions(
    State(state): State<AppState>,
    AxumPath(publication_id): AxumPath<String>,
    headers: HeaderMap,
    Query(page): Query<PublicationPage>,
) -> Result<Json<Vec<RevisionView>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let publication_id = Uuid::parse_str(&publication_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_publication_id",
            "Invalid publication identifier",
        )
    })?;
    let limit = page.limit.unwrap_or(100).clamp(1, 500);
    let offset = page.offset.unwrap_or(0);
    if !(0..=1_000_000).contains(&offset) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_offset",
            "Invalid page offset",
        ));
    }
    let visible = state.db.query_opt(
        "SELECT 1 FROM publications p JOIN project_members m ON m.project_id=p.project_id AND m.user_id=$2 WHERE p.id=$1 AND NOT p.withdrawn",
        &[&publication_id, &ident.user_id],
    ).await.map_err(|_| api_internal())?;
    if visible.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "publication_not_found",
            "Publication not found or access denied",
        ));
    }
    let rows = state.db.query(
        "SELECT r.id,r.source_revision_id,r.source_seq,r.title,r.manifest_json,ARRAY(SELECT object_hash FROM publication_objects WHERE revision_id=r.id ORDER BY ordinal) FROM publication_revisions r JOIN publications p ON p.id=r.publication_id JOIN project_members m ON m.project_id=p.project_id AND m.user_id=$2 WHERE p.id=$1 AND NOT p.withdrawn ORDER BY r.source_seq DESC,r.id DESC LIMIT $3 OFFSET $4",
        &[&publication_id, &ident.user_id, &limit, &offset],
    ).await.map_err(|_| api_internal())?;
    let mut revisions = Vec::with_capacity(rows.len());
    for row in rows {
        revisions.push(RevisionView {
            revision_id: row.get::<_, Uuid>(0).to_string(),
            source_revision_id: row.get(1),
            source_seq: row.get(2),
            title: row.get(3),
            manifest: serde_json::from_str(&row.get::<_, String>(4)).map_err(|_| api_internal())?,
            object_hashes: row.get(5),
        });
    }
    Ok(Json(revisions))
}

pub(super) async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = Uuid::parse_str(&query.project_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_id",
            "Invalid project identifier",
        )
    })?;
    let term = query.q.trim();
    let limit = query.limit.unwrap_or(20);
    if term.is_empty() || term.len() > 200 || !(1..=100).contains(&limit) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_search",
            "Use a query of 1–200 bytes and a limit of 1–100",
        ));
    }
    let rows = state.db.query(
        "SELECT p.id,r.title,substring(r.search_text from GREATEST(strpos(lower(r.search_text),lower($3))-60,1) for 240) FROM publications p JOIN project_members m ON m.project_id=p.project_id AND m.user_id=$2 JOIN publication_revisions r ON r.id=p.latest_revision_id WHERE p.project_id=$1 AND NOT p.withdrawn AND (strpos(lower(r.search_text),lower($3))>0 OR strpos(lower(r.title),lower($3))>0) ORDER BY p.created_at DESC,p.id DESC LIMIT $4",
        &[&project_id,&ident.user_id,&term,&limit],
    ).await.map_err(|_|api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|row| SearchHit {
                publication_id: row.get::<_, Uuid>(0).to_string(),
                title: row.get(1),
                snippet: row.get(2),
            })
            .collect(),
    ))
}

pub(super) async fn search_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(query): Json<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    search(State(state), headers, Query(query)).await
}

pub(super) async fn get_object(
    State(state): State<AppState>,
    AxumPath((publication_id, hash)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<([(header::HeaderName, &'static str); 1], Bytes), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let publication_id = Uuid::parse_str(&publication_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_publication_id",
            "Invalid publication identifier",
        )
    })?;
    checked_hash(&hash)?;
    let allowed=state.db.query_opt(
        "SELECT 1 FROM publications p JOIN project_members m ON m.project_id=p.project_id JOIN publication_revisions r ON r.publication_id=p.id JOIN publication_objects o ON o.revision_id=r.id WHERE p.id=$1 AND m.user_id=$2 AND o.object_hash=$3 AND NOT p.withdrawn LIMIT 1",
        &[&publication_id,&ident.user_id,&hash],
    ).await.map_err(|_|api_internal())?;
    if allowed.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "object_not_found",
            "Object not found or access denied",
        ));
    }
    let path = object_path(&state.config.storage.objects, &hash);
    if !fs::symlink_metadata(&path)
        .map_err(|_| api_internal())?
        .file_type()
        .is_file()
    {
        return Err(api_internal());
    }
    let bytes = fs::read(&path).map_err(|_| api_internal())?;
    if format!("{:x}", Sha256::digest(&bytes)) != hash {
        return Err(api_internal());
    }
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream")],
        Bytes::from(bytes),
    ))
}

fn append_withdrawal_journal(
    state: &AppState,
    publication_id: Uuid,
    actor: Uuid,
    operation_id: Uuid,
) -> Result<(), ApiError> {
    let record = serde_json::json!({"server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,"publication_id":publication_id.to_string(),"actor_user_id":actor.to_string(),"operation_id":operation_id.to_string(),"action":"withdraw","recorded_at_ms":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_|api_internal())?.as_millis()});
    append_security_event(state, "withdrawals.jsonl", record)
}

pub(super) async fn withdraw_publication(
    State(state): State<AppState>,
    AxumPath(publication_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<WithdrawRequest>,
) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let publication_id = Uuid::parse_str(&publication_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_publication_id",
            "Invalid publication identifier",
        )
    })?;
    let operation_id = Uuid::parse_str(&req.operation_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_operation_id",
            "Invalid operation identifier",
        )
    })?;
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    let row=tx.query_opt(
        "SELECT p.publisher_user_id,p.withdrawn,p.project_id FROM publications p WHERE p.id=$1 FOR UPDATE OF p",
        &[&publication_id],
    ).await.map_err(|_|api_internal())?.ok_or(ApiError(StatusCode::NOT_FOUND,"publication_not_found","Publication not found or access denied"))?;
    let owner: Uuid = row.get(0);
    let withdrawn: bool = row.get(1);
    let project_id: Uuid = row.get(2);
    let authority=tx.query_opt("SELECT m.role FROM project_members m JOIN auth_sessions s ON s.user_id=m.user_id JOIN users u ON u.id=m.user_id JOIN devices d ON d.id=s.device_id WHERE m.project_id=$1 AND m.user_id=$2 AND s.id=$3 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND NOT d.revoked FOR SHARE OF m,s,u,d", &[&project_id,&ident.user_id,&ident.session_id]).await.map_err(|_|api_internal())?;
    let role = authority.map(|r| r.get::<_, String>(0));
    let may_withdraw = matches!(role.as_deref(), Some("manager"))
        || (owner == ident.user_id && matches!(role.as_deref(), Some("member")));
    if !may_withdraw {
        return Err(denied());
    }
    if withdrawn {
        return Ok(StatusCode::NO_CONTENT);
    }
    append_withdrawal_journal(&state, publication_id, ident.user_id, operation_id)?;
    tx.execute(
        "UPDATE publications SET withdrawn=TRUE WHERE id=$1",
        &[&publication_id],
    )
    .await
    .map_err(|_| api_internal())?;
    tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id) VALUES($1,$2,$3,$4,'publication.withdraw',$5)", &[&Uuid::new_v4(),&ident.user_id,&project_id,&operation_id,&publication_id.to_string()]).await.map_err(|_|api_internal())?;
    tx.query_one("SELECT pg_advisory_xact_lock(624709216)", &[])
        .await
        .map_err(|_| api_internal())?;
    tx.execute("INSERT INTO sync_events(project_id,publication_id,kind) VALUES($1,$2,'publication_withdrawn')", &[&project_id,&publication_id]).await.map_err(|_|api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(StatusCode::NO_CONTENT)
}
