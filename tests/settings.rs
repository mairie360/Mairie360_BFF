//! `/settings` against a wiremock Core API: the bootstrap (profile required, other sources optional), the profile and
//! its photo, the preference sections, the second factor, the passkeys, the sessions and the password.

mod support;
#[path = "support/upstreams.rs"]
mod upstreams;

use actix_web::test::TestRequest;
use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, assert_same_session, bearer, sign, signing_key};
use upstreams::{
    answer, calls_to, default, json, no_store, rate_limited, received, send, text_error, with_vars,
    UNREACHABLE,
};
use wiremock::{MockServer, Request, ResponseTemplate};

const ME: &str = "/api/v1/user/me/";
const PHOTO: &str = "/api/v1/user/me/photo";
const PREFERENCES: &str = "/api/v1/user/me/preferences/";
const NOTIFICATIONS: &str = "/api/v1/user/me/notifications/";
const SESSIONS: &str = "/api/v1/sessions/";
const HISTORY: &str = "/api/v1/sessions/history";
const PASSKEYS: &str = "/api/v1/user/me/passkeys/";
const PASSKEY_OPTIONS: &str = "/api/v1/user/me/passkeys/options/";
const TF_STATUS: &str = "/api/v1/user/me/2fa/";
const TF_SETUP: &str = "/api/v1/user/me/2fa/setup/";
const TF_CONFIRM: &str = "/api/v1/user/me/2fa/confirm/";
const TF_DISABLE: &str = "/api/v1/user/me/2fa/disable/";
const TF_CODES: &str = "/api/v1/user/me/2fa/backup-codes/";
const REVOKE_OTHERS: &str = "/api/v1/sessions/revoke-others";
const PASSWORD: &str = "/api/v1/user/me/password";
const SID: &str = "0b6f2a54-3c1d-4e0a-9f41-6d2b1c7e8a90";
const OTHER: &str = "7c1d2e3f-4a5b-4c6d-8e9f-0a1b2c3d4e5f";
const CODES: [&str; 2] = ["k3m9-x7p2", "a8d4-q1w6"];

// --- Fixtures: Core API bodies ---

fn me(extra: &Value) -> Value {
    let mut me = json!({
        "email": "anne.le-gall@mairie.test", "first_name": "Anne Marie", "last_name": "Le Gall",
        "phone": "+33123456789", "phone_country": "FR", "role": "User", "roles": ["User"], "status": "active",
        "groups": [{ "id": 1, "name": "Service urbanisme", "description": "", "owner_id": 1 }],
        "modules": ["dashboard", "settings"], "has_photo": false,
    });
    merge(&mut me, extra);
    me
}

/// The profile the BFF answers for [`me`].
fn profile(extra: &Value) -> Value {
    let mut profile = json!({
        "first_name": "Anne Marie", "last_name": "Le Gall", "email": "anne.le-gall@mairie.test",
        "phone": "+33123456789", "phone_country": "FR", "has_photo": false,
    });
    merge(&mut profile, extra);
    profile
}

fn session(id: &str) -> Value {
    json!({
        "id": id, "device_info": "Firefox sur Linux", "ip_address": "192.0.2.10", "created_at": "2026-09-15T08:00:00Z",
        "expires_at": "2026-09-22T08:00:00Z", "revoked_at": null,
    })
}

fn preferences(extra: &Value) -> Value {
    let mut stored = json!({
        "theme": "dark", "font_family": null, "font_size": 16, "density": "normal", "language": "fr",
        "timezone": "Europe/Paris", "date_format": "DD/MM/YYYY", "home_page": "/dashboard",
        "auto_open_notifications": true, "autosave": null, "onboarding_completed": true,
    });
    merge(&mut stored, extra);
    stored
}

fn notification_settings() -> Value {
    json!({ "email": true, "push": false, "desktop": null, "messages": true, "projects": true, "calendar": false, "system_updates": null, "login_alerts": true, "training": null, "email_frequency": "daily" })
}

fn passkey(id: i64) -> Value {
    json!({ "id": id, "label": "Clé du bureau", "provider": "Bitwarden", "created_at": "2026-09-15T08:00:00Z", "last_used_at": null })
}

