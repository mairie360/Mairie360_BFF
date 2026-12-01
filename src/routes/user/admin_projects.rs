//! `GET /admin/projects-without-group`: the projects left without a group (created before groups were required, or
//! whose group was deleted), for the groups tab of the administration. Unlike every other `/admin` route it accepts
//! the Admin **and** Maire roles, like the project module's own `GET /project-groups/projects-without-group`, whose
//! Project API read it repeats in process (no BFF calls another BFF).

use std::time::Duration;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::roles::{canonical_role, is_admin_role};
use mairie360_bffs_lib::upstream::{as_caller, call_upstream, CallOptions};
use serde::Deserialize;
use serde_json::json;

use super::admin_guard::require_role;

const PROJECT_API: &str = "PROJECT_API";
/// Timeout of the Project API calls of the project module.
const PROJECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Registered before the `/admin` scope, so its administrator guard does not run for this route.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route(
        "/admin/projects-without-group",
        web::get()
            .to(projects_without_group)
            .wrap(from_fn(no_store)),
    );
}

#[derive(Deserialize)]
struct ProjectWithoutGroup {
    id: i64,
    name: String,
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct ProjectsWithoutGroup {
    projects: Vec<ProjectWithoutGroup>,
}

fn admin_or_mayor(role: &str) -> bool {
    is_admin_role(role) || canonical_role(role) == Some("Maire")
}

async fn projects_without_group(req: HttpRequest) -> HttpResult<HttpResponse> {
    require_role(
        req.headers(),
        admin_or_mayor,
        "Administrator or mayor role required",
    )
    .await?;
    let project = as_caller(PROJECT_API, req.headers())?.timeout(PROJECT_TIMEOUT);
    let found: ProjectsWithoutGroup = call_upstream(
        PROJECT_API,
        CallOptions::declared(&[401, 403]).with_retry(),
        || {
            project
                .get("/api/v1/project-groups/projects-without-group/")
                .send_json()
        },
    )
    .await?;
    let projects: Vec<_> = found
        .projects
        .into_iter()
        .map(|project| {
            json!({
                "id": format!("project-{}", project.id),
                "title": project.name,
                "createdAt": project.created_at,
            })
        })
        .collect();
    Ok(HttpResponse::Ok().json(json!({ "total": projects.len(), "projects": projects })))
}
