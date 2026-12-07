//! `GET /admin/projects-without-group`: the projects left without a group (created before groups were required, or
//! whose group was deleted), for the groups tab of the administration. Unlike every other `/admin` route it accepts
//! the Admin **and** Maire roles, like the project module's own `GET /project-groups/projects-without-group`, whose
//! Project API read it repeats in process (no BFF calls another BFF).

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::{authorization, no_store};
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::roles::{canonical_role, profile_is_admin};
use serde_json::json;

use super::admin_guard::require_role;
use crate::routes::project::api::Caller;
use crate::routes::project::list_projects_without_group;

/// Project API statuses relayed as is (Project API answers 403 to the roles other than Admin and Maire).
const RELAYED: &[u16] = &[401, 403];

/// Registered before the `/admin` scope, so its administrator guard does not run for this route.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route(
        "/admin/projects-without-group",
        web::get()
            .to(projects_without_group)
            .wrap(from_fn(no_store)),
    );
}

/// Core's administrator flag, or a role standing for the mayor among the roles of the profile.
fn admin_or_mayor(me: &serde_json::Value) -> bool {
    profile_is_admin(me)
        || me
            .get("roles")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|roles| {
                roles
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .any(|role| canonical_role(role) == Some("Maire"))
            })
}

async fn projects_without_group(req: HttpRequest) -> HttpResult<HttpResponse> {
    require_role(
        req.headers(),
        admin_or_mayor,
        "Administrator or mayor role required",
    )
    .await?;
    let caller = Caller {
        authorization: authorization(req.headers())?,
        declared: RELAYED,
    };
    let projects = list_projects_without_group(&caller).await?;
    Ok(HttpResponse::Ok().json(json!({ "total": projects.len(), "projects": projects })))
}