fn merge(target: &mut Value, extra: &Value) {
    if let (Some(target), Some(extra)) = (target.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Core answering every operation the settings use.
async fn mock_core(server: &MockServer) {
    default(server, "GET", ME, json(200, &me(&json!({})))).await;
    default(
        server,
        "PATCH",
        ME,
        json(200, &json!({ "message": "updated" })),
    )
    .await;
    default(
        server,
        "GET",
        SESSIONS,
        json(200, &json!({ "sessions": [session(SID), session(OTHER)] })),
    )
    .await;
    default(
        server,
        "GET",
        HISTORY,
        json(200, &json!({ "sessions": [session(OTHER)], "total": 1 })),
    )
    .await;
    default(
        server,
        "GET",
        PREFERENCES,
        json(200, &preferences(&json!({}))),
    )
    .await;
    default(server, "PATCH", PREFERENCES, |request: &Request| {
        let patch: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        json(200, &preferences(&patch))
    })
    .await;
    default(
        server,
        "GET",
        NOTIFICATIONS,
        json(200, &notification_settings()),
    )
    .await;
    default(server, "PATCH", NOTIFICATIONS, |request: &Request| {
        let mut stored = notification_settings();
        merge(
            &mut stored,
            &serde_json::from_slice(&request.body).unwrap_or(Value::Null),
        );
        json(200, &stored)
    })
    .await;
    default(server, "PUT", PHOTO, ResponseTemplate::new(204)).await;
    default(
        server,
        "GET",
        PHOTO,
        ResponseTemplate::new(200).set_body_raw(b"RIFF\x00WEBP".to_vec(), "image/webp"),
    )
    .await;
    default(server, "DELETE", PHOTO, ResponseTemplate::new(204)).await;
    default(
        server,
        "GET",
        TF_STATUS,
        json(
            200,
            &json!({ "enabled": true, "backup_codes_remaining": 8, "extra": 1 }),
        ),
    )
    .await;
    default(
        server,
        "POST",
        TF_SETUP,
        json(
            200,
            &json!({ "secret": "JBSWY3DPEHPK3PXP", "otpauth_uri": "otpauth://totp/x" }),
        ),
    )
    .await;
    default(
        server,
        "POST",
        TF_CONFIRM,
        json(200, &json!({ "backup_codes": CODES })),
    )
    .await;
    default(server, "POST", TF_DISABLE, ResponseTemplate::new(204)).await;
    default(
        server,
        "POST",
        TF_CODES,
        json(200, &json!({ "backup_codes": CODES })),
    )
    .await;
    default(server, "GET", PASSKEYS, json(200, &json!([passkey(12)]))).await;
    default(server, "POST", PASSKEYS, json(201, &passkey(13))).await;
    default(
        server,
        "POST",
        PASSKEY_OPTIONS,
        json(200, &json!({ "options": { "challenge": "abc" } })),
    )
    .await;
    default(
        server,
        "DELETE",
        &format!("{PASSKEYS}12/"),
        ResponseTemplate::new(204),
    )
    .await;
    default(
        server,
        "DELETE",
        &format!("{SESSIONS}{OTHER}/"),
        ResponseTemplate::new(204),
    )
    .await;
    default(
        server,
        "POST",
        REVOKE_OTHERS,
        json(200, &json!({ "revoked": 1 })),
    )
    .await;
    default(server, "POST", PASSWORD, ResponseTemplate::new(204)).await;
}

/// A session of user 2 whose token carries `sid`.
fn with_sid(sid: &Value) -> String {
    let key = signing_key();
    let exp = chrono::Utc::now().timestamp() + 3600;
    let token = sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        &json!({"sub": "2", "role": "User", "sid": sid, "exp": exp, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE}),
    );
    format!("Bearer {token}")
}

fn caller() -> String {
    bearer(2, "User")
}

/// `method path` with the caller's session and an optional JSON body, checked against the contract.
async fn call(
    method: &str,
    path: &str,
    template: &str,
    body: Option<Value>,
) -> (u16, Value, actix_web::http::header::HeaderMap) {
    let mut request = match method {
        "GET" => TestRequest::get(),
        "POST" => TestRequest::post(),
        "PUT" => TestRequest::put(),
        "PATCH" => TestRequest::patch(),
        _ => TestRequest::delete(),
    }
    .uri(path)
    .insert_header(("Authorization", caller()));
    if let Some(body) = body {
        request = request.set_json(body);
    }
    let (status, answer, headers) = send(request).await;
    assert!(no_store(&headers), "{method} {path}");
    if !matches!(status, 204 | 404) && !(template == "/settings/profile/photo" && status == 200) {
        assert_contract(method, template, status, &answer);
    }
    (status, answer, headers)
}

fn details(body: &Value) -> Vec<(String, String)> {
    body["error"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|detail| {
            (
                detail["path"].as_str().unwrap().to_owned(),
                detail["message"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// The `(path, message)` pairs of a 400.
type Details = Vec<(String, String)>;

fn detail(path: &str, message: &str) -> (String, String) {
    (path.to_owned(), message.to_owned())
}

fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

// --- Session ---

#[actix_web::test]
#[serial]
async fn every_route_needs_a_session_before_any_validation_or_core_call() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    let routes = [
        ("GET", "/settings/bootstrap"),
        ("PATCH", "/settings/profile"),
        ("PUT", "/settings/profile/photo"),
        ("GET", "/settings/profile/photo"),
        ("DELETE", "/settings/profile/photo"),
        ("PATCH", "/settings/appearance"),
        ("PATCH", "/settings/general"),
        ("PATCH", "/settings/notifications"),
        ("GET", "/settings/2fa"),
        ("POST", "/settings/2fa/setup"),
        ("POST", "/settings/2fa/confirm"),
        ("POST", "/settings/2fa/disable"),
        ("POST", "/settings/2fa/backup-codes"),
        ("GET", "/settings/passkeys"),
        ("POST", "/settings/passkeys"),
        ("POST", "/settings/passkeys/options"),
        ("DELETE", "/settings/passkeys/abc"),
        ("DELETE", "/settings/sessions/not-a-uuid"),
        ("POST", "/settings/sessions/revoke-others"),
        ("POST", "/settings/password"),
        ("GET", "/settings/unknown"),
    ];
    with_vars(&server.uri(), &[], async {
        for (method, path) in routes {
            for authorization in [None, Some("Basic dXNlcjpwYXNz"), Some("Bearer garbage")] {
                let mut request = match method {
                    "GET" => TestRequest::get(),
                    "POST" => TestRequest::post(),
                    "PUT" => TestRequest::put(),
                    "PATCH" => TestRequest::patch(),
                    _ => TestRequest::delete(),
                }
                .uri(path)
                .set_json(json!({ "bad": true }));
                if let Some(authorization) = authorization {
                    request = request.insert_header(("Authorization", authorization));
                }
                let (status, body, headers) = send(request).await;
                assert_eq!(status, 401, "{method} {path}");
                assert!(no_store(&headers), "{method} {path}");
                assert_eq!(body["error"]["code"], "UNAUTHORIZED");
            }
        }
        // With a session, an unknown path or a literal that is no route is the JSON 404, still not stored.
        for (method, path) in [
            ("GET", "/settings/unknown"),
            ("POST", "/settings/passkeys/12"),
            ("POST", "/settings/sessions/other"),
        ] {
            let (status, body, _) = call(method, path, "", None).await;
            assert_eq!(
                (status, &body["error"]["message"]),
                (404, &json!("Route not found")),
                "{method} {path}"
            );
        }
    })
    .await;
    assert!(received(&server).await.is_empty());
}

// --- Bootstrap ---

#[actix_web::test]
#[serial]
async fn the_bootstrap_aggregates_the_five_core_reads() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        ME,
        json(
            200,
            &me(&json!({
                "pending_email": "anne@new.test", "biography": "Urbaniste", "job_title": null,
                "service": { "id": 3, "name": "Voirie", "internal": true },
            })),
        ),
    )
    .await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = send(TestRequest::get().uri("/settings/bootstrap").insert_header(("Authorization", with_sid(&json!(SID))))).await;
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/settings/bootstrap", status, &body);
        let mut stripped = session(SID);
        stripped.as_object_mut().unwrap().remove("revoked_at");
        assert_eq!(body, json!({
            "profile": profile(&json!({ "pending_email": "anne@new.test", "biography": "Urbaniste", "job_title": null, "service": { "id": 3, "name": "Voirie" } })),
            "sessions": [session(SID), session(OTHER)],
            "current_session_id": SID,
            "session_history": [session(OTHER)],
            "appearance": { "theme": "dark", "font_family": null, "font_size": 16, "density": "normal" },
            "general": { "language": "fr", "timezone": "Europe/Paris", "date_format": "DD/MM/YYYY", "home_page": "/dashboard", "auto_open_notifications": true, "autosave": null },
            "notifications": notification_settings(),
            "sources": { "sessions": "available", "session_history": "available", "preferences": "available", "notifications": "available" },
        }));
    })
    .await;
    let calls = received(&server).await;
    assert_eq!(calls.len(), 5);
    for call in &calls {
        // The session is compared by its claims: the expected token is signed later, and its clock-based `exp` can be
        // one second apart from the one the request carried (MAIR-1409).
        assert_same_session(
            call.headers.get("authorization").unwrap().to_str().unwrap(),
            &with_sid(&json!(SID)),
        );
    }
}

/// `with_sid` with an explicit expiry, to build two tokens of one session signed at different instants.
fn with_sid_expiring(sid: &Value, exp: i64) -> String {
    let key = signing_key();
    let token = sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        &json!({"sub": "2", "role": "User", "sid": sid, "exp": exp, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE}),
    );
    format!("Bearer {token}")
}

