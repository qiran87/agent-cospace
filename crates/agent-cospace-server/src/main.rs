use anyhow::{bail, Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::{
    extract::Request,
    extract::{DefaultBodyLimit, Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rand_core::OsRng;
use rand_core::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio_postgres::{Client, NoTls};

mod collab;
mod openapi;
mod recovery;
mod relocate_db;
mod sync;

const SCHEMA: &str = include_str!("../../../migrations/server/001_init.sql");
const MIGRATE_4_TO_5: &str = include_str!("../../../migrations/server/002_presence.sql");
const MIGRATE_5_TO_6: &str = include_str!("../../../migrations/server/003_refresh.sql");
const MIGRATE_6_TO_7: &str = include_str!("../../../migrations/server/004_audit_scope.sql");
const MIGRATE_7_TO_8: &str = include_str!("../../../migrations/server/005_sync_events.sql");
const BASELINE_CAPABILITIES: &[&str] = &[
    "project_sharing_v1",
    "immutable_revisions_v1",
    "publication_withdrawal_v1",
];

#[derive(Debug, Clone, Deserialize)]
struct Config {
    listen: String,
    database: DatabaseConfig,
    storage: StorageConfig,
}

#[derive(Debug, Clone, Deserialize)]
struct DatabaseConfig {
    host: String,
    port: u16,
    name: String,
    user: String,
    password_file: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
struct StorageConfig {
    objects: PathBuf,
    safety: PathBuf,
    #[serde(default = "default_min_free_bytes")]
    min_free_bytes: u64,
    #[serde(default = "default_max_object_bytes")]
    max_object_bytes: u64,
    #[serde(default = "default_max_attachment_bytes")]
    max_attachment_bytes: u64,
}

fn default_min_free_bytes() -> u64 {
    1024 * 1024 * 1024
}

fn default_max_object_bytes() -> u64 {
    32 * 1024 * 1024
}

fn default_max_attachment_bytes() -> u64 {
    20 * 1024 * 1024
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

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    db: Arc<Client>,
    server_instance_id: String,
    restore_epoch: String,
    objects: PathBuf,
    safety: PathBuf,
    recovery_isolated: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Info {
    server_version: &'static str,
    server_instance_id: String,
    restore_epoch: String,
    protocol_min: u32,
    protocol_max: u32,
    capabilities: &'static [&'static str],
    required_capabilities: &'static [&'static str],
    recovery_isolated: bool,
    recovery_gap: Option<String>,
    development_only: bool,
    limits: Limits,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Limits {
    max_object_bytes: u64,
    max_attachment_bytes: u64,
    max_metadata_bytes: u64,
    min_free_bytes: u64,
    sync_page_default: u32,
    sync_page_max: u32,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ApiFailure {
    code: &'static str,
    request_id: String,
    message: &'static str,
}

struct ApiError(StatusCode, &'static str, &'static str);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(ApiFailure {
                code: self.1,
                request_id: uuid::Uuid::new_v4().to_string(),
                message: self.2,
            }),
        )
            .into_response()
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LoginRequest {
    username: String,
    password: String,
    device_id: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct LoginResponse {
    access_token: String,
    refresh_token: String,
    expires_in_seconds: u32,
    must_change_password: bool,
    device_registered: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct MeResponse {
    user_id: String,
    device_id: String,
    company_role: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RefreshRequest {
    refresh_token: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RegisterDeviceRequest {
    label: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct HeartbeatRequest {
    sent_at_ms: i64,
}

#[derive(Serialize, schemars::JsonSchema)]
struct DeviceResponse {
    device_id: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct DeviceListItem {
    id: String,
    label: String,
    revoked: bool,
    online: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct PresenceSummary {
    registered_devices: i64,
    online_devices: i64,
    enabled_accounts: i64,
    devices: Vec<AdminDevicePresence>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct AdminDevicePresence {
    id: String,
    user_id: String,
    username: String,
    label: String,
    revoked: bool,
    online: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CreateProjectRequest {
    name: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ProjectResponse {
    id: String,
    name: String,
    role: String,
    archived: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ProjectPage {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CreateUserRequest {
    username: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct CreatedUserResponse {
    id: String,
    username: String,
    initial_password: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct UserPage {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct UserListItem {
    id: String,
    username: String,
    company_role: String,
    enabled: bool,
    must_change_password: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AddMemberRequest {
    username: String,
    role: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct MemberResponse {
    user_id: String,
    role: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct MemberListItem {
    user_id: String,
    username: String,
    role: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ChangeMemberRoleRequest {
    role: String,
    operation_id: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SecurityOperationRequest {
    operation_id: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ProjectStateResponse {
    id: String,
    archived: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SelfAuthorizeRequest {
    operation_id: String,
    reason: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct UserStateRequest {
    operation_id: String,
    enabled: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct UserStateResponse {
    id: String,
    enabled: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ResetUserPasswordRequest {
    operation_id: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ResetUserPasswordResponse {
    id: String,
    initial_password: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ProjectAuditItem {
    id: String,
    actor_user_id: Option<String>,
    action: String,
    object_id: String,
    details: Option<serde_json::Value>,
    created_at: String,
}

const MANAGER_AUTH_SQL: &str = "SELECT m.role FROM project_members m JOIN auth_sessions s ON s.user_id=m.user_id JOIN users u ON u.id=m.user_id JOIN devices d ON d.id=s.device_id WHERE m.project_id=$1 AND m.user_id=$2 AND s.id=$3 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND NOT d.revoked FOR SHARE OF m,s,u,d";
const ADMIN_AUTH_SQL: &str = "SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$1 AND s.user_id=$2 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND u.company_role='admin' AND NOT d.revoked FOR SHARE OF s,u,d";

struct Identity {
    user_id: uuid::Uuid,
    session_id: uuid::Uuid,
    must_change_password: bool,
    device_id: Option<uuid::Uuid>,
}

fn api_internal() -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        "storage_unavailable",
        "The service could not complete this request",
    )
}

fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn fresh_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn identity(
    state: &AppState,
    headers: &HeaderMap,
    require_device: bool,
) -> Result<Identity, ApiError> {
    let token = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "authentication_required",
            "Sign in to continue",
        ))?;
    let hash = token_hash(token);
    let row = state.db.query_opt(
        "SELECT s.id,u.id,u.must_change_password,s.device_id,COALESCE(d.revoked,FALSE) FROM auth_sessions s JOIN users u ON u.id=s.user_id LEFT JOIN devices d ON d.id=s.device_id WHERE s.token_hash=$1 AND s.expires_at>now() AND NOT s.revoked AND u.enabled",
        &[&hash],
    ).await.map_err(|_| api_internal())?.ok_or(ApiError(StatusCode::UNAUTHORIZED, "session_invalid", "Sign in again"))?;
    let device_id: Option<uuid::Uuid> = row.get(3);
    let revoked: bool = row.get(4);
    let ident = Identity {
        session_id: row.get(0),
        user_id: row.get(1),
        must_change_password: row.get(2),
        device_id,
    };
    if revoked {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "device_revoked",
            "This device was revoked",
        ));
    }
    if require_device && (ident.device_id.is_none() || ident.must_change_password) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "setup_required",
            "Change the initial password and register this device",
        ));
    }
    Ok(ident)
}

async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let invalid = || {
        ApiError(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Invalid username or password",
        )
    };
    let row = state
        .db
        .query_opt(
            "SELECT id,password_hash,must_change_password FROM users WHERE username=$1 AND enabled",
            &[&req.username],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or_else(invalid)?;
    let user_id: uuid::Uuid = row.get(0);
    let stored: String = row.get(1);
    let parsed = PasswordHash::new(&stored).map_err(|_| api_internal())?;
    argon2::Argon2::default()
        .verify_password(req.password.as_bytes(), &parsed)
        .map_err(|_| invalid())?;
    let must_change_password: bool = row.get(2);
    let mut device_id = None;
    if let Some(id) = req.device_id {
        let id = uuid::Uuid::parse_str(&id).map_err(|_| invalid())?;
        let owned = state
            .db
            .query_opt(
                "SELECT 1 FROM devices WHERE id=$1 AND user_id=$2 AND NOT revoked",
                &[&id, &user_id],
            )
            .await
            .map_err(|_| api_internal())?;
        if owned.is_none() {
            return Err(invalid());
        }
        device_id = Some(id);
    }
    let token = fresh_token();
    let refresh_token = fresh_token();
    let hash = token_hash(&token);
    let refresh_hash = token_hash(&refresh_token);
    state.db.execute("INSERT INTO auth_sessions(id,user_id,device_id,token_hash,expires_at,refresh_token_hash,refresh_expires_at) VALUES($1,$2,$3,$4,now()+interval '15 minutes',$5,now()+interval '30 days')", &[&uuid::Uuid::new_v4(),&user_id,&device_id,&hash,&refresh_hash]).await.map_err(|_| api_internal())?;
    Ok(Json(LoginResponse {
        access_token: token,
        refresh_token,
        expires_in_seconds: 900,
        must_change_password,
        device_registered: device_id.is_some(),
    }))
}

async fn refresh(
    State(state): State<AppState>,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    if req.refresh_token.len() != 64 || !req.refresh_token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "refresh_invalid",
            "Sign in again",
        ));
    }
    let old_hash = token_hash(&req.refresh_token);
    let access_token = fresh_token();
    let refresh_token = fresh_token();
    let access_hash = token_hash(&access_token);
    let refresh_hash = token_hash(&refresh_token);
    let row = state.db.query_opt(
        "UPDATE auth_sessions s SET token_hash=$2,expires_at=now()+interval '15 minutes',refresh_token_hash=$3,refresh_expires_at=now()+interval '30 days' FROM users u WHERE s.refresh_token_hash=$1 AND s.refresh_expires_at>now() AND NOT s.revoked AND u.id=s.user_id AND u.enabled AND (s.device_id IS NULL OR EXISTS(SELECT 1 FROM devices d WHERE d.id=s.device_id AND d.user_id=s.user_id AND NOT d.revoked)) RETURNING u.must_change_password,s.device_id",
        &[&old_hash,&access_hash,&refresh_hash],
    ).await.map_err(|_| api_internal())?.ok_or(ApiError(StatusCode::UNAUTHORIZED,"refresh_invalid","Sign in again"))?;
    let device_id: Option<uuid::Uuid> = row.get(1);
    Ok(Json(LoginResponse {
        access_token,
        refresh_token,
        expires_in_seconds: 900,
        must_change_password: row.get(0),
        device_registered: device_id.is_some(),
    }))
}

async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<MeResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let device_id = ident.device_id.ok_or(ApiError(
        StatusCode::FORBIDDEN,
        "device_required",
        "Register this device",
    ))?;
    let company_role: String = state
        .db
        .query_one(
            "SELECT company_role FROM users WHERE id=$1",
            &[&ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?
        .get(0);
    Ok(Json(MeResponse {
        user_id: ident.user_id.to_string(),
        device_id: device_id.to_string(),
        company_role,
    }))
}

async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordRequest>,
) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, false).await?;
    if req.new_password.len() < 12 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "weak_password",
            "Use at least 12 characters",
        ));
    }
    let row = state
        .db
        .query_one(
            "SELECT password_hash FROM users WHERE id=$1",
            &[&ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    let stored: String = row.get(0);
    let parsed = PasswordHash::new(&stored).map_err(|_| api_internal())?;
    argon2::Argon2::default()
        .verify_password(req.current_password.as_bytes(), &parsed)
        .map_err(|_| {
            ApiError(
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                "Current password is incorrect",
            )
        })?;
    let salt = SaltString::generate(&mut OsRng);
    let hash = argon2::Argon2::default()
        .hash_password(req.new_password.as_bytes(), &salt)
        .map_err(|_| api_internal())?
        .to_string();
    let operation_id = uuid::Uuid::new_v4();
    collab::append_security_event(
        &state,
        "credential-reductions.jsonl",
        serde_json::json!({
            "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
            "action":"credential.changed","user_id":ident.user_id.to_string(),
            "actor_user_id":ident.user_id.to_string(),"operation_id":operation_id.to_string(),
        }),
    )?;
    let updated = state.db.execute(
        "WITH changed AS (UPDATE users SET password_hash=$1,must_change_password=FALSE WHERE id=$2 AND password_hash=$3 RETURNING id) UPDATE auth_sessions SET revoked=TRUE WHERE user_id IN (SELECT id FROM changed)",
        &[&hash, &ident.user_id, &stored],
    ).await.map_err(|_| api_internal())?;
    if updated == 0 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "password_changed",
            "Sign in again",
        ));
    }
    state.db.execute("INSERT INTO audit_events(id,actor_user_id,request_id,action,object_id) VALUES($1,$2,$3,'credential.changed',$4)",
        &[&uuid::Uuid::new_v4(),&ident.user_id,&operation_id,&ident.user_id.to_string()]).await.map_err(|_| api_internal())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn register_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterDeviceRequest>,
) -> Result<Json<DeviceResponse>, ApiError> {
    let ident = identity(&state, &headers, false).await?;
    if req.label.trim().is_empty() || req.label.len() > 120 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_device_label",
            "Enter a device label",
        ));
    }
    let id = uuid::Uuid::new_v4();
    let updated = state.db.execute(
        "WITH new_device AS (INSERT INTO devices(id,user_id,label) SELECT $1,$2,$3 WHERE EXISTS (SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id WHERE s.id=$4 AND s.user_id=$2 AND NOT s.revoked AND s.expires_at>now() AND u.enabled) RETURNING id) UPDATE auth_sessions SET device_id=$1 WHERE id=$4 AND EXISTS (SELECT 1 FROM new_device)",
        &[&id, &ident.user_id, &req.label.trim(), &ident.session_id],
    ).await.map_err(|_| api_internal())?;
    if updated == 0 {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "session_invalid",
            "Sign in again",
        ));
    }
    Ok(Json(DeviceResponse {
        device_id: id.to_string(),
    }))
}

async fn list_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<DeviceListItem>>, ApiError> {
    let ident = identity(&state, &headers, false).await?;
    let rows = state.db.query("SELECT id,label,revoked,COALESCE(NOT revoked AND last_heartbeat_at>now()-interval '180 seconds',FALSE) FROM devices WHERE user_id=$1 ORDER BY created_at DESC LIMIT 100", &[&ident.user_id]).await.map_err(|_| api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|row| DeviceListItem {
                id: row.get::<_, uuid::Uuid>(0).to_string(),
                label: row.get(1),
                revoked: row.get(2),
                online: row.get(3),
            })
            .collect(),
    ))
}

async fn heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<HeartbeatRequest>,
) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| api_internal())?
        .as_millis() as i64;
    if now_ms.abs_diff(request.sent_at_ms) > 30_000 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "stale_heartbeat",
            "Send a fresh device heartbeat",
        ));
    }
    let device_id = ident.device_id.ok_or(ApiError(
        StatusCode::FORBIDDEN,
        "device_required",
        "Register this device",
    ))?;
    let changed = state.db.execute(
        "UPDATE devices d SET last_heartbeat_at=now() FROM auth_sessions s, users u WHERE d.id=$1 AND d.user_id=$2 AND NOT d.revoked AND s.id=$3 AND s.device_id=d.id AND s.user_id=d.user_id AND s.expires_at>now() AND NOT s.revoked AND u.id=d.user_id AND u.enabled AND NOT u.must_change_password",
        &[&device_id,&ident.user_id,&ident.session_id],
    ).await.map_err(|_| api_internal())?;
    if changed == 0 {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "session_invalid",
            "Sign in again",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_presence(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<PresenceSummary>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let admin = state.db.query_opt(
        "SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$1 AND s.user_id=$2 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND u.company_role='admin' AND NOT d.revoked",
        &[&ident.session_id,&ident.user_id],
    ).await.map_err(|_| api_internal())?;
    if admin.is_none() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    let counts = state.db.query_one(
        "SELECT (SELECT count(*) FROM devices), (SELECT count(*) FROM devices d JOIN users u ON u.id=d.user_id WHERE NOT d.revoked AND u.enabled AND d.last_heartbeat_at>now()-interval '180 seconds'), (SELECT count(*) FROM users WHERE enabled)",
        &[],
    ).await.map_err(|_| api_internal())?;
    let rows = state.db.query(
        "SELECT d.id,u.id,u.username,d.label,d.revoked,COALESCE(NOT d.revoked AND u.enabled AND d.last_heartbeat_at>now()-interval '180 seconds',FALSE) FROM devices d JOIN users u ON u.id=d.user_id ORDER BY d.created_at DESC LIMIT 1000",
        &[],
    ).await.map_err(|_| api_internal())?;
    Ok(Json(PresenceSummary {
        registered_devices: counts.get(0),
        online_devices: counts.get(1),
        enabled_accounts: counts.get(2),
        devices: rows
            .into_iter()
            .map(|r| AdminDevicePresence {
                id: r.get::<_, uuid::Uuid>(0).to_string(),
                user_id: r.get::<_, uuid::Uuid>(1).to_string(),
                username: r.get(2),
                label: r.get(3),
                revoked: r.get(4),
                online: r.get(5),
            })
            .collect(),
    }))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, false).await?;
    state
        .db
        .execute(
            "UPDATE auth_sessions SET revoked=TRUE WHERE id=$1",
            &[&ident.session_id],
        )
        .await
        .map_err(|_| api_internal())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_device(
    State(state): State<AppState>,
    AxumPath(device_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let device_id = uuid::Uuid::parse_str(&device_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_device_id",
            "Invalid device identifier",
        )
    })?;
    let target = state.db.query_opt("SELECT 1 FROM devices d JOIN users u ON u.id=$2 WHERE d.id=$1 AND (d.user_id=$2 OR (u.company_role='admin' AND u.enabled))", &[&device_id,&ident.user_id]).await.map_err(|_|api_internal())?;
    if target.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "device_not_found",
            "Device not found or access denied",
        ));
    }
    let operation_id = uuid::Uuid::new_v4();
    collab::append_security_event(
        &state,
        "credential-reductions.jsonl",
        serde_json::json!({
            "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
            "action":"device.revoke","device_id":device_id.to_string(),
            "actor_user_id":ident.user_id.to_string(),"operation_id":operation_id.to_string(),
        }),
    )?;
    let updated=state.db.query_opt(
        "WITH revoked_device AS (UPDATE devices SET revoked=TRUE WHERE id=$1 AND (user_id=$2 OR EXISTS(SELECT 1 FROM users WHERE id=$2 AND company_role='admin' AND enabled)) RETURNING id), revoked_sessions AS (UPDATE auth_sessions SET revoked=TRUE WHERE device_id IN (SELECT id FROM revoked_device) RETURNING id) INSERT INTO audit_events(id,actor_user_id,request_id,action,object_id) SELECT $4,$2,$3,'device.revoke',$1::text FROM revoked_device RETURNING object_id",
        &[&device_id,&ident.user_id,&operation_id,&uuid::Uuid::new_v4()],
    ).await.map_err(|_| api_internal())?;
    if updated.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "device_not_found",
            "Device not found or access denied",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn create_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<ProjectResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    if req.name.trim().is_empty() || req.name.len() > 120 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_name",
            "Enter a project name",
        ));
    }
    let id = uuid::Uuid::new_v4();
    let inserted = state.db.execute(
        "WITH new_project AS (INSERT INTO projects(id,name,created_by) SELECT $1,$2,$3 WHERE EXISTS (SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$4 AND s.user_id=$3 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND NOT d.revoked) RETURNING id), member AS (INSERT INTO project_members(project_id,user_id,role) SELECT id,$3,'manager' FROM new_project RETURNING project_id) INSERT INTO audit_events(id,actor_user_id,project_id,action,object_id) SELECT $5,$3,$1,'project.create',$1::text FROM member",
        &[&id, &req.name.trim(), &ident.user_id, &ident.session_id, &uuid::Uuid::new_v4()],
    ).await.map_err(|_| api_internal())?;
    if inserted == 0 {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "session_invalid",
            "Sign in again",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(ProjectResponse {
            id: id.to_string(),
            name: req.name.trim().to_owned(),
            role: "manager".to_owned(),
            archived: false,
        }),
    ))
}

