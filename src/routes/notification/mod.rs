//! Notification module (`/notifications`, behind `noStore`; every route needs the caller's session): the bell of the
//! single front, relayed to the notification module of the business API (MAIR-1398). It is reached through
//! `CORE_API_URL`, like every module of the single API.
//!
//! - `GET /notifications`: a page of the caller's notifications, newest first, each with its French sentence
//!   (`label`) and the page of the front that opens its exact object (`href`);
//! - `GET /notifications/unread-count`: the badge of the bell;
//! - `DELETE /notifications/{notificationId}` and `DELETE /notifications`: consume one, or all (a consumed
//!   notification is deleted);
//! - `GET /notifications/ws`: the stream, relayed from the API's (`crate::realtime`). A client that reconnects reads
//!   the list again: the stream carries nothing it missed.

pub mod shape;

use std::collections::HashMap;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::{call_upstream, with_authorization, CallOptions, UpstreamError};
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::{HttpResult, Session};
use serde_json::Value;

use crate::realtime::{Channel, RealtimeTimings};

/// The service the notification module of the single business API is reached through.
const API: &str = "CORE_API";
const NOTIFICATIONS: &str = "/api/v1/notifications/";
const UNREAD_COUNT: &str = "/api/v1/notifications/unread-count/";
/// Path of the API's stream.
pub const UPSTREAM_WS_PATH: &str = "/api/v1/notifications/ws";
/// Largest page the API serves.
pub const MAX_LIMIT: u64 = 100;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

static CHANNEL: Channel = Channel {
    service: API,
    path: UPSTREAM_WS_PATH,
    translate: shape::translate_frame,
};

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/notifications")
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store))
            .service(
                web::resource("")
                    .route(web::get().to(list))
                    .route(web::delete().to(consume_all)),
            )
            .route("/unread-count", web::get().to(unread_count))
            .route("/ws", web::get().to(stream))
            .route("/{notificationId}", web::delete().to(consume)),
    );
}

/// A positive safe integer written in decimal, as the front sends ids.
fn positive_integer(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 16 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>()
        .ok()
        .filter(|value| (1..=MAX_SAFE_INTEGER).contains(value))
}

/// A JSON read of the API, decoded with `decode` (an answer it refuses is a 502).
async fn read(
    session: &Session,
    path: &'static str,
    query: Vec<(&'static str, String)>,
    declared: &[u16],
    decode: fn(&Value) -> Option<Value>,
) -> HttpResult<Value> {
    let api = with_authorization(API, session.authorization());
    call_upstream(API, CallOptions::declared(declared).with_retry(), || {
        let call = api
            .get(path)
            .query(&query)
            .header("accept", "application/json");
        async move {
            let value: Value = call.send_json().await?;
            decode(&value).ok_or(UpstreamError::Invalid {
                call: format!("GET {path}"),
                reason: "out of contract".to_owned(),
            })
        }
    })
    .await
}

/// `GET /notifications?limit=&before=`: one page, newest first; `nextBefore` is the `before` of the next page.
async fn list(
    session: Session,
    query: web::Query<HashMap<String, String>>,
) -> HttpResult<HttpResponse> {
    let mut issues = Vec::new();
    let mut upstream = Vec::new();
    if let Some(limit) = query.get("limit") {
        match positive_integer(limit.trim()).filter(|limit| *limit <= MAX_LIMIT) {
            Some(limit) => upstream.push(("limit", limit.to_string())),
            None => issues.push(ValidationIssue::new(
                "limit",
                format!("Expected an integer between 1 and {MAX_LIMIT}"),
            )),
        }
    }
    if let Some(before) = query.get("before") {
        match positive_integer(before.trim()) {
            Some(before) => upstream.push(("before", before.to_string())),
            None => issues.push(ValidationIssue::new(
                "before",
                "Expected a positive integer",
            )),
        }
    }
    if !issues.is_empty() {
        return Err(validation_error(RequestLocation::Query, &issues));
    }
    let page = read(&session, NOTIFICATIONS, upstream, &[400, 401], shape::page).await?;
    Ok(HttpResponse::Ok().json(page))
}

/// `GET /notifications/unread-count`: `{ unreadCount }`.
async fn unread_count(session: Session) -> HttpResult<HttpResponse> {
    let count = read(
        &session,
        UNREAD_COUNT,
        Vec::new(),
        &[401],
        shape::unread_count,
    )
    .await?;
    Ok(HttpResponse::Ok().json(count))
}

/// A `DELETE` of the API whose answer has no body.
async fn delete(session: &Session, path: String, declared: &[u16]) -> HttpResult<HttpResponse> {
    let api = with_authorization(API, session.authorization());
    call_upstream(API, CallOptions::declared(declared), || {
        api.delete(&path)
            .header("accept", "text/plain")
            .send_empty()
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `DELETE /notifications/{notificationId}`: consumes one notification of the caller; `404` when they have none with
/// this id (consumed already, past 90 days, or another agent's).
async fn consume(session: Session, id: web::Path<String>) -> HttpResult<HttpResponse> {
    let Some(id) = positive_integer(id.as_str()) else {
        return Err(validation_error(
            RequestLocation::Params,
            &[ValidationIssue::new(
                "notificationId",
                "Expected a positive integer",
            )],
        ));
    };
    delete(&session, format!("{NOTIFICATIONS}{id}/"), &[400, 401, 404]).await
}

/// `DELETE /notifications`: consumes every notification of the caller.
async fn consume_all(session: Session) -> HttpResult<HttpResponse> {
    delete(&session, NOTIFICATIONS.to_owned(), &[401]).await
}

/// `GET /notifications/ws`: see [`crate::realtime::handshake`].
async fn stream(
    req: HttpRequest,
    payload: web::Payload,
    session: Session,
    timings: Option<web::Data<RealtimeTimings>>,
) -> HttpResult<HttpResponse> {
    crate::realtime::handshake(&CHANNEL, req, payload, session, timings).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_positive_safe_integers_in_decimal() {
        assert_eq!(positive_integer("42"), Some(42));
        assert_eq!(positive_integer("9007199254740991"), Some(MAX_SAFE_INTEGER));
        for refused in [
            "0",
            "-1",
            "1.5",
            "abc",
            "",
            "9007199254740992",
            "+3",
            "0x10",
        ] {
            assert_eq!(positive_integer(refused), None, "{refused}");
        }
    }
}
