//! Source-derived schema inventory for the development HTTP protocol.
//! This artifact deliberately advertises development-only status until the
//! complete V1 release and deployment gates have been exercised.

use super::*;
use schemars::{generate::SchemaSettings, JsonSchema};
use serde_json::{json, Map, Value};

type Generator = schemars::generate::SchemaGenerator;
type QueryField = (&'static str, &'static str, bool);

fn schema<T: JsonSchema>(generator: &mut Generator) -> Value {
    serde_json::to_value(generator.subschema_for::<T>()).expect("schema is serializable")
}

#[allow(clippy::too_many_arguments)]
fn add<Body: JsonSchema, Output: JsonSchema>(
    paths: &mut Map<String, Value>,
    generator: &mut Generator,
    method: &str,
    path: &str,
    operation_id: &str,
    has_body: bool,
    status: u16,
    has_output: bool,
    authenticated: bool,
    query: &[QueryField],
) {
    let mut parameters = Vec::new();
    for part in path.split('/') {
        if let Some(name) = part.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
            parameters.push(json!({
                "name": name,
                "in": "path",
                "required": true,
                "schema": {"type": "string"}
            }));
        }
    }
    for (name, kind, required) in query {
        parameters.push(json!({
            "name": name,
            "in": "query",
            "required": required,
            "schema": {"type": kind}
        }));
    }
    let success = if has_output {
        json!({"description":"Success","content":{"application/json":{"schema":schema::<Output>(generator)}}})
    } else {
        json!({"description":"Success"})
    };
    let mut operation = json!({
        "operationId": operation_id,
        "parameters": parameters,
        "responses": {
            status.to_string(): success,
            "default": {"description":"API failure","content":{"application/json":{"schema":{"$ref":"#/components/schemas/ApiFailure"}}}}
        }
    });
    if has_body {
        operation["requestBody"] = json!({
            "required": true,
            "content": {"application/json":{"schema":schema::<Body>(generator)}}
        });
    }
    if authenticated {
        operation["security"] = json!([{"bearerAuth":[]}]);
    }
    paths
        .entry(path.to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("path item")
        .insert(method.to_owned(), operation);
}

