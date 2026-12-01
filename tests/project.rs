//! Project module, session and reads: the whole app against a mocked Project API and Core API (one wiremock server,
//! their paths differ). Same behaviour as the Express routes of `tests/projects.upstream-mocks.test.ts`.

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
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn admin() -> Option<String> {
    Some(older_bearer(ADMIN))
}

fn alice() -> Option<String> {
    Some(older_bearer(ALICE))
}

#[actix_web::test]
#[serial]
async fn refuses_project_routes_without_a_bearer_before_any_upstream_call() {
    let server = upstream(ADMIN, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for authorization in [
            None,
            Some("Basic YWRtaW46YWRtaW4="),
            Some("Bearer"),
            Some("Bearer two words"),
            Some("Bearer opaque-token"),
        ] {
            for (verb, uri, template) in [
                ("GET", "/projects-page", "/projects-page"),
                ("POST", "/projects", "/projects"),
                ("GET", "/project-templates", "/project-templates"),
                ("GET", "/project-groups", "/project-groups"),
                (
                    "GET",
                    "/project-groups/projects-without-group",
                    "/project-groups/projects-without-group",
                ),
                ("POST", "/projects/bulk-delete", "/projects/bulk-delete"),
            ] {
                let (status, headers, body) = send!(
                    &service,
                    verb,
                    uri,
                    authorization.map(str::to_owned),
                    Some(json!({}))
                );
                assert_eq!(
                    (status, body["error"]["code"].as_str()),
                    (401, Some("UNAUTHORIZED")),
                    "{verb} {uri}"
                );
                assert_eq!(headers.get("cache-control").unwrap(), "no-store");
                assert_contract(verb, template, status, &body);
            }
        }
    })
    .await;
    assert!(calls(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn a_wrong_method_answers_the_json_404_of_unknown_routes() {
    let server = upstream(ADMIN, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "PUT", "/projects/project-1", admin(), None);
        assert_eq!(
            (status, body["error"]["message"].as_str()),
            (404, Some("Route not found"))
        );
        let (status, _, _) = send!(&service, "GET", "/projects/bulk-delete/x/y", admin(), None);
        assert_eq!(status, 404);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn session_bound_answers_are_never_cached_and_the_bearer_is_forwarded() {
    let server = upstream(ADMIN, vec![]).await;
    let authorization = older_bearer(ADMIN);
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, headers, body) = send!(
            &service,
            "GET",
            "/projects-page",
            Some(authorization.clone()),
            None
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(headers.get("cache-control").unwrap(), "no-store");
        assert_contract("GET", "/projects-page", status, &body);
    })
    .await;
    for route in ["/api/v1/user/me/", "/api/v1/projects/", "/api/v1/user/"] {
        let received = requests_to(&server, "GET", route).await;
        assert_eq!(received.len(), 1, "{route}");
        assert_eq!(
            received[0]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            authorization
        );
    }
}

#[actix_web::test]
#[serial]
async fn reads_the_roles_of_an_older_token_from_core_once_and_normalizes_aliases() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/user/me/",
        ok(core_me_with(
            MARIE,
            json!({"role": "manager", "roles": ["Utilisateur", "ROLE_RESPONSABLE"]}),
        )),
    )
    .await;
    mount_directory(&server).await;
    mock_project_api(&server, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects-page", Some(older_bearer(MARIE)), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects-page", status, &body);
        assert_eq!(
            body["access"],
            json!({"role": "Responsable", "scope": "team", "canCreateProject": true, "canManageProjects": true,
                   "canManageTasks": true, "canUpdateAssignedTaskStatus": true, "canCommentTasks": true,
                   "user": {"id": "user-3", "name": "Marie Durand"}})
        );
    })
    .await;
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/user/me/").await.len(),
        1
    );
    let directory = requests_to(&server, "GET", "/api/v1/user/").await;
    assert_eq!(
        query_param(&directory[0], "group_ids").as_deref(),
        Some("1")
    );
}

use wiremock::MockServer;

