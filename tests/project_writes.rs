//! Project module, writes: projects, tasks, comments, closing, duplication, bulk deletion, the rollback of a partial
//! creation, the read-only closed projects and the upstream errors of the writes.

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
use wiremock::{MockServer, ResponseTemplate};

fn bearer_of(agent: Agent) -> Option<String> {
    Some(older_bearer(agent))
}

fn create_body() -> Value {
    json!({
        "title": "Fête du village", "description": "Organisation de la fête", "status": "todo", "priority": "medium",
        "responsibleId": "user-2", "assigneeIds": ["user-3"], "labels": ["événement"], "dueDate": "2026-07-14T00:00:00Z",
        "groupId": "group-3",
        "taskItems": [{"title": "Réserver la salle", "status": "todo", "priority": "high", "assigneeIds": [], "labels": ["Urgent"],
                       "dueDate": "2026-06-25T00:00:00Z"}],
    })
}

fn task_body() -> Value {
    json!({"title": "Réserver la salle", "status": "todo", "priority": "high", "responsibleId": "user-2", "assigneeIds": [],
           "labels": [], "dueDate": "2026-11-05"})
}

fn simple(id: i64, tasks: Vec<Value>, users: &[Agent]) -> (i64, Value) {
    (
        id,
        bundle(projet_view(id, json!({})), tasks, users, json!({})),
    )
}

fn bodies(requests: &[wiremock::Request]) -> Vec<Value> {
    requests.iter().map(body_of).collect()
}

/// The calls that are not reads.
async fn writes(server: &MockServer) -> Vec<String> {
    calls(server)
        .await
        .into_iter()
        .filter(|call| !call.starts_with("GET"))
        .collect()
}

#[actix_web::test]
#[serial]
async fn creates_a_project_its_members_and_its_tasks() {
    let created = bundle(
        projet_view(12, json!({"name": "Fête du village"})),
        vec![task_view(30, json!({"title": "Réserver la salle"}))],
        &[ALICE, MARIE],
        json!({}),
    );
    let server = upstream(MARIE, vec![(12, created)]).await;
    // The project was just created: Project API knows none of its members yet.
    on(
        &server,
        "GET",
        "/api/v1/projects/12/users/",
        ok(json!({"users": [], "total": 0})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(MARIE),
            Some(create_body())
        );
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects", status, &body);
        assert_eq!(body["project"]["title"], "Fête du village");
    })
    .await;
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/").await[0]),
        json!({"name": "Fête du village", "description": "Organisation de la fête", "status": "Todo", "priority": "Medium",
               "group_id": 3, "responsible_id": 2, "deadline": "2026-07-14"})
    );
    let mut members = bodies(&requests_to(&server, "POST", "/api/v1/projects/12/users/").await);
    members.sort_by_key(|member| member["user_id"].as_i64());
    assert_eq!(
        members,
        [
            json!({"user_id": 2, "role": "manager"}),
            json!({"user_id": 3})
        ]
    );
    let task = body_of(&requests_to(&server, "POST", "/api/v1/projects/12/tasks/").await[0]);
    assert_eq!(task["name"], "Réserver la salle");
    assert_eq!(task["due_date"], "2026-06-25T00:00:00.000Z");
}

