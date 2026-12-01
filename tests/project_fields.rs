//! Project module: the start date and the description of a task, the responsible and the deadline of a project, and
//! the parallel reads of the members.

mod support;
#[macro_use]
#[path = "support/project.rs"]
mod project_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use actix_web::test::init_service;
use bff_mairie360::app;
use project_support::*;
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, with_env};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

fn admin() -> Option<String> {
    Some(older_bearer(ADMIN))
}

fn task_body() -> Value {
    json!({"title": "Réserver la salle", "status": "todo", "priority": "high", "responsibleId": "user-2", "assigneeIds": [],
           "labels": [], "dueDate": "2026-11-20"})
}

fn with(mut body: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn bodies(requests: &[wiremock::Request]) -> Vec<Value> {
    requests.iter().map(body_of).collect()
}

/// Alice (contributor) sorts before Marie (manager), like Project API's order by name.
fn managed_by_marie(project: Value) -> Value {
    bundle(
        project,
        vec![],
        &[ALICE, MARIE],
        json!({"users": [member(ALICE, "contributor"), member(MARIE, "manager")]}),
    )
}

#[actix_web::test]
#[serial]
async fn mair_1087_every_task_read_carries_its_start_date() {
    let tasks = vec![
        task_view(2, json!({"start_date": "2026-09-01T00:00:00Z"})),
        task_view(3, json!({})),
    ];
    let server = upstream(
        ADMIN,
        vec![(
            1,
            bundle(projet_view(1, json!({})), tasks, &[ADMIN], json!({})),
        )],
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/1/archived-tasks/",
        ok(json!({"tasks": [task_view(4, json!({"status": "Completed", "start_date": "2026-08-01T00:00:00Z"}))], "total": 1})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, detail) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(status, 200);
        let starts: Vec<&Value> = detail["taskItems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| &task["startDate"])
            .collect();
        assert_eq!(starts, [&json!("2026-09-01T00:00:00Z"), &Value::Null]);
        let (status, _, archived) = send!(
            &service,
            "GET",
            "/projects/project-1/archived-tasks",
            admin(),
            None
        );
        assert_eq!(status, 200);
        assert_contract(
            "GET",
            "/projects/{projectId}/archived-tasks",
            status,
            &archived,
        );
        assert_eq!(archived["tasks"][0]["startDate"], "2026-08-01T00:00:00Z");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1087_a_task_is_created_and_updated_with_its_start_date() {
    let created = task_view(
        30,
        json!({"start_date": "2026-11-02T00:00:00.000Z", "due_date": "2026-11-20T00:00:00.000Z"}),
    );
    let server = upstream(
        ADMIN,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![created, task_view(2, json!({}))],
                &[ADMIN, ALICE],
                json!({}),
            ),
        )],
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/tasks/3/",
        text(400, "Invalid `start_date`: must be at or before `due_date`"),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "POST", "/projects/project-1/tasks", admin(), Some(with(task_body(), json!({"startDate": "2026-11-02"}))));
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/tasks", status, &body);
        assert_eq!(body["startDate"], "2026-11-02T00:00:00.000Z");
        let (status, _, _) = send!(&service, "POST", "/projects/project-1/tasks", admin(), Some(with(task_body(), json!({"startDate": null}))));
        assert_eq!(status, 201);
        for (verb, uri, body) in [
            ("POST", "/projects/project-1/tasks", with(task_body(), json!({"startDate": "2026-11-21"}))),
            ("PATCH", "/projects/project-1/tasks/task-2", json!({"startDate": "2026-12-01", "dueDate": "2026-11-30"})),
        ] {
            let (status, _, answer) = send!(&service, verb, uri, admin(), Some(body));
            assert_eq!(status, 400, "{verb} {uri}");
            assert_eq!(answer["error"]["details"], json!([{"path": "body.startDate", "message": "startDate must be at or before dueDate"}]));
        }
        let (status, _, answer) = send!(&service, "POST", "/projects/project-1/tasks", admin(), Some(with(task_body(), json!({"startDate": "demain"}))));
        assert_eq!(status, 400);
        assert!(details(&answer).iter().any(|(path, _)| path == "body.startDate"));
        for body in [json!({"startDate": "2026-10-01"}), json!({"startDate": null}), json!({"startDate": ""}), json!({"title": "Autre titre"})] {
            let (status, _, answer) = send!(&service, "PATCH", "/projects/project-1/tasks/task-2", admin(), Some(body));
            assert_eq!(status, 200, "{answer}");
            assert_contract("PATCH", "/projects/{projectId}/tasks/{taskId}", status, &answer);
        }
    })
    .await;
    let created = bodies(&requests_to(&server, "POST", "/api/v1/projects/1/tasks/").await);
    assert_eq!(created.len(), 2);
    assert_eq!(
        (&created[0]["start_date"], &created[0]["due_date"]),
        (
            &json!("2026-11-02T00:00:00.000Z"),
            &json!("2026-11-20T00:00:00.000Z")
        )
    );
    assert!(created[1].get("start_date").is_none());
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/2/").await),
        [
            json!({"start_date": "2026-10-01T00:00:00.000Z"}),
            json!({"start_date": null}),
            json!({"start_date": null}),
            json!({"name": "Autre titre"})
        ]
    );
}

