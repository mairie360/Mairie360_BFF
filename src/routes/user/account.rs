//! `/user/*`: routes of the signed-in agent, relayed to Core API with the caller's session.
//!
//! - `GET /user/{userId}/about`: the public card of a user (never its role, groups or archiving);
//! - `POST /user/me/passkeys/options`, `POST /user/me/passkeys`, `PATCH /user/me/passkeys/{passkeyId}`: passkey
//!   creation and rename (Core's 503 when it has no WebAuthn relying party is kept on the creation);
//! - `POST /user/me/sessions/report`, `GET /user/me/security-alert`,
//!   `POST /user/me/security-alert/{alertId}/acknowledge`: stolen-session report and alert.
//!
//! The whole prefix is session-bound: `Cache-Control: no-store`, and 401 before any validation or upstream call, on
//! unknown `/user/*` paths too.

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::{
    as_caller, call_upstream, upstream_error, CallOptions, UpstreamError,
};
use mairie360_bffs_lib::validation::{validation_error, RequestLocation};
use serde_json::{json, Map, Value};

use super::answer::{axios_data, ok_whitelisted, truthy};
use super::validate::{integer, params, parse, path_id, Field, Kind, Text};
use super::whitelist::{component, whitelist};
use super::CORE_API;
use crate::body::JsonBody;

const LABEL: Kind = Kind::Text(Text {
    trim: false,
    min: Some(1),
    max: Some(100),
    email: false,
    uuid: false,
    checks: &[],
});
const USER_ID: [Field; 1] = [Field::required("userId", path_id(None))];
const PASSKEY_ID: [Field; 1] = [Field::required("passkeyId", path_id(Some(2_147_483_647)))];
const ALERT_ID: [Field; 1] = [Field::required(
    "alertId",
    path_id(Some(9_007_199_254_740_991)),
)];
const PASSKEY_REGISTER: [Field; 2] = [
    Field::required("label", LABEL),
    Field::required("credential", Kind::Record),
];
const PASSKEY_RENAME: [Field; 1] = [Field::required("label", LABEL)];
const REPORT: [Field; 3] = [
    Field::required("level", Kind::Enum(&["certain", "possible", "ip_change"])),
    Field::required("ip_address", Kind::IpAddress),
    Field::optional(
        "device_info",
        Kind::Text(Text {
            trim: false,
            min: None,
            max: Some(255),
            email: false,
            uuid: false,
            checks: &[],
        }),
    ),
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/user")
            .route("/{userId}/about", web::get().to(about))
            .route("/me/passkeys/options", web::post().to(passkey_options))
            .route("/me/passkeys", web::post().to(register_passkey))
            .route("/me/passkeys/{passkeyId}", web::patch().to(rename_passkey))
            .route("/me/sessions/report", web::post().to(report_session))
            .route("/me/security-alert", web::get().to(security_alert))
            .route(
                "/me/security-alert/{alertId}/acknowledge",
                web::post().to(acknowledge_alert),
            )
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    );
}

/// Core answers 503 when it has no WebAuthn relying party: kept, so the front falls back to the password.
fn passkeys_unavailable(error: &UpstreamError, declared: &[u16]) -> HttpError {
    if error.status() == Some(503) {
        HttpError::with_message(503, "Passkeys are not configured")
    } else {
        upstream_error(CORE_API, error, declared)
    }
}

async fn about(req: HttpRequest) -> HttpResult<HttpResponse> {
    let user_id = integer(
        &parse(
            RequestLocation::Params,
            Some(&params(&req)),
            &USER_ID,
            false,
        )?,
        "userId",
    );
    let core = as_caller(CORE_API, req.headers())?;
    let user: Value = call_upstream(
        CORE_API,
        CallOptions::declared(&[401, 404]).with_retry(),
        || core.get(&format!("/api/v1/user/{user_id}/")).send_json(),
    )
    .await?;
    // Only the public fields: role, groups and archiving stay internal.
    let mut card = Map::new();
    for field in ["email", "first_name", "last_name"] {
        if let Some(value) = user.get(field) {
            card.insert(field.to_owned(), value.clone());
        }
    }
    card.insert(
        "phone".to_owned(),
        user.get("phone").cloned().unwrap_or(Value::Null),
    );
    if let Some(status) = user.get("status") {
        card.insert("status".to_owned(), status.clone());
    }
    Ok(HttpResponse::Ok().json(card))
}

