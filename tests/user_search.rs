//! `GET /search` against mocked business APIs, through the whole app.

#[path = "support/user.rs"]
mod fixtures;
mod support;

use actix_web::http::Method;
use fixtures::{assert_user_contract as assert_contract, detail_paths, received, send};
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, with_env};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SEARCH_PATHS: [&str; 5] = [
    "/api/v1/user/search",
    "/api/v1/projects/search",
    "/api/v1/calendar/search",
    "/api/v1/chats/search",
    "/api/v1/formations/search",
];

fn item(kind: &str, id: i64, title: &str) -> Value {
    json!({"kind": kind, "id": id, "title": title, "excerpt": null, "parent_id": null, "updated_at": "2026-11-26T10:00:00Z"})
}

async fn answer(server: &MockServer, route: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(response)
        .mount(server)
        .await;
}

fn items(found: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"items": found}))
}

#[actix_web::test]
#[serial]
async fn mair_1230_merges_the_modules_queried_on_their_own_paths_with_the_caller_token() {
    let apis = MockServer::start().await;
    answer(
        &apis,
        "/api/v1/user/search",
        items(vec![item("agent", 4, "Jean Dupont")]),
    )
    .await;
    answer(
        &apis,
        "/api/v1/projects/search",
        items(vec![item("project", 9, "Dupont street")]),
    )
    .await;
    for route in &SEARCH_PATHS[2..] {
        answer(&apis, route, items(Vec::new())).await;
    }
    let token = bearer(7, "Agent");
    with_env(Some(&apis.uri()), async {
        let (status, body, cache) = send(
            Method::GET,
            "/search?q=%20dupont%20&limit=5",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(
            body,
            json!({
                "groups": [
                    {"module": "agents", "items": [item("agent", 4, "Jean Dupont")]},
                    {"module": "projects", "items": [item("project", 9, "Dupont street")]},
                ],
                "unavailable": [],
            })
        );
        assert_contract("GET", "/search", status, &body);
    })
    .await;
    let requests = apis.received_requests().await.unwrap();
    let mut paths: Vec<&str> = requests.iter().map(|request| request.url.path()).collect();
    paths.sort_unstable();
    let mut expected = SEARCH_PATHS.to_vec();
    expected.sort_unstable();
    assert_eq!(paths, expected);
    for request in &requests {
        assert_eq!(request.url.query(), Some("q=dupont&limit=5"));
        assert_eq!(
            request
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            token
        );
        assert_eq!(request.headers.get("accept").unwrap(), "application/json");
    }
}

#[actix_web::test]
#[serial]
async fn mair_1230_a_failing_or_unconfigured_module_is_unavailable() {
    let apis = MockServer::start().await;
    answer(&apis, "/api/v1/user/search", items(Vec::new())).await;
    answer(
        &apis,
        "/api/v1/projects/search",
        ResponseTemplate::new(200).set_body_json(json!({"items": [{"kind": "unknown"}]})),
    )
    .await;
    answer(
        &apis,
        "/api/v1/calendar/search",
        ResponseTemplate::new(503).set_body_string("busy"),
    )
    .await;
    answer(
        &apis,
        "/api/v1/chats/search",
        items(vec![item("message", 3, "Rendez-vous dupont")]),
    )
    .await;
    with_env(Some(&apis.uri()), async {
        temp_env::async_with_vars([("ELEARNING_API_URL", None::<&str>)], async {
            let (status, body, _) = send(Method::GET, "/search?q=dupont", Some(&bearer(7, "Agent")), None).await;
            assert_eq!(status, 200);
            assert_eq!(
                body,
                json!({
                    "groups": [{"module": "messages", "items": [item("message", 3, "Rendez-vous dupont")]}],
                    "unavailable": ["projects", "calendar", "elearning"],
                })
            );
            assert_contract("GET", "/search", status, &body);
        })
        .await;
    })
    .await;
    // The default limit is always sent.
    assert!(received(&apis)
        .await
        .iter()
        .all(|call| call.ends_with("?q=dupont&limit=8")));
}

#[actix_web::test]
#[serial]
async fn mair_1230_a_session_one_api_refuses_is_a_401() {
    let apis = MockServer::start().await;
    answer(
        &apis,
        "/api/v1/user/search",
        ResponseTemplate::new(401).set_body_string("Session revoked"),
    )
    .await;
    for route in &SEARCH_PATHS[1..] {
        answer(&apis, route, items(Vec::new())).await;
    }
    with_env(Some(&apis.uri()), async {
        let (status, body, cache) = send(
            Method::GET,
            "/search?q=dupont",
            Some(&bearer(7, "Agent")),
            None,
        )
        .await;
        assert_eq!((status, cache.as_deref()), (401, Some("no-store")));
        assert!(!body.to_string().contains("revoked"));
        assert_contract("GET", "/search", status, &body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1230_refuses_a_missing_session_or_invalid_query_before_any_upstream_call() {
    let apis = MockServer::start().await;
    with_env(Some(&apis.uri()), async {
        let (status, body, cache) = send(Method::GET, "/search?q=dupont", None, None).await;
        assert_eq!(
            (status, body["error"]["code"].as_str(), cache.as_deref()),
            (401, Some("UNAUTHORIZED"), Some("no-store"))
        );
        assert_contract("GET", "/search", status, &body);
        for (query, field) in [
            ("?q=a", "query.q"),
            ("", "query.q"),
            ("?q=dupont&limit=21", "query.limit"),
            ("?q=dupont&limit=abc", "query.limit"),
            ("?q=dupont&q=durand", "query.q"),
            ("?q=dupont&limit=2&limit=3", "query.limit"),
        ] {
            let (status, body, cache) = send(
                Method::GET,
                &format!("/search{query}"),
                Some(&bearer(7, "Agent")),
                None,
            )
            .await;
            assert_eq!(status, 400, "{query}");
            assert_eq!(cache.as_deref(), Some("no-store"));
            assert!(
                detail_paths(&body).contains(&field.to_owned()),
                "{query}: {body}"
            );
            assert_contract("GET", "/search", status, &body);
        }
    })
    .await;
    assert!(received(&apis).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1230_a_module_slower_than_the_search_budget_is_unavailable() {
    let apis = MockServer::start().await;
    answer(
        &apis,
        "/api/v1/projects/search",
        items(vec![item("project", 9, "Dupont street")])
            .set_delay(std::time::Duration::from_millis(2_000)),
    )
    .await;
    answer(
        &apis,
        "/api/v1/user/search",
        items(vec![item("agent", 4, "Jean Dupont")]),
    )
    .await;
    for route in &SEARCH_PATHS[2..] {
        answer(&apis, route, items(Vec::new())).await;
    }
    with_env(Some(&apis.uri()), async {
        let started = std::time::Instant::now();
        let (status, body, _) = send(
            Method::GET,
            "/search?q=dupont",
            Some(&bearer(7, "Agent")),
            None,
        )
        .await;
        assert!(started.elapsed() < std::time::Duration::from_millis(1_900));
        assert_eq!(status, 200);
        assert_eq!(body["unavailable"], json!(["projects"]));
        assert_eq!(body["groups"][0]["module"], "agents");
    })
    .await;
}
