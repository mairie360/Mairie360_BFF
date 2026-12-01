//! Fixtures of the project module tests: the agents, Project API and Core API answers, and a mocked Project API.
#![allow(dead_code)]

use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
use serde_json::{json, Map, Value};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{sign, signing_key};

#[derive(Debug, Clone, Copy)]
pub struct Agent {
    pub id: i64,
    pub first_name: &'static str,
    pub last_name: &'static str,
    pub role: &'static str,
}

pub const ADMIN: Agent = Agent {
    id: 1,
    first_name: "Admin",
    last_name: "Mairie",
    role: "Admin",
};
pub const ALICE: Agent = Agent {
    id: 2,
    first_name: "Alice",
    last_name: "Martin",
    role: "User",
};
pub const MARIE: Agent = Agent {
    id: 3,
    first_name: "Marie",
    last_name: "Durand",
    role: "Responsable",
};

/// A session token of `sub` with the given extra claims (no `role` claim unless given), signed like Core.
pub fn token_with(sub: i64, claims: &Value) -> String {
    let key = signing_key();
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let mut payload = json!({"sub": sub.to_string(), "exp": exp, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE});
    for (key, value) in claims.as_object().into_iter().flatten() {
        payload[key] = value.clone();
    }
    sign(
        &key,
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&key.verifying_key())}),
        &payload,
    )
}

/// `Bearer` of a token issued before the `role` claim: the BFF reads the roles from Core.
pub fn older_bearer(agent: Agent) -> String {
    format!("Bearer {}", token_with(agent.id, &json!({})))
}

/// `Bearer` of a token carrying the agent's role.
pub fn role_bearer(agent: Agent) -> String {
    format!(
        "Bearer {}",
        token_with(agent.id, &json!({"role": agent.role}))
    )
}

fn merge(mut base: Value, overrides: Value) -> Value {
    if let (Value::Object(base), Value::Object(overrides)) = (&mut base, overrides) {
        for (key, value) in overrides {
            base.insert(key, value);
        }
    }
    base
}

pub fn core_me(agent: Agent) -> Value {
    json!({
        "first_name": agent.first_name, "last_name": agent.last_name,
        "email": format!("{}@mairie.test", agent.first_name.to_lowercase()), "phone": null, "status": "active",
        "role": agent.role, "roles": [agent.role],
        "groups": [{"id": 1, "name": "Service urbanisme", "owner_id": 1, "description": null}],
        "modules": ["dashboard", "projects"], "has_photo": false,
    })
}

pub fn core_me_with(agent: Agent, overrides: Value) -> Value {
    merge(core_me(agent), overrides)
}

pub fn projet_view(id: i64, overrides: Value) -> Value {
    merge(
        json!({"id": id, "name": format!("Projet {id}"), "description": format!("Description du projet {id}"),
               "status": "Active", "priority": "Medium", "can_manage": false}),
        overrides,
    )
}

pub fn list_item(id: i64, overrides: Value) -> Value {
    merge(
        merge(
            projet_view(id, json!({})),
            json!({"tasks_total": 0, "tasks_completed": 0, "due_date": null, "members": [], "members_total": 0}),
        ),
        overrides,
    )
}

pub fn projects_result(projects: &[Value], total: i64) -> Value {
    let count = |status: &str| projects.iter().filter(|p| p["status"] == status).count();
    let priority = |value: &str| projects.iter().filter(|p| p["priority"] == value).count();
    json!({
        "projects": projects, "total": total,
        "summary": {
            "by_status": {"todo": count("Todo"), "active": count("Active"), "review": count("Review"),
                          "suspended": count("Suspended"), "completed": count("Completed"), "other": count("Error")},
            "by_priority": {"low": priority("Low"), "medium": priority("Medium"), "high": priority("High")},
        },
    })
}

pub fn task_view(id: i64, overrides: Value) -> Value {
    merge(
        json!({"id": id, "title": format!("Tâche {id}"), "description": "", "status": "Todo", "priority": "Medium",
               "due_date": "2026-10-01T00:00:00Z", "assigned_to": null,
               "fields": [{"label": "Date", "task_type": "date", "fields_options": [{"option": "2026-10-01T00:00:00Z", "is_selected": true}]}]}),
        overrides,
    )
}

pub fn member(agent: Agent, role: &str) -> Value {
    json!({"id": agent.id, "name": format!("{} {}", agent.first_name, agent.last_name), "role": role})
}