#[actix_web::test]
#[serial]
async fn a_project_created_done_is_closed_last() {
    let created = bundle(
        projet_view(
            12,
            json!({"name": "Fête", "status": "Completed", "priority": "Low"}),
        ),
        vec![task_view(
            30,
            json!({"priority": "Low", "status": "Completed"}),
        )],
        &[ALICE],
        json!({}),
    );
    let server = upstream(ADMIN, vec![(12, created)]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(ADMIN),
            Some(json!({"title": "Fête", "description": "Organisation", "status": "done", "priority": "high",
                        "responsibleId": "user-2", "assigneeIds": [], "labels": ["événement"], "dueDate": "2030-07-14T00:00:00Z",
                        "groupId": "group-3",
                        "taskItems": [{"title": "Salle", "status": "done", "priority": "low", "assigneeIds": [], "labels": [],
                                       "dueDate": "2026-06-25T00:00:00Z"}]}))
        );
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects", status, &body);
        assert_eq!(body["project"]["status"], "done");
        assert_eq!(body["project"]["priority"], "low");
        assert_eq!(body["project"]["progress"], 100);
        assert_ne!(body["project"]["dueDate"], "2030-07-14T00:00:00Z");
    })
    .await;
    let created = body_of(&requests_to(&server, "POST", "/api/v1/projects/").await[0]);
    assert_eq!(created["priority"], "High");
    assert!(created.get("status").is_none());
    let sequence = writes(&server).await;
    assert_eq!(
        sequence.last().map(String::as_str),
        Some("PATCH /api/v1/projects/12/close")
    );
    assert!(requests_to(&server, "PATCH", "/api/v1/projects/12/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn deletes_the_created_project_when_a_later_step_fails() {
    let server = upstream(ADMIN, vec![]).await;
    on(
        &server,
        "POST",
        "/api/v1/projects/12/tasks/",
        text(500, "database is down"),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(ADMIN),
            Some(json!({"title": "Fête", "description": "Organisation", "status": "todo", "priority": "medium",
                        "responsibleId": "", "assigneeIds": [], "labels": [], "dueDate": "2030-07-14T00:00:00Z", "groupId": "group-3",
                        "taskItems": [{"title": "Salle", "status": "todo", "priority": "low", "assigneeIds": [], "labels": [],
                                       "dueDate": "2026-06-25T00:00:00Z"}]}))
        );
        assert_eq!(status, 502);
        assert_contract("POST", "/projects", status, &body);
    })
    .await;
    assert_eq!(
        project_calls(&server).await,
        [
            "POST /api/v1/projects/",
            "POST /api/v1/projects/12/tasks/",
            "DELETE /api/v1/projects/12/"
        ]
    );
}

#[actix_web::test]
#[serial]
async fn a_failed_duplicate_is_deleted_and_a_failed_rollback_keeps_the_first_error() {
    let source = bundle(
        projet_view(1, json!({"group": {"id": 3, "name": "Roads"}})),
        vec![task_view(2, json!({}))],
        &[],
        json!({}),
    );
    let server = upstream(ADMIN, vec![(1, source)]).await;
    on(
        &server,
        "POST",
        "/api/v1/projects/12/tasks/",
        text(500, "database is down"),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/12/",
        text(500, "still down"),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/duplicate",
            bearer_of(ADMIN),
            Some(json!({}))
        );
        assert_eq!(status, 502);
        assert!(!body.to_string().contains("down"));
    })
    .await;
    assert_eq!(
        requests_to(&server, "DELETE", "/api/v1/projects/12/")
            .await
            .len(),
        1
    );
}

#[actix_web::test]
#[serial]
async fn duplicates_a_project_its_members_and_its_tasks() {
    let server = upstream(
        MARIE,
        vec![
            (
                1,
                bundle(
                    projet_view(
                        1,
                        json!({"name": "Voirie", "group": {"id": 3, "name": "Roads"}}),
                    ),
                    vec![task_view(2, json!({"title": "Appel d’offres"}))],
                    &[ALICE, MARIE],
                    json!({}),
                ),
            ),
            (
                12,
                bundle(
                    projet_view(12, json!({"name": "Voirie"})),
                    vec![task_view(30, json!({"title": "Appel d’offres"}))],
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
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/duplicate",
            bearer_of(MARIE),
            Some(json!({}))
        );
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/duplicate", status, &body);
        assert_eq!(body["taskItems"].as_array().map(Vec::len), Some(1));
    })
    .await;
    let created = body_of(&requests_to(&server, "POST", "/api/v1/projects/").await[0]);
    assert_eq!(
        (&created["name"], &created["group_id"]),
        (&json!("Voirie"), &json!(3))
    );
    let mut members: Vec<i64> =
        bodies(&requests_to(&server, "POST", "/api/v1/projects/12/users/").await)
            .iter()
            .filter_map(|member| member["user_id"].as_i64())
            .collect();
    members.sort_unstable();
    assert_eq!(members, [2, 3]);
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/12/tasks/").await[0])["name"],
        "Appel d’offres"
    );
}

#[actix_web::test]
#[serial]
async fn updates_a_project_and_answers_the_re_read_state() {
    let server = upstream(
        MARIE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({"name": "Voirie 2027"})),
                vec![],
                &[MARIE],
                json!({}),
            ),
        )],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"title": "Voirie 2027"}))
        );
        assert_eq!(status, 200, "{body}");
        assert_contract("PATCH", "/projects/{projectId}", status, &body);
        assert_eq!(body["project"]["title"], "Voirie 2027");
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"budgetVoted": 900_000, "budgetCommitted": null}))
        );
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await),
        [
            json!({"name": "Voirie 2027"}),
            json!({"budget_voted": 900_000, "budget_committed": null})
        ]
    );
}

