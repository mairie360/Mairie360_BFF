//! MAIR-1513: each pending task of `GET /projects-tasks` says who it is assigned to, against a mocked Project API.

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
async fn mair_1513_a_manager_reads_who_each_pending_task_is_assigned_to() {
    for manager in [ADMIN, MARIE] {
        let answer = json!({"tasks": [
            cross_project_task(87, (12, "Renovation"), json!({"assigned_to": 42, "assigned_to_name": "Jean Dupont"})),
            cross_project_task(88, (12, "Renovation"), json!({"assigned_to": null, "assigned_to_name": null})),
        ], "total": 2});
        let (status, body, calls) = read(manager, answer, ROUTE).await;
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", ROUTE, status, &body);
        // The public id and the display name, nothing else.
        assert_eq!(
            body["tasks"][0]["assignee"],
            json!({"id": "user-42", "name": "Jean Dupont"})
        );
        assert_eq!(body["tasks"][0]["assignedToMe"], false);
        assert_eq!(body["tasks"][1].get("assignee"), Some(&Value::Null));
        // One upstream read, whatever the number of assignees, and the same scope as before.
        assert_eq!(calls.len(), 1);
        assert_eq!(query_param(&calls[0], "assigned_to"), None);
    }
}

#[actix_web::test]
#[serial]
async fn mair_1513_an_agent_is_the_assignee_of_their_own_tasks() {
    let answer = json!({"tasks": [
        cross_project_task(87, (12, "Renovation"), json!({"assigned_to_name": "Alice Martin"})),
    ], "total": 1});
    let (status, body, calls) = read(ALICE, answer, ROUTE).await;
    assert_eq!(status, 200, "{body}");
    assert_contract("GET", ROUTE, status, &body);
    assert_eq!(
        body["tasks"][0]["assignee"],
        json!({"id": format!("user-{}", ALICE.id), "name": "Alice Martin"})
    );
    assert_eq!(body["tasks"][0]["assignedToMe"], true);
    assert_eq!(
        query_param(&calls[0], "assigned_to"),
        Some(ALICE.id.to_string())
    );
}

#[actix_web::test]
#[serial]
async fn mair_1513_an_api_without_the_name_still_gives_the_assignee() {
    let answer = json!({"tasks": [
        cross_project_task(87, (12, "Renovation"), json!({"assigned_to": 42})),
        cross_project_task(88, (12, "Renovation"), json!({"assigned_to": null})),
    ], "total": 2});
    let (status, body, _) = read(ADMIN, answer, ROUTE).await;
    assert_eq!(status, 200, "{body}");
    assert_contract("GET", ROUTE, status, &body);
    assert_eq!(
        body["tasks"][0]["assignee"],
        json!({"id": "user-42", "name": "Inconnu"})
    );
    assert_eq!(body["tasks"][1].get("assignee"), Some(&Value::Null));
}
