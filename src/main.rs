use actix_web::HttpServer;
use bff_mairie360::{app_with, routes, startup};
use mairie360_bffs_lib::logger::init_logging;
use mairie360_bffs_lib::SHUTDOWN_TIMEOUT_SECS;
use mimalloc::MiMalloc;

/// The image is linked against musl, whose allocator takes a global lock on every allocation and keeps
/// freed memory: mimalloc replaces it for the whole process.
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

/// Listens on `PORT` (4000) and, on SIGTERM, drains the requests in flight for at most ten seconds.
#[actix_web::main]
async fn main() -> std::io::Result<()> {
    dotenvy::dotenv().ok();
    init_logging("bff-mairie360");
    if let Err(message) = startup::assert_startup_configuration() {
        tracing::error!(error = %message, "startup refused");
        std::process::exit(1);
    }
    let flags = startup::feature_flags();
    let port = startup::listen_port();
    let server = HttpServer::new(move || app_with(flags.clone(), routes::configure))
        .bind(("0.0.0.0", port))?
        .shutdown_timeout(SHUTDOWN_TIMEOUT_SECS)
        .run();
    tracing::info!(port, docs = "/docs", "server listening");
    server.await
}
