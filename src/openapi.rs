//! The OpenAPI contract of the BFF. `contracts/openapi.json` is the source: it is served as is at `/openapi.json` and
//! `/swagger.json`, printed by `cargo open_api` for the published `@mairie360/bff-mairie360-openapi` package, and the
//! tests check that every one of its operations is routed and that the answers match its schemas.

use std::sync::OnceLock;

use actix_web::{http::header::ContentType, HttpResponse};
use serde_json::Value;

/// The committed contract, byte for byte.
pub const CONTRACT: &str = include_str!("../contracts/openapi.json");

/// The parsed contract (keys in file order).
///
/// # Panics
/// Never at runtime: the tests parse the same constant.
pub fn document() -> &'static Value {
    static DOCUMENT: OnceLock<Value> = OnceLock::new();
    DOCUMENT.get_or_init(|| {
        serde_json::from_str(CONTRACT).expect("contracts/openapi.json is valid JSON")
    })
}

/// `GET /openapi.json` and `GET /swagger.json`: the contract on one line, as Express' `res.json` sent it.
pub async fn serve_document() -> HttpResponse {
    static COMPACT: OnceLock<String> = OnceLock::new();
    let body = COMPACT.get_or_init(|| document().to_string());
    HttpResponse::Ok()
        .content_type(ContentType::json())
        .body(body.as_str())
}