#[actix_web::test]
#[serial]
async fn mair_1085_refuses_a_bad_budget_and_a_plain_agent() {
    let server = upstream(MARIE, vec![simple(1, vec![], &[MARIE, ALICE])]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (body, field) in [
            (json!({"budgetVoted": -1}), "body.budgetVoted"),
            (json!({"budgetCommitted": 12.5}), "body.budgetCommitted"),
            (json!({"budgetVoted": "1000"}), "body.budgetVoted"),
        ] {
            let (status, _, answer) = send!(
                &service,
                "PATCH",
                "/projects/project-1",
                bearer_of(MARIE),
                Some(body)
            );
            assert_eq!(status, 400);
            assert_contract("PATCH", "/projects/{projectId}", status, &answer);
            assert!(
                details(&answer).iter().any(|(path, _)| path == field),
                "{answer}"
            );
        }
        let (status, _, answer) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            Some(role_bearer(ALICE)),
            Some(json!({"budgetVoted": 5}))
        );
        assert_eq!(status, 403);
        assert_contract("PATCH", "/projects/{projectId}", status, &answer);
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn closes_through_the_close_route_and_writes_the_other_statuses() {
    for (status, stored, label) in [
        ("on-hold", "Suspended", "En pause"),
        ("review", "Review", "En revue"),
    ] {
        let server = upstream(
            MARIE,
            vec![(
                1,
                bundle(
                    projet_view(1, json!({"status": stored})),
                    vec![task_view(2, json!({}))],
                    &[MARIE],
                    json!({}),
                ),
            )],
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (code, _, body) = send!(
                &service,
                "PATCH",
                "/projects/project-1/close",
                bearer_of(MARIE),
                Some(json!({"status": status}))
            );
            assert_eq!(code, 200, "{body}");
            assert_contract("PATCH", "/projects/{projectId}/close", code, &body);
            assert_eq!(
                (&body["project"]["status"], &body["project"]["statusLabel"]),
                (&json!(status), &json!(label))
            );
        })
        .await;
        assert_eq!(
            bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await),
            [json!({"status": stored})]
        );
    }
    let server = upstream(
        MARIE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({"status": "Completed"})),
                vec![],
                &[MARIE],
                json!({}),
            ),
        )],
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/",
        text(409, "Project is closed."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (code, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/close",
            bearer_of(MARIE),
            Some(json!({}))
        );
        assert_eq!(code, 200, "{body}");
        assert_eq!(
            (&body["project"]["status"], &body["project"]["statusLabel"]),
            (&json!("done"), &json!("Terminé"))
        );
    })
    .await;
    assert_eq!(
        requests_to(&server, "PATCH", "/api/v1/projects/1/close")
            .await
            .len(),
        1
    );
    assert!(requests_to(&server, "PATCH", "/api/v1/projects/1/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn creates_a_task_and_answers_it_from_the_re_read_bundle() {
    let server = upstream(
        MARIE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![task_view(
                    30,
                    json!({"title": "Réserver la salle", "assigned_to": ALICE.id}),
                )],
                &[ALICE, MARIE],
                json!({}),
            ),
        )],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            bearer_of(MARIE),
            Some(task_body())
        );
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/tasks", status, &body);
        assert_eq!(
            (&body["id"], &body["title"]),
            (&json!("task-30"), &json!("Réserver la salle"))
        );
    })
    .await;
    let created = body_of(&requests_to(&server, "POST", "/api/v1/projects/1/tasks/").await[0]);
    assert_eq!(created["name"], "Réserver la salle");
    assert_eq!(created["due_date"], "2026-11-05T00:00:00.000Z");
    assert!(calls(&server)
        .await
        .iter()
        .all(|call| !call.ends_with("/history")));

    let server = upstream(
        MARIE,
        vec![simple(1, vec![task_view(2, json!({}))], &[MARIE])],
    )
    .await;
    on(
        &server,
        "POST",
        "/api/v1/projects/1/tasks/",
        ok(json!({"task_id": 99, "name": "Fantôme", "description": ""})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            bearer_of(MARIE),
            Some(task_body())
        );
        assert_eq!((status, &body["error"]["code"]), (404, &json!("NOT_FOUND")));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_559_updates_a_task_and_converts_its_due_date() {
    let server = upstream(
        MARIE,
        vec![simple(1, vec![task_view(2, json!({}))], &[MARIE])],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            bearer_of(MARIE),
            Some(json!({"dueDate": "2026-12-01"}))
        );
        assert_eq!(status, 200, "{body}");
        assert_contract(
            "PATCH",
            "/projects/{projectId}/tasks/{taskId}",
            status,
            &body,
        );
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            bearer_of(MARIE),
            Some(json!({"title": "Salle", "dueDate": ""}))
        );
        assert_eq!(status, 200);
        for due_date in ["05/11/2026", "2026-02-30", "2026-11-05T10:00", "demain"] {
            let mut body = task_body();
            body["dueDate"] = json!(due_date);
            let (created, _, _) = send!(
                &service,
                "POST",
                "/projects/project-1/tasks",
                bearer_of(MARIE),
                Some(body)
            );
            let (patched, _, _) = send!(
                &service,
                "PATCH",
                "/projects/project-1/tasks/task-2",
                bearer_of(MARIE),
                Some(json!({"dueDate": due_date}))
            );
            assert_eq!((created, patched), (400, 400), "{due_date}");
        }
    })
    .await;
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/2/").await),
        [
            json!({"due_date": "2026-12-01T00:00:00.000Z"}),
            json!({"name": "Salle"})
        ]
    );
    assert!(requests_to(&server, "POST", "/api/v1/projects/1/tasks/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_560_names_the_invalid_field_before_any_write() {
    let task_status = "review and on-hold are not available for tasks: use todo, in-progress or done, or a statusId of the project";
    let mut blank_task = create_body();
    blank_task["taskItems"][0]["title"] = json!("");
    let mut long_label = task_body();
    long_label["labels"] = json!(["ok", "a".repeat(256)]);
    let cases: Vec<(&str, &str, Value, &str, &str)> = vec![
        (
            "POST",
            "/projects",
            json!({"title": "   "}),
            "body.title",
            "Must not be empty",
        ),
        (
            "POST",
            "/projects",
            json!({"title": "a".repeat(256)}),
            "body.title",
            "Must be at most 255 characters",
        ),
        (
            "POST",
            "/projects",
            json!({"description": "a".repeat(5001)}),
            "body.description",
            "Must be at most 5000 characters",
        ),
        (
            "PATCH",
            "/projects/project-1",
            json!({"description": "a\u{0}b"}),
            "body.description",
            "Must not contain control characters other than line breaks and tabs",
        ),
        (
            "PATCH",
            "/projects/project-1",
            json!({"title": "Fête\ndu village"}),
            "body.title",
            "Must not contain line breaks or control characters",
        ),
        (
            "POST",
            "/projects",
            blank_task,
            "body.taskItems.0.title",
            "Must not be empty",
        ),
        (
            "POST",
            "/projects/project-1/tasks",
            long_label,
            "body.labels.1",
            "Must be at most 255 characters",
        ),
        (
            "POST",
            "/projects/project-1/tasks",
            json!({"status": "review"}),
            "body.status",
            task_status,
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            json!({"status": "review"}),
            "body.status",
            task_status,
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            json!({"status": "review"}),
            "body.status",
            task_status,
        ),
        (
            "POST",
            "/projects/project-1/tasks",
            json!({"status": "on-hold"}),
            "body.status",
            task_status,
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            json!({"status": "on-hold"}),
            "body.status",
            task_status,
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            json!({"status": "blocked"}),
            "body.status",
            "",
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            json!({"dueDate": "05/11/2026"}),
            "body.dueDate",
            "Expected a date (YYYY-MM-DD) or an ISO 8601 date-time",
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            json!({}),
            "body",
            "",
        ),
    ];
    let server = upstream(
        MARIE,
        vec![simple(1, vec![task_view(2, json!({}))], &[MARIE])],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, patch, field, message) in cases {
            let mut body = if verb == "POST" && uri == "/projects" {
                create_body()
            } else if uri.ends_with("/tasks") {
                task_body()
            } else {
                json!({})
            };
            for (key, value) in patch.as_object().unwrap() {
                body[key] = value.clone();
            }
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(MARIE), Some(body));
            assert_eq!(
                (status, &answer["error"]["code"]),
                (400, &json!("BAD_REQUEST")),
                "{uri} {field}"
            );
            let found = details(&answer).into_iter().find(|(path, _)| path == field);
            let found = found.unwrap_or_else(|| panic!("{uri} {field}: {answer}"));
            if !message.is_empty() {
                assert_eq!(found.1, message);
            }
        }
        let mut accented = task_body();
        accented["title"] = json!("é".repeat(255));
        accented["labels"] = json!(["Urgent"]);
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            bearer_of(MARIE),
            Some(accented)
        );
        assert_eq!(
            status, 404,
            "the task 30 is not in the mocked bundle, but the body passed"
        );
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"description": "Première ligne\n\tseconde ligne"}))
        );
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        writes(&server).await,
        [
            "POST /api/v1/projects/1/tasks/",
            "PATCH /api/v1/projects/1/"
        ]
    );
}

