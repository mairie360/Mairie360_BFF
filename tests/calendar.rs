//! The calendar module with Calendar API and Core's directory served by wiremock: the same cases as the upstream-mock
//! suite of the Express BFF (`calendar.upstream-mocks.test.ts`), every answer checked against the contract.

#[path = "support/calendar.rs"]
mod calendar;
mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use actix_web::dev::ServiceResponse;
use actix_web::http::header;
use actix_web::test::{call_service, init_service, TestRequest};
use bff_mairie360::app;
use bff_mairie360::routes::calendar::directory::clear_directory_cache;
use calendar::{
    bodies, calendar_sequence, directory_queries, event_details, event_view, member, mount_all,
    mount_calendar, mount_directory, override_with, received, text_error, Arrival, Directory,
    FirstThen, ADMIN, ALICE, MARIE, PEOPLE,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, bearer, json_of, with_env};
use wiremock::{MockServer, ResponseTemplate};

/// The role of each person of the tests, as Core signs it.
fn auth(id: i64) -> String {
    let role = PEOPLE
        .iter()
        .find(|person| person.id == id)
        .map_or("User", |person| person.role);
    bearer(id, role)
}

/// One request through the whole app: `(status, Cache-Control, Retry-After, body)`.
struct Answer {
    status: u16,
    cache_control: Option<String>,
    retry_after: Option<String>,
    body: Value,
}

async fn send(method: &str, uri: &str, authorization: Option<&str>, body: Option<Value>) -> Answer {
    let service = init_service(app()).await;
    let mut request = TestRequest::default()
        .method(method.parse().unwrap())
        .uri(uri);
    if let Some(authorization) = authorization {
        request = request.insert_header((header::AUTHORIZATION, authorization));
    }
    if let Some(body) = body {
        request = request.set_json(body);
    }
    let response: ServiceResponse<_> = call_service(&service, request.to_request()).await;
    let header_of = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let (cache_control, retry_after) = (
        header_of(header::CACHE_CONTROL),
        header_of(header::RETRY_AFTER),
    );
    let (status, body) = json_of(response).await;
    Answer {
        status,
        cache_control,
        retry_after,
        body,
    }
}

async fn get(uri: &str, as_user: i64) -> Answer {
    send("GET", uri, Some(&auth(as_user)), None).await
}

