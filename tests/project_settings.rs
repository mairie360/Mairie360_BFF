//! Project module: statuses of a project, templates, groups, members and milestones.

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

fn simple(id: i64, users: &[Agent]) -> (i64, Value) {
    (
        id,
        bundle(projet_view(id, json!({})), vec![], users, json!({})),
    )
}

async fn writes(server: &MockServer) -> Vec<String> {
    calls(server)
        .await
        .into_iter()
        .filter(|call| !call.starts_with("GET"))
        .collect()
}

fn status_view(id: i64, name: &str, category: &str, position: i64, task_count: i64) -> Value {
    json!({"id": id, "name": name, "color": "#64748B", "category": category, "position": position, "task_count": task_count})
}

fn template(id: i64, overrides: Value) -> Value {
    let mut template = json!({
        "id": id, "name": format!("Modèle {id}"), "description": null, "is_default": false, "can_manage": false, "custom_fields": [],
        "statuses": [
            {"name": "Terminé", "color": "#16A34A", "category": "Completed", "position": 2},
            {"name": "À faire", "color": "#64748B", "category": "Todo", "position": 0},
            {"name": "En cours", "color": "#2563EB", "category": "InProgress", "position": 1},
        ],
    });
    for (key, value) in overrides.as_object().unwrap() {
        template[key] = value.clone();
    }
    template
}

async fn mock_statuses(agent: Agent) -> MockServer {
    let task = task_view(
        5,
        json!({"status_id": 33, "status_name": "À valider", "status": "InProgress"}),
    );
    let server = upstream(
        agent,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![task],
                &[ADMIN, ALICE],
                json!({}),
            ),
        )],
    )
    .await;
    let statuses = json!({"statuses": [
        status_view(32, "Terminé", "Completed", 3, 5), status_view(30, "À faire", "Todo", 0, 2),
        status_view(31, "En cours", "InProgress", 1, 1), status_view(33, "À valider", "InProgress", 2, 0),
    ]});
    on_at(
        &server,
        "GET",
        "/api/v1/projects/1/statuses/",
        ok(statuses),
        5,
    )
    .await;
    on_at(
        &server,
        "POST",
        "/api/v1/projects/1/statuses/",
        ok(json!({"status_id": 34})),
        5,
    )
    .await;
    for id in [30, 33] {
        on_at(
            &server,
            "PATCH",
            &format!("/api/v1/projects/1/statuses/{id}/"),
            ResponseTemplate::new(204),
            5,
        )
        .await;
        on_at(
            &server,
            "DELETE",
            &format!("/api/v1/projects/1/statuses/{id}/"),
            ResponseTemplate::new(204),
            5,
        )
        .await;
    }
    on_at(&server, "GET", "/api/v1/project-templates/", ok(json!({"templates": [template(1, json!({"name": "Simple", "is_default": true})), template(2, json!({}))]})), 5).await;
    for id in [1, 2, 7] {
        on_at(
            &server,
            "GET",
            &format!("/api/v1/project-templates/{id}/"),
            ok(template(id, json!({}))),
            5,
        )
        .await;
        on_at(
            &server,
            "PATCH",
            &format!("/api/v1/project-templates/{id}/"),
            ResponseTemplate::new(204),
            5,
        )
        .await;
        on_at(
            &server,
            "DELETE",
            &format!("/api/v1/project-templates/{id}/"),
            ResponseTemplate::new(204),
            5,
        )
        .await;
    }
    on_at(
        &server,
        "POST",
        "/api/v1/project-templates/",
        ok(json!({"template_id": 7})),
        5,
    )
    .await;
    server
}