async fn list_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<ProjectPage>,
) -> Result<Json<Vec<ProjectResponse>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let limit = page.limit.unwrap_or(100).clamp(1, 500);
    let offset = page.offset.unwrap_or(0);
    if !(0..=1_000_000).contains(&offset) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_offset",
            "Invalid page offset",
        ));
    }
    let rows = state.db.query(
        "SELECT p.id,p.name,m.role,p.archived FROM projects p JOIN project_members m ON m.project_id=p.id WHERE m.user_id=$1 ORDER BY p.created_at DESC,p.id DESC LIMIT $2 OFFSET $3",
        &[&ident.user_id,&limit,&offset],
    ).await.map_err(|_| api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|row| ProjectResponse {
                id: row.get::<_, uuid::Uuid>(0).to_string(),
                name: row.get(1),
                role: row.get(2),
                archived: row.get(3),
            })
            .collect(),
    ))
}

async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<CreatedUserResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let username = req.username.trim();
    if username.len() < 3
        || username.len() > 80
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_username",
            "Use 3–80 letters, digits, dots, dashes or underscores",
        ));
    }
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    let password: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let salt = SaltString::generate(&mut OsRng);
    let hash = argon2::Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| api_internal())?
        .to_string();
    let id = uuid::Uuid::new_v4();
    let audit_id = uuid::Uuid::new_v4();
    let row=state.db.query_opt(
        "WITH created AS (INSERT INTO users(id,username,password_hash,company_role) SELECT $1,$2,$3,'user' WHERE EXISTS (SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$4 AND s.user_id=$5 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND u.company_role='admin' AND NOT d.revoked) RETURNING id) INSERT INTO audit_events(id,actor_user_id,action,object_id) SELECT $6,$5,'user.create',$1::text FROM created RETURNING object_id",
        &[&id,&username,&hash,&ident.session_id,&ident.user_id,&audit_id],
    ).await.map_err(|error| {
        if error.code()==Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) { ApiError(StatusCode::CONFLICT,"username_taken","Choose another username") } else { api_internal() }
    })?;
    if row.is_none() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(CreatedUserResponse {
            id: id.to_string(),
            username: username.to_owned(),
            initial_password: password,
        }),
    ))
}

