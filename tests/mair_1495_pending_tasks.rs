//! MAIR-1495: `GET /projects-tasks`, the pending tasks of the caller across every project, against a mocked Project API.

mod support;
#[macro_use]
#[path = "support/project.rs"]
mod project_support;

use actix_web::test::init_service;
use bff_mairie360::app;
use project_support::*;
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, with_env};

const ROUTE: &str = "/projects-tasks";
const UPSTREAM: &str = "/api/v1/tasks/";

fn cross_project_task(id: i64, project: (i64, &str), overrides: Value) -> Value {
    let mut task = task_view(
        id,
        json!({"project_id": project.0, "project_name": project.1, "status_name": "En cours", "status": "InProgress",
               "assigned_to": ALICE.id}),
    );
    for (key, value) in overrides.as_object().into_iter().flatten() {
        task[key] = value.clone();
    }
    task
}

async fn read(
    agent: Agent,
    upstream_answer: Value,
    uri: &str,
) -> (u16, Value, Vec<wiremock::Request>) {
    let server = upstream(agent, vec![]).await;
    on(&server, "GET", UPSTREAM, ok(upstream_answer)).await;
    let (status, body) = with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", uri, Some(older_bearer(agent)), None);
        (status, body)
    })
    .await;
    (status, body, requests_to(&server, "GET", UPSTREAM).await)
}

#[actix_web::test]
#[serial]
async fn mair_1495_an_agent_reads_their_own_pending_tasks_of_every_project_with_the_project_of_each(
) {
    let answer = json!({"tasks": [
        cross_project_task(87, (12, "Renovation of the market square"), json!({"due_date": "2026-10-15T00:00:00Z"})),
        cross_project_task(93, (18, "Digitisation of the civil registry"), json!({"due_date": null, "status": "Todo", "priority": "High"})),
    ], "total": 2});
    let (status, body, calls) = read(ALICE, answer, ROUTE).await;
    assert_eq!(status, 200, "{body}");
    assert_contract("GET", ROUTE, status, &body);
    assert_eq!(body["tasks"][0]["id"], "task-87");
    assert_eq!(body["tasks"][0]["projectId"], "project-12");
    assert_eq!(
        body["tasks"][0]["projectName"],
        "Renovation of the market square"
    );
    assert_eq!(body["tasks"][0]["statusName"], "En cours");
    assert_eq!(body["tasks"][0]["status"], "in-progress");
    assert_eq!(body["tasks"][1]["projectId"], "project-18");
    assert_eq!(body["tasks"][1]["dueDate"], "");
    assert_eq!(body["tasks"][1]["priority"], "high");
    assert_eq!(body["tasks"][1]["priorityLabel"], "Haute");
    assert_eq!(body["tasks"][0]["assignedToMe"], true);
    assert_eq!(
        body["pagination"],
        json!({"page": 1, "limit": 20, "total": 2, "hasNextPage": false})
    );
    // A plain agent only reads their own tasks: the filter is asked of Project API, which already hides the projects
    // the agent cannot see.
    assert_eq!(calls.len(), 1);
    assert_eq!(
        query_param(&calls[0], "assigned_to"),
        Some(ALICE.id.to_string())
    );
    assert_eq!(query_param(&calls[0], "limit"), Some("20".into()));
    assert_eq!(query_param(&calls[0], "offset"), Some("0".into()));
}

#[actix_web::test]
#[serial]
async fn mair_1495_a_manager_reads_the_tasks_of_every_visible_project_like_the_dashboard() {
    for manager in [ADMIN, MARIE] {
        let answer = json!({"tasks": [
            cross_project_task(87, (12, "Renovation"), json!({"assigned_to": ALICE.id})),
        ], "total": 1});
        let (status, body, calls) = read(manager, answer, ROUTE).await;
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", ROUTE, status, &body);
        assert_eq!(body["tasks"][0]["assignedToMe"], false);
        assert_eq!(
            query_param(&calls[0], "assigned_to"),
            None,
            "{}",
            manager.role
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_1495_without_a_pending_task_the_list_is_empty() {
    let (status, body, _) = read(ALICE, json!({"tasks": [], "total": 0}), ROUTE).await;
    assert_eq!(status, 200, "{body}");
    assert_contract("GET", ROUTE, status, &body);
    assert_eq!(body["tasks"], json!([]));
    assert_eq!(body["pagination"]["total"], 0);
    assert_eq!(body["pagination"]["hasNextPage"], false);
}

#[actix_web::test]
#[serial]
async fn mair_1495_the_list_is_paged() {
    let tasks: Vec<Value> = (1..=5)
        .map(|id| cross_project_task(id, (12, "Renovation"), json!({})))
        .collect();
    let (status, body, calls) = read(
        ALICE,
        json!({"tasks": tasks, "total": 45}),
        "/projects-tasks?page=2&limit=5",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_contract("GET", ROUTE, status, &body);
    assert_eq!(
        body["pagination"],
        json!({"page": 2, "limit": 5, "total": 45, "hasNextPage": true})
    );
    assert_eq!(query_param(&calls[0], "limit"), Some("5".into()));
    assert_eq!(query_param(&calls[0], "offset"), Some("5".into()));
}

#[actix_web::test]
#[serial]
async fn mair_1495_a_bad_page_is_a_400_and_asks_nothing_upstream() {
    let server = upstream(ALICE, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for query in ["page=0", "limit=101", "limit=abc"] {
            let (status, _, body) = send!(
                &service,
                "GET",
                format!("{ROUTE}?{query}"),
                Some(older_bearer(ALICE)),
                None
            );
            assert_eq!(status, 400, "{query}");
            assert_contract("GET", ROUTE, status, &body);
        }
    })
    .await;
    assert!(requests_to(&server, "GET", UPSTREAM).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1495_a_missing_or_forged_session_is_a_401_before_any_upstream_call() {
    let server = upstream(ALICE, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for authorization in [
            None,
            Some("Bearer opaque-token".to_owned()),
            Some("Basic YWE6YmI=".to_owned()),
        ] {
            let (status, headers, body) = send!(&service, "GET", ROUTE, authorization, None);
            assert_eq!(
                (status, body["error"]["code"].as_str()),
                (401, Some("UNAUTHORIZED"))
            );
            assert_eq!(headers.get("cache-control").unwrap(), "no-store");
            assert_contract("GET", ROUTE, status, &body);
        }
    })
    .await;
    assert!(calls(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1495_an_upstream_failure_is_a_502_and_a_declared_404_is_relayed() {
    for (upstream_status, expected) in [(500, 502), (404, 404)] {
        let server = upstream(ALICE, vec![]).await;
        on(&server, "GET", UPSTREAM, text(upstream_status, "boom")).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, body) = send!(&service, "GET", ROUTE, Some(older_bearer(ALICE)), None);
            assert_eq!(status, expected, "{body}");
            assert_contract("GET", ROUTE, status, &body);
        })
        .await;
    }
}