#[actix_web::test]
#[serial]
async fn mair_566_lists_the_statuses_by_position() {
    let server = mock_statuses(ALICE).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "GET",
            "/projects/project-1/statuses",
            bearer_of(ALICE),
            None
        );
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}/statuses", status, &body);
        let rows: Vec<Value> = body["statuses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|status| {
                json!([
                    status["id"],
                    status["name"],
                    status["category"],
                    status["taskCount"]
                ])
            })
            .collect();
        assert_eq!(
            rows,
            [
                json!(["status-30", "À faire", "todo", 2]),
                json!(["status-31", "En cours", "in-progress", 1]),
                json!(["status-33", "À valider", "in-progress", 0]),
                json!(["status-32", "Terminé", "done", 5])
            ]
        );
        let (status, _, _) = send!(
            &service,
            "GET",
            "/projects/project-9/statuses",
            bearer_of(ALICE),
            None
        );
        assert_eq!(status, 404);
    })
    .await;
    assert_eq!(
        requests_to(&server, "GET", "/api/v1/projects/1/statuses/")
            .await
            .len(),
        1
    );
    assert!(requests_to(&server, "GET", "/api/v1/projects/9/statuses/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_566_a_manager_adds_renames_and_deletes_statuses() {
    let server = mock_statuses(ADMIN).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (created, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/statuses",
            bearer_of(ADMIN),
            Some(json!({"name": "À valider", "color": "#D97706", "category": "in-progress", "position": 2}))
        );
        assert_eq!(created, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/statuses", created, &body);
        assert_eq!(body["statuses"].as_array().map(Vec::len), Some(4));
        let (renamed, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/statuses/status-33",
            bearer_of(ADMIN),
            Some(json!({"name": "Relecture", "category": "done"}))
        );
        assert_eq!(renamed, 200, "{body}");
        assert_contract("PATCH", "/projects/{projectId}/statuses/{statusId}", renamed, &body);
        let (deleted, _, body) = send!(&service, "DELETE", "/projects/project-1/statuses/status-33?moveTo=status-31", bearer_of(ADMIN), None);
        assert_eq!(deleted, 200, "{body}");
        assert_contract("DELETE", "/projects/{projectId}/statuses/{statusId}", deleted, &body);
        for (verb, uri, body) in [
            ("POST", "/projects/project-1/statuses", Some(json!({"name": "X", "category": "review"}))),
            ("POST", "/projects/project-1/statuses", Some(json!({"name": "X", "category": "todo", "color": "red"}))),
            ("POST", "/projects/project-1/statuses", Some(json!({"name": "<b>X</b>", "category": "todo"}))),
            ("PATCH", "/projects/project-1/statuses/status-30", Some(json!({"unknown": true}))),
            ("DELETE", "/projects/project-1/statuses/status-30?moveTo=31", None),
            ("PATCH", "/projects/project-1/tasks/task-5/status", Some(json!({"statusId": "33"}))),
        ] {
            let (status, _, answer) = send!(&service, verb, uri, bearer_of(ADMIN), body);
            assert_eq!(status, 400, "{verb} {uri} {answer}");
        }
        let (status, _, _) = send!(&service, "PATCH", "/projects/project-1/statuses/30", bearer_of(ADMIN), Some(json!({"name": "Y"})));
        assert_eq!(status, 404, "a malformed status id is an unknown status");
    })
    .await;
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/1/statuses/").await[0]),
        json!({"name": "À valider", "color": "#D97706", "category": "InProgress", "position": 2})
    );
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/projects/1/statuses/33/").await[0]),
        json!({"name": "Relecture", "category": "Completed"})
    );
    let deletion = &requests_to(&server, "DELETE", "/api/v1/projects/1/statuses/33/").await[0];
    assert_eq!(query_param(deletion, "move_to").as_deref(), Some("31"));
    assert_eq!(writes(&server).await.len(), 3);
}

