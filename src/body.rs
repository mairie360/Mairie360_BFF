//! JSON bodies read like Express' `express.json()` before routing: a JSON request whose body is too large (413) or
//! malformed (400) gets the error envelope on any path, and a handler reads the parsed value with [`JsonBody`].

use std::future::{ready, Ready};

use actix_web::body::{EitherBody, MessageBody};
use actix_web::dev::{Payload, ServiceRequest, ServiceResponse};
use actix_web::http::header;
use actix_web::middleware::Next;
use actix_web::web::BytesMut;
use actix_web::{Error, FromRequest, HttpMessage, HttpRequest};
use futures_util::StreamExt;
use mairie360_bffs_lib::validation::{json_body, JSON_BODY_LIMIT};
use serde_json::Value;

/// The JSON body of the request: `None` when the content type is not JSON (Express' `undefined`), `{}` when empty.
#[derive(Debug, Clone, Default)]
pub struct JsonBody(pub Option<Value>);

impl FromRequest for JsonBody {
    type Error = Error;
    type Future = Ready<Result<Self, Error>>;

    fn from_request(req: &HttpRequest, _payload: &mut Payload) -> Self::Future {
        ready(Ok(req
            .extensions()
            .get::<Self>()
            .cloned()
            .unwrap_or_default()))
    }
}

/// `application/json` or `application/*+json`, as `express.json()` accepts.
fn is_json(req: &ServiceRequest) -> bool {
    req.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| {
            let mime = mime.trim().to_ascii_lowercase();
            mime == "application/json"
                || (mime.starts_with("application/") && mime.ends_with("+json"))
        })
}

/// Middleware: buffers and parses a JSON body (at most [`JSON_BODY_LIMIT`] bytes). Other bodies (multipart, images)
/// are left to the handler.
///
/// # Errors
/// A payload read error.
pub async fn parse_json_body(
    mut req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<EitherBody<impl MessageBody>>, Error> {
    if is_json(&req) {
        let mut payload = req.take_payload();
        let mut buffer = BytesMut::new();
        while let Some(chunk) = payload.next().await {
            buffer.extend_from_slice(&chunk?);
            if buffer.len() > JSON_BODY_LIMIT {
                break;
            }
        }
        match json_body(req.request(), &buffer) {
            Ok(value) => {
                req.extensions_mut().insert(JsonBody(value));
            }
            Err(error) => return Ok(req.error_response(error).map_into_right_body()),
        }
    }
    next.call(req)
        .await
        .map(ServiceResponse::map_into_left_body)
}