#[test]
fn mair_1409_a_session_signed_a_second_later_is_the_same_session() {
    let exp = chrono::Utc::now().timestamp() + 3600;
    let sent = with_sid_expiring(&json!(SID), exp);
    let expected = with_sid_expiring(&json!(SID), exp + 1);
    assert_ne!(
        sent, expected,
        "the two strings differ, as when a second ticks between them"
    );
    assert_same_session(&sent, &expected);
}

#[test]
#[should_panic(expected = "claims of the forwarded session")]
fn mair_1409_another_session_is_still_told_apart() {
    let exp = chrono::Utc::now().timestamp() + 3600;
    assert_same_session(
        &with_sid_expiring(&json!(OTHER), exp),
        &with_sid_expiring(&json!(SID), exp),
    );
}

#[test]
#[should_panic(expected = "within a minute")]
fn mair_1409_an_expiry_far_from_the_expected_one_is_refused() {
    let exp = chrono::Utc::now().timestamp() + 3600;
    assert_same_session(
        &with_sid_expiring(&json!(SID), exp + 3600),
        &with_sid_expiring(&json!(SID), exp),
    );
}

#[actix_web::test]
#[serial]
async fn the_bootstrap_strips_core_fields_and_ignores_a_foreign_sid() {
    let server = MockServer::start().await;
    let mut internal = session(SID);
    internal["token_hash"] = json!("secret-hash");
    answer(
        &server,
        "GET",
        SESSIONS,
        json(200, &json!({ "sessions": [internal] })),
    )
    .await;
    answer(
        &server,
        "GET",
        ME,
        json(
            200,
            &json!({ "first_name": "A", "last_name": "B", "email": "a@b.fr", "phone": null }),
        ),
    )
    .await;
    answer(&server, "GET", PREFERENCES, json(200, &json!({}))).await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        for sid in [json!("not-a-session"), json!(12), Value::Null] {
            let (status, body, _) = send(TestRequest::get().uri("/settings/bootstrap").insert_header(("Authorization", with_sid(&sid)))).await;
            assert_eq!(status, 200);
            assert_eq!(body["current_session_id"], Value::Null);
            assert_eq!(body["sessions"], json!([session(SID)]));
            assert_eq!(body["profile"], json!({ "first_name": "A", "last_name": "B", "email": "a@b.fr", "phone": null, "has_photo": false }));
            // Preferences never saved: every field null.
            assert_eq!(body["appearance"], json!({ "theme": null, "font_family": null, "font_size": null, "density": null }));
            assert!(!body.to_string().contains("secret-hash"));
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_optional_sources_of_the_bootstrap_degrade_alone() {
    for (route, source) in [
        (SESSIONS, "sessions"),
        (HISTORY, "session_history"),
        (PREFERENCES, "preferences"),
        (NOTIFICATIONS, "notifications"),
    ] {
        for reply in [
            text_error(500, "boom"),
            text_error(401, "expired"),
            json(
                200,
                &json!({ "theme": "neon", "sessions": "x", "email": "yes" }),
            ),
        ] {
            let server = MockServer::start().await;
            answer(&server, "GET", route, reply).await;
            mock_core(&server).await;
            with_vars(&server.uri(), &[], async {
                let (status, body, _) =
                    call("GET", "/settings/bootstrap", "/settings/bootstrap", None).await;
                assert_eq!(status, 200, "{route}");
                assert_eq!(body["sources"][source], "unavailable", "{route}");
                let unavailable = body["sources"]
                    .as_object()
                    .unwrap()
                    .values()
                    .filter(|value| *value == "unavailable")
                    .count();
                assert_eq!(unavailable, 1);
                match source {
                    "preferences" => assert_eq!(
                        (&body["appearance"], &body["general"]),
                        (&Value::Null, &Value::Null)
                    ),
                    "notifications" => assert_eq!(body["notifications"], Value::Null),
                    _ => assert_eq!(body[source], json!([])),
                }
            })
            .await;
        }
    }
}

#[actix_web::test]
#[serial]
async fn the_profile_of_the_bootstrap_is_required() {
    let cases: Vec<(ResponseTemplate, u16, &str)> = vec![
        (text_error(401, "expired"), 401, "Authentication required"),
        (
            text_error(500, "Upstream secret detail"),
            502,
            "Upstream service error",
        ),
        (
            json(200, &json!({ "first_name": "A", "last_name": "B" })),
            502,
            "The CORE_API answer is invalid.",
        ),
        (
            json(200, &me(&json!({ "email": "not-an-email" }))),
            502,
            "The CORE_API answer is invalid.",
        ),
        (
            json(200, &me(&json!({ "has_photo": "yes" }))),
            502,
            "The CORE_API answer is invalid.",
        ),
        (rate_limited("30"), 429, "Too many requests"),
    ];
    for (reply, expected, message) in cases {
        let server = MockServer::start().await;
        answer(&server, "GET", ME, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let (status, body, headers) =
                call("GET", "/settings/bootstrap", "/settings/bootstrap", None).await;
            assert_eq!(status, expected, "{body}");
            if expected == 429 {
                assert_eq!(headers.get("retry-after").unwrap(), "30");
            } else {
                assert_eq!(body["error"]["message"], message);
            }
            assert!(!body.to_string().contains("secret"));
        })
        .await;
        // The four other reads ran alongside it.
        assert_eq!(
            received(&server)
                .await
                .iter()
                .filter(|call| call.url.path() != ME)
                .count(),
            4
        );
    }
    let server = MockServer::start().await;
    mock_core(&server).await;
    for (value, expected) in [(Some(UNREACHABLE), 502), (None, 503)] {
        with_vars(&server.uri(), &[("CORE_API_URL", value)], async {
            assert_eq!(
                call("GET", "/settings/bootstrap", "/settings/bootstrap", None)
                    .await
                    .0,
                expected
            );
        })
        .await;
    }
}

// --- Profile ---

#[actix_web::test]
#[serial]
async fn patches_the_profile_then_reads_it_again() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(json!({
            "first_name": "  Anne ", "phone": null, "phone_country": null, "biography": "", "job_title": "Urbaniste",
        })))
        .await;
        assert_eq!((status, body), (200, profile(&json!({}))));
    })
    .await;
    let patches = calls_to(&server, "PATCH", ME).await;
    assert_eq!(
        body_of(&patches[0]),
        json!({ "first_name": "Anne", "phone": null, "phone_country": null, "biography": "", "job_title": "Urbaniste" })
    );
    assert_eq!(calls_to(&server, "GET", ME).await.len(), 1);
}