#[actix_web::test]
#[serial]
async fn the_status_of_a_task_by_its_assignee_and_its_comments() {
    let server = upstream(
        ALICE,
        vec![simple(
            1,
            vec![
                task_view(2, json!({"assigned_to": ALICE.id})),
                task_view(3, json!({"assigned_to": MARIE.id})),
            ],
            &[ALICE, MARIE],
        )],
    )
    .await;
    on(
        &server,
        "POST",
        "/api/v1/projects/1/tasks/2/comments",
        ResponseTemplate::new(201).set_body_json(json!({"id": "comment-9", "message": "Fait.", "author": {"id": "user-2", "name": "Alice Martin"}, "createdAt": "2026-09-16T10:00:00.000Z"})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            bearer_of(ALICE),
            Some(json!({"status": "done"}))
        );
        assert_eq!(status, 200, "{body}");
        assert_contract(
            "PATCH",
            "/projects/{projectId}/tasks/{taskId}/status",
            status,
            &body,
        );
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            bearer_of(ALICE),
            Some(json!({"statusId": "status-7"}))
        );
        assert_eq!(status, 200, "{body}");
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-3/status",
            bearer_of(ALICE),
            Some(json!({"status": "done"}))
        );
        assert_eq!(status, 403, "{body}");
        assert_eq!(
            body["error"]["message"],
            "Only the assigned agent or a manager can change this status."
        );
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks/task-3/comments",
            bearer_of(ALICE),
            Some(json!({"message": "Vu."}))
        );
        assert_eq!(status, 403);
        let (status, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1/tasks/task-3",
            bearer_of(ALICE),
            None
        );
        assert_eq!(status, 404, "a task the caller cannot see");
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            bearer_of(ALICE),
            Some(json!({"title": "Renommée"}))
        );
        assert_eq!(status, 403);
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks/task-2/comments",
            bearer_of(ALICE),
            Some(json!({"message": "Fait."}))
        );
        assert_eq!(status, 201, "{body}");
        assert_contract(
            "POST",
            "/projects/{projectId}/tasks/{taskId}/comments",
            status,
            &body,
        );
        assert_eq!(body["message"], "Fait.");
    })
    .await;
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/2/").await),
        [json!({"status": "Completed"}), json!({"status_id": 7})]
    );
    assert_eq!(
        bodies(&requests_to(&server, "POST", "/api/v1/projects/1/tasks/2/comments").await),
        [json!({"message": "Fait."})]
    );
}

