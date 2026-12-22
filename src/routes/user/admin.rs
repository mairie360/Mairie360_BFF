//! `/admin/*`: the administration of accounts, roles, groups, services, sessions, the second-factor policy and the
//! stolen-session alerts, relayed to Core API with the caller's session.
//!
//! Every route of the scope (unknown paths included) is `Cache-Control: no-store` and runs the administrator guard
//! ([`super::admin_guard::require_admin`]) before any validation. Reads are retried once on a transient failure and
//! keep Core's 400/401/403/404; writes are never replayed and also keep its 409. Read answers are reduced to the
//! contract's fields; most writes relay Core's answer as is (`forward`).

use actix_web::http::StatusCode;
use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::upstream::{
    as_caller, call_upstream, upstream_error, CallOptions, Upstream, UpstreamBytes, UpstreamCall,
};
use mairie360_bffs_lib::validation::RequestLocation;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::admin_guard::{require_admin, READ_STATUSES, WRITE_STATUSES};
use super::answer::{axios_data, forward, ok_whitelisted};
use super::validate::{
    integer, params, parse, path_id, query, single_issue, Field, Integer, Kind, StringCheck, Text,
};
use super::whitelist::{component, response_schema};
use super::{CORE_API, CORE_MAX_LIMIT, CORE_MAX_OFFSET};
use crate::body::JsonBody;

/// A town hall group never exceeds Core API's largest page.
const MAX_GROUP_MEMBERS: i64 = 500;

const ROLE_MODULES: &[&str] = &[
    "dashboard",
    "projects",
    "calendar",
    "messages",
    "training",
    "admin",
    "settings",
];
const GROUP_COLORS: &[&str] = &[
    "blue", "teal", "green", "orange", "purple", "pink", "neutral",
];
const ACCOUNT_STATUSES: &[&str] = &["active", "invited", "inactive", "suspended"];

// Stored labels are rendered by the fronts: `<` and `>` are refused, as Core API does.
const NO_MARKUP: StringCheck = (|text| !text.contains(['<', '>']), "Must not contain < or >");
const PHONE_NUMBER: StringCheck = (
    |text| {
        let digits = text.strip_prefix('+').unwrap_or(text);
        text.is_empty()
            || (!digits.is_empty()
                && digits.chars().all(|c| {
                    c.is_ascii_digit() || c.is_whitespace() || matches!(c, '.' | '(' | ')' | '-')
                }))
    },
    "Expected a phone number: digits, spaces, `.`, `-`, `(`, `)` and a leading `+`",
);
const COUNTRY: StringCheck = (
    |text| text.len() == 2 && text.bytes().all(|b| b.is_ascii_uppercase()),
    "Expected an ISO 3166-1 alpha-2 code",
);
const NO_SLASH: StringCheck = (
    |text| !text.contains(['/', '\\']),
    "Must not contain / or \\",
);
const NO_DOTS: StringCheck = (|text| !text.contains(".."), "Must not contain ..");

const fn text(trim: bool, min: Option<usize>, max: usize, checks: &'static [StringCheck]) -> Kind {
    Kind::Text(Text {
        trim,
        min,
        max: Some(max),
        email: false,
        uuid: false,
        checks,
    })
}

const ID: Kind = Kind::Integer(Integer {
    coerce: false,
    positive: true,
    min: None,
    max: None,
});
const LABEL_NAME: Kind = text(true, Some(1), 64, &[NO_MARKUP]);
const LABEL_DESCRIPTION: Kind = text(true, None, 2_000, &[NO_MARKUP]);
const PERSON_NAME: Kind = text(true, Some(1), 64, &[NO_MARKUP]);
const EMAIL: Kind = Kind::Text(Text {
    trim: true,
    min: None,
    max: Some(320),
    email: true,
    uuid: false,
    checks: &[],
});
const PHONE: Kind = text(false, None, 32, &[PHONE_NUMBER]);
const PHONE_COUNTRY: Kind = Kind::Text(Text {
    trim: false,
    min: None,
    max: None,
    email: false,
    uuid: false,
    checks: &[COUNTRY],
});
/// Minimum password length of Core API's policy (CNIL 2022).
const PASSWORD: Kind = text(false, Some(12), 255, &[]);
const SERVICE_NAME: Kind = text(true, Some(1), 64, &[NO_MARKUP, NO_SLASH, NO_DOTS]);
const MODULES: Kind = Kind::EnumList {
    values: ROLE_MODULES,
    max: 7,
};

