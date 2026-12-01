//! `GET /me` and `GET /session/me` against a mocked Core API, through the whole app.

#[path = "support/user.rs"]
mod fixtures;
mod support;

use actix_web::http::Method;
use fixtures::assert_user_contract as assert_contract;
use fixtures::{group, me, mount, received, send};
use serde_json::json;
use serial_test::serial;
use support::{bearer, with_env};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn core_with_me(user: serde_json::Value) -> MockServer {
    let core = MockServer::start().await;
    mount(&core, "GET", "/api/v1/user/me/", 200, user).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/groups/"))
        .and(query_param("limit", "500"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"groups": [group(7)]})))
        .mount(&core)
        .await;
    core
}

#[actix_web::test]
#[serial]
async fn me_returns_the_user_groups_roles_and_modules_on_both_paths() {
    let core = core_with_me(me("Responsable")).await;
    with_env(Some(&core.uri()), async {
        for uri in ["/me", "/session/me", "/me/"] {
            let (status, body, cache) =
                send(Method::GET, uri, Some(&bearer(42, "Responsable")), None).await;
            assert_eq!(status, 200, "{uri}");
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert_eq!(body["user"]["email"], "alice@mairie.test");
            assert_eq!(body["groups"], json!([group(7)]));
            assert_eq!(body["roles"], json!(["Responsable"]));
            assert_eq!(body["modules"], json!(["dashboard"]));
            assert_contract("GET", "/me", status, &body);
        }
    })
    .await;
    // The caller's token is forwarded as is.
    let requests = core.received_requests().await.unwrap();
    assert!(requests
        .iter()
        .all(|request| request.headers["authorization"]
            .to_str()
            .unwrap()
            .starts_with("Bearer ")));
}

#[actix_web::test]
#[serial]
async fn me_drops_the_fields_core_adds_beyond_the_contract() {
    let mut user = me("Admin");
    user["password_hash"] = json!("x");
    user["is_archived"] = json!(false);
    let core = MockServer::start().await;
    mount(&core, "GET", "/api/v1/user/me/", 200, user).await;
    let mut noted = group(1);
    noted["internal_note"] = json!("secret");
    mount(
        &core,
        "GET",
        "/api/v1/groups/",
        200,
        json!({"groups": [noted]}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::GET, "/me", Some(&bearer(1, "Admin")), None).await;
        assert_eq!(status, 200);
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["user", "groups", "roles", "modules"]);
        assert!(body["user"].get("password_hash").is_none());
        assert!(body["user"].get("is_archived").is_none());
        assert!(body["groups"][0].get("internal_note").is_none());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn me_answers_502_when_core_answers_out_of_contract() {
    let core = MockServer::start().await;
    mount(
        &core,
        "GET",
        "/api/v1/user/me/",
        200,
        json!({"email": "a@b.c"}),
    )
    .await;
    mount(&core, "GET", "/api/v1/groups/", 200, json!({"groups": []})).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::GET, "/me", Some(&bearer(1, "Admin")), None).await;
        assert_eq!(status, 502);
        assert!(!body.to_string().contains("a@b.c"));
        assert_contract("GET", "/me", status, &body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn me_prefers_a_non_empty_roles_list_and_falls_back_on_role() {
    let mut user = me("Admin");
    user["roles"] = json!(["Admin", "Responsable"]);
    let core = core_with_me(user).await;
    with_env(Some(&core.uri()), async {
        let (_, body, _) = send(Method::GET, "/me", Some(&bearer(1, "Admin")), None).await;
        assert_eq!(body["roles"], json!(["Admin", "Responsable"]));
    })
    .await;
    let mut user = me("Admin");
    user["roles"] = json!([]);
    user.as_object_mut().unwrap().remove("modules");
    let core = core_with_me(user).await;
    with_env(Some(&core.uri()), async {
        let (_, body, _) = send(Method::GET, "/me", Some(&bearer(1, "Admin")), None).await;
        assert_eq!(body["roles"], json!(["Admin"]));
        assert!(body.get("modules").is_none());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn me_retries_a_transient_core_failure_once() {
    let core = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&core)
        .await;
    mount(&core, "GET", "/api/v1/user/me/", 200, me("Agent")).await;
    mount(&core, "GET", "/api/v1/groups/", 200, json!({"groups": []})).await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::GET, "/me", Some(&bearer(2, "Agent")), None).await;
        assert_eq!(status, 200);
    })
    .await;
    let me_calls = received(&core)
        .await
        .iter()
        .filter(|request| request.starts_with("GET /api/v1/user/me/"))
        .count();
    assert_eq!(me_calls, 2);
}

#[actix_web::test]
#[serial]
async fn me_relays_core_401_and_maps_other_failures_to_502() {
    for (core_status, expected) in [(401, 401), (403, 502), (500, 502)] {
        let core = MockServer::start().await;
        mount(
            &core,
            "GET",
            "/api/v1/user/me/",
            core_status,
            json!({"message": "core detail"}),
        )
        .await;
        mount(&core, "GET", "/api/v1/groups/", 200, json!({"groups": []})).await;
        with_env(Some(&core.uri()), async {
            let (status, body, cache) =
                send(Method::GET, "/me", Some(&bearer(2, "Agent")), None).await;
            assert_eq!(status, expected, "Core {core_status}");
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert!(!body.to_string().contains("core detail"));
        })
        .await;
    }
    let core = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "30"))
        .mount(&core)
        .await;
    mount(&core, "GET", "/api/v1/groups/", 200, json!({"groups": []})).await;
    with_env(Some(&core.uri()), async {
        let service = actix_web::test::init_service(bff_mairie360::app()).await;
        let response = actix_web::test::call_service(
            &service,
            actix_web::test::TestRequest::get()
                .uri("/me")
                .insert_header(("authorization", bearer(2, "Agent")))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), 429);
        assert_eq!(response.headers().get("retry-after").unwrap(), "30");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn me_refuses_a_missing_session_without_calling_core() {
    let core = MockServer::start().await;
    with_env(Some(&core.uri()), async {
        let (status, body, cache) = send(Method::GET, "/me", None, None).await;
        assert_eq!(status, 401);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(
            body,
            json!({"error": {"code": "UNAUTHORIZED", "message": "Invalid session.", "details": []}})
        );
        let (status, _, _) = send(Method::GET, "/session/me", Some("Basic abc"), None).await;
        assert_eq!(status, 401);
    })
    .await;
    assert!(received(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn me_answers_503_without_core_and_unknown_session_paths_stay_404() {
    with_env(None, async {
        let (status, body, _) = send(Method::GET, "/me", Some(&bearer(2, "Agent")), None).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (503, Some("SERVICE_UNAVAILABLE"))
        );
        for uri in ["/session/other", "/session", "/auth/login"] {
            let (status, body, _) = send(Method::GET, uri, None, None).await;
            assert_eq!(status, 404, "{uri}");
            assert_eq!(body["error"]["message"], "Route not found");
        }
        let (status, _, _) = send(Method::POST, "/me", Some(&bearer(2, "Agent")), None).await;
        assert_eq!(status, 404);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn me_forwards_the_callers_bearer_to_core() {
    let core = MockServer::start().await;
    let authorization = bearer(42, "Agent");
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .and(header("authorization", authorization.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(me("Agent")))
        .mount(&core)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/groups/"))
        .and(header("authorization", authorization.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"groups": []})))
        .mount(&core)
        .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::GET, "/me", Some(&authorization), None).await;
        assert_eq!(status, 200);
    })
    .await;
}
