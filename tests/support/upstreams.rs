//! Helpers of the dashboard and settings suites: one wiremock server stands for every upstream API (their paths are
//! distinct), with per-test overrides and environment changes.
#![allow(dead_code)]

use std::future::Future;

use actix_web::dev::ServiceResponse;
use actix_web::test::{call_service, init_service, TestRequest};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::support::{env, json_of};

/// An address where nothing listens.
pub const UNREACHABLE: &str = "http://127.0.0.1:1";

/// Answers `method path` with `response` (`priority` 1 overrides the defaults, mounted at 5).
pub async fn on(
    server: &MockServer,
    verb: &str,
    route: &str,
    response: impl Respond + 'static,
    priority: u8,
) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(response)
        .with_priority(priority)
        .mount(server)
        .await;
}

/// A default answer of the scenario.
pub async fn default(
    server: &MockServer,
    verb: &str,
    route: &str,
    response: impl Respond + 'static,
) {
    on(server, verb, route, response, 5).await;
}

/// A per-test answer, chosen over the defaults.
pub async fn answer(
    server: &MockServer,
    verb: &str,
    route: &str,
    response: impl Respond + 'static,
) {
    on(server, verb, route, response, 1).await;
}

pub fn json(status: u16, body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

/// An upstream error: plain text, never relayed.
pub fn text_error(status: u16, text: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_raw(text.as_bytes().to_vec(), "text/plain; charset=utf-8")
}

/// A 429 with its `Retry-After`.
pub fn rate_limited(retry_after: &str) -> ResponseTemplate {
    text_error(429, "Too many requests").insert_header("Retry-After", retry_after)
}

/// The environment of a test: every upstream at `upstream`, then `overrides` (`None` removes a variable).
pub fn env_with(
    upstream: &str,
    overrides: &[(&str, Option<&str>)],
) -> Vec<(String, Option<String>)> {
    let mut vars: Vec<(String, Option<String>)> = env(Some(upstream))
        .into_iter()
        .filter(|(name, _)| !overrides.iter().any(|(key, _)| key == name))
        .collect();
    vars.extend(
        overrides
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.map(str::to_owned))),
    );
    if !overrides.iter().any(|(name, _)| *name == "MAIRIE_NAME") {
        vars.push(("MAIRIE_NAME".to_owned(), None));
    }
    vars
}

/// Runs `test` with [`env_with`] set.
pub async fn with_vars<F: Future<Output = R>, R>(
    upstream: &str,
    overrides: &[(&str, Option<&str>)],
    test: F,
) -> R {
    temp_env::async_with_vars(env_with(upstream, overrides), test).await
}

/// Sends `request` to the whole app and reads the answer.
pub async fn send(request: TestRequest) -> (u16, Value, actix_web::http::header::HeaderMap) {
    let service = init_service(bff_mairie360::app()).await;
    let response: ServiceResponse<_> = call_service(&service, request.to_request()).await;
    let headers = response.headers().clone();
    let (status, body) = json_of(response).await;
    (status, body, headers)
}

/// The requests the upstreams received, as `METHOD path`.
pub async fn received(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap_or_default()
}

pub async fn calls_to(server: &MockServer, verb: &str, route: &str) -> Vec<Request> {
    received(server)
        .await
        .into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == route)
        .collect()
}

pub fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
}

pub fn no_store(headers: &actix_web::http::header::HeaderMap) -> bool {
    headers
        .get(actix_web::http::header::CACHE_CONTROL)
        .is_some_and(|value| value == "no-store")
}
