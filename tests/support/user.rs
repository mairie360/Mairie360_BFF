//! Fixtures of the user module tests: Core API answers and the requests of the whole app.
#![allow(dead_code)]

use actix_web::http::Method;
use actix_web::test::{call_service, init_service, TestRequest};
use bff_mairie360::app;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::json_of;

pub fn group(id: i64) -> Value {
    json!({"id": id, "name": format!("Groupe {id}"), "description": format!("Description {id}"), "owner_id": 1})
}

pub fn role(id: i64, name: &str) -> Value {
    json!({"id": id, "name": name, "description": "Role", "can_be_deleted": true, "modules": ["dashboard"]})
}

/// Core's `GET /api/v1/user/me/` of a user with `role`; `is_admin` is Core's `is_admin()`, true for the system role
/// `Admin` only.
pub fn me(role: &str) -> Value {
    let modules = if role == "Admin" {
        json!([
            "dashboard",
            "projects",
            "calendar",
            "messages",
            "training",
            "admin",
            "settings"
        ])
    } else {
        json!(["dashboard"])
    };
    json!({
        "email": "alice@mairie.test",
        "first_name": "Alice",
        "last_name": "Martin",
        "phone": "+33123456789",
        "role": role,
        "roles": [role],
        "is_admin": role == "Admin",
        "status": "active",
        "groups": [group(1)],
        "has_photo": false,
        "modules": modules,
    })
}

pub fn session(id: &str) -> Value {
    json!({
        "id": id,
        "device_info": "Firefox",
        "ip_address": "127.0.0.1",
        "created_at": "2026-01-01T00:00:00Z",
        "expires_at": "2026-02-01T00:00:00Z",
        "revoked_at": null,
    })
}

pub fn admin_user_row(id: i64) -> Value {
    json!({
        "id": id,
        "first_name": "Admin",
        "last_name": "User",
        "email": "admin@mairie360.fr",
        "phone_number": null,
        "status": "active",
        "account_status": "active",
        "is_archived": false,
        "role": {"id": 1, "name": "Admin"},
        "roles": [{"id": 1, "name": "Admin"}],
        "active_sessions": 0,
        "last_login_at": null,
        "two_factor": {"methods": [], "last_verified_at": null},
        "service": null,
    })
}

pub fn admin_users_page(users: &[Value]) -> Value {
    json!({"users": users, "page": 1, "page_size": 20, "total": users.len(), "total_pages": 1})
}

/// Mounts Core's `/api/v1/user/me/` answering `me(role)`.
pub async fn mount_me(server: &MockServer, role: &str) {
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(me(role)))
        .mount(server)
        .await;
}

/// Mounts `verb path` answering `status` with `body` (no body when `Null`).
pub async fn mount(server: &MockServer, verb: &str, route: &str, status: u16, body: Value) {
    let mut answer = ResponseTemplate::new(status);
    if !body.is_null() {
        answer = answer.set_body_json(body);
    }
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(answer)
        .mount(server)
        .await;
}

/// Sends `verb uri` to the whole app with `authorization` and `body`; returns the status, the JSON body and the
/// `Cache-Control` header.
pub async fn send(
    verb: Method,
    uri: &str,
    authorization: Option<&str>,
    body: Option<Value>,
) -> (u16, Value, Option<String>) {
    let service = init_service(app()).await;
    let mut request = TestRequest::default().method(verb).uri(uri);
    if let Some(authorization) = authorization {
        request = request.insert_header(("authorization", authorization));
    }
    if let Some(body) = body {
        request = request.set_json(body);
    }
    let response = call_service(&service, request.to_request()).await;
    let cache = response
        .headers()
        .get("cache-control")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let (status, body) = json_of(response).await;
    (status, body, cache)
}

/// The requests Core received, as `METHOD path?query`.
pub async fn received(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| {
            let query = request
                .url
                .query()
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            format!("{} {}{query}", request.method, request.url.path())
        })
        .collect()
}

/// The JSON body of the last request Core received on `route`.
pub async fn last_body(server: &MockServer, route: &str) -> Value {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|request| request.url.path() == route)
        .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
        .unwrap_or(Value::Null)
}

/// The paths of the details of a 400.
pub fn detail_paths(body: &Value) -> Vec<String> {
    body["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|detail| detail["path"].as_str().map(str::to_owned))
        .collect()
}

/// [`crate::support::assert_contract`] for path templates with parameters: the schema is copied under a plain key of
/// the root, since a `$ref` pointer holding `{` / `}` is not a valid URI for the validator.
pub fn assert_user_contract(verb: &str, route: &str, status: u16, body: &Value) {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static VALIDATORS: OnceLock<Mutex<HashMap<String, jsonschema::Validator>>> = OnceLock::new();
    let document = bff_mairie360::openapi::document();
    let verb = verb.to_ascii_lowercase();
    let responses = &document["paths"][route][&verb]["responses"];
    assert!(
        responses.is_object(),
        "{verb} {route} is not in the contract"
    );
    let key = if responses.get(status.to_string()).is_some() {
        status.to_string()
    } else {
        "default".to_owned()
    };
    let schema = &responses[&key]["content"]["application/json"]["schema"];
    assert!(
        schema.is_object(),
        "{verb} {route} {status}: no JSON schema in the contract"
    );
    let mut validators = VALIDATORS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let validator = validators
        .entry(format!("{verb} {route} {key}"))
        .or_insert_with(|| {
            let mut root = document.clone();
            root["x-checked-schema"] = schema.clone();
            root["$ref"] = Value::String("#/x-checked-schema".to_owned());
            jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .build(&root)
                .expect("contract schema")
        });
    let errors: Vec<String> = validator
        .iter_errors(body)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{verb} {route} {status} does not match the contract: {errors:#?}\n{body:#}"
    );
}
