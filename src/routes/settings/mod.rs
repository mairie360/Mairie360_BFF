//! Settings module (`/settings`, behind `noStore`; every route needs the caller's session): the agent's own profile,
//! preferences and security (second factor, passkeys, sessions, password), relayed to Core API.

pub mod schemas;
pub mod validate;

use actix_web::http::header;
use actix_web::middleware::from_fn;
use actix_web::web::{self, Bytes, BytesMut};
use actix_web::{HttpRequest, HttpResponse};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::StreamExt;
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::not_found_handler;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::{
    call_upstream, with_authorization, CallOptions, Upstream, UpstreamCall, UpstreamError,
};
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde_json::{json, Map, Value};

use crate::body::JsonBody;
use schemas::{
    pick, Parsed, APPEARANCE_FIELDS, GENERAL_FIELDS, NOTIFICATION_FIELDS, PROFILE_FIELDS,
};
use validate::{js_number, Check};

const CORE: &str = "CORE_API";
const ME: &str = "/api/v1/user/me/";
const PHOTO: &str = "/api/v1/user/me/photo";
const PREFERENCES: &str = "/api/v1/user/me/preferences/";
const NOTIFICATIONS: &str = "/api/v1/user/me/notifications/";
const SESSIONS: &str = "/api/v1/sessions/";
const HISTORY: &str = "/api/v1/sessions/history";
const PASSKEYS: &str = "/api/v1/user/me/passkeys/";

/// The profile photo: a WebP of at most 100 KiB the front crops to 256 x 256. Core checks the format and the size.
pub const MAX_PHOTO_BYTES: usize = 100 * 1024;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/settings")
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store))
            .route("/bootstrap", web::get().to(bootstrap))
            .route("/profile", web::patch().to(patch_profile))
            .service(
                web::resource("/profile/photo")
                    .route(web::put().to(put_photo))
                    .route(web::get().to(get_photo))
                    .route(web::delete().to(delete_photo)),
            )
            .route("/appearance", web::patch().to(patch_appearance))
            .route("/general", web::patch().to(patch_general))
            .route("/notifications", web::patch().to(patch_notifications))
            .route("/2fa", web::get().to(two_factor_status))
            .route("/2fa/setup", web::post().to(two_factor_setup))
            .route("/2fa/confirm", web::post().to(two_factor_confirm))
            .route("/2fa/disable", web::post().to(two_factor_disable))
            .route("/2fa/backup-codes", web::post().to(backup_codes))
            .service(
                web::resource("/passkeys")
                    .route(web::get().to(list_passkeys))
                    .route(web::post().to(register_passkey)),
            )
            // `/passkeys/options` and `/sessions/revoke-others` share their path with the `{id}` routes, as in
            // Express: one resource each, the handler telling them apart.
            .service(
                web::resource("/passkeys/{id}")
                    .route(web::post().to(passkey_options))
                    .route(web::delete().to(delete_passkey)),
            )
            .service(
                web::resource("/sessions/{id}")
                    .route(web::post().to(revoke_other_sessions))
                    .route(web::delete().to(revoke_session)),
            )
            .route("/password", web::post().to(change_password)),
    );
}

// --- Core calls ---

fn core(session: &Session) -> Upstream {
    with_authorization(CORE, session.authorization())
}

/// Sends `call` and reads its JSON answer with `decode` (an answer it refuses is invalid).
async fn decoded<T>(
    call: UpstreamCall,
    label: String,
    decode: fn(&Value) -> Option<T>,
) -> Result<T, UpstreamError> {
    let value: Value = call.send_json().await?;
    decode(&value).ok_or(UpstreamError::Invalid {
        call: label,
        reason: "out of contract".to_owned(),
    })
}

/// A Core call read as JSON.
async fn core_json<T>(
    session: &Session,
    options: CallOptions<'_>,
    label: &str,
    build: impl Fn(&Upstream) -> UpstreamCall,
    decode: fn(&Value) -> Option<T>,
) -> HttpResult<T> {
    let api = core(session);
    call_upstream(CORE, options, || {
        decoded(
            build(&api).header("accept", "application/json"),
            label.to_owned(),
            decode,
        )
    })
    .await
}

/// A Core write whose answer body is ignored. Not retried: only idempotent reads are.
async fn core_write(
    session: &Session,
    declared: &[u16],
    build: impl Fn(&Upstream) -> UpstreamCall,
) -> HttpResult<()> {
    let api = core(session);
    call_upstream(CORE, CallOptions::declared(declared), || {
        build(&api)
            .header("accept", "application/json")
            .send_empty()
    })
    .await
}