async fn list_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<UserPage>,
) -> Result<Json<Vec<UserListItem>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let admin = state.db.query_opt(
        "SELECT 1 FROM auth_sessions s JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE s.id=$1 AND s.user_id=$2 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND u.company_role='admin' AND NOT d.revoked",
        &[&ident.session_id, &ident.user_id],
    ).await.map_err(|_| api_internal())?;
    if admin.is_none() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    let offset = page.offset.unwrap_or(0);
    if !(0..=1_000_000).contains(&offset) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_offset",
            "Invalid page offset",
        ));
    }
    let limit = page.limit.unwrap_or(100).clamp(1, 500);
    let rows = state.db.query(
        "SELECT id,username,company_role,enabled,must_change_password FROM users ORDER BY created_at,id LIMIT $1 OFFSET $2",
        &[&limit, &offset],
    ).await.map_err(|_| api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|row| UserListItem {
                id: row.get::<_, uuid::Uuid>(0).to_string(),
                username: row.get(1),
                company_role: row.get(2),
                enabled: row.get(3),
                must_change_password: row.get(4),
            })
            .collect(),
    ))
}

async fn add_member(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<AddMemberRequest>,
) -> Result<(StatusCode, Json<MemberResponse>), ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = uuid::Uuid::parse_str(&project_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_id",
            "Invalid project identifier",
        )
    })?;
    if !["manager", "member", "viewer"].contains(&req.role.as_str()) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_role",
            "Choose manager, member or viewer",
        ));
    }
    let authority = state
        .db
        .query_opt(
            "SELECT m.role FROM project_members m WHERE m.project_id=$1 AND m.user_id=$2",
            &[&project_id, &ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    let Some(authority) = authority else {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "project_access_denied",
            "Project access is required",
        ));
    };
    let role: String = authority.get(0);
    if role != "manager" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "manager_required",
            "Project manager access is required",
        ));
    }
    let target = state
        .db
        .query_opt(
            "SELECT id FROM users WHERE username=$1 AND enabled",
            &[&req.username],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "user_not_found",
            "Ask a company administrator to create this account",
        ))?;
    let target_id: uuid::Uuid = target.get(0);
    let inserted=state.db.query_opt(
        "WITH member AS (INSERT INTO project_members(project_id,user_id,role) SELECT $1,$2,$3 WHERE EXISTS (SELECT 1 FROM project_members manager JOIN auth_sessions s ON s.user_id=manager.user_id JOIN users u ON u.id=s.user_id JOIN devices d ON d.id=s.device_id WHERE manager.project_id=$1 AND manager.user_id=$4 AND manager.role='manager' AND s.id=$5 AND s.expires_at>now() AND NOT s.revoked AND u.enabled AND NOT u.must_change_password AND NOT d.revoked) ON CONFLICT DO NOTHING RETURNING user_id) INSERT INTO audit_events(id,actor_user_id,project_id,action,object_id) SELECT $6,$4,$1,'member.add',$1::text FROM member RETURNING object_id",
        &[&project_id,&target_id,&req.role,&ident.user_id,&ident.session_id,&uuid::Uuid::new_v4()],
    ).await.map_err(|_|api_internal())?;
    if inserted.is_none() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "member_not_added",
            "Check project manager rights and whether the member already exists",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(MemberResponse {
            user_id: target_id.to_string(),
            role: req.role,
        }),
    ))
}