#[actix_web::test]
#[serial]
async fn validates_the_profile_patch_before_any_core_call() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let cases: Vec<(Value, Vec<(String, String)>)> = vec![
            (json!({}), vec![detail("body", "Expected at least one of first_name, last_name, email, phone, phone_country, biography, job_title")]),
            (json!({ "current_password": "x" }), vec![detail("body", "Expected at least one of first_name, last_name, email, phone, phone_country, biography, job_title")]),
            (json!({ "email": "anne-at-mairie", "status": "archived" }), vec![detail("body.email", "Invalid email address"), detail("body", "Unrecognized key: \"status\"")]),
            (json!({ "first_name": " ", "last_name": "<b>" }), vec![
                detail("body.first_name", "Too small: expected string to have >=1 characters"),
                detail("body.last_name", "Must not contain < or >"),
            ]),
            (json!({ "phone": "abc", "phone_country": "fr", "job_title": "a\nb" }), vec![
                detail("body.phone", "Expected a phone number: digits, spaces, `.`, `-`, `(`, `)` and a leading `+`"),
                detail("body.phone_country", "Expected an ISO 3166-1 alpha-2 code"),
                detail("body.job_title", "Must fit on one line"),
            ]),
            (json!({ "biography": "x".repeat(1001), "first_name": 42 }), vec![
                detail("body.first_name", "Invalid input: expected string, received number"),
                detail("body.biography", "Too big: expected string to have <=1000 characters"),
            ]),
            (json!([1]), vec![detail("body", "Invalid input: expected object, received array")]),
        ];
        for (input, expected) in cases {
            let (status, body, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(input.clone())).await;
            assert_eq!(status, 400, "{input}");
            assert_eq!(body["error"]["message"], "Validation failed");
            assert_eq!(details(&body), expected, "{input}");
        }
        let malformed = TestRequest::patch()
            .uri("/settings/profile")
            .insert_header(("Authorization", caller()))
            .insert_header(("Content-Type", "application/json"))
            .set_payload("{\"first_name\":");
        assert_eq!(send(malformed).await.0, 400);
    })
    .await;
    assert!(received(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn a_changed_email_needs_the_current_password() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        // An unchanged address (case and spaces aside) is not sent, and alone saves nothing.
        let (status, body, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(json!({ "email": " Anne.Le-Gall@mairie.test " }))).await;
        assert_eq!((status, body), (200, profile(&json!({}))));
        assert!(calls_to(&server, "PATCH", ME).await.is_empty());
        let (status, _, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(json!({ "email": "anne.le-gall@mairie.test", "first_name": "Anne", "current_password": "pw" }))).await;
        assert_eq!(status, 200);
        assert_eq!(body_of(&calls_to(&server, "PATCH", ME).await[0]), json!({ "first_name": "Anne" }));

        let (status, body, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(json!({ "email": "anne@new.test" }))).await;
        assert_eq!(status, 400);
        assert_eq!(details(&body), [detail("body.current_password", "Required when email is changed")]);
        assert_eq!(calls_to(&server, "PATCH", ME).await.len(), 1);

        let (status, _, _) = call("PATCH", "/settings/profile", "/settings/profile", Some(json!({ "email": "anne@new.test", "current_password": "pw" }))).await;
        assert_eq!(status, 200);
        assert_eq!(body_of(&calls_to(&server, "PATCH", ME).await[1]), json!({ "email": "anne@new.test", "current_password": "pw" }));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn maps_the_core_failures_of_a_profile_patch() {
    for (status, expected) in [
        (400, 400),
        (401, 401),
        (403, 403),
        (409, 409),
        (404, 502),
        (503, 502),
    ] {
        let server = MockServer::start().await;
        answer(
            &server,
            "PATCH",
            ME,
            text_error(status, "Upstream secret detail"),
        )
        .await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let (answered, body, _) = call(
                "PATCH",
                "/settings/profile",
                "/settings/profile",
                Some(json!({ "first_name": "Anne" })),
            )
            .await;
            assert_eq!(answered, expected, "{status}");
            assert!(!body.to_string().contains("secret"));
        })
        .await;
        // Not retried, and nothing read again after a failure.
        assert_eq!(calls_to(&server, "PATCH", ME).await.len(), 1);
        assert!(calls_to(&server, "GET", ME).await.is_empty());
    }
    let server = MockServer::start().await;
    answer(&server, "PATCH", ME, rate_limited("30")).await;
    answer(&server, "GET", ME, text_error(500, "boom")).await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, _, headers) = call(
            "PATCH",
            "/settings/profile",
            "/settings/profile",
            Some(json!({ "first_name": "Anne" })),
        )
        .await;
        assert_eq!(
            (
                status,
                headers.get("retry-after").unwrap().to_str().unwrap()
            ),
            (429, "30")
        );
    })
    .await;
    // The saved profile cannot be read again: 502.
    let server = MockServer::start().await;
    answer(&server, "GET", ME, text_error(500, "boom")).await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        assert_eq!(
            call(
                "PATCH",
                "/settings/profile",
                "/settings/profile",
                Some(json!({ "first_name": "Anne" }))
            )
            .await
            .0,
            502
        );
    })
    .await;
}

