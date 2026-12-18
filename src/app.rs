//! The actix application: shared middlewares, documentation, routes and the JSON 404.

use actix_web::body::MessageBody;
use actix_web::dev::{ServiceFactory, ServiceRequest, ServiceResponse};
use actix_web::http::uri::{PathAndQuery, Uri};
use actix_web::middleware::{from_fn, Next};
use actix_web::{web, App, Error, HttpResponse};
use mairie360_bffs_lib::errors::not_found_handler;
use mairie360_bffs_lib::features::FeatureFlags;
use mairie360_bffs_lib::logger::request_logger;
use mairie360_bffs_lib::security::{error_envelope, security_headers, DOCS_PATH};
use utoipa_swagger_ui::{Config, SwaggerUi};

use crate::body::parse_json_body;
use crate::{openapi, routes};

/// The application, with the feature flags of `FEATURE_FLAGS` (the binary reads them once in `main` and calls
/// [`app_with`]).
pub fn app() -> App<
    impl ServiceFactory<
        ServiceRequest,
        Config = (),
        Response = ServiceResponse<impl MessageBody>,
        Error = Error,
        InitError = (),
    >,
> {
    app_with(FeatureFlags::from_env(), routes::configure)
}

/// The application serving the routes `configure` mounts (`routes::configure`), with the feature flags `flags`
/// registered as `web::Data<FeatureFlags>` (MAIR-1462). Middlewares, outermost first: request log and
/// `X-Request-Id`, security headers, error envelope of the framework errors, trailing slash, JSON body.
pub fn app_with(
    flags: FeatureFlags,
    configure: impl FnOnce(&mut web::ServiceConfig),
) -> App<
    impl ServiceFactory<
        ServiceRequest,
        Config = (),
        Response = ServiceResponse<impl MessageBody>,
        Error = Error,
        InitError = (),
    >,
> {
    App::new()
        .app_data(web::Data::new(flags))
        .route("/openapi.json", web::get().to(openapi::serve_document))
        .route("/swagger.json", web::get().to(openapi::serve_document))
        .route(DOCS_PATH, web::get().to(docs_redirect))
        .service(SwaggerUi::new("/docs/{_:.*}").config(Config::from("/openapi.json")))
        .configure(configure)
        .default_service(web::to(not_found_handler))
        .wrap(from_fn(parse_json_body))
        .wrap(from_fn(trim_trailing_slash))
        .wrap(from_fn(error_envelope))
        .wrap(from_fn(security_headers))
        .wrap(from_fn(request_logger))
}

/// `/docs` -> `/docs/`, where Swagger UI is served.
async fn docs_redirect() -> HttpResponse {
    HttpResponse::MovedPermanently()
        .insert_header(("Location", format!("{DOCS_PATH}/")))
        .finish()
}

/// Express routes match with or without a trailing slash (`/health/` is `/health`): the path is trimmed before
/// routing, except under `/docs`, whose files are served below `/docs/`.
///
/// # Errors
/// Those of the inner services.
pub async fn trim_trailing_slash(
    mut req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let path = req.path();
    if path.len() > 1 && path.ends_with('/') && !path.starts_with(DOCS_PATH) {
        let trimmed = path.trim_end_matches('/');
        let trimmed = if trimmed.is_empty() { "/" } else { trimmed };
        let path_and_query = match req.uri().query() {
            Some(query) => format!("{trimmed}?{query}"),
            None => trimmed.to_owned(),
        };
        if let Ok(path_and_query) = PathAndQuery::from_maybe_shared(path_and_query) {
            let mut parts = req.head().uri.clone().into_parts();
            parts.path_and_query = Some(path_and_query);
            if let Ok(uri) = Uri::from_parts(parts) {
                req.match_info_mut().get_mut().update(&uri);
                req.head_mut().uri = uri;
            }
        }
    }
    next.call(req).await
}