const USER_ID: [Field; 1] = [Field::required("userId", path_id(None))];
const ROLE_ID: [Field; 1] = [Field::required("roleId", path_id(None))];
const GROUP_ID: [Field; 1] = [Field::required("groupId", path_id(None))];
const SERVICE_ID: [Field; 1] = [Field::required("serviceId", path_id(None))];
const USER_ROLE: [Field; 2] = [
    Field::required("userId", path_id(None)),
    Field::required("roleId", path_id(None)),
];
const GROUP_USER: [Field; 2] = [
    Field::required("groupId", path_id(None)),
    Field::required("userId", path_id(None)),
];
const USER_SESSION: [Field; 2] = [
    Field::required("userId", path_id(None)),
    Field::required(
        "sessionId",
        Kind::Text(Text {
            trim: false,
            min: None,
            max: None,
            email: false,
            uuid: true,
            checks: &[],
        }),
    ),
];

const USER_LIST_QUERY: [Field; 6] = [
    Field::optional("page", path_id(None)).or(1),
    Field::optional(
        "page_size",
        Kind::Integer(Integer {
            coerce: true,
            positive: false,
            min: Some(1),
            max: Some(20),
        }),
    )
    .or(20),
    Field::optional("search", text(true, None, 100, &[])),
    Field::optional("account_status", Kind::Enum(ACCOUNT_STATUSES)),
    Field::optional("role_id", path_id(None)),
    Field::optional("sort", Kind::Enum(&["name", "-name"])),
];
const CORE_PAGE_QUERY: [Field; 2] = [
    Field::optional(
        "limit",
        Kind::Integer(Integer {
            coerce: true,
            positive: false,
            min: Some(1),
            max: Some(CORE_MAX_LIMIT),
        }),
    ),
    Field::optional(
        "offset",
        Kind::Integer(Integer {
            coerce: true,
            positive: false,
            min: Some(0),
            max: Some(CORE_MAX_OFFSET),
        }),
    ),
];