/// The role claim wins over Core; a token without role (or an empty one) reads Core.
#[actix_web::test]
#[serial]
async fn mair_689_the_role_comes_from_the_claim_or_from_core() {
    let cases: Vec<(Value, Agent, &str)> = vec![
        (json!({"role": "admin"}), ALICE, "Admin"),
        (json!({"role": "Administrateur"}), ALICE, "Admin"),
        (json!({"role": "ROLE_MAIRE"}), ALICE, "Maire"),
        (json!({"role": "responsable"}), ALICE, "Responsable"),
        (json!({"role": "Visiteur"}), ADMIN, "Guest"),
        (json!({"role": ""}), MARIE, "Responsable"),
        (json!({"roles": ["admin"]}), MARIE, "Responsable"),
        (json!({}), ALICE, "User"),
    ];
    for (claims, core_agent, role) in cases {
        let server = upstream(core_agent, vec![]).await;
        let authorization = format!("Bearer {}", token_with(ALICE.id, &claims));
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, body) =
                send!(&service, "GET", "/projects-page", Some(authorization), None);
            assert_eq!(status, 200, "{claims} {body}");
            assert_eq!(body["access"]["role"], role, "{claims}");
        })
        .await;
        // One Core read at most per request: the profile and the role share it.
        assert_eq!(
            requests_to(&server, "GET", "/api/v1/user/me/").await.len(),
            1,
            "{claims}"
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_525_a_role_claim_never_reads_core_for_the_role() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/user/me/",
        ok(core_me_with(
            ADMIN,
            json!({"role": "Guest", "roles": ["Guest"]}),
        )),
    )
    .await;
    mount_directory(&server).await;
    mock_project_api(
        &server,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![task_view(2, json!({}))],
                &[ADMIN],
                json!({}),
            ),
        )],
    )
    .await;
    let authorization = format!("Bearer {}", token_with(ADMIN.id, &json!({"role": "admin"})));
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "GET",
            "/projects-page",
            Some(authorization.clone()),
            None
        );
        assert_eq!((status, &body["access"]["scope"]), (200, &json!("all")));
        let (status, _, _) = send!(
            &service,
            "GET",
            "/projects/project-1",
            Some(authorization),
            None
        );
        assert_eq!(status, 200);
    })
    .await;
    // The page reads the profile for the caller's name; the detail never reads Core.
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/user/me/").await.len(),
        1
    );
}

#[actix_web::test]
#[serial]
async fn maps_core_failures_on_the_roles_of_an_older_token_to_502() {
    let cases = [
        (text(500, "boom"), "Upstream service error"),
        (text(403, "forbidden"), "Upstream service error"),
        (
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/html")
                .set_body_string("<html>proxy</html>"),
            "The CORE_API answer is invalid.",
        ),
        (
            ok(json!(["not", "an", "object"])),
            "The CORE_API answer is invalid.",
        ),
    ];
    for (reply, message) in cases {
        let server = MockServer::start().await;
        on(&server, "GET", "/api/v1/user/me/", reply).await;
        mock_project_api(&server, vec![]).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, body) = send!(&service, "GET", "/projects-page", alice(), None);
            assert_eq!(status, 502);
            assert_eq!(
                body["error"],
                json!({"code": "BAD_GATEWAY", "message": message, "details": []})
            );
        })
        .await;
        assert!(project_calls(&server).await.is_empty());
    }
}

