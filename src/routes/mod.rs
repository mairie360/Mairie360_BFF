//! Routes of the BFF, one module per former BFF.

pub mod calendar;
pub mod check_apis;
pub mod dashboard;
pub mod elearning;
pub mod health;
pub mod message;
pub mod notification;
pub mod project;
pub mod settings;
pub mod user;

use actix_web::web;

/// Mounts every route of the contract.
pub fn configure(cfg: &mut web::ServiceConfig) {
    health::configure(cfg);
    check_apis::configure(cfg);
    user::configure(cfg);
    project::configure(cfg);
    calendar::configure(cfg);
    elearning::configure(cfg);
    dashboard::configure(cfg);
    settings::configure(cfg);
    notification::configure(cfg);
    // Last: its paths are mounted at the root.
    message::configure(cfg);
}