const USER_CREATE: [Field; 7] = [
    Field::required("email", EMAIL),
    Field::required("first_name", PERSON_NAME),
    Field::required("last_name", PERSON_NAME),
    Field::required("password", PASSWORD),
    Field::optional("phone_number", PHONE).nullable(),
    Field::optional("phone_country", PHONE_COUNTRY).nullable(),
    // Not sent to Core's account creation: the BFF grants it right after (see `create_user`).
    Field::optional("role_id", ID),
];
// No password: an administrator never changes the password of an account.
const USER_PATCH: [Field; 5] = [
    Field::optional("email", EMAIL).nullable(),
    Field::optional("first_name", PERSON_NAME).nullable(),
    Field::optional("last_name", PERSON_NAME).nullable(),
    Field::optional("phone_number", PHONE).nullable(),
    Field::optional("phone_country", PHONE_COUNTRY).nullable(),
];
const USER_ROLE_BODY: [Field; 2] = [
    Field::required("role_id", ID),
    Field::optional("user_id", ID),
];
const ROLE_WRITE: [Field; 4] = [
    Field::required("name", LABEL_NAME),
    Field::required("description", LABEL_DESCRIPTION),
    Field::optional("can_be_deleted", Kind::Boolean).nullable(),
    Field::optional("modules", MODULES),
];
const ROLE_PATCH: [Field; 4] = [
    Field::optional("name", LABEL_NAME).nullable(),
    Field::optional("description", LABEL_DESCRIPTION).nullable(),
    Field::optional("can_be_deleted", Kind::Boolean).nullable(),
    Field::optional("modules", MODULES),
];
const GROUP_CREATE: [Field; 3] = [
    Field::required("name", LABEL_NAME),
    Field::required("description", LABEL_DESCRIPTION),
    Field::optional("color", Kind::Enum(GROUP_COLORS)).nullable(),
];
const GROUP_PATCH: [Field; 3] = [
    Field::optional("name", LABEL_NAME),
    Field::optional("description", LABEL_DESCRIPTION),
    Field::optional("color", Kind::Enum(GROUP_COLORS)).nullable(),
];
const SERVICE_WRITE: [Field; 1] = [Field::required("name", SERVICE_NAME)];
const USER_SERVICE: [Field; 1] = [Field::required("service_id", ID).nullable()];
const GROUP_USER_BODY: [Field; 2] = [
    Field::required("user_id", ID),
    Field::optional("group_id", ID),
];
const SESSION_REVOKE: [Field; 1] = [Field::required(
    "refresh_token",
    text(false, Some(1), 512, &[]),
)];
const TWO_FACTOR_POLICY: [Field; 4] = [
    Field::required("required", Kind::Boolean),
    Field::required("totp_allowed", Kind::Boolean),
    Field::required("passkey_allowed", Kind::Boolean),
    Field::required("backup_codes_allowed", Kind::Boolean),
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/admin")
            .route("/users", web::get().to(list_users))
            .route("/users", web::post().to(create_user))
            .route("/users/{userId}", web::patch().to(patch_user))
            .route("/users/{userId}", web::delete().to(delete_user))
            .route("/users/{userId}/2fa", web::delete().to(reset_two_factor))
            .route("/users/{userId}/sessions", web::get().to(user_sessions))
            .route(
                "/users/{userId}/sessions",
                web::delete().to(revoke_user_sessions),
            )
            .route(
                "/users/{userId}/sessions/{sessionId}",
                web::delete().to(revoke_user_session),
            )
            .route("/users/{userId}/suspend", web::post().to(suspend_user))
            .route(
                "/users/{userId}/reactivate",
                web::post().to(reactivate_user),
            )
            .route("/users/{userId}/roles", web::post().to(add_user_role))
            .route(
                "/users/{userId}/roles/{roleId}",
                web::delete().to(delete_user_role),
            )
            .route("/users/{userId}/service", web::put().to(set_user_service))
            .route(
                "/users/{userId}/connection-logs",
                web::get().to(connection_logs),
            )
            .route("/services", web::get().to(list_services))
            .route("/services", web::post().to(create_service))
            .route("/services/{serviceId}", web::patch().to(rename_service))
            .route("/services/{serviceId}", web::delete().to(delete_service))
            .route("/roles", web::get().to(list_roles))
            .route("/roles", web::post().to(create_role))
            .route("/roles/{roleId}", web::put().to(replace_role))
            .route("/roles/{roleId}", web::patch().to(patch_role))
            .route("/roles/{roleId}", web::delete().to(delete_role))
            .route("/groups", web::get().to(list_groups))
            .route("/groups", web::post().to(create_group))
            .route("/groups/{groupId}", web::get().to(get_group))
            .route("/groups/{groupId}", web::patch().to(patch_group))
            .route("/groups/{groupId}", web::delete().to(delete_group))
            .route("/groups/{groupId}/users", web::get().to(group_members))
            .route("/groups/{groupId}/users", web::post().to(add_group_member))
            .route(
                "/groups/{groupId}/users/{userId}",
                web::delete().to(remove_group_member),
            )
            .route("/sessions", web::get().to(active_sessions))
            .route("/sessions/history", web::get().to(sessions_history))
            .route("/sessions/revoke", web::post().to(revoke_session))
            .route("/two-factor-policy", web::get().to(get_two_factor_policy))
            .route("/two-factor-policy", web::put().to(put_two_factor_policy))
            .route("/security-alerts", web::get().to(security_alerts))
            .wrap(from_fn(require_admin))
            .wrap(from_fn(no_store)),
    );
}