fn parse_project_id(id: &str) -> Result<uuid::Uuid, ApiError> {
    uuid::Uuid::parse_str(id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_project_id",
            "Invalid project identifier",
        )
    })
}

fn parse_operation_id(id: &str) -> Result<uuid::Uuid, ApiError> {
    uuid::Uuid::parse_str(id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_operation_id",
            "Invalid operation identifier",
        )
    })
}

async fn list_members(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<MemberListItem>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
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
    let rows = state.db.query(
        "SELECT u.id,u.username,m.role FROM project_members m JOIN users u ON u.id=m.user_id WHERE m.project_id=$1 ORDER BY u.username LIMIT 1000",
        &[&project_id],
    ).await.map_err(|_| api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|r| MemberListItem {
                user_id: r.get::<_, uuid::Uuid>(0).to_string(),
                username: r.get(1),
                role: r.get(2),
            })
            .collect(),
    ))
}

async fn change_member_role(
    State(state): State<AppState>,
    AxumPath((project_id, target_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<ChangeMemberRoleRequest>,
) -> Result<Json<MemberResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
    let target_id = uuid::Uuid::parse_str(&target_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_user_id",
            "Invalid user identifier",
        )
    })?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    if !["manager", "member", "viewer"].contains(&req.role.as_str()) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_role",
            "Choose manager, member or viewer",
        ));
    }
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1)",
        &[&collab::project_lock_key(project_id)],
    )
    .await
    .map_err(|_| api_internal())?;
    let actor = tx
        .query_opt(
            MANAGER_AUTH_SQL,
            &[&project_id, &ident.user_id, &ident.session_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if actor.as_ref().map(|r| r.get::<_, String>(0)).as_deref() != Some("manager") {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "manager_required",
            "Project manager access is required",
        ));
    }
    let target = tx
        .query_opt(
            "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2 FOR UPDATE",
            &[&project_id, &target_id],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "member_not_found",
            "Project member not found",
        ))?;
    let old_role: String = target.get(0);
    if old_role == req.role {
        return Ok(Json(MemberResponse {
            user_id: target_id.to_string(),
            role: old_role,
        }));
    }
    if old_role == "manager" && req.role != "manager" {
        let managers: i64 = tx
            .query_one(
                "SELECT count(*) FROM project_members WHERE project_id=$1 AND role='manager'",
                &[&project_id],
            )
            .await
            .map_err(|_| api_internal())?
            .get(0);
        if managers <= 1 {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "last_manager",
                "Assign another manager before changing this role",
            ));
        }
    }
    let reduction = (old_role == "manager" && req.role != "manager")
        || (old_role == "member" && req.role == "viewer");
    if reduction {
        collab::append_security_event(
            &state,
            "access-reductions.jsonl",
            serde_json::json!({
                "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
                "action":"member.role_reduced","project_id":project_id.to_string(),"user_id":target_id.to_string(),
                "old_role":old_role,"new_role":req.role,"actor_user_id":ident.user_id.to_string(),
                "operation_id":operation_id.to_string(),
            }),
        )?;
    }
    tx.execute(
        "UPDATE project_members SET role=$1 WHERE project_id=$2 AND user_id=$3",
        &[&req.role, &project_id, &target_id],
    )
    .await
    .map_err(|_| api_internal())?;
    if req.role == "viewer" {
        tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND user_id=$2 AND state='active'", &[&project_id,&target_id]).await.map_err(|_| api_internal())?;
    }
    tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id) VALUES($1,$2,$3,$4,'member.role_change',$5)", &[&uuid::Uuid::new_v4(),&ident.user_id,&project_id,&operation_id,&format!("{project_id}:{target_id}:{}",req.role)]).await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(MemberResponse {
        user_id: target_id.to_string(),
        role: req.role,
    }))
}

async fn remove_member(
    State(state): State<AppState>,
    AxumPath((project_id, target_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<SecurityOperationRequest>,
) -> Result<StatusCode, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
    let target_id = uuid::Uuid::parse_str(&target_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_user_id",
            "Invalid user identifier",
        )
    })?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1)",
        &[&collab::project_lock_key(project_id)],
    )
    .await
    .map_err(|_| api_internal())?;
    let actor = tx
        .query_opt(
            MANAGER_AUTH_SQL,
            &[&project_id, &ident.user_id, &ident.session_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if actor.as_ref().map(|r| r.get::<_, String>(0)).as_deref() != Some("manager") {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "manager_required",
            "Project manager access is required",
        ));
    }
    let target = tx
        .query_opt(
            "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2 FOR UPDATE",
            &[&project_id, &target_id],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "member_not_found",
            "Project member not found",
        ))?;
    let role: String = target.get(0);
    if role == "manager" {
        let managers: i64 = tx
            .query_one(
                "SELECT count(*) FROM project_members WHERE project_id=$1 AND role='manager'",
                &[&project_id],
            )
            .await
            .map_err(|_| api_internal())?
            .get(0);
        if managers <= 1 {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "last_manager",
                "Assign another manager before removing this member",
            ));
        }
    }
    collab::append_security_event(
        &state,
        "access-reductions.jsonl",
        serde_json::json!({
            "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
            "action":"member.remove","project_id":project_id.to_string(),"user_id":target_id.to_string(),
            "old_role":role,"actor_user_id":ident.user_id.to_string(),"operation_id":operation_id.to_string(),
        }),
    )?;
    tx.execute(
        "DELETE FROM project_members WHERE project_id=$1 AND user_id=$2",
        &[&project_id, &target_id],
    )
    .await
    .map_err(|_| api_internal())?;
    tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND user_id=$2 AND state='active'", &[&project_id,&target_id]).await.map_err(|_| api_internal())?;
    tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id) VALUES($1,$2,$3,$4,'member.remove',$5)", &[&uuid::Uuid::new_v4(),&ident.user_id,&project_id,&operation_id,&format!("{project_id}:{target_id}")]).await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_project_archived(
    state: AppState,
    project_id: String,
    headers: HeaderMap,
    req: SecurityOperationRequest,
    archived: bool,
) -> Result<Json<ProjectStateResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1)",
        &[&collab::project_lock_key(project_id)],
    )
    .await
    .map_err(|_| api_internal())?;
    let project = tx
        .query_opt(
            "SELECT archived FROM projects WHERE id=$1 FOR UPDATE",
            &[&project_id],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "project_not_found",
            "Project not found",
        ))?;
    let actor = tx
        .query_opt(
            MANAGER_AUTH_SQL,
            &[&project_id, &ident.user_id, &ident.session_id],
        )
        .await
        .map_err(|_| api_internal())?;
    if actor.as_ref().map(|r| r.get::<_, String>(0)).as_deref() != Some("manager") {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "manager_required",
            "Project manager access is required",
        ));
    }
    let current: bool = project.get(0);
    if current == archived {
        return Ok(Json(ProjectStateResponse {
            id: project_id.to_string(),
            archived,
        }));
    }
    if archived {
        collab::append_security_event(
            &state,
            "access-reductions.jsonl",
            serde_json::json!({
                "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
                "action":"project.archive","project_id":project_id.to_string(),"actor_user_id":ident.user_id.to_string(),
                "operation_id":operation_id.to_string(),
            }),
        )?;
    }
    tx.execute(
        "UPDATE projects SET archived=$1 WHERE id=$2",
        &[&archived, &project_id],
    )
    .await
    .map_err(|_| api_internal())?;
    if archived {
        tx.execute("UPDATE share_bindings SET state='paused',generation=generation+1 WHERE project_id=$1 AND state='active'", &[&project_id]).await.map_err(|_| api_internal())?;
    }
    tx.execute(
        "INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id) VALUES($1,$2,$3,$4,$5,$6)",
        &[
            &uuid::Uuid::new_v4(),
            &ident.user_id,
            &project_id,
            &operation_id,
            &(if archived {
                "project.archive"
            } else {
                "project.unarchive"
            }),
            &project_id.to_string(),
        ],
    )
    .await
    .map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(ProjectStateResponse {
        id: project_id.to_string(),
        archived,
    }))
}

