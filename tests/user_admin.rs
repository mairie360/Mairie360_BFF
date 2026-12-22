//! `/admin/*` against a mocked Core API (and Project API for the projects without a group), through the whole app.

#[path = "support/user.rs"]
mod fixtures;
mod support;

use actix_web::http::Method;
use fixtures::{
    admin_user_row, admin_users_page, assert_user_contract as assert_contract, detail_paths, group,
    last_body, me, mount, mount_me, received, role, send, session,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, sign, with_env};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SESSION_ID: &str = "4f7c2a9e-8d31-4c55-9a0b-3e1f6d2c8b70";

fn admin() -> String {
    bearer(1, "Admin")
}

/// Core with the caller's `/user/me/` answering `role`.
async fn core_as(role: &str) -> MockServer {
    let core = MockServer::start().await;
    mount_me(&core, role).await;
    core
}

/// The requests Core received besides the role check.
async fn business_calls(core: &MockServer) -> Vec<String> {
    received(core)
        .await
        .into_iter()
        .filter(|request| request != "GET /api/v1/user/me/")
        .collect()
}

async fn text_error(core: &MockServer, verb: &str, route: &str, status: u16) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_string("duplicate key value violates unique constraint"),
        )
        .mount(core)
        .await;
}

fn two_factor_policy() -> Value {
    json!({"required": true, "totp_allowed": true, "passkey_allowed": false, "backup_codes_allowed": true, "updated_by": 1, "updated_at": "2026-11-17T09:30:00Z"})
}

/// Every administration operation answering 2xx, with its Core answer and the expected status.
/// `(method, uri, contract template, body, Core method, Core path, Core status, Core body, expected status)`.
type Case = (
    Method,
    &'static str,
    &'static str,
    Option<Value>,
    &'static str,
    &'static str,
    u16,
    Value,
    u16,
);