// --- request parsing ------------------------------------------------------------------------------------------------

fn path_params(req: &HttpRequest, fields: &[Field]) -> HttpResult<Map<String, Value>> {
    parse(RequestLocation::Params, Some(&params(req)), fields, false)
}

fn path_id_of(req: &HttpRequest, fields: &[Field], name: &str) -> HttpResult<i64> {
    Ok(integer(&path_params(req, fields)?, name))
}

fn body_of(body: Option<&Value>, fields: &[Field]) -> HttpResult<Map<String, Value>> {
    parse(RequestLocation::Body, body, fields, false)
}

/// A body of optional fields of which at least one must be sent (`null` counts).
fn partial_body_of(body: Option<&Value>, fields: &[Field]) -> HttpResult<Map<String, Value>> {
    let parsed = body_of(body, fields)?;
    if parsed.is_empty() {
        return Err(single_issue(
            RequestLocation::Body,
            "",
            "At least one field is required",
        ));
    }
    Ok(parsed)
}

/// `?limit=&offset=` of a Core list, forwarded as is; unknown parameters are refused.
fn core_page(req: &HttpRequest) -> HttpResult<Vec<(String, i64)>> {
    let page = parse(
        RequestLocation::Query,
        Some(&query(req)),
        &CORE_PAGE_QUERY,
        true,
    )?;
    Ok(["limit", "offset"]
        .into_iter()
        .filter(|name| page.contains_key(*name))
        .map(|name| (name.to_owned(), integer(&page, name)))
        .collect())
}

// --- Core calls -----------------------------------------------------------------------------------------------------

/// A retried Core read; READ_STATUSES relayed.
async fn read<F>(req: &HttpRequest, call: F) -> HttpResult<UpstreamBytes>
where
    F: Fn(&Upstream) -> UpstreamCall,
{
    let core = as_caller(CORE_API, req.headers())?;
    call_upstream(
        CORE_API,
        CallOptions::declared(&READ_STATUSES).with_retry(),
        || call(&core).send_bytes(),
    )
    .await
}

/// A Core write, sent once; `declared` relayed.
async fn write<F>(req: &HttpRequest, declared: &[u16], call: F) -> HttpResult<UpstreamBytes>
where
    F: FnOnce(&Upstream) -> UpstreamCall,
{
    let core = as_caller(CORE_API, req.headers())?;
    call(&core)
        .send_bytes()
        .await
        .map_err(|error| upstream_error(CORE_API, &error, declared))
}

/// The answer's body as JSON (`null` when empty).
fn data(answer: &UpstreamBytes) -> Value {
    axios_data(&answer.body).unwrap_or(Value::Null)
}

/// `{ <name>: <the answer's <name>> }`, the field left out when Core did not send it.
fn field_of(answer: &UpstreamBytes, name: &str) -> Value {
    let mut object = Map::new();
    if let Some(value) = data(answer).get(name) {
        object.insert(name.to_owned(), value.clone());
    }
    Value::Object(object)
}

fn no_content() -> HttpResult<HttpResponse> {
    Ok(HttpResponse::NoContent().finish())
}

// --- users ----------------------------------------------------------------------------------------------------------

async fn list_users(req: HttpRequest) -> HttpResult<HttpResponse> {
    let list = parse(
        RequestLocation::Query,
        Some(&query(&req)),
        &USER_LIST_QUERY,
        false,
    )?;
    let mut params: Vec<(&str, String)> = vec![
        ("page", integer(&list, "page").to_string()),
        ("page_size", integer(&list, "page_size").to_string()),
    ];
    for name in ["search", "account_status", "sort"] {
        if let Some(value) = list
            .get(name)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            params.push((name, value.to_owned()));
        }
    }
    if list.contains_key("role_id") {
        params.insert(
            params.len() - usize::from(list.contains_key("sort")),
            ("role_id", integer(&list, "role_id").to_string()),
        );
    }
    let answer = read(&req, |core| core.get("/api/v1/admin/users/").query(&params)).await?;
    ok_whitelisted(component("AdministrationUsersPage"), &data(&answer))
}