async fn archive_project(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SecurityOperationRequest>,
) -> Result<Json<ProjectStateResponse>, ApiError> {
    set_project_archived(state, id, headers, req, true).await
}

async fn unarchive_project(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SecurityOperationRequest>,
) -> Result<Json<ProjectStateResponse>, ApiError> {
    set_project_archived(state, id, headers, req, false).await
}

async fn self_authorize_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SelfAuthorizeRequest>,
) -> Result<Json<MemberResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    let reason = req.reason.trim();
    if reason.len() < 10 || reason.len() > 500 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "reason_required",
            "Give a reason of 10–500 bytes",
        ));
    }
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1)",
        &[&collab::project_lock_key(project_id)],
    )
    .await
    .map_err(|_| api_internal())?;
    if tx
        .query_opt(ADMIN_AUTH_SQL, &[&ident.session_id, &ident.user_id])
        .await
        .map_err(|_| api_internal())?
        .is_none()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    if tx
        .query_opt(
            "SELECT 1 FROM projects WHERE id=$1 FOR SHARE",
            &[&project_id],
        )
        .await
        .map_err(|_| api_internal())?
        .is_none()
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "project_not_found",
            "Project not found",
        ));
    }
    if let Some(row) = tx.query_opt("SELECT actor_user_id,project_id,action,details_json FROM audit_events WHERE request_id=$1", &[&operation_id]).await.map_err(|_| api_internal())? {
        let prior: Option<String> = row.get(3);
        let prior_reason = prior.as_deref().and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok()).and_then(|v| v.get("reason").and_then(|x| x.as_str()).map(str::to_owned));
        if row.get::<_,Option<uuid::Uuid>>(0)==Some(ident.user_id)
            && row.get::<_,Option<uuid::Uuid>>(1)==Some(project_id)
            && row.get::<_,String>(2)=="admin.self_authorize"
            && prior_reason.as_deref()==Some(reason) {
            return Ok(Json(MemberResponse { user_id:ident.user_id.to_string(), role:"manager".to_owned() }));
        }
        return Err(ApiError(StatusCode::CONFLICT,"operation_conflict","Operation identifier was used for another request"));
    }
    let old = tx
        .query_opt(
            "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2 FOR UPDATE",
            &[&project_id, &ident.user_id],
        )
        .await
        .map_err(|_| api_internal())?;
    let old_role = old.map(|r| r.get::<_, String>(0));
    if old_role.as_deref() == Some("manager") {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "already_manager",
            "Already a project manager",
        ));
    }
    tx.execute("INSERT INTO project_members(project_id,user_id,role) VALUES($1,$2,'manager') ON CONFLICT(project_id,user_id) DO UPDATE SET role='manager'", &[&project_id,&ident.user_id]).await.map_err(|_| api_internal())?;
    let details = serde_json::json!({"reason":reason,"previous_role":old_role}).to_string();
    tx.execute("INSERT INTO audit_events(id,actor_user_id,project_id,request_id,action,object_id,details_json) VALUES($1,$2,$3,$4,'admin.self_authorize',$5,$6)", &[&uuid::Uuid::new_v4(),&ident.user_id,&project_id,&operation_id,&project_id.to_string(),&details]).await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(MemberResponse {
        user_id: ident.user_id.to_string(),
        role: "manager".to_owned(),
    }))
}

async fn list_project_audit(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<ProjectAuditItem>>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let project_id = parse_project_id(&project_id)?;
    if state
        .db
        .query_opt(
            MANAGER_AUTH_SQL,
            &[&project_id, &ident.user_id, &ident.session_id],
        )
        .await
        .map_err(|_| api_internal())?
        .as_ref()
        .map(|r| r.get::<_, String>(0))
        .as_deref()
        != Some("manager")
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "manager_required",
            "Project manager access is required",
        ));
    }
    let rows = state.db.query("SELECT id,actor_user_id,action,object_id,details_json,created_at::text FROM audit_events WHERE project_id=$1 ORDER BY created_at DESC,id DESC LIMIT 100", &[&project_id]).await.map_err(|_| api_internal())?;
    Ok(Json(
        rows.into_iter()
            .map(|r| {
                let details: Option<String> = r.get(4);
                ProjectAuditItem {
                    id: r.get::<_, uuid::Uuid>(0).to_string(),
                    actor_user_id: r.get::<_, Option<uuid::Uuid>>(1).map(|id| id.to_string()),
                    action: r.get(2),
                    object_id: r.get(3),
                    details: details.and_then(|v| serde_json::from_str(&v).ok()),
                    created_at: r.get(5),
                }
            })
            .collect(),
    ))
}

async fn reset_user_password(
    State(state): State<AppState>,
    AxumPath(target_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<ResetUserPasswordRequest>,
) -> Result<Json<ResetUserPasswordResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let target_id = uuid::Uuid::parse_str(&target_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_user_id",
            "Invalid user identifier",
        )
    })?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    let mut random = [0u8; 24];
    OsRng.fill_bytes(&mut random);
    let password: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let salt = SaltString::generate(&mut OsRng);
    let password_hash = argon2::Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| api_internal())?
        .to_string();
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one("SELECT pg_advisory_xact_lock(624709216)", &[])
        .await
        .map_err(|_| api_internal())?;
    if tx
        .query_opt(ADMIN_AUTH_SQL, &[&ident.session_id, &ident.user_id])
        .await
        .map_err(|_| api_internal())?
        .is_none()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    if tx
        .query_opt(
            "SELECT 1 FROM audit_events WHERE request_id=$1",
            &[&operation_id],
        )
        .await
        .map_err(|_| api_internal())?
        .is_some()
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "operation_conflict",
            "Password reset request was already used",
        ));
    }
    if tx
        .query_opt("SELECT 1 FROM users WHERE id=$1 FOR UPDATE", &[&target_id])
        .await
        .map_err(|_| api_internal())?
        .is_none()
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "user_not_found",
            "Account not found",
        ));
    }
    collab::append_security_event(
        &state,
        "credential-reductions.jsonl",
        serde_json::json!({
            "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
            "action":"credential.changed","user_id":target_id.to_string(),
            "actor_user_id":ident.user_id.to_string(),"operation_id":operation_id.to_string(),
        }),
    )?;
    tx.execute(
        "UPDATE users SET password_hash=$1,must_change_password=TRUE WHERE id=$2",
        &[&password_hash, &target_id],
    )
    .await
    .map_err(|_| api_internal())?;
    tx.execute(
        "UPDATE auth_sessions SET revoked=TRUE WHERE user_id=$1",
        &[&target_id],
    )
    .await
    .map_err(|_| api_internal())?;
    let reset_key = format!("credential_reset_required:{target_id}");
    tx.execute("DELETE FROM instance_metadata WHERE key=$1", &[&reset_key])
        .await
        .map_err(|_| api_internal())?;
    tx.execute("INSERT INTO audit_events(id,actor_user_id,request_id,action,object_id,details_json) VALUES($1,$2,$3,'credential.changed',$4,$5)",
        &[&uuid::Uuid::new_v4(),&ident.user_id,&operation_id,&target_id.to_string(),&serde_json::json!({"reset_by_admin":true}).to_string()])
        .await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(ResetUserPasswordResponse {
        id: target_id.to_string(),
        initial_password: password,
    }))
}