/// The caller's Core profile; an invalid answer is a 502 (`The CORE_API answer is invalid.`).
async fn read_profile(session: &Session) -> HttpResult<Value> {
    core_json(
        session,
        CallOptions::declared(&[401]).with_retry(),
        "GET /api/v1/user/me/",
        |api| api.get(ME),
        schemas::profile,
    )
    .await
}

/// Core's active sessions and the first page of its history, both required (a failure is the answer).
async fn read_sessions(session: &Session) -> HttpResult<(Vec<Value>, Vec<Value>)> {
    let read = |path: &'static str| {
        core_json(
            session,
            CallOptions::declared(&[401]).with_retry(),
            path,
            move |api| api.get(path),
            schemas::sessions,
        )
    };
    let (sessions, history) = futures_util::join!(read(SESSIONS), read(HISTORY));
    Ok((sessions?, history?))
}

/// An optional Core read: `None` when it fails, whatever the failure, so the bootstrap still answers the profile.
async fn optional_read<T>(
    session: &Session,
    path: &'static str,
    decode: fn(&Value) -> Option<T>,
) -> Option<T> {
    core_json(
        session,
        CallOptions::default().with_retry(),
        path,
        move |api| api.get(path),
        decode,
    )
    .await
    .ok()
}

fn invalid_body(check: Check) -> HttpError {
    validation_error(RequestLocation::Body, &check.issues)
}

fn body<T>(parsed: Parsed<T>) -> HttpResult<T> {
    parsed.map_err(invalid_body)
}

fn at_least_one(fields: &[&str]) -> HttpError {
    validation_error(
        RequestLocation::Body,
        &[ValidationIssue::new(
            "",
            format!("Expected at least one of {}", fields.join(", ")),
        )],
    )
}

/// The session id (`sid` claim) of the request's token, `None` when it carries none. The token was verified by
/// `require_session`, so the claim can be trusted.
fn current_session_id(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let sid = claims.get("sid")?.as_str()?;
    (sid.len() == 36
        && sid
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'))
    .then(|| sid.to_owned())
}

fn availability<T>(value: Option<&T>) -> &'static str {
    if value.is_some() {
        "available"
    } else {
        "unavailable"
    }
}

// --- Profile and preferences ---

/// `GET /settings/bootstrap`: the five reads start together. The profile is required (its failure is the answer);
/// the sessions, their history, the preferences and the notification settings only mark their source.
async fn bootstrap(session: Session) -> HttpResult<HttpResponse> {
    let (profile, sessions, history, preferences, notifications) = futures_util::join!(
        read_profile(&session),
        optional_read(&session, SESSIONS, schemas::sessions),
        optional_read(&session, HISTORY, schemas::sessions),
        optional_read(&session, PREFERENCES, schemas::preferences),
        optional_read(&session, NOTIFICATIONS, schemas::notifications),
    );
    let profile = profile?;
    let sources = json!({
        "sessions": availability(sessions.as_ref()),
        "session_history": availability(history.as_ref()),
        "preferences": availability(preferences.as_ref()),
        "notifications": availability(notifications.as_ref()),
    });
    Ok(HttpResponse::Ok().json(json!({
        "profile": profile,
        "sessions": sessions.unwrap_or_default(),
        "current_session_id": current_session_id(&session.token),
        "session_history": history.unwrap_or_default(),
        "appearance": preferences.as_ref().map(|stored| pick(&APPEARANCE_FIELDS, stored)),
        "general": preferences.as_ref().map(|stored| pick(&GENERAL_FIELDS, stored)),
        "notifications": notifications.as_ref().map(|stored| pick(&NOTIFICATION_FIELDS, stored)),
        "sources": sources,
    })))
}