/// `POST /admin/users`: creates the account, then gives it the requested `role_id` (the BFF chains both Core calls).
///
/// The role is checked against Core's roles **before** the account exists, so an unknown role is a 400 that creates
/// nothing. Core already gave the new account the default role (Guest): asking for Guest again is a Core conflict
/// that is not one for the caller, so a 409 on the grant is answered by reading the account back. Once the account
/// exists the answer is always the 201 with its id: when the grant fails, `role_assigned` is `false` and `roles`
/// lists what the account holds, so the caller never retries the creation (which would be a real 409).
async fn create_user(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let mut body = body_of(body.as_ref(), &USER_CREATE)?;
    let role_id = body
        .contains_key("role_id")
        .then(|| integer(&body, "role_id"));
    body.remove("role_id");
    let role = match role_id {
        Some(role_id) => Some(known_role(&req, role_id).await?),
        None => None,
    };
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post("/api/v1/admin/users/").json(&body)
    })
    .await?;
    let (Some(role), Some(user_id)) = (role, data(&answer).get("id").and_then(Value::as_i64))
    else {
        return forward(&answer, None);
    };
    let assigned = grant_role(&req, user_id, role["id"].as_i64().unwrap_or_default()).await;
    let roles = if assigned {
        vec![role]
    } else {
        // Best effort: the account exists whatever this read says.
        current_roles(&req, user_id).await.unwrap_or_default()
    };
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::CREATED);
    Ok(HttpResponse::build(status).json(json!({
        "id": user_id,
        "roles": roles,
        "role_assigned": assigned,
    })))
}

/// `{ id, name }` of the role `role_id` of Core's roles, or the 400 of an unknown role.
async fn known_role(req: &HttpRequest, role_id: i64) -> HttpResult<Value> {
    let answer = read(req, |core| core.get("/api/v1/admin/roles/")).await?;
    data(&answer)
        .get("roles")
        .and_then(Value::as_array)
        .and_then(|roles| {
            roles
                .iter()
                .find(|role| role["id"].as_i64() == Some(role_id))
        })
        .map(role_summary)
        .ok_or_else(|| single_issue(RequestLocation::Body, "role_id", "Unknown role"))
}

fn role_summary(role: &Value) -> Value {
    json!({ "id": role["id"], "name": role["name"] })
}

/// The roles of the account, `None` when Core's read fails.
async fn current_roles(req: &HttpRequest, user_id: i64) -> Option<Vec<Value>> {
    let answer = read(req, |core| {
        core.get(&format!("/api/v1/admin/users/{user_id}/"))
    })
    .await
    .ok()?;
    let roles = data(&answer)
        .get("roles")?
        .as_array()?
        .iter()
        .map(role_summary)
        .collect();
    Some(roles)
}

/// Gives the account `role_id`; `true` when it holds it afterwards. A conflict means the account already has the
/// role (Core's default one) as long as the read-back says so.
async fn grant_role(req: &HttpRequest, user_id: i64, role_id: i64) -> bool {
    let grant = json!({ "role_id": role_id, "user_id": user_id });
    let outcome = write(req, &WRITE_STATUSES, |core| {
        core.post(&format!("/api/v1/admin/users/{user_id}/roles/"))
            .json(&grant)
    })
    .await;
    match outcome {
        Ok(_) => true,
        Err(error) => {
            let holds = error.status == 409
                && current_roles(req, user_id).await.is_some_and(|roles| {
                    roles
                        .iter()
                        .any(|role| role["id"].as_i64() == Some(role_id))
                });
            if !holds {
                tracing::warn!(
                    status = error.status,
                    "the account was created but its role was not set"
                );
            }
            holds
        }
    }
}

async fn patch_user(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let body = partial_body_of(body.as_ref(), &USER_PATCH)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.patch(&format!("/api/v1/admin/users/{user_id}/"))
            .json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn delete_user(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/users/{user_id}/"))
    })
    .await?;
    forward(&answer, None)
}