#[actix_web::test]
#[serial]
async fn deletes_a_task_and_a_project_and_answers_404_for_an_unknown_project() {
    let server = upstream(
        MARIE,
        vec![simple(1, vec![task_view(2, json!({}))], &[MARIE])],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1/tasks/task-2",
            bearer_of(MARIE),
            None
        );
        assert_eq!(status, 204);
        let (status, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1",
            bearer_of(MARIE),
            None
        );
        assert_eq!(status, 204);
        for (verb, uri, body) in [
            (
                "PATCH",
                "/projects/project-9",
                Some(json!({"title": "Voirie"})),
            ),
            ("POST", "/projects/project-9/duplicate", Some(json!({}))),
            ("DELETE", "/projects/project-9", None),
            (
                "PATCH",
                "/projects/project-9/tasks/task-2",
                Some(json!({"title": "Renommée"})),
            ),
            (
                "GET",
                "/projects/project-9/tasks/task-2/collaboration",
                None,
            ),
        ] {
            let (status, _, _) = send!(&service, verb, uri, bearer_of(MARIE), body);
            assert_eq!(status, 404, "{verb} {uri}");
        }
    })
    .await;
    assert_eq!(
        writes(&server).await,
        [
            "DELETE /api/v1/projects/1/tasks/2/",
            "DELETE /api/v1/projects/1/"
        ]
    );
}

