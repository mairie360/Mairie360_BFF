//! `POST /auth/refresh` and `POST /auth/logout`: the renewal and the end of a session, relayed to the authentication
//! API for the front that owns the session cookies. The refresh token is the proof, so both routes are public.
//!
//! The BFF still reads no cookie and sets none: it relays the authentication API's own protocol, so the front's session
//! code is the same whichever of the two it calls. `/auth/refresh` answers the new JWT in `Authorization` and the
//! rotated `refresh_token` in the body; `/auth/logout` answers an empty 204 whether or not a session matched. The other
//! sign-in routes (login, second step, passkeys, password) stay on the authentication API, called by the Login front.
//!
//! `POST /auth/exchange` takes the one-time code the Login front got from the authentication API for this session
//! (the session cookies are host-only, so Login's never reach the business front) and answers the session it carries
//! exactly like `/auth/refresh`: the JWT in `Authorization`, the refresh token in the body.

use actix_web::http::header::AUTHORIZATION;
use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::upstream::{upstream_error, without_session, Upstream};
use mairie360_bffs_lib::validation::RequestLocation;
use serde_json::{json, Map, Value};

use super::validate::{parse, Field, Kind, Text};
use crate::body::JsonBody;

/// The authentication API (`AUTH_API_URL`).
pub const AUTH_API: &str = "AUTH_API";

const REFRESH_PATH: &str = "/api/v1/sessions/refresh";
const LOGOUT_PATH: &str = "/api/v1/auth/logout";
const EXCHANGE_PATH: &str = "/api/v1/auth/session/exchange";

/// The authentication API's limit on both fields.
const TOKEN: Kind = Kind::Text(Text {
    trim: false,
    min: Some(1),
    max: Some(512),
    email: false,
    uuid: false,
    checks: &[],
});

const REFRESH: [Field; 2] = [
    Field::required("refresh_token", TOKEN),
    Field::optional("device_info", TOKEN),
];
const LOGOUT: [Field; 1] = [Field::required("refresh_token", TOKEN)];
const EXCHANGE: [Field; 1] = [Field::required("code", TOKEN)];

/// Headers of the caller relayed as they came: the device the authentication API records on a reused token, and the
/// client address its per-address limit counts (the API trusts the forwarded address only from a trusted proxy).
const RELAYED_HEADERS: [&str; 3] = ["user-agent", "x-forwarded-for", "x-real-ip"];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route(
        "/auth/refresh",
        web::post().to(refresh).wrap(from_fn(no_store)),
    )
    .route(
        "/auth/logout",
        web::post().to(logout).wrap(from_fn(no_store)),
    )
    .route(
        "/auth/exchange",
        web::post().to(exchange).wrap(from_fn(no_store)),
    );
}

fn auth_api(req: &HttpRequest) -> Upstream {
    RELAYED_HEADERS
        .iter()
        .fold(without_session(AUTH_API), |api, name| {
            match req
                .headers()
                .get(*name)
                .and_then(|value| value.to_str().ok())
            {
                Some(value) => api.header(*name, value),
                None => api,
            }
        })
}

fn invalid_answer() -> HttpError {
    HttpError::with_message(502, format!("The {AUTH_API} answer is invalid."))
}

/// Only the fields the authentication API reads, never an unknown key of the caller.
fn relayed(body: &Map<String, Value>, fields: &[Field]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|field| {
            body.get(field.name)
                .map(|value| (field.name.to_owned(), value.clone()))
        })
        .collect()
}

/// The parts of an answer of the authentication API that [`session_answer`] reads. A macro, not a function: the
/// answer is a `reqwest::Response` of the lib's reqwest, which this crate cannot name while the two versions differ.
macro_rules! session_parts {
    ($answer:expr) => {{
        let answer = $answer;
        let authorization = answer
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        (authorization, answer.bytes().await.ok())
    }};
}

/// 400 (invalid token), 401 (unknown, expired, revoked or reused token) and 409 (renewed a moment ago by another tab)
/// are relayed, a 429 with its `Retry-After`; anything else is a 502.
async fn refresh(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = parse(RequestLocation::Body, body.as_ref(), &REFRESH, false)?;
    let answer = auth_api(&req)
        .post(REFRESH_PATH)
        .json(&relayed(&body, &REFRESH))
        .send()
        .await
        .map_err(|error| upstream_error(AUTH_API, &error, &[400, 401, 409]))?;
    session_answer(session_parts!(answer))
}

/// 400 (malformed code) and 401 (unknown, expired or already exchanged code) are relayed, a 429 with its
/// `Retry-After`; anything else is a 502. The code is never logged.
async fn exchange(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = parse(RequestLocation::Body, body.as_ref(), &EXCHANGE, false)?;
    let answer = auth_api(&req)
        .post(EXCHANGE_PATH)
        .json(&relayed(&body, &EXCHANGE))
        .send()
        .await
        .map_err(|error| upstream_error(AUTH_API, &error, &[400, 401]))?;
    session_answer(session_parts!(answer))
}

/// A session of the authentication API: the JWT in `Authorization`, a non-empty `refresh_token` in the body; anything
/// else is a 502.
fn session_answer(
    (authorization, body): (Option<String>, Option<impl AsRef<[u8]>>),
) -> HttpResult<HttpResponse> {
    let authorization = authorization
        .filter(|value| value.starts_with("Bearer ") && value.len() > "Bearer ".len())
        .ok_or_else(invalid_answer)?;
    let body = body.ok_or_else(invalid_answer)?;
    let rotated = serde_json::from_slice::<Value>(body.as_ref())
        .ok()
        .and_then(|renewed| renewed.get("refresh_token").cloned())
        .filter(|token| token.as_str().is_some_and(|token| !token.is_empty()))
        .ok_or_else(invalid_answer)?;
    Ok(HttpResponse::Ok()
        .insert_header((AUTHORIZATION, authorization))
        .json(json!({ "refresh_token": rotated })))
}

/// An empty 204 like the authentication API, which never tells whether the token matched a session. 400 is relayed,
/// a 429 with its `Retry-After`; a revocation not published yet (503) or a database failure is a 502 to retry.
async fn logout(req: HttpRequest, JsonBody(body): JsonBody) -> HttpResult<HttpResponse> {
    let body = parse(RequestLocation::Body, body.as_ref(), &LOGOUT, false)?;
    auth_api(&req)
        .post(LOGOUT_PATH)
        .json(&relayed(&body, &LOGOUT))
        .send()
        .await
        .map_err(|error| upstream_error(AUTH_API, &error, &[400]))?;
    Ok(HttpResponse::NoContent().finish())
}
