//! `/dashboard` against wiremock upstreams (Core, Project, Calendar, ELearning and Message API): the aggregation of the
//! bootstrap in one parallel wave, its degraded sources, the session and the welcome tour. The date logic itself
//! (next occurrence, month count, Paris windows) is unit-tested in `src/routes/dashboard/occurrences.rs` with fixed
//! dates; here the events are placed relative to now.

mod support;
#[path = "support/upstreams.rs"]
mod upstreams;

use std::time::{Duration, Instant};

use actix_web::test::TestRequest;
use chrono::{Duration as Days, SecondsFormat, Utc};
use mairie360_bffs_lib::dates::{
    paris_date, paris_date_window, utc_to_wall_clock, PARIS_TIME_ZONE,
};
use mairie360_bffs_lib::session::{thumbprint, SESSION_JWT_AUDIENCE, SESSION_JWT_ISSUER};
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, bearer, sign, signing_key, token};
use upstreams::{
    answer, calls_to, default, header, json, no_store, rate_limited, received, send, text_error,
    with_vars, UNREACHABLE,
};
use wiremock::{MockServer, Request, ResponseTemplate};

const ME: &str = "/api/v1/user/me/";
const PREFERENCES: &str = "/api/v1/user/me/preferences/";
const PROJECTS: &str = "/api/v1/projects/";
const TASKS: &str = "/api/v1/tasks/";
const CALENDAR: &str = "/api/v1/calendar";
const CATALOG: &str = "/api/v1/formations/catalog/";
const UNREAD: &str = "/api/v1/chats/unread/";
const ALL_AVAILABLE: [(&str, &str); 5] = [
    ("projects", "available"),
    ("tasks", "available"),
    ("calendar", "available"),
    ("trainings", "available"),
    ("messages", "available"),
];

// --- Fixtures: bodies shaped like the models of @mairie360/mairie360-api-openapi ---

fn core_me(role: &str, roles: &[&str]) -> Value {
    json!({
        "first_name": "Alice", "last_name": "Martin", "email": "alice.martin@mairie.test", "phone": null,
        "status": "active", "role": role, "roles": roles,
        "groups": [{ "id": 1, "name": "Service urbanisme", "owner_id": 1, "description": null }],
        "modules": ["dashboard", "projects"], "has_photo": false,
    })
}

fn preferences(onboarding: Value) -> Value {
    json!({
        "theme": null, "font_family": null, "font_size": null, "density": null, "language": null, "timezone": null,
        "date_format": null, "home_page": null, "auto_open_notifications": null, "autosave": null,
        "onboarding_completed": onboarding,
    })
}

fn project(id: i64, extra: &Value) -> Value {
    let mut project = json!({
        "id": id, "name": format!("Projet {id}"), "description": "", "status": "Active", "tasks_total": 0,
        "tasks_completed": 0, "priority": "Medium", "due_date": null, "members": [], "members_total": 0,
        "can_manage": false, "deadline": null,
    });
    merge(&mut project, extra);
    project
}

fn task(id: i64, extra: &Value) -> Value {
    let mut task = json!({
        "id": id, "project_id": 1, "project_name": "Projet 1", "title": format!("Tâche {id}"), "description": "",
        "status": "Todo", "priority": "Medium", "due_date": "2026-10-01T00:00:00Z", "assigned_to": null,
        "archived_at": null, "fields": [],
    });
    merge(&mut task, extra);
    task
}

fn event(id: i64, start: &str, end: &str, extra: &Value) -> Value {
    let mut event = json!({
        "id": id, "name": format!("Événement {id}"), "start": start, "end": end, "category": "meeting",
        "visibility": "Public", "is_member": true, "location": null, "service": null, "recurrence": null,
        "members": [],
    });
    merge(&mut event, extra);
    event
}

fn formation(id: i64, status: &str, done: usize, total: usize, extra: &Value) -> Value {
    let modules: Vec<Value> = (0..total)
        .map(|index| json!({ "id": index, "name": "Module", "description": "", "completed": index < done, "files": [], "duration_seconds": 0 }))
        .collect();
    let mut formation = json!({
        "id": id, "name": format!("Formation {id}"), "description": "", "status": status, "is_mandatory": false,
        "learners": 0, "rating_count": 0, "source": "internal", "modules": modules,
    });
    merge(&mut formation, extra);
    formation
}