#[actix_web::test]
#[serial]
async fn mair_1198_the_description_of_a_task() {
    let server = upstream(
        ADMIN,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![
                    task_view(30, json!({"description": "Salle des fêtes"})),
                    task_view(2, json!({"description": null})),
                ],
                &[ADMIN],
                json!({}),
            ),
        )],
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (_, _, detail) = send!(&service, "GET", "/projects/project-1", admin(), None);
        let descriptions: Vec<&Value> = detail["taskItems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| &task["description"])
            .collect();
        assert_eq!(descriptions, [&json!("Salle des fêtes"), &json!("")]);
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            admin(),
            Some(with(task_body(), json!({"description": "Salle des fêtes"})))
        );
        assert_eq!(
            (status, &body["description"]),
            (201, &json!("Salle des fêtes"))
        );
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            admin(),
            Some(task_body())
        );
        assert_eq!(status, 201);
        let long = format!("{}\n{}", "a".repeat(2000), "b".repeat(2999));
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            admin(),
            Some(json!({"description": long}))
        );
        assert_eq!(status, 200);
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            admin(),
            Some(json!({"description": "a".repeat(5001)}))
        );
        assert_eq!(status, 400);
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/tasks/task-2",
            admin(),
            Some(json!({"description": 3}))
        );
        assert_eq!(status, 400);
    })
    .await;
    let created = bodies(&requests_to(&server, "POST", "/api/v1/projects/1/tasks/").await);
    assert_eq!(
        (&created[0]["description"], &created[1]["description"]),
        (&json!("Salle des fêtes"), &Value::Null)
    );
}