#[actix_web::test]
#[serial]
async fn mair_566_a_user_who_cannot_manage_the_project_changes_no_status() {
    let server = mock_statuses(ALICE).await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/statuses/31/",
        text(409, "The status holds tasks."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        for (verb, uri, body) in [
            (
                "POST",
                "/projects/project-1/statuses",
                Some(json!({"name": "X", "category": "todo"})),
            ),
            (
                "PATCH",
                "/projects/project-1/statuses/status-30",
                Some(json!({"name": "Y"})),
            ),
            ("DELETE", "/projects/project-1/statuses/status-30", None),
        ] {
            let (status, _, _) = send!(&service, verb, uri, bearer_of(ALICE), body);
            assert_eq!(status, 403, "{verb} {uri}");
        }
    })
    .await;
    assert!(writes(&server).await.is_empty());
    let server = mock_statuses(ADMIN).await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/statuses/30/",
        text(409, "The status holds tasks: give `move_to`."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "DELETE",
            "/projects/project-1/statuses/status-30",
            bearer_of(ADMIN),
            None
        );
        assert_eq!(status, 409);
        assert_contract(
            "DELETE",
            "/projects/{projectId}/statuses/{statusId}",
            status,
            &body,
        );
        assert!(!body.to_string().contains("move_to"));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_566_a_task_is_created_in_moved_to_and_shown_with_a_status_of_its_project() {
    let server = mock_statuses(ADMIN).await;
    on(
        &server,
        "POST",
        "/api/v1/projects/1/tasks/",
        ok(json!({"task_id": 5, "name": "Relire", "description": ""})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (created, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/tasks",
            bearer_of(ADMIN),
            Some(json!({"title": "Relire", "status": "in-progress", "statusId": "status-33", "priority": "medium",
                        "responsibleId": "", "assigneeIds": [], "labels": [], "dueDate": "2030-07-14"}))
        );
        assert_eq!(created, 201, "{body}");
        let (moved, _, body) = send!(&service, "PATCH", "/projects/project-1/tasks/task-5/status", bearer_of(ADMIN), Some(json!({"statusId": "status-33"})));
        assert_eq!(moved, 200);
        assert_contract("PATCH", "/projects/{projectId}/tasks/{taskId}/status", moved, &body);
        assert_eq!((&body["status"], &body["statusId"], &body["statusName"]), (&json!("in-progress"), &json!("status-33"), &json!("À valider")));
        let (by_category, _, _) = send!(&service, "PATCH", "/projects/project-1/tasks/task-5/status", bearer_of(ADMIN), Some(json!({"status": "done"})));
        assert_eq!(by_category, 200);
    })
    .await;
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/1/tasks/").await[0])["status_id"],
        33
    );
    let patches: Vec<Value> = requests_to(&server, "PATCH", "/api/v1/projects/1/tasks/5/")
        .await
        .iter()
        .map(body_of)
        .collect();
    assert_eq!(
        patches,
        [json!({"status_id": 33}), json!({"status": "Completed"})]
    );
}

#[actix_web::test]
#[serial]
async fn mair_566_templates_are_listed_and_managed_by_the_responsable_and_admin_roles() {
    let server = mock_statuses(ALICE).await;
    let created = json!({"name": "Atelier", "statuses": [{"name": "Idée", "category": "todo"}, {"name": "Fait", "category": "done"}]});
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/project-templates", bearer_of(ALICE), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/project-templates", status, &body);
        assert_eq!(
            body["templates"][0],
            json!({"id": "template-1", "name": "Simple", "description": null, "isDefault": true, "canManage": false, "customFields": [],
                   "statuses": [{"name": "À faire", "color": "#64748B", "category": "todo", "position": 0},
                                {"name": "En cours", "color": "#2563EB", "category": "in-progress", "position": 1},
                                {"name": "Terminé", "color": "#16A34A", "category": "done", "position": 2}]})
        );
        for (verb, uri, body) in [
            ("POST", "/project-templates", Some(created.clone())),
            ("PATCH", "/project-templates/template-2", Some(json!({"name": "Autre"}))),
            ("DELETE", "/project-templates/template-2", None),
        ] {
            let (status, _, _) = send!(&service, verb, uri, Some(role_bearer(ALICE)), body);
            assert_eq!(status, 403, "{verb} {uri}");
        }
        let (status, _, body) = send!(&service, "POST", "/project-templates", Some(role_bearer(MARIE)), Some(created.clone()));
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/project-templates", status, &body);
        assert_eq!(body["id"], "template-7");
        let (status, _, body) = send!(&service, "PATCH", "/project-templates/template-2", Some(role_bearer(MARIE)), Some(json!({"name": "Autre"})));
        assert_eq!(status, 200, "{body}");
        assert_contract("PATCH", "/project-templates/{templateId}", status, &body);
        let (status, _, _) = send!(&service, "DELETE", "/project-templates/template-2", Some(role_bearer(ADMIN)), None);
        assert_eq!(status, 204);
        let (status, _, _) = send!(&service, "DELETE", "/project-templates/2", Some(role_bearer(ADMIN)), None);
        assert_eq!(status, 404);
    })
    .await;
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/project-templates/").await[0]),
        json!({"name": "Atelier", "description": null, "custom_fields": [],
               "statuses": [{"name": "Idée", "category": "Todo"}, {"name": "Fait", "category": "Completed"}]})
    );
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/project-templates/2/").await[0]),
        json!({"name": "Autre"})
    );
}

