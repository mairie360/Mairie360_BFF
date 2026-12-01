//! Project module: request validation, the business refusals by role, the guards' reads and the upstream
//! configuration.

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
use wiremock::MockServer;

const MAIRE: Agent = Agent {
    id: 4,
    first_name: "Marc",
    last_name: "Leroy",
    role: "Maire",
};
const GUEST: Agent = Agent {
    id: 5,
    first_name: "Gaelle",
    last_name: "Invitee",
    role: "Guest",
};

fn bearer_of(agent: Agent) -> Option<String> {
    Some(older_bearer(agent))
}

fn task_body() -> Value {
    json!({"title": "Réserver la salle", "status": "todo", "priority": "high", "responsibleId": "user-2", "assigneeIds": [],
           "labels": [], "dueDate": "2026-06-25T00:00:00Z"})
}

fn create_body() -> Value {
    json!({"title": "Fête du village", "description": "Organisation", "status": "todo", "priority": "medium",
           "responsibleId": "user-2", "assigneeIds": [], "labels": [], "dueDate": "2026-07-14T00:00:00Z", "taskItems": [],
           "groupId": "group-3"})
}

/// The contract's template of a concrete path of the module.
fn template(uri: &str) -> String {
    let path = uri.split('?').next().unwrap_or_default();
    let names = ["projectId", "taskId"];
    path.split('/')
        .enumerate()
        .map(|(index, segment)| match index {
            2 if path.starts_with("/projects/")
                && !segment.is_empty()
                && segment != "bulk-delete" =>
            {
                format!("{{{}}}", names[0])
            }
            4 if path.contains("/tasks/") => format!("{{{}}}", names[1]),
            _ => segment.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn project_reads(server: &MockServer) -> usize {
    requests_to(server, "GET", "/api/v1/projects/1/")
        .await
        .len()
        + requests_to(server, "GET", "/api/v1/projects/12/")
            .await
            .len()
}

async fn writes(server: &MockServer) -> Vec<String> {
    calls(server)
        .await
        .into_iter()
        .filter(|call| !call.starts_with("GET"))
        .collect()
}

fn default_project() -> (i64, Value) {
    (
        1,
        bundle(
            projet_view(1, json!({})),
            vec![task_view(2, json!({}))],
            &[ADMIN],
            json!({}),
        ),
    )
}

#[actix_web::test]
#[serial]
async fn invalid_requests_answer_400_naming_where_the_value_was_read() {
    let server = upstream(ADMIN, vec![default_project()]).await;
    let cases: Vec<(&str, &str, Option<Value>)> = vec![
        ("GET", "/projects-page?status=archived", None),
        (
            "POST",
            "/projects",
            Some(json!({"title": "Sans description"})),
        ),
        (
            "PATCH",
            "/projects/project-x",
            Some(json!({"title": "Voirie"})),
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-x",
            Some(json!({"title": "Renommée"})),
        ),
        (
            "POST",
            "/projects/project-1/tasks/task-2/comments",
            Some(json!({"message": "   "})),
        ),
        (
            "POST",
            "/projects/project-1/tasks/task-2/comments",
            Some(json!({"message": "<script>alert(1)</script>"})),
        ),
        (
            "PATCH",
            "/projects/project-1",
            Some(json!({"description": "<img src=x onerror=alert(1)>"})),
        ),
        (
            "PATCH",
            "/projects/project-1",
            Some(json!({"labels": ["<b>urgent</b>"]})),
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            Some(json!({"responsibleId": "() { :;}; /bin/sleep 15"})),
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            Some(json!({"assigneeIds": ["Jane Doe"]})),
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            Some(json!({"assigneeIds": ["task-1"]})),
        ),
        ("GET", "/projects-page?dueAfter=not-a-date", None),
    ];
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, body) in cases {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert_eq!(status, 400, "{verb} {uri} {answer}");
            assert_contract(verb, &template(uri), status, &answer);
            assert_eq!(
                (&answer["error"]["code"], &answer["error"]["message"]),
                (&json!("BAD_REQUEST"), &json!("Validation failed"))
            );
            let found = details(&answer);
            assert!(!found.is_empty());
            for (path, _) in found {
                assert!(
                    ["body", "params", "query"]
                        .iter()
                        .any(|location| path == *location
                            || path.starts_with(&format!("{location}."))),
                    "{path}"
                );
            }
        }
        let (_, _, answer) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(ADMIN),
            Some(json!({"title": "Sans description"}))
        );
        assert!(details(&answer)
            .iter()
            .any(|(path, _)| path == "body.description"));
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn identifiers_without_their_own_prefix_and_number_answer_400_before_any_call() {
    let server = upstream(ADMIN, vec![default_project()]).await;
    let cases: Vec<(&str, &str, Option<Value>)> = vec![
        ("GET", "/projects/project-x", None),
        (
            "PATCH",
            "/projects/project-x/close",
            Some(json!({"status": "done"})),
        ),
        ("DELETE", "/projects/project-x", None),
        ("POST", "/projects/project-x/duplicate", Some(json!({}))),
        ("POST", "/projects/project-x/tasks", Some(task_body())),
        ("DELETE", "/projects/project-1/tasks/task-x", None),
        (
            "PATCH",
            "/projects/project-1/tasks/task-x/status",
            Some(json!({"status": "done"})),
        ),
        (
            "GET",
            "/projects/project-1/tasks/task-x/collaboration",
            None,
        ),
        (
            "POST",
            "/projects/project-1/tasks/task-x/comments",
            Some(json!({"message": "Devis reçu."})),
        ),
        ("GET", "/projects/user-1", None),
        ("GET", "/projects/abc1", None),
        ("GET", "/projects/project-1x", None),
        ("DELETE", "/projects/project-1/tasks/project-2", None),
        ("GET", "/projects/task-1/tasks/task-2/collaboration", None),
    ];
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, body) in cases {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert_eq!(
                (status, &answer["error"]["code"]),
                (400, &json!("BAD_REQUEST")),
                "{verb} {uri}"
            );
            assert_contract(verb, &template(uri), status, &answer);
            let found = details(&answer);
            assert_eq!(found.len(), 1, "{verb} {uri}");
            assert!(found[0].0.starts_with("params"), "{verb} {uri}");
        }
    })
    .await;
    assert!(project_calls(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn a_project_api_500_of_a_guard_read_is_a_502() {
    let server = upstream(ADMIN, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/projects/1/",
        text(500, "An error occurred while accessing the database."),
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/1/tasks/2/",
        text(500, "An error occurred while accessing the database."),
    )
    .await;
    let cases: Vec<(&str, &str, Option<Value>)> = vec![
        ("GET", "/projects/project-1", None),
        (
            "PATCH",
            "/projects/project-1",
            Some(json!({"title": "Voirie"})),
        ),
        (
            "PATCH",
            "/projects/project-1/close",
            Some(json!({"status": "done"})),
        ),
        ("DELETE", "/projects/project-1", None),
        ("POST", "/projects/project-1/duplicate", Some(json!({}))),
        ("POST", "/projects/project-1/tasks", Some(task_body())),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            Some(json!({"title": "Renommée"})),
        ),
        ("DELETE", "/projects/project-1/tasks/task-2", None),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            Some(json!({"status": "done"})),
        ),
        (
            "GET",
            "/projects/project-1/tasks/task-2/collaboration",
            None,
        ),
    ];
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, body) in cases {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert_eq!(status, 502, "{verb} {uri}");
            assert_contract(verb, &template(uri), status, &answer);
            assert_eq!(answer, json!({"error": {"code": "BAD_GATEWAY", "message": "Upstream service error", "details": []}}));
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn an_employee_may_only_read_the_project_and_change_the_status_of_her_task() {
    let server = upstream(
        ALICE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![task_view(2, json!({"assigned_to": ALICE.id}))],
                &[ALICE],
                json!({}),
            ),
        )],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, body) in [
            (
                "PATCH",
                "/projects/project-1",
                Some(json!({"title": "Voirie"})),
            ),
            ("POST", "/projects/project-1/duplicate", Some(json!({}))),
            ("DELETE", "/projects/project-1", None),
            ("POST", "/projects/project-1/tasks", Some(task_body())),
            (
                "PATCH",
                "/projects/project-1/tasks/task-2",
                Some(json!({"title": "Renommée"})),
            ),
        ] {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ALICE), body);
            assert_eq!(
                (status, &answer["error"]["code"]),
                (403, &json!("FORBIDDEN")),
                "{verb} {uri}"
            );
        }
        let (status, _, answer) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            bearer_of(ALICE),
            Some(json!({"status": "done"}))
        );
        assert_eq!(status, 200);
        assert_contract(
            "PATCH",
            "/projects/{projectId}/tasks/{taskId}/status",
            status,
            &answer,
        );
    })
    .await;
    assert_eq!(writes(&server).await, ["PATCH /api/v1/projects/1/tasks/2/"]);
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/2/").await[0]),
        json!({"status": "Completed"})
    );
}

