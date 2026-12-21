//! MAIR-1497: `POST /admin/users` takes the role of the new account and answers an account that holds it, without
//! the false conflict of granting Guest (the role Core already gave) a second time. Whole app, Core mocked.

#[path = "support/user.rs"]
mod fixtures;
mod support;

use actix_web::http::Method;
use fixtures::{
    assert_user_contract as assert_contract, last_body, mount, mount_me, received, role, send,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, with_env};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn admin() -> String {
    bearer(1, "Admin")
}

fn new_account(role_id: Option<i64>) -> Value {
    let mut body = json!({"email": "jane.doe@mairie360.fr", "first_name": "Jane", "last_name": "Doe", "password": "aaaa-bbbb-cccc-1"});
    if let Some(role_id) = role_id {
        body["role_id"] = json!(role_id);
    }
    body
}

/// Core of an administrator, with the roles Guest (2) and Agent (3) and the creation answering 9.
async fn core() -> MockServer {
    let core = MockServer::start().await;
    mount_me(&core, "Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/roles/",
        200,
        json!({"roles": [role(2, "Guest"), role(3, "Agent")]}),
    )
    .await;
    mount(&core, "POST", "/api/v1/admin/users/", 201, json!({"id": 9})).await;
    core
}

async fn business_calls(core: &MockServer) -> Vec<String> {
    received(core)
        .await
        .into_iter()
        .filter(|request| request != "GET /api/v1/user/me/")
        .collect()
}

async fn create(core: &MockServer, role_id: Option<i64>) -> (u16, Value) {
    let mut outcome = (0, Value::Null);
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/admin/users",
            Some(&admin()),
            Some(new_account(role_id)),
        )
        .await;
        outcome = (status, body);
    })
    .await;
    outcome
}

#[actix_web::test]
#[serial]
async fn mair_1497_the_account_is_created_with_the_requested_role() {
    let core = core().await;
    mount(
        &core,
        "POST",
        "/api/v1/admin/users/9/roles/",
        200,
        Value::Null,
    )
    .await;
    let (status, body) = create(&core, Some(3)).await;
    assert_eq!(status, 201);
    assert_eq!(
        body,
        json!({"id": 9, "roles": [{"id": 3, "name": "Agent"}], "role_assigned": true})
    );
    assert_contract("POST", "/admin/users", 201, &body);
    assert_eq!(
        business_calls(&core).await,
        [
            "GET /api/v1/admin/roles/",
            "POST /api/v1/admin/users/",
            "POST /api/v1/admin/users/9/roles/"
        ]
    );
    // The role is not part of Core's account creation, it is granted on its own.
    assert!(last_body(&core, "/api/v1/admin/users/")
        .await
        .get("role_id")
        .is_none());
    assert_eq!(
        last_body(&core, "/api/v1/admin/users/9/roles/").await,
        json!({"role_id": 3, "user_id": 9})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1497_guest_is_not_a_conflict() {
    let core = core().await;
    // Core already gave Guest: granting it again is its unique violation.
    Mock::given(method("POST"))
        .and(path("/api/v1/admin/users/9/roles/"))
        .respond_with(ResponseTemplate::new(409).set_body_string("duplicate key value"))
        .mount(&core)
        .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/9/",
        200,
        json!({"user": {"first_name": "Jane"}, "roles": [role(2, "Guest")], "sessions": []}),
    )
    .await;
    let (status, body) = create(&core, Some(2)).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body,
        json!({"id": 9, "roles": [{"id": 2, "name": "Guest"}], "role_assigned": true})
    );
    assert_contract("POST", "/admin/users", 201, &body);
}

#[actix_web::test]
#[serial]
async fn mair_1497_an_unknown_role_is_refused_before_the_account_exists() {
    let core = core().await;
    let (status, body) = create(&core, Some(99)).await;
    assert_eq!(status, 400);
    assert_eq!(
        body["error"],
        json!({"code": "BAD_REQUEST", "message": "Validation failed", "details": [{"path": "body.role_id", "message": "Unknown role"}]})
    );
    assert_contract("POST", "/admin/users", 400, &body);
    assert_eq!(business_calls(&core).await, ["GET /api/v1/admin/roles/"]);
}