#[actix_web::test]
#[serial]
async fn mair_691_template_rights_and_relayed_refusals() {
    let server = mock_statuses(MARIE).await;
    on(
        &server,
        "GET",
        "/api/v1/project-templates/",
        ok(json!({"templates": [template(1, json!({"is_default": true})), template(2, json!({"can_manage": true})), template(3, json!({}))]})),
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/project-templates/3/",
        text(403, "Forbidden."),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/project-templates/3/",
        text(403, "Forbidden."),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/project-templates/1/",
        text(409, "The default template cannot be deleted."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (_, _, body) = send!(
            &service,
            "GET",
            "/project-templates",
            bearer_of(MARIE),
            None
        );
        let rights: Vec<Value> = body["templates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| json!([t["id"], t["canManage"]]))
            .collect();
        assert_eq!(
            rights,
            [
                json!(["template-1", false]),
                json!(["template-2", true]),
                json!(["template-3", false])
            ]
        );
        let (updated, _, body) = send!(
            &service,
            "PATCH",
            "/project-templates/template-3",
            bearer_of(MARIE),
            Some(json!({"name": "Autre"}))
        );
        assert_eq!(updated, 403);
        assert_contract("PATCH", "/project-templates/{templateId}", updated, &body);
        let (deleted, _, _) = send!(
            &service,
            "DELETE",
            "/project-templates/template-3",
            bearer_of(MARIE),
            None
        );
        assert_eq!(deleted, 403);
        let (default, _, body) = send!(
            &service,
            "DELETE",
            "/project-templates/template-1",
            bearer_of(MARIE),
            None
        );
        assert_eq!(default, 409);
        assert_contract("DELETE", "/project-templates/{templateId}", default, &body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_683_the_groups_and_the_projects_without_group() {
    let server = upstream(ADMIN, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/project-groups/",
        ok(json!({"groups": [{"id": 5, "name": "Green spaces"}, {"id": 3, "name": "Roads"}]})),
    )
    .await;
    on(
        &server,
        "GET",
        "/api/v1/project-groups/projects-without-group/",
        ok(json!({"projects": [{"id": 9, "name": "LED street lighting", "created_at": "2026-03-03T09:12:00+00:00"}, {"id": 4, "name": "Gymnasium", "created_at": null}]})),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/project-groups", bearer_of(ADMIN), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/project-groups", status, &body);
        assert_eq!(body, json!({"groups": [{"id": "group-5", "name": "Green spaces"}, {"id": "group-3", "name": "Roads"}]}));
        let (status, _, body) = send!(&service, "GET", "/project-groups/projects-without-group", bearer_of(ADMIN), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/project-groups/projects-without-group", status, &body);
        assert_eq!(
            body,
            json!({"projects": [{"id": "project-9", "title": "LED street lighting", "createdAt": "2026-03-03T09:12:00+00:00"},
                                {"id": "project-4", "title": "Gymnasium", "createdAt": null}]})
        );
    })
    .await;
    let server = upstream(MARIE, vec![]).await;
    on(
        &server,
        "GET",
        "/api/v1/project-groups/projects-without-group/",
        text(403, "Forbidden."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "GET",
            "/project-groups/projects-without-group",
            bearer_of(MARIE),
            None
        );
        assert_eq!(status, 403);
        assert_contract(
            "GET",
            "/project-groups/projects-without-group",
            status,
            &body,
        );
    })
    .await;
    assert_eq!(
        requests_to(
            &server,
            "GET",
            "/api/v1/project-groups/projects-without-group/"
        )
        .await
        .len(),
        1
    );
}

#[actix_web::test]
#[serial]
async fn mair_683_the_group_of_a_created_updated_or_duplicated_project() {
    let source = bundle(
        projet_view(1, json!({"group": {"id": 4, "name": "Administration"}})),
        vec![],
        &[MARIE],
        json!({}),
    );
    let orphan = bundle(projet_view(2, json!({})), vec![], &[MARIE], json!({}));
    let outside = bundle(
        projet_view(3, json!({"group": {"id": 8, "name": "Elsewhere"}})),
        vec![],
        &[MARIE],
        json!({}),
    );
    let server = upstream(
        MARIE,
        vec![(1, source), (2, orphan), (3, outside), simple(12, &[MARIE])],
    )
    .await;
    let create = json!({"title": "Réfection de la place", "description": "Travaux 2027", "status": "todo", "priority": "medium",
                        "responsibleId": "user-2", "assigneeIds": [], "labels": [], "dueDate": "2027-06-30T00:00:00Z"});
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(MARIE),
            Some(create.clone())
        );
        assert_eq!(status, 400, "a project without a group");
        assert!(details(&body)
            .iter()
            .any(|(path, _)| path == "body.groupId"));
        let mut malformed = create.clone();
        malformed["groupId"] = json!("3");
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects",
            bearer_of(MARIE),
            Some(malformed)
        );
        assert_eq!(status, 400);
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"groupId": null}))
        );
        assert_eq!(status, 400, "{body}");
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"groupId": "group-9", "assigneeIds": []}))
        );
        assert_eq!(status, 404, "a group the caller may not link");
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"groupId": "group-5"}))
        );
        assert_eq!(status, 200, "{body}");
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-2/duplicate",
            bearer_of(MARIE),
            Some(json!({}))
        );
        assert_eq!(status, 400, "{body}");
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects/project-3/duplicate",
            bearer_of(MARIE),
            Some(json!({}))
        );
        assert_eq!(status, 403);
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/duplicate",
            bearer_of(MARIE),
            Some(json!({}))
        );
        assert_eq!(status, 201, "{body}");
    })
    .await;
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/projects/1/").await[0]),
        json!({"group_id": 5})
    );
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/").await[0])["group_id"],
        4
    );
    assert!(requests_to(&server, "POST", "/api/v1/projects/1/users/")
        .await
        .is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_683_a_project_moved_out_of_sight_answers_204() {
    let server = upstream(MARIE, vec![simple(1, &[MARIE])]).await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/v1/projects/1/"))
        .respond_with(text(404, "Unknown project."))
        .with_priority(2)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/v1/projects/1/"))
        .respond_with(ok(bundle(
            projet_view(1, json!({})),
            vec![],
            &[MARIE],
            json!({}),
        )))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(MARIE),
            Some(json!({"groupId": "group-3"}))
        );
        assert_eq!(status, 204);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1088_member_routes() {
    let server = upstream(
        ADMIN,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![],
                &[ADMIN, ALICE],
                json!({"users": [member(ADMIN, "contributor"), member(ALICE, "manager")]}),
            ),
        )],
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/users/9/",
        text(404, "Not a member."),
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/users/8/",
        text(409, "The owner keeps the manager role."),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/users/1/",
        text(409, "The owner cannot be removed."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/members",
            bearer_of(ADMIN),
            Some(json!({"userId": "user-2", "role": "manager"}))
        );
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/members", status, &body);
        let roles: Vec<Value> = body["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| json!([m["id"], m["role"]]))
            .collect();
        assert_eq!(
            roles,
            [
                json!(["user-1", "contributor"]),
                json!(["user-2", "manager"])
            ]
        );
        let (status, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/members",
            bearer_of(ADMIN),
            Some(json!({"userId": "user-3"}))
        );
        assert_eq!(status, 201);
        for (body, field) in [
            (json!({"userId": "user-2", "role": "owner"}), "body.role"),
            (json!({"userId": "project-2"}), "body.userId"),
        ] {
            let (status, _, answer) = send!(
                &service,
                "POST",
                "/projects/project-1/members",
                bearer_of(ADMIN),
                Some(body)
            );
            assert_eq!(status, 400);
            assert!(
                details(&answer).iter().any(|(path, _)| path == field),
                "{answer}"
            );
        }
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1/members/user-2",
            bearer_of(ADMIN),
            Some(json!({"role": "reader"}))
        );
        assert_eq!(status, 200, "{body}");
        assert_contract(
            "PATCH",
            "/projects/{projectId}/members/{userId}",
            status,
            &body,
        );
        for (uri, expected, message) in [
            ("/projects/project-1/members/user-9", 404, "Not a member."),
            ("/projects/project-1/members/user-8", 409, "The owner keeps"),
        ] {
            let (status, _, body) = send!(
                &service,
                "PATCH",
                uri,
                bearer_of(ADMIN),
                Some(json!({"role": "reader"}))
            );
            assert_eq!(status, expected);
            assert_contract(
                "PATCH",
                "/projects/{projectId}/members/{userId}",
                status,
                &body,
            );
            assert!(!body.to_string().contains(message));
        }
        let (removed, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1/members/user-2",
            bearer_of(ADMIN),
            None
        );
        let (owner, _, body) = send!(
            &service,
            "DELETE",
            "/projects/project-1/members/user-1",
            bearer_of(ADMIN),
            None
        );
        assert_eq!([removed, owner], [204, 409]);
        assert_contract(
            "DELETE",
            "/projects/{projectId}/members/{userId}",
            owner,
            &body,
        );
    })
    .await;
    let added: Vec<Value> = requests_to(&server, "POST", "/api/v1/projects/1/users/")
        .await
        .iter()
        .map(body_of)
        .collect();
    assert_eq!(
        added,
        [
            json!({"user_id": 2, "role": "manager"}),
            json!({"user_id": 3})
        ]
    );
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/projects/1/users/2/").await[0]),
        json!({"role": "reader"})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1088_a_plain_member_or_a_responsable_outside_the_team_cannot_change_the_members() {
    let server = upstream(ALICE, vec![simple(1, &[ALICE, MARIE])]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (patched, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/members/user-2",
            bearer_of(ALICE),
            Some(json!({"role": "manager"}))
        );
        let (deleted, _, _) = send!(
            &service,
            "DELETE",
            "/projects/project-1/members/user-2",
            bearer_of(ALICE),
            None
        );
        let (malformed, _, body) = send!(
            &service,
            "DELETE",
            "/projects/project-1/members/task-2",
            bearer_of(ALICE),
            None
        );
        assert_eq!([patched, deleted, malformed], [403, 403, 400]);
        assert_contract(
            "DELETE",
            "/projects/{projectId}/members/{userId}",
            malformed,
            &body,
        );
        let (status, _, body) = send!(
            &service,
            "POST",
            "/projects/project-1/members",
            Some(role_bearer(MARIE)),
            Some(json!({"userId": "user-1"}))
        );
        assert_eq!(status, 403, "{body}");
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1086_milestones_of_a_project() {
    let vote = milestone_view(
        7,
        json!({"title": "Vote du conseil", "due_date": "2027-03-15"}),
    );
    let server = upstream(
        MARIE,
        vec![(
            1,
            bundle(
                projet_view(1, json!({})),
                vec![],
                &[MARIE],
                json!({"milestones": [vote.clone()], "milestones_total": 3}),
            ),
        )],
    )
    .await;
    on(&server, "GET", "/api/v1/projects/1/milestones/", ok(json!({"milestones": [vote.clone(), milestone_view(8, json!({"reached": true}))], "total": 5}))).await;
    on(
        &server,
        "POST",
        "/api/v1/projects/1/milestones/",
        ResponseTemplate::new(201).set_body_json(&vote),
    )
    .await;
    let mut reached = vote.clone();
    reached["reached"] = json!(true);
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/milestones/7/",
        ok(reached),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/milestones/7/",
        ResponseTemplate::new(204),
    )
    .await;
    on(
        &server,
        "PATCH",
        "/api/v1/projects/1/milestones/9/",
        text(404, "Unknown milestone."),
    )
    .await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/milestones/9/",
        text(404, "Unknown milestone."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", bearer_of(MARIE), None);
        assert_eq!(status, 200);
        assert_eq!(body["project"]["milestones"], json!([{"id": "milestone-7", "title": "Vote du conseil", "dueDate": "2027-03-15", "reached": false}]));
        assert_eq!(body["project"]["milestonesTotal"], 3);
        let (status, _, body) = send!(&service, "GET", "/projects/project-1/milestones?page=2&limit=2", bearer_of(MARIE), None);
        assert_eq!(status, 200, "{body}");
        assert_contract("GET", "/projects/{projectId}/milestones", status, &body);
        assert_eq!(body["pagination"], json!({"page": 2, "limit": 2, "total": 5, "hasNextPage": true}));
        assert_eq!(body["milestones"][1]["reached"], true);
        let (status, _, _) = send!(&service, "GET", "/projects/project-9/milestones", bearer_of(MARIE), None);
        assert_eq!(status, 404);
        let (status, _, body) = send!(&service, "POST", "/projects/project-1/milestones", bearer_of(MARIE), Some(json!({"title": "Vote du conseil", "dueDate": "2027-03-15"})));
        assert_eq!(status, 201, "{body}");
        assert_contract("POST", "/projects/{projectId}/milestones", status, &body);
        assert_eq!(body, json!({"id": "milestone-7", "title": "Vote du conseil", "dueDate": "2027-03-15", "reached": false}));
        for (body, field) in [
            (json!({"title": "Jalon", "dueDate": "2027-03-15T00:00:00Z"}), "body.dueDate"),
            (json!({"title": "Jalon", "dueDate": "2027-02-30"}), "body.dueDate"),
            (json!({"title": "   ", "dueDate": "2027-03-15"}), "body.title"),
            (json!({"title": "Jalon", "dueDate": "2027-03-15", "owner": "user-1"}), "body"),
        ] {
            let (status, _, answer) = send!(&service, "POST", "/projects/project-1/milestones", bearer_of(MARIE), Some(body));
            assert_eq!(status, 400);
            assert_contract("POST", "/projects/{projectId}/milestones", status, &answer);
            assert!(details(&answer).iter().any(|(path, _)| path == field), "{answer}");
        }
        let (status, _, body) = send!(&service, "PATCH", "/projects/project-1/milestones/milestone-7", bearer_of(MARIE), Some(json!({"reached": true})));
        assert_eq!((status, &body["reached"]), (200, &json!(true)));
        assert_contract("PATCH", "/projects/{projectId}/milestones/{milestoneId}", status, &body);
        let (patched, _, _) = send!(&service, "PATCH", "/projects/project-1/milestones/milestone-9", bearer_of(MARIE), Some(json!({"title": "Autre"})));
        let (deleted, _, _) = send!(&service, "DELETE", "/projects/project-1/milestones/milestone-9", bearer_of(MARIE), None);
        let (removed, _, _) = send!(&service, "DELETE", "/projects/project-1/milestones/milestone-7", bearer_of(MARIE), None);
        let (malformed, _, body) = send!(&service, "DELETE", "/projects/project-1/milestones/task-7", bearer_of(MARIE), None);
        assert_eq!([patched, deleted, removed, malformed], [404, 404, 204, 400]);
        assert_contract("DELETE", "/projects/{projectId}/milestones/{milestoneId}", malformed, &body);
    })
    .await;
    let listed = &requests_to(&server, "GET", "/api/v1/projects/1/milestones/").await[0];
    assert_eq!(
        (query_param(listed, "limit"), query_param(listed, "offset")),
        (Some("2".into()), Some("2".into()))
    );
    assert_eq!(
        body_of(&requests_to(&server, "POST", "/api/v1/projects/1/milestones/").await[0]),
        json!({"title": "Vote du conseil", "due_date": "2027-03-15"})
    );
    assert_eq!(
        body_of(&requests_to(&server, "PATCH", "/api/v1/projects/1/milestones/7/").await[0]),
        json!({"reached": true})
    );
}

