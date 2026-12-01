//! Routes of the BFF, one module per former BFF.

pub mod check_apis;
pub mod health;

use actix_web::web;

/// Mounts every route of the contract.
pub fn configure(cfg: &mut web::ServiceConfig) {
    health::configure(cfg);
    check_apis::configure(cfg);
}