#[actix_web::test]
#[serial]
async fn relays_a_core_401_and_answers_502_for_an_unreachable_core() {
    let server = MockServer::start().await;
    on(
        &server,
        "GET",
        "/api/v1/user/me/",
        text(401, "Token expiré"),
    )
    .await;
    mock_project_api(&server, vec![]).await;
    on(&server, "GET", "/api/v1/projects/", text(500, "database")).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects-page", alice(), None);
        assert_eq!(status, 401);
        assert_eq!(
            body["error"],
            json!({"code": "UNAUTHORIZED", "message": "Authentication required", "details": []})
        );
        // With a role claim the page still reads the profile: Core's 401 wins over the failed page read.
        let (status, _, _) = send!(
            &service,
            "GET",
            "/projects-page",
            Some(role_bearer(ADMIN)),
            None
        );
        assert_eq!(status, 401);
    })
    .await;
    with_env(Some("http://127.0.0.1:9"), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects-page", alice(), None);
        assert_eq!(status, 502);
        assert_eq!(
            body["error"]["message"],
            "The CORE_API service is unavailable."
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1226_the_page_loads_without_the_profile_when_core_cannot_give_it() {
    for agent in [ADMIN, MARIE] {
        let server = MockServer::start().await;
        on(
            &server,
            "GET",
            "/api/v1/user/me/",
            ResponseTemplate::new(503).set_body_json(json!({"error": "down"})),
        )
        .await;
        mount_directory(&server).await;
        mock_project_api(&server, vec![]).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, body) = send!(
                &service,
                "GET",
                "/projects-page",
                Some(role_bearer(agent)),
                None
            );
            assert_eq!(status, 200, "{body}");
            assert_contract("GET", "/projects-page", status, &body);
            assert_eq!(body["access"]["role"], agent.role);
            assert!(body["access"].get("user").is_none());
            if agent.role == "Responsable" {
                assert_eq!(body["options"]["members"], json!([]));
            }
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn the_projects_page_builds_from_one_project_api_call() {
    let server = upstream(ADMIN, vec![]).await;
    let listed = list_item(
        1,
        json!({"name": "Rénovation de la médiathèque", "tasks_total": 2, "tasks_completed": 1, "priority": "High",
               "due_date": "2026-10-15T00:00:00Z", "members": [member(ALICE, "contributor"), member(MARIE, "contributor")],
               "members_total": 2}),
    );
    let mut page = projects_result(&[listed], 41);
    page["summary"] = json!({"by_status": {"todo": 2, "active": 30, "review": 3, "suspended": 6, "completed": 4, "other": 1},
                             "by_priority": {"low": 5, "medium": 10, "high": 26}});
    on(&server, "GET", "/api/v1/projects/", ok(page)).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "GET",
            "/projects-page?q=%20m%C3%A9diath%C3%A8que%20&status=in-progress&priority=high&dueBefore=2026-12-31&limit=10&page=3&view=table",
            admin(),
            None
        );
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects-page", status, &body);
        let project = &body["projects"][0];
        assert_eq!(project["id"], "project-1");
        assert_eq!(project["status"], "in-progress");
        assert_eq!(project["priority"], "high");
        assert_eq!(project["progress"], 50);
        assert_eq!(project["dueDate"], "2026-10-15T00:00:00Z");
        assert_eq!(project["responsible"], json!({"id": "user-2", "name": "Alice Martin", "avatarUrl": null}));
        assert_eq!(project["tasks"], json!({"total": 2, "completed": 1, "active": 1, "archived": 1}));
        assert_eq!(
            project["permissions"],
            json!({"canView": true, "canEdit": true, "canDuplicate": true, "canDelete": true, "canCreateTask": true,
                   "canAssignMembers": true, "canClose": true, "canReopen": false})
        );
        assert_eq!(
            body["summary"],
            json!({"totalProjects": 41,
                   "projectsByStatus": {"todo": 3, "in-progress": 30, "review": 3, "on-hold": 6, "done": 4},
                   "projectsByPriority": {"high": 26, "medium": 10, "low": 5}})
        );
        let columns: Vec<Value> = body["kanban"]["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| json!([column["status"], column["count"], column["projectIds"]]))
            .collect();
        assert_eq!(
            columns,
            [json!(["todo", 3, []]), json!(["in-progress", 30, ["project-1"]]), json!(["review", 3, []]),
             json!(["on-hold", 6, []]), json!(["done", 4, []])]
        );
        assert_eq!(body["pagination"], json!({"page": 3, "limit": 10, "total": 41, "hasNextPage": true}));
        let members: Vec<&Value> = body["options"]["members"].as_array().unwrap().iter().map(|m| &m["value"]).collect();
        assert_eq!(members, [&json!("user-1"), &json!("user-2"), &json!("user-3")]);
    })
    .await;
    let call = &requests_to(&server, "GET", "/api/v1/projects/").await[0];
    let query: std::collections::BTreeMap<String, String> =
        call.url.query_pairs().into_owned().collect();
    assert_eq!(
        serde_json::to_value(query).unwrap(),
        json!({"limit": "10", "offset": "20", "search": "médiathèque", "status": "Active", "priority": "High",
               "due_before": "2026-12-31T00:00:00.000Z"})
    );
    assert!(project_calls(&server)
        .await
        .iter()
        .all(|call| call == "GET /api/v1/projects/"));
}

#[actix_web::test]
#[serial]
async fn the_projects_page_sends_each_status_filter_as_project_api_s() {
    for (status, expected) in [
        ("todo", "Todo"),
        ("review", "Review"),
        ("on-hold", "Suspended"),
        ("done", "Completed"),
    ] {
        let server = upstream(ADMIN, vec![]).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (code, _, _) = send!(
                &service,
                "GET",
                format!("/projects-page?status={status}&priority=all"),
                admin(),
                None
            );
            assert_eq!(code, 200);
        })
        .await;
        let call = &requests_to(&server, "GET", "/api/v1/projects/").await[0];
        let query: Vec<(String, String)> = call.url.query_pairs().into_owned().collect();
        assert_eq!(
            query,
            [
                ("limit".into(), "10".into()),
                ("offset".into(), "0".into()),
                ("status".into(), expected.into())
            ]
        );
    }
}