pub fn milestone_view(id: i64, overrides: Value) -> Value {
    merge(
        json!({"id": id, "project_id": 1, "title": format!("Jalon {id}"), "due_date": "2027-01-15", "reached": false,
               "created_by": 1, "updated_by": 1, "created_at": "2026-11-01T08:00:00Z", "updated_at": "2026-11-01T08:00:00Z"}),
        overrides,
    )
}

/// `GET /api/v1/projects/{id}/` of a project, its tasks and members (contributors).
pub fn bundle(project: Value, tasks: Vec<Value>, users: &[Agent], totals: Value) -> Value {
    merge(
        json!({
            "project": project, "tasks_total": tasks.len(), "tasks": tasks, "tasks_archived": 0,
            "users": users.iter().map(|agent| member(*agent, "contributor")).collect::<Vec<_>>(),
            "users_total": users.len(), "milestones": [], "milestones_total": 0,
        }),
        totals,
    )
}

pub fn directory(agents: &[Agent]) -> Value {
    json!({"users": agents.iter().map(|agent| json!({
        "id": agent.id, "first_name": agent.first_name, "last_name": agent.last_name,
        "email": format!("{}@mairie.test", agent.first_name.to_lowercase()), "role": agent.role, "roles": [agent.role], "group_ids": [1],
    })).collect::<Vec<_>>()})
}

pub fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

pub fn text(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .insert_header("content-type", "text/plain")
        .set_body_string(body)
}

/// Core's `/user/me/` of `agent`.
pub async fn sign_in(server: &MockServer, agent: Agent) {
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .respond_with(ok(core_me(agent)))
        .mount(server)
        .await;
}

/// The Core directory: the admin is left out of a group restricted read, like Core does for the tests' groups.
pub async fn mount_directory(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v1/user/"))
        .respond_with(|request: &Request| {
            let restricted = request.url.query_pairs().any(|(key, _)| key == "group_ids");
            let list: Vec<Agent> = if restricted {
                vec![ALICE, MARIE]
            } else {
                vec![ADMIN, ALICE, MARIE]
            };
            ok(directory(&list))
        })
        .with_priority(10)
        .mount(server)
        .await;
}

/// Project API with the given projects (detail answers), at a low priority so that a test can override any route.
pub async fn mock_project_api(server: &MockServer, bundles: Vec<(i64, Value)>) {
    let groups = json!({"groups": [{"id": 3, "name": "Roads"}, {"id": 4, "name": "Administration"}, {"id": 5, "name": "Green spaces"}]});
    let mounts: Vec<(&str, &str, ResponseTemplate)> = vec![
        ("GET", r"^/api/v1/project-groups/$", ok(groups)),
        ("GET", r"^/api/v1/projects/$", ok(projects_result(&[], 0))),
        (
            "POST",
            r"^/api/v1/projects/$",
            ok(json!({"project_id": 12})),
        ),
        (
            "PATCH",
            r"^/api/v1/projects/\d+/$",
            ResponseTemplate::new(204),
        ),
        (
            "PATCH",
            r"^/api/v1/projects/\d+/close$",
            ResponseTemplate::new(200),
        ),
        (
            "DELETE",
            r"^/api/v1/projects/\d+/$",
            ResponseTemplate::new(204),
        ),
        (
            "POST",
            r"^/api/v1/projects/\d+/users/$",
            ResponseTemplate::new(200),
        ),
        (
            "PATCH",
            r"^/api/v1/projects/\d+/users/\d+/$",
            ResponseTemplate::new(204),
        ),
        (
            "DELETE",
            r"^/api/v1/projects/\d+/users/\d+/$",
            ResponseTemplate::new(204),
        ),
        (
            "POST",
            r"^/api/v1/projects/\d+/tasks/$",
            ok(json!({"task_id": 30, "name": "Tâche", "description": ""})),
        ),
        (
            "PATCH",
            r"^/api/v1/projects/\d+/tasks/\d+/$",
            ResponseTemplate::new(204),
        ),
        (
            "DELETE",
            r"^/api/v1/projects/\d+/tasks/\d+/$",
            ResponseTemplate::new(204),
        ),
    ];
    for (verb, pattern, response) in mounts {
        Mock::given(method(verb))
            .and(path_regex(pattern))
            .respond_with(response)
            .with_priority(10)
            .mount(server)
            .await;
    }
    let details = bundles.clone();
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/\d+/$"))
        .respond_with(move |request: &Request| {
            let id: i64 = request
                .url
                .path()
                .split('/')
                .nth(4)
                .and_then(|id| id.parse().ok())
                .unwrap_or(0);
            details
                .iter()
                .find(|(project, _)| *project == id)
                .map_or_else(
                    || text(404, "Unknown project."),
                    |(_, bundle)| ok(bundle.clone()),
                )
        })
        .with_priority(10)
        .mount(server)
        .await;
    let users = bundles.clone();
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/\d+/users/$"))
        .respond_with(move |request: &Request| {
            let id: i64 = request
                .url
                .path()
                .split('/')
                .nth(4)
                .and_then(|id| id.parse().ok())
                .unwrap_or(0);
            let list = users
                .iter()
                .find(|(project, _)| *project == id)
                .map_or_else(|| json!([]), |(_, bundle)| bundle["users"].clone());
            let total = list.as_array().map_or(0, Vec::len);
            ok(json!({"users": list, "total": total}))
        })
        .with_priority(10)
        .mount(server)
        .await;
    let tasks = bundles;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/\d+/tasks/\d+/$"))
        .respond_with(move |request: &Request| {
            let parts: Vec<i64> = request
                .url
                .path()
                .split('/')
                .filter_map(|part| part.parse().ok())
                .collect();
            let (project, task) = (
                parts.first().copied().unwrap_or(0),
                parts.get(1).copied().unwrap_or(0),
            );
            tasks
                .iter()
                .find(|(id, _)| *id == project)
                .and_then(|(_, bundle)| {
                    bundle["tasks"]
                        .as_array()
                        .and_then(|list| list.iter().find(|entry| entry["id"] == task).cloned())
                })
                .map_or_else(|| text(404, "Unknown task."), ok)
        })
        .with_priority(10)
        .mount(server)
        .await;
}