// --- Photo ---

#[actix_web::test]
#[serial]
async fn relays_the_profile_photo() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    let photo = b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec();
    with_vars(&server.uri(), &[], async {
        let put = |body: Vec<u8>, content_type: &'static str| {
            TestRequest::put()
                .uri("/settings/profile/photo")
                .insert_header(("Authorization", caller()))
                .insert_header(("Content-Type", content_type))
                .set_payload(body)
        };
        let (status, body, headers) = send(put(photo.clone(), "image/webp")).await;
        assert_eq!((status, body), (204, Value::Null));
        assert!(no_store(&headers));
        // Any content type is read as the image (Core checks the format).
        assert_eq!(
            send(put(photo.clone(), "application/octet-stream")).await.0,
            204
        );
        let (status, body, _) = send(put(Vec::new(), "image/webp")).await;
        assert_eq!(status, 400);
        assert_eq!(details(&body), [detail("body", "Expected a WebP image")]);
        let (status, body, _) = send(put(br#"{"a":1}"#.to_vec(), "application/json")).await;
        assert_eq!(
            (status, details(&body)),
            (400, vec![detail("body", "Expected a WebP image")])
        );
        let (status, body, _) = send(put(vec![0; 102_401], "image/webp")).await;
        assert_eq!(status, 413);
        assert_contract("PUT", "/settings/profile/photo", status, &body);
        assert_eq!(send(put(vec![0; 102_400], "image/webp")).await.0, 204);

        let service = actix_web::test::init_service(bff_mairie360::app()).await;
        let response = actix_web::test::call_service(
            &service,
            TestRequest::get()
                .uri("/settings/profile/photo")
                .insert_header(("Authorization", caller()))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "image/webp"
        );
        assert_eq!(
            actix_web::test::read_body(response).await.as_ref(),
            b"RIFF\x00WEBP"
        );

        let (status, _, _) = call(
            "DELETE",
            "/settings/profile/photo",
            "/settings/profile/photo",
            None,
        )
        .await;
        assert_eq!(status, 204);
    })
    .await;
    let puts = calls_to(&server, "PUT", PHOTO).await;
    assert_eq!(puts.len(), 3);
    assert_eq!(puts[0].body, photo);
    assert_eq!(puts[0].headers.get("content-type").unwrap(), "image/webp");
}

#[actix_web::test]
#[serial]
async fn maps_the_core_failures_of_the_photo() {
    for (method, reply, expected) in [
        ("PUT", text_error(413, "too large"), 413),
        ("PUT", text_error(400, "not webp"), 400),
        ("PUT", text_error(404, "secret"), 502),
        ("GET", text_error(404, "no photo"), 404),
        ("GET", ResponseTemplate::new(200), 502),
        ("GET", text_error(403, "secret"), 502),
        ("DELETE", text_error(401, "expired"), 401),
        ("DELETE", text_error(404, "secret"), 502),
    ] {
        let server = MockServer::start().await;
        answer(&server, method, PHOTO, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let request = match method {
                "PUT" => TestRequest::put().set_payload(b"RIFF".to_vec()),
                "GET" => TestRequest::get(),
                _ => TestRequest::delete(),
            }
            .uri("/settings/profile/photo")
            .insert_header(("Authorization", caller()));
            let (status, body, _) = send(request).await;
            assert_eq!(status, expected, "{method}");
            assert_contract(method, "/settings/profile/photo", status, &body);
            assert!(!body.to_string().contains("secret"));
        })
        .await;
    }
}

// --- Preferences ---

#[actix_web::test]
#[serial]
async fn saves_each_preference_section() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call("PATCH", "/settings/appearance", "/settings/appearance", Some(json!({ "font_family": "lora", "theme": null }))).await;
        assert_eq!((status, body), (200, json!({ "theme": null, "font_family": "lora", "font_size": 16, "density": "normal" })));
        let (status, body, _) = call("PATCH", "/settings/general", "/settings/general", Some(json!({ "language": "fr-FR", "autosave": true, "extra_ignored": 1 }))).await;
        assert_eq!(status, 400, "{body}");
        let (status, body, _) = call("PATCH", "/settings/general", "/settings/general", Some(json!({ "language": "fr-FR", "autosave": true }))).await;
        assert_eq!((status, &body["language"], &body["autosave"]), (200, &json!("fr-FR"), &json!(true)));
        assert_eq!(body.as_object().unwrap().len(), 6);
        let (status, body, _) = call("PATCH", "/settings/notifications", "/settings/notifications", Some(json!({ "system_updates": true, "login_alerts": false }))).await;
        assert_eq!((status, &body["system_updates"], &body["login_alerts"]), (200, &json!(true), &json!(false)));
    })
    .await;
    let patches = calls_to(&server, "PATCH", PREFERENCES).await;
    assert_eq!(
        body_of(&patches[0]),
        json!({ "theme": null, "font_family": "lora" })
    );
    assert_eq!(
        body_of(&patches[1]),
        json!({ "language": "fr-FR", "autosave": true })
    );
    assert_eq!(
        body_of(&calls_to(&server, "PATCH", NOTIFICATIONS).await[0]),
        json!({ "system_updates": true, "login_alerts": false })
    );
}

