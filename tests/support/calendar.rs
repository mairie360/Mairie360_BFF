//! Fixtures of the calendar tests: Calendar API and Core directory answers, and one wiremock server serving both
//! (their paths differ), the directory filtered by `ids` / `group_ids` like Core.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// A staff member of the tests.
#[derive(Debug, Clone, Copy)]
pub struct Person {
    pub id: i64,
    pub first_name: &'static str,
    pub last_name: &'static str,
    pub email: &'static str,
    pub role: &'static str,
    pub groups: &'static [i64],
}

pub const ADMIN: Person = Person {
    id: 1,
    first_name: "Admin",
    last_name: "Mairie",
    email: "admin@mairie.test",
    role: "Admin",
    groups: &[1],
};
pub const ALICE: Person = Person {
    id: 7,
    first_name: "Alice",
    last_name: "Martin",
    email: "alice@mairie.test",
    role: "User",
    groups: &[1],
};
pub const MARIE: Person = Person {
    id: 3,
    first_name: "Marie",
    last_name: "Responsable",
    email: "marie@mairie.test",
    role: "Responsable",
    groups: &[1],
};
pub const PEOPLE: [Person; 3] = [ADMIN, ALICE, MARIE];

/// Core's `DirectoryUser` of a person.
pub fn directory_user(person: &Person) -> Value {
    json!({
        "id": person.id, "first_name": person.first_name, "last_name": person.last_name, "email": person.email,
        "role": person.role, "roles": [person.role], "group_ids": person.groups,
    })
}

/// `base` with the keys of `overrides`.
pub fn merged(mut base: Value, overrides: Value) -> Value {
    if let (Value::Object(base), Value::Object(overrides)) = (&mut base, overrides) {
        base.extend(overrides);
    }
    base
}

pub fn member(id: i64, validation_status: &str, participation: &str) -> Value {
    json!({ "id": id, "validation_status": validation_status, "participation": participation })
}

/// An item of `GET /api/v1/calendar`.
pub fn event_view(id: i64, overrides: Value) -> Value {
    merged(
        json!({
            "id": id, "name": format!("Événement {id}"), "start": "2026-09-16T09:00:00Z", "end": "2026-09-16T10:00:00Z",
            "is_member": true, "visibility": "Private", "category": "other", "service": null, "location": null,
            "recurrence": null, "members": [member(1, "validated", "accepted")],
        }),
        overrides,
    )
}

/// The answer of `GET /api/v1/events/{eventId}/`.
pub fn event_details(id: i64, overrides: Value) -> Value {
    merged(
        json!({
            "id": id, "name": format!("Événement {id}"), "description": format!("Description {id}"),
            "events_start_time": "2026-09-16T09:00:00Z", "events_end_time": "2026-09-16T10:00:00Z",
            "visibility": "Public", "category": "other", "service": null, "location": null, "recurrence": null,
            "owner": 1, "created_by": 1, "members": [member(1, "validated", "accepted")], "approval_status": "approved",
            "my_participation": "accepted",
            "permissions": { "can_edit": true, "can_delete": true, "can_validate": false, "can_respond": true },
        }),
        overrides,
    )
}

/// Core's directory: the people of `people` selected by `ids` and `group_ids`, as Core selects them.
pub struct Directory {
    pub people: Vec<Person>,
    pub delay: Duration,
}

fn ids_of(request: &Request, key: &str) -> Option<Vec<i64>> {
    request
        .url
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.split(',').filter_map(|id| id.parse().ok()).collect())
}

impl Respond for Directory {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let ids = ids_of(request, "ids");
        let groups = ids_of(request, "group_ids");
        let users: Vec<Value> = self
            .people
            .iter()
            .filter(|person| ids.as_ref().is_none_or(|ids| ids.contains(&person.id)))
            .filter(|person| {
                groups
                    .as_ref()
                    .is_none_or(|groups| person.groups.iter().any(|group| groups.contains(group)))
            })
            .map(directory_user)
            .collect();
        ResponseTemplate::new(200)
            .set_body_json(json!({ "users": users }))
            .set_delay(self.delay)
    }
}

/// Answers the detail of the events of `details`, 404 for the others.
struct Details(Vec<Value>);

impl Respond for Details {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let id: Option<i64> = request
            .url
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .and_then(|id| id.parse().ok());
        self.0
            .iter()
            .find(|event| event["id"].as_i64() == id)
            .map_or_else(
                || ResponseTemplate::new(404).set_body_string("Unknown event."),
                |event| ResponseTemplate::new(200).set_body_json(event),
            )
    }
}