#[actix_web::test]
#[serial]
async fn mair_536_business_403s_by_role() {
    for agent in [ALICE, GUEST] {
        let server = upstream(
            agent,
            vec![(
                1,
                bundle(
                    projet_view(1, json!({})),
                    vec![task_view(2, json!({"assigned_to": agent.id}))],
                    &[ALICE, MARIE, GUEST],
                    json!({}),
                ),
            )],
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, answer) = send!(
                &service,
                "POST",
                "/projects",
                bearer_of(agent),
                Some(create_body())
            );
            assert_eq!(
                (status, &answer["error"]["code"]),
                (403, &json!("FORBIDDEN")),
                "{}",
                agent.role
            );
            assert_contract("POST", "/projects", status, &answer);
            for (verb, uri, body) in [
                (
                    "PATCH",
                    "/projects/project-1/close",
                    Some(json!({"status": "done"})),
                ),
                ("DELETE", "/projects/project-1/tasks/task-2", None),
            ] {
                let (status, _, answer) = send!(&service, verb, uri, bearer_of(agent), body);
                assert_eq!(
                    (status, &answer["error"]["code"]),
                    (403, &json!("FORBIDDEN")),
                    "{} {verb} {uri}",
                    agent.role
                );
            }
        })
        .await;
        assert!(writes(&server).await.is_empty(), "{}", agent.role);
    }
}