#[actix_web::test]
#[serial]
async fn validates_the_preference_sections_before_any_core_call() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let cases: Vec<(&str, Value, Details)> = vec![
            ("appearance", json!({}), vec![detail("body", "Expected at least one of theme, font_family, font_size, density")]),
            ("appearance", json!({ "font_family": "Comic Sans", "font_size": 0, "density": "huge", "theme": 1 }), vec![
                detail("body.theme", "Invalid option: expected one of \"light\"|\"dark\"|\"system\""),
                detail("body.font_family", "Invalid option: expected one of \"system\"|\"geist\"|\"atkinson\"|\"lora\""),
                detail("body.font_size", "Too small: expected number to be >=1"),
                detail("body.density", "Invalid option: expected one of \"compact\"|\"normal\"|\"comfortable\""),
            ]),
            ("appearance", json!({ "font_size": 40000.5 }), vec![
                // zod stops at the `int` check: the bound is not reported.
                detail("body.font_size", "Invalid input: expected int, received number"),
            ]),
            ("general", json!({ "language": "french", "timezone": " ", "home_page": "/a\u{7}", "date_format": "D", "autosave": "yes" }), vec![
                detail("body.language", "Must be a language code such as `fr` or `fr-FR`"),
                detail("body.timezone", "Must not be blank"),
                detail("body.date_format", "Invalid option: expected one of \"DD/MM/YYYY\"|\"MM/DD/YYYY\"|\"YYYY-MM-DD\""),
                detail("body.home_page", "Must not contain control characters"),
                detail("body.autosave", "Invalid input: expected boolean, received string"),
            ]),
            ("general", json!({ "timezone": "x".repeat(65) }), vec![detail("body.timezone", "Too big: expected string to have <=64 characters")]),
            ("notifications", json!({ "email": "yes", "sms": true }), vec![
                detail("body.email", "Invalid input: expected boolean, received string"),
                detail("body", "Unrecognized key: \"sms\""),
            ]),
            ("notifications", json!({}), vec![detail("body", "Expected at least one of email, push, desktop, messages, projects, calendar, system_updates, login_alerts, training, email_frequency")]),
        ];
        for (section, input, expected) in cases {
            let path = format!("/settings/{section}");
            let (status, body, _) = call("PATCH", &path, &path, Some(input.clone())).await;
            assert_eq!((status, details(&body)), (400, expected), "{section} {input}");
        }
    })
    .await;
    assert!(received(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn maps_the_core_failures_of_a_section() {
    for (reply, expected) in [
        (text_error(400, "bad"), 400),
        (text_error(401, "expired"), 401),
        (text_error(503, "down"), 502),
        (json(200, &json!({ "theme": "neon" })), 502),
    ] {
        let server = MockServer::start().await;
        answer(&server, "PATCH", PREFERENCES, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let (status, _, _) = call(
                "PATCH",
                "/settings/appearance",
                "/settings/appearance",
                Some(json!({ "theme": "dark" })),
            )
            .await;
            assert_eq!(status, expected);
        })
        .await;
        assert_eq!(calls_to(&server, "PATCH", PREFERENCES).await.len(), 1);
    }
}

// --- Second factor ---

#[actix_web::test]
#[serial]
async fn relays_the_second_factor_routes() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call("GET", "/settings/2fa", "/settings/2fa", None).await;
        assert_eq!(
            (status, body),
            (200, json!({ "enabled": true, "backup_codes_remaining": 8 }))
        );
        let (status, body, _) =
            call("POST", "/settings/2fa/setup", "/settings/2fa/setup", None).await;
        assert_eq!(
            (status, body),
            (
                200,
                json!({ "secret": "JBSWY3DPEHPK3PXP", "otpauth_uri": "otpauth://totp/x" })
            )
        );
        let (status, body, _) = call(
            "POST",
            "/settings/2fa/confirm",
            "/settings/2fa/confirm",
            Some(json!({ "code": " 123456 ", "x": 1 })),
        )
        .await;
        assert_eq!((status, body), (200, json!({ "backup_codes": CODES })));
        let (status, _, _) = call(
            "POST",
            "/settings/2fa/disable",
            "/settings/2fa/disable",
            Some(json!({ "password": " pw ", "code": "123456" })),
        )
        .await;
        assert_eq!(status, 204);
        let (status, body, _) = call(
            "POST",
            "/settings/2fa/backup-codes",
            "/settings/2fa/backup-codes",
            Some(json!({ "code": "123456" })),
        )
        .await;
        assert_eq!((status, body), (200, json!({ "backup_codes": CODES })));
    })
    .await;
    assert_eq!(
        body_of(&calls_to(&server, "POST", TF_CONFIRM).await[0]),
        json!({ "code": "123456" })
    );
    assert_eq!(
        body_of(&calls_to(&server, "POST", TF_DISABLE).await[0]),
        json!({ "password": " pw ", "code": "123456" })
    );
}

#[actix_web::test]
#[serial]
async fn validates_and_maps_the_second_factor_failures() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call(
            "POST",
            "/settings/2fa/confirm",
            "/settings/2fa/confirm",
            Some(json!({})),
        )
        .await;
        assert_eq!(
            (status, details(&body)),
            (
                400,
                vec![detail(
                    "body.code",
                    "Invalid input: expected string, received undefined"
                )]
            )
        );
        let (status, body, _) = call(
            "POST",
            "/settings/2fa/disable",
            "/settings/2fa/disable",
            Some(json!({ "code": " " })),
        )
        .await;
        assert_eq!(
            (status, details(&body)),
            (
                400,
                vec![
                    detail(
                        "body.password",
                        "Invalid input: expected string, received undefined"
                    ),
                    detail(
                        "body.code",
                        "Too small: expected string to have >=1 characters"
                    ),
                ]
            )
        );
        let (status, _, _) = call(
            "POST",
            "/settings/2fa/backup-codes",
            "/settings/2fa/backup-codes",
            Some(json!({ "code": "x".repeat(33) })),
        )
        .await;
        assert_eq!(status, 400);
    })
    .await;
    assert!(received(&server).await.is_empty());

    for (route, path, reply, expected) in [
        (TF_CONFIRM, "/settings/2fa/confirm", rate_limited("30"), 429),
        (
            TF_CONFIRM,
            "/settings/2fa/confirm",
            text_error(404, "none"),
            404,
        ),
        (
            TF_CONFIRM,
            "/settings/2fa/confirm",
            json(200, &json!({ "backup_codes": [1] })),
            502,
        ),
        (
            TF_SETUP,
            "/settings/2fa/setup",
            text_error(409, "enabled"),
            409,
        ),
        (
            TF_SETUP,
            "/settings/2fa/setup",
            json(200, &json!({ "secret": "x" })),
            502,
        ),
        (
            TF_DISABLE,
            "/settings/2fa/disable",
            text_error(403, "wrong password"),
            403,
        ),
        (
            TF_STATUS,
            "/settings/2fa",
            json(200, &json!({ "enabled": "yes" })),
            502,
        ),
    ] {
        let server = MockServer::start().await;
        answer(
            &server,
            if route == TF_STATUS { "GET" } else { "POST" },
            route,
            reply,
        )
        .await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let method = if route == TF_STATUS { "GET" } else { "POST" };
            let body = (method == "POST").then(|| json!({ "code": "123456", "password": "pw" }));
            let (status, answer, headers) = call(method, path, path, body).await;
            assert_eq!(status, expected, "{path}");
            if status == 429 {
                assert_eq!(headers.get("retry-after").unwrap(), "30");
            }
            if status == 502 {
                assert_eq!(
                    answer["error"]["message"],
                    "The CORE_API answer is invalid."
                );
            }
        })
        .await;
    }
}