/// `PATCH /settings/profile`: saves the profile, then reads it again. A changed e-mail needs the current password;
/// the form always sends the whole profile, so an e-mail equal to the current one (trimmed, case-insensitive) is not a
/// change and is not sent to Core.
async fn patch_profile(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    let mut fields = body(schemas::profile_patch(input.as_ref()))?;
    // An empty patch is refused instead of answering a save that changed nothing.
    if !PROFILE_FIELDS
        .iter()
        .any(|field| fields.contains_key(*field))
    {
        return Err(at_least_one(&PROFILE_FIELDS));
    }
    let email = fields.remove("email");
    let current_password = fields.remove("current_password");
    let mut patch = fields;
    if let Some(Value::String(email)) = email {
        let current = read_profile(&session).await?;
        let current_email = current["email"].as_str().unwrap_or_default();
        let normalise = |text: &str| validate::js_trim(text).to_lowercase();
        if normalise(&email) != normalise(current_email) {
            let Some(current_password) = current_password else {
                return Err(validation_error(
                    RequestLocation::Body,
                    &[ValidationIssue::new(
                        "current_password",
                        "Required when email is changed",
                    )],
                ));
            };
            patch.insert("email".into(), Value::String(email));
            patch.insert("current_password".into(), current_password);
        } else if !PROFILE_FIELDS
            .iter()
            .any(|field| patch.contains_key(*field))
        {
            // Nothing left to save: answer the current profile without calling PATCH.
            return Ok(HttpResponse::Ok().json(current));
        }
    }
    let patch = Value::Object(patch);
    core_write(&session, &[400, 401, 403, 409], |api| {
        api.patch(ME).json(&patch)
    })
    .await?;
    Ok(HttpResponse::Ok().json(read_profile(&session).await?))
}

/// Reads Core's answer of one section.
type SectionDecoder = fn(&Value) -> Option<Map<String, Value>>;

/// One preference section: only its own fields (unknown field: 400, at least one field), PATCHed to Core, answered
/// as Core stored it. `appearance` and `general` share Core's preferences.
async fn save_section(
    session: &Session,
    section: &str,
    input: Option<&Value>,
) -> HttpResult<HttpResponse> {
    let patch = body(schemas::section_patch(section, input))?;
    let (fields, path, decode): (&[&str], &'static str, SectionDecoder) = match section {
        "appearance" => (&APPEARANCE_FIELDS, PREFERENCES, schemas::preferences),
        "general" => (&GENERAL_FIELDS, PREFERENCES, schemas::preferences),
        _ => (&NOTIFICATION_FIELDS, NOTIFICATIONS, schemas::notifications),
    };
    if patch.is_empty() {
        return Err(at_least_one(fields));
    }
    let patch = Value::Object(patch);
    // Not retried: only idempotent reads are.
    let stored = core_json(
        session,
        CallOptions::declared(&[400, 401]),
        path,
        |api| api.patch(path).json(&patch),
        decode,
    )
    .await?;
    Ok(HttpResponse::Ok().json(pick(fields, &stored)))
}

async fn patch_appearance(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    save_section(&session, "appearance", input.as_ref()).await
}

async fn patch_general(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    save_section(&session, "general", input.as_ref()).await
}

async fn patch_notifications(
    session: Session,
    JsonBody(input): JsonBody,
) -> HttpResult<HttpResponse> {
    save_section(&session, "notifications", input.as_ref()).await
}

// --- Profile photo ---