#[actix_web::test]
#[serial]
async fn mair_1089_bulk_deletion_sends_each_id_once() {
    let server = upstream(ALICE, vec![]).await;
    on(
        &server,
        "POST",
        "/api/v1/projects/bulk-delete/",
        ok(json!({"results": [{"id": 4, "status": "deleted"}, {"id": 5, "status": "forbidden"}, {"id": 6, "status": "not_found"}]})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/bulk-delete",
            bearer_of(ALICE),
            Some(json!({"projectIds": ["project-4", "project-5", "project-4", "project-6"]}))
        );
        assert_eq!(status, 200, "{body}");
        assert_contract("POST", "/projects/bulk-delete", status, &body);
        assert_eq!(
            body["results"],
            json!([{"projectId": "project-4", "status": "deleted"}, {"projectId": "project-5", "status": "forbidden"},
                   {"projectId": "project-6", "status": "not_found"}])
        );
        let many: Vec<String> = (1..=101).map(|i| format!("project-{i}")).collect();
        for body in [json!({"projectIds": []}), json!({"projectIds": many}), json!({"projectIds": ["task-4"]})] {
            let (status, _, answer) = send!(&service, "POST", "/projects/bulk-delete", bearer_of(ALICE), Some(body));
            assert_eq!(status, 400);
            assert_contract("POST", "/projects/bulk-delete", status, &answer);
            assert!(details(&answer).iter().any(|(path, _)| path.starts_with("body.projectIds")), "{answer}");
        }
    })
    .await;
    assert_eq!(
        project_calls(&server).await,
        ["POST /api/v1/projects/bulk-delete/"]
    );
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/bulk-delete/").await[0]),
        json!({"ids": [4, 5, 6]})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1089_activity_and_project_comments() {
    let comment = json!({"kind": "comment", "id": 12, "task_id": null, "task_title": null, "author_id": 2, "author_name": "Alice Martin",
                         "message": "Devis reçu.", "changes": null, "label": "Comment", "created_at": "2026-11-20T08:00:00.000Z"});
    let change = json!({"kind": "status_changed", "id": 40, "task_id": 4, "task_title": "Commander", "author_id": null, "author_name": null,
                        "message": null, "changes": {"status": {"from": "Todo", "to": "InProgress"}}, "label": "Status changed: À faire → En cours",
                        "created_at": "2026-11-19T08:00:00.000Z"});
    let server = upstream(ALICE, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/projects/1/activity/",
        ok(json!({"items": [comment, change], "total": 7})),
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/2/activity/",
        text(404, "Unknown project."),
    )
    .await;
    on(
        &server,
        "POST",
        "/api/v1/projects/1/comments/",
        ResponseTemplate::new(201).set_body_json(&comment),
    )
    .await;
    on(
        &server,
        "POST",
        "/api/v1/projects/2/comments/",
        text(404, "Unknown project."),
    )
    .await;
    on(
        &server,
        "POST",
        "/api/v1/projects/3/comments/",
        text(409, "Project is closed."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1/activity?page=2&limit=2", bearer_of(ALICE), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}/activity", status, &body);
        assert_eq!(
            body["items"],
            json!([
                {"kind": "comment", "id": "comment-12", "taskId": null, "taskTitle": null, "author": {"id": "user-2", "name": "Alice Martin"},
                 "message": "Devis reçu.", "changes": null, "label": "Comment", "createdAt": "2026-11-20T08:00:00.000Z"},
                {"kind": "status_changed", "id": "history-40", "taskId": "task-4", "taskTitle": "Commander", "author": null, "message": null,
                 "changes": {"status": {"from": "Todo", "to": "InProgress"}}, "label": "Status changed: À faire → En cours",
                 "createdAt": "2026-11-19T08:00:00.000Z"}
            ])
        );
        assert_eq!(body["pagination"], json!({"page": 2, "limit": 2, "total": 7, "hasNextPage": true}));
        let (status, _, body) = send!(&service, "GET", "/projects/project-2/activity", bearer_of(ALICE), None);
        assert_eq!(status, 404);
        assert_contract("GET", "/projects/{projectId}/activity", status, &body);

        let (status, _, body) = send!(&service, "POST", "/projects/project-1/comments", bearer_of(ALICE), Some(json!({"message": "  Devis reçu.  "})));
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/comments", status, &body);
        assert_eq!((&body["id"], &body["author"]["id"]), (&json!("comment-12"), &json!("user-2")));
        for message in [json!("   "), json!("<b>Devis</b>"), json!("a".repeat(2001))] {
            let (status, _, body) = send!(&service, "POST", "/projects/project-1/comments", bearer_of(ALICE), Some(json!({"message": message})));
            assert_eq!(status, 400);
            assert!(details(&body).iter().any(|(path, _)| path == "body.message"));
        }
        let (status, _, _) = send!(&service, "POST", "/projects/project-2/comments", bearer_of(ALICE), Some(json!({"message": "Bonjour"})));
        assert_eq!(status, 404);
        let (status, _, body) = send!(&service, "POST", "/projects/project-3/comments", bearer_of(ALICE), Some(json!({"message": "Vu."})));
        assert_eq!((status, &body["error"]["message"]), (409, &json!("Project is closed.")));
        assert_contract("POST", "/projects/{projectId}/comments", status, &body);
    })
    .await;
    let activity = &requests_to(&server, "GET", "/api/v1/projects/1/activity/").await[0];
    assert_eq!(
        (
            query_param(activity, "limit"),
            query_param(activity, "offset")
        ),
        (Some("2".into()), Some("2".into()))
    );
    let default = &requests_to(&server, "GET", "/api/v1/projects/2/activity/").await[0];
    assert_eq!(
        (
            query_param(default, "limit"),
            query_param(default, "offset")
        ),
        (Some("50".into()), Some("0".into()))
    );
    assert_eq!(
        bodies(&requests_to(&server, "POST", "/api/v1/projects/1/comments/").await),
        [json!({"message": "Devis reçu."})]
    );
}