// --- Passkeys ---

#[actix_web::test]
#[serial]
async fn relays_the_passkey_routes() {
    let server = MockServer::start().await;
    let mut listed = passkey(12);
    listed["public_key"] = json!("secret-key");
    answer(&server, "GET", PASSKEYS, json(200, &json!([listed, { "id": 14, "label": "x", "provider": null, "created_at": "t", "last_used_at": "u" }]))).await;
    mock_core(&server).await;
    let credential = json!({ "id": "k3m9x7p2", "rawId": "k3m9x7p2", "type": "public-key", "response": { "clientDataJSON": "eyJ0" } });
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call("GET", "/settings/passkeys", "/settings/passkeys", None).await;
        assert_eq!(status, 200);
        assert_eq!(body, json!([passkey(12), { "id": 14, "label": "x", "provider": null, "created_at": "t", "last_used_at": "u" }]));
        let (status, body, _) = call("POST", "/settings/passkeys/options", "/settings/passkeys/options", Some(json!({ "current_password": "pw" }))).await;
        assert_eq!((status, body), (200, json!({ "options": { "challenge": "abc" } })));
        let (status, body, _) = call("POST", "/settings/passkeys", "/settings/passkeys", Some(json!({ "label": "  Clé  ", "credential": credential }))).await;
        assert_eq!((status, body), (201, passkey(13)));
        let (status, body, _) = call("DELETE", "/settings/passkeys/12", "/settings/passkeys/{id}", None).await;
        assert_eq!((status, body), (204, Value::Null));
    })
    .await;
    assert_eq!(
        body_of(&calls_to(&server, "POST", PASSKEYS).await[0]),
        json!({ "label": "Clé", "credential": credential })
    );
}

#[actix_web::test]
#[serial]
async fn validates_and_maps_the_passkey_failures() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call(
            "POST",
            "/settings/passkeys",
            "/settings/passkeys",
            Some(json!({ "label": "  ", "credential": {} })),
        )
        .await;
        assert_eq!(
            (status, details(&body)),
            (
                400,
                vec![detail(
                    "body.label",
                    "Too small: expected string to have >=1 characters"
                )]
            )
        );
        let (status, body, _) = call(
            "POST",
            "/settings/passkeys",
            "/settings/passkeys",
            Some(json!({ "label": "<x>" })),
        )
        .await;
        assert_eq!(
            (status, details(&body)),
            (
                400,
                vec![
                    detail("body.label", "Must not contain < or >"),
                    detail(
                        "body.credential",
                        "Invalid input: expected record, received undefined"
                    ),
                ]
            )
        );
        for (id, message) in [
            ("abc", "Invalid input: expected number, received NaN"),
            ("0", "Too small: expected number to be >0"),
            ("1.5", "Invalid input: expected int, received number"),
            (
                "2147483648.5",
                "Invalid input: expected int, received number",
            ),
            (
                "Infinity",
                "Invalid input: expected number, received Infinity",
            ),
            ("2147483648", "Too big: expected number to be <=2147483647"),
        ] {
            let path = format!("/settings/passkeys/{id}");
            let (status, body, _) = call("DELETE", &path, "/settings/passkeys/{id}", None).await;
            assert_eq!(
                (status, details(&body)),
                (400, vec![detail("params.id", message)]),
                "{id}"
            );
        }
    })
    .await;
    assert!(received(&server).await.is_empty());

    for (verb, route, path, reply, expected) in [
        (
            "POST",
            PASSKEY_OPTIONS,
            "/settings/passkeys/options",
            text_error(503, "Passkeys are not configured."),
            502,
        ),
        (
            "POST",
            PASSKEY_OPTIONS,
            "/settings/passkeys/options",
            text_error(403, "policy"),
            403,
        ),
        (
            "POST",
            PASSKEYS,
            "/settings/passkeys",
            text_error(409, "duplicate"),
            409,
        ),
        (
            "GET",
            PASSKEYS,
            "/settings/passkeys",
            json(200, &json!([{ "id": 1 }])),
            502,
        ),
        (
            "DELETE",
            "/api/v1/user/me/passkeys/12/",
            "/settings/passkeys/12",
            text_error(404, "none"),
            404,
        ),
    ] {
        let server = MockServer::start().await;
        answer(&server, verb, route, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let body = match (verb, path) {
                ("POST", "/settings/passkeys") => Some(json!({ "label": "Clé", "credential": {} })),
                ("POST", "/settings/passkeys/options") => Some(json!({ "code": "123456" })),
                _ => None,
            };
            let template = if verb == "DELETE" {
                "/settings/passkeys/{id}"
            } else {
                path
            };
            let (status, answer, _) = call(verb, path, template, body).await;
            assert_eq!(status, expected, "{verb} {path}");
            assert!(!answer.to_string().contains("not configured"));
        })
        .await;
    }
}

// --- Sessions and password ---