fn happy_paths() -> Vec<Case> {
    let user_body = json!({"email": "jane.doe@mairie360.fr", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1"});
    let role_body =
        json!({"name": "Agent", "description": "Municipal agent", "modules": ["dashboard"]});
    let group_page = json!({"groups": [group(4)]});
    let alert = json!({"id": 12, "level": "possible", "ip_address": "198.51.100.23", "device_info": "Firefox", "created_at": "2026-11-23T08:12:00+00:00", "acknowledged_at": null, "user": {"id": 42, "first_name": "Camille", "last_name": "Martin"}});
    let log = json!({"action": "SUSPICIOUS_IP_CHANGE", "session_id": SESSION_ID, "ip_address": "198.51.100.23", "device_info": "Firefox", "occurred_at": "2026-11-23T08:12:00+00:00"});
    vec![
        (
            Method::GET,
            "/admin/users",
            "/admin/users",
            None,
            "GET",
            "/api/v1/admin/users/",
            200,
            admin_users_page(&[admin_user_row(1)]),
            200,
        ),
        (
            Method::POST,
            "/admin/users",
            "/admin/users",
            Some(user_body),
            "POST",
            "/api/v1/admin/users/",
            201,
            json!({"id": 9}),
            201,
        ),
        (
            Method::PATCH,
            "/admin/users/7",
            "/admin/users/{userId}",
            Some(json!({"first_name": "Jane"})),
            "PATCH",
            "/api/v1/admin/users/7/",
            200,
            json!("User updated"),
            200,
        ),
        (
            Method::DELETE,
            "/admin/users/7",
            "/admin/users/{userId}",
            None,
            "DELETE",
            "/api/v1/admin/users/7/",
            200,
            json!("User deleted"),
            200,
        ),
        (
            Method::DELETE,
            "/admin/users/7/2fa",
            "/admin/users/{userId}/2fa",
            None,
            "DELETE",
            "/api/v1/admin/users/7/2fa",
            204,
            Value::Null,
            204,
        ),
        (
            Method::GET,
            "/admin/users/7/sessions",
            "/admin/users/{userId}/sessions",
            None,
            "GET",
            "/api/v1/admin/users/7/",
            200,
            json!({"user": {}, "sessions": [session(SESSION_ID)]}),
            200,
        ),
        (
            Method::DELETE,
            "/admin/users/7/sessions",
            "/admin/users/{userId}/sessions",
            None,
            "DELETE",
            "/api/v1/admin/users/7/sessions",
            204,
            Value::Null,
            204,
        ),
        (
            Method::DELETE,
            "/admin/users/7/sessions/4f7c2a9e-8d31-4c55-9a0b-3e1f6d2c8b70",
            "/admin/users/{userId}/sessions/{sessionId}",
            None,
            "DELETE",
            "/api/v1/admin/users/7/sessions/4f7c2a9e-8d31-4c55-9a0b-3e1f6d2c8b70",
            204,
            Value::Null,
            204,
        ),
        (
            Method::POST,
            "/admin/users/7/suspend",
            "/admin/users/{userId}/suspend",
            None,
            "POST",
            "/api/v1/admin/users/7/suspend",
            204,
            Value::Null,
            204,
        ),
        (
            Method::POST,
            "/admin/users/7/reactivate",
            "/admin/users/{userId}/reactivate",
            None,
            "POST",
            "/api/v1/admin/users/7/reactivate",
            204,
            Value::Null,
            204,
        ),
        (
            Method::POST,
            "/admin/users/7/roles",
            "/admin/users/{userId}/roles",
            Some(json!({"role_id": 3})),
            "POST",
            "/api/v1/admin/users/7/roles/",
            200,
            json!("Role added"),
            200,
        ),
        (
            Method::DELETE,
            "/admin/users/7/roles/3",
            "/admin/users/{userId}/roles/{roleId}",
            None,
            "DELETE",
            "/api/v1/admin/users/7/roles/3",
            200,
            json!("Role removed"),
            200,
        ),
        (
            Method::PUT,
            "/admin/users/7/service",
            "/admin/users/{userId}/service",
            Some(json!({"service_id": null})),
            "PUT",
            "/api/v1/admin/users/7/service",
            204,
            Value::Null,
            204,
        ),
        (
            Method::GET,
            "/admin/users/7/connection-logs",
            "/admin/users/{userId}/connection-logs",
            None,
            "GET",
            "/api/v1/admin/users/7/connection-logs",
            200,
            json!([log]),
            200,
        ),
        (
            Method::GET,
            "/admin/services",
            "/admin/services",
            None,
            "GET",
            "/api/v1/admin/services/",
            200,
            json!({"services": [{"id": 1, "name": "Urbanisme", "created_at": "2026-11-20T08:00:00Z", "agents": 0}]}),
            200,
        ),
        (
            Method::POST,
            "/admin/services",
            "/admin/services",
            Some(json!({"name": "Urbanisme"})),
            "POST",
            "/api/v1/admin/services/",
            201,
            json!({"id": 1, "name": "Urbanisme", "created_at": "2026-11-20T08:00:00Z", "agents": 0}),
            201,
        ),
        (
            Method::PATCH,
            "/admin/services/1",
            "/admin/services/{serviceId}",
            Some(json!({"name": "Voirie"})),
            "PATCH",
            "/api/v1/admin/services/1",
            200,
            json!({"id": 1, "name": "Voirie", "created_at": "2026-11-20T08:00:00Z", "agents": 0}),
            200,
        ),
        (
            Method::DELETE,
            "/admin/services/1",
            "/admin/services/{serviceId}",
            None,
            "DELETE",
            "/api/v1/admin/services/1",
            204,
            Value::Null,
            204,
        ),
        (
            Method::GET,
            "/admin/roles",
            "/admin/roles",
            None,
            "GET",
            "/api/v1/admin/roles/",
            200,
            json!({"roles": [role(1, "Admin")]}),
            200,
        ),
        (
            Method::POST,
            "/admin/roles",
            "/admin/roles",
            Some(role_body.clone()),
            "POST",
            "/api/v1/admin/roles/",
            201,
            json!({"id": 3}),
            201,
        ),
        (
            Method::PUT,
            "/admin/roles/3",
            "/admin/roles/{roleId}",
            Some(role_body),
            "PUT",
            "/api/v1/admin/roles/3",
            200,
            role(3, "Agent"),
            200,
        ),
        (
            Method::PATCH,
            "/admin/roles/3",
            "/admin/roles/{roleId}",
            Some(json!({"description": null})),
            "PATCH",
            "/api/v1/admin/roles/3",
            200,
            role(3, "Agent"),
            200,
        ),
        (
            Method::DELETE,
            "/admin/roles/3",
            "/admin/roles/{roleId}",
            None,
            "DELETE",
            "/api/v1/admin/roles/3",
            204,
            Value::Null,
            204,
        ),
        (
            Method::GET,
            "/admin/groups",
            "/admin/groups",
            None,
            "GET",
            "/api/v1/admin/groups/",
            200,
            group_page,
            200,
        ),
        (
            Method::POST,
            "/admin/groups",
            "/admin/groups",
            Some(json!({"name": "Culture", "description": "", "color": "teal"})),
            "POST",
            "/api/v1/groups/",
            201,
            json!({"id": 4}),
            201,
        ),
        (
            Method::GET,
            "/admin/groups/4",
            "/admin/groups/{groupId}",
            None,
            "GET",
            "/api/v1/groups/4/",
            200,
            json!({"group": group(4)}),
            200,
        ),
        (
            Method::PATCH,
            "/admin/groups/4",
            "/admin/groups/{groupId}",
            Some(json!({"color": null})),
            "PATCH",
            "/api/v1/groups/4/",
            200,
            group(4),
            200,
        ),
        (
            Method::DELETE,
            "/admin/groups/4",
            "/admin/groups/{groupId}",
            None,
            "DELETE",
            "/api/v1/groups/4/",
            204,
            Value::Null,
            204,
        ),
        (
            Method::GET,
            "/admin/groups/4/users",
            "/admin/groups/{groupId}/users",
            None,
            "GET",
            "/api/v1/admin/users/",
            200,
            admin_users_page(&[admin_user_row(7)]),
            200,
        ),
        (
            Method::GET,
            "/admin/sessions",
            "/admin/sessions",
            None,
            "GET",
            "/api/v1/sessions/",
            200,
            json!({"sessions": [session(SESSION_ID)]}),
            200,
        ),
        (
            Method::GET,
            "/admin/sessions/history",
            "/admin/sessions/history",
            None,
            "GET",
            "/api/v1/sessions/history",
            200,
            json!({"sessions": [session(SESSION_ID)]}),
            200,
        ),
        (
            Method::POST,
            "/admin/sessions/revoke",
            "/admin/sessions/revoke",
            Some(json!({"refresh_token": "opaque"})),
            "POST",
            "/api/v1/sessions/revoke",
            200,
            json!("Session revoked"),
            200,
        ),
        (
            Method::GET,
            "/admin/two-factor-policy",
            "/admin/two-factor-policy",
            None,
            "GET",
            "/api/v1/admin/two-factor-policy",
            200,
            two_factor_policy(),
            200,
        ),
        (
            Method::PUT,
            "/admin/two-factor-policy",
            "/admin/two-factor-policy",
            Some(
                json!({"required": true, "totp_allowed": true, "passkey_allowed": false, "backup_codes_allowed": true}),
            ),
            "PUT",
            "/api/v1/admin/two-factor-policy",
            200,
            two_factor_policy(),
            200,
        ),
        (
            Method::GET,
            "/admin/security-alerts",
            "/admin/security-alerts",
            None,
            "GET",
            "/api/v1/admin/security-alerts/",
            200,
            json!([alert]),
            200,
        ),
    ]
}

#[actix_web::test]
#[serial]
async fn every_administration_route_relays_core_for_an_administrator() {
    for (verb, uri, template, body, core_verb, core_path, core_status, core_body, expected) in
        happy_paths()
    {
        let core = core_as("Admin").await;
        mount(&core, core_verb, core_path, core_status, core_body).await;
        with_env(Some(&core.uri()), async {
            let (status, answer, cache) = send(verb.clone(), uri, Some(&admin()), body).await;
            assert_eq!(status, expected, "{verb} {uri}: {answer}");
            assert_eq!(cache.as_deref(), Some("no-store"), "{verb} {uri}");
            if status != 204 {
                assert_contract(verb.as_str(), template, status, &answer);
            }
        })
        .await;
        let calls = business_calls(&core).await;
        assert_eq!(calls.len(), 1, "{verb} {uri}: {calls:?}");
        assert!(
            calls[0].starts_with(&format!("{core_verb} {core_path}")),
            "{verb} {uri}: {calls:?}"
        );
    }
}

#[actix_web::test]
#[serial]
async fn administration_reads_keep_only_the_contract_fields() {
    let core = core_as("Admin").await;
    let mut row = admin_user_row(7);
    row["password_hash"] = json!("never relayed");
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/",
        200,
        admin_users_page(&[row]),
    )
    .await;
    let mut ended = session(SESSION_ID);
    ended["token_hash"] = json!("never relayed");
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/42/",
        200,
        json!({"user": {"first_name": "A"}, "roles": [], "sessions": [ended]}),
    )
    .await;
    let mut policy = two_factor_policy();
    policy["internal"] = json!("hidden");
    mount(&core, "GET", "/api/v1/admin/two-factor-policy", 200, policy).await;
    with_env(Some(&core.uri()), async {
        let (_, body, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
        assert!(!body.to_string().contains("password_hash"));
        assert_eq!(body["users"][0]["email"], "admin@mairie360.fr");
        let (_, body, _) = send(
            Method::GET,
            "/admin/users/42/sessions",
            Some(&admin()),
            None,
        )
        .await;
        assert_eq!(body, json!({"sessions": [session(SESSION_ID)]}));
        let (_, body, _) = send(
            Method::GET,
            "/admin/two-factor-policy",
            Some(&admin()),
            None,
        )
        .await;
        assert_eq!(body, two_factor_policy());
        // Group members carry their identity, not the administration fields.
        let (_, body, _) = send(Method::GET, "/admin/groups/4/users", Some(&admin()), None).await;
        let member = body["users"][0].as_object().unwrap();
        let mut fields: Vec<&str> = member.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "email",
                "first_name",
                "id",
                "is_archived",
                "last_name",
                "phone_number",
                "status"
            ]
        );
    })
    .await;
    assert!(received(&core)
        .await
        .contains(&"GET /api/v1/admin/users/?group_id=4&page_size=500".to_owned()));
}