fn closed_bundle() -> (i64, Value) {
    (
        1,
        bundle(
            projet_view(
                1,
                json!({"status": "Completed", "group": {"id": 3, "name": "Roads"}}),
            ),
            vec![task_view(2, json!({"assigned_to": ALICE.id}))],
            &[ALICE, MARIE],
            json!({}),
        ),
    )
}

#[actix_web::test]
#[serial]
async fn mair_1200_a_closed_project_is_read_only() {
    let server = upstream(ADMIN, vec![closed_bundle()]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", bearer_of(ADMIN), None);
        assert_eq!(status, 200);
        assert_eq!(
            body["project"]["permissions"],
            json!({"canView": true, "canEdit": false, "canDuplicate": true, "canDelete": true, "canCreateTask": false,
                   "canAssignMembers": false, "canClose": false, "canReopen": true})
        );
        assert_eq!(
            body["taskItems"][0]["permissions"],
            json!({"canView": true, "canEdit": false, "canDelete": false, "canUpdateStatus": false, "canComment": false})
        );
        for (verb, uri, template, body) in [
            ("PATCH", "/projects/project-1", "/projects/{projectId}", Some(json!({"title": "Renommé"}))),
            ("PATCH", "/projects/project-1", "/projects/{projectId}", Some(json!({"status": "in-progress", "title": "Renommé"}))),
            ("POST", "/projects/project-1/tasks", "/projects/{projectId}/tasks", Some(task_body())),
            ("POST", "/projects/project-1/members", "/projects/{projectId}/members", Some(json!({"userId": "user-3"}))),
            ("PATCH", "/projects/project-1/members/user-3", "/projects/{projectId}/members/{userId}", Some(json!({"role": "reader"}))),
            ("DELETE", "/projects/project-1/members/user-3", "/projects/{projectId}/members/{userId}", None),
            ("POST", "/projects/project-1/milestones", "/projects/{projectId}/milestones", Some(json!({"title": "Vote du conseil", "dueDate": "2027-03-15"}))),
            (
                "POST",
                "/projects/project-1/statuses",
                "/projects/{projectId}/statuses",
                Some(json!({"name": "À valider", "color": "#D97706", "category": "in-progress", "position": 2})),
            ),
        ] {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert_eq!(
                (status, &answer["error"]["code"], &answer["error"]["message"]),
                (409, &json!("CONFLICT"), &json!("Project is closed.")),
                "{verb} {uri}"
            );
            assert_contract(verb, template, status, &answer);
        }
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1200_project_api_s_closed_409_is_relayed_with_its_message() {
    for (verb, uri, body, upstream_route) in [
        (
            "PATCH",
            "/projects/project-1/tasks/task-2",
            Some(json!({"title": "Renommée"})),
            "/api/v1/projects/1/tasks/2/",
        ),
        (
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            Some(json!({"status": "done"})),
            "/api/v1/projects/1/tasks/2/",
        ),
        (
            "POST",
            "/projects/project-1/tasks/task-2/comments",
            Some(json!({"message": "Vu."})),
            "/api/v1/projects/1/tasks/2/comments",
        ),
        (
            "DELETE",
            "/projects/project-1/tasks/task-2",
            None,
            "/api/v1/projects/1/tasks/2/",
        ),
    ] {
        let server = upstream(ADMIN, vec![closed_bundle()]).await;
        on(
            &server,
            verb,
            upstream_route,
            text(409, "Project is closed."),
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, answer) = send!(&service, verb, uri, Some(role_bearer(ADMIN)), body);
            assert_eq!(
                (status, &answer["error"]["message"]),
                (409, &json!("Project is closed.")),
                "{verb} {uri}"
            );
        })
        .await;
        assert!(
            requests_to(&server, "GET", "/api/v1/projects/1/")
                .await
                .is_empty(),
            "{verb} {uri}"
        );
    }
    let server = upstream(
        ADMIN,
        vec![simple(1, vec![task_view(2, json!({}))], &[ALICE])],
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/tasks/2/",
        text(409, "Status does not belong to the project."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, answer) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            bearer_of(ADMIN),
            Some(json!({"title": "Renommée"}))
        );
        assert_eq!(status, 409);
        assert_ne!(answer["error"]["message"], "Project is closed.");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1200_the_assignee_and_a_bystander_of_a_closed_project() {
    let server = upstream(ALICE, vec![closed_bundle()]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2/status",
            bearer_of(ALICE),
            Some(json!({"status": "done"}))
        );
        assert_eq!(
            (status, &body["error"]["message"]),
            (409, &json!("Project is closed."))
        );
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ALICE),
            Some(json!({"status": "in-progress"}))
        );
        assert_eq!(status, 403);
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1200_a_closed_project_can_be_reopened_closed_again_duplicated_and_deleted() {
    let server = upstream(
        ADMIN,
        vec![
            closed_bundle(),
            simple(12, vec![task_view(30, json!({}))], &[ALICE, MARIE]),
        ],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (closed, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/close",
            bearer_of(ADMIN),
            Some(json!({"status": "done"}))
        );
        assert_eq!(body["project"]["permissions"]["canReopen"], true);
        let (duplicated, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/duplicate",
            bearer_of(ADMIN),
            None
        );
        let (deleted, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1",
            bearer_of(ADMIN),
            None
        );
        let (reopened, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ADMIN),
            Some(json!({"status": "review"}))
        );
        assert_eq!(
            [closed, duplicated, deleted, reopened],
            [200, 201, 204, 200]
        );
    })
    .await;
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await),
        [json!({"status": "Review"})]
    );
}