async fn set_user_state(
    State(state): State<AppState>,
    AxumPath(target_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UserStateRequest>,
) -> Result<Json<UserStateResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let target_id = uuid::Uuid::parse_str(&target_id).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid_user_id",
            "Invalid user identifier",
        )
    })?;
    let operation_id = parse_operation_id(&req.operation_id)?;
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.query_one("SELECT pg_advisory_xact_lock(624709216)", &[])
        .await
        .map_err(|_| api_internal())?;
    if tx
        .query_opt(ADMIN_AUTH_SQL, &[&ident.session_id, &ident.user_id])
        .await
        .map_err(|_| api_internal())?
        .is_none()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Company administrator access is required",
        ));
    }
    let action = if req.enabled {
        "user.enable"
    } else {
        "user.disable"
    };
    if let Some(row) = tx
        .query_opt(
            "SELECT actor_user_id,action,object_id FROM audit_events WHERE request_id=$1",
            &[&operation_id],
        )
        .await
        .map_err(|_| api_internal())?
    {
        if row.get::<_, Option<uuid::Uuid>>(0) == Some(ident.user_id)
            && row.get::<_, String>(1) == action
            && row.get::<_, String>(2) == target_id.to_string()
        {
            let current = tx
                .query_opt("SELECT enabled FROM users WHERE id=$1", &[&target_id])
                .await
                .map_err(|_| api_internal())?;
            if current
                .as_ref()
                .is_some_and(|r| r.get::<_, bool>(0) == req.enabled)
            {
                return Ok(Json(UserStateResponse {
                    id: target_id.to_string(),
                    enabled: req.enabled,
                }));
            }
        }
        return Err(ApiError(
            StatusCode::CONFLICT,
            "operation_conflict",
            "Operation was superseded or reused",
        ));
    }
    let target = tx
        .query_opt(
            "SELECT company_role,enabled FROM users WHERE id=$1 FOR UPDATE",
            &[&target_id],
        )
        .await
        .map_err(|_| api_internal())?
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "user_not_found",
            "Account not found",
        ))?;
    let role: String = target.get(0);
    let current: bool = target.get(1);
    if current == req.enabled {
        return Ok(Json(UserStateResponse {
            id: target_id.to_string(),
            enabled: current,
        }));
    }
    if req.enabled {
        let reset_key = format!("credential_reset_required:{target_id}");
        if tx
            .query_opt(
                "SELECT 1 FROM instance_metadata WHERE key=$1",
                &[&reset_key],
            )
            .await
            .map_err(|_| api_internal())?
            .is_some()
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "credential_reset_required",
                "Reset this account's password before enabling it",
            ));
        }
    }
    if !req.enabled && role == "admin" {
        let admins: i64 = tx
            .query_one(
                "SELECT count(*) FROM users WHERE company_role='admin' AND enabled",
                &[],
            )
            .await
            .map_err(|_| api_internal())?
            .get(0);
        if admins <= 1 {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "last_admin",
                "Create another company administrator before disabling this account",
            ));
        }
    }
    if !req.enabled {
        collab::append_security_event(
            &state,
            "access-reductions.jsonl",
            serde_json::json!({
                "server_instance_id":state.server_instance_id,"restore_epoch":state.restore_epoch,
                "action":"user.disable","user_id":target_id.to_string(),"actor_user_id":ident.user_id.to_string(),
                "operation_id":operation_id.to_string(),
            }),
        )?;
    }
    tx.execute(
        "UPDATE users SET enabled=$1 WHERE id=$2",
        &[&req.enabled, &target_id],
    )
    .await
    .map_err(|_| api_internal())?;
    if !req.enabled {
        tx.execute(
            "UPDATE auth_sessions SET revoked=TRUE WHERE user_id=$1",
            &[&target_id],
        )
        .await
        .map_err(|_| api_internal())?;
    }
    let details = serde_json::json!({"enabled":req.enabled}).to_string();
    tx.execute("INSERT INTO audit_events(id,actor_user_id,request_id,action,object_id,details_json) VALUES($1,$2,$3,$4,$5,$6)", &[&uuid::Uuid::new_v4(),&ident.user_id,&operation_id,&action,&target_id.to_string(),&details]).await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(UserStateResponse {
        id: target_id.to_string(),
        enabled: req.enabled,
    }))
}

fn read_config(path: &Path) -> Result<Config> {
    let data = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let config: Config = toml::from_str(&data)?;
    if config.database.name.is_empty() || config.database.user.is_empty() {
        bail!("database name and user are required");
    }
    if !(1..=1024 * 1024 * 1024).contains(&config.storage.max_object_bytes) {
        bail!("max_object_bytes must be between 1 byte and 1 GiB");
    }
    if config.storage.max_attachment_bytes > 1024 * 1024 * 1024 {
        bail!("max_attachment_bytes must not exceed 1 GiB");
    }
    Ok(config)
}

async fn connect(config: &Config) -> Result<Client> {
    if !["127.0.0.1", "::1", "localhost"].contains(&config.database.host.as_str()) {
        bail!("remote PostgreSQL requires verified TLS; this development server only permits loopback");
    }
    let password = read_secret(&config.database.password_file)?;
    let mut pg = tokio_postgres::Config::new();
    pg.host(&config.database.host)
        .port(config.database.port)
        .dbname(&config.database.name)
        .user(&config.database.user)
        .password(password);
    let (client, connection) = pg.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("PostgreSQL connection ended: {e}");
        }
    });
    Ok(client)
}

fn ensure_storage(config: &Config) -> Result<()> {
    for path in [&config.storage.objects, &config.storage.safety] {
        std::fs::create_dir_all(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let objects = config.storage.objects.canonicalize()?;
    let safety = config.storage.safety.canonicalize()?;
    if objects == safety || objects.starts_with(&safety) || safety.starts_with(&objects) {
        bail!("object and safety roots must be independent");
    }
    Ok(())
}

fn read_secret(path: &Path) -> Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        bail!("secret path must be a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            bail!("secret file permissions must be owner-only");
        }
    }
    let secret = std::fs::read_to_string(path)?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    if secret.is_empty() {
        bail!("secret file is empty");
    }
    Ok(secret)
}

async fn init(config: &Config, admin_user: &str, password_file: &Path) -> Result<()> {
    ensure_storage(config)?;
    let password = read_secret(password_file)?;
    if password.len() < 12 {
        bail!("initial admin password must have at least 12 characters");
    }
    let mut db = connect(config).await?;
    let tx = db.transaction().await?;
    let existing = tx.query_opt("SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE' LIMIT 1", &[]).await?;
    if existing.is_some() {
        bail!("target database is already initialized");
    }
    let marker = config.storage.objects.join("storage-instance.json");
    if marker.exists() {
        bail!("object root is already bound to an instance");
    }
    let instance_id = uuid::Uuid::new_v4().to_string();
    let epoch = uuid::Uuid::new_v4().to_string();
    let salt = SaltString::generate(&mut OsRng);
    let hash = argon2::Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("password hashing failed: {e}"))?
        .to_string();
    tx.batch_execute(SCHEMA).await?;
    tx.execute("INSERT INTO instance_metadata(key,value) VALUES('server_instance_id',$1),('restore_epoch',$2),('schema_version','8')", &[&instance_id, &epoch]).await?;
    let user_id = uuid::Uuid::new_v4();
    tx.execute(
        "INSERT INTO users(id,username,password_hash,company_role) VALUES($1,$2,$3,'admin')",
        &[&user_id, &admin_user, &hash],
    )
    .await?;
    tx.execute("INSERT INTO audit_events(id,actor_user_id,action,object_id) VALUES($1,$2,'instance.init',$3)", &[&uuid::Uuid::new_v4(), &user_id, &instance_id]).await?;
    let marker_data = serde_json::json!({"server_instance_id": instance_id, "layout_version": 1});
    let marker_tmp = config.storage.objects.join("storage-instance.json.tmp");
    std::fs::write(&marker_tmp, serde_json::to_vec(&marker_data)?)?;
    std::fs::rename(&marker_tmp, &marker)?;
    collab::initialize_recovery_coverage(&config.storage.safety, &instance_id)?;
    tx.commit().await?;
    println!("initialized instance {instance_id}");
    Ok(())
}