#[actix_web::test]
#[serial]
async fn mair_1086_a_plain_member_cannot_write_the_milestones() {
    let server = upstream(ALICE, vec![simple(1, &[ALICE])]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (created, _, _) = send!(
            &service,
            "POST",
            "/projects/project-1/milestones",
            bearer_of(ALICE),
            Some(json!({"title": "Jalon", "dueDate": "2027-03-15"}))
        );
        let (patched, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1/milestones/milestone-7",
            bearer_of(ALICE),
            Some(json!({"reached": true}))
        );
        let (deleted, _, body) = send!(
            &service,
            "DELETE",
            "/projects/project-1/milestones/milestone-7",
            bearer_of(ALICE),
            None
        );
        assert_eq!([created, patched, deleted], [403, 403, 403]);
        assert_contract(
            "DELETE",
            "/projects/{projectId}/milestones/{milestoneId}",
            deleted,
            &body,
        );
    })
    .await;
    assert!(writes(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn mair_1088_a_manager_member_with_the_user_role_manages_the_project() {
    let managed = bundle(
        projet_view(1, json!({"can_manage": true, "my_role": "manager"})),
        vec![
            task_view(2, json!({"assigned_to": ALICE.id})),
            task_view(3, json!({"assigned_to": MARIE.id, "status": "InProgress"})),
            task_view(4, json!({"assigned_to": MARIE.id})),
        ],
        &[ALICE, MARIE],
        json!({"users": [member(ALICE, "manager"), member(MARIE, "contributor")]}),
    );
    let server = upstream(ALICE, vec![(1, managed)]).await;
    on(&server, "GET", "/api/v1/projects/1/archived-tasks/", ok(json!({"tasks": [task_view(9, json!({"assigned_to": MARIE.id, "status": "Completed"}))], "total": 1}))).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(&service, "GET", "/projects/project-1", bearer_of(ALICE), None);
        assert_eq!(status, 200);
        assert_contract("GET", "/projects/{projectId}", status, &body);
        assert_eq!(body["project"]["myRole"], "manager");
        assert_eq!(
            body["project"]["members"],
            json!([
                {"id": "user-2", "name": "Alice Martin", "avatarUrl": null, "role": "manager", "load": {"tasksOpen": 1, "tasksTotal": 1}},
                {"id": "user-3", "name": "Marie Durand", "avatarUrl": null, "role": "contributor", "load": {"tasksOpen": 2, "tasksTotal": 2}}
            ])
        );
        assert_eq!(body["taskItems"].as_array().map(Vec::len), Some(3));
        assert_eq!(body["taskItems"][1]["permissions"]["canEdit"], true);
        let (status, _, body) = send!(&service, "PATCH", "/projects/project-1/tasks/task-3", bearer_of(ALICE), Some(json!({"title": "Renommée"})));
        assert_eq!(status, 200, "{body}");
        let (status, _, _) = send!(&service, "DELETE", "/projects/project-1/tasks/task-4", bearer_of(ALICE), None);
        assert_eq!(status, 204);
        let (status, _, body) = send!(&service, "GET", "/projects/project-1/archived-tasks", bearer_of(ALICE), None);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["tasks"].as_array().map(Vec::len), Some(1), "a manager member sees the archived tasks of the others");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_399_a_patch_rewrites_the_members_from_the_merged_state() {
    let server = upstream(ADMIN, vec![simple(1, &[ADMIN, ALICE])]).await;
    on(
        &server,
        "DELETE",
        "/api/v1/projects/1/users/1/",
        text(409, "The owner cannot be removed."),
    )
    .await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, body) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ADMIN),
            Some(json!({"responsibleId": "user-3", "assigneeIds": []}))
        );
        assert_eq!(status, 200, "{body}");
    })
    .await;
    let mut removed: Vec<String> = calls(&server)
        .await
        .into_iter()
        .filter(|call| call.starts_with("DELETE"))
        .collect();
    removed.sort();
    assert_eq!(
        removed,
        [
            "DELETE /api/v1/projects/1/users/1/",
            "DELETE /api/v1/projects/1/users/2/"
        ]
    );
    let added: Vec<Value> = requests_to(&server, "POST", "/api/v1/projects/1/users/")
        .await
        .iter()
        .map(body_of)
        .collect();
    assert_eq!(added, [json!({"user_id": 3, "role": "manager"})]);

    let server = upstream(ADMIN, vec![simple(1, &[ADMIN])]).await;
    with_env(Some(&server.uri()), async {
        let service = init_service(app()).await;
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ADMIN),
            Some(json!({"responsibleId": "user-2"}))
        );
        assert_eq!(status, 200);
        let (status, _, _) = send!(
            &service,
            "PATCH",
            "/projects/project-1",
            bearer_of(ADMIN),
            Some(json!({"title": "Voirie"}))
        );
        assert_eq!(status, 200);
    })
    .await;
    assert!(
        calls(&server)
            .await
            .iter()
            .all(|call| !call.starts_with("DELETE")),
        "nobody removed"
    );
    assert_eq!(
        requests_to(&server, "POST", "/api/v1/projects/1/users/")
            .await
            .len(),
        1
    );
}