async fn reset_two_factor(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/users/{user_id}/2fa"))
    })
    .await?;
    no_content()
}

async fn user_sessions(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let answer = read(&req, |core| {
        core.get(&format!("/api/v1/admin/users/{user_id}/"))
    })
    .await?;
    ok_whitelisted(
        component("AdministrationUserSessions"),
        &field_of(&answer, "sessions"),
    )
}

async fn revoke_user_sessions(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/users/{user_id}/sessions"))
    })
    .await?;
    no_content()
}

async fn revoke_user_session(req: HttpRequest) -> HttpResult<HttpResponse> {
    let path = path_params(&req, &USER_SESSION)?;
    let user_id = integer(&path, "userId");
    let session_id = path["sessionId"].as_str().unwrap_or_default().to_owned();
    write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!(
            "/api/v1/admin/users/{user_id}/sessions/{session_id}"
        ))
    })
    .await?;
    no_content()
}

async fn suspend_user(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    write(&req, &WRITE_STATUSES, |core| {
        core.post(&format!("/api/v1/admin/users/{user_id}/suspend"))
    })
    .await?;
    no_content()
}

async fn reactivate_user(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    write(&req, &WRITE_STATUSES, |core| {
        core.post(&format!("/api/v1/admin/users/{user_id}/reactivate"))
    })
    .await?;
    no_content()
}

async fn add_user_role(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let body = body_of(body.as_ref(), &USER_ROLE_BODY)?;
    // Core trusts the user_id of the body, not the one of its path: it must name the path user.
    if body.contains_key("user_id") && integer(&body, "user_id") != user_id {
        return Err(single_issue(
            RequestLocation::Body,
            "user_id",
            "Must match the path userId",
        ));
    }
    let role = json!({ "role_id": body["role_id"], "user_id": user_id });
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post(&format!("/api/v1/admin/users/{user_id}/roles/"))
            .json(&role)
    })
    .await?;
    forward(&answer, None)
}

async fn delete_user_role(req: HttpRequest) -> HttpResult<HttpResponse> {
    let path = path_params(&req, &USER_ROLE)?;
    let (user_id, role_id) = (integer(&path, "userId"), integer(&path, "roleId"));
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/users/{user_id}/roles/{role_id}"))
    })
    .await?;
    forward(&answer, None)
}

async fn set_user_service(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let body = body_of(body.as_ref(), &USER_SERVICE)?;
    let answer = write(&req, &READ_STATUSES, |core| {
        core.put(&format!("/api/v1/admin/users/{user_id}/service"))
            .json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn connection_logs(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = path_id_of(&req, &USER_ID, "userId")?;
    let answer = read(&req, |core| {
        core.get(&format!("/api/v1/admin/users/{user_id}/connection-logs"))
    })
    .await?;
    ok_whitelisted(component("AdministrationConnectionLogs"), &data(&answer))
}

// --- services -------------------------------------------------------------------------------------------------------

async fn list_services(req: HttpRequest) -> HttpResult<HttpResponse> {
    let answer = read(&req, |core| core.get("/api/v1/admin/services/")).await?;
    forward(&answer, Some(component("AdministrationServices")))
}

async fn create_service(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = body_of(body.as_ref(), &SERVICE_WRITE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post("/api/v1/admin/services/").json(&body)
    })
    .await?;
    forward(&answer, Some(component("AdministrationService")))
}

async fn rename_service(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let service_id = path_id_of(&req, &SERVICE_ID, "serviceId")?;
    let body = body_of(body.as_ref(), &SERVICE_WRITE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.patch(&format!("/api/v1/admin/services/{service_id}"))
            .json(&body)
    })
    .await?;
    forward(&answer, Some(component("AdministrationService")))
}

async fn delete_service(req: HttpRequest) -> HttpResult<HttpResponse> {
    let service_id = path_id_of(&req, &SERVICE_ID, "serviceId")?;
    let answer = write(&req, &READ_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/services/{service_id}"))
    })
    .await?;
    forward(&answer, None)
}