#[actix_web::test]
#[serial]
async fn ends_sessions_and_reads_them_again() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let path = format!("/settings/sessions/{OTHER}");
        let (status, body, _) = call("DELETE", &path, "/settings/sessions/{id}", None).await;
        assert_eq!((status, body), (200, json!({ "sessions": [session(SID), session(OTHER)], "session_history": [session(OTHER)] })));
        let (status, body, _) = call("POST", "/settings/sessions/revoke-others", "/settings/sessions/revoke-others", None).await;
        assert_eq!((status, &body["revoked"], body["sessions"].as_array().unwrap().len()), (200, &json!(1), 2));
        let (status, body, _) = call("DELETE", "/settings/sessions/not-a-uuid", "/settings/sessions/{id}", None).await;
        assert_eq!((status, details(&body)), (400, vec![detail("params.id", "Invalid UUID")]));
    })
    .await;
    assert_eq!(
        calls_to(&server, "DELETE", &format!("{SESSIONS}{OTHER}/"))
            .await
            .len(),
        1
    );
    assert_eq!(calls_to(&server, "POST", REVOKE_OTHERS).await.len(), 1);
    assert_eq!(calls_to(&server, "GET", HISTORY).await.len(), 2);

    for (verb, route, reply, expected) in [
        (
            "DELETE",
            format!("{SESSIONS}{OTHER}/"),
            text_error(409, "current"),
            409,
        ),
        (
            "DELETE",
            format!("{SESSIONS}{OTHER}/"),
            text_error(500, "boom"),
            502,
        ),
        ("GET", HISTORY.to_owned(), text_error(500, "boom"), 502),
        (
            "POST",
            REVOKE_OTHERS.to_owned(),
            json(200, &json!({ "revoked": "all" })),
            502,
        ),
    ] {
        let server = MockServer::start().await;
        answer(&server, verb, &route, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let (method, path, template) = if verb == "POST" {
                (
                    "POST",
                    "/settings/sessions/revoke-others".to_owned(),
                    "/settings/sessions/revoke-others",
                )
            } else {
                (
                    "DELETE",
                    format!("/settings/sessions/{OTHER}"),
                    "/settings/sessions/{id}",
                )
            };
            assert_eq!(
                call(method, &path, template, None).await.0,
                expected,
                "{verb} {route}"
            );
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn changes_the_password() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let change = json!({ "current_password": "old", "new_password": "a new password" });
        let (status, _, _) = call(
            "POST",
            "/settings/password",
            "/settings/password",
            Some(change.clone()),
        )
        .await;
        assert_eq!(status, 204);
        assert_eq!(
            body_of(&calls_to(&server, "POST", PASSWORD).await[0]),
            change
        );
        for input in [
            json!({}),
            json!({ "current_password": "old", "new_password": "short" }),
            json!({ "current_password": "old", "new_password": "long enough", "x": 1 }),
        ] {
            assert_eq!(
                call(
                    "POST",
                    "/settings/password",
                    "/settings/password",
                    Some(input)
                )
                .await
                .0,
                400
            );
        }
        let (_, body, _) = call(
            "POST",
            "/settings/password",
            "/settings/password",
            Some(json!({ "current_password": "", "new_password": "short" })),
        )
        .await;
        assert_eq!(
            details(&body),
            [
                detail(
                    "body.current_password",
                    "Too small: expected string to have >=1 characters"
                ),
                detail(
                    "body.new_password",
                    "Too small: expected string to have >=8 characters"
                ),
            ]
        );
    })
    .await;
    assert_eq!(calls_to(&server, "POST", PASSWORD).await.len(), 1);
    for (reply, expected) in [
        (text_error(403, "wrong"), 403),
        (rate_limited("30"), 429),
        (text_error(503, "down"), 502),
    ] {
        let server = MockServer::start().await;
        answer(&server, "POST", PASSWORD, reply).await;
        mock_core(&server).await;
        with_vars(&server.uri(), &[], async {
            let change = json!({ "current_password": "old", "new_password": "a new password" });
            assert_eq!(
                call(
                    "POST",
                    "/settings/password",
                    "/settings/password",
                    Some(change)
                )
                .await
                .0,
                expected
            );
        })
        .await;
        // Never retried: a retry would spend another password check.
        assert_eq!(calls_to(&server, "POST", PASSWORD).await.len(), 1);
    }
}

// --- Re-verification before a passkey is added ---

#[actix_web::test]
#[serial]
async fn mair_1286_a_passkey_registration_needs_exactly_one_proof() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        for body in [
            None,
            Some(json!({})),
            Some(json!({ "current_password": "pw", "code": "123456" })),
            Some(json!({ "current_password": "" })),
            Some(json!({ "code": "   " })),
            Some(json!({ "current_password": "pw", "role": "Admin" })),
        ] {
            let (status, answer, _) = call(
                "POST",
                "/settings/passkeys/options",
                "/settings/passkeys/options",
                body.clone(),
            )
            .await;
            assert_eq!(status, 400, "{body:?}: {answer}");
        }
    })
    .await;
    assert!(
        calls_to(&server, "POST", PASSKEY_OPTIONS).await.is_empty(),
        "nothing reaches Core"
    );
}

#[actix_web::test]
#[serial]
async fn mair_1286_the_proof_is_forwarded_and_a_wrong_one_is_a_422() {
    let server = MockServer::start().await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, _, _) = call(
            "POST",
            "/settings/passkeys/options",
            "/settings/passkeys/options",
            Some(json!({ "code": " 123456 " })),
        )
        .await;
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        body_of(&calls_to(&server, "POST", PASSKEY_OPTIONS).await[0]),
        json!({ "code": "123456" })
    );

    let server = MockServer::start().await;
    answer(
        &server,
        "POST",
        PASSKEY_OPTIONS,
        text_error(422, "The current password or the code is incorrect."),
    )
    .await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = call(
            "POST",
            "/settings/passkeys/options",
            "/settings/passkeys/options",
            Some(json!({ "current_password": "wrong" })),
        )
        .await;
        assert_eq!(status, 422);
        assert_contract("POST", "/settings/passkeys/options", status, &body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1419_relays_a_reused_password_as_a_conflict() {
    let server = MockServer::start().await;
    answer(
        &server,
        "POST",
        PASSWORD,
        text_error(
            409,
            "password_reused: this password was used recently, choose a new one.",
        ),
    )
    .await;
    mock_core(&server).await;
    with_vars(&server.uri(), &[], async {
        let change = json!({ "current_password": "old", "new_password": "a reused password" });
        let (status, body, _) = call(
            "POST",
            "/settings/password",
            "/settings/password",
            Some(change),
        )
        .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["error"]["code"], "CONFLICT");
        // A generic message: Core's body is never relayed.
        assert!(!body.to_string().contains("password_reused"), "{body}");
    })
    .await;
    // Not retried: the agent chooses another password.
    assert_eq!(calls_to(&server, "POST", PASSWORD).await.len(), 1);
}
