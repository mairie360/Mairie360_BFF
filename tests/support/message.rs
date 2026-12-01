//! Fixtures of the messaging tests: Message API, Core API, Project API and Calendar API answers shaped like their
//! contract, a scenario that serves them from one wiremock server, and helpers to call the app.
#![allow(dead_code)]

use std::collections::HashMap;

use actix_web::dev::{Service, ServiceResponse};
use actix_web::http::header::HeaderMap;
use actix_web::test::{call_service, read_body};
use serde_json::{json, Value};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::bearer;

pub const AGENT: i64 = 7;
pub const SOPHIE: i64 = 8;
pub const THOMAS: i64 = 9;

/// `[first_name, last_name, email]` of the test agents.
pub fn agent_names(id: i64) -> (String, String, String) {
    match id {
        AGENT => (
            "Agent".into(),
            "Test".into(),
            "agent.test@mairie360.fr".into(),
        ),
        SOPHIE => (
            "Sophie".into(),
            "Leroy".into(),
            "sophie.leroy@mairie360.fr".into(),
        ),
        THOMAS => ("Thomas".into(), "Bernard".into(), String::new()),
        other => ("Agent".into(), format!("Numéro {other}"), String::new()),
    }
}

/// `Bearer` of user `id` with the `User` role.
pub fn auth(id: i64) -> String {
    bearer(id, "User")
}

pub fn chat_view(id: i64, name: &str, unread: i64, members: i64) -> Value {
    json!({
        "id": id, "name": name, "unread_count": unread, "kind": "group", "contact_id": null,
        "member_count": members, "last_activity_at": "2026-09-15T09:00:00Z",
    })
}

pub fn direct_chat_view(id: i64, contact: i64, name: &str, unread: i64) -> Value {
    json!({
        "id": id, "name": name, "unread_count": unread, "kind": "direct", "contact_id": contact,
        "member_count": 2, "last_activity_at": "2026-09-15T09:00:00Z",
    })
}

/// A message as Message API answers it, `overrides` merged on top.
pub fn message_view(id: i64, sender: i64, overrides: &Value) -> Value {
    let mut message = json!({
        "id": id, "sender_id": sender, "content": format!("Message {id}"), "created_at": "2026-09-15T09:00:00Z",
        "citation": null, "quoted": null, "deleted": false, "edited_at": null, "updated_at": "2026-09-15T09:00:00Z",
        "kind": "user", "system_event": null, "mentions": [], "mentions_everyone": false, "group_mentions": [],
        "links": [], "reactions": [],
    });
    if let Value::Object(fields) = overrides {
        for (key, value) in fields {
            message[key] = value.clone();
        }
    }
    message
}

pub fn system_note(id: i64, actor: i64, action: &str, user_ids: &[i64]) -> Value {
    message_view(
        id,
        actor,
        &json!({
            "kind": "system", "content": "",
            "system_event": { "action": action, "actor_id": actor, "user_ids": user_ids },
        }),
    )
}

pub fn chat_user(id: i64, admin: bool) -> Value {
    let (first, last, _) = agent_names(id);
    json!({ "id": id, "first_name": first, "last_name": last, "is_admin": admin })
}

pub fn directory_user(id: i64) -> Value {
    let (first, last, email) = agent_names(id);
    json!({
        "id": id, "first_name": first, "last_name": last, "email": email, "role": "User", "roles": ["User"],
        "group_ids": [1],
    })
}

fn query_of(request: &Request) -> HashMap<String, String> {
    request.url.query_pairs().into_owned().collect()
}

