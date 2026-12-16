//! `/user/*` (public card, passkeys, stolen-session report and alert) against a mocked Core API, through the whole app.

#[path = "support/user.rs"]
mod fixtures;
mod support;

use actix_web::http::Method;
use fixtures::assert_user_contract as assert_contract;
use fixtures::{detail_paths, last_body, me, mount, received, send};
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, with_env};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn stored_passkey() -> Value {
    json!({"id": 7, "label": "Google Password Manager", "provider": "Google Password Manager", "created_at": "2026-11-19T09:12:00Z", "last_used_at": null})
}

fn credential() -> Value {
    json!({"id": "k3m9x7p2", "rawId": "k3m9x7p2", "type": "public-key", "response": {"attestationObject": "o2Nmb", "clientDataJSON": "eyJ0eXBl"}})
}

fn alert() -> Value {
    json!({"id": 12, "level": "possible", "ip_address": "198.51.100.23", "device_info": "Firefox", "created_at": "2026-11-23T08:12:00+00:00"})
}

/// A Core error as actix answers it: a text body.
async fn mount_text_error(server: &MockServer, verb: &str, route: &str, status: u16, text: &str) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(ResponseTemplate::new(status).set_body_string(text))
        .mount(server)
        .await;
}

#[actix_web::test]
#[serial]
async fn about_returns_only_the_public_fields() {
    let core = MockServer::start().await;
    let mut user = me("Admin");
    user["is_archived"] = json!(true);
    mount(&core, "GET", "/api/v1/user/7/", 200, user).await;
    with_env(Some(&core.uri()), async {
        let (status, body, cache) = send(Method::GET, "/user/7/about", Some(&bearer(1, "Admin")), None).await;
        assert_eq!(status, 200);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(
            body,
            json!({"email": "alice@mairie.test", "first_name": "Alice", "last_name": "Martin", "phone": "+33123456789", "status": "active"})
        );
        assert_contract("GET", "/user/{userId}/about", status, &body);
    })
    .await;
    let core = MockServer::start().await;
    let mut user = me("Admin");
    user.as_object_mut().unwrap().remove("phone");
    mount(&core, "GET", "/api/v1/user/7/", 200, user).await;
    with_env(Some(&core.uri()), async {
        let (_, body, _) = send(
            Method::GET,
            "/user/7/about",
            Some(&bearer(1, "Admin")),
            None,
        )
        .await;
        assert_eq!(body["phone"], Value::Null);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn about_refuses_before_calling_core() {
    let core = MockServer::start().await;
    with_env(Some(&core.uri()), async {
        let admin = bearer(1, "Admin");
        let other_scheme = format!("Token {}", support::token(1, "Admin"));
        for (uri, authorization, expected) in [
            ("/user/abc/about", Some(admin.as_str()), 400),
            ("/user/7/about", None, 401),
            ("/user/abc/about", None, 401),
            ("/user/7/about", Some(other_scheme.as_str()), 401),
        ] {
            let (status, body, cache) = send(Method::GET, uri, authorization, None).await;
            assert_eq!(status, expected, "{uri}");
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert_contract("GET", "/user/{userId}/about", status, &body);
        }
        let (_, body, _) = send(Method::GET, "/user/abc/about", Some(&admin), None).await;
        assert_eq!(body["error"]["message"], "Validation failed");
        assert_eq!(detail_paths(&body), ["params.userId"]);
        // An unknown /user path is checked like the others, then the JSON 404.
        let (status, _, _) = send(Method::GET, "/user/unknown/path", None, None).await;
        assert_eq!(status, 401);
        let (status, body, _) = send(Method::GET, "/user/unknown/path", Some(&admin), None).await;
        assert_eq!(
            (status, body["error"]["message"].as_str()),
            (404, Some("Route not found"))
        );
    })
    .await;
    assert!(received(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn about_maps_core_errors() {
    for (core_status, expected) in [(401, 401), (404, 404), (403, 502), (409, 502)] {
        let core = MockServer::start().await;
        mount_text_error(
            &core,
            "GET",
            "/api/v1/user/7/",
            core_status,
            "Unknown user 7 in table users",
        )
        .await;
        with_env(Some(&core.uri()), async {
            let (status, body, _) = send(
                Method::GET,
                "/user/7/about",
                Some(&bearer(1, "Admin")),
                None,
            )
            .await;
            assert_eq!(status, expected, "Core {core_status}");
            assert!(!body.to_string().contains("table users"));
            assert_contract("GET", "/user/{userId}/about", status, &body);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn passkey_options_answer_the_options_only() {
    let core = MockServer::start().await;
    let creation = json!({"publicKey": {"challenge": "q1w2e3"}});
    mount(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        200,
        json!({"options": creation, "extra": 1}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"current_password": "pw"})),
        )
        .await;
        assert_eq!((status, &body), (200, &json!({"options": creation})));
        assert_contract("POST", "/user/me/passkeys/options", status, &body);
    })
    .await;
    let core = MockServer::start().await;
    mount(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        200,
        json!({}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"current_password": "pw"})),
        )
        .await;
        assert_eq!(status, 502);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn passkey_registration_stores_the_label_and_credential_only() {
    let core = MockServer::start().await;
    let mut answer = stored_passkey();
    answer["secret"] = json!("never relayed");
    mount(&core, "POST", "/api/v1/user/me/passkeys/", 201, answer).await;
    with_env(Some(&core.uri()), async {
        let body = json!({"label": "Google Password Manager", "credential": credential(), "role": "Admin"});
        let (status, body, _) = send(Method::POST, "/user/me/passkeys", Some(&bearer(1, "Admin")), Some(body)).await;
        assert_eq!((status, &body), (201, &stored_passkey()));
        assert_contract("POST", "/user/me/passkeys", status, &body);
    })
    .await;
    assert_eq!(
        last_body(&core, "/api/v1/user/me/passkeys/").await,
        json!({"label": "Google Password Manager", "credential": credential()})
    );
}

#[actix_web::test]
#[serial]
async fn passkey_creation_keeps_declared_core_errors_and_the_503() {
    for core_status in [400, 403, 409, 429] {
        let core = MockServer::start().await;
        mount_text_error(
            &core,
            "POST",
            "/api/v1/user/me/passkeys/",
            core_status,
            "refused",
        )
        .await;
        with_env(Some(&core.uri()), async {
            let body = json!({"label": "x", "credential": credential()});
            let (status, body, _) = send(
                Method::POST,
                "/user/me/passkeys",
                Some(&bearer(1, "Admin")),
                Some(body),
            )
            .await;
            assert_eq!(status, core_status);
            assert_contract("POST", "/user/me/passkeys", status, &body);
        })
        .await;
    }
    let core = MockServer::start().await;
    mount_text_error(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        503,
        "Passkeys are not configured.",
    )
    .await;
    mount_text_error(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/",
        503,
        "Passkeys are not configured.",
    )
    .await;
    mount_text_error(
        &core,
        "PATCH",
        "/api/v1/user/me/passkeys/7/",
        503,
        "Passkeys are not configured.",
    )
    .await;
    with_env(Some(&core.uri()), async {
        let admin = bearer(1, "Admin");
        let (options, body, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&admin),
            Some(json!({"current_password": "pw"})),
        )
        .await;
        assert_eq!(body["error"]["message"], "Passkeys are not configured");
        let (register, _, _) = send(
            Method::POST,
            "/user/me/passkeys",
            Some(&admin),
            Some(json!({"label": "x", "credential": credential()})),
        )
        .await;
        // The rename does not keep it.
        let (rename, _, _) = send(
            Method::PATCH,
            "/user/me/passkeys/7",
            Some(&admin),
            Some(json!({"label": "x"})),
        )
        .await;
        assert_eq!([options, register, rename], [503, 503, 502]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn passkey_routes_validate_before_calling_core() {
    let core = MockServer::start().await;
    with_env(Some(&core.uri()), async {
        let admin = bearer(1, "Admin");
        for label in [json!(""), json!("x".repeat(101))] {
            let (status, body, _) = send(
                Method::POST,
                "/user/me/passkeys",
                Some(&admin),
                Some(json!({"label": label, "credential": credential()})),
            )
            .await;
            assert_eq!(status, 400);
            assert_eq!(detail_paths(&body), ["body.label"]);
        }
        let (status, body, _) = send(
            Method::POST,
            "/user/me/passkeys",
            Some(&admin),
            Some(json!({"label": "x", "credential": []})),
        )
        .await;
        assert_eq!(
            (status, detail_paths(&body)),
            (400, vec!["body.credential".to_owned()])
        );
        for (uri, label, authorization, expected) in [
            ("/user/me/passkeys/abc", "x", Some(admin.as_str()), 400),
            ("/user/me/passkeys/0", "x", Some(admin.as_str()), 400),
            (
                "/user/me/passkeys/2147483648",
                "x",
                Some(admin.as_str()),
                400,
            ),
            ("/user/me/passkeys/7", "", Some(admin.as_str()), 400),
            ("/user/me/passkeys/7", "x", None, 401),
        ] {
            let (status, body, _) = send(
                Method::PATCH,
                uri,
                authorization,
                Some(json!({"label": label})),
            )
            .await;
            assert_eq!(status, expected, "{uri} {label:?}");
            assert_contract("PATCH", "/user/me/passkeys/{passkeyId}", status, &body);
        }
        let (options, _, _) = send(Method::POST, "/user/me/passkeys/options", None, None).await;
        assert_eq!(options, 401);
    })
    .await;
    assert!(received(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn passkey_rename_answers_the_stored_passkey_and_maps_core_errors() {
    let core = MockServer::start().await;
    let mut renamed = stored_passkey();
    renamed["label"] = json!("Ordinateur de la mairie");
    let mut answer = renamed.clone();
    answer["secret"] = json!("never relayed");
    mount(&core, "PATCH", "/api/v1/user/me/passkeys/7/", 200, answer).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::PATCH,
            "/user/me/passkeys/7",
            Some(&bearer(1, "Admin")),
            Some(json!({"label": "Ordinateur de la mairie", "role": "Admin"})),
        )
        .await;
        assert_eq!((status, &body), (200, &renamed));
        assert_contract("PATCH", "/user/me/passkeys/{passkeyId}", status, &body);
    })
    .await;
    assert_eq!(
        last_body(&core, "/api/v1/user/me/passkeys/7/").await,
        json!({"label": "Ordinateur de la mairie"})
    );
    for (core_status, expected) in [(400, 400), (404, 404), (500, 502)] {
        let core = MockServer::start().await;
        mount_text_error(
            &core,
            "PATCH",
            "/api/v1/user/me/passkeys/7/",
            core_status,
            "Passkey not found.",
        )
        .await;
        with_env(Some(&core.uri()), async {
            let (status, body, _) = send(
                Method::PATCH,
                "/user/me/passkeys/7",
                Some(&bearer(1, "Admin")),
                Some(json!({"label": "x"})),
            )
            .await;
            assert_eq!(status, expected);
            assert!(!body.to_string().contains("Passkey not found."));
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn session_report_relays_the_contract_fields_only() {
    let core = MockServer::start().await;
    mount(
        &core,
        "POST",
        "/api/v1/sessions/report",
        200,
        json!({"revoked": true, "internal": "never relayed"}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let report = json!({"level": "possible", "ip_address": "198.51.100.23", "device_info": "Firefox", "user_id": 2});
        let (status, body, _) = send(Method::POST, "/user/me/sessions/report", Some(&bearer(1, "Admin")), Some(report)).await;
        assert_eq!((status, &body), (200, &json!({"revoked": true})));
        assert_contract("POST", "/user/me/sessions/report", status, &body);
        let report = json!({"level": "ip_change", "ip_address": "2001:db8::1"});
        let (status, _, _) = send(Method::POST, "/user/me/sessions/report", Some(&bearer(1, "Admin")), Some(report)).await;
        assert_eq!(status, 200);
    })
    .await;
    let bodies: Vec<Value> = core
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(
        bodies,
        [
            json!({"level": "possible", "ip_address": "198.51.100.23", "device_info": "Firefox"}),
            json!({"level": "ip_change", "ip_address": "2001:db8::1", "device_info": ""}),
        ]
    );
}

#[actix_web::test]
#[serial]
async fn session_report_refuses_invalid_reports_and_keeps_core_400() {
    let core = MockServer::start().await;
    with_env(Some(&core.uri()), async {
        let admin = bearer(1, "Admin");
        for (report, authorization, expected, field) in [
            (json!({"level": "stolen", "ip_address": "198.51.100.23"}), Some(admin.as_str()), 400, Some("body.level")),
            (json!({"level": "possible", "ip_address": "not-an-address"}), Some(admin.as_str()), 400, Some("body.ip_address")),
            (json!({"level": "possible", "ip_address": "198.51.100.23", "device_info": "x".repeat(256)}), Some(admin.as_str()), 400, Some("body.device_info")),
            (json!({"level": "possible", "ip_address": "198.51.100.23"}), None, 401, None),
        ] {
            let (status, body, _) = send(Method::POST, "/user/me/sessions/report", authorization, Some(report)).await;
            assert_eq!(status, expected);
            if let Some(field) = field {
                assert_eq!(detail_paths(&body), [field]);
            }
        }
    })
    .await;
    assert!(received(&core).await.is_empty());
    mount_text_error(
        &core,
        "POST",
        "/api/v1/sessions/report",
        400,
        "The JWT carries no session id.",
    )
    .await;
    with_env(Some(&core.uri()), async {
        let report = json!({"level": "possible", "ip_address": "198.51.100.23"});
        let (status, body, _) = send(
            Method::POST,
            "/user/me/sessions/report",
            Some(&bearer(1, "Admin")),
            Some(report),
        )
        .await;
        assert_eq!(status, 400);
        assert!(!body.to_string().contains("session id"));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn security_alert_relays_the_pending_alert_or_204() {
    let core = MockServer::start().await;
    let mut answer = alert();
    answer["internal"] = json!("never relayed");
    mount(&core, "GET", "/api/v1/user/me/security-alert/", 200, answer).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::GET,
            "/user/me/security-alert",
            Some(&bearer(1, "Admin")),
            None,
        )
        .await;
        assert_eq!((status, &body), (200, &alert()));
        assert_contract("GET", "/user/me/security-alert", status, &body);
    })
    .await;
    for answer in [
        ResponseTemplate::new(204),
        ResponseTemplate::new(200).set_body_json(Value::Null),
    ] {
        let core = MockServer::start().await;
        Mock::given(path("/api/v1/user/me/security-alert/"))
            .respond_with(answer)
            .mount(&core)
            .await;
        with_env(Some(&core.uri()), async {
            let (status, _, _) = send(
                Method::GET,
                "/user/me/security-alert",
                Some(&bearer(1, "Admin")),
                None,
            )
            .await;
            assert_eq!(status, 204);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn security_alert_acknowledgement_keeps_core_404_and_validates_the_id() {
    let core = MockServer::start().await;
    mount(
        &core,
        "POST",
        "/api/v1/user/me/security-alert/12/acknowledge/",
        204,
        Value::Null,
    )
    .await;
    mount_text_error(
        &core,
        "POST",
        "/api/v1/user/me/security-alert/13/acknowledge/",
        404,
        "Unknown alert",
    )
    .await;
    with_env(Some(&core.uri()), async {
        let admin = bearer(1, "Admin");
        let (status, _, _) = send(
            Method::POST,
            "/user/me/security-alert/12/acknowledge",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, 204);
        let (status, body, _) = send(
            Method::POST,
            "/user/me/security-alert/13/acknowledge",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, 404);
        assert_contract(
            "POST",
            "/user/me/security-alert/{alertId}/acknowledge",
            status,
            &body,
        );
        let (status, body, _) = send(
            Method::POST,
            "/user/me/security-alert/abc/acknowledge",
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(
            (status, detail_paths(&body)),
            (400, vec!["params.alertId".to_owned()])
        );
    })
    .await;
    assert_eq!(received(&core).await.len(), 2);
}

#[actix_web::test]
#[serial]
async fn login_routes_are_not_served() {
    let core = MockServer::start().await;
    with_env(Some(&core.uri()), async {
        for route in [
            "/auth/login",
            "/auth/login/2fa",
            "/auth/passkey/options",
            "/auth/passkey",
            "/auth/2fa/setup",
            "/auth/forgot_password",
            "/auth/register",
        ] {
            let (status, body, _) = send(
                Method::POST,
                route,
                Some(&bearer(1, "Admin")),
                Some(json!({"email": "alice@mairie.test", "password": "MotDePasse123"})),
            )
            .await;
            assert_eq!(status, 404, "{route}");
            assert_eq!(
                body,
                json!({"error": {"code": "NOT_FOUND", "message": "Route not found", "details": []}})
            );
        }
    })
    .await;
    assert!(received(&core).await.is_empty());
    let paths = bff_mairie360::openapi::document()["paths"]
        .as_object()
        .unwrap();
    // Only the session renewal, end and handoff exchange are relayed (for the single front); sign-in stays on the
    // auth service.
    assert!(
        paths
            .keys()
            .filter(|route| route.starts_with("/auth"))
            .all(|route| ["/auth/refresh", "/auth/logout", "/auth/exchange"]
                .contains(&route.as_str()))
    );
}

#[actix_web::test]
#[serial]
async fn mair_1286_passkey_options_need_one_proof_and_forward_it() {
    let core = MockServer::start().await;
    mount(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        200,
        json!({"options": {"publicKey": {"challenge": "q1w2e3"}}}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        for body in [
            None,
            Some(json!({})),
            Some(json!({"current_password": "pw", "code": "123456"})),
        ] {
            let (status, answer, _) = send(
                Method::POST,
                "/user/me/passkeys/options",
                Some(&bearer(1, "Admin")),
                body.clone(),
            )
            .await;
            assert_eq!(status, 400, "{body:?}");
            assert_contract("POST", "/user/me/passkeys/options", status, &answer);
        }
        assert!(received(&core).await.is_empty(), "nothing reaches Core");
        let (status, _, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"current_password": "pw"})),
        )
        .await;
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        last_body(&core, "/api/v1/user/me/passkeys/options/").await,
        json!({"current_password": "pw"})
    );

    let core = MockServer::start().await;
    mount_text_error(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        422,
        "wrong",
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"code": "123456"})),
        )
        .await;
        assert_eq!(status, 422);
        assert_contract("POST", "/user/me/passkeys/options", status, &body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1286_passkey_options_need_one_proof_and_forward_it() {
    let core = MockServer::start().await;
    mount(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        200,
        json!({"options": {"publicKey": {"challenge": "q1w2e3"}}}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        for body in [
            None,
            Some(json!({})),
            Some(json!({"current_password": "pw", "code": "123456"})),
        ] {
            let (status, answer, _) = send(
                Method::POST,
                "/user/me/passkeys/options",
                Some(&bearer(1, "Admin")),
                body.clone(),
            )
            .await;
            assert_eq!(status, 400, "{body:?}");
            assert_contract("POST", "/user/me/passkeys/options", status, &answer);
        }
        assert!(received(&core).await.is_empty(), "nothing reaches Core");
        let (status, _, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"current_password": "pw"})),
        )
        .await;
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        last_body(&core, "/api/v1/user/me/passkeys/options/").await,
        json!({"current_password": "pw"})
    );

    let core = MockServer::start().await;
    mount_text_error(
        &core,
        "POST",
        "/api/v1/user/me/passkeys/options/",
        422,
        "wrong",
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/user/me/passkeys/options",
            Some(&bearer(1, "Admin")),
            Some(json!({"code": "123456"})),
        )
        .await;
        assert_eq!(status, 422);
        assert_contract("POST", "/user/me/passkeys/options", status, &body);
    })
    .await;
}