// --- roles ----------------------------------------------------------------------------------------------------------

async fn list_roles(req: HttpRequest) -> HttpResult<HttpResponse> {
    let answer = read(&req, |core| core.get("/api/v1/admin/roles/")).await?;
    forward(&answer, Some(response_schema("get", "/admin/roles", 200)))
}

async fn create_role(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = body_of(body.as_ref(), &ROLE_WRITE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post("/api/v1/admin/roles/").json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn replace_role(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let role_id = path_id_of(&req, &ROLE_ID, "roleId")?;
    let body = body_of(body.as_ref(), &ROLE_WRITE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.put(&format!("/api/v1/admin/roles/{role_id}"))
            .json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn patch_role(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let role_id = path_id_of(&req, &ROLE_ID, "roleId")?;
    let body = partial_body_of(body.as_ref(), &ROLE_PATCH)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.patch(&format!("/api/v1/admin/roles/{role_id}"))
            .json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn delete_role(req: HttpRequest) -> HttpResult<HttpResponse> {
    let role_id = path_id_of(&req, &ROLE_ID, "roleId")?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/admin/roles/{role_id}"))
    })
    .await?;
    forward(&answer, None)
}

// --- groups ---------------------------------------------------------------------------------------------------------

async fn list_groups(req: HttpRequest) -> HttpResult<HttpResponse> {
    let page = core_page(&req)?;
    // Every group of the platform, a route Core API reserves to administrators: `/api/v1/groups/` answers only the
    // groups of the caller (MAIR-1508).
    let answer = read(&req, |core| core.get("/api/v1/admin/groups/").query(&page)).await?;
    forward(&answer, Some(response_schema("get", "/admin/groups", 200)))
}

async fn create_group(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = body_of(body.as_ref(), &GROUP_CREATE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post("/api/v1/groups/").json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn get_group(req: HttpRequest) -> HttpResult<HttpResponse> {
    let group_id = path_id_of(&req, &GROUP_ID, "groupId")?;
    let answer = read(&req, |core| {
        core.get(&format!("/api/v1/groups/{group_id}/"))
    })
    .await?;
    forward(
        &answer,
        Some(response_schema("get", "/admin/groups/{groupId}", 200)),
    )
}

async fn patch_group(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let group_id = path_id_of(&req, &GROUP_ID, "groupId")?;
    let body = partial_body_of(body.as_ref(), &GROUP_PATCH)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.patch(&format!("/api/v1/groups/{group_id}/"))
            .json(&body)
    })
    .await?;
    // Relayed as Core answers it (an empty answer is an empty string, as axios reads it).
    let group = axios_data(&answer.body).unwrap_or_else(|| Value::String(String::new()));
    Ok(HttpResponse::Ok().json(json!({ "group": group })))
}

async fn delete_group(req: HttpRequest) -> HttpResult<HttpResponse> {
    let group_id = path_id_of(&req, &GROUP_ID, "groupId")?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/groups/{group_id}/"))
    })
    .await?;
    forward(&answer, None)
}

async fn group_members(req: HttpRequest) -> HttpResult<HttpResponse> {
    let group_id = path_id_of(&req, &GROUP_ID, "groupId")?;
    // The administration list filtered by group carries the same fields as the global list.
    let answer = read(&req, |core| {
        core.get("/api/v1/admin/users/")
            .query(&[("group_id", group_id), ("page_size", MAX_GROUP_MEMBERS)])
    })
    .await?;
    ok_whitelisted(
        response_schema("get", "/admin/groups/{groupId}/users", 200),
        &field_of(&answer, "users"),
    )
}

#[derive(Deserialize)]
struct Members {
    users: Vec<Value>,
}

/// Whether `user_id` is a member of the group, read once (never retried: it precedes a write).
async fn is_member(req: &HttpRequest, group_id: i64, user_id: i64) -> HttpResult<bool> {
    let core = as_caller(CORE_API, req.headers())?;
    let members: Members = core
        .get(&format!("/api/v1/groups/{group_id}/users/"))
        .query(&[("limit", CORE_MAX_LIMIT)])
        .send_json()
        .await
        .map_err(|error| upstream_error(CORE_API, &error, &WRITE_STATUSES))?;
    #[allow(clippy::cast_precision_loss)]
    let wanted = user_id as f64;
    Ok(members
        .users
        .iter()
        .any(|member| member.as_f64() == Some(wanted)))
}

async fn add_group_member(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let group_id = path_id_of(&req, &GROUP_ID, "groupId")?;
    let body = body_of(body.as_ref(), &GROUP_USER_BODY)?;
    if body.contains_key("group_id") && integer(&body, "group_id") != group_id {
        return Err(single_issue(
            RequestLocation::Body,
            "group_id",
            "Must match the path groupId",
        ));
    }
    let user_id = integer(&body, "user_id");
    // A duplicate answers 200 `created: false` rather than Core's 409.
    if is_member(&req, group_id, user_id).await? {
        return Ok(HttpResponse::Ok().json(json!({ "created": false })));
    }
    let membership = json!({ "group_id": group_id, "user_id": user_id });
    write(&req, &WRITE_STATUSES, |core| {
        core.post(&format!("/api/v1/groups/{group_id}/users/"))
            .json(&membership)
    })
    .await?;
    Ok(HttpResponse::Created().json(json!({ "created": true })))
}

async fn remove_group_member(req: HttpRequest) -> HttpResult<HttpResponse> {
    let path = path_params(&req, &GROUP_USER)?;
    let (group_id, user_id) = (integer(&path, "groupId"), integer(&path, "userId"));
    if !is_member(&req, group_id, user_id).await? {
        return Err(HttpError::not_found("Unknown group member"));
    }
    write(&req, &WRITE_STATUSES, |core| {
        core.delete(&format!("/api/v1/groups/{group_id}/users/{user_id}/"))
    })
    .await?;
    no_content()
}

// --- sessions, policy, alerts ---------------------------------------------------------------------------------------

async fn active_sessions(req: HttpRequest) -> HttpResult<HttpResponse> {
    let answer = read(&req, |core| core.get("/api/v1/sessions/")).await?;
    forward(
        &answer,
        Some(response_schema("get", "/admin/sessions", 200)),
    )
}

async fn sessions_history(req: HttpRequest) -> HttpResult<HttpResponse> {
    let page = core_page(&req)?;
    let answer = read(&req, |core| {
        core.get("/api/v1/sessions/history").query(&page)
    })
    .await?;
    forward(
        &answer,
        Some(response_schema("get", "/admin/sessions/history", 200)),
    )
}

async fn revoke_session(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = body_of(body.as_ref(), &SESSION_REVOKE)?;
    let answer = write(&req, &WRITE_STATUSES, |core| {
        core.post("/api/v1/sessions/revoke").json(&body)
    })
    .await?;
    forward(&answer, None)
}

async fn get_two_factor_policy(req: HttpRequest) -> HttpResult<HttpResponse> {
    let answer = read(&req, |core| core.get("/api/v1/admin/two-factor-policy")).await?;
    ok_whitelisted(component("TwoFactorPolicy"), &data(&answer))
}

async fn put_two_factor_policy(
    req: HttpRequest,
    JsonBody(body): JsonBody,
) -> HttpResult<HttpResponse> {
    let body = parse(
        RequestLocation::Body,
        body.as_ref(),
        &TWO_FACTOR_POLICY,
        true,
    )?;
    let answer = write(&req, &READ_STATUSES, |core| {
        core.put("/api/v1/admin/two-factor-policy").json(&body)
    })
    .await?;
    ok_whitelisted(component("TwoFactorPolicy"), &data(&answer))
}

async fn security_alerts(req: HttpRequest) -> HttpResult<HttpResponse> {
    let answer = read(&req, |core| core.get("/api/v1/admin/security-alerts/")).await?;
    ok_whitelisted(component("AdministrationSecurityAlerts"), &data(&answer))
}