fn number(query: &HashMap<String, String>, key: &str, default: i64) -> i64 {
    query
        .get(key)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn chat_id(request: &Request) -> i64 {
    request
        .url
        .path()
        .trim_start_matches("/api/v1/chats/")
        .split('/')
        .next()
        .and_then(|id| id.parse().ok())
        .unwrap_or_default()
}

/// What the fake Message API serves.
#[derive(Clone, Default)]
pub struct Scenario {
    /// The caller's chats, newest first (also the `chat` of a page).
    pub chats: Vec<Value>,
    /// Messages of each chat, oldest first; a chat absent here answers 404.
    pub messages: HashMap<i64, Vec<Value>>,
    /// Member ids of each chat.
    pub members: HashMap<i64, Vec<i64>>,
    /// Administrators of the chats.
    pub admins: Vec<i64>,
    /// Agents of the directory.
    pub directory: Vec<i64>,
}

impl Scenario {
    /// Mounts the Message API routes of the scenario (lowest priority: a test mounts its own before).
    pub async fn mount(self, server: &MockServer) {
        let chats = self.chats.clone();
        Mock::given(method("GET"))
            .and(path("/api/v1/chats/"))
            .respond_with(move |request: &Request| {
                let query = query_of(request);
                let (limit, offset) = (number(&query, "limit", 50), number(&query, "offset", 0));
                let found: Vec<Value> = match query.get("search") {
                    Some(needle) => chats
                        .iter()
                        .filter(|chat| {
                            chat["name"]
                                .as_str()
                                .unwrap_or_default()
                                .to_lowercase()
                                .contains(&needle.to_lowercase())
                        })
                        .cloned()
                        .collect(),
                    None => chats.clone(),
                };
                let page: Vec<Value> = found
                    .iter()
                    .skip(usize::try_from(offset).unwrap())
                    .take(usize::try_from(limit).unwrap())
                    .cloned()
                    .collect();
                let has_more = usize::try_from(offset + limit).unwrap() < found.len();
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "chats": page, "has_more": has_more }))
            })
            .with_priority(10)
            .mount(server)
            .await;
        let members = self.members.clone();
        let admins = self.admins.clone();
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/chats/\d+/users/$"))
            .respond_with(move |request: &Request| {
                let ids = members.get(&chat_id(request)).cloned().unwrap_or_default();
                let query = query_of(request);
                let (limit, offset) = (number(&query, "limit", 50), number(&query, "offset", 0));
                let users: Vec<Value> = ids
                    .iter()
                    .skip(usize::try_from(offset).unwrap())
                    .take(usize::try_from(limit).unwrap())
                    .map(|id| chat_user(*id, admins.contains(id)))
                    .collect();
                let has_more = usize::try_from(offset + limit).unwrap() < ids.len();
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "users": users, "has_more": has_more }))
            })
            .with_priority(10)
            .mount(server)
            .await;
        let messages = self.messages.clone();
        let chats = self.chats.clone();
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/chats/\d+/$"))
            .respond_with(move |request: &Request| {
                let id = chat_id(request);
                let Some(found) = messages.get(&id) else {
                    return ResponseTemplate::new(404).set_body_string("Chat not found");
                };
                let query = query_of(request);
                let limit = usize::try_from(number(&query, "limit", 50)).unwrap();
                let older: Vec<&Value> = match query
                    .get("before")
                    .and_then(|before| before.parse::<i64>().ok())
                {
                    Some(before) => found
                        .iter()
                        .filter(|message| message["id"].as_i64().unwrap() < before)
                        .collect(),
                    None => found.iter().collect(),
                };
                let page: Vec<Value> = older
                    .iter()
                    .skip(older.len().saturating_sub(limit))
                    .map(|m| (*m).clone())
                    .collect();
                let has_more = older.len() > page.len();
                let header = chats
                    .iter()
                    .find(|chat| chat["id"] == id)
                    .cloned()
                    .unwrap_or_else(|| chat_view(id, &format!("Conversation {id}"), 0, 3));
                ResponseTemplate::new(200).set_body_json(json!({
                    "chat": header, "messages": page, "has_more": has_more,
                    "next_before": if has_more { page[0]["id"].clone() } else { Value::Null },
                    "next_since": "2026-09-15T09:00:00Z", "next_since_id": 0,
                }))
            })
            .with_priority(10)
            .mount(server)
            .await;
        let directory = self.directory.clone();
        Mock::given(method("GET"))
            .and(path("/api/v1/user/"))
            .respond_with(move |request: &Request| {
                let query = query_of(request);
                let users: Vec<Value> = match query.get("ids") {
                    Some(ids) => ids
                        .split(',')
                        .filter_map(|id| id.parse::<i64>().ok())
                        .filter(|id| directory.contains(id))
                        .map(directory_user)
                        .collect(),
                    None => directory.iter().map(|id| directory_user(*id)).collect(),
                };
                ResponseTemplate::new(200).set_body_json(json!({ "users": users }))
            })
            .with_priority(10)
            .mount(server)
            .await;
    }
}

/// The calls the upstream server received, as `METHOD path?query`.
pub async fn calls(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| {
            let query = request
                .url
                .query()
                .map_or(String::new(), |query| format!("?{query}"));
            format!("{} {}{query}", request.method, request.url.path())
        })
        .collect()
}

/// The JSON bodies the upstream server received on `method path`.
pub async fn bodies(server: &MockServer, verb: &str, url_path: &str) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == url_path)
        .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
        .collect()
}

/// An answer of the app: status, headers and JSON body.
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

/// Sends `request` (a `TestRequest::to_request()`) to `service` and reads the answer.
pub async fn send<S, R, B>(service: &S, request: R) -> Answer
where
    S: Service<R, Response = ServiceResponse<B>, Error = actix_web::Error>,
    B: actix_web::body::MessageBody,
{
    let response = call_service(service, request).await;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = read_body(response).await;
    Answer {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// Checks the error envelope of `answer`: its status and code.
pub fn assert_error(answer: &Answer, status: u16, code: &str) {
    assert_eq!(answer.status, status, "{:#}", answer.body);
    assert_eq!(answer.body["error"]["code"], code, "{:#}", answer.body);
    assert!(answer.body["error"]["message"].is_string());
    assert!(answer.body["error"]["details"].is_array());
}

/// A JSON response of `status`.
pub fn reply(status: u16, body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}