/// Echoes the `user_id` of `POST /api/v1/events/{id}/members/`.
struct AddedMember;

impl Respond for AddedMember {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        ResponseTemplate::new(200).set_body_json(json!({ "user_id": body["user_id"] }))
    }
}

/// Mounts Core's directory of the three people.
pub async fn mount_directory(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v1/user/"))
        .respond_with(Directory {
            people: PEOPLE.to_vec(),
            delay: Duration::ZERO,
        })
        .mount(server)
        .await;
}

/// Mounts Calendar API: the listing `list`, the details `details` (404 otherwise), the creation answering
/// `created_id`, and every write answering its success.
pub async fn mount_calendar(
    server: &MockServer,
    list: Vec<Value>,
    details: Vec<Value>,
    created_id: i64,
) {
    Mock::given(method("GET"))
        .and(path("/api/v1/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "events": list })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/events/[0-9]+/$"))
        .respond_with(Details(details))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/events/"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "event_id": created_id })))
        .mount(server)
        .await;
    for (verb, pattern) in [
        ("PATCH", r"^/api/v1/events/[0-9]+/$"),
        ("PATCH", r"^/api/v1/events/[0-9]+/validation$"),
        ("PUT", r"^/api/v1/events/[0-9]+/participation$"),
        ("DELETE", r"^/api/v1/events/[0-9]+/$"),
        ("DELETE", r"^/api/v1/events/[0-9]+/members/[0-9]+/$"),
    ] {
        Mock::given(method(verb))
            .and(path_regex(pattern))
            .respond_with(ResponseTemplate::new(204))
            .mount(server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path_regex(r"^/api/v1/events/[0-9]+/members/$"))
        .respond_with(AddedMember)
        .mount(server)
        .await;
}

/// Mounts the directory and Calendar API with the default answers.
pub async fn mount_all(server: &MockServer, list: Vec<Value>, details: Vec<Value>) {
    mount_directory(server).await;
    mount_calendar(server, list, details, 42).await;
}

/// A mock that wins over the defaults (lower priority number).
pub async fn override_with(
    server: &MockServer,
    verb: &str,
    pattern: &str,
    response: impl Respond + 'static,
) {
    Mock::given(method(verb))
        .and(path_regex(pattern))
        .respond_with(response)
        .with_priority(1)
        .mount(server)
        .await;
}

/// An error answer of an upstream, in plain text (orval does not type them).
pub fn text_error(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_string(body)
        .insert_header("content-type", "text/plain")
}

/// The requests received, as `METHOD path?query`.
pub async fn received(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap_or_default()
}

/// The Calendar API calls, as `METHOD path`.
pub async fn calendar_sequence(server: &MockServer) -> Vec<String> {
    received(server)
        .await
        .iter()
        .filter(|request| !request.url.path().starts_with("/api/v1/user/"))
        .map(|request| format!("{} {}", request.method, request.url.path()))
        .collect()
}

/// The query strings of the directory calls (`""` without one).
pub async fn directory_queries(server: &MockServer) -> Vec<String> {
    received(server)
        .await
        .iter()
        .filter(|request| request.url.path() == "/api/v1/user/")
        .map(|request| request.url.query().unwrap_or_default().to_owned())
        .collect()
}

/// The JSON bodies of the calls `verb` on paths matching `suffix`.
pub async fn bodies(server: &MockServer, verb: &str, pattern: &str) -> Vec<Value> {
    let pattern = regex::Regex::new(pattern).unwrap();
    received(server)
        .await
        .iter()
        .filter(|request| request.method.as_str() == verb && pattern.is_match(request.url.path()))
        .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
        .collect()
}

/// Records when a request arrived, then answers `response`.
pub struct Arrival {
    pub at: Arc<Mutex<Vec<Instant>>>,
    pub response: ResponseTemplate,
}

impl Respond for Arrival {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        self.at.lock().unwrap().push(Instant::now());
        self.response.clone()
    }
}

/// Answers `first` to the first call, `then` to the others.
pub struct FirstThen {
    pub calls: Arc<Mutex<u32>>,
    pub first: ResponseTemplate,
    pub then: ResponseTemplate,
}

impl Respond for FirstThen {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 {
            self.first.clone()
        } else {
            self.then.clone()
        }
    }
}
