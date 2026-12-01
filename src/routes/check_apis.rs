//! `GET /check_apis`: probes the `/health` route of every upstream API, without a session, at the address of the real
//! calls (`<SERVICE>_URL` + `<SERVICE>_PORT`). 200 when all answer, 502 otherwise; the network detail is only logged.

use std::time::Duration;

use actix_web::{web, HttpResponse};
use mairie360_bffs_lib::check_apis::{check_apis, health_probe};

/// Timeout of each probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The answer's key and the service of every upstream, in the order of the contract's `CheckApisResponse`.
pub const UPSTREAMS: [(&str, &str); 6] = [
    ("core_api", "CORE_API"),
    ("project_api", "PROJECT_API"),
    ("calendar_api", "CALENDAR_API"),
    ("message_api", "MESSAGE_API"),
    ("elearning_api", "ELEARNING_API"),
    ("auth_api", "AUTH_API"),
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route("/check_apis", web::get().to(handler));
}

async fn handler() -> HttpResponse {
    let probes = UPSTREAMS
        .iter()
        .map(|(name, service)| health_probe(name, service, "/health", PROBE_TIMEOUT))
        .collect();
    check_apis(probes).await
}