/// The requests Project API and Core API received, as `METHOD path`.
pub async fn calls(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| format!("{} {}", request.method, request.url.path()))
        .collect()
}

/// The requests received on `method path`.
pub async fn requests_to(server: &MockServer, verb: &str, route: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == route)
        .collect()
}

/// The JSON body of a received request.
pub fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

/// A query parameter of a received request.
pub fn query_param(request: &Request, key: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

/// One request to the BFF: `(status, headers, JSON body)`.
macro_rules! send {
    ($service:expr, $verb:expr, $uri:expr, $authorization:expr, $body:expr) => {{
        let mut request = actix_web::test::TestRequest::default()
            .method(actix_web::http::Method::from_bytes($verb.as_bytes()).unwrap())
            .uri(&$uri);
        let authorization: Option<String> = $authorization;
        if let Some(authorization) = authorization {
            request = request.insert_header(("authorization", authorization));
        }
        let body: Option<serde_json::Value> = $body;
        if let Some(body) = body {
            request = request.set_json(body);
        }
        let response = actix_web::test::call_service($service, request.to_request()).await;
        let headers = response.headers().clone();
        let (status, body) = crate::support::json_of(response).await;
        (status, headers, body)
    }};
}

/// The details of a 400, as `(path, message)`.
pub fn details(body: &Value) -> Vec<(String, String)> {
    body["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|detail| {
            (
                detail["path"].as_str().unwrap_or_default().to_owned(),
                detail["message"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// An object of `(key, value)` pairs.
pub fn object(pairs: &[(&str, Value)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect::<Map<_, _>>(),
    )
}

/// A mock of Core and Project API (one server: their paths differ) signed in as `agent`, with the given projects.
pub async fn upstream(agent: Agent, bundles: Vec<(i64, Value)>) -> MockServer {
    let server = MockServer::start().await;
    sign_in(&server, agent).await;
    mount_directory(&server).await;
    mock_project_api(&server, bundles).await;
    server
}

/// Overrides `verb path` (exact path) with `response`, before the defaults.
pub async fn on(server: &MockServer, verb: &str, route: &str, response: ResponseTemplate) {
    on_at(server, verb, route, response, 1).await;
}

/// [`on`] with a priority (1 wins over 2...; the defaults of [`mock_project_api`] are at 10).
pub async fn on_at(
    server: &MockServer,
    verb: &str,
    route: &str,
    response: ResponseTemplate,
    priority: u8,
) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(response)
        .with_priority(priority)
        .mount(server)
        .await;
}

/// The project calls Project API received (not Core's), as `METHOD path`.
pub async fn project_calls(server: &MockServer) -> Vec<String> {
    calls(server)
        .await
        .into_iter()
        .filter(|call| !call.contains("/api/v1/user/"))
        .collect()
}
