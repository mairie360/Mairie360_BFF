//! `GET /search`: the global search of the shared header. Every module is asked on its own search path of the business
//! API (with the caller's session, 1.5 s at most), in parallel; the answers are merged by module. A module that fails,
//! times out, answers out of contract or is not configured is listed in `unavailable`; a 401 from any of them is a
//! 401. The search term is never logged.
//!
//! The lib's `global_search` asks the bare `/api/v1/search` of every API, which the merged business API does not serve
//! per module: the per-module paths are applied here.

use std::time::Duration;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use futures_util::future::join_all;
use mairie360_bffs_lib::auth::{authorization, no_store};
use mairie360_bffs_lib::describe_error::describe_error;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::global_search::{
    parse_search_query, GlobalSearchResponse, SearchGroup, SearchItem, SEARCH_DEFAULT_LIMIT,
    SEARCH_MODULES, SEARCH_TIMEOUT_MS,
};
use mairie360_bffs_lib::logger::current_request_id;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::with_authorization;
use serde::Deserialize;
use serde_json::Value;

use super::validate::query;

/// Search path of each module on its business API.
const MODULE_SEARCH_PATHS: [(&str, &str); 5] = [
    ("agents", "/api/v1/user/search"),
    ("projects", "/api/v1/projects/search"),
    ("calendar", "/api/v1/calendar/search"),
    ("messages", "/api/v1/chats/search"),
    ("elearning", "/api/v1/formations/search"),
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route(
        "/search",
        web::get()
            .to(search)
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    );
}

#[derive(Deserialize)]
struct ModuleAnswer {
    items: Vec<SearchItem>,
}

fn search_path(module: &str) -> &'static str {
    MODULE_SEARCH_PATHS
        .iter()
        .find(|(name, _)| *name == module)
        .map_or("/api/v1/search", |(_, path)| path)
}

async fn search(req: HttpRequest) -> HttpResult<HttpResponse> {
    let raw = query(&req);
    // A repeated parameter (an array for Express) is not a string: refused like a missing one.
    let q = raw.get("q").and_then(Value::as_str);
    let limit = match raw.get("limit") {
        Some(Value::String(limit)) => Some(limit.as_str()),
        Some(_) => Some(""),
        None => None,
    };
    let query = parse_search_query(q, limit)?;
    let authorization = authorization(req.headers())?;
    let limit = query.limit.unwrap_or(SEARCH_DEFAULT_LIMIT).to_string();
    let timeout = Duration::from_millis(SEARCH_TIMEOUT_MS);
    let calls = SEARCH_MODULES.iter().map(|(module, service)| {
        with_authorization(service, authorization.as_str())
            .timeout(timeout)
            .get(search_path(module))
            .query(&[("q", query.q.as_str()), ("limit", limit.as_str())])
            .header("accept", "application/json")
            .send_json::<ModuleAnswer>()
    });
    let results = join_all(calls).await;
    if results
        .iter()
        .any(|result| matches!(result, Err(error) if error.status() == Some(401)))
    {
        return Err(HttpError::new(401));
    }
    let mut answer = GlobalSearchResponse {
        groups: Vec::new(),
        unavailable: Vec::new(),
    };
    for ((module, service), result) in SEARCH_MODULES.iter().zip(results) {
        match result {
            Ok(found) if found.items.is_empty() => {}
            Ok(found) => answer.groups.push(SearchGroup {
                module,
                items: found.items,
            }),
            Err(error) => {
                answer.unavailable.push(module);
                tracing::warn!(
                    request_id = current_request_id().as_deref(),
                    upstream = service,
                    error = %describe_error(&error),
                    "search upstream unavailable"
                );
            }
        }
    }
    Ok(HttpResponse::Ok().json(answer))
}