#[actix_web::test]
#[serial]
async fn the_projects_page_maps_a_project_without_task_or_member() {
    let server = upstream(ADMIN, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/projects/",
        ok(projects_result(
            &[list_item(4, json!({"name": "Vide", "status": "Error"}))],
            1,
        )),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects-page", admin(), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/projects-page", status, &body);
        let project = &body["projects"][0];
        assert_eq!(
            (
                &project["status"],
                &project["priority"],
                &project["progress"]
            ),
            (&json!("todo"), &json!("medium"), &json!(0))
        );
        assert_eq!(
            project["responsible"],
            json!({"id": "project-4", "name": "Vide", "avatarUrl": null})
        );
        assert_eq!(project["assignees"], json!([project["responsible"]]));
        assert!(project["dueDate"]
            .as_str()
            .is_some_and(|date| date.ends_with('Z')));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_536_the_projects_page_refuses_out_of_bounds_pages() {
    let server = upstream(ADMIN, vec![]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (query, field) in [
            ("page=0", "page"),
            ("page=-1", "page"),
            ("page=1.5", "page"),
            ("page=abc", "page"),
            ("page=10001", "page"),
            ("page=1e12", "page"),
            ("limit=0", "limit"),
            ("limit=-5", "limit"),
            ("limit=2.5", "limit"),
            ("limit=501", "limit"),
            ("limit=1e9", "limit"),
        ] {
            let (status, _, body) = send!(
                &service,
                "GET",
                format!("/projects-page?{query}"),
                admin(),
                None
            );
            assert_eq!(status, 400, "{query}");
            assert_contract("GET", "/projects-page", status, &body);
            let paths: Vec<String> = details(&body).into_iter().map(|(path, _)| path).collect();
            assert_eq!(paths, [format!("query.{field}")], "{query}");
        }
        let (status, _, _) = send!(
            &service,
            "GET",
            format!("/projects-page?q={}", "a".repeat(256)),
            admin(),
            None
        );
        assert_eq!(status, 400);
    })
    .await;
    assert!(project_calls(&server).await.is_empty());
    for (query, offset, limit) in [
        ("page=1&limit=1", "0", "1"),
        ("page=10000&limit=500", "4999500", "500"),
    ] {
        let server = upstream(ADMIN, vec![]).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, _) = send!(
                &service,
                "GET",
                format!("/projects-page?{query}"),
                admin(),
                None
            );
            assert_eq!(status, 200);
        })
        .await;
        let call = &requests_to(&server, "GET", "/api/v1/projects/").await[0];
        assert_eq!(query_param(call, "offset").as_deref(), Some(offset));
        assert_eq!(query_param(call, "limit").as_deref(), Some(limit));
    }
}