/// The upstream errors of the project writes: the 4xx a route declares are relayed, the others and the 5xx become 502,
/// a write is never retried and a write without answer says the service is unavailable.
#[actix_web::test]
#[serial]
async fn mair_537_write_upstream_errors() {
    let cases: Vec<(ResponseTemplate, u16, &str)> = vec![
        (text(403, "forbidden"), 403, "FORBIDDEN"),
        (text(404, "missing"), 404, "NOT_FOUND"),
        (text(409, "conflict"), 409, "CONFLICT"),
        (text(422, "unprocessable"), 502, "BAD_GATEWAY"),
        (text(500, "database"), 502, "BAD_GATEWAY"),
        (text(503, "busy"), 502, "BAD_GATEWAY"),
    ];
    for (reply, status, code) in cases {
        let server = upstream(
            ADMIN,
            vec![simple(1, vec![task_view(2, json!({}))], &[ADMIN])],
        )
        .await;
        on(&server, "DELETE", "/api/v1/projects/1/tasks/2/", reply).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (answer, _, body) = send!(
                &service,
                "DELETE",
                "/projects/project-1/tasks/task-2",
                bearer_of(ADMIN),
                None
            );
            assert_eq!((answer, &body["error"]["code"]), (status, &json!(code)));
            assert_contract(
                "DELETE",
                "/projects/{projectId}/tasks/{taskId}",
                answer,
                &body,
            );
            assert!(!body.to_string().contains("database"));
        })
        .await;
        assert_eq!(
            requests_to(&server, "DELETE", "/api/v1/projects/1/tasks/2/")
                .await
                .len(),
            1,
            "never retried"
        );
    }
    let server = upstream(ADMIN, vec![]).await;
    on(&server, "POST", "/api/v1/projects/", text(503, "busy")).await;
    let mut body = create_body();
    body["responsibleId"] = json!("");
    body["assigneeIds"] = json!([]);
    body["taskItems"] = json!([]);
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, answer) =
            send!(&service, "POST", "/projects", bearer_of(ADMIN), Some(body));
        assert_eq!(status, 502);
        assert_contract("POST", "/projects", status, &answer);
    })
    .await;
    assert_eq!(
        requests_to(&server, "POST", "/api/v1/projects/")
            .await
            .len(),
        1
    );
    let server = upstream(ADMIN, vec![simple(1, vec![], &[ADMIN])]).await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/",
        ResponseTemplate::new(204).set_delay(std::time::Duration::from_secs(8)),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, answer) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ADMIN),
            Some(json!({"title": "Voirie"}))
        );
        assert_eq!(
            (status, &answer["error"]["message"]),
            (502, &json!("The PROJECT_API service is unavailable."))
        );
    })
    .await;
}
