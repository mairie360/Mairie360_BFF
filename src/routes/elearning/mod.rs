//! E-learning module (`/elearning/*`, upstream E-learning API, the caller's profile from Core API). Every route is
//! behind `noStore` + `requireSession`: the 401 comes before any validation or upstream call.

mod admin;
mod admin_body;
mod js;
mod learner;
mod schemas;
mod shape;
mod upstream;
mod validate;

use actix_web::middleware::from_fn;
use actix_web::web;
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::errors::not_found_handler;
use mairie360_bffs_lib::session::require_session;

/// A scope of the module, mounted like `app.use(prefix, noStore, requireSession, router)`: an unknown path below it
/// answers the JSON 404 once the session is checked.
macro_rules! session_scope {
    ($prefix:expr $(, $route:expr)* $(,)?) => {
        web::scope($prefix)
            $(.service($route))*
            .default_service(web::to(not_found_handler))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store))
    };
}

/// Mounts the routes, in the order of the Express app.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(session_scope!(
        "/elearning/catalog",
        web::resource("").route(web::get().to(learner::catalog)),
    ))
    // Read-only: `PATCH /elearning/profile` is the JSON 404 (a user edits their profile in Settings).
    .service(session_scope!(
        "/elearning/profile",
        web::resource("").route(web::get().to(learner::profile)),
    ))
    .service(session_scope!(
        "/elearning/courses",
        web::resource("/{courseId}/contents/{contentId}/complete")
            .route(web::post().to(learner::complete_content)),
        web::resource("/{courseId}/rating").route(web::post().to(learner::rate)),
        web::resource("/{courseId}/reviews")
            .route(web::get().to(learner::reviews))
            .route(web::post().to(learner::review)),
        web::resource("/{courseId}/start").route(web::post().to(learner::start)),
        web::resource("/{courseId}/certificate").route(web::get().to(learner::certificate)),
        web::resource("/{courseId}/chapters/{chapterId}/contents/{contentId}/file")
            .route(web::get().to(learner::content_file)),
    ))
    .service(session_scope!(
        "/elearning/training-time",
        web::resource("").route(web::get().to(learner::training)),
    ))
    .service(session_scope!(
        "/elearning/certificates",
        web::resource("").route(web::get().to(learner::certificates)),
    ))
    .service(session_scope!(
        "/elearning/admin/courses",
        web::resource("").route(web::post().to(admin::create_course)),
        web::resource("/{courseId}")
            .route(web::patch().to(admin::update_course))
            .route(web::delete().to(admin::delete_course)),
        web::resource("/{courseId}/reminders").route(web::post().to(admin::send_reminders)),
        web::resource("/{courseId}/learners")
            .route(web::get().to(admin::learners))
            .route(web::post().to(admin::enrol_learners)),
        web::resource("/{courseId}/learners/{userId}")
            .route(web::delete().to(admin::remove_learner)),
    ))
    .service(session_scope!(
        "/elearning/admin/uploads",
        web::resource("").route(web::post().to(admin::sign_upload)),
    ))
    .service(session_scope!(
        "/elearning/admin/agents",
        web::resource("").route(web::get().to(admin::agents)),
    ))
    .service(session_scope!(
        "/elearning/admin/stats",
        web::resource("").route(web::get().to(admin::stats)),
    ));
}