#[actix_web::test]
#[serial]
async fn mair_536_maps_a_core_failure_on_the_directory_without_its_body() {
    for (core_status, status) in [(500, 502), (503, 502), (401, 401)] {
        let server = upstream(ADMIN, vec![]).await;
        on(
            &server,
            "GET",
            "/api/v1/user/",
            text(core_status, "Database error users"),
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (code, _, body) = send!(&service, "GET", "/projects-page", admin(), None);
            assert_eq!(code, status);
            assert_contract("GET", "/projects-page", code, &body);
            assert!(!body.to_string().contains("Database error"));
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn the_detail_shows_an_employee_only_their_tasks() {
    let bundles = vec![(
        1,
        bundle(
            projet_view(1, json!({})),
            vec![
                task_view(1, json!({"assigned_to": MARIE.id})),
                task_view(2, json!({"assigned_to": ALICE.id, "status": "InProgress"})),
            ],
            &[ALICE, MARIE],
            json!({}),
        ),
    )];
    let server = upstream(ALICE, bundles).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", alice(), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}", status, &body);
        assert_eq!(body["project"]["permissions"]["canEdit"], false);
        let tasks = body["taskItems"].as_array().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!((&tasks[0]["id"], &tasks[0]["status"]), (&json!("task-2"), &json!("in-progress")));
        assert_eq!(
            tasks[0]["permissions"],
            json!({"canView": true, "canEdit": false, "canDelete": false, "canUpdateStatus": true, "canComment": true})
        );
        let (status, _, body) = send!(&service, "GET", "/projects/project-9", alice(), None);
        assert_eq!((status, &body["error"]["code"]), (404, &json!("NOT_FOUND")));
        assert_contract("GET", "/projects/{projectId}", status, &body);
        let (status, _, body) = send!(&service, "GET", "/projects/9", alice(), None);
        assert_eq!(status, 400);
        assert_eq!(details(&body)[0].0, "params.projectId");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_502_the_detail_counts_the_archived_tasks_as_done() {
    let bundles = vec![(
        1,
        bundle(
            projet_view(1, json!({})),
            vec![task_view(1, json!({"status": "InProgress"}))],
            &[ADMIN],
            json!({"tasks_archived": 3}),
        ),
    )];
    let server = upstream(ADMIN, bundles).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/projects/{projectId}", status, &body);
        assert_eq!(body["project"]["progress"], 75);
        assert_eq!(
            body["project"]["tasks"],
            json!({"total": 4, "completed": 3, "active": 1, "archived": 3})
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_detail_reads_every_task_page_and_every_member() {
    let server = upstream(ADMIN, vec![]).await;
    let tasks: Vec<Value> = (1..=5).map(|id| task_view(id, json!({}))).collect();
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/1/"))
        .respond_with(move |request: &wiremock::Request| {
            let offset: usize = query_param(request, "offset")
                .and_then(|o| o.parse().ok())
                .unwrap_or(0);
            let page: Vec<Value> = tasks.iter().skip(offset).take(2).cloned().collect();
            ok(bundle(
                projet_view(1, json!({})),
                page,
                &[ADMIN],
                json!({"tasks_total": 5, "users_total": 3}),
            ))
        })
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/1/users/"))
        .respond_with(|request: &wiremock::Request| {
            let offset: usize = query_param(request, "offset")
                .and_then(|o| o.parse().ok())
                .unwrap_or(0);
            let users: Vec<Value> = [ADMIN, ALICE, MARIE]
                .iter()
                .skip(offset)
                .take(2)
                .map(|a| member(*a, "contributor"))
                .collect();
            ok(json!({"users": users, "total": 3}))
        })
        .with_priority(1)
        .mount(&server)
        .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}", status, &body);
        let ids: Vec<&Value> = body["taskItems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| &task["id"])
            .collect();
        assert_eq!(
            ids,
            ["task-1", "task-2", "task-3", "task-4", "task-5"]
                .map(|id| json!(id))
                .iter()
                .collect::<Vec<_>>()
        );
        assert_eq!(body["project"]["members"].as_array().map(Vec::len), Some(3));
    })
    .await;
    let mut offsets: Vec<String> = requests_to(&server, "GET", "/api/v1/projects/1/")
        .await
        .iter()
        .map(|call| query_param(call, "offset").unwrap_or_default())
        .collect();
    offsets.sort();
    assert_eq!(offsets, ["0", "2", "4"]);
    let users: Vec<String> = requests_to(&server, "GET", "/api/v1/projects/1/users/")
        .await
        .iter()
        .map(|call| query_param(call, "offset").unwrap_or_default())
        .collect();
    assert_eq!(users, ["0", "2"]);
}

#[actix_web::test]
#[serial]
async fn mair_502_the_archived_tasks_are_paged_and_filtered_for_an_agent() {
    let archived = json!({"tasks": [
        task_view(7, json!({"status": "Completed", "archived_at": "2026-10-02T14:30:00Z", "assigned_to": ALICE.id})),
        task_view(8, json!({"status": "Completed", "archived_at": "2026-10-01T14:30:00Z", "assigned_to": MARIE.id})),
    ], "total": 45});
    for (agent, expected) in [(ADMIN, vec!["task-7", "task-8"]), (ALICE, vec!["task-7"])] {
        let server = upstream(
            agent,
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
        on(
            &server,
            "GET",
            "/api/v1/projects/1/archived-tasks/",
            ok(archived.clone()),
        )
        .await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (status, _, body) = send!(
                &service,
                "GET",
                "/projects/project-1/archived-tasks?page=2&limit=20",
                Some(older_bearer(agent)),
                None
            );
            assert_eq!(status, 200, "{body}");
            assert_contract("GET", "/projects/{projectId}/archived-tasks", status, &body);
            let ids: Vec<&str> = body["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected);
            assert_eq!(body["tasks"][0]["status"], "done");
            assert_eq!(
                body["pagination"],
                json!({"page": 2, "limit": 20, "total": 45, "hasNextPage": true})
            );
        })
        .await;
        let call = &requests_to(&server, "GET", "/api/v1/projects/1/archived-tasks/").await[0];
        assert_eq!(
            (query_param(call, "limit"), query_param(call, "offset")),
            (Some("20".into()), Some("20".into()))
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_502_the_archived_tasks_of_a_project_out_of_sight_or_badly_paged() {
    let server = upstream(ALICE, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/projects/9/archived-tasks/",
        text(404, "Not found."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "GET",
            "/projects/project-9/archived-tasks",
            alice(),
            None
        );
        assert_eq!(status, 404);
        assert_contract("GET", "/projects/{projectId}/archived-tasks", status, &body);
        for query in ["page=0", "limit=101", "limit=abc"] {
            let (status, _, _) = send!(
                &service,
                "GET",
                format!("/projects/project-1/archived-tasks?{query}"),
                alice(),
                None
            );
            assert_eq!(status, 400, "{query}");
        }
    })
    .await;
    assert!(
        requests_to(&server, "GET", "/api/v1/projects/1/archived-tasks/")
            .await
            .is_empty()
    );
}

/// Comments in the order Project API pages them (`comments_order=latest`): most recent first.
async fn mount_collaboration(server: &MockServer, comments: usize, history: usize) {
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/1/tasks/2/collaboration"))
        .respond_with(move |request: &wiremock::Request| {
            let limit: usize = query_param(request, "limit").and_then(|v| v.parse().ok()).unwrap_or(100);
            let offset: usize = query_param(request, "offset").and_then(|v| v.parse().ok()).unwrap_or(0);
            let latest: Vec<Value> = (1..=comments)
                .rev()
                .map(|i| json!({"id": format!("comment-{i}"), "message": "Devis reçu.", "author": {"id": "user-2", "name": "Alice Martin"}, "createdAt": "2026-09-01T08:00:00.000Z"}))
                .collect();
            let entries: Vec<Value> = (1..=history)
                .rev()
                .map(|i| json!({"id": format!("history-{i}"), "action": "task_updated", "label": "Tâche modifiée.", "author": {"id": "user-1", "name": "Admin Mairie"}, "createdAt": "2026-09-16T08:00:00.000Z"}))
                .collect();
            ok(json!({
                "comments": latest.iter().skip(offset).take(limit).collect::<Vec<_>>(), "comments_total": comments,
                "history": entries.iter().skip(offset).take(limit).collect::<Vec<_>>(), "history_total": history,
            }))
        })
        .with_priority(1)
        .mount(server)
        .await;
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect()
}

#[actix_web::test]
#[serial]
async fn mair_502_the_collaboration_pages_back_in_time() {
    let server = upstream(
        ADMIN,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![task_view(2, json!({}))],
                &[ADMIN],
                json!({}),
            ),
        )],
    )
    .await;
    mount_collaboration(&server, 5, 4).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1/tasks/task-2/collaboration?limit=2", admin(), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}/tasks/{taskId}/collaboration", status, &body);
        assert_eq!(ids(&body["comments"]), ["comment-4", "comment-5"]);
        assert_eq!(ids(&body["history"]), ["history-4", "history-3"]);
        assert_eq!(body["pagination"], json!({"page": 1, "limit": 2, "commentsTotal": 5, "historyTotal": 4, "hasNextPage": true}));
        let (_, _, body) = send!(&service, "GET", "/projects/project-1/tasks/task-2/collaboration?limit=2&page=3", admin(), None);
        assert_eq!(ids(&body["comments"]), ["comment-1"]);
        assert_eq!(ids(&body["history"]), Vec::<&str>::new());
        assert_eq!(body["pagination"]["hasNextPage"], false);
        for query in ["page=0", "limit=0", "limit=101"] {
            let (status, _, _) = send!(&service, "GET", format!("/projects/project-1/tasks/task-2/collaboration?{query}"), admin(), None);
            assert_eq!(status, 400);
        }
    })
    .await;
    let calls = requests_to(&server, "GET", "/api/v1/projects/1/tasks/2/collaboration").await;
    assert_eq!(calls.len(), 2);
    let query: Vec<(String, String)> = calls[0].url.query_pairs().into_owned().collect();
    assert_eq!(
        query,
        [
            ("limit".into(), "2".into()),
            ("offset".into(), "0".into()),
            ("comments_order".into(), "latest".into())
        ]
    );
}