pub(super) fn document() -> Value {
    let mut generator = SchemaSettings::openapi3().into_generator();
    let _ = schema::<ApiFailure>(&mut generator);
    let mut paths = Map::new();
    macro_rules! route {
        ($method:literal, $path:literal, $id:literal, $body:ty, $output:ty, $has_body:expr, $status:expr, $has_output:expr, $auth:expr, $query:expr) => {
            add::<$body, $output>(
                &mut paths,
                &mut generator,
                $method,
                $path,
                $id,
                $has_body,
                $status,
                $has_output,
                $auth,
                $query,
            );
        };
    }
    route!(
        "get",
        "/health/live",
        "healthLive",
        (),
        (),
        false,
        200,
        false,
        false,
        &[]
    );
    route!(
        "get",
        "/health/ready",
        "healthReady",
        (),
        (),
        false,
        200,
        false,
        false,
        &[]
    );
    route!(
        "get",
        "/api/v1/info",
        "getInfo",
        (),
        Info,
        false,
        200,
        true,
        false,
        &[]
    );
    route!(
        "post",
        "/api/v1/auth/login",
        "login",
        LoginRequest,
        LoginResponse,
        true,
        200,
        true,
        false,
        &[]
    );
    route!(
        "post",
        "/api/v1/auth/refresh",
        "refresh",
        RefreshRequest,
        LoginResponse,
        true,
        200,
        true,
        false,
        &[]
    );
    route!(
        "get",
        "/api/v1/auth/me",
        "getMe",
        (),
        MeResponse,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/auth/logout",
        "logout",
        (),
        (),
        false,
        204,
        false,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/auth/change-password",
        "changePassword",
        ChangePasswordRequest,
        (),
        true,
        204,
        false,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/devices",
        "listDevices",
        (),
        Vec<DeviceListItem>,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/devices",
        "registerDevice",
        RegisterDeviceRequest,
        DeviceResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/devices/heartbeat",
        "deviceHeartbeat",
        HeartbeatRequest,
        (),
        true,
        204,
        false,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/presence",
        "presenceHeartbeat",
        HeartbeatRequest,
        (),
        true,
        204,
        false,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/devices/{id}/revoke",
        "revokeDevice",
        (),
        (),
        false,
        204,
        false,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/admin/presence",
        "adminPresence",
        (),
        PresenceSummary,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/admin/devices",
        "adminDevices",
        (),
        PresenceSummary,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/projects",
        "listProjects",
        (),
        Vec<ProjectResponse>,
        false,
        200,
        true,
        true,
        &[("limit", "integer", false), ("offset", "integer", false)]
    );
    route!(
        "post",
        "/api/v1/projects",
        "createProject",
        CreateProjectRequest,
        ProjectResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/admin/users",
        "listUsers",
        (),
        Vec<UserListItem>,
        false,
        200,
        true,
        true,
        &[("limit", "integer", false), ("offset", "integer", false)]
    );
    route!(
        "post",
        "/api/v1/admin/users",
        "createUser",
        CreateUserRequest,
        CreatedUserResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/admin/users/{id}/reset-password",
        "resetUserPassword",
        ResetUserPasswordRequest,
        ResetUserPasswordResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/admin/users/{id}/state",
        "setUserState",
        UserStateRequest,
        UserStateResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/admin/projects/{id}/self-authorize",
        "selfAuthorizeProject",
        SelfAuthorizeRequest,
        MemberResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/projects/{id}/members",
        "listMembers",
        (),
        Vec<MemberListItem>,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/projects/{id}/members",
        "addMember",
        AddMemberRequest,
        MemberResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "put",
        "/api/v1/projects/{id}/members/{user_id}",
        "changeMemberRole",
        ChangeMemberRoleRequest,
        MemberResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "delete",
        "/api/v1/projects/{id}/members/{user_id}",
        "removeMember",
        SecurityOperationRequest,
        (),
        true,
        204,
        false,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/projects/{id}/audit",
        "projectAudit",
        (),
        Vec<ProjectAuditItem>,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/projects/{id}/archive",
        "archiveProject",
        SecurityOperationRequest,
        ProjectStateResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/projects/{id}/unarchive",
        "unarchiveProject",
        SecurityOperationRequest,
        ProjectStateResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/bindings",
        "createBinding",
        collab::BindingRequest,
        collab::BindingResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/bindings/{id}",
        "getBinding",
        (),
        collab::BindingStatusResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/bindings/{id}/transition",
        "transitionBinding",
        collab::TransitionRequest,
        collab::TransitionResponse,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/uploads",
        "createUpload",
        collab::UploadRequest,
        collab::UploadResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "put",
        "/api/v1/uploads/{id}/objects/{hash}",
        "putObject",
        (),
        collab::ObjectResponse,
        false,
        201,
        true,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/publications/commit",
        "commitPublication",
        collab::CommitRequest,
        collab::CommitResponse,
        true,
        201,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/projects/{id}/publications",
        "listPublications",
        (),
        Vec<collab::PublicationView>,
        false,
        200,
        true,
        true,
        &[("limit", "integer", false), ("offset", "integer", false)]
    );
    route!(
        "get",
        "/api/v1/publications/{id}",
        "getPublication",
        (),
        collab::PublicationView,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/publications/{id}/revisions",
        "listRevisions",
        (),
        Vec<collab::RevisionView>,
        false,
        200,
        true,
        true,
        &[("limit", "integer", false), ("offset", "integer", false)]
    );
    route!(
        "get",
        "/api/v1/events/{event_id}/receipt",
        "eventReceipt",
        (),
        collab::CommitResponse,
        false,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/search",
        "search",
        (),
        Vec<collab::SearchHit>,
        false,
        200,
        true,
        true,
        &[
            ("project_id", "string", true),
            ("q", "string", true),
            ("limit", "integer", false)
        ]
    );
    route!(
        "post",
        "/api/v1/search",
        "searchPost",
        collab::SearchQuery,
        Vec<collab::SearchHit>,
        true,
        200,
        true,
        true,
        &[]
    );
    route!(
        "get",
        "/api/v1/sync/pull",
        "syncPull",
        (),
        sync::PullResponse,
        false,
        200,
        true,
        true,
        &[("cursor", "string", false), ("limit", "integer", false)]
    );
    route!(
        "get",
        "/api/v1/publications/{id}/objects/{hash}",
        "getObject",
        (),
        (),
        false,
        200,
        false,
        true,
        &[]
    );
    route!(
        "post",
        "/api/v1/publications/{id}/withdraw",
        "withdrawPublication",
        collab::WithdrawRequest,
        (),
        true,
        204,
        false,
        true,
        &[]
    );
    paths["/api/v1/uploads/{id}/objects/{hash}"]["put"]["requestBody"] = json!({
        "required": true,
        "content": {"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}
    });
    paths["/api/v1/publications/{id}/objects/{hash}"]["get"]["responses"]["200"] = json!({
        "description": "Authorized object bytes",
        "content": {"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}
    });
    let committed = paths["/api/v1/publications/commit"]["post"]["responses"]["201"].clone();
    paths["/api/v1/publications/commit"]["post"]["responses"]["200"] = committed;
    paths["/health/live"]["get"]["responses"] = json!({"200":{"description":"Process alive"}});
    paths["/health/ready"]["get"]["responses"] = json!({
        "200":{"description":"Ready"},
        "503":{"description":"Not ready"}
    });
    let definitions = generator.take_definitions(true);
    json!({
        "openapi": "3.0.4",
        "info": {
            "title": "Agent CoSpace development company API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Development protocol 0–0. This is not a released V1 compatibility promise."
        },
        "x-development-only": true,
        "paths": paths,
        "components": {
            "schemas": definitions,
            "securitySchemes": {"bearerAuth":{"type":"http","scheme":"bearer"}}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn committed_document_matches_types_and_router_paths() {
        let committed: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../openapi/agent-cospace-development.json"
        )))
        .unwrap();
        assert_eq!(
            committed,
            document(),
            "regenerate the development OpenAPI artifact"
        );
        let source = include_str!("main.rs");
        let router = source
            .split_once("let protected = Router::new()")
            .unwrap()
            .1
            .split_once("let listener =")
            .unwrap()
            .0;
        let routes = router
            .split(".route(")
            .skip(1)
            .filter_map(|item| {
                item.split_once('"')?
                    .1
                    .split_once('"')
                    .map(|(path, _)| path)
            })
            .filter(|path| path.starts_with("/api/v1/") || path.starts_with("/health/"))
            .collect::<BTreeSet<_>>();
        let documented = committed["paths"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            routes, documented,
            "router and OpenAPI path inventory differ"
        );
        let schemas = committed["components"]["schemas"].as_object().unwrap();
        fn assert_refs(value: &Value, schemas: &Map<String, Value>) {
            match value {
                Value::Object(map) => {
                    if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                        let name = reference.strip_prefix("#/components/schemas/").unwrap();
                        assert!(schemas.contains_key(name), "missing schema {name}");
                    }
                    for value in map.values() {
                        assert_refs(value, schemas);
                    }
                }
                Value::Array(items) => {
                    for value in items {
                        assert_refs(value, schemas);
                    }
                }
                _ => {}
            }
        }
        assert_refs(&committed, schemas);
    }
}