async fn migrate(config: &Config) -> Result<()> {
    relocate_db::check_guard(config)?;
    let mut db = connect(config).await?;
    let locked: bool = db
        .query_one("SELECT pg_try_advisory_lock(624709215)", &[])
        .await?
        .get(0);
    if !locked {
        bail!("stop the running server before migrating");
    }
    let result = async {
        let row = db.query_one(
            "SELECT (SELECT value FROM instance_metadata WHERE key='server_instance_id'),(SELECT value FROM instance_metadata WHERE key='schema_version')",
            &[],
        ).await?;
        let instance_id: String = row.get(0);
        let version: String = row.get(1);
        let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(config.storage.objects.join("storage-instance.json"))?)?;
        if marker.get("server_instance_id").and_then(|v| v.as_str()) != Some(&instance_id) {
            bail!("object root belongs to another instance");
        }
        if !config.storage.safety.is_dir() {
            bail!("safety root is missing");
        }
        match version.as_str() {
            "8" => { println!("schema already at version 8"); Ok(()) }
            "4" | "5" | "6" | "7" => {
                let tx = db.transaction().await?;
                if version == "4" {
                    tx.batch_execute(MIGRATE_4_TO_5).await?;
                }
                if version == "4" || version == "5" {
                    tx.batch_execute(MIGRATE_5_TO_6).await?;
                }
                if version != "7" {
                    tx.batch_execute(MIGRATE_6_TO_7).await?;
                }
                tx.batch_execute(MIGRATE_7_TO_8).await?;
                let updated: String = tx.query_one("SELECT value FROM instance_metadata WHERE key='schema_version'", &[]).await?.get(0);
                if updated != "8" { bail!("schema migration did not advance version"); }
                tx.commit().await?;
                println!("migrated schema {version} to 8");
                Ok(())
            }
            _ => bail!("unsupported schema version {version}"),
        }
    }.await;
    let _ = db
        .query_one("SELECT pg_advisory_unlock(624709215)", &[])
        .await;
    result
}

async fn checked_state(config: &Config, acquire_writer_lease: bool) -> Result<AppState> {
    relocate_db::check_guard(config)?;
    let db = connect(config).await?;
    let has_metadata: bool = db
        .query_one(
            "SELECT to_regclass('public.instance_metadata') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if !has_metadata {
        bail!("target PostgreSQL database has no Agent CoSpace instance metadata");
    }
    let id: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='server_instance_id'",
            &[],
        )
        .await?
        .get(0);
    let epoch: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='restore_epoch'",
            &[],
        )
        .await?
        .get(0);
    let version: String = db
        .query_one(
            "SELECT value FROM instance_metadata WHERE key='schema_version'",
            &[],
        )
        .await?
        .get(0);
    if version != "8" {
        bail!("unsupported schema version {version}");
    }
    let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(
        config.storage.objects.join("storage-instance.json"),
    )?)?;
    if marker.get("server_instance_id").and_then(|v| v.as_str()) != Some(&id) {
        bail!("object root belongs to another instance");
    }
    if !config.storage.safety.is_dir() {
        bail!("safety root is missing");
    }
    let recovery_isolated = recovery::is_isolated(&db, &config.storage.safety).await?;
    if !recovery_isolated {
        collab::verify_recovery_coverage(&config.storage.safety, &id)?;
        verify_withdrawal_journal(&db, &config.storage.safety, &id).await?;
        verify_access_reduction_journal(&db, &config.storage.safety, &id).await?;
        recovery::verify_credential_journal(&db, &config.storage.safety, &id).await?;
    }
    if acquire_writer_lease {
        let locked: bool = db
            .query_one("SELECT pg_try_advisory_lock(624709215)", &[])
            .await?
            .get(0);
        if !locked {
            bail!("another server owns the database writer lease");
        }
    }
    Ok(AppState {
        config: Arc::new(config.clone()),
        db: Arc::new(db),
        server_instance_id: id,
        restore_epoch: epoch,
        objects: config.storage.objects.clone(),
        safety: config.storage.safety.clone(),
        recovery_isolated,
    })
}

/// Keep an old database snapshot from making a separately journaled
/// withdrawal readable again. This is a fail-closed startup check, not the
/// complete isolated restore/replay workflow: other access reductions and
/// journal coverage still need their own verification before release.
async fn verify_withdrawal_journal(db: &Client, safety: &Path, instance_id: &str) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let path = safety.join("recovery-journal/withdrawals.jsonl");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_file() {
        bail!("withdrawal recovery journal must be a regular file");
    }
    let file = std::fs::File::open(&path)?;
    for (line_number, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        let record: serde_json::Value = serde_json::from_str(&line)
            .with_context(|| format!("invalid withdrawal journal line {}", line_number + 1))?;
        if record.get("server_instance_id").and_then(|v| v.as_str()) != Some(instance_id)
            || record.get("action").and_then(|v| v.as_str()) != Some("withdraw")
        {
            bail!(
                "withdrawal journal identity or action mismatch at line {}",
                line_number + 1
            );
        }
        let publication_id = record
            .get("publication_id")
            .and_then(|v| v.as_str())
            .context("withdrawal journal publication ID missing")?;
        let publication_id = uuid::Uuid::parse_str(publication_id)?;
        let withdrawn = db
            .query_opt(
                "SELECT withdrawn FROM publications WHERE id=$1",
                &[&publication_id],
            )
            .await?;
        if withdrawn.is_some_and(|row| !row.get::<_, bool>(0)) {
            bail!("recovery isolation required: journaled withdrawal is absent from PostgreSQL at line {}", line_number + 1);
        }
    }
    Ok(())
}

async fn verify_access_reduction_journal(
    db: &Client,
    safety: &Path,
    instance_id: &str,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let path = safety.join("recovery-journal/access-reductions.jsonl");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_file() {
        bail!("access reduction recovery journal must be a regular file");
    }
    for (line_number, line) in BufReader::new(std::fs::File::open(path)?)
        .lines()
        .enumerate()
    {
        let record: serde_json::Value = serde_json::from_str(&line?).with_context(|| {
            format!("invalid access reduction journal line {}", line_number + 1)
        })?;
        if record.get("server_instance_id").and_then(|v| v.as_str()) != Some(instance_id) {
            bail!(
                "access reduction journal instance mismatch at line {}",
                line_number + 1
            );
        }
        let audit_action = match record.get("action").and_then(|v| v.as_str()) {
            Some("member.role_reduced") => "member.role_change",
            Some("member.remove") => "member.remove",
            Some("project.archive") => "project.archive",
            Some("user.disable") => "user.disable",
            _ => bail!(
                "unknown access reduction action at line {}",
                line_number + 1
            ),
        };
        let operation_id = record
            .get("operation_id")
            .and_then(|v| v.as_str())
            .context("access reduction operation ID missing")?;
        let operation_id = uuid::Uuid::parse_str(operation_id)?;
        let recorded = db
            .query_opt(
                "SELECT 1 FROM audit_events WHERE request_id=$1 AND action=$2 LIMIT 1",
                &[&operation_id, &audit_action],
            )
            .await?;
        if recorded.is_none() {
            bail!("recovery isolation required: journaled access reduction is absent from PostgreSQL at line {}", line_number + 1);
        }
    }
    Ok(())
}