/// The contract's path template of a concrete path.
fn template(path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path);
    path.split('/')
        .enumerate()
        .map(|(index, segment)| {
            if index == 3 && path.starts_with("/calendar/events/") {
                "{id}".to_owned()
            } else {
                segment.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn contract(method: &str, uri: &str, answer: &Answer) {
    assert_contract(method, &template(uri), answer.status, &answer.body);
}

/// Runs `test` against a fresh upstream and an empty directory cache.
async fn with_upstream<F, Fut>(test: F)
where
    F: FnOnce(MockServer) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    clear_directory_cache();
    let server = MockServer::start().await;
    let uri = server.uri();
    with_env(Some(&uri), test(server)).await;
}

fn envelope(code: &str, message: &str) -> Value {
    json!({ "error": { "code": code, "message": message, "details": [] } })
}

// ---------------------------------------------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------------------------------------------

#[actix_web::test]
#[serial]
async fn get_events_maps_calendar_api_events_member_of_them_or_not() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(1, json!({"start": "2026-09-16T09:00:00Z", "end": "2026-09-16T10:30:00Z", "category": "meeting", "location": "Salle 1"})),
                event_view(2, json!({"name": "Non assigné", "is_member": false})),
                event_view(3, json!({
                    "name": "Permanence", "start": "2026-09-20T18:00:00Z", "end": "2026-09-21T01:00:00Z",
                    "recurrence": {"frequency": "weekly", "interval": 1, "days_of_week": [1], "ends_on": "2026-12-31"},
                })),
            ],
            vec![],
        )
        .await;
        let answer = get("/calendar/events?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        contract("GET", "/calendar/events", &answer);
        assert_eq!(
            answer.body,
            json!([
                {"id": 1, "title": "Événement 1", "date": "2026-09-16", "category": "meeting", "location": "Salle 1", "startTime": "11:00", "endTime": "12:30", "visibility": "private"},
                {"id": 2, "title": "Non assigné", "date": "2026-09-16", "category": "other", "startTime": "11:00", "endTime": "12:00", "visibility": "private"},
                {
                    "id": 3, "title": "Permanence", "date": "2026-09-20", "endDate": "2026-09-21", "category": "other",
                    "startTime": "20:00", "endTime": "03:00", "visibility": "private",
                    "recurrence": {"frequency": "weekly", "interval": 1, "daysOfWeek": [1], "endsOn": "2026-12-31"},
                },
            ])
        );
        let requests = received(&server).await;
        assert_eq!(requests.len(), 1, "the listing only, no directory call");
        assert_eq!(
            requests[0].url.query(),
            Some("start=2026-08-31T22:00:00Z&end=2026-09-30T21:59:59Z")
        );
        assert_eq!(
            requests[0].headers.get("authorization").unwrap().to_str().unwrap(),
            auth(ADMIN.id)
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn get_events_reads_a_range_wider_than_a_year_window_by_window() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(1, json!({})),
                event_view(
                    3,
                    json!({"recurrence": {"frequency": "weekly", "interval": 1}}),
                ),
            ],
            vec![],
        )
        .await;
        let answer = get("/calendar/events?from=2025-01-01&to=2027-12-31", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        contract("GET", "/calendar/events", &answer);
        let ids: Vec<&Value> = answer
            .body
            .as_array()
            .unwrap()
            .iter()
            .map(|event| &event["id"])
            .collect();
        assert_eq!(ids, [&json!(1), &json!(3)]);
        let windows: Vec<String> = received(&server)
            .await
            .iter()
            .map(|request| request.url.query().unwrap().to_owned())
            .collect();
        assert_eq!(
            windows,
            [
                "start=2024-12-31T23:00:00Z&end=2025-12-31T22:59:59Z",
                "start=2025-12-31T23:00:00Z&end=2026-12-31T22:59:59Z",
                "start=2026-12-31T23:00:00Z&end=2027-12-31T22:59:59Z",
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn rejects_bad_ranges_with_a_documented_400_before_calling_calendar_api() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for (uri, message) in [
            (
                "/calendar/events?from=2026-09-01",
                "The from and to parameters are required.",
            ),
            (
                "/calendar/events?from=2026-02-30&to=2026-03-01",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/events?from=01-09-2026&to=30-09-2026",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/events?from=2026-09-01&from=2026-09-02&to=2026-09-30",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/bootstrap?from=septembre",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/bootstrap?from=&to=2026-09-30",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/assignees?to=2026-9-30",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/events?from=2026-09-30&to=2026-09-01",
                "The from date must not be after the to date.",
            ),
            (
                "/calendar/events?from=2026-01-01&to=2029-01-02",
                "The from and to dates must be at most 1096 days apart.",
            ),
            (
                "/calendar/bootstrap?from=2020-01-01&to=2026-09-30",
                "The from and to dates must be at most 1096 days apart.",
            ),
            (
                "/calendar/assignees?from=2020-01-01&to=2026-09-30",
                "The from and to dates must be at most 1096 days apart.",
            ),
            (
                "/calendar/period",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
            (
                "/calendar/period?from=2026-09-30&to=2026-09-01",
                "The from date must not be after the to date.",
            ),
            (
                "/calendar/period?from=2026-9-1&to=2026-09-30",
                "The from and to parameters must be YYYY-MM-DD dates.",
            ),
        ] {
            let answer = get(uri, ADMIN.id).await;
            assert_eq!(answer.status, 400, "{uri}");
            contract("GET", uri, &answer);
            assert_eq!(answer.body, envelope("BAD_REQUEST", message), "{uri}");
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn accepts_the_three_year_window_of_the_business_references() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = get(
            "/calendar/bootstrap?from=2025-01-01&to=2027-12-31",
            ADMIN.id,
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_eq!(
            calendar_sequence(&server).await,
            ["GET /api/v1/calendar"; 3]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_557_bootstrap_builds_the_events_from_the_list_view_without_detail_calls() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(5, json!({
                    "name": "Conseil municipal", "category": "ceremony", "service": "direction", "location": "Salle du conseil",
                    "members": [member(ADMIN.id, "validated", "accepted"), member(ALICE.id, "validated", "accepted")],
                })),
                event_view(6, json!({"members": [member(ALICE.id, "pending", "accepted")]})),
                event_view(7, json!({"members": [member(ADMIN.id, "refused", "accepted")]})),
            ],
            vec![],
        )
        .await;
        let answer = get("/calendar/bootstrap?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        contract("GET", "/calendar/bootstrap", &answer);
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/calendar"]);
        let queries = directory_queries(&server).await;
        assert_eq!(queries.iter().filter(|query| *query == "ids=1,7").count(), 1);
        assert_eq!(
            answer.body["events"][0],
            json!({
                "id": 5, "title": "Conseil municipal", "date": "2026-09-16", "category": "ceremony", "service": "direction",
                "location": "Salle du conseil", "startTime": "11:00", "endTime": "12:00", "visibility": "private",
                "assigneeIds": ["user-1", "user-7"],
                "assignees": [
                    {"id": "user-1", "name": "Admin Mairie", "email": "admin@mairie.test", "role": "Admin"},
                    {"id": "user-7", "name": "Alice Martin", "email": "alice@mairie.test", "role": "User"},
                ],
                "approvalStatus": "approved",
            })
        );
        let approvals: Vec<&Value> = answer.body["events"].as_array().unwrap().iter().map(|event| &event["approvalStatus"]).collect();
        assert_eq!(approvals, [&json!("approved"), &json!("pending"), &json!("rejected")]);
        assert_eq!(
            answer.body["currentUser"],
            json!({"id": "user-1", "name": "Admin Mairie", "email": "admin@mairie.test", "role": "Admin", "groupIds": [1]})
        );
        assert_eq!(answer.body["assigneeScope"], "all");
        assert_eq!(answer.body["assignees"].as_array().unwrap().len(), 3);
        assert_eq!(answer.body["categories"][0], json!({"label": "Réunion", "value": "meeting"}));
        assert_eq!(answer.body["services"].as_array().unwrap().len(), 6);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_557_get_event_answers_the_rights_the_creator_and_the_description() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(5, json!({"members": [member(ADMIN.id, "validated", "accepted"), member(ALICE.id, "validated", "accepted")]}))],
        )
        .await;
        let answer = get("/calendar/events/5", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        contract("GET", "/calendar/events/5", &answer);
        assert_eq!(
            answer.body,
            json!({
                "id": 5, "title": "Événement 5", "date": "2026-09-16", "category": "other", "startTime": "11:00",
                "endTime": "12:00", "description": "Description 5", "visibility": "public", "myParticipation": "accepted",
                "canRespond": true, "assigneeIds": ["user-1", "user-7"],
                "assignees": [
                    {"id": "user-1", "name": "Admin Mairie", "email": "admin@mairie.test", "role": "Admin"},
                    {"id": "user-7", "name": "Alice Martin", "email": "alice@mairie.test", "role": "User"},
                ],
                "approvalStatus": "approved", "createdById": "user-1", "canValidate": false, "canEdit": true, "canDelete": true,
            })
        );
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/events/5/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_557_get_event_relays_an_unknown_or_forbidden_event() {
    for (status, raw, code) in [
        (404, "Unknown event.", "NOT_FOUND"),
        (403, "Forbidden", "FORBIDDEN"),
    ] {
        with_upstream(|server| async move {
            mount_all(&server, vec![], vec![]).await;
            override_with(
                &server,
                "GET",
                r"^/api/v1/events/[0-9]+/$",
                text_error(status, raw),
            )
            .await;
            let answer = get("/calendar/events/5", ALICE.id).await;
            assert_eq!(answer.status, status);
            contract("GET", "/calendar/events/5", &answer);
            assert_eq!(answer.body["error"]["code"], code);
            assert!(!answer.body.to_string().contains(raw));
            assert!(directory_queries(&server).await.is_empty());
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_557_bootstrap_and_period_make_the_same_number_of_calls_for_1_and_100_events() {
    for route in ["/calendar/bootstrap", "/calendar/period"] {
        let mut counts = Vec::new();
        for events in [1_usize, 100] {
            clear_directory_cache();
            let server = MockServer::start().await;
            let list = (0..events)
                .map(|index| {
                    event_view(
                        i64::try_from(index).unwrap() + 1,
                        json!({"members": [member(PEOPLE[index % 3].id, "validated", "accepted")]}),
                    )
                })
                .collect();
            mount_all(&server, list, vec![]).await;
            let uri = server.uri();
            let answer = with_env(
                Some(&uri),
                get(&format!("{route}?from=2026-09-01&to=2026-09-30"), ADMIN.id),
            )
            .await;
            assert_eq!(answer.status, 200);
            assert_eq!(answer.body["events"].as_array().unwrap().len(), events);
            counts.push((
                calendar_sequence(&server).await.len(),
                directory_queries(&server).await.len(),
            ));
        }
        assert_eq!(counts[0], counts[1], "{route}");
        assert_eq!(counts[0].0, 1, "{route}");
    }
}

#[actix_web::test]
#[serial]
async fn mair_525_bootstrap_indexes_the_people_once_in_users_and_still_embeds_them() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(5, json!({"members": [member(ADMIN.id, "validated", "accepted"), member(ALICE.id, "validated", "accepted")]})),
                event_view(6, json!({"members": [member(ALICE.id, "pending", "accepted")]})),
            ],
            vec![],
        )
        .await;
        let answer = get("/calendar/bootstrap?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        contract("GET", "/calendar/bootstrap", &answer);
        let mut keys: Vec<&String> = answer.body["users"].as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["user-1", "user-3", "user-7"]);
        assert_eq!(
            answer.body["users"]["user-7"],
            json!({"id": "user-7", "name": "Alice Martin", "email": "alice@mairie.test", "role": "User"})
        );
        assert_eq!(answer.body["events"][1]["assigneeIds"], json!(["user-7"]));
        assert_eq!(answer.body["events"][1]["assignees"], json!([answer.body["users"]["user-7"]]));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_bootstrap_reads_the_events_and_the_caller_together() {
    with_upstream(|server| async move {
        let events = Arc::new(Mutex::new(Vec::new()));
        let directory = Arc::new(Mutex::new(Vec::new()));
        override_with(
            &server,
            "GET",
            r"^/api/v1/calendar$",
            Arrival {
                at: events.clone(),
                response: ResponseTemplate::new(200)
                    .set_body_json(json!({"events": [event_view(5, json!({}))]}))
                    .set_delay(Duration::from_millis(80)),
            },
        )
        .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/v1/user/"))
            .and(wiremock::matchers::query_param("ids", "1"))
            .respond_with(Arrival {
                at: directory.clone(),
                response: ResponseTemplate::new(200)
                    .set_body_json(json!({"users": [calendar::directory_user(&ADMIN)]}))
                    .set_delay(Duration::from_millis(80)),
            })
            .with_priority(1)
            .mount(&server)
            .await;
        server
            .register(
                wiremock::Mock::given(wiremock::matchers::method("GET"))
                    .and(wiremock::matchers::path("/api/v1/user/"))
                    .respond_with(Directory {
                        people: PEOPLE.to_vec(),
                        delay: Duration::from_millis(80),
                    }),
            )
            .await;
        let started = Instant::now();
        let answer = get(
            "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
            ADMIN.id,
        )
        .await;
        assert_eq!(answer.status, 200);
        let (events, directory) = (events.lock().unwrap()[0], directory.lock().unwrap()[0]);
        let gap = if events > directory {
            events - directory
        } else {
            directory - events
        };
        assert!(
            gap < Duration::from_millis(60),
            "read one after the other: {gap:?}"
        );
        assert!(started.elapsed() < Duration::from_millis(300));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_directory_reads_are_cached_per_caller_then_cleared_by_a_write() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![event_view(
                5,
                json!({"members": [member(MARIE.id, "validated", "accepted")]}),
            )],
            vec![event_details(
                5,
                json!({"members": [member(MARIE.id, "validated", "accepted")]}),
            )],
        )
        .await;
        let read = || {
            get(
                "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
                ADMIN.id,
            )
        };
        let count = |queries: &[String], wanted: &str| {
            queries.iter().filter(|query| *query == wanted).count()
        };
        assert_eq!(read().await.status, 200);
        assert_eq!(read().await.status, 200);
        let queries = directory_queries(&server).await;
        assert_eq!((count(&queries, "ids=1"), count(&queries, "")), (1, 1));

        assert_eq!(
            get(
                "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
                ALICE.id
            )
            .await
            .status,
            200
        );
        assert_eq!(
            count(&directory_queries(&server).await, "ids=7"),
            1,
            "another caller is read for itself"
        );

        let deleted = send("DELETE", "/calendar/events/5", Some(&auth(ADMIN.id)), None).await;
        assert_eq!(deleted.status, 204);
        assert_eq!(read().await.status, 200);
        let queries = directory_queries(&server).await;
        assert_eq!((count(&queries, "ids=1"), count(&queries, "")), (2, 2));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_a_write_authorizes_its_assignees_on_fresh_directory_data() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![event_details(42, json!({"members": [member(ALICE.id, "pending", "pending")]}))]).await;
        assert_eq!(get("/calendar/assignees", ALICE.id).await.status, 200);
        let before = directory_queries(&server).await.len();
        let created = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Réunion", "date": "2026-09-20", "startTime": "10:00", "endTime": "11:00"})),
        )
        .await;
        assert_eq!(created.status, 201);
        let after = directory_queries(&server).await[before..].to_vec();
        assert!(after.contains(&"ids=7".to_owned()) && after.contains(&"group_ids=1".to_owned()), "{after:?}");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_period_answers_the_events_only_normalized() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(5, json!({"members": [member(ADMIN.id, "validated", "accepted"), member(ALICE.id, "validated", "accepted")]})),
                event_view(6, json!({"members": [member(ALICE.id, "pending", "accepted")]})),
            ],
            vec![],
        )
        .await;
        let answer = get("/calendar/period?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        contract("GET", "/calendar/period", &answer);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        let events = answer.body["events"].as_array().unwrap();
        assert_eq!(events[0]["assigneeIds"], json!(["user-1", "user-7"]));
        assert_eq!(events[1]["assigneeIds"], json!(["user-7"]));
        assert!(events.iter().all(|event| event.get("assignees").is_none()));
        let keys: Vec<&String> = answer.body["users"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["user-1", "user-7"]);
        assert_eq!(directory_queries(&server).await, ["ids=1,7"]);
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/calendar"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn bootstrap_without_from_and_to_uses_the_current_paris_month() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = get("/calendar/bootstrap", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        let tz = mairie360_bffs_lib::dates::PARIS_TIME_ZONE;
        let today = mairie360_bffs_lib::dates::zoned_today(chrono::Utc::now(), tz);
        let (from, to) = mairie360_bffs_lib::dates::month_bounds(&today).unwrap();
        let start = mairie360_bffs_lib::dates::wall_clock_to_utc(&from, "00:00:00", tz).unwrap();
        let end = mairie360_bffs_lib::dates::wall_clock_to_utc(&to, "23:59:59", tz).unwrap();
        let calendar = received(&server)
            .await
            .into_iter()
            .find(|request| request.url.path() == "/api/v1/calendar")
            .unwrap();
        assert_eq!(
            calendar.url.query().unwrap(),
            format!("start={start}&end={end}")
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn assignees_answers_the_group_scope_from_the_directory_alone() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = get(
            "/calendar/assignees?from=2026-09-01&to=2026-09-30",
            ALICE.id,
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        contract("GET", "/calendar/assignees", &answer);
        assert!(calendar_sequence(&server).await.is_empty());
        assert!(directory_queries(&server)
            .await
            .contains(&"group_ids=1".to_owned()));
        let ids: Vec<&Value> = answer
            .body
            .as_array()
            .unwrap()
            .iter()
            .map(|person| &person["id"])
            .collect();
        assert_eq!(ids, [&json!("user-1"), &json!("user-7"), &json!("user-3")]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn assignees_of_an_administrator_read_the_whole_directory_and_of_a_lone_user_only_themselves()
{
    with_upstream(|server| async move {
        mount_calendar(&server, vec![], vec![], 42).await;
        server
            .register(
                wiremock::Mock::given(wiremock::matchers::method("GET"))
                    .and(wiremock::matchers::path("/api/v1/user/"))
                    .respond_with(Directory {
                        people: vec![ADMIN, calendar::Person { id: 9, groups: &[], ..ALICE }],
                        delay: Duration::ZERO,
                    }),
            )
            .await;
        let admin = get("/calendar/assignees", ADMIN.id).await;
        assert_eq!(admin.body.as_array().unwrap().len(), 2);
        let lone = get("/calendar/assignees", 9).await;
        assert_eq!(lone.body, json!([{"id": "user-9", "name": "Alice Martin", "email": "alice@mairie.test", "role": "User"}]));
        assert_eq!(directory_queries(&server).await, ["ids=1", "", "ids=9"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1334_the_assignable_list_is_shared_by_scope_not_kept_per_caller() {
    with_upstream(|server| async move {
        mount_calendar(&server, vec![], vec![], 42).await;
        let second_admin = calendar::Person {
            id: 10,
            email: "admin2@mairie.test",
            ..ADMIN
        };
        let other_group = calendar::Person {
            id: 11,
            groups: &[2],
            ..ALICE
        };
        let bob = calendar::Person {
            id: 12,
            email: "bob@mairie.test",
            ..ALICE
        };
        server
            .register(
                wiremock::Mock::given(wiremock::matchers::method("GET"))
                    .and(wiremock::matchers::path("/api/v1/user/"))
                    .respond_with(Directory {
                        people: vec![ADMIN, ALICE, MARIE, second_admin, other_group, bob],
                        delay: Duration::ZERO,
                    }),
            )
            .await;
        let count = |queries: &[String], wanted: &str| {
            queries.iter().filter(|query| *query == wanted).count()
        };

        // Two administrators: one read of the whole directory.
        let first = get("/calendar/assignees", ADMIN.id).await;
        let second = get("/calendar/assignees", second_admin.id).await;
        assert_eq!((first.status, second.status), (200, 200));
        assert_eq!(first.body, second.body);
        assert_eq!(first.body.as_array().unwrap().len(), 6);
        assert_eq!(count(&directory_queries(&server).await, ""), 1);

        // Two callers of the same role and groups: one read of that group. Another role (a
        // Responsable) or another group: a read of its own.
        assert_eq!(get("/calendar/assignees", ALICE.id).await.status, 200);
        assert_eq!(get("/calendar/assignees", bob.id).await.status, 200);
        assert_eq!(get("/calendar/assignees", MARIE.id).await.status, 200);
        assert_eq!(get("/calendar/assignees", other_group.id).await.status, 200);
        let queries = directory_queries(&server).await;
        assert_eq!(
            (
                count(&queries, "group_ids=1"),
                count(&queries, "group_ids=2")
            ),
            (2, 1),
            "{queries:?}"
        );

        // Every calendar write clears the cache: the shared lists are read again.
        clear_directory_cache();
        assert_eq!(
            get("/calendar/assignees", second_admin.id).await.status,
            200
        );
        assert_eq!(count(&directory_queries(&server).await, ""), 2);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn an_unknown_caller_is_refused_with_a_401() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = get("/calendar/assignees", 99).await;
        assert_eq!(answer.status, 401);
        assert_eq!(answer.body, envelope("UNAUTHORIZED", "Unknown user."));
    })
    .await;
}

// ---------------------------------------------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------------------------------------------

#[actix_web::test]
#[serial]
async fn post_events_sends_a_contract_valid_body_and_returns_the_created_event() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(42, json!({
                "name": "Atelier", "events_start_time": "2026-09-20T12:00:00Z", "events_end_time": "2026-09-20T14:00:00Z",
                "category": "activity", "location": "Salle 2", "recurrence": {"frequency": "weekly", "interval": 2, "ends_on": "2026-12-31"},
                "created_by": ALICE.id, "members": [member(ALICE.id, "pending", "pending"), member(MARIE.id, "pending", "pending")],
                "approval_status": "pending",
            }))],
        )
        .await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({
                "title": "Atelier", "date": "20-09-2026", "startTime": "14:00", "endTime": "16:00", "category": "activity",
                "location": "Salle 2", "assigneeIds": ["user-3"], "recurrence": {"frequency": "weekly", "interval": 2, "endsOn": "2026-12-31"},
            })),
        )
        .await;
        assert_eq!(answer.status, 201);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        contract("POST", "/calendar/events", &answer);
        assert_eq!(calendar_sequence(&server).await, ["POST /api/v1/events/", "GET /api/v1/events/42/"]);
        assert_eq!(
            bodies(&server, "POST", r"^/api/v1/events/$").await,
            [json!({
                "members": [ALICE.id, MARIE.id], "name": "Atelier", "description": null,
                "events_start_time": "2026-09-20T12:00:00Z", "events_end_time": "2026-09-20T14:00:00Z",
                "category": "activity", "service": null, "location": "Salle 2",
                "recurrence": {"frequency": "weekly", "interval": 2, "ends_on": "2026-12-31"}, "visibility": "Public",
            })]
        );
        assert_eq!(answer.body["id"], 42);
        assert_eq!(answer.body["startTime"], "14:00");
        assert_eq!(answer.body["endTime"], "16:00");
        assert_eq!(answer.body["approvalStatus"], "pending");
        assert_eq!(answer.body["canDelete"], true);
        assert_eq!(answer.body["recurrence"], json!({"frequency": "weekly", "interval": 2, "endsOn": "2026-12-31"}));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_events_answers_the_validation_issues_before_calling_calendar_api() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = send("POST", "/calendar/events", Some(&auth(ADMIN.id)), Some(json!({"date": "2026-09-20"}))).await;
        assert_eq!(answer.status, 400);
        contract("POST", "/calendar/events", &answer);
        assert_eq!(
            answer.body,
            json!({"error": {"code": "BAD_REQUEST", "message": "Validation failed", "details": [
                {"path": "body.title", "message": "Invalid input: expected string, received undefined"},
            ]}})
        );
        for body in [
            json!({"title": "<script>alert(1)</script>", "date": "2026-09-20"}),
            json!({"title": "Atelier", "date": "2026-09-20", "description": "<img src=x onerror=alert(1)>"}),
            json!({"title": "Atelier", "date": "2026-09-20", "location": "<b>Mairie</b>"}),
            json!({"title": "Atelier", "date": "2026-09-20", "service": "<i>culture</i>"}),
        ] {
            let answer = send("POST", "/calendar/events", Some(&auth(ADMIN.id)), Some(body)).await;
            assert_eq!(answer.status, 400);
            assert_eq!(answer.body["error"]["details"][0]["message"], "Must not contain < or >");
        }
        let service = init_service(app()).await;
        let not_json = call_service(
            &service,
            TestRequest::post()
                .uri("/calendar/events")
                .insert_header((header::AUTHORIZATION, auth(ADMIN.id)))
                .insert_header((header::CONTENT_TYPE, "text/plain"))
                .set_payload("title")
                .to_request(),
        )
        .await;
        let (status, body) = json_of(not_json).await;
        assert_eq!(status, 400);
        assert_eq!(body["error"]["details"], json!([{"path": "body", "message": "Invalid input: expected object, received undefined"}]));
        let broken = call_service(
            &service,
            TestRequest::post()
                .uri("/calendar/events")
                .insert_header((header::AUTHORIZATION, auth(ADMIN.id)))
                .insert_header((header::CONTENT_TYPE, "application/json"))
                .set_payload("{\"title\"")
                .to_request(),
        )
        .await;
        assert_eq!(json_of(broken).await, (400, envelope("BAD_REQUEST", "Invalid request")));
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_events_refuses_a_malformed_assignee_id_with_a_400() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for id in ["1 AND 1=2", "x-1", "user-1 ", "01x1"] {
            let answer = send(
                "POST",
                "/calendar/events",
                Some(&auth(ALICE.id)),
                Some(json!({"title": "Atelier", "date": "2026-09-20", "assigneeIds": [id]})),
            )
            .await;
            assert_eq!(answer.status, 400, "{id}");
            contract("POST", "/calendar/events", &answer);
            assert_eq!(
                answer.body,
                envelope("BAD_REQUEST", "An assignee has an invalid id.")
            );
        }
        assert!(calendar_sequence(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_474_post_and_patch_refuse_bad_dates_and_times_before_any_upstream_call() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for (field, value) in [
            ("date", "ZAP"),
            ("date", "2026-02-30"),
            ("date", "31-04-2026"),
            ("date", "0099-01-01"),
            ("date", "2026-09-20T10:00"),
            ("endDate", "tomorrow"),
            ("startTime", "24:00"),
            ("endTime", "09:60"),
            ("startTime", "9:00"),
        ] {
            let mut body = json!({"title": "Atelier", "date": "2026-09-20"});
            body[field] = json!(value);
            let created = send(
                "POST",
                "/calendar/events",
                Some(&auth(ALICE.id)),
                Some(body),
            )
            .await;
            let patched = send(
                "PATCH",
                "/calendar/events/101",
                Some(&auth(ALICE.id)),
                Some(json!({ field: value })),
            )
            .await;
            assert_eq!(
                (created.status, patched.status),
                (400, 400),
                "{field} {value}"
            );
            contract("POST", "/calendar/events", &created);
            assert_eq!(
                created.body["error"]["details"][0]["path"],
                format!("body.{field}")
            );
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_events_refuses_an_assignee_outside_the_scope_without_creating_the_event() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20", "assigneeIds": ["user-99"]})),
        )
        .await;
        assert_eq!(answer.status, 403);
        contract("POST", "/calendar/events", &answer);
        assert_eq!(
            answer.body,
            envelope("FORBIDDEN", "This person is outside your assignment scope.")
        );
        assert!(calendar_sequence(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn patch_events_patches_calendar_api_then_synchronizes_the_members() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(5, json!({"members": [member(ADMIN.id, "validated", "pending"), member(ALICE.id, "validated", "pending")]}))],
        )
        .await;
        let answer = send(
            "PATCH",
            "/calendar/events/5",
            Some(&auth(ADMIN.id)),
            Some(json!({"title": "Conseil municipal", "startTime": "18:30", "endTime": "20:00", "assigneeIds": ["user-3"]})),
        )
        .await;
        assert_eq!(answer.status, 200);
        contract("PATCH", "/calendar/events/5", &answer);
        assert_eq!(
            bodies(&server, "PATCH", r"^/api/v1/events/5/$").await,
            [json!({
                "name": "Conseil municipal", "description": "Description 5",
                "events_start_time": "2026-09-16T16:30:00Z", "events_end_time": "2026-09-16T18:00:00Z",
                "category": "other", "service": null, "location": null, "recurrence": null,
            })]
        );
        let sequence = calendar_sequence(&server).await;
        assert_eq!(
            sequence,
            [
                "GET /api/v1/events/5/",
                "PATCH /api/v1/events/5/",
                "DELETE /api/v1/events/5/members/7/",
                "POST /api/v1/events/5/members/",
                "GET /api/v1/events/5/",
            ]
        );
        assert_eq!(bodies(&server, "POST", r"^/api/v1/events/5/members/$").await, [json!({"user_id": 3})]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn patch_events_forbids_a_caller_calendar_api_does_not_allow_to_edit() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(5, json!({"permissions": {"can_edit": false, "can_delete": false, "can_validate": false, "can_respond": true}}))],
        )
        .await;
        let answer = send("PATCH", "/calendar/events/5", Some(&auth(ALICE.id)), Some(json!({"title": "Renommé"}))).await;
        assert_eq!(answer.status, 403);
        contract("PATCH", "/calendar/events/5", &answer);
        assert_eq!(
            answer.body,
            envelope("FORBIDDEN", "Only the creator, or an assigned manager, mayor or administrator, can edit this event.")
        );
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/events/5/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn patch_events_refuses_an_assignee_outside_the_scope_without_modifying_the_event() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(5, json!({"created_by": ALICE.id, "members": [member(ALICE.id, "validated", "pending")]}))],
        )
        .await;
        let answer = send(
            "PATCH",
            "/calendar/events/5",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Renommé", "startTime": "08:00", "assigneeIds": ["user-99"]})),
        )
        .await;
        assert_eq!(answer.status, 403);
        assert_eq!(answer.body, envelope("FORBIDDEN", "This person is outside your assignment scope."));
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/events/5/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_562_post_relays_a_refused_creation_without_any_compensating_delete() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        override_with(&server, "POST", r"^/api/v1/events/$", text_error(403, "Forbidden.")).await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20", "startTime": "14:00", "endTime": "16:00", "assigneeIds": ["user-3"]})),
        )
        .await;
        assert_eq!(answer.status, 403);
        contract("POST", "/calendar/events", &answer);
        assert_eq!(calendar_sequence(&server).await, ["POST /api/v1/events/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_562_post_retries_a_rate_limited_creation_after_its_retry_after() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![event_details(42, json!({"created_by": ALICE.id}))]).await;
        let calls = Arc::new(Mutex::new(0));
        override_with(
            &server,
            "POST",
            r"^/api/v1/events/$",
            FirstThen {
                calls: calls.clone(),
                first: text_error(429, "Too many requests").insert_header("Retry-After", "0"),
                then: ResponseTemplate::new(201).set_body_json(json!({"event_id": 42})),
            },
        )
        .await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20", "startTime": "14:00", "endTime": "16:00"})),
        )
        .await;
        assert_eq!(answer.status, 201);
        assert_eq!(*calls.lock().unwrap(), 2);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_562_a_persistent_429_is_answered_429_with_retry_after() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        override_with(
            &server,
            "POST",
            r"^/api/v1/events/$",
            text_error(429, "Too many requests").insert_header("Retry-After", "30"),
        )
        .await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ALICE.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20", "startTime": "14:00", "endTime": "16:00"})),
        )
        .await;
        assert_eq!(answer.status, 429);
        assert_eq!(answer.retry_after.as_deref(), Some("30"));
        contract("POST", "/calendar/events", &answer);
        assert_eq!(calendar_sequence(&server).await, ["POST /api/v1/events/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn rejects_a_malformed_event_id_with_a_400_before_calling_calendar_api() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for id in ["abc", "1.5", "0", "-3", "9007199254740993"] {
            for (method, path, body) in [
                ("GET", format!("/calendar/events/{id}"), None),
                (
                    "PATCH",
                    format!("/calendar/events/{id}"),
                    Some(json!({"title": "x"})),
                ),
                (
                    "PATCH",
                    format!("/calendar/events/{id}/approval"),
                    Some(json!({"approvalStatus": "approved"})),
                ),
                (
                    "PUT",
                    format!("/calendar/events/{id}/participation"),
                    Some(json!({"status": "accepted"})),
                ),
                ("DELETE", format!("/calendar/events/{id}"), None),
            ] {
                let answer = send(method, &path, Some(&auth(ADMIN.id)), body).await;
                assert_eq!(answer.status, 400, "{method} {path}");
                assert_eq!(
                    answer.body,
                    envelope("BAD_REQUEST", "The event id must be a positive integer.")
                );
            }
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

fn pending_event_of_alice(can_validate: bool) -> Value {
    event_details(
        8,
        json!({
            "created_by": ALICE.id,
            "members": [member(ALICE.id, "pending", "pending"), member(MARIE.id, "pending", "pending")],
            "approval_status": "pending",
            "permissions": {"can_edit": true, "can_delete": false, "can_validate": can_validate, "can_respond": true},
        }),
    )
}

#[actix_web::test]
#[serial]
async fn approval_lets_the_assigned_responsible_approve_a_pending_event() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![pending_event_of_alice(true)]).await;
        let answer = send(
            "PATCH",
            "/calendar/events/8/approval",
            Some(&auth(MARIE.id)),
            Some(json!({"approvalStatus": "approved"})),
        )
        .await;
        assert_eq!(answer.status, 200);
        contract("PATCH", "/calendar/events/8/approval", &answer);
        assert_eq!(
            bodies(&server, "PATCH", r"/validation$").await,
            [json!({"status": "approved"})]
        );
        assert_eq!(
            calendar_sequence(&server).await,
            [
                "GET /api/v1/events/8/",
                "PATCH /api/v1/events/8/validation",
                "GET /api/v1/events/8/"
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_537_approval_forbids_a_caller_who_is_not_an_assigned_manager() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![pending_event_of_alice(false)]).await;
        let answer = send(
            "PATCH",
            "/calendar/events/8/approval",
            Some(&auth(ALICE.id)),
            Some(json!({"approvalStatus": "approved"})),
        )
        .await;
        assert_eq!(answer.status, 403);
        contract("PATCH", "/calendar/events/8/approval", &answer);
        assert_eq!(
            answer.body,
            envelope(
                "FORBIDDEN",
                "Only an assigned manager of the group can approve this event."
            )
        );
        assert!(bodies(&server, "PATCH", r"/validation$").await.is_empty());
        let invalid = send(
            "PATCH",
            "/calendar/events/8/approval",
            Some(&auth(ALICE.id)),
            Some(json!({"approvalStatus": "maybe"})),
        )
        .await;
        assert_eq!(invalid.status, 400);
        assert_eq!(
            invalid.body["error"]["details"][0]["path"],
            "body.approvalStatus"
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_537_approval_returns_404_for_an_event_unknown_to_calendar_api() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = send(
            "PATCH",
            "/calendar/events/404/approval",
            Some(&auth(ADMIN.id)),
            Some(json!({"approvalStatus": "approved"})),
        )
        .await;
        assert_eq!(answer.status, 404);
        contract("PATCH", "/calendar/events/404/approval", &answer);
        assert!(bodies(&server, "PATCH", r"/validation$").await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_537_approval_maps_a_calendar_api_failure_once_and_without_its_body() {
    for (upstream, status, code) in [
        (500, 502, "BAD_GATEWAY"),
        (403, 403, "FORBIDDEN"),
        (404, 404, "NOT_FOUND"),
        (409, 502, "BAD_GATEWAY"),
    ] {
        with_upstream(|server| async move {
            mount_all(&server, vec![], vec![pending_event_of_alice(true)]).await;
            override_with(
                &server,
                "PATCH",
                r"/validation$",
                text_error(upstream, "internal detail event_members"),
            )
            .await;
            let answer = send(
                "PATCH",
                "/calendar/events/8/approval",
                Some(&auth(MARIE.id)),
                Some(json!({"approvalStatus": "approved"})),
            )
            .await;
            assert_eq!(answer.status, status);
            assert_eq!(answer.body["error"]["code"], code);
            assert!(!answer.body.to_string().contains("event_members"));
            assert_eq!(bodies(&server, "PATCH", r"/validation$").await.len(), 1);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1122_participation_records_the_answer_and_returns_the_event_read_again() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(8, json!({
                "created_by": ALICE.id,
                "members": [member(ALICE.id, "validated", "accepted"), member(MARIE.id, "validated", "declined")],
                "my_participation": "declined",
            }))],
        )
        .await;
        let answer = send("PUT", "/calendar/events/8/participation", Some(&auth(MARIE.id)), Some(json!({"status": "declined"}))).await;
        assert_eq!(answer.status, 200);
        contract("PUT", "/calendar/events/8/participation", &answer);
        assert_eq!(bodies(&server, "PUT", r"/participation$").await, [json!({"status": "declined"})]);
        let put = received(&server).await.into_iter().find(|request| request.method.as_str() == "PUT").unwrap();
        assert_eq!(put.headers.get("authorization").unwrap().to_str().unwrap(), auth(MARIE.id));
        assert_eq!(calendar_sequence(&server).await, ["PUT /api/v1/events/8/participation", "GET /api/v1/events/8/"]);
        assert_eq!((&answer.body["id"], &answer.body["myParticipation"], &answer.body["canRespond"]), (&json!(8), &json!("declined"), &json!(true)));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1122_detail_and_list_carry_the_answer_of_the_current_user() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(5, json!({"members": [member(ADMIN.id, "validated", "pending")], "my_participation": "pending"})),
                event_view(6, json!({"members": []})),
            ],
            vec![event_details(5, json!({"my_participation": "pending"}))],
        )
        .await;
        let detail = get("/calendar/events/5", ADMIN.id).await;
        assert_eq!((&detail.body["myParticipation"], &detail.body["canRespond"]), (&json!("pending"), &json!(true)));
        let list = get("/calendar/events?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(list.status, 200);
        assert_eq!(list.body[0]["myParticipation"], "pending");
        assert!(list.body[1].get("myParticipation").is_none());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1122_participation_refuses_an_invalid_body_without_any_upstream_call() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for body in [
            json!({"status": "maybe"}),
            json!({"status": "pending"}),
            json!({"status": "accepted", "extra": true}),
            json!({}),
        ] {
            let answer = send(
                "PUT",
                "/calendar/events/8/participation",
                Some(&auth(MARIE.id)),
                Some(body.clone()),
            )
            .await;
            assert_eq!(answer.status, 400, "{body}");
            contract("PUT", "/calendar/events/8/participation", &answer);
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1122_participation_maps_a_calendar_api_failure_without_its_body() {
    for (upstream, status, code) in [
        (403, 403, "FORBIDDEN"),
        (404, 404, "NOT_FOUND"),
        (500, 502, "BAD_GATEWAY"),
    ] {
        with_upstream(|server| async move {
            mount_all(&server, vec![], vec![event_details(8, json!({}))]).await;
            override_with(
                &server,
                "PUT",
                r"/participation$",
                text_error(upstream, "internal detail event_members"),
            )
            .await;
            let answer = send(
                "PUT",
                "/calendar/events/8/participation",
                Some(&auth(ALICE.id)),
                Some(json!({"status": "accepted"})),
            )
            .await;
            assert_eq!(answer.status, status);
            assert_eq!(answer.body["error"]["code"], code);
            assert!(!answer.body.to_string().contains("event_members"));
            assert_eq!(
                calendar_sequence(&server).await,
                ["PUT /api/v1/events/8/participation"]
            );
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1179_visibility_on_creation() {
    for (sent, upstream, answered) in [
        (None, "Public", "public"),
        (Some("private"), "Private", "private"),
    ] {
        with_upstream(|server| async move {
            mount_all(&server, vec![], vec![event_details(42, json!({"visibility": upstream}))]).await;
            let mut body = json!({"title": "Atelier", "date": "2026-09-20", "startTime": "14:00", "endTime": "16:00"});
            if let Some(sent) = sent {
                body["visibility"] = json!(sent);
            }
            let answer = send("POST", "/calendar/events", Some(&auth(ADMIN.id)), Some(body)).await;
            assert_eq!(answer.status, 201);
            contract("POST", "/calendar/events", &answer);
            assert_eq!(bodies(&server, "POST", r"^/api/v1/events/$").await[0]["visibility"], upstream);
            assert_eq!(answer.body["visibility"], answered);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1179_patch_switches_or_keeps_the_visibility() {
    for (sent, current, upstream) in [
        (Some("private"), "Public", Some("Private")),
        (Some("public"), "Private", Some("Public")),
        (None, "Private", None),
    ] {
        with_upstream(|server| async move {
            mount_all(
                &server,
                vec![],
                vec![event_details(5, json!({"visibility": current}))],
            )
            .await;
            let mut body = json!({"title": "Renommé"});
            if let Some(sent) = sent {
                body["visibility"] = json!(sent);
            }
            let answer = send(
                "PATCH",
                "/calendar/events/5",
                Some(&auth(ADMIN.id)),
                Some(body),
            )
            .await;
            assert_eq!(answer.status, 200);
            contract("PATCH", "/calendar/events/5", &answer);
            let patch = &bodies(&server, "PATCH", r"^/api/v1/events/5/$").await[0];
            assert_eq!(patch["name"], "Renommé");
            assert_eq!(patch.get("visibility").and_then(Value::as_str), upstream);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn mair_1179_post_and_patch_refuse_an_unknown_visibility() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        for visibility in [json!("secret"), json!("Private"), Value::Null] {
            let created = send(
                "POST",
                "/calendar/events",
                Some(&auth(ADMIN.id)),
                Some(json!({"title": "Atelier", "date": "2026-09-20", "visibility": visibility})),
            )
            .await;
            let patched = send(
                "PATCH",
                "/calendar/events/5",
                Some(&auth(ADMIN.id)),
                Some(json!({ "visibility": visibility })),
            )
            .await;
            assert_eq!((created.status, patched.status), (400, 400));
            contract("POST", "/calendar/events", &created);
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1179_every_read_carries_the_visibility_and_public_events_of_others_list() {
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![
                event_view(7, json!({"name": "Cérémonie publique", "visibility": "Public", "is_member": false, "members": [member(ADMIN.id, "validated", "accepted")]})),
                event_view(8, json!({"name": "Ma réunion", "visibility": "Private", "members": [member(ALICE.id, "validated", "accepted")]})),
            ],
            vec![event_details(5, json!({"visibility": "Private"}))],
        )
        .await;
        assert_eq!(get("/calendar/events/5", ALICE.id).await.body["visibility"], "private");
        let listed = |events: &Value| -> Vec<(i64, String, bool)> {
            events
                .as_array()
                .unwrap()
                .iter()
                .map(|event| (event["id"].as_i64().unwrap(), event["visibility"].as_str().unwrap().to_owned(), event.get("myParticipation").is_some()))
                .collect()
        };
        let expected = vec![(7, "public".to_owned(), false), (8, "private".to_owned(), false)];
        for uri in ["/calendar/events", "/calendar/period", "/calendar/bootstrap"] {
            let answer = get(&format!("{uri}?from=2026-09-01&to=2026-09-30"), ALICE.id).await;
            assert_eq!(answer.status, 200, "{uri}");
            contract("GET", uri, &answer);
            let events = if uri == "/calendar/events" { &answer.body } else { &answer.body["events"] };
            assert_eq!(listed(events), expected, "{uri}");
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn delete_lets_the_creator_delete_and_forbids_the_others() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![event_details(5, json!({}))]).await;
        let answer = send("DELETE", "/calendar/events/5", Some(&auth(ADMIN.id)), None).await;
        assert_eq!(answer.status, 204);
        assert_eq!(answer.cache_control.as_deref(), Some("no-store"));
        assert_eq!(
            calendar_sequence(&server).await,
            ["GET /api/v1/events/5/", "DELETE /api/v1/events/5/"]
        );
        let delete = received(&server)
            .await
            .into_iter()
            .find(|request| request.method.as_str() == "DELETE")
            .unwrap();
        assert_eq!(
            delete
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            auth(ADMIN.id)
        );
    })
    .await;
    with_upstream(|server| async move {
        mount_all(
            &server,
            vec![],
            vec![event_details(5, json!({"created_by": ALICE.id, "permissions": {"can_edit": true, "can_delete": false, "can_validate": false, "can_respond": true}}))],
        )
        .await;
        let answer = send("DELETE", "/calendar/events/5", Some(&auth(MARIE.id)), None).await;
        assert_eq!(answer.status, 403);
        contract("DELETE", "/calendar/events/5", &answer);
        assert_eq!(answer.body, envelope("FORBIDDEN", "Only the creator of the event can delete it."));
        assert_eq!(calendar_sequence(&server).await, ["GET /api/v1/events/5/"]);
    })
    .await;
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let answer = send(
            "DELETE",
            "/calendar/events/404",
            Some(&auth(ADMIN.id)),
            None,
        )
        .await;
        assert_eq!(answer.status, 404);
        contract("DELETE", "/calendar/events/404", &answer);
        assert_eq!(answer.body, envelope("NOT_FOUND", "Resource not found"));
        assert_eq!(
            calendar_sequence(&server).await,
            ["GET /api/v1/events/404/"]
        );
    })
    .await;
}

// ---------------------------------------------------------------------------------------------------------------
// Sessions and upstream failures
// ---------------------------------------------------------------------------------------------------------------

#[actix_web::test]
#[serial]
async fn answers_401_without_a_usable_session_before_any_upstream_call() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![event_details(5, json!({}))]).await;
        for (method, uri, authorization) in [
            (
                "GET",
                "/calendar/events?from=2026-09-01&to=2026-09-30",
                None,
            ),
            ("GET", "/calendar/bootstrap", None),
            ("GET", "/calendar/period?from=x", None),
            ("GET", "/calendar/events/5", Some("Bearer not-a-jwt")),
            ("GET", "/calendar/assignees", None),
            ("POST", "/calendar/events", Some("Bearer not-a-jwt")),
            ("PATCH", "/calendar/events/5", Some("Basic dXNlcjpwYXNz")),
            ("PATCH", "/calendar/events/5/approval", Some("Bearer")),
            ("PUT", "/calendar/events/abc/participation", None),
            ("DELETE", "/calendar/events/5", None),
            ("GET", "/calendar/events/5/unknown", None),
        ] {
            let body = (method != "GET" && method != "DELETE")
                .then(|| json!({"title": "Atelier", "date": "2026-09-20"}));
            let answer = send(method, uri, authorization, body).await;
            assert_eq!(answer.status, 401, "{method} {uri}");
            assert_eq!(
                answer.cache_control.as_deref(),
                Some("no-store"),
                "{method} {uri}"
            );
            assert_eq!(answer.body["error"]["code"], "UNAUTHORIZED");
        }
        let service = init_service(app()).await;
        let cookie = call_service(
            &service,
            TestRequest::get()
                .uri("/calendar/events?from=2026-09-01&to=2026-09-30")
                .insert_header((
                    header::COOKIE,
                    format!("accessToken={}", support::token(ADMIN.id, "Admin")),
                ))
                .to_request(),
        )
        .await;
        assert_eq!(
            cookie.status().as_u16(),
            401,
            "the accessToken cookie is no credential"
        );
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn forwards_the_session_normalised_and_keeps_the_static_lists_public() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let token = support::token(ADMIN.id, "Admin");
        let answer = send(
            "GET",
            "/calendar/events?from=2026-09-01&to=2026-09-30",
            Some(&format!("bearer   {token}")),
            None,
        )
        .await;
        assert_eq!(answer.status, 200);
        let request = &received(&server).await[0];
        assert_eq!(
            request
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            format!("Bearer {token}")
        );
        for (uri, first) in [
            (
                "/calendar/categories",
                json!({"label": "Réunion", "value": "meeting"}),
            ),
            (
                "/calendar/services",
                json!({"label": "Direction générale", "value": "direction"}),
            ),
        ] {
            let answer = send("GET", uri, None, None).await;
            assert_eq!(answer.status, 200);
            assert_eq!(answer.cache_control, None);
            contract("GET", uri, &answer);
            assert_eq!(answer.body[0], first);
        }
        let unknown = send("GET", "/calendar/unknown/route", None, None).await;
        assert_eq!(
            (unknown.status, unknown.body),
            (404, envelope("NOT_FOUND", "Route not found"))
        );
        let wrong_method = send("POST", "/calendar/categories", None, None).await;
        assert_eq!(wrong_method.status, 404);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn relays_the_declared_calendar_api_statuses_and_maps_the_others_to_502() {
    for (upstream, status, body) in [
        (
            401,
            401,
            envelope("UNAUTHORIZED", "Authentication required"),
        ),
        (400, 400, envelope("BAD_REQUEST", "Invalid request")),
        (403, 502, envelope("BAD_GATEWAY", "Upstream service error")),
        (404, 502, envelope("BAD_GATEWAY", "Upstream service error")),
        (409, 502, envelope("BAD_GATEWAY", "Upstream service error")),
        (500, 502, envelope("BAD_GATEWAY", "Upstream service error")),
    ] {
        with_upstream(|server| async move {
            mount_all(&server, vec![], vec![]).await;
            override_with(
                &server,
                "GET",
                r"^/api/v1/calendar$",
                text_error(upstream, "An error occurred while accessing the database."),
            )
            .await;
            for uri in [
                "/calendar/events?from=2026-09-01&to=2026-09-30",
                "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
            ] {
                let answer = get(uri, ADMIN.id).await;
                assert_eq!(answer.status, status, "{upstream} {uri}");
                contract("GET", uri, &answer);
                assert_eq!(answer.body, body);
            }
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn maps_dropped_connections_and_core_failures_to_502() {
    with_upstream(|server| async move {
        mount_all(&server, vec![event_view(5, json!({}))], vec![]).await;
        override_with(
            &server,
            "GET",
            r"^/api/v1/user/$",
            text_error(500, "An error occurred while accessing the database."),
        )
        .await;
        let answer = get(
            "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
            ADMIN.id,
        )
        .await;
        assert_eq!(answer.status, 502);
        contract("GET", "/calendar/bootstrap", &answer);
        assert_eq!(
            answer.body,
            envelope("BAD_GATEWAY", "Upstream service error")
        );
    })
    .await;
    // A port nobody listens on: no answer.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    clear_directory_cache();
    with_env(Some(&address), async {
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ADMIN.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20"})),
        )
        .await;
        assert_eq!(answer.status, 502);
        contract("POST", "/calendar/events", &answer);
        assert_eq!(
            answer.body,
            envelope("BAD_GATEWAY", "The CORE_API service is unavailable.")
        );
    })
    .await;
    let server = MockServer::start().await;
    mount_directory(&server).await;
    let core_url = server.uri();
    with_env(Some(&core_url), async {
        temp_env::async_with_vars([("CALENDAR_API_URL", Some(address.as_str()))], async {
            let answer = send(
                "POST",
                "/calendar/events",
                Some(&auth(ADMIN.id)),
                Some(json!({"title": "Atelier", "date": "2026-09-20"})),
            )
            .await;
            assert_eq!(answer.status, 502);
            assert_eq!(
                answer.body,
                envelope("BAD_GATEWAY", "The CALENDAR_API service is unavailable.")
            );
        })
        .await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn retries_an_idempotent_read_once_but_never_a_write() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![]).await;
        let calls = Arc::new(Mutex::new(0));
        override_with(
            &server,
            "GET",
            r"^/api/v1/calendar$",
            FirstThen {
                calls: calls.clone(),
                first: text_error(503, "Unavailable"),
                then: ResponseTemplate::new(200).set_body_json(json!({"events": []})),
            },
        )
        .await;
        let answer = get("/calendar/events?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        assert_eq!(*calls.lock().unwrap(), 2);
        override_with(
            &server,
            "POST",
            r"^/api/v1/events/$",
            text_error(503, "Unavailable"),
        )
        .await;
        let answer = send(
            "POST",
            "/calendar/events",
            Some(&auth(ADMIN.id)),
            Some(json!({"title": "Atelier", "date": "2026-09-20"})),
        )
        .await;
        assert_eq!(answer.status, 502);
        contract("POST", "/calendar/events", &answer);
        assert_eq!(bodies(&server, "POST", r"^/api/v1/events/$").await.len(), 1);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn keeps_a_declared_403_and_maps_an_undeclared_409() {
    with_upstream(|server| async move {
        mount_all(&server, vec![], vec![event_details(5, json!({}))]).await;
        override_with(
            &server,
            "DELETE",
            r"^/api/v1/events/5/$",
            text_error(403, "Forbidden by policy"),
        )
        .await;
        override_with(
            &server,
            "PATCH",
            r"^/api/v1/events/5/$",
            text_error(409, "Conflict"),
        )
        .await;
        let deleted = send("DELETE", "/calendar/events/5", Some(&auth(ADMIN.id)), None).await;
        assert_eq!(
            (deleted.status, deleted.body),
            (403, envelope("FORBIDDEN", "Access denied"))
        );
        let patched = send(
            "PATCH",
            "/calendar/events/5",
            Some(&auth(ADMIN.id)),
            Some(json!({"title": "x"})),
        )
        .await;
        assert_eq!(patched.status, 502);
        contract("PATCH", "/calendar/events/5", &patched);
        assert_eq!(
            patched.body,
            envelope("BAD_GATEWAY", "Upstream service error")
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn answers_503_without_calling_an_api_that_is_not_configured_but_401_first() {
    for service in ["CALENDAR_API", "CORE_API"] {
        clear_directory_cache();
        let server = MockServer::start().await;
        mount_all(
            &server,
            vec![event_view(5, json!({}))],
            vec![event_details(5, json!({}))],
        )
        .await;
        let uri = server.uri();
        with_env(Some(&uri), async {
            temp_env::async_with_vars([(format!("{service}_URL"), None::<String>)], async {
                let answer = get(
                    "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
                    ADMIN.id,
                )
                .await;
                assert_eq!(answer.status, 503);
                contract("GET", "/calendar/bootstrap", &answer);
                assert_eq!(
                    answer.body,
                    envelope(
                        "SERVICE_UNAVAILABLE",
                        &format!("The {service} service is not configured.")
                    )
                );
                let unauthenticated = send("DELETE", "/calendar/events/5", None, None).await;
                assert_eq!(unauthenticated.status, 401);
            })
            .await;
        })
        .await;
        let called = received(&server).await;
        let prefix = if service == "CORE_API" {
            "/api/v1/user/"
        } else {
            "/api/v1/calendar"
        };
        assert!(
            called
                .iter()
                .all(|request| !request.url.path().starts_with(prefix)),
            "{service}"
        );
    }
}

#[actix_web::test]
#[serial]
async fn mair_1203_resolves_the_members_of_a_busy_month_in_several_core_calls() {
    with_upstream(|server| async move {
        let members: Vec<Value> = (0..120)
            .map(|index| member(300_001 + index, "validated", "accepted"))
            .collect();
        mount_all(
            &server,
            vec![event_view(5, json!({ "members": members }))],
            vec![],
        )
        .await;
        let answer = get("/calendar/period?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(answer.status, 200);
        let queries = directory_queries(&server).await;
        assert!(queries.len() > 1);
        assert!(queries
            .iter()
            .all(|query| query.len() - "ids=".len() <= 255));
        let mut ids: Vec<i64> = queries
            .iter()
            .flat_map(|query| {
                query
                    .trim_start_matches("ids=")
                    .split(',')
                    .map(|id| id.parse::<i64>().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            (0..120).map(|index| 300_001 + index).collect::<Vec<_>>()
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1419_lists_each_participant_once_even_when_an_upstream_repeats_them() {
    with_upstream(|server| async move {
        // Calendar API repeats Alice among the members and Core's directory repeats her entry: she is still listed
        // once, in « À venir » (bootstrap and period) as in the detail.
        override_with(
            &server,
            "GET",
            r"^/api/v1/user/$",
            Directory {
                people: vec![ADMIN, ALICE, ALICE, MARIE],
                delay: Duration::ZERO,
            },
        )
        .await;
        let members = json!([
            member(ADMIN.id, "validated", "accepted"),
            member(ALICE.id, "validated", "pending"),
            member(ALICE.id, "validated", "pending"),
        ]);
        mount_all(
            &server,
            vec![event_view(5, json!({ "members": members }))],
            vec![event_details(5, json!({ "members": members }))],
        )
        .await;
        let expected = json!(["user-1", "user-7"]);
        let ids_of = |event: &Value| -> Value {
            json!(event["assignees"]
                .as_array()
                .unwrap()
                .iter()
                .map(|person| person["id"].clone())
                .collect::<Vec<_>>())
        };
        let bootstrap = get(
            "/calendar/bootstrap?from=2026-09-01&to=2026-09-30",
            ADMIN.id,
        )
        .await;
        assert_eq!(bootstrap.status, 200);
        contract("GET", "/calendar/bootstrap", &bootstrap);
        assert_eq!(ids_of(&bootstrap.body["events"][0]), expected);
        assert_eq!(bootstrap.body["events"][0]["assigneeIds"], expected);
        let period = get("/calendar/period?from=2026-09-01&to=2026-09-30", ADMIN.id).await;
        assert_eq!(period.status, 200);
        assert_eq!(period.body["events"][0]["assigneeIds"], expected);
        let detail = get("/calendar/events/5", ADMIN.id).await;
        assert_eq!(detail.status, 200);
        contract("GET", "/calendar/events/5", &detail);
        assert_eq!(ids_of(&detail.body), expected);
        assert_eq!(detail.body["assigneeIds"], expected);
    })
    .await;
}
