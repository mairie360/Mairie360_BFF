//! The role check of `/admin/*`, before any parameter validation so that nothing is revealed to an unauthorized
//! caller: the Bearer token is verified locally (Core's Ed25519 key), then the caller's roles are read from Core API
//! (`GET /api/v1/user/me/`, the authority on roles, retried once) and one of them must be allowed. Core API itself
//! does not check the administrator role on every route, so the BFF does.

use actix_web::body::{EitherBody, MessageBody};
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::http::header::HeaderMap;
use actix_web::middleware::Next;
use mairie360_bffs_lib::auth::{bearer_token, INVALID_SESSION_MESSAGE};
use mairie360_bffs_lib::errors::HttpError;
use mairie360_bffs_lib::roles::is_admin_role;
use mairie360_bffs_lib::session::{session_keys_from_env, verify_session_token};
use mairie360_bffs_lib::upstream::{as_caller, call_upstream, CallOptions};

use super::answer::axios_data;
use super::CORE_API;

/// Core 4xx kept by the administration reads; anything else is a 502.
pub const READ_STATUSES: [u16; 4] = [400, 401, 403, 404];
/// Core 4xx kept by the administration writes.
pub const WRITE_STATUSES: [u16; 5] = [400, 401, 403, 404, 409];

/// Message of the 503 answered when the instance has no session key.
pub const NOT_CONFIGURED_MESSAGE: &str = "The administrator session check is not configured.";
/// Message of the 403 of every administrator route.
pub const ADMIN_REQUIRED_MESSAGE: &str = "Administrator role required";

/// 401 without or with an invalid Bearer token, 503 without a session key or `CORE_API_URL`, 403 when none of the
/// caller's Core roles is `allowed`.
///
/// # Errors
/// See above, and the mapped failure of the Core call.
pub async fn require_role(
    headers: &HeaderMap,
    allowed: fn(&str) -> bool,
    refusal: &str,
) -> Result<(), HttpError> {
    let token = bearer_token(headers)
        .ok_or_else(|| HttpError::with_message(401, INVALID_SESSION_MESSAGE))?;
    let keys = session_keys_from_env()
        .ok()
        .flatten()
        .ok_or_else(|| HttpError::with_message(503, NOT_CONFIGURED_MESSAGE))?;
    verify_session_token(&token, &keys, chrono_now())?;
    let core = as_caller(CORE_API, headers)?;
    let answer = call_upstream(
        CORE_API,
        CallOptions::declared(&READ_STATUSES).with_retry(),
        || core.get("/api/v1/user/me/").send_bytes(),
    )
    .await?;
    // Core lists every role of the caller in `roles` (`role` is only the first one): any allowed one grants access.
    let granted = axios_data(&answer.body)
        .as_ref()
        .and_then(|me| me.get("roles"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|roles| roles.iter().any(|role| role.as_str().is_some_and(allowed)));
    if granted {
        Ok(())
    } else {
        Err(HttpError::forbidden(refusal))
    }
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Middleware of the `/admin` scope: [`require_role`] with the administrator role.
///
/// # Errors
/// The inner service's errors.
pub async fn require_admin(
    req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<EitherBody<impl MessageBody>>, actix_web::Error> {
    let headers = req.headers().clone();
    if let Err(error) = require_role(&headers, is_admin_role, ADMIN_REQUIRED_MESSAGE).await {
        // Answered here rather than failed: the outer middlewares (no-store, headers, envelope, logs) still see it.
        return Ok(req.error_response(error).map_into_right_body());
    }
    Ok(next.call(req).await?.map_into_left_body())
}
