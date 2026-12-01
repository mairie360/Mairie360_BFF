//! Answers built from a Core API answer, as the Express BFF built them from axios responses.

use actix_web::http::StatusCode;
use actix_web::HttpResponse;
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::upstream::UpstreamBytes;
use serde_json::{json, Value};

use super::whitelist::whitelist;

/// The body of an answer as axios reads it: `None` when empty, the parsed JSON when it parses (whatever the content
/// type), else the text itself.
#[must_use]
pub fn axios_data(body: &[u8]) -> Option<Value> {
    if body.is_empty() {
        return None;
    }
    Some(
        serde_json::from_slice(body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into_owned())),
    )
}

/// A Core answer relayed with its status: empty when Core answered 204 or nothing, a text wrapped in
/// `{ "message": ... }`, and, with a `schema`, reduced to the contract's fields (502 when it does not match).
///
/// # Errors
/// 502 when the body does not match `schema`.
pub fn forward(answer: &UpstreamBytes, schema: Option<&Value>) -> HttpResult<HttpResponse> {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::OK);
    let data = match axios_data(&answer.body) {
        Some(data) if answer.status != 204 => data,
        _ => return Ok(HttpResponse::build(status).finish()),
    };
    let body = match data {
        Value::String(text) => json!({ "message": text }),
        other => other,
    };
    let body = match schema {
        Some(schema) => whitelist(schema, &body)?,
        None => body,
    };
    Ok(HttpResponse::build(status).json(body))
}

/// `200` with `body` reduced to `schema`.
///
/// # Errors
/// 502 when `body` does not match `schema`.
pub fn ok_whitelisted(schema: &Value, body: &Value) -> HttpResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(whitelist(schema, body)?))
}

/// JavaScript truthiness of an axios `data`.
#[must_use]
pub fn truthy(data: Option<&Value>) -> bool {
    match data {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}