/// `PUT /settings/profile/photo`: relays the WebP body to Core, which checks the format and the size. A body larger
/// than [`MAX_PHOTO_BYTES`] is refused with a 413 before any Core call. A JSON body was already read as JSON, so it is
/// no image.
async fn put_photo(
    session: Session,
    req: HttpRequest,
    mut payload: web::Payload,
) -> HttpResult<HttpResponse> {
    let declared_length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<usize>().ok());
    if declared_length.is_some_and(|length| length > MAX_PHOTO_BYTES) {
        return Err(HttpError::new(413));
    }
    let mut photo = BytesMut::new();
    while let Some(chunk) = payload.next().await {
        let chunk = chunk.map_err(|_| HttpError::new(400))?;
        photo.extend_from_slice(&chunk);
        if photo.len() > MAX_PHOTO_BYTES {
            return Err(HttpError::new(413));
        }
    }
    if photo.is_empty() {
        return Err(validation_error(
            RequestLocation::Body,
            &[ValidationIssue::new("", "Expected a WebP image")],
        ));
    }
    let photo: Bytes = photo.freeze();
    core_write(&session, &[400, 401, 413], |api| {
        api.put(PHOTO)
            .header("content-type", "image/webp")
            .body(photo.clone())
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `GET /settings/profile/photo`: the bytes Core stores, as `image/webp`.
async fn get_photo(session: Session) -> HttpResult<HttpResponse> {
    let api = core(&session);
    let answer = call_upstream(
        CORE,
        CallOptions::declared(&[401, 404]).with_retry(),
        || {
            api.get(PHOTO)
                .header("accept", "application/json")
                .send_bytes()
        },
    )
    .await?;
    if answer.body.is_empty() {
        return Err(HttpError::with_message(
            502,
            "The CORE_API answer is invalid.",
        ));
    }
    Ok(HttpResponse::Ok()
        .content_type("image/webp")
        .body(answer.body))
}

/// `DELETE /settings/profile/photo`: no photo left, whether there was one or not.
async fn delete_photo(session: Session) -> HttpResult<HttpResponse> {
    core_write(&session, &[401], |api| api.delete(PHOTO)).await?;
    Ok(HttpResponse::NoContent().finish())
}

// --- Second factor: Core's TOTP and backup codes, relayed. The secret, the otpauth URI and the backup codes only
// travel in these answers (never logged, never cached). ---

async fn two_factor_status(session: Session) -> HttpResult<HttpResponse> {
    let path = "/api/v1/user/me/2fa/";
    let status = core_json(
        &session,
        CallOptions::declared(&[401]).with_retry(),
        path,
        |api| api.get(path),
        schemas::two_factor_status,
    )
    .await?;
    Ok(HttpResponse::Ok().json(status))
}

async fn two_factor_setup(session: Session) -> HttpResult<HttpResponse> {
    let path = "/api/v1/user/me/2fa/setup/";
    let setup = core_json(
        &session,
        CallOptions::declared(&[401, 409]),
        path,
        |api| api.post(path),
        schemas::two_factor_setup,
    )
    .await?;
    Ok(HttpResponse::Ok().json(setup))
}

async fn two_factor_confirm(
    session: Session,
    JsonBody(input): JsonBody,
) -> HttpResult<HttpResponse> {
    let code = Value::Object(body(schemas::two_factor_code(input.as_ref()))?);
    let path = "/api/v1/user/me/2fa/confirm/";
    let codes = core_json(
        &session,
        CallOptions::declared(&[400, 401, 404]),
        path,
        |api| api.post(path).json(&code),
        schemas::backup_codes,
    )
    .await?;
    Ok(HttpResponse::Ok().json(codes))
}

async fn two_factor_disable(
    session: Session,
    JsonBody(input): JsonBody,
) -> HttpResult<HttpResponse> {
    let disable = Value::Object(body(schemas::two_factor_disable(input.as_ref()))?);
    core_write(&session, &[400, 401, 403, 404], |api| {
        api.post("/api/v1/user/me/2fa/disable/").json(&disable)
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

async fn backup_codes(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    let code = Value::Object(body(schemas::two_factor_code(input.as_ref()))?);
    let path = "/api/v1/user/me/2fa/backup-codes/";
    let codes = core_json(
        &session,
        CallOptions::declared(&[400, 401, 404]),
        path,
        |api| api.post(path).json(&code),
        schemas::backup_codes,
    )
    .await?;
    Ok(HttpResponse::Ok().json(codes))
}

// --- Passkeys: Core's WebAuthn passkeys, relayed. The key itself never leaves Core. ---

async fn list_passkeys(session: Session) -> HttpResult<HttpResponse> {
    let passkeys = core_json(
        &session,
        CallOptions::declared(&[401]).with_retry(),
        PASSKEYS,
        |api| api.get(PASSKEYS),
        schemas::passkeys,
    )
    .await?;
    Ok(HttpResponse::Ok().json(passkeys))
}

/// `POST /settings/passkeys/options`: the WebAuthn creation options, once the body proves the agent owns the account
/// (current password or second-factor code, checked by Core). Any other `POST /settings/passkeys/{id}` is
/// unknown.
async fn passkey_options(
    session: Session,
    id: web::Path<String>,
    JsonBody(input): JsonBody,
) -> HttpResult<HttpResponse> {
    if id.as_str() != "options" {
        return Ok(not_found_handler().await);
    }
    let proof = Value::Object(body(schemas::passkey_reverification(input.as_ref()))?);
    let path = "/api/v1/user/me/passkeys/options/";
    let options = core_json(
        &session,
        CallOptions::declared(&[400, 401, 403, 422]),
        path,
        |api| api.post(path).json(&proof),
        schemas::passkey_options,
    )
    .await?;
    Ok(HttpResponse::Ok().json(options))
}

async fn register_passkey(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    let registration = Value::Object(body(schemas::passkey_register(input.as_ref()))?);
    let passkey = core_json(
        &session,
        CallOptions::declared(&[400, 401, 403, 409]),
        PASSKEYS,
        |api| api.post(PASSKEYS).json(&registration),
        schemas::passkey,
    )
    .await?;
    Ok(HttpResponse::Created().json(passkey))
}

/// The passkey id of the path, read like `z.coerce.number().int().positive().max(2147483647)`.
fn passkey_id(raw: &str) -> HttpResult<i64> {
    let id = js_number(raw);
    let mut check = Check::default();
    if id.is_nan() {
        check.issue("id", "Invalid input: expected number, received NaN");
    } else if id.is_infinite() {
        check.issue(
            "id",
            format!(
                "Invalid input: expected number, received {}",
                if id > 0.0 { "Infinity" } else { "-Infinity" }
            ),
        );
    } else {
        if id.fract() != 0.0 {
            // zod stops at a number that is no integer: its bounds are not checked.
            check.issue("id", "Invalid input: expected int, received number");
        } else if id <= 0.0 {
            check.issue("id", "Too small: expected number to be >0");
        } else if id > 2_147_483_647.0 {
            check.issue("id", "Too big: expected number to be <=2147483647");
        }
    }
    if check.is_valid() {
        #[allow(clippy::cast_possible_truncation)]
        Ok(id as i64)
    } else {
        Err(validation_error(RequestLocation::Params, &check.issues))
    }
}

async fn delete_passkey(session: Session, id: web::Path<String>) -> HttpResult<HttpResponse> {
    let id = passkey_id(&id)?;
    core_write(&session, &[400, 401, 404], |api| {
        api.delete(&format!("{PASSKEYS}{id}/"))
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

// --- Sessions and password ---

/// `DELETE /settings/sessions/{id}`: ends one of the other sessions, then answers the sessions read again from Core.
async fn revoke_session(session: Session, id: web::Path<String>) -> HttpResult<HttpResponse> {
    let mut check = Check::default();
    check.uuid("id", &id);
    if !check.is_valid() {
        return Err(validation_error(RequestLocation::Params, &check.issues));
    }
    core_write(&session, &[400, 401, 404, 409], |api| {
        api.delete(&format!("{SESSIONS}{id}/"))
    })
    .await?;
    let (sessions, history) = read_sessions(&session).await?;
    Ok(HttpResponse::Ok().json(json!({ "sessions": sessions, "session_history": history })))
}

/// `POST /settings/sessions/revoke-others`: ends every session but this one, then answers how many and the sessions
/// read again. Any other `POST /settings/sessions/{id}` is unknown.
async fn revoke_other_sessions(
    session: Session,
    id: web::Path<String>,
) -> HttpResult<HttpResponse> {
    if id.as_str() != "revoke-others" {
        return Ok(not_found_handler().await);
    }
    let path = "/api/v1/sessions/revoke-others";
    let revoked = core_json(
        &session,
        CallOptions::declared(&[401]),
        path,
        |api| api.post(path),
        schemas::revoked,
    )
    .await?;
    let (sessions, history) = read_sessions(&session).await?;
    Ok(HttpResponse::Ok().json(json!({
        "sessions": sessions,
        "session_history": history,
        "revoked": revoked["revoked"],
    })))
}

/// `POST /settings/password`: Core checks the current password (its 429 is relayed with `Retry-After`), stores the
/// new one and ends every other session. Not retried: a retry would spend another password check. A new password
/// equal to the current one or to a recent one is Core's 409 (`password_reused`, MAIR-1419), relayed as a `CONFLICT`.
async fn change_password(session: Session, JsonBody(input): JsonBody) -> HttpResult<HttpResponse> {
    let change = Value::Object(body(schemas::password_change(input.as_ref()))?);
    core_write(&session, &[400, 401, 403, 409], |api| {
        api.post("/api/v1/user/me/password").json(&change)
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_session_id_claim() {
        let token = |claims: &str| format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims));
        assert_eq!(
            current_session_id(&token(r#"{"sid":"0b6f2a54-3c1d-4e0a-9f41-6d2b1c7e8a90"}"#))
                .as_deref(),
            Some("0b6f2a54-3c1d-4e0a-9f41-6d2b1c7e8a90")
        );
        assert_eq!(current_session_id(&token(r#"{"sid":"not-a-uuid"}"#)), None);
        assert_eq!(current_session_id(&token(r#"{"sid":1}"#)), None);
        assert_eq!(current_session_id("garbage"), None);
    }

    #[test]
    fn reads_the_passkey_id_like_zod_coerce() {
        assert_eq!(passkey_id(" 12 ").unwrap(), 12);
        assert_eq!(passkey_id("0x10").unwrap(), 16);
        for raw in ["abc", "0", "-1", "1.5", "2147483648", "Infinity"] {
            let error = passkey_id(raw).unwrap_err();
            assert_eq!(error.details[0].path.as_deref(), Some("params.id"), "{raw}");
        }
    }
}