#[actix_web::test]
#[serial]
async fn mair_536_the_mayor_creates_projects_and_changes_any_task_status() {
    let server = upstream(
        MAIRE,
        vec![
            (
                12,
                bundle(
                    projet_view(12, json!({"name": "Fête du village"})),
                    vec![],
                    &[ALICE],
                    json!({}),
                ),
            ),
            (
                1,
                bundle(
                    projet_view(1, json!({})),
                    vec![task_view(2, json!({"assigned_to": MARIE.id}))],
                    &[ALICE, MARIE],
                    json!({}),
                ),
            ),
        ],
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/12/users/",
        ok(json!({"users": [], "total": 0})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, answer) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(MAIRE),
            Some(create_body())
        );
        assert_eq!(status, 201, "{answer}");
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            bearer_of(MAIRE),
            Some(json!({"status": "done"}))
        );
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        requests_to(&server, "POST", "/api/v1/projects/")
            .await
            .len(),
        1
    );
    // The mayor assigns anyone: the directory is read without a group restriction.
    let directory = requests_to(&server, "GET", "/api/v1/user/").await;
    assert!(directory
        .iter()
        .all(|call| query_param(call, "group_ids").is_none()));
}

#[actix_web::test]
#[serial]
async fn mair_536_a_responsable_assigns_only_agents_of_her_team() {
    let server = upstream(
        MARIE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![],
                &[ALICE, MARIE],
                json!({}),
            ),
        )],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let mut body = task_body();
        body["responsibleId"] = json!("user-99");
        let (status, _, answer) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            bearer_of(MARIE),
            Some(body)
        );
        assert_eq!(
            (status, &answer["error"]["message"]),
            (403, &json!("You can only assign agents of your team."))
        );
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_474_the_guards_read_the_project_once_and_a_task_guard_only_the_task() {
    let server = upstream(
        ADMIN,
        vec![
            (
                1,
                bundle(
                    projet_view(1, json!({"group": {"id": 3, "name": "Roads"}})),
                    vec![task_view(2, json!({}))],
                    &[ADMIN],
                    json!({}),
                ),
            ),
            (
                12,
                bundle(
                    projet_view(12, json!({})),
                    vec![task_view(30, json!({}))],
                    &[ADMIN],
                    json!({}),
                ),
            ),
        ],
    )
    .await;
    let mut counts = Vec::new();
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let requests: Vec<(&str, &str, Option<Value>)> = vec![
            ("GET", "/projects/project-1", None),
            (
                "PATCH",
                "/projects/project-1",
                Some(json!({"title": "Voirie"})),
            ),
            ("POST", "/projects/project-1/duplicate", Some(json!({}))),
            ("DELETE", "/projects/project-1/tasks/task-2", None),
            (
                "PATCH",
                "/projects/project-1/tasks/task-2/status",
                Some(json!({"status": "done"})),
            ),
        ];
        let mut before = 0;
        for (verb, uri, body) in requests {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert!(status < 300, "{verb} {uri} {answer}");
            let now = project_reads(&server).await;
            counts.push(now - before);
            before = now;
        }
        let (status, _, answer) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-9/status",
            bearer_of(ADMIN),
            Some(json!({"status": "done"}))
        );
        assert_eq!(status, 404);
        assert_contract(
            "PATCH",
            "/projects/{projectId}/tasks/{taskId}/status",
            status,
            &answer,
        );
    })
    .await;
    // details: guard; update: guard + re-read; duplicate: guard + re-read of the copy; the task routes read the task.
    assert_eq!(counts, [1, 2, 2, 0, 0]);
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/projects/1/tasks/2/")
            .await
            .len(),
        3
    );
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/user/me/").await.len(),
        6,
        "an older token reads Core once per request"
    );
    assert!(requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/9/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn answers_503_without_any_call_when_a_service_url_is_missing() {
    for service_name in ["PROJECT_API", "CORE_API"] {
        let server = upstream(
            MARIE,
            vec![(
                1,
                bundle(projet_view(1, json!({})), vec![], &[MARIE], json!({})),
            )],
        )
        .await;
        let mut vars = support::env(Some(&server.uri()));
        for var in &mut vars {
            if var.0 == format!("{service_name}_URL") {
                var.1 = None;
            }
        }
        temp_env::async_with_vars(vars, async {
            let service = init_service(app()).await;
            let (status, _, answer) = send!(&service, "GET", "/projects-page", bearer_of(MARIE), None);
            assert_eq!(status, 503, "{service_name}");
            assert_contract("GET", "/projects-page", status, &answer);
            assert_eq!(
                answer["error"],
                json!({"code": "SERVICE_UNAVAILABLE", "message": format!("The {service_name} service is not configured."), "details": []})
            );
            if service_name == "PROJECT_API" {
                let (status, _, answer) = send!(&service, "PATCH", "/projects/project-1/close", bearer_of(MARIE), Some(json!({"status": "done"})));
                assert_eq!(status, 503);
                assert_contract("PATCH", "/projects/{projectId}/close", status, &answer);
            }
        })
        .await;
        let received = calls(&server).await;
        let prefix = if service_name == "CORE_API" {
            "/api/v1/user/"
        } else {
            "/api/v1/project"
        };
        assert!(
            received.iter().all(|call| !call.contains(prefix)),
            "{service_name}: {received:?}"
        );
    }
}

#[actix_web::test]
#[serial]
async fn a_url_carrying_its_own_port_wins_over_the_port_variable() {
    let server = upstream(ADMIN, vec![]).await;
    let mut vars = support::env(Some(&server.uri()));
    for var in &mut vars {
        if var.0 == "PROJECT_API_PORT" {
            var.1 = Some("1".to_owned());
        }
    }
    temp_env::async_with_vars(vars, async {
        let service = init_service(app()).await;
        let (status, _, _) = send!(&service, "GET", "/projects-page", bearer_of(ADMIN), None);
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/projects/").await.len(),
        1
    );
}
