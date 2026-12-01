//! The user module, upstream Core API: the session context (`/me`, `/session/me`), the signed-in agent's routes
//! (`/user/*`: public card, passkey creation, stolen-session report and alert), the administration (`/admin/*`) and the
//! global search of the shared header (`/search`), and the renewal and end of a session relayed to the authentication API
//! (`/auth/refresh`, `/auth/logout`) for the front that owns the session cookies.
//!
//! Mounting follows the Express app it replaces:
//! - `/me` and `/session/me` check the session per route, so `/session/<unknown>` stays the JSON 404;
//! - `/user/*` checks the session for the whole prefix, so an unknown `/user/*` path is a 401 without a session;
//! - `/admin/*` runs the administrator guard on the whole prefix, before any validation, except
//!   `GET /admin/projects-without-group`, which has its own Admin or Maire check;
//! - `/search` checks the session per route.
//!
//! Every method is registered as its own route (`.route(path, web::<method>())`): its method guard then belongs to
//! the resource, so a wrong method falls through to the JSON 404 like Express, instead of an empty 405.

mod account;
mod admin;
mod admin_guard;
mod admin_projects;
mod answer;
mod search;
mod session;
pub mod session_owner;
pub mod validate;
pub mod whitelist;

use actix_web::web;

/// Upstream service of every route of this module but the projects without a group and the search.
pub const CORE_API: &str = "CORE_API";

/// Core API's paginated lists take `limit` 1 to 500 (100 by default) and `offset` 0 to 1 000 000; the BFF's own
/// reads (membership checks, the groups of `/me`) use the largest page.
pub const CORE_MAX_LIMIT: i64 = 500;
pub const CORE_MAX_OFFSET: i64 = 1_000_000;

/// Mounts the routes of the module.
pub fn configure(cfg: &mut web::ServiceConfig) {
    session::configure(cfg);
    session_owner::configure(cfg);
    account::configure(cfg);
    admin_projects::configure(cfg);
    admin::configure(cfg);
    search::configure(cfg);
}