#[actix_web::test]
#[serial]
async fn administration_read_answers_502_when_core_is_out_of_contract() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/two-factor-policy",
        200,
        json!({"required": "yes"}),
    )
    .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/roles/",
        200,
        json!({"roles": [{"id": "x"}]}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        for uri in ["/admin/two-factor-policy", "/admin/roles"] {
            let (status, body, _) = send(Method::GET, uri, Some(&admin()), None).await;
            assert_eq!(status, 502, "{uri}");
            assert_eq!(body["error"]["message"], "The CORE_API answer is invalid.");
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1313_grants_the_administrator_from_core_flag_whatever_the_roles() {
    for roles in [json!(["Responsable", "Admin"]), json!(["Agent"]), json!([])] {
        let core = MockServer::start().await;
        let mut user = me("Responsable");
        user["roles"] = roles.clone();
        user["is_admin"] = json!(true);
        mount(&core, "GET", "/api/v1/user/me/", 200, user).await;
        mount(
            &core,
            "GET",
            "/api/v1/admin/users/",
            200,
            admin_users_page(&[]),
        )
        .await;
        with_env(Some(&core.uri()), async {
            let (status, _, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
            assert_eq!(status, 200, "{roles}");
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1313_a_role_named_like_the_administrator_opens_nothing() {
    for roles in [
        json!(["Administrateur"]),
        json!(["ROLE_ADMIN"]),
        json!([" role-admin "]),
        json!(["administrator"]),
        json!(["Admin"]),
    ] {
        let core = MockServer::start().await;
        let mut user = me("Responsable");
        user["roles"] = roles.clone();
        user["is_admin"] = json!(false);
        mount(&core, "GET", "/api/v1/user/me/", 200, user).await;
        with_env(Some(&core.uri()), async {
            let (status, body, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
            assert_eq!(status, 403, "{roles}");
            assert_eq!(body["error"]["message"], "Administrator role required");
        })
        .await;
        assert!(business_calls(&core).await.is_empty(), "{roles}");
    }
}

#[actix_web::test]
#[serial]
async fn mair_689_refuses_other_roles_before_any_business_call() {
    for name in ["Maire", "Responsable", "Stagiaire", "Super Admin", "User"] {
        let core = core_as(name).await;
        with_env(Some(&core.uri()), async {
            for (verb, uri) in [(Method::GET, "/admin/users"), (Method::DELETE, "/admin/users/abc"), (Method::POST, "/admin/users/42/suspend")] {
                let (status, body, cache) = send(verb, uri, Some(&bearer(2, name)), None).await;
                assert_eq!(status, 403, "{name} {uri}");
                assert_eq!(cache.as_deref(), Some("no-store"));
                assert_eq!(
                    body,
                    json!({"error": {"code": "FORBIDDEN", "message": "Administrator role required", "details": []}})
                );
            }
        })
        .await;
        assert!(business_calls(&core).await.is_empty());
    }
    // A Core answer without the administrator flag grants nothing.
    let core = MockServer::start().await;
    mount(
        &core,
        "GET",
        "/api/v1/user/me/",
        200,
        json!({"role": "Admin"}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
        assert_eq!(status, 403);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_guard_refuses_a_missing_or_forged_session_without_calling_core() {
    let core = core_as("Admin").await;
    with_env(Some(&core.uri()), async {
        let (status, body, cache) = send(Method::DELETE, "/admin/users/42", None, None).await;
        assert_eq!(status, 401);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body, json!({"error": {"code": "UNAUTHORIZED", "message": "Invalid session.", "details": []}}));
        let (status, body, _) = send(Method::DELETE, "/admin/users/42", Some("Bearer a.b.c"), None).await;
        assert_eq!(
            (status, body),
            (401, json!({"error": {"code": "UNAUTHORIZED", "message": "Invalid or expired session token.", "details": []}}))
        );
        let foreign = sign(
            &ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]),
            &json!({"alg": "EdDSA", "typ": "JWT"}),
            &json!({"sub": "1", "exp": 4_102_444_800_u64}),
        );
        let (status, _, _) = send(Method::DELETE, "/admin/users/42", Some(&format!("Bearer {foreign}")), None).await;
        assert_eq!(status, 401);
        // Neither the accessToken cookie nor another header is a credential.
        let service = actix_web::test::init_service(bff_mairie360::app()).await;
        for request in [
            actix_web::test::TestRequest::get()
                .uri("/admin/users")
                .insert_header(("cookie", format!("accessToken={}", support::token(1, "Admin"))))
                .to_request(),
            actix_web::test::TestRequest::get()
                .uri("/admin/users")
                .insert_header(("x-session-token", support::token(1, "Admin")))
                .to_request(),
        ] {
            assert_eq!(actix_web::test::call_service(&service, request).await.status(), 401);
        }
        // Unknown administration paths are guarded too.
        let (status, _, _) = send(Method::GET, "/admin/unknown", None, None).await;
        assert_eq!(status, 401);
    })
    .await;
    assert!(received(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn the_guard_answers_503_when_the_session_key_or_core_is_not_configured() {
    let core = core_as("Admin").await;
    let token = admin();
    with_env(Some(&core.uri()), async {
        temp_env::async_with_vars([("JWT_PUBLIC_KEY", None::<&str>)], async {
            let (status, body, _) = send(Method::DELETE, "/admin/users/42", Some(&token), None).await;
            assert_eq!(
                (status, &body),
                (503, &json!({"error": {"code": "SERVICE_UNAVAILABLE", "message": "The administrator session check is not configured.", "details": []}}))
            );
            assert!(!body.to_string().contains("JWT_"));
        })
        .await;
    })
    .await;
    assert!(received(&core).await.is_empty());
    with_env(None, async {
        let (status, body, _) = send(Method::GET, "/admin/users", Some(&token), None).await;
        assert_eq!(
            (status, body),
            (503, json!({"error": {"code": "SERVICE_UNAVAILABLE", "message": "The CORE_API service is not configured.", "details": []}}))
        );
        let (status, _, _) = send(Method::GET, "/admin/users", None, None).await;
        assert_eq!(status, 401, "401 before 503");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_guard_answers_502_when_core_cannot_answer_the_role_check() {
    // Nothing listens on port 1.
    with_env(Some("http://127.0.0.1:1"), async {
        let (status, body, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
        assert_eq!(
            (status, body),
            (502, json!({"error": {"code": "BAD_GATEWAY", "message": "The CORE_API service is unavailable.", "details": []}}))
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn removed_routes_answer_404_without_any_business_call() {
    let core = core_as("Admin").await;
    with_env(Some(&core.uri()), async {
        for (verb, uri, body) in [
            (
                Method::PATCH,
                "/admin/users/42/password",
                Some(json!({"new_password": "Temporary-123!"})),
            ),
            (
                Method::POST,
                "/admin/sessions/refresh",
                Some(json!({"refresh_token": "x"})),
            ),
            (Method::GET, "/admin/users/7", None),
        ] {
            let (status, body, _) = send(verb, uri, Some(&admin()), body).await;
            assert_eq!(
                (status, body["error"]["message"].as_str()),
                (404, Some("Route not found")),
                "{uri}"
            );
        }
    })
    .await;
    assert!(business_calls(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn writes_relay_declared_core_errors_and_are_never_retried() {
    for (core_status, expected) in [(404, 404), (409, 409), (422, 502), (500, 502), (503, 502)] {
        let core = core_as("Admin").await;
        text_error(&core, "DELETE", "/api/v1/admin/users/42/", core_status).await;
        with_env(Some(&core.uri()), async {
            let (status, body, _) =
                send(Method::DELETE, "/admin/users/42", Some(&admin()), None).await;
            assert_eq!(status, expected, "Core {core_status}");
            assert!(!body.to_string().contains("duplicate key"));
            assert_contract("DELETE", "/admin/users/{userId}", status, &body);
        })
        .await;
        assert_eq!(business_calls(&core).await.len(), 1);
    }
}

#[actix_web::test]
#[serial]
async fn reads_retry_once_map_undeclared_statuses_to_502_and_relay_429() {
    let core = core_as("Admin").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/admin/users/"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&core)
        .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/",
        200,
        admin_users_page(&[]),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(business_calls(&core).await.len(), 2);

    let core = core_as("Admin").await;
    text_error(&core, "GET", "/api/v1/admin/users/", 409).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::GET, "/admin/users", Some(&admin()), None).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (502, Some("BAD_GATEWAY"))
        );
        assert!(!body.to_string().contains("duplicate key"));
    })
    .await;

    let core = core_as("Admin").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/admin/users/"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "120"))
        .mount(&core)
        .await;
    with_env(Some(&core.uri()), async {
        let service = actix_web::test::init_service(bff_mairie360::app()).await;
        let response = actix_web::test::call_service(
            &service,
            actix_web::test::TestRequest::get()
                .uri("/admin/users")
                .insert_header(("authorization", admin()))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), 429);
        assert_eq!(response.headers().get("retry-after").unwrap(), "120");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_user_list_relays_its_filters_and_validates_them() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/",
        200,
        admin_users_page(&[]),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(
            Method::GET,
            "/admin/users?page=2&page_size=6&account_status=suspended&role_id=3&sort=-name&search=%20jane%20&other=1",
            Some(&admin()),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let (status, _, _) = send(Method::GET, "/admin/users?search=%20%20", Some(&admin()), None).await;
        assert_eq!(status, 200);
        for (uri, field) in [
            ("/admin/users?account_status=deleted", "query.account_status"),
            ("/admin/users?page_size=21", "query.page_size"),
            ("/admin/users?page=0", "query.page"),
            ("/admin/users?page=abc", "query.page"),
            ("/admin/users?page=1&page=2", "query.page"),
            ("/admin/users?sort=name,asc", "query.sort"),
        ] {
            let (status, body, _) = send(Method::GET, uri, Some(&admin()), None).await;
            assert_eq!((status, detail_paths(&body)), (400, vec![field.to_owned()]), "{uri}");
        }
    })
    .await;
    assert_eq!(
        business_calls(&core).await,
        [
            "GET /api/v1/admin/users/?page=2&page_size=6&search=jane&account_status=suspended&role_id=3&sort=-name",
            "GET /api/v1/admin/users/?page=1&page_size=20",
        ]
    );
}

/// MAIR-1508: the administration only showed the administrator the groups they belong to. It lists every group, while
/// the groups of the administrator's own session stay theirs.
#[actix_web::test]
#[serial]
async fn mair_1508_the_administration_lists_every_group_and_the_session_its_own() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/groups/",
        200,
        json!({"groups": [group(4)]}),
    )
    .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/groups/",
        200,
        json!({"groups": [group(4), group(5)]}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::GET, "/admin/groups", Some(&admin()), None).await;
        assert_eq!(status, 200);
        assert_contract("GET", "/admin/groups", status, &body);
        assert_eq!(body, json!({"groups": [group(4), group(5)]}));
        let (status, body, _) = send(Method::GET, "/me", Some(&admin()), None).await;
        assert_eq!(status, 200);
        assert_eq!(body["groups"], json!([group(4)]));
    })
    .await;
}

/// MAIR-1508: Core API decides who lists every group. Its refusal is relayed, never replaced by the caller's own groups.
#[actix_web::test]
#[serial]
async fn mair_1508_the_refusal_of_core_is_relayed() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/groups/",
        200,
        json!({"groups": [group(4)]}),
    )
    .await;
    text_error(&core, "GET", "/api/v1/admin/groups/", 403).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::GET, "/admin/groups", Some(&admin()), None).await;
        assert_eq!(status, 403);
        assert_contract("GET", "/admin/groups", status, &body);
        assert!(body.get("groups").is_none());
    })
    .await;
    assert_eq!(business_calls(&core).await, ["GET /api/v1/admin/groups/"]);
}

#[actix_web::test]
#[serial]
async fn core_pages_are_forwarded_and_bounded() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/groups/",
        200,
        json!({"groups": []}),
    )
    .await;
    mount(
        &core,
        "GET",
        "/api/v1/sessions/history",
        200,
        json!({"sessions": []}),
    )
    .await;
    with_env(Some(&core.uri()), async {
        for uri in [
            "/admin/groups?limit=50&offset=100",
            "/admin/sessions/history?offset=0",
        ] {
            let (status, _, _) = send(Method::GET, uri, Some(&admin()), None).await;
            assert_eq!(status, 200, "{uri}");
        }
        for (uri, message) in [
            (
                "/admin/groups?limit=501",
                "Too big: expected number to be <=500",
            ),
            (
                "/admin/groups?limit=0",
                "Too small: expected number to be >=1",
            ),
            (
                "/admin/sessions/history?offset=1000001",
                "Too big: expected number to be <=1000000",
            ),
            ("/admin/groups?page=2", "Unrecognized key: \"page\""),
        ] {
            let (status, body, _) = send(Method::GET, uri, Some(&admin()), None).await;
            assert_eq!(status, 400, "{uri}");
            assert_eq!(body["error"]["details"][0]["message"], message, "{uri}");
        }
    })
    .await;
    assert_eq!(
        business_calls(&core).await,
        [
            "GET /api/v1/admin/groups/?limit=50&offset=100",
            "GET /api/v1/sessions/history?offset=0"
        ]
    );
}

#[actix_web::test]
#[serial]
async fn invalid_bodies_and_paths_are_refused_after_the_role_check_only() {
    let core = core_as("Admin").await;
    let valid_user = json!({"email": "jane.doe@mairie360.fr", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1"});
    let mut with_country = valid_user.clone();
    with_country["phone_number"] = json!("0612345678");
    with_country["phone_country"] = json!("FRA");
    let cases: Vec<(Method, &str, Value, &str)> = vec![
        (
            Method::POST,
            "/admin/users",
            json!({"email": "not-an-email", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1"}),
            "body.email",
        ),
        (
            Method::POST,
            "/admin/users",
            json!({"email": "jane.doe@mairie360.fr", "first_name": "Jane", "last_name": "Doe", "password": "Velo-2026-x"}),
            "body.password",
        ),
        (
            Method::POST,
            "/admin/users",
            with_country,
            "body.phone_country",
        ),
        (Method::PATCH, "/admin/users/7", json!({}), "body"),
        (
            Method::PATCH,
            "/admin/users/7",
            json!({"phone_number": "06+12345678"}),
            "body.phone_number",
        ),
        (
            Method::PATCH,
            "/admin/users/7",
            json!({"phone_number": "0".repeat(33)}),
            "body.phone_number",
        ),
        (
            Method::PATCH,
            "/admin/users/7",
            json!({"phone_number": "0612345678", "phone_country": "fr"}),
            "body.phone_country",
        ),
        (
            Method::PATCH,
            "/admin/users/abc",
            json!({"first_name": "Jane"}),
            "params.userId",
        ),
        (
            Method::POST,
            "/admin/users/7/roles",
            json!({"role_id": "3"}),
            "body.role_id",
        ),
        (
            Method::POST,
            "/admin/roles",
            json!({"name": "Agent"}),
            "body.description",
        ),
        (
            Method::POST,
            "/admin/roles",
            json!({"name": "Agent", "description": "x", "modules": ["finance"]}),
            "body.modules.0",
        ),
        (
            Method::PUT,
            "/admin/roles/3",
            json!({"name": "", "description": "Municipal agent"}),
            "body.name",
        ),
        (Method::PATCH, "/admin/roles/3", json!({}), "body"),
        (
            Method::POST,
            "/admin/groups",
            json!({"name": "Culture"}),
            "body.description",
        ),
        (
            Method::POST,
            "/admin/groups",
            json!({"name": "Culture", "description": "", "color": "red"}),
            "body.color",
        ),
        (
            Method::POST,
            "/admin/roles",
            json!({"name": "<script>alert(1)</script>", "description": "Municipal agent"}),
            "body.name",
        ),
        (
            Method::PATCH,
            "/admin/groups/4",
            json!({"description": "<img src=x onerror=alert(1)>"}),
            "body.description",
        ),
        (Method::PATCH, "/admin/groups/4", json!({}), "body"),
        (
            Method::POST,
            "/admin/groups/4/users",
            json!({"user_id": 0}),
            "body.user_id",
        ),
        (
            Method::POST,
            "/admin/sessions/revoke",
            json!({"token": "opaque-refresh-token"}),
            "body.refresh_token",
        ),
        (
            Method::POST,
            "/admin/services",
            json!({"name": "../etc"}),
            "body.name",
        ),
        (
            Method::PATCH,
            "/admin/services/1",
            json!({"name": "a/b"}),
            "body.name",
        ),
        (
            Method::PUT,
            "/admin/users/7/service",
            json!({}),
            "body.service_id",
        ),
        (
            Method::PUT,
            "/admin/two-factor-policy",
            json!({"required": true}),
            "body.totp_allowed",
        ),
        (
            Method::PUT,
            "/admin/two-factor-policy",
            json!({"required": true, "totp_allowed": true, "passkey_allowed": false, "backup_codes_allowed": true, "sms_allowed": true}),
            "body",
        ),
        (
            Method::DELETE,
            "/admin/users/42/sessions/not-a-session",
            Value::Null,
            "params.sessionId",
        ),
        (
            Method::DELETE,
            "/admin/users/abc/2fa",
            Value::Null,
            "params.userId",
        ),
        (
            Method::DELETE,
            "/admin/groups/4/users/x",
            Value::Null,
            "params.userId",
        ),
        (
            Method::DELETE,
            "/admin/users/7/roles/0",
            Value::Null,
            "params.roleId",
        ),
    ];
    with_env(Some(&core.uri()), async {
        for (verb, uri, body, field) in cases {
            let body = (!body.is_null()).then_some(body);
            let (status, answer, _) = send(verb.clone(), uri, Some(&admin()), body).await;
            assert_eq!(status, 400, "{verb} {uri}: {answer}");
            assert_eq!(answer["error"]["code"], "BAD_REQUEST");
            assert_eq!(answer["error"]["message"], "Validation failed");
            assert!(
                detail_paths(&answer).contains(&field.to_owned()),
                "{verb} {uri}: {answer}"
            );
        }
        let (_, answer, _) = send(
            Method::PATCH,
            "/admin/users/7",
            Some(&admin()),
            Some(json!({})),
        )
        .await;
        assert_eq!(
            answer["error"]["details"],
            json!([{"path": "body", "message": "At least one field is required"}])
        );
    })
    .await;
    assert!(business_calls(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn role_assignment_and_membership_bodies_must_match_the_path() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "POST",
        "/api/v1/admin/users/7/roles/",
        200,
        Value::Null,
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::POST, "/admin/users/7/roles", Some(&admin()), Some(json!({"user_id": 1, "role_id": 1}))).await;
        assert_eq!(status, 400);
        assert_eq!(
            body["error"],
            json!({"code": "BAD_REQUEST", "message": "Validation failed", "details": [{"path": "body.user_id", "message": "Must match the path userId"}]})
        );
        let (status, _, _) = send(Method::POST, "/admin/groups/4/users", Some(&admin()), Some(json!({"group_id": 5, "user_id": 7}))).await;
        assert_eq!(status, 400);
        let (status, _, _) = send(Method::POST, "/admin/users/7/roles", Some(&admin()), Some(json!({"role_id": 3}))).await;
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        business_calls(&core).await,
        ["POST /api/v1/admin/users/7/roles/"]
    );
    assert_eq!(
        last_body(&core, "/api/v1/admin/users/7/roles/").await,
        json!({"role_id": 3, "user_id": 7})
    );
}

#[actix_web::test]
#[serial]
async fn user_writes_forward_the_parsed_body_only() {
    let core = core_as("Admin").await;
    mount(
        &core,
        "PATCH",
        "/api/v1/admin/users/7/",
        200,
        json!("User updated"),
    )
    .await;
    mount(&core, "POST", "/api/v1/admin/users/", 201, json!({"id": 9})).await;
    mount(&core, "PATCH", "/api/v1/groups/4/", 200, Value::Null).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(Method::PATCH, "/admin/users/7", Some(&admin()), Some(json!({"first_name": " Jane ", "password": "x"}))).await;
        assert_eq!((status, body), (200, json!({"message": "User updated"})));
        let created = json!({"email": " jane.doe@mairie360.fr ", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1", "phone_number": "+33 6 12 34 56 78", "phone_country": null, "role": "Admin"});
        let (status, body, _) = send(Method::POST, "/admin/users", Some(&admin()), Some(created)).await;
        assert_eq!((status, body), (201, json!({"id": 9})));
        let (status, body, _) = send(Method::PATCH, "/admin/groups/4", Some(&admin()), Some(json!({"name": "Direction générale"}))).await;
        assert_eq!((status, body), (200, json!({"group": ""})));
    })
    .await;
    assert_eq!(
        last_body(&core, "/api/v1/admin/users/7/").await,
        json!({"first_name": "Jane"})
    );
    assert_eq!(
        last_body(&core, "/api/v1/admin/users/").await,
        json!({"email": "jane.doe@mairie360.fr", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1", "phone_number": "+33 6 12 34 56 78", "phone_country": null})
    );
    assert_eq!(
        last_body(&core, "/api/v1/groups/4/").await,
        json!({"name": "Direction générale"})
    );
}

#[actix_web::test]
#[serial]
async fn mair_537_group_membership_reads_the_members_first() {
    let members = |users: Value| {
        Mock::given(method("GET"))
            .and(path("/api/v1/groups/5/users/"))
            .and(query_param("limit", "500"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"users": users})))
    };
    // Not a member yet: added (201).
    let core = core_as("Admin").await;
    members(json!([9])).mount(&core).await;
    mount(
        &core,
        "POST",
        "/api/v1/groups/5/users/",
        200,
        json!("User added to group"),
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/admin/groups/5/users",
            Some(&admin()),
            Some(json!({"user_id": 7})),
        )
        .await;
        assert_eq!((status, &body), (201, &json!({"created": true})));
        assert_contract("POST", "/admin/groups/{groupId}/users", status, &body);
    })
    .await;
    assert_eq!(
        business_calls(&core).await,
        [
            "GET /api/v1/groups/5/users/?limit=500",
            "POST /api/v1/groups/5/users/"
        ]
    );
    assert_eq!(
        last_body(&core, "/api/v1/groups/5/users/").await,
        json!({"group_id": 5, "user_id": 7})
    );
    // Already a member: no write (200).
    let core = core_as("Admin").await;
    members(json!([7])).mount(&core).await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/admin/groups/5/users",
            Some(&admin()),
            Some(json!({"user_id": 7})),
        )
        .await;
        assert_eq!((status, &body), (200, &json!({"created": false})));
        assert_contract("POST", "/admin/groups/{groupId}/users", status, &body);
    })
    .await;
    assert_eq!(business_calls(&core).await.len(), 1);
    // Removal of a member (204), of a non-member (404, no write).
    let core = core_as("Admin").await;
    members(json!([7])).mount(&core).await;
    mount(
        &core,
        "DELETE",
        "/api/v1/groups/5/users/7/",
        200,
        Value::Null,
    )
    .await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::DELETE, "/admin/groups/5/users/7", Some(&admin()), None).await;
        assert_eq!(status, 204);
        let (status, body, _) = send(Method::DELETE, "/admin/groups/5/users/8", Some(&admin()), None).await;
        assert_eq!(
            (status, &body),
            (404, &json!({"error": {"code": "NOT_FOUND", "message": "Unknown group member", "details": []}}))
        );
        assert_contract("DELETE", "/admin/groups/{groupId}/users/{userId}", status, &body);
    })
    .await;
    assert_eq!(
        business_calls(&core)
            .await
            .iter()
            .filter(|call| call.starts_with("DELETE"))
            .count(),
        1
    );
    // The membership read is a write step: its failures keep the write statuses, without retry.
    let core = core_as("Admin").await;
    text_error(&core, "GET", "/api/v1/groups/5/users/", 503).await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(
            Method::POST,
            "/admin/groups/5/users",
            Some(&admin()),
            Some(json!({"user_id": 7})),
        )
        .await;
        assert_eq!(status, 502);
    })
    .await;
    assert_eq!(business_calls(&core).await.len(), 1);
}

#[actix_web::test]
#[serial]
async fn suspension_and_policy_keep_core_statuses() {
    let core = core_as("Admin").await;
    text_error(&core, "POST", "/api/v1/admin/users/1/suspend", 409).await;
    text_error(
        &core,
        "DELETE",
        "/api/v1/admin/users/42/sessions/4f7c2a9e-8d31-4c55-9a0b-3e1f6d2c8b70",
        404,
    )
    .await;
    text_error(&core, "PUT", "/api/v1/admin/two-factor-policy", 400).await;
    text_error(&core, "DELETE", "/api/v1/admin/users/99/2fa", 404).await;
    with_env(Some(&core.uri()), async {
        let (status, _, _) = send(Method::POST, "/admin/users/1/suspend", Some(&admin()), None).await;
        assert_eq!(status, 409);
        let (status, body, _) = send(Method::DELETE, &format!("/admin/users/42/sessions/{SESSION_ID}"), Some(&admin()), None).await;
        assert_eq!(status, 404);
        assert!(!body.to_string().contains("duplicate"));
        let policy = json!({"required": true, "totp_allowed": false, "passkey_allowed": true, "backup_codes_allowed": true});
        let (status, _, _) = send(Method::PUT, "/admin/two-factor-policy", Some(&admin()), Some(policy)).await;
        assert_eq!(status, 400);
        let (status, _, _) = send(Method::DELETE, "/admin/users/99/2fa", Some(&admin()), None).await;
        assert_eq!(status, 404);
    })
    .await;
}

// --- projects without a group --------------------------------------------------------------------------------------

const WITHOUT_GROUP: &str = "/api/v1/project-groups/projects-without-group/";

#[actix_web::test]
#[serial]
async fn mair_683_the_administrator_and_the_mayor_get_the_projects_without_a_group() {
    for name in ["Admin", "Maire"] {
        let upstream = core_as(name).await;
        mount(
            &upstream,
            "GET",
            WITHOUT_GROUP,
            200,
            json!({"projects": [
                {"id": 9, "name": "LED street lighting", "created_at": "2026-03-03T09:12:00+00:00", "owner_id": 3},
                {"id": 4, "name": "Gymnasium", "created_at": null},
            ]}),
        )
        .await;
        let token = bearer(1, name);
        with_env(Some(&upstream.uri()), async {
            let (status, body, cache) = send(Method::GET, "/admin/projects-without-group", Some(&token), None).await;
            assert_eq!(status, 200);
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert_eq!(
                body,
                json!({"total": 2, "projects": [
                    {"id": "project-9", "title": "LED street lighting", "createdAt": "2026-03-03T09:12:00+00:00"},
                    {"id": "project-4", "title": "Gymnasium", "createdAt": null},
                ]})
            );
            assert_contract("GET", "/admin/projects-without-group", status, &body);
        })
        .await;
        let requests = upstream.received_requests().await.unwrap();
        let project = requests
            .iter()
            .find(|request| request.url.path() == WITHOUT_GROUP)
            .unwrap();
        assert_eq!(
            project
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            token
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_683_other_roles_and_missing_sessions_never_reach_project_api() {
    let upstream = core_as("Maire").await;
    with_env(Some(&upstream.uri()), async {
        let (status, _, _) =
            send(Method::GET, "/admin/roles", Some(&bearer(1, "Maire")), None).await;
        assert_eq!(status, 403, "a mayor is not an administrator elsewhere");
    })
    .await;
    let upstream = core_as("User").await;
    with_env(Some(&upstream.uri()), async {
        let (status, body, _) = send(
            Method::GET,
            "/admin/projects-without-group",
            Some(&bearer(2, "User")),
            None,
        )
        .await;
        assert_eq!(
            (status, body["error"]["message"].as_str()),
            (403, Some("Administrator or mayor role required"))
        );
        assert_contract("GET", "/admin/projects-without-group", status, &body);
        let (status, _, cache) =
            send(Method::GET, "/admin/projects-without-group", None, None).await;
        assert_eq!((status, cache.as_deref()), (401, Some("no-store")));
    })
    .await;
    assert_eq!(received(&upstream).await, ["GET /api/v1/user/me/"]);
}

#[actix_web::test]
#[serial]
async fn mair_683_project_api_errors_and_configuration() {
    for (project_status, expected) in [(403, 403), (401, 401), (404, 502), (500, 502)] {
        let upstream = core_as("Admin").await;
        text_error(&upstream, "GET", WITHOUT_GROUP, project_status).await;
        with_env(Some(&upstream.uri()), async {
            let (status, body, _) = send(
                Method::GET,
                "/admin/projects-without-group",
                Some(&admin()),
                None,
            )
            .await;
            assert_eq!(status, expected, "Project API {project_status}");
            assert_contract("GET", "/admin/projects-without-group", status, &body);
        })
        .await;
    }
    let upstream = core_as("Admin").await;
    mount(
        &upstream,
        "GET",
        WITHOUT_GROUP,
        200,
        json!({"projects": [{"id": "x"}]}),
    )
    .await;
    with_env(Some(&upstream.uri()), async {
        let (status, _, _) = send(
            Method::GET,
            "/admin/projects-without-group",
            Some(&admin()),
            None,
        )
        .await;
        // The read of the project module, as in Express: an answer of the wrong shape is a generic 500.
        assert_eq!(status, 500);
        temp_env::async_with_vars([("PROJECT_API_URL", None::<&str>)], async {
            let (status, body, _) = send(
                Method::GET,
                "/admin/projects-without-group",
                Some(&admin()),
                None,
            )
            .await;
            assert_eq!(status, 503);
            assert_contract("GET", "/admin/projects-without-group", status, &body);
        })
        .await;
    })
    .await;
    assert_eq!(
        received(&upstream)
            .await
            .iter()
            .filter(|call| call.contains("projects-without-group"))
            .count(),
        1
    );
}