async fn passkey_options(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    // The proof that the agent owns the account (current password or second-factor code), as Settings asks it.
    let proof = crate::routes::settings::schemas::passkey_reverification(body.as_ref())
        .map_err(|check| validation_error(RequestLocation::Body, &check.issues))?;
    let core = as_caller(CORE_API, req.headers())?;
    let answer = core
        .post("/api/v1/user/me/passkeys/options/")
        .json(&Value::Object(proof))
        .send_bytes()
        .await
        .map_err(|error| passkeys_unavailable(&error, &[400, 401, 403, 422, 429]))?;
    // A Core answer without `options` is a 502, not an empty 200 the Login screen cannot use.
    ok_whitelisted(
        component("PasskeyRegisterOptionsResponse"),
        &axios_data(&answer.body).unwrap_or(Value::Null),
    )
}

async fn register_passkey(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = parse(
        RequestLocation::Body,
        body.as_ref(),
        &PASSKEY_REGISTER,
        false,
    )?;
    let core = as_caller(CORE_API, req.headers())?;
    let answer = core
        .post("/api/v1/user/me/passkeys/")
        .json(&body)
        .send_bytes()
        .await
        .map_err(|error| passkeys_unavailable(&error, &[400, 401, 403, 409, 429]))?;
    let stored = whitelist(
        component("PasskeyResponse"),
        &axios_data(&answer.body).unwrap_or(Value::Null),
    )?;
    Ok(HttpResponse::Created().json(stored))
}

async fn rename_passkey(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let passkey_id = integer(
        &parse(
            RequestLocation::Params,
            Some(&params(&req)),
            &PASSKEY_ID,
            false,
        )?,
        "passkeyId",
    );
    let body = parse(RequestLocation::Body, body.as_ref(), &PASSKEY_RENAME, false)?;
    let core = as_caller(CORE_API, req.headers())?;
    let answer = core
        .patch(&format!("/api/v1/user/me/passkeys/{passkey_id}/"))
        .json(&json!({ "label": body["label"] }))
        .send_bytes()
        .await
        .map_err(|error| upstream_error(CORE_API, &error, &[400, 401, 404]))?;
    ok_whitelisted(
        component("PasskeyResponse"),
        &axios_data(&answer.body).unwrap_or(Value::Null),
    )
}

async fn report_session(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = parse(RequestLocation::Body, body.as_ref(), &REPORT, false)?;
    let core = as_caller(CORE_API, req.headers())?;
    let report = json!({
        "level": body["level"],
        "ip_address": body["ip_address"],
        "device_info": body.get("device_info").cloned().unwrap_or_else(|| json!("")),
    });
    let answer = core
        .post("/api/v1/sessions/report")
        .json(&report)
        .send_bytes()
        .await
        .map_err(|error| upstream_error(CORE_API, &error, &[400, 401]))?;
    ok_whitelisted(
        component("ReportSessionResponse"),
        &axios_data(&answer.body).unwrap_or(Value::Null),
    )
}

async fn security_alert(req: HttpRequest) -> HttpResult<HttpResponse> {
    let core = as_caller(CORE_API, req.headers())?;
    let answer = call_upstream(CORE_API, CallOptions::declared(&[401]).with_retry(), || {
        core.get("/api/v1/user/me/security-alert/").send_bytes()
    })
    .await?;
    let data = axios_data(&answer.body);
    if answer.status == 204 || !truthy(data.as_ref()) {
        return Ok(HttpResponse::NoContent().finish());
    }
    ok_whitelisted(component("SecurityAlert"), &data.unwrap_or(Value::Null))
}

async fn acknowledge_alert(req: HttpRequest) -> HttpResult<HttpResponse> {
    let alert_id = integer(
        &parse(
            RequestLocation::Params,
            Some(&params(&req)),
            &ALERT_ID,
            false,
        )?,
        "alertId",
    );
    let core = as_caller(CORE_API, req.headers())?;
    core.post(&format!(
        "/api/v1/user/me/security-alert/{alert_id}/acknowledge/"
    ))
    .send_empty()
    .await
    .map_err(|error| upstream_error(CORE_API, &error, &[400, 401, 404]))?;
    Ok(HttpResponse::NoContent().finish())
}