#[actix_web::test]
#[serial]
async fn mair_1497_a_role_that_is_not_an_id_is_refused() {
    let core = core().await;
    for role_id in [json!(0), json!("3"), json!(-1)] {
        let mut body = new_account(None);
        body["role_id"] = role_id;
        with_env(Some(&core.uri()), async {
            let (status, answer, _) =
                send(Method::POST, "/admin/users", Some(&admin()), Some(body)).await;
            assert_eq!(status, 400, "{answer}");
        })
        .await;
    }
    assert!(business_calls(&core).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1497_a_failed_grant_still_answers_the_created_account() {
    let core = core().await;
    mount(
        &core,
        "POST",
        "/api/v1/admin/users/9/roles/",
        500,
        Value::Null,
    )
    .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/9/",
        200,
        json!({"user": {}, "roles": [role(2, "Guest")], "sessions": []}),
    )
    .await;
    let (status, body) = create(&core, Some(3)).await;
    assert_eq!(status, 201, "the account exists: {body}");
    assert_eq!(
        body,
        json!({"id": 9, "roles": [{"id": 2, "name": "Guest"}], "role_assigned": false})
    );
    assert_contract("POST", "/admin/users", 201, &body);
}

#[actix_web::test]
#[serial]
async fn mair_1497_a_conflict_that_is_not_the_role_is_not_hidden() {
    let core = core().await;
    // Core answers 409 and the account does not hold the role: the role is still to be defined.
    Mock::given(method("POST"))
        .and(path("/api/v1/admin/users/9/roles/"))
        .respond_with(ResponseTemplate::new(409).set_body_string("conflict"))
        .mount(&core)
        .await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/users/9/",
        200,
        json!({"user": {}, "roles": [role(2, "Guest")], "sessions": []}),
    )
    .await;
    let (status, body) = create(&core, Some(3)).await;
    assert_eq!(status, 201);
    assert_eq!(body["role_assigned"], json!(false));
}

#[actix_web::test]
#[serial]
async fn mair_1497_a_taken_e_mail_stays_a_conflict_and_grants_nothing() {
    let core = MockServer::start().await;
    mount_me(&core, "Admin").await;
    mount(
        &core,
        "GET",
        "/api/v1/admin/roles/",
        200,
        json!({"roles": [role(3, "Agent")]}),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/admin/users/"))
        .respond_with(ResponseTemplate::new(409).set_body_string("duplicate email"))
        .mount(&core)
        .await;
    let (status, body) = create(&core, Some(3)).await;
    assert_eq!(status, 409);
    assert_eq!(body["error"]["code"], json!("CONFLICT"));
    assert_contract("POST", "/admin/users", 409, &body);
    assert_eq!(
        business_calls(&core).await,
        ["GET /api/v1/admin/roles/", "POST /api/v1/admin/users/"]
    );
}

#[actix_web::test]
#[serial]
async fn mair_1497_without_a_role_the_creation_is_unchanged() {
    let core = core().await;
    let (status, body) = create(&core, None).await;
    assert_eq!((status, &body), (201, &json!({"id": 9})));
    assert_contract("POST", "/admin/users", 201, &body);
    assert_eq!(business_calls(&core).await, ["POST /api/v1/admin/users/"]);
}

#[actix_web::test]
#[serial]
async fn mair_1497_a_plain_agent_cannot_create_an_account_with_a_role() {
    let core = MockServer::start().await;
    mount_me(&core, "Agent").await;
    with_env(Some(&core.uri()), async {
        let (status, body, _) = send(
            Method::POST,
            "/admin/users",
            Some(&bearer(2, "Agent")),
            Some(new_account(Some(1))),
        )
        .await;
        assert_eq!(status, 403);
        assert_contract("POST", "/admin/users", 403, &body);
    })
    .await;
    assert!(business_calls(&core).await.is_empty());
}