async fn live() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn ready(State(state): State<AppState>) -> StatusCode {
    if state.recovery_isolated || !state.objects.is_dir() || !state.safety.is_dir() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if [&state.objects, &state.safety]
        .iter()
        .any(|root| !free_bytes(root).is_ok_and(|free| free >= state.config.storage.min_free_bytes))
    {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match state.db.query_one("SELECT 1", &[]).await {
        Ok(_) => StatusCode::NO_CONTENT,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn info(State(state): State<AppState>) -> Json<Info> {
    Json(Info {
        server_version: env!("CARGO_PKG_VERSION"),
        server_instance_id: state.server_instance_id,
        restore_epoch: state.restore_epoch,
        protocol_min: 0,
        protocol_max: 0,
        capabilities: BASELINE_CAPABILITIES,
        required_capabilities: BASELINE_CAPABILITIES,
        recovery_isolated: state.recovery_isolated,
        recovery_gap: state
            .recovery_isolated
            .then(|| "Safety replay is required on the server".into()),
        development_only: true,
        limits: Limits {
            max_object_bytes: state.config.storage.max_object_bytes,
            max_attachment_bytes: state.config.storage.max_attachment_bytes,
            max_metadata_bytes: 8 * 1024 * 1024,
            min_free_bytes: state.config.storage.min_free_bytes,
            sync_page_default: 100,
            sync_page_max: 500,
        },
    })
}

async fn recovery_gate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.recovery_isolated {
        return ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "restore_quarantined",
            "The server is isolated while recovery safety records are checked",
        )
        .into_response();
    }
    next.run(request).await
}

async fn serve(config: &Config) -> Result<()> {
    let state = checked_state(config, true).await?;
    let listen: SocketAddr = config.listen.parse()?;
    if !listen.ip().is_loopback() {
        bail!("non-loopback HTTP is not enabled until TLS proxy trust is implemented");
    }
    let protected = Router::new()
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/change-password", post(change_password))
        .route("/api/v1/devices", get(list_devices).post(register_device))
        .route("/api/v1/devices/heartbeat", post(heartbeat))
        .route("/api/v1/presence", post(heartbeat))
        .route("/api/v1/devices/{id}/revoke", post(revoke_device))
        .route("/api/v1/admin/presence", get(admin_presence))
        .route("/api/v1/admin/devices", get(admin_presence))
        .route("/api/v1/projects", get(list_projects).post(create_project))
        .route("/api/v1/admin/users", get(list_users).post(create_user))
        .route(
            "/api/v1/admin/users/{id}/reset-password",
            post(reset_user_password),
        )
        .route("/api/v1/admin/users/{id}/state", post(set_user_state))
        .route(
            "/api/v1/admin/projects/{id}/self-authorize",
            post(self_authorize_project),
        )
        .route("/api/v1/projects/{id}/members", post(add_member))
        .route("/api/v1/projects/{id}/members", get(list_members))
        .route("/api/v1/projects/{id}/audit", get(list_project_audit))
        .route(
            "/api/v1/projects/{id}/members/{user_id}",
            axum::routing::put(change_member_role).delete(remove_member),
        )
        .route("/api/v1/projects/{id}/archive", post(archive_project))
        .route("/api/v1/projects/{id}/unarchive", post(unarchive_project))
        .route("/api/v1/bindings", post(collab::create_binding))
        .route("/api/v1/bindings/{id}", get(collab::binding_status))
        .route(
            "/api/v1/bindings/{id}/transition",
            post(collab::transition_binding),
        )
        .route("/api/v1/uploads", post(collab::create_upload))
        .route(
            "/api/v1/uploads/{id}/objects/{hash}",
            axum::routing::put(collab::put_object).layer(DefaultBodyLimit::max(
                state.config.storage.max_object_bytes as usize,
            )),
        )
        .route(
            "/api/v1/publications/commit",
            post(collab::commit_publication),
        )
        .route(
            "/api/v1/projects/{id}/publications",
            get(collab::list_publications),
        )
        .route("/api/v1/publications/{id}", get(collab::get_publication))
        .route(
            "/api/v1/publications/{id}/revisions",
            get(collab::list_revisions),
        )
        .route(
            "/api/v1/events/{event_id}/receipt",
            get(collab::event_receipt),
        )
        .route(
            "/api/v1/search",
            get(collab::search).post(collab::search_post),
        )
        .route("/api/v1/sync/pull", get(sync::pull))
        .route(
            "/api/v1/publications/{id}/objects/{hash}",
            get(collab::get_object),
        )
        .route(
            "/api/v1/publications/{id}/withdraw",
            post(collab::withdraw_publication),
        )
        .layer(middleware::from_fn_with_state(state.clone(), recovery_gate));
    let app = Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .route("/api/v1/info", get(info))
        .merge(protected)
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.as_slice() {
        [_, command] if command == "print-openapi-dev" => {
            println!("{}", serde_json::to_string_pretty(&openapi::document())?);
            Ok(())
        }
        [_, command, flag, path, admin_flag, admin, password_flag, password_file]
            if command == "init" && flag == "--config" && admin_flag == "--admin-user" && password_flag == "--admin-password-file" => {
                init(&read_config(Path::new(path))?, admin, Path::new(password_file)).await
            }
        [_, command, flag, path] if flag == "--config" && command == "serve" => serve(&read_config(Path::new(path))?).await,
        [_, command, flag, pointer] if flag == "--active-config" && command == "serve" => {
            let selected = relocate_db::selected_config(Path::new(pointer))?;
            serve(&read_config(&selected)?).await
        }
        [_, command, flag, path] if flag == "--config" && command == "doctor" => {
            let state = checked_state(&read_config(Path::new(path))?, false).await?;
            if state.recovery_isolated { bail!("recovery isolation required: run recovery-status and replay the safety journal"); }
            println!("ready"); Ok(())
        }
        [_, command, flag, pointer] if flag == "--active-config" && command == "doctor" => {
            let selected = relocate_db::selected_config(Path::new(pointer))?;
            let state = checked_state(&read_config(&selected)?, false).await?;
            if state.recovery_isolated { bail!("recovery isolation required"); }
            println!("ready"); Ok(())
        }
        [_, command, flag, path] if flag == "--config" && command == "migrate" => {
            migrate(&read_config(Path::new(path))?).await
        }
        [_, command, flag, path, output_flag, output] if command == "backup" && flag == "--config" && output_flag == "--output" => {
            let config = read_config(Path::new(path))?;
            relocate_db::check_guard(&config)?;
            recovery::backup(&config, Path::new(output)).await
        }
        [_, command, from_flag, from, to_flag, to, active_flag, active, backup_flag, backup, admin_flag, admin, password_flag, password_file]
            if command == "relocate-db" && from_flag == "--from-config" && to_flag == "--to-config" && active_flag == "--active-config" && backup_flag == "--backup" && admin_flag == "--admin-user" && password_flag == "--admin-password-file" => {
                relocate_db::relocate(Path::new(from),Path::new(to),Path::new(active),Path::new(backup),admin,Path::new(password_file)).await
            }
        [_, command, from_flag, from, to_flag, to, active_flag, active]
            if command == "relocate-db-finalize" && from_flag == "--from-config" && to_flag == "--to-config" && active_flag == "--active-config" => {
                relocate_db::finalize(Path::new(from),Path::new(to),Path::new(active)).await
            }
        [_, command, flag, path, backup_flag, backup] if flag == "--config" && backup_flag == "--backup" => {
            let config = read_config(Path::new(path))?;
            match command.as_str() {
                "restore" => recovery::restore(&config, Path::new(backup)).await,
                "recovery-status" => recovery::report(&config, Path::new(backup)).await,
                "recovery-replay" => recovery::replay(&config, Path::new(backup)).await,
                "recovery-release" => recovery::release(&config, Path::new(backup)).await,
                _ => bail!("unknown recovery command"),
            }
        }
        [_, command, flag, path, admin_flag, admin, password_flag, password_file, confirmation]
            if command == "recovery-reset-admin" && flag == "--config" && admin_flag == "--admin-user" && password_flag == "--admin-password-file" && confirmation == "--confirm-isolated-reset" => {
                recovery::reset_admin(&read_config(Path::new(path))?, admin, Path::new(password_file)).await
            }
        _ => bail!("usage: agent-cospace-server print-openapi-dev; init|migrate|doctor|serve --config <file>; serve|doctor --active-config <pointer>; backup --config <file> --output <directory>; relocate-db --from-config <A> --to-config <B> --active-config <pointer> --backup <directory> --admin-user <name> --admin-password-file <file>; relocate-db-finalize --from-config <A> --to-config <B> --active-config <pointer>; restore|recovery-status|recovery-replay|recovery-release --config <file> --backup <directory>; recovery-reset-admin --config <file> --admin-user <name> --admin-password-file <file> --confirm-isolated-reset"),
    }
}
