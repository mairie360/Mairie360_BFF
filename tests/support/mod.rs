//! Shared test helpers: session tokens signed like Core, the upstream environment, the contract checks.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use actix_web::body::MessageBody;
use actix_web::dev::ServiceResponse;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bff_mairie360::openapi::document;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::EncodePublicKey;
use ed25519_dalek::{Signer, SigningKey};
use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
use serde_json::{json, Value};

pub use bff_mairie360::startup::UPSTREAM_SERVICES;

/// Core's signing key of the tests.
pub fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[42u8; 32])
}

/// The PEM the BFF receives in `JWT_PUBLIC_KEY`.
pub fn public_pem() -> String {
    signing_key()
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap()
}

/// A JWT signed with `key`, with the given header and claims.
pub fn sign(key: &SigningKey, header: &Value, claims: &Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(header.to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = key.sign(format!("{head}.{body}").as_bytes());
    format!(
        "{head}.{body}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

/// Decoded JOSE header and claims of a `Bearer <jwt>` value; panics on any other shape.
pub fn bearer_parts(value: &str) -> (Value, Value) {
    let token = value.strip_prefix("Bearer ").expect("a Bearer value");
    let mut parts = token.split('.');
    let mut decode = |what: &str| -> Value {
        let part = parts.next().unwrap_or_else(|| panic!("a JWT {what}"));
        serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(part)
                .unwrap_or_else(|_| panic!("a base64url {what}")),
        )
        .unwrap_or_else(|_| panic!("a JSON {what}"))
    };
    let header = decode("header");
    let claims = decode("payload");
    (header, claims)
}

/// Asserts that `actual` carries the session of `expected`: the same JOSE header and claims, `exp` aside, which may
/// differ by a few seconds when the two tokens were signed at different instants (a token whose expiry follows the
/// clock); each `exp` must still be a timestamp within a minute of the other.
#[allow(dead_code)]
pub fn assert_same_session(actual: &str, expected: &str) {
    let (actual_header, mut actual_claims) = bearer_parts(actual);
    let (expected_header, mut expected_claims) = bearer_parts(expected);
    assert_eq!(
        actual_header, expected_header,
        "JOSE header of the forwarded session"
    );
    let actual_exp = actual_claims
        .as_object_mut()
        .unwrap()
        .remove("exp")
        .and_then(|exp| exp.as_i64())
        .expect("an exp");
    let expected_exp = expected_claims
        .as_object_mut()
        .unwrap()
        .remove("exp")
        .and_then(|exp| exp.as_i64())
        .expect("an exp");
    assert!(
        (actual_exp - expected_exp).abs() <= 60,
        "exp {actual_exp} is not within a minute of {expected_exp}"
    );
    assert_eq!(
        actual_claims, expected_claims,
        "claims of the forwarded session"
    );
}

/// Expiry of the test tokens (2100-01-01): a fixed instant, so that two tokens of the same user and role are equal and
/// a test can compare the token an upstream received with a fresh one.
const TOKEN_EXPIRY: u64 = 4_102_444_800;

/// A session token of user `sub` with `role`, signed like Core.
pub fn token(sub: i64, role: &str) -> String {
    let key = signing_key();
    let exp = TOKEN_EXPIRY;
    sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        &json!({"sub": sub.to_string(), "role": role, "exp": exp, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE}),
    )
}

/// `Bearer <token>` of user `sub` with `role`.
pub fn bearer(sub: i64, role: &str) -> String {
    format!("Bearer {}", token(sub, role))
}

/// The environment of a test: Core's public key, every feature enabled (`FEATURE_FLAGS=*`, like the test stacks), and
/// every upstream at `upstream` (or none when `None`).
pub fn env(upstream: Option<&str>) -> Vec<(String, Option<String>)> {
    env_with_flags(upstream, Some("*"))
}

/// [`env`] with `FEATURE_FLAGS` set to `flags` (unset when `None`).
pub fn env_with_flags(
    upstream: Option<&str>,
    flags: Option<&str>,
) -> Vec<(String, Option<String>)> {
    let mut vars = vec![
        ("JWT_PUBLIC_KEY".to_owned(), Some(public_pem())),
        ("FEATURE_FLAGS".to_owned(), flags.map(str::to_owned)),
    ];
    for service in UPSTREAM_SERVICES {
        vars.push((format!("{service}_URL"), upstream.map(str::to_owned)));
        vars.push((format!("{service}_PORT"), None));
    }
    vars
}

/// Runs `test` with [`env`] set.
pub async fn with_env<F: std::future::Future<Output = R>, R>(upstream: Option<&str>, test: F) -> R {
    temp_env::async_with_vars(env(upstream), test).await
}

/// Runs `test` with [`env_with_flags`] set.
pub async fn with_env_and_flags<F: std::future::Future<Output = R>, R>(
    upstream: Option<&str>,
    flags: Option<&str>,
    test: F,
) -> R {
    temp_env::async_with_vars(env_with_flags(upstream, flags), test).await
}

/// The body of an answer as JSON (`Null` when empty or not JSON).
pub async fn json_of<B: MessageBody>(response: ServiceResponse<B>) -> (u16, Value) {
    let status = response.status().as_u16();
    let bytes = actix_web::test::read_body(response).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn escape(segment: &str) -> String {
    // `{` and `}` (path parameters) are not allowed in a URI fragment: percent-encoded, as RFC 6901 allows.
    segment
        .replace('~', "~0")
        .replace('/', "~1")
        .replace('{', "%7B")
        .replace('}', "%7D")
}

/// Checks that `body`, answered with `status` by `method path` (the contract's path template), matches the JSON
/// schema the contract declares for it.
///
/// # Panics
/// When the operation, the status or the schema is not in the contract, or when the body does not match.
pub fn assert_contract(method: &str, path: &str, status: u16, body: &Value) {
    static VALIDATORS: OnceLock<Mutex<HashMap<String, jsonschema::Validator>>> = OnceLock::new();
    let method = method.to_ascii_lowercase();
    let responses = &document()["paths"][path][&method]["responses"];
    assert!(
        responses.is_object(),
        "{method} {path} is not in the contract"
    );
    let status_key = if responses.get(status.to_string()).is_some() {
        status.to_string()
    } else {
        "default".to_owned()
    };
    let schema = &responses[&status_key]["content"]["application/json"]["schema"];
    assert!(
        schema.is_object(),
        "{method} {path} {status}: no JSON schema in the contract"
    );
    let pointer = format!(
        "#/paths/{}/{method}/responses/{status_key}/content/application~1json/schema",
        escape(path)
    );
    let mut validators = VALIDATORS.get_or_init(Mutex::default).lock().unwrap();
    let validator = validators.entry(pointer.clone()).or_insert_with(|| {
        // The whole contract is the root of the schema, so `#/components/schemas/...` resolve; its other keys are
        // unknown keywords, ignored.
        let mut root = document().clone();
        root["$ref"] = Value::String(pointer.clone());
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
        "{method} {path} {status} does not match the contract: {errors:#?}\n{body:#}"
    );
}