#[actix_web::test]
#[serial]
async fn maps_project_api_failures_of_a_read() {
    let cases: Vec<(ResponseTemplate, u16, &str)> = vec![
        (
            text(500, "An error occurred while accessing the database."),
            502,
            "Upstream service error",
        ),
        (
            text(403, "Project API internals"),
            502,
            "Upstream service error",
        ),
        (
            text(404, "Project API internals"),
            502,
            "Upstream service error",
        ),
        (
            text(409, "Project API internals"),
            502,
            "Upstream service error",
        ),
        (
            text(501, "Project API internals"),
            502,
            "Upstream service error",
        ),
        (
            text(429, "Too many requests").insert_header("retry-after", "30"),
            429,
            "",
        ),
    ];
    for (reply, status, message) in cases {
        let server = upstream(ADMIN, vec![]).await;
        on(&server, "GET", "/api/v1/projects/", reply).await;
        with_env(Some(&server.uri()), async {
            let service = init_service(app()).await;
            let (code, headers, body) = send!(&service, "GET", "/projects-page", admin(), None);
            assert_eq!(code, status);
            assert_contract("GET", "/projects-page", code, &body);
            if status == 429 {
                assert_eq!(headers.get("retry-after").unwrap(), "30");
                assert_eq!(body["error"]["code"], "TOO_MANY_REQUESTS");
            } else {
                assert_eq!(
                    body,
                    json!({"error": {"code": "BAD_GATEWAY", "message": message, "details": []}})
                );
            }
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn retries_an_idempotent_read_once_after_a_transient_failure() {
    let server = upstream(ADMIN, vec![]).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/"))
        .respond_with(text(503, "busy"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, _) = send!(&service, "GET", "/projects-page", admin(), None);
        assert_eq!(status, 200);
    })
    .await;
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/projects/").await.len(),
        2
    );
}

#[actix_web::test]
#[serial]
async fn answers_a_generic_500_for_an_answer_the_mapping_cannot_read() {
    let server = upstream(ADMIN, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/projects/1/",
        ok(json!({"project": null, "tasks": null, "users": null})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", admin(), None);
        assert_eq!(status, 500);
        assert_contract("GET", "/projects/{projectId}", status, &body);
        assert_eq!(body, json!({"error": {"code": "INTERNAL_ERROR", "message": "Internal server error", "details": []}}));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn answers_503_when_project_api_is_not_configured() {
    let server = upstream(ADMIN, vec![]).await;
    let mut vars = support::env(Some(&server.uri()));
    for var in &mut vars {
        if var.0 == "PROJECT_API_URL" {
            var.1 = None;
        }
    }
    temp_env::async_with_vars(vars, async {
        let service = init_service(app()).await;
        for (verb, uri, template) in [
            ("GET", "/projects-page", "/projects-page"),
            ("GET", "/project-templates", "/project-templates"),
            ("DELETE", "/projects/project-1", "/projects/{projectId}"),
        ] {
            let (status, _, body) = send!(&service, verb, uri, Some(role_bearer(ADMIN)), None);
            assert_eq!(status, 503, "{verb} {uri}");
            assert_contract(verb, template, status, &body);
            assert_eq!(
                body["error"]["message"],
                "The PROJECT_API service is not configured."
            );
        }
    })
    .await;
}
