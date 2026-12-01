//! Token refusals on every operation of the user module (`/me`, `/session`, `/user`, `/admin`, `/search`): a missing
//! or forged token gets its 401 from the BFF itself, before any upstream call; a genuine token of the same shape gets
//! past the check (control), so the 401s come from the token alone.

mod support;

use actix_web::http::Method;
use actix_web::test::{call_service, init_service, TestRequest};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bff_mairie360::{app, openapi};
use ed25519_dalek::SigningKey;
use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
use serde_json::{json, Value};
use serial_test::serial;
use support::{sign, signing_key, token, with_env};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PREFIXES: [&str; 5] = ["/me", "/session", "/user", "/admin", "/search"];

fn encode(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(value.to_string())
}

fn claims(sub: &Value, exp: u64) -> Value {
    json!({"sub": sub, "exp": exp, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE})
}

fn in_an_hour() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600
}

/// A token signed by Core's key with these claims.
fn signed(claims: &Value) -> String {
    let key = signing_key();
    sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        claims,
    )
}

fn forged_headers() -> Vec<(&'static str, String)> {
    let genuine = token(1, "Admin");
    let parts: Vec<&str> = genuine.split('.').collect();
    let foreign = SigningKey::from_bytes(&[7u8; 32]);
    let foreign_token = sign(
        &foreign,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&foreign.verifying_key())}),
        &claims(&json!("1"), in_an_hour()),
    );
    vec![
        ("another scheme", format!("Basic {genuine}")),
        ("a token without scheme", genuine.clone()),
        ("an empty bearer", "Bearer ".to_owned()),
        ("garbage", "Bearer not.a.jwt".to_owned()),
        ("another key", format!("Bearer {foreign_token}")),
        (
            "an HS256 token",
            format!(
                "Bearer {}.{}.{}",
                encode(&json!({"alg": "HS256", "typ": "JWT"})),
                parts[1],
                URL_SAFE_NO_PAD.encode([1u8; 32])
            ),
        ),
        (
            "an expired token",
            format!("Bearer {}", signed(&claims(&json!("1"), 1_000_000))),
        ),
        (
            "alg none",
            format!(
                "Bearer {}.{}.",
                encode(&json!({"alg": "none", "typ": "JWT"})),
                encode(&claims(&json!("1"), 4_102_444_800))
            ),
        ),
        (
            "a payload swapped under a valid signature",
            format!(
                "Bearer {}.{}.{}",
                parts[0],
                encode(&claims(&json!("2"), 4_102_444_800)),
                parts[2]
            ),
        ),
        (
            "an RSA algorithm",
            format!(
                "Bearer {}.{}.{}",
                encode(&json!({"alg": "RS256", "typ": "JWT"})),
                parts[1],
                parts[2]
            ),
        ),
        (
            "another issuer",
            format!(
                "Bearer {}",
                signed(
                    &json!({"sub": "1", "exp": in_an_hour(), "iss": "another-service", "aud": SESSION_JWT_AUDIENCE})
                )
            ),
        ),
        (
            "another audience",
            format!(
                "Bearer {}",
                signed(
                    &json!({"sub": "1", "exp": in_an_hour(), "iss": SESSION_JWT_ISSUER, "aud": format!("{SESSION_JWT_AUDIENCE}-other")})
                )
            ),
        ),
        (
            "a non-numeric subject",
            format!("Bearer {}", signed(&claims(&json!("admin"), in_an_hour()))),
        ),
    ]
}

/// `(method, concrete uri, label)` of every operation of the module.
fn operations() -> Vec<(Method, String, String)> {
    let paths = openapi::document()["paths"].as_object().unwrap();
    let mut found = Vec::new();
    for (route, item) in paths {
        if !PREFIXES
            .iter()
            .any(|prefix| route == prefix || route.starts_with(&format!("{prefix}/")))
        {
            continue;
        }
        for verb in item.as_object().unwrap().keys() {
            let Ok(verb) = Method::from_bytes(verb.to_ascii_uppercase().as_bytes()) else {
                continue;
            };
            let uri = route
                .split('/')
                .map(|segment| {
                    if segment.starts_with('{') {
                        "7"
                    } else {
                        segment
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            found.push((verb.clone(), uri, format!("{verb} {route}")));
        }
    }
    found
}

/// Stands for every upstream: fails every call, so a genuine token ends in a 502 (or 400), never a 401.
async fn failing_upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    server
}

#[actix_web::test]
#[serial]
async fn every_operation_of_the_module_is_secured() {
    let operations = operations();
    assert_eq!(operations.len(), 48, "operations of the user module");
    let document = openapi::document();
    let global = document["security"].as_array().map_or(0, Vec::len);
    for (verb, _, label) in &operations {
        let route = label.split_once(' ').unwrap().1;
        let security = document["paths"][route][verb.as_str().to_ascii_lowercase()]["security"]
            .as_array()
            .map_or(global, Vec::len);
        assert!(security > 0, "{label} is public");
    }
}

#[actix_web::test]
#[serial]
async fn every_operation_refuses_a_missing_or_forged_token_without_any_upstream_call() {
    let upstream = failing_upstream().await;
    with_env(Some(&upstream.uri()), async {
        let service = init_service(app()).await;
        let forged = forged_headers();
        for (verb, uri, label) in operations() {
            let mut attempts: Vec<(&str, Option<&str>)> = vec![("no token", None)];
            attempts.extend(
                forged
                    .iter()
                    .map(|(name, header)| (*name, Some(header.as_str()))),
            );
            for (name, authorization) in attempts {
                let mut request = TestRequest::default()
                    .method(verb.clone())
                    .uri(&uri)
                    .set_json(json!({}));
                if let Some(authorization) = authorization {
                    request = request.insert_header(("authorization", authorization));
                }
                let response = call_service(&service, request.to_request()).await;
                assert_eq!(response.status(), 401, "{label} with {name}");
                assert_eq!(
                    response.headers().get("cache-control").unwrap(),
                    "no-store",
                    "{label} with {name}"
                );
            }
        }
    })
    .await;
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[actix_web::test]
#[serial]
async fn every_operation_lets_a_genuine_token_through_the_session_check() {
    let upstream = failing_upstream().await;
    with_env(Some(&upstream.uri()), async {
        let service = init_service(app()).await;
        let genuine = format!("Bearer {}", token(1, "Admin"));
        for (verb, uri, label) in operations() {
            let request = TestRequest::default()
                .method(verb)
                .uri(&uri)
                .insert_header(("authorization", genuine.as_str()))
                .set_json(json!({}))
                .to_request();
            let status = call_service(&service, request).await.status();
            assert_ne!(status, 401, "{label}");
            assert_ne!(status, 404, "{label}");
        }
    })
    .await;
}
