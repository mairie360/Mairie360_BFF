//! Project module: `/projects-page`, `/projects-tasks`, `/projects`, `/project-templates` and `/project-groups`, upstream Project API
//! (and Core API for the caller's profile and the directory of agents).
//!
//! Every route is session-bound: never cached, 401 before any validation or upstream call without a verified session,
//! then the caller's role is resolved once per request ([`context::project_user_context`]).

pub mod access;
pub mod api;
pub mod context;
pub mod dates;
pub mod input;
pub mod mapping;
mod members;
mod pending_tasks;
mod projects;
pub mod schemas;
mod settings;
mod tasks;
pub mod writes;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::session::require_session;

pub use settings::list_projects_without_group;

/// A path parameter of the route (decoded).
fn param(req: &HttpRequest, name: &str) -> String {
    req.match_info().get(name).unwrap_or_default().to_owned()
}

/// A scope of the module: no-store outermost, then the session check, then the caller's context.
macro_rules! session_scope {
    ($path:expr) => {
        web::scope($path)
            .wrap(from_fn(context::project_user_context))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store))
    };
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(session_scope!("/projects-page").route("", web::get().to(projects::projects_page)));
    cfg.service(
        session_scope!("/projects-tasks").route("", web::get().to(pending_tasks::pending_tasks)),
    );
    // Mounted in the order of the Express routers: `bulk-delete` before the `/{projectId}` routes.
    cfg.service(
        session_scope!("/projects")
            .route("/bulk-delete", web::post().to(projects::bulk_delete))
            .route("/{projectId}", web::get().to(projects::project_details))
            .route("", web::post().to(projects::create_project_route))
            .route("/{projectId}", web::patch().to(projects::modify_project))
            .route(
                "/{projectId}",
                web::delete().to(projects::delete_project_route),
            )
            .route(
                "/{projectId}/duplicate",
                web::post().to(projects::duplicate_project),
            )
            .route(
                "/{projectId}/tasks",
                web::post().to(tasks::create_task_route),
            )
            .route(
                "/{projectId}/tasks/{taskId}",
                web::patch().to(tasks::modify_task),
            )
            .route(
                "/{projectId}/tasks/{taskId}/status",
                web::patch().to(tasks::modify_task_status),
            )
            .route(
                "/{projectId}/tasks/{taskId}",
                web::delete().to(tasks::delete_task_route),
            )
            .route(
                "/{projectId}/close",
                web::patch().to(projects::close_project),
            )
            .route(
                "/{projectId}/tasks/{taskId}/collaboration",
                web::get().to(tasks::task_collaboration),
            )
            .route(
                "/{projectId}/tasks/{taskId}/comments",
                web::post().to(tasks::add_task_comment_route),
            )
            .route(
                "/{projectId}/archived-tasks",
                web::get().to(tasks::archived_tasks),
            )
            .route(
                "/{projectId}/statuses",
                web::get().to(settings::list_statuses),
            )
            .route(
                "/{projectId}/statuses",
                web::post().to(settings::create_status),
            )
            .route(
                "/{projectId}/statuses/{statusId}",
                web::patch().to(settings::update_status),
            )
            .route(
                "/{projectId}/statuses/{statusId}",
                web::delete().to(settings::delete_status),
            )
            .route(
                "/{projectId}/milestones",
                web::get().to(members::list_milestones),
            )
            .route(
                "/{projectId}/milestones",
                web::post().to(members::create_milestone),
            )
            .route(
                "/{projectId}/milestones/{milestoneId}",
                web::patch().to(members::update_milestone),
            )
            .route(
                "/{projectId}/milestones/{milestoneId}",
                web::delete().to(members::delete_milestone),
            )
            .route("/{projectId}/members", web::post().to(members::add_member))
            .route(
                "/{projectId}/members/{userId}",
                web::patch().to(members::update_member),
            )
            .route(
                "/{projectId}/members/{userId}",
                web::delete().to(members::remove_member),
            )
            .route("/{projectId}/activity", web::get().to(members::activity))
            .route(
                "/{projectId}/comments",
                web::post().to(members::add_project_comment_route),
            ),
    );
    cfg.service(
        session_scope!("/project-templates")
            .route("", web::get().to(settings::templates))
            .route("", web::post().to(settings::create_template_route))
            .route(
                "/{templateId}",
                web::patch().to(settings::update_template_route),
            )
            .route(
                "/{templateId}",
                web::delete().to(settings::delete_template_route),
            ),
    );
    cfg.service(
        session_scope!("/project-groups")
            .route("", web::get().to(settings::groups))
            .route(
                "/projects-without-group",
                web::get().to(settings::projects_without_group),
            ),
    );
}