#[actix_web::test]
#[serial]
async fn mair_1196_the_responsible_is_the_recorded_one_then_the_manager_member() {
    let recorded = managed_by_marie(projet_view(
        2,
        json!({"responsible": {"id": ALICE.id, "name": "Alice Martin"}}),
    ));
    let server = upstream(
        ADMIN,
        vec![
            (1, managed_by_marie(projet_view(1, json!({})))),
            (2, recorded),
        ],
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/",
        ok(projects_result(
            &[
                list_item(1, json!({"members": [member(ALICE, "contributor"), member(MARIE, "manager")], "members_total": 2})),
                list_item(2, json!({"members": [member(ALICE, "reader"), member(MARIE, "contributor")], "members_total": 2})),
                list_item(3, json!({"members": [member(ALICE, "contributor")], "members_total": 6, "responsible": {"id": 42, "name": "Zoé Vidal"}})),
            ],
            3,
        )),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (_, _, detail) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(
            detail["project"]["responsible"],
            json!({"id": "user-3", "name": "Marie Durand", "avatarUrl": null})
        );
        let (_, _, detail) = send!(&service, "GET", "/projects/project-2", admin(), None);
        assert_eq!(detail["project"]["responsible"]["id"], "user-2");
        let (status, _, page) = send!(&service, "GET", "/projects-page", admin(), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/projects-page", status, &page);
        let responsibles: Vec<&Value> = page["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["responsible"]["id"])
            .collect();
        assert_eq!(
            responsibles,
            [&json!("user-3"), &json!("user-2"), &json!("user-42")]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1196_a_patch_promotes_keeps_or_records_the_responsible() {
    for (body, removed, promoted, project_patch) in [
        (
            json!({"responsibleId": "user-2"}),
            vec![],
            vec![("2", json!({"role": "manager"}))],
            vec![json!({"responsible_id": 2})],
        ),
        (
            json!({"assigneeIds": []}),
            vec!["DELETE /api/v1/projects/1/users/2/"],
            vec![],
            vec![],
        ),
        (
            json!({"title": "Voirie", "responsibleId": "user-3", "assigneeIds": []}),
            vec!["DELETE /api/v1/projects/1/users/2/"],
            vec![],
            vec![json!({"name": "Voirie", "responsible_id": 3})],
        ),
    ] {
        let server = upstream(
            ADMIN,
            vec![(1, managed_by_marie(projet_view(1, json!({}))))],
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, answer) = send!(
                &service,
                "PATCH",
                "/projects/project-1",
                admin(),
                Some(body.clone())
            );
            assert_eq!(status, 200, "{body} {answer}");
        })
        .await;
        let deletes: Vec<String> = calls(&server)
            .await
            .into_iter()
            .filter(|call| call.starts_with("DELETE"))
            .collect();
        assert_eq!(deletes, removed, "{body}");
        assert!(
            requests_to(&server, "POST", "/api/v1/projects/1/users/")
                .await
                .is_empty(),
            "{body}"
        );
        let patched: Vec<(String, Value)> =
            requests_to(&server, "PATCH", "/api/v1/projects/1/users/2/")
                .await
                .iter()
                .map(|call| ("2".to_owned(), body_of(call)))
                .collect();
        let expected: Vec<(String, Value)> = promoted
            .into_iter()
            .map(|(id, role)| (id.to_owned(), role))
            .collect();
        assert_eq!(patched, expected, "{body}");
        assert_eq!(
            bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await),
            project_patch,
            "{body}"
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_1199_the_deadline_of_a_project() {
    let server = upstream(
        ADMIN,
        vec![
            (
                1,
                bundle(
                    projet_view(1, json!({"deadline": "2027-06-30"})),
                    vec![task_view(30, json!({"due_date": "2027-01-15T00:00:00Z"}))],
                    &[ALICE],
                    json!({}),
                ),
            ),
            (
                2,
                bundle(
                    projet_view(2, json!({"deadline": null})),
                    vec![task_view(31, json!({"due_date": "2027-01-15T00:00:00Z"}))],
                    &[ALICE],
                    json!({}),
                ),
            ),
            (
                12,
                bundle(projet_view(12, json!({})), vec![], &[ALICE], json!({})),
            ),
        ],
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/projects/",
        ok(projects_result(
            &[
                list_item(
                    1,
                    json!({"deadline": "2027-06-30", "due_date": "2027-01-15T00:00:00Z"}),
                ),
                list_item(
                    2,
                    json!({"deadline": null, "due_date": "2027-01-15T00:00:00Z"}),
                ),
            ],
            2,
        )),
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
        for due_date in ["2027-06-30", "2027-06-30T00:00:00Z", "2027-06-30T00:00:00+02:00"] {
            let (status, _, body) = send!(
                &service,
                "POST",
                "/projects",
                admin(),
                Some(json!({"title": "Cantine", "description": "", "status": "todo", "priority": "medium", "responsibleId": "",
                            "assigneeIds": [], "labels": [], "dueDate": due_date, "groupId": "group-3"}))
            );
            assert_eq!(status, 201, "{due_date} {body}");
        }
        let (_, _, with_deadline) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(with_deadline["project"]["dueDate"], "2027-06-30T00:00:00.000Z");
        let (_, _, without) = send!(&service, "GET", "/projects/project-2", admin(), None);
        assert_eq!(without["project"]["dueDate"], "2027-01-15T00:00:00Z");
        let (_, _, page) = send!(&service, "GET", "/projects-page", admin(), None);
        let due: Vec<&Value> = page["projects"].as_array().unwrap().iter().map(|p| &p["dueDate"]).collect();
        assert_eq!(due, [&json!("2027-06-30T00:00:00.000Z"), &json!("2027-01-15T00:00:00Z")]);
        let (moved, _, _) = send!(&service, "PATCH", "/projects/project-1", admin(), Some(json!({"dueDate": "2027-09-01"})));
        let (kept, _, _) = send!(&service, "PATCH", "/projects/project-1", admin(), Some(json!({"title": "Voirie", "dueDate": ""})));
        assert_eq!([moved, kept], [200, 200]);
    })
    .await;
    let deadlines: Vec<Value> = bodies(&requests_to(&server, "POST", "/api/v1/projects/").await)
        .iter()
        .map(|b| b["deadline"].clone())
        .collect();
    assert_eq!(
        deadlines,
        [
            json!("2027-06-30"),
            json!("2027-06-30"),
            json!("2027-06-30")
        ]
    );
    assert_eq!(
        bodies(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await),
        [json!({"deadline": "2027-09-01"}), json!({"name": "Voirie"})]
    );
}

#[actix_web::test]
#[serial]
async fn a_duplicate_keeps_the_responsible_deadline_managers_and_task_fields_of_its_source() {
    let source = bundle(
        projet_view(
            1,
            json!({"name": "Voirie", "group": {"id": 3, "name": "Roads"}, "deadline": "2027-06-30",
                              "responsible": {"id": MARIE.id, "name": "Marie Durand"}}),
        ),
        vec![
            task_view(
                2,
                json!({"start_date": "2026-09-01T00:00:00Z", "due_date": "2026-10-01T00:00:00Z", "description": "Appel"}),
            ),
            task_view(
                3,
                json!({"start_date": "2026-09-01T00:00:00Z", "due_date": null}),
            ),
        ],
        &[ALICE, MARIE],
        json!({"users": [member(ALICE, "contributor"), member(MARIE, "manager")]}),
    );
    let server = upstream(
        ADMIN,
        vec![
            (1, source),
            (
                12,
                bundle(
                    projet_view(12, json!({})),
                    vec![],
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
            admin(),
            Some(json!({}))
        );
        assert_eq!(status, 201, "{body}");
    })
    .await;
    let created = body_of(&requests_to(&server, "POST", "/api/v1/projects/").await[0]);
    assert_eq!(
        (&created["responsible_id"], &created["deadline"]),
        (&json!(3), &json!("2027-06-30"))
    );
    let mut members = bodies(&requests_to(&server, "POST", "/api/v1/projects/12/users/").await);
    members.sort_by_key(|member| member["user_id"].as_i64());
    assert_eq!(
        members,
        [
            json!({"user_id": 2}),
            json!({"user_id": 3, "role": "manager"})
        ]
    );
    let tasks = bodies(&requests_to(&server, "POST", "/api/v1/projects/12/tasks/").await);
    assert_eq!(tasks[0]["start_date"], "2026-09-01T00:00:00.000Z");
    assert_eq!(tasks[0]["description"], "Appel");
    assert!(tasks[1].get("start_date").is_none());
}

/// The member pages after the first one are read together, not one after the other.
#[actix_web::test]
#[serial]
async fn mair_525_reads_the_member_pages_in_parallel() {
    let server: MockServer = upstream(
        ADMIN,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![],
                &[ADMIN],
                json!({"users_total": 9}),
            ),
        )],
    )
    .await;
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (current, highest) = (in_flight.clone(), peak.clone());
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/1/users/"))
        .respond_with(move |request: &wiremock::Request| {
            // The responder runs when the request arrives; the delay keeps the requests of one wave in flight together.
            let now = current.fetch_add(1, Ordering::SeqCst) + 1;
            highest.fetch_max(now, Ordering::SeqCst);
            let offset: usize = query_param(request, "offset")
                .and_then(|o| o.parse().ok())
                .unwrap_or(0);
            let users: Vec<Value> = (offset..(offset + 2).min(9))
                .map(|i| json!({"id": 10 + i, "name": format!("Agent {i}"), "role": "contributor"}))
                .collect();
            let done = current.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                done.fetch_sub(1, Ordering::SeqCst);
            });
            ok(json!({"users": users, "total": 9})).set_delay(Duration::from_millis(50))
        })
        .with_priority(1)
        .mount(&server)
        .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["project"]["members"].as_array().map(Vec::len), Some(9));
    })
    .await;
    let mut offsets: Vec<usize> = requests_to(&server, "GET", "/api/v1/projects/1/users/")
        .await
        .iter()
        .filter_map(|call| query_param(call, "offset").and_then(|o| o.parse().ok()))
        .collect();
    offsets.sort_unstable();
    assert_eq!(offsets, [0, 2, 4, 6, 8]);
    // Page 0 alone, then the others together (at most the default concurrency of 5).
    let peak = peak.load(Ordering::SeqCst);
    assert!(
        (2..=5).contains(&peak),
        "the pages after the first one are read together: {peak}"
    );
}
