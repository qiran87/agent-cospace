use super::{api_internal, connect, identity, ApiError, AppState};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Deserialize, schemars::JsonSchema)]
pub(super) struct PullQuery {
    cursor: Option<String>,
    limit: Option<i64>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct SyncEvent {
    project_id: String,
    publication_id: String,
    revision_id: Option<String>,
    kind: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(super) struct PullResponse {
    resync_required: bool,
    reason: Option<&'static str>,
    visible_scope_version: String,
    events: Vec<SyncEvent>,
    next_cursor: String,
    has_more: bool,
}

pub(super) async fn pull(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PullQuery>,
) -> Result<Json<PullResponse>, ApiError> {
    let ident = identity(&state, &headers, true).await?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let mut db = connect(&state.config).await.map_err(|_| api_internal())?;
    let tx = db.transaction().await.map_err(|_| api_internal())?;
    tx.batch_execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .await
        .map_err(|_| api_internal())?;
    // Hold membership and project rows through the event read. A permission
    // reduction therefore orders before or after this pull, never halfway.
    let scope_rows = tx.query(
        "SELECT p.id,m.role,p.archived,(SELECT count(*) FROM audit_events a WHERE a.project_id=p.id AND a.action IN ('member.add','member.remove','member.role_change','project.archive','project.unarchive')) FROM project_members m JOIN projects p ON p.id=m.project_id WHERE m.user_id=$1 ORDER BY p.id FOR SHARE OF p,m",
        &[&ident.user_id],
    ).await.map_err(|_| api_internal())?;
    let mut scope_hash = Sha256::new();
    for row in &scope_rows {
        let id: Uuid = row.get(0);
        let role: String = row.get(1);
        let archived: bool = row.get(2);
        let authorization_changes: i64 = row.get(3);
        scope_hash.update(id.as_bytes());
        scope_hash.update(role.as_bytes());
        scope_hash.update([u8::from(archived)]);
        scope_hash.update(authorization_changes.to_be_bytes());
    }
    let scope_version = format!("{:x}", scope_hash.finalize());
    let current_seq: i64 = tx
        .query_one("SELECT COALESCE(MAX(seq),0) FROM sync_events", &[])
        .await
        .map_err(|_| api_internal())?
        .get(0);
    let cursor_row = if let Some(cursor) = query.cursor.as_deref() {
        if let Ok(id) = Uuid::parse_str(cursor) {
            tx.query_opt("SELECT user_id,restore_epoch,scope_version,last_seq,issued_at>now()-interval '90 days' FROM sync_cursors WHERE id=$1", &[&id])
                .await.map_err(|_| api_internal())?
        } else {
            None
        }
    } else {
        None
    };
    let (resync_reason, previous_seq) = if let Some(row) = cursor_row {
        let user: Uuid = row.get(0);
        let epoch: String = row.get(1);
        let prior_scope: String = row.get(2);
        let seq: i64 = row.get(3);
        let fresh: bool = row.get(4);
        if user != ident.user_id {
            (Some("cursor_invalid"), 0)
        } else if !fresh {
            (Some("cursor_expired"), 0)
        } else if epoch != state.restore_epoch {
            (Some("restore_epoch_changed"), 0)
        } else if prior_scope != scope_version {
            (Some("visible_scope_changed"), 0)
        } else if seq > current_seq {
            (Some("cursor_invalid"), 0)
        } else {
            (None, seq)
        }
    } else {
        (
            Some(if query.cursor.is_some() {
                "cursor_invalid"
            } else {
                "initial_snapshot"
            }),
            0,
        )
    };
    let mut events = Vec::new();
    let mut has_more = false;
    let next_seq = if resync_reason.is_some() {
        current_seq
    } else {
        let rows = tx.query(
            "SELECT e.project_id,e.publication_id,e.revision_id,e.kind,e.seq FROM sync_events e JOIN project_members m ON m.project_id=e.project_id AND m.user_id=$2 WHERE e.seq>$1 ORDER BY e.seq LIMIT $3",
            &[&previous_seq,&ident.user_id,&(limit+1)],
        ).await.map_err(|_| api_internal())?;
        has_more = rows.len() as i64 > limit;
        for row in rows.into_iter().take(limit as usize) {
            events.push(SyncEvent {
                project_id: row.get::<_, Uuid>(0).to_string(),
                publication_id: row.get::<_, Uuid>(1).to_string(),
                revision_id: row.get::<_, Option<Uuid>>(2).map(|id| id.to_string()),
                kind: row.get(3),
            });
            // Keep the last returned position internal. Event sequence numbers
            // are never exposed to a user outside the event's project.
        }
        if has_more {
            let last = tx.query_one(
                "SELECT e.seq FROM sync_events e JOIN project_members m ON m.project_id=e.project_id AND m.user_id=$2 WHERE e.seq>$1 ORDER BY e.seq OFFSET $3 LIMIT 1",
                &[&previous_seq,&ident.user_id,&(limit-1)],
            ).await.map_err(|_| api_internal())?;
            last.get(0)
        } else {
            current_seq
        }
    };
    let next_cursor = Uuid::new_v4();
    tx.execute("INSERT INTO sync_cursors(id,user_id,restore_epoch,scope_version,last_seq) VALUES($1,$2,$3,$4,$5)",
        &[&next_cursor,&ident.user_id,&state.restore_epoch,&scope_version,&next_seq])
        .await.map_err(|_| api_internal())?;
    tx.commit().await.map_err(|_| api_internal())?;
    Ok(Json(PullResponse {
        resync_required: resync_reason.is_some(),
        reason: resync_reason,
        visible_scope_version: scope_version,
        events,
        next_cursor: next_cursor.to_string(),
        has_more,
    }))
}
