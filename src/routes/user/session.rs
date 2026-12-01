//! `GET /me` and `GET /session/me`: the identity, groups, roles and modules of the session, read from Core API with the
//! caller's token (`/user/me/` and `/groups/` in parallel, each retried once on a transient failure, only Core's 401
//! relayed) and reduced to the contract's `SessionResponse`.
//!
//! The session is checked per route, not on a scope: `/session/<unknown>` stays the JSON 404 without a token.

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use futures_util::future::try_join;
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::{as_caller, call_upstream, CallOptions};
use serde_json::{Map, Value};

use super::answer::ok_whitelisted;
use super::whitelist::component;
use super::{CORE_API, CORE_MAX_LIMIT};

pub fn configure(cfg: &mut web::ServiceConfig) {
    for path in ["/me", "/session/me"] {
        cfg.route(
            path,
            web::get()
                .to(me)
                .wrap(from_fn(require_session))
                .wrap(from_fn(no_store)),
        );
    }
}

/// The roles of Core's `/user/me/` answer: a non-empty `roles` list, else `[role]`, else none.
fn roles_of(user: &Value) -> Value {
    match (user.get("roles"), user.get("role")) {
        (Some(Value::Array(roles)), _) if !roles.is_empty() => Value::Array(roles.clone()),
        (_, Some(Value::String(role))) => Value::Array(vec![Value::String(role.clone())]),
        _ => Value::Array(Vec::new()),
    }
}

async fn me(req: HttpRequest) -> HttpResult<HttpResponse> {
    let core = as_caller(CORE_API, req.headers())?;
    let read = CallOptions::declared(&[401]).with_retry();
    let (user, groups) = try_join(
        call_upstream(CORE_API, read, || {
            core.get("/api/v1/user/me/").send_json::<Value>()
        }),
        call_upstream(CORE_API, read, || {
            core.get("/api/v1/groups/")
                .query(&[("limit", CORE_MAX_LIMIT)])
                .send_json::<Value>()
        }),
    )
    .await?;
    let mut body = Map::new();
    body.insert("user".to_owned(), user.clone());
    if let Some(groups) = groups.get("groups") {
        body.insert("groups".to_owned(), groups.clone());
    }
    body.insert("roles".to_owned(), roles_of(&user));
    if let Some(modules @ Value::Array(_)) = user.get("modules") {
        body.insert("modules".to_owned(), modules.clone());
    }
    ok_whitelisted(component("SessionResponse"), &Value::Object(body))
}