fn merge(target: &mut Value, extra: &Value) {
    if let (Some(target), Some(extra)) = (target.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// An instant `hours` from now, as Calendar API writes them.
fn in_hours(hours: i64) -> String {
    (Utc::now() + Days::hours(hours)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[derive(Default)]
struct Scenario {
    projects: Vec<Value>,
    total_projects: Option<usize>,
    tasks: Vec<Value>,
    events: Vec<Value>,
    roles: Option<Vec<&'static str>>,
    trainings: Vec<Value>,
    unread: u64,
    onboarding: Option<Value>,
    delay: Option<Duration>,
}

fn delayed(response: ResponseTemplate, delay: Option<Duration>) -> ResponseTemplate {
    match delay {
        Some(delay) => response.set_delay(delay),
        None => response,
    }
}

/// Every upstream of the bootstrap, answering like the APIs.
async fn mock_upstreams(server: &MockServer, scenario: Scenario) {
    let delay = scenario.delay;
    let roles = scenario.roles.unwrap_or_else(|| vec!["User"]);
    default(
        server,
        "GET",
        ME,
        delayed(
            json(200, &core_me(roles.first().copied().unwrap_or(""), &roles)),
            delay,
        ),
    )
    .await;
    let onboarding = scenario.onboarding.unwrap_or(Value::Bool(true));
    default(
        server,
        "GET",
        PREFERENCES,
        delayed(json(200, &preferences(onboarding)), delay),
    )
    .await;
    // Like Core: the stored state after the update.
    default(server, "PATCH", PREFERENCES, move |request: &Request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        json(200, &preferences(body["onboarding_completed"].clone()))
    })
    .await;
    let total = scenario.total_projects.unwrap_or(scenario.projects.len());
    let page = json!({
        "projects": scenario.projects, "total": total,
        "summary": { "by_status": {}, "by_priority": {} },
    });
    default(server, "GET", PROJECTS, delayed(json(200, &page), delay)).await;
    // Like Project API: the active tasks of every visible project, `assigned_to` and `limit`.
    let tasks = scenario.tasks;
    default(server, "GET", TASKS, move |request: &Request| {
        let query: std::collections::HashMap<String, String> =
            request.url.query_pairs().into_owned().collect();
        let matching: Vec<Value> = tasks
            .iter()
            .filter(|task| {
                query.get("assigned_to").is_none_or(|id| {
                    task["assigned_to"]
                        .as_i64()
                        .map(|assigned| assigned.to_string())
                        .as_ref()
                        == Some(id)
                })
            })
            .cloned()
            .collect();
        let limit = query
            .get("limit")
            .and_then(|limit| limit.parse().ok())
            .unwrap_or(100);
        let page: Vec<Value> = matching.iter().take(limit).cloned().collect();
        delayed(
            json(200, &json!({ "tasks": page, "total": matching.len() })),
            delay,
        )
    })
    .await;
    default(
        server,
        "GET",
        CALENDAR,
        delayed(json(200, &json!({ "events": scenario.events })), delay),
    )
    .await;
    default(
        server,
        "GET",
        CATALOG,
        delayed(
            json(200, &json!({ "formations": scenario.trainings })),
            delay,
        ),
    )
    .await;
    let unread =
        json!({ "unread_count": scenario.unread, "unread_chats": u64::from(scenario.unread > 0) });
    default(server, "GET", UNREAD, delayed(json(200, &unread), delay)).await;
}

async fn bootstrap(
    authorization: Option<&str>,
) -> (u16, Value, actix_web::http::header::HeaderMap) {
    let mut request = TestRequest::get().uri("/dashboard/bootstrap");
    if let Some(authorization) = authorization {
        request = request.insert_header(("Authorization", authorization));
    }
    let (status, body, headers) = send(request).await;
    assert_contract("GET", "/dashboard/bootstrap", status, &body);
    (status, body, headers)
}

/// A session of user 2 whose token carries no role: the roles come from Core's profile.
fn session() -> String {
    bearer(2, "")
}

fn sources(body: &Value) -> Vec<(String, String)> {
    body["sources"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
        .collect()
}

fn expected_sources(unavailable: &[&str]) -> Vec<(String, String)> {
    ALL_AVAILABLE
        .iter()
        .map(|(key, value)| {
            let value = if unavailable.contains(key) {
                "unavailable"
            } else {
                value
            };
            ((*key).to_owned(), value.to_owned())
        })
        .collect()
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| {
            item["id"]
                .as_str()
                .map_or_else(|| item["id"].to_string(), str::to_owned)
        })
        .collect()
}

#[actix_web::test]
#[serial]
async fn maps_the_api_answers_to_the_contract() {
    let server = MockServer::start().await;
    let start = in_hours(26);
    let end = in_hours(27);
    mock_upstreams(&server, Scenario {
        projects: vec![project(42, &json!({ "name": "Budget participatif", "status": "Suspended", "tasks_total": 4, "tasks_completed": 2, "due_date": "2026-12-01T00:00:00Z", "deadline": "2027-03-31" }))],
        total_projects: Some(17),
        tasks: vec![task(2, &json!({ "project_id": 7, "title": "Validation", "due_date": "2026-11-01T00:00:00Z", "priority": "Urgent", "assigned_to": 2, "assigned_to_name": "Alice Martin" }))],
        events: vec![event(9, &start, &end, &json!({ "name": "Conseil", "location": "Mairie" }))],
        trainings: vec![formation(5, "InProgress", 1, 3, &json!({ "name": "Accueil du public" }))],
        unread: 4,
        ..Scenario::default()
    })
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, headers) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200, "{body}");
        assert!(no_store(&headers));
        let (date, time) = utc_to_wall_clock(&start, PARIS_TIME_ZONE);
        assert_eq!(body["userFirstName"], "Alice");
        assert_eq!(body["projects"], json!([{ "id": "project-42", "title": "Budget participatif", "progress": 50, "status": "on-hold", "dueDate": "2027-03-31" }]));
        assert_eq!(body["tasks"], json!([{ "id": "task-2", "title": "Validation", "dueDate": "2026-11-01T00:00:00Z", "priority": "high", "completed": false, "projectId": "project-7", "assignee": { "id": "user-2", "name": "Alice Martin" } }]));
        assert_eq!(body["events"], json!([{ "id": 9, "title": "Conseil", "date": date, "startTime": time, "location": "Mairie" }]));
        assert_eq!(body["metrics"]["totalProjects"], 17);
        assert!(body["metrics"]["eventsThisMonth"].is_u64());
        assert_eq!(body["userLastName"], "Martin");
        assert_eq!(body["userRole"], "User");
        assert_eq!(body["communeName"], Value::Null);
        assert_eq!(body["trainings"], json!([{ "id": "training-5", "title": "Accueil du public", "status": "in-progress", "completedModules": 1, "totalModules": 3, "progress": 33, "dueDate": null }]));
        assert_eq!(body["unreadMessages"], 4);
        assert_eq!(body["onboardingCompleted"], true);
        assert_eq!(sources(&body), expected_sources(&[]));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_calls_only_api_operations_with_the_normalised_session() {
    let server = MockServer::start().await;
    mock_upstreams(
        &server,
        Scenario {
            projects: vec![project(1, &json!({}))],
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let raw = token(2, "");
        let (status, _, _) = bootstrap(Some(&format!("bearer   {raw}"))).await;
        assert_eq!(status, 200);
    })
    .await;
    let requests = received(&server).await;
    let mut paths: Vec<&str> = requests.iter().map(|request| request.url.path()).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            CALENDAR,
            CALENDAR,
            UNREAD,
            CATALOG,
            PROJECTS,
            TASKS,
            ME,
            PREFERENCES
        ]
    );
    for request in &requests {
        assert_eq!(request.method.as_str(), "GET");
        assert_eq!(
            header(request, "authorization"),
            Some(format!("Bearer {}", token(2, "")).as_str())
        );
        assert_eq!(header(request, "accept"), Some("application/json"));
    }
    let projects = calls_to(&server, "GET", PROJECTS).await;
    assert_eq!(projects[0].url.query(), Some("limit=6"));
    // The caller's first 8 active tasks; no status filter, so Project API leaves the completed ones out.
    let tasks = calls_to(&server, "GET", TASKS).await;
    assert_eq!(tasks[0].url.query(), Some("limit=8&assigned_to=2"));
    // The next 30 days and the current month, from 00:00:00 to 23:59:59 in Paris.
    for call in calls_to(&server, "GET", CALENDAR).await {
        let query: std::collections::HashMap<String, String> =
            call.url.query_pairs().into_owned().collect();
        assert!(query["start"].ends_with(":00:00Z"), "{query:?}");
        assert!(query["end"].ends_with(":59:59Z"), "{query:?}");
    }
}

#[actix_web::test]
#[serial]
async fn mair_525_starts_every_read_in_one_parallel_wave() {
    let server = MockServer::start().await;
    let delay = Duration::from_millis(400);
    mock_upstreams(
        &server,
        Scenario {
            delay: Some(delay),
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        // The role is in the token: the tasks do not wait for Core's profile.
        let started = Instant::now();
        let (status, _, _) = bootstrap(Some(&bearer(2, "User"))).await;
        assert_eq!(status, 200);
        assert!(started.elapsed() < delay * 2, "{:?}", started.elapsed());
    })
    .await;
    assert_eq!(received(&server).await.len(), 8);
}

#[actix_web::test]
#[serial]
async fn mair_557_a_token_without_role_reads_the_tasks_with_cores_roles() {
    let server = MockServer::start().await;
    mock_upstreams(
        &server,
        Scenario {
            roles: Some(vec!["Responsable"]),
            tasks: vec![task(1, &json!({ "assigned_to": 3 }))],
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        assert_eq!(ids(&body["tasks"]), ["task-1"]);
    })
    .await;
    let tasks = calls_to(&server, "GET", TASKS).await;
    assert_eq!(tasks[0].url.query(), Some("limit=8"));
}

/// MAIR-1513: a manager sees whose each task is, `null` for a task assigned to nobody. An API that does not send the
/// name yet leaves the tasks available, the assignee under the fallback name.
#[actix_web::test]
#[serial]
async fn mair_1513_a_manager_sees_who_each_task_is_assigned_to() {
    for role in ["Admin", "Maire", "Responsable"] {
        let server = MockServer::start().await;
        mock_upstreams(
            &server,
            Scenario {
                roles: Some(vec![role]),
                tasks: vec![
                    task(
                        1,
                        &json!({ "assigned_to": 3, "assigned_to_name": "Bob Durand" }),
                    ),
                    task(2, &json!({ "assigned_to": null, "assigned_to_name": null })),
                    task(3, &json!({ "assigned_to": 3 })),
                ],
                ..Scenario::default()
            },
        )
        .await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&bearer(2, role))).await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["sources"]["tasks"], "available");
            let assignees: Vec<Option<&Value>> = body["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|task| task.get("assignee"))
                .collect();
            assert_eq!(
                assignees,
                [
                    Some(&json!({ "id": "user-3", "name": "Bob Durand" })),
                    Some(&Value::Null),
                    Some(&json!({ "id": "user-3", "name": "Inconnu" })),
                ],
                "{role}"
            );
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn shows_each_role_the_tasks_the_project_module_would_show() {
    let roles_only = sign(
        &signing_key(),
        &json!({"alg": "EdDSA", "typ": "JWT", "kid": thumbprint(&signing_key().verifying_key())}),
        &json!({"sub": "2", "roles": ["admin"], "exp": Utc::now().timestamp() + 3600, "iss": SESSION_JWT_ISSUER, "aud": SESSION_JWT_AUDIENCE}),
    );
    let cases: [(String, &str, &[&str]); 6] = [
        (session(), "User", &["task-1"]),
        (session(), "Responsable", &["task-1", "task-2", "task-3"]),
        (bearer(2, "Admin"), "User", &["task-1", "task-2", "task-3"]),
        (bearer(2, "User"), "admin", &["task-1"]),
        (bearer(2, ""), "User", &["task-1"]),
        (format!("Bearer {roles_only}"), "User", &["task-1"]),
    ];
    for (authorization, core_role, expected) in cases {
        let server = MockServer::start().await;
        mock_upstreams(
            &server,
            Scenario {
                roles: Some(vec![core_role]),
                tasks: vec![
                    task(1, &json!({ "assigned_to": 2 })),
                    task(2, &json!({ "assigned_to": 3 })),
                    task(3, &json!({})),
                ],
                ..Scenario::default()
            },
        )
        .await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&authorization)).await;
            assert_eq!(status, 200);
            assert_eq!(ids(&body["tasks"]), expected, "{core_role}");
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_563_sorts_the_tasks_by_due_date_and_caps_them_at_8() {
    let server = MockServer::start().await;
    let mut tasks: Vec<Value> = (1..=10)
        .map(|id| task(id, &json!({ "project_id": (id - 1) % 3 + 1, "assigned_to": 2, "due_date": format!("2026-10-{}T00:00:00Z", 30 - id) })))
        .collect();
    tasks.push(task(11, &json!({ "assigned_to": 2, "due_date": null })));
    tasks.reverse();
    mock_upstreams(
        &server,
        Scenario {
            tasks,
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        // Project API is asked for 8; whatever its order, the soonest due come first.
        // Project API is asked for 8 (the mock answers the first 8 in its order); the soonest due come first, none last.
        assert_eq!(
            ids(&body["tasks"]),
            ["task-10", "task-9", "task-8", "task-7", "task-6", "task-5", "task-4", "task-11"]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_563_shows_upcoming_events_soonest_first_capped_at_6() {
    let server = MockServer::start().await;
    let today = paris_date(Utc::now());
    let weekly_start = (Utc::now() - Days::days(21)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let weekly_end = (Utc::now() - Days::days(21) + Days::minutes(30))
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut events = vec![
        // Over: left out.
        event(1, &in_hours(-5), &in_hours(-4), &json!({})),
        // A weekly series started three weeks ago: shown at its next repetition, not at its first day.
        event(
            2,
            &weekly_start,
            &weekly_end,
            &json!({ "recurrence": { "frequency": "weekly", "interval": 1 } }),
        ),
        // Unusable: skipped one by one, the calendar stays available.
        json!({ "name": "Sans identifiant" }),
    ];
    for (id, hours) in [
        (10, 200),
        (11, 30),
        (12, 100),
        (13, 50),
        (14, 150),
        (15, 300),
        (16, 250),
    ] {
        events.push(event(
            id,
            &in_hours(hours),
            &in_hours(hours + 1),
            &json!({}),
        ));
    }
    mock_upstreams(
        &server,
        Scenario {
            events,
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        assert_eq!(body["sources"]["calendar"], "available");
        let shown = body["events"].as_array().unwrap();
        assert_eq!(shown.len(), 6);
        assert!(!shown.iter().any(|event| event["id"] == 1));
        let weekly = shown
            .iter()
            .find(|event| event["id"] == 2)
            .expect("the weekly series");
        assert!(
            weekly["date"].as_str().unwrap() >= today.as_str(),
            "{weekly}"
        );
        let keys: Vec<String> = shown
            .iter()
            .map(|event| {
                format!(
                    "{}T{}",
                    event["date"].as_str().unwrap(),
                    event["startTime"].as_str().unwrap()
                )
            })
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert!(shown.iter().all(|event| event.get("location").is_none()));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_825_maps_the_trainings_and_their_deadlines() {
    let server = MockServer::start().await;
    mock_upstreams(
        &server,
        Scenario {
            trainings: vec![
                formation(1, "Completed", 1, 2, &json!({ "name": "Terminée" })),
                formation(2, "Error", 0, 1, &json!({})),
                formation(3, "NotStarted", 0, 4, &json!({ "deadline": "2026-09-20" })),
                formation(4, "InProgress", 2, 3, &json!({ "deadline": "2026-12-15" })),
                formation(5, "InProgress", 0, 0, &json!({ "deadline": "2026-10-01" })),
                formation(6, "InProgress", 1, 2, &json!({ "deadline": "2026-02-30" })),
            ],
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        // In progress first (soonest deadline first, none last), then to do, then done; capped at 3.
        assert_eq!(body["trainings"], json!([
            { "id": "training-5", "title": "Formation 5", "status": "in-progress", "completedModules": 0, "totalModules": 0, "progress": 0, "dueDate": "2026-10-01" },
            { "id": "training-4", "title": "Formation 4", "status": "in-progress", "completedModules": 2, "totalModules": 3, "progress": 67, "dueDate": "2026-12-15" },
            { "id": "training-6", "title": "Formation 6", "status": "in-progress", "completedModules": 1, "totalModules": 2, "progress": 50, "dueDate": null },
        ]));
    })
    .await;
    let server = MockServer::start().await;
    mock_upstreams(
        &server,
        Scenario {
            trainings: vec![
                formation(1, "Completed", 1, 2, &json!({})),
                formation(3, "NotStarted", 0, 1, &json!({})),
            ],
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (_, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(ids(&body["trainings"]), ["training-3", "training-1"]);
        assert_eq!(body["trainings"][1]["progress"], 100);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_825_reads_the_role_last_name_and_commune() {
    for (authorization, core_role, expected) in [
        (session(), "Responsable", json!("Responsable")),
        (bearer(2, "User"), "Maire", json!("Maire")),
        (bearer(2, "Admin"), "", json!("Admin")),
        (session(), "", Value::Null),
    ] {
        let server = MockServer::start().await;
        answer(&server, "GET", ME, json(200, &core_me(core_role, &[]))).await;
        mock_upstreams(&server, Scenario::default()).await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&authorization)).await;
            assert_eq!(status, 200);
            assert_eq!(body["userRole"], expected, "{core_role}");
        })
        .await;
    }
    let server = MockServer::start().await;
    let mut unnamed = core_me("User", &["User"]);
    unnamed["last_name"] = Value::Null;
    answer(&server, "GET", ME, json(200, &unnamed)).await;
    mock_upstreams(&server, Scenario::default()).await;
    for (value, expected) in [
        (Some("  Mairie de Lyon  "), json!("Mairie de Lyon")),
        (Some("   "), Value::Null),
        (None, Value::Null),
    ] {
        with_vars(&server.uri(), &[("MAIRIE_NAME", value)], async {
            let (status, body, _) = bootstrap(Some(&session())).await;
            assert_eq!(status, 200);
            assert_eq!(body["communeName"], expected);
            assert_eq!(body["userLastName"], "");
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1106_optional_sources_degrade_alone() {
    // (service variable, override, unavailable source)
    let cases: Vec<(&str, Option<ResponseTemplate>, Option<&str>, &str)> = vec![
        (
            UNREAD,
            Some(text_error(500, "Erreur serveur")),
            None,
            "messages",
        ),
        (UNREAD, Some(text_error(403, "Interdit")), None, "messages"),
        (
            UNREAD,
            Some(json(200, &json!({ "total": 3 }))),
            None,
            "messages",
        ),
        (
            UNREAD,
            Some(json(200, &json!({ "unread_count": -1, "unread_chats": 0 }))),
            None,
            "messages",
        ),
        (UNREAD, None, Some("MESSAGE_API_URL"), "messages"),
        (
            CATALOG,
            Some(text_error(500, "Erreur serveur")),
            None,
            "trainings",
        ),
        (
            CATALOG,
            Some(json(200, &json!({ "total": 1 }))),
            None,
            "trainings",
        ),
        (CATALOG, None, Some("ELEARNING_API_URL"), "trainings"),
        (
            PROJECTS,
            Some(text_error(500, "Erreur serveur")),
            None,
            "projects",
        ),
        (
            PROJECTS,
            Some(json(200, &json!({ "projects": [{ "id": 42 }] }))),
            None,
            "projects",
        ),
        (PROJECTS, None, Some("PROJECT_API_URL"), "projects"),
        (
            TASKS,
            Some(text_error(500, "Erreur serveur")),
            None,
            "tasks",
        ),
        (
            TASKS,
            Some(json(200, &json!({ "total": 3 }))),
            None,
            "tasks",
        ),
        (
            CALENDAR,
            Some(text_error(502, "Bad gateway")),
            None,
            "calendar",
        ),
        (
            CALENDAR,
            Some(json(200, &json!({ "events": "none" }))),
            None,
            "calendar",
        ),
        (CALENDAR, None, Some("CALENDAR_API_URL"), "calendar"),
    ];
    for (route, reply, unset, source) in cases {
        let server = MockServer::start().await;
        if let Some(reply) = reply {
            answer(&server, "GET", route, reply).await;
        }
        mock_upstreams(
            &server,
            Scenario {
                projects: vec![project(1, &json!({}))],
                trainings: vec![formation(1, "InProgress", 1, 2, &json!({}))],
                unread: 5,
                ..Scenario::default()
            },
        )
        .await;
        for value in [None, Some(UNREACHABLE)] {
            let overrides: Vec<(&str, Option<&str>)> =
                unset.map(|name| vec![(name, value)]).unwrap_or_default();
            with_vars(&server.uri(), &overrides, async {
                let (status, body, _) = bootstrap(Some(&session())).await;
                assert_eq!(status, 200, "{route} {source}: {body}");
                let mut unavailable = vec![source];
                if source == "projects" && unset.is_some() {
                    unavailable.push("tasks");
                }
                assert_eq!(sources(&body), expected_sources(&unavailable), "{route}");
                assert_eq!(body["userFirstName"], "Alice");
                match source {
                    "messages" => assert_eq!(body["unreadMessages"], Value::Null),
                    "trainings" => assert_eq!(body["trainings"], json!([])),
                    "projects" => {
                        assert_eq!(body["projects"], json!([]));
                        assert_eq!(body["metrics"]["totalProjects"], Value::Null);
                    }
                    "calendar" => {
                        assert_eq!(body["events"], json!([]));
                        assert_eq!(body["metrics"]["eventsThisMonth"], Value::Null);
                    }
                    _ => assert_eq!(body["tasks"], json!([])),
                }
            })
            .await;
            if unset.is_none() {
                break;
            }
        }
    }
}

#[actix_web::test]
#[serial]
async fn mair_1177_counts_the_events_of_the_month_and_hides_only_the_count_on_failure() {
    let now = Utc::now();
    let month = bff_mairie360::routes::dashboard::occurrences::paris_month(now);
    let month_end = bff_mairie360::routes::dashboard::occurrences::calendar_query(&month)
        .unwrap()
        .1;
    // On the first day of a 31-day month the 30-day window is the month: both reads are the same request.
    let (from, to) = paris_date_window(30, now);
    let window = bff_mairie360::routes::dashboard::occurrences::Period { from, to };
    let same_request = bff_mairie360::routes::dashboard::occurrences::calendar_query(&window)
        .unwrap()
        .1
        == month_end;
    let first_day = format!("{}T09:00:00Z", month.from);
    let events = json!({ "events": [
        event(1, &first_day, &first_day, &json!({})),
        event(2, &first_day, "invalid", &json!({ "recurrence": { "frequency": "daily", "interval": 1 } })),
        { "name": "Sans identifiant" },
    ] });
    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario::default()).await;
    let by_window = move |month: ResponseTemplate, next: ResponseTemplate| {
        let month_end = month_end.clone();
        move |request: &Request| {
            if request
                .url
                .query_pairs()
                .any(|(key, value)| key == "end" && value == month_end)
            {
                month.clone()
            } else {
                next.clone()
            }
        }
    };
    answer(
        &server,
        "GET",
        CALENDAR,
        by_window(json(200, &events), json(200, &json!({ "events": [] }))),
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        assert_eq!(body["metrics"], json!({ "totalProjects": 0, "eventsThisMonth": 1, "eventsPeriod": { "from": month.from, "to": month.to } }));
    })
    .await;

    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario::default()).await;
    let next = json!({ "events": [event(7, &in_hours(30), &in_hours(31), &json!({}))] });
    answer(
        &server,
        "GET",
        CALENDAR,
        by_window(text_error(500, "Erreur serveur"), json(200, &next)),
    )
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200);
        assert_eq!(body["metrics"]["eventsThisMonth"], Value::Null);
        if same_request {
            assert_eq!(body["sources"]["calendar"], "unavailable");
        } else {
            assert_eq!(body["sources"]["calendar"], "available");
            assert_eq!(body["events"].as_array().unwrap().len(), 1);
        }
    })
    .await;

    // A refused session on the month read alone fails the whole answer.
    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario::default()).await;
    answer(
        &server,
        "GET",
        CALENDAR,
        by_window(
            text_error(401, "Jeton expiré"),
            json(200, &json!({ "events": [] })),
        ),
    )
    .await;
    with_vars(&server.uri(), &[], async {
        assert_eq!(bootstrap(Some(&session())).await.0, 401);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1176_relays_the_welcome_tour_state() {
    for (stored, expected) in [
        (json!(false), json!(false)),
        (json!(true), json!(true)),
        (Value::Null, json!(false)),
    ] {
        let server = MockServer::start().await;
        mock_upstreams(
            &server,
            Scenario {
                onboarding: Some(stored),
                ..Scenario::default()
            },
        )
        .await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&session())).await;
            assert_eq!((status, &body["onboardingCompleted"]), (200, &expected));
        })
        .await;
    }
    for reply in [
        text_error(500, "Erreur serveur"),
        rate_limited("30"),
        ResponseTemplate::new(200).set_body_raw("<html>proxy error</html>", "text/html"),
        json(200, &json!({ "onboarding_completed": "yes" })),
    ] {
        let server = MockServer::start().await;
        answer(&server, "GET", PREFERENCES, reply).await;
        mock_upstreams(
            &server,
            Scenario {
                projects: vec![project(1, &json!({}))],
                ..Scenario::default()
            },
        )
        .await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&session())).await;
            assert_eq!(status, 200);
            assert_eq!(body["onboardingCompleted"], Value::Null);
            assert_eq!(body["projects"].as_array().unwrap().len(), 1);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1176_put_onboarding_records_the_tour_in_core() {
    let server = MockServer::start().await;
    mock_upstreams(
        &server,
        Scenario {
            onboarding: Some(json!(false)),
            ..Scenario::default()
        },
    )
    .await;
    with_vars(&server.uri(), &[], async {
        for _ in 0..2 {
            let (status, body, headers) =
                send(TestRequest::put().uri("/dashboard/onboarding").insert_header(("Authorization", session()))).await;
            assert_eq!((status, body), (204, Value::Null));
            assert!(no_store(&headers));
        }
        let (status, body, _) = send(TestRequest::put().uri("/dashboard/onboarding")).await;
        assert_eq!(status, 401);
        assert_contract("PUT", "/dashboard/onboarding", status, &body);
        assert_eq!(body, json!({ "error": { "code": "UNAUTHORIZED", "message": "Invalid session.", "details": [] } }));
    })
    .await;
    let calls = received(&server).await;
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert_eq!(call.method.as_str(), "PATCH");
        assert_eq!(call.url.path(), PREFERENCES);
        assert_eq!(
            serde_json::from_slice::<Value>(&call.body).unwrap(),
            json!({ "onboarding_completed": true })
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_1176_put_onboarding_maps_core_failures() {
    for (reply, unset, expected) in [
        (Some(text_error(401, "Jeton expiré")), None, 401),
        (Some(text_error(500, "Upstream secret detail")), None, 502),
        (None, Some(Some(UNREACHABLE)), 502),
        (None, Some(None), 503),
    ] {
        let server = MockServer::start().await;
        if let Some(reply) = reply {
            answer(&server, "PATCH", PREFERENCES, reply).await;
        }
        let overrides: Vec<(&str, Option<&str>)> = unset
            .map(|value| vec![("CORE_API_URL", value)])
            .unwrap_or_default();
        with_vars(&server.uri(), &overrides, async {
            let (status, body, _) = send(
                TestRequest::put()
                    .uri("/dashboard/onboarding")
                    .insert_header(("Authorization", session())),
            )
            .await;
            assert_eq!(status, expected);
            assert_contract("PUT", "/dashboard/onboarding", status, &body);
            assert!(!body.to_string().contains("secret"));
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn refuses_a_missing_or_foreign_credential_before_any_upstream_call() {
    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario::default()).await;
    with_vars(&server.uri(), &[], async {
        for authorization in [None, Some("Basic dXNlcjpwYXNz"), Some("Bearer ")] {
            let (status, body, headers) = bootstrap(authorization).await;
            assert_eq!(status, 401);
            assert!(no_store(&headers));
            assert_eq!(body, json!({ "error": { "code": "UNAUTHORIZED", "message": "Invalid session.", "details": [] } }));
        }
        let raw = token(2, "User");
        for (name, value) in [("Cookie", format!("accessToken={raw}")), ("x-session-token", raw.clone())] {
            let (status, _, headers) = send(TestRequest::get().uri("/dashboard/bootstrap").insert_header((name, value))).await;
            assert_eq!(status, 401);
            assert!(no_store(&headers));
        }
        // An unknown path of the module is refused before routing.
        let (status, _, headers) = send(TestRequest::get().uri("/dashboard/unknown")).await;
        assert_eq!(status, 401);
        assert!(no_store(&headers));
        let (status, body, headers) =
            send(TestRequest::get().uri("/dashboard/unknown").insert_header(("Authorization", session()))).await;
        assert_eq!((status, &body["error"]["message"]), (404, &json!("Route not found")));
        assert!(no_store(&headers));
    })
    .await;
    assert!(received(&server).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn propagates_a_refused_session_from_any_upstream() {
    for route in [ME, PROJECTS, TASKS, CALENDAR, CATALOG, UNREAD, PREFERENCES] {
        let server = MockServer::start().await;
        answer(&server, "GET", route, text_error(401, "Jeton expiré")).await;
        mock_upstreams(
            &server,
            Scenario {
                projects: vec![project(1, &json!({}))],
                ..Scenario::default()
            },
        )
        .await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&bearer(2, "User"))).await;
            assert_eq!(status, 401, "{route}");
            assert_eq!(body, json!({ "error": { "code": "UNAUTHORIZED", "message": "Authentication required", "details": [] } }));
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn the_profile_is_required() {
    let cases: Vec<(ResponseTemplate, u16, &str)> = vec![
        (
            ResponseTemplate::new(200).set_body_raw("<html>proxy error</html>", "text/html"),
            502,
            "The CORE_API answer is invalid.",
        ),
        (
            json(200, &json!({ "unexpected": true })),
            502,
            "The CORE_API answer is invalid.",
        ),
        (text_error(500, "boom"), 502, "Upstream service error"),
        (
            text_error(403, "Upstream secret detail"),
            502,
            "Upstream service error",
        ),
        (
            text_error(404, "Upstream secret detail"),
            502,
            "Upstream service error",
        ),
    ];
    for (reply, expected, message) in cases {
        let server = MockServer::start().await;
        answer(&server, "GET", ME, reply).await;
        mock_upstreams(&server, Scenario::default()).await;
        with_vars(&server.uri(), &[], async {
            let (status, body, _) = bootstrap(Some(&session())).await;
            assert_eq!(
                (status, &body["error"]["message"]),
                (expected, &json!(message))
            );
            assert!(!body.to_string().contains("secret"));
        })
        .await;
    }
    // A persistent 429 is relayed with its Retry-After, not retried past the limit nor turned into a 502.
    let server = MockServer::start().await;
    answer(&server, "GET", ME, rate_limited("30")).await;
    mock_upstreams(&server, Scenario::default()).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, headers) = bootstrap(Some(&session())).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (429, &json!("TOO_MANY_REQUESTS"))
        );
        assert_eq!(headers.get("retry-after").unwrap(), "30");
    })
    .await;
    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario::default()).await;
    for (overrides, expected, message) in [
        (
            vec![("CORE_API_URL", Some(UNREACHABLE))],
            502,
            "The CORE_API service is unavailable.",
        ),
        (
            vec![("CORE_API_URL", None)],
            503,
            "The CORE_API service is not configured.",
        ),
        (
            vec![("CORE_API_URL", Some("http://bad host"))],
            503,
            "The CORE_API service is misconfigured.",
        ),
    ] {
        with_vars(&server.uri(), &overrides, async {
            let (status, body, _) = bootstrap(Some(&session())).await;
            assert_eq!(
                (status, &body["error"]["message"]),
                (expected, &json!(message))
            );
        })
        .await;
    }
    assert!(calls_to(&server, "GET", ME).await.is_empty());
}

#[actix_web::test]
#[serial]
async fn retries_a_transient_failure_of_a_read_once() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        CATALOG,
        text_error(503, "Service Unavailable"),
    )
    .await;
    mock_upstreams(&server, Scenario::default()).await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(
            (status, &body["sources"]["trainings"]),
            (200, &json!("unavailable"))
        );
    })
    .await;
    assert_eq!(calls_to(&server, "GET", CATALOG).await.len(), 2);
}

#[actix_web::test]
#[serial]
async fn mair_1419_shows_the_projects_own_deadline_and_status() {
    let server = MockServer::start().await;
    mock_upstreams(&server, Scenario {
        projects: vec![
            // The list's `due_date` is the earliest deadline of the tasks: never the project's deadline.
            project(1, &json!({ "status": "Todo", "due_date": "2026-12-14T00:00:00Z", "deadline": "2027-09-30" })),
            // No deadline entered and no task deadline: no date is invented (it used to be the current instant).
            project(2, &json!({ "status": "Review", "due_date": null, "deadline": null })),
            project(3, &json!({ "status": "Active", "due_date": "2026-12-20T00:00:00Z", "deadline": null })),
            // MAIR-1403: a suspended project is `on-hold`, the status of the projects module (it was `review`).
            project(5, &json!({ "status": "Suspended", "due_date": null, "deadline": "2027-01-15" })),
        ],
        tasks: vec![task(4, &json!({ "assigned_to": 2, "due_date": null }))],
        ..Scenario::default()
    })
    .await;
    with_vars(&server.uri(), &[], async {
        let (status, body, _) = bootstrap(Some(&session())).await;
        assert_eq!(status, 200, "{body}");
        let rows: Vec<(Value, Value)> = body["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["status"].clone(), row["dueDate"].clone()))
            .collect();
        assert_eq!(
            rows,
            [
                (json!("todo"), json!("2027-09-30")),
                (json!("review"), json!("")),
                (json!("in-progress"), json!("")),
                (json!("on-hold"), json!("2027-01-15")),
            ]
        );
        // A task without deadline is not due now: the front reads « Sans échéance ».
        assert_eq!(body["tasks"][0]["dueDate"], "");
    })
    .await;
}
