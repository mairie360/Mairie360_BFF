//! Messaging module: conversations, messages, the messaging profile, contacts, bootstrap and attachments against a
//! wiremock Message API and Core API. Every answer is checked against the contract.

#[path = "support/message.rs"]
mod message_support;
mod support;

use std::collections::HashMap;

use actix_web::http::header;
use actix_web::test::{init_service, TestRequest};
use bff_mairie360::app;
use message_support::{
    assert_error, auth, bodies, calls, chat_view, direct_chat_view, message_view, reply, send,
    Scenario, AGENT, SOPHIE, THOMAS,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, with_env};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The upstream server with `scenario` mounted (the directory knows the three test agents unless set).
async fn upstream(mut scenario: Scenario) -> MockServer {
    if scenario.directory.is_empty() {
        scenario.directory = vec![AGENT, SOPHIE, THOMAS];
    }
    let server = MockServer::start().await;
    scenario.mount(&server).await;
    server
}

/// Runs `test` with the upstream at `server` and the limiter of the business references off.
async fn run<F: std::future::Future<Output = ()>>(server: &MockServer, test: F) {
    temp_env::async_with_vars(
        [("RATE_LIMIT_ENABLED", Some("false"))],
        with_env(Some(&server.uri()), test),
    )
    .await;
}

fn get(uri: &str, user: Option<i64>) -> TestRequest {
    with_user(TestRequest::get().uri(uri), user)
}

fn with_user(request: TestRequest, user: Option<i64>) -> TestRequest {
    match user {
        Some(id) => request.insert_header((header::AUTHORIZATION, auth(id))),
        None => request,
    }
}

fn post(uri: &str, user: Option<i64>, body: &Value) -> TestRequest {
    with_user(TestRequest::post().uri(uri).set_json(body), user)
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

fn v2_defaults(mut message: Value) -> Value {
    for (key, value) in [
        ("kind", json!("user")),
        ("deleted", json!(false)),
        ("mentionsEveryone", json!(false)),
        ("groupMentions", json!([])),
        ("links", json!([])),
        ("reactions", json!([])),
    ] {
        message[key] = value;
    }
    message
}

// --- Conversations ---

#[actix_web::test]
#[serial]
async fn get_conversations_lists_one_page_with_one_message_api_call() {
    let server = upstream(Scenario {
        chats: vec![
            chat_view(4, "Équipe communication", 3, 8),
            chat_view(5, "Conseil municipal", 0, 1),
            direct_chat_view(6, SOPHIE, "Sophie Leroy", 1),
        ],
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        // A `bearer` scheme in any case and extra spaces: the normalised header is forwarded.
        let token = support::token(AGENT, "User");
        let answer = send(
            &app,
            TestRequest::get()
                .uri("/conversations")
                .insert_header((header::AUTHORIZATION, format!("bearer   {token}")))
                .to_request(),
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_contract("GET", "/conversations", 200, &answer.body);
        assert_eq!(
            answer.body,
            json!({ "conversations": [
                { "id": "conversation-4", "name": "Équipe communication", "department": "8 membres", "kind": "group", "initials": "ÉC", "unreadCount": 3, "memberCount": 8 },
                { "id": "conversation-5", "name": "Conseil municipal", "department": "1 membre", "kind": "group", "initials": "CM", "unreadCount": 0, "memberCount": 1 },
                { "id": "conversation-6", "name": "Sophie Leroy", "kind": "direct", "contactId": "user-8", "initials": "SL", "unreadCount": 1, "memberCount": 2 },
            ] })
        );
        assert_eq!(calls(&server).await, ["GET /api/v1/chats/?limit=20&offset=0"]);
        let received = server.received_requests().await.unwrap();
        assert_eq!(
            received[0].headers.get("authorization").unwrap().to_str().unwrap(),
            format!("Bearer {token}")
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn get_conversations_paginates_with_the_cursor_and_hands_the_search_over() {
    let chats = (1..=5)
        .map(|id| chat_view(id, &format!("Conversation {id}"), 0, 3))
        .collect();
    let server = upstream(Scenario {
        chats,
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let first = send(
            &app,
            get("/conversations?limit=2", Some(AGENT)).to_request(),
        )
        .await;
        let second = send(
            &app,
            get("/conversations?limit=2&cursor=2", Some(AGENT)).to_request(),
        )
        .await;
        let last = send(
            &app,
            get("/conversations?limit=2&cursor=4", Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(
            ids(&first.body["conversations"]),
            ["conversation-1", "conversation-2"]
        );
        assert_eq!(ids(&last.body["conversations"]), ["conversation-5"]);
        assert_eq!(first.body["nextCursor"], "2");
        assert_eq!(second.body["nextCursor"], "4");
        assert!(last.body.get("nextCursor").is_none());
        let searched = send(
            &app,
            get("/conversations?search=%20Conversation%203%20", Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(ids(&searched.body["conversations"]), ["conversation-3"]);
        assert_eq!(
            calls(&server).await,
            [
                "GET /api/v1/chats/?limit=2&offset=0",
                "GET /api/v1/chats/?limit=2&offset=2",
                "GET /api/v1/chats/?limit=2&offset=4",
                "GET /api/v1/chats/?limit=20&offset=0&search=Conversation+3",
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn get_conversations_refuses_an_invalid_query_before_calling_message_api() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        for (query, path, message) in [
            (
                "?limit=31",
                "query.limit",
                "Too big: expected number to be <=30",
            ),
            (
                "?limit=0",
                "query.limit",
                "Too small: expected number to be >=1",
            ),
            (
                "?limit=beaucoup",
                "query.limit",
                "Invalid input: expected number, received NaN",
            ),
            (
                "?cursor=abc",
                "query.cursor",
                "must be the nextCursor of a previous page",
            ),
            (
                "?search=a%00b",
                "query.search",
                "must not contain control characters",
            ),
            (
                "?cursor=1&cursor=2",
                "query.cursor",
                "Invalid input: expected string, received array",
            ),
        ] {
            let answer = send(
                &app,
                get(&format!("/conversations{query}"), Some(AGENT)).to_request(),
            )
            .await;
            assert_error(&answer, 400, "BAD_REQUEST");
            assert_contract("GET", "/conversations", 400, &answer.body);
            assert_eq!(
                answer.body["error"]["details"],
                json!([{ "path": path, "message": message }]),
                "{query}"
            );
        }
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn every_session_bound_route_answers_401_without_a_bearer_before_any_upstream_call() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        let operations: [(&str, &str, &str); 26] = [
            ("GET", "/conversations", "/conversations"),
            (
                "GET",
                "/conversations/conversation-4",
                "/conversations/{conversationId}",
            ),
            (
                "DELETE",
                "/conversations/conversation-4",
                "/conversations/{conversationId}",
            ),
            (
                "POST",
                "/conversations/conversation-4/read",
                "/conversations/{conversationId}/read",
            ),
            (
                "GET",
                "/conversations/conversation-4/messages",
                "/conversations/{conversationId}/messages",
            ),
            (
                "POST",
                "/conversations/conversation-4/messages",
                "/conversations/{conversationId}/messages",
            ),
            (
                "PATCH",
                "/conversations/4/messages/5",
                "/conversations/{conversationId}/messages/{messageId}",
            ),
            (
                "DELETE",
                "/conversations/4/messages/5",
                "/conversations/{conversationId}/messages/{messageId}",
            ),
            (
                "POST",
                "/conversations/4/messages/5/reactions",
                "/conversations/{conversationId}/messages/{messageId}/reactions",
            ),
            (
                "DELETE",
                "/conversations/4/messages/5/reactions",
                "/conversations/{conversationId}/messages/{messageId}/reactions",
            ),
            (
                "GET",
                "/conversations/4/members",
                "/conversations/{conversationId}/members",
            ),
            (
                "POST",
                "/conversations/4/members",
                "/conversations/{conversationId}/members",
            ),
            (
                "DELETE",
                "/conversations/4/members/8",
                "/conversations/{conversationId}/members/{userId}",
            ),
            (
                "POST",
                "/conversations/4/leave",
                "/conversations/{conversationId}/leave",
            ),
            (
                "GET",
                "/conversations/4/search",
                "/conversations/{conversationId}/search",
            ),
            (
                "GET",
                "/conversations/4/mention-suggestions",
                "/conversations/{conversationId}/mention-suggestions",
            ),
            ("POST", "/direct-messages", "/direct-messages"),
            ("POST", "/groups", "/groups"),
            ("GET", "/messaging/me", "/messaging/me"),
            ("GET", "/contacts", "/contacts"),
            ("GET", "/messaging/bootstrap", "/messaging/bootstrap"),
            (
                "POST",
                "/conversations/4/attachments",
                "/conversations/{conversationId}/attachments",
            ),
            (
                "GET",
                "/conversations/4/attachments/attachment-31",
                "/conversations/{conversationId}/attachments/{attachmentId}",
            ),
            ("GET", "/business-references", "/business-references"),
            ("GET", "/link-suggestions", "/link-suggestions"),
            ("GET", "/ws", "/ws"),
        ];
        let credentials: [Option<(&str, String)>; 5] = [
            None,
            Some(("authorization", "Basic YWdlbnQ6c2VjcmV0".to_owned())),
            Some(("authorization", support::token(AGENT, "User"))),
            Some(("authorization", "Bearer".to_owned())),
            Some((
                "cookie",
                format!("accessToken={}", support::token(AGENT, "User")),
            )),
        ];
        for (verb, uri, template) in operations {
            for credential in &credentials {
                let mut request = TestRequest::default()
                    .method(verb.parse().unwrap())
                    .uri(uri)
                    .set_json(json!({ "content": "Bonjour" }));
                if let Some((name, value)) = credential {
                    request = request.insert_header((*name, value.as_str()));
                }
                let answer = send(&app, request.to_request()).await;
                assert_error(&answer, 401, "UNAUTHORIZED");
                assert_contract(verb, template, 401, &answer.body);
                assert_eq!(
                    answer.headers.get(header::CACHE_CONTROL).unwrap(),
                    "no-store",
                    "{verb} {uri}"
                );
            }
        }
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn an_unknown_route_of_the_module_is_a_json_404_with_a_session() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        let patch_me = send(
            &app,
            with_user(
                TestRequest::patch()
                    .uri("/messaging/me")
                    .set_json(json!({ "city": "Lyon" })),
                Some(AGENT),
            )
            .to_request(),
        )
        .await;
        assert_error(&patch_me, 404, "NOT_FOUND");
        assert_eq!(
            patch_me.headers.get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        // The former Server-Sent Events stream is gone.
        let stream = send(&app, get("/stream", Some(AGENT)).to_request()).await;
        assert_error(&stream, 404, "NOT_FOUND");
        let unknown = send(
            &app,
            get("/conversations/4/unknown", Some(AGENT)).to_request(),
        )
        .await;
        assert_error(&unknown, 404, "NOT_FOUND");
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn delete_conversation_makes_the_caller_leave_and_maps_a_non_member_to_404() {
    let server = upstream(Scenario::default()).await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/4/users/7/"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/5/users/7/"))
        .respond_with(ResponseTemplate::new(400).set_body_string("not a member"))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/6/users/7/"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let deleted = send(
            &app,
            with_user(TestRequest::delete().uri("/conversations/conversation-4"), Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(deleted.status, 200);
        assert_contract("DELETE", "/conversations/{conversationId}", 200, &deleted.body);
        assert_eq!(deleted.body, json!({ "deleted": true, "conversationId": "conversation-4" }));
        let not_member =
            send(&app, with_user(TestRequest::delete().uri("/conversations/5"), Some(AGENT)).to_request()).await;
        assert_error(&not_member, 404, "NOT_FOUND");
        assert_eq!(not_member.body["error"]["message"], "Conversation not found");
        let forbidden =
            send(&app, with_user(TestRequest::post().uri("/conversations/6/leave"), Some(AGENT)).to_request()).await;
        assert_error(&forbidden, 403, "FORBIDDEN");
        let left =
            send(&app, with_user(TestRequest::post().uri("/conversations/4/leave"), Some(AGENT)).to_request()).await;
        assert_eq!(left.status, 204);
        let invalid =
            send(&app, with_user(TestRequest::delete().uri("/conversations/general"), Some(AGENT)).to_request()).await;
        assert_error(&invalid, 400, "BAD_REQUEST");
        assert_eq!(
            invalid.body["error"]["details"],
            json!([{ "path": "params.conversationId", "message": "Expected a conversation identifier" }])
        );
        assert_eq!(calls(&server).await.len(), 4);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mark_as_read_acknowledges_up_to_the_given_or_the_latest_message() {
    let mut messages = HashMap::new();
    messages.insert(
        4,
        vec![
            message_view(41, SOPHIE, &json!({})),
            message_view(42, SOPHIE, &json!({})),
        ],
    );
    messages.insert(5, Vec::new());
    let server = upstream(Scenario {
        messages,
        ..Scenario::default()
    })
    .await;
    Mock::given(method("POST"))
        .and(path_regex(r"^/api/v1/chats/\d+/read/$"))
        .respond_with(reply(200, &json!({ "unread_count": 2 })))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let given = send(
            &app,
            post("/conversations/conversation-4/read", Some(AGENT), &json!({ "readUntilMessageId": "message-42" }))
                .to_request(),
        )
        .await;
        assert_eq!(given.status, 200);
        assert_contract("POST", "/conversations/{conversationId}/read", 200, &given.body);
        assert_eq!(given.body, json!({ "conversationId": "conversation-4", "unreadCount": 2 }));
        // No body: up to the latest message; the raw id of the request is echoed.
        let latest = send(
            &app,
            with_user(TestRequest::post().uri("/conversations/4/read"), Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(latest.body["conversationId"], "4");
        let empty = send(&app, post("/conversations/5/read", Some(AGENT), &json!({})).to_request()).await;
        assert_eq!(empty.body, json!({ "conversationId": "5", "unreadCount": 0 }));
        let unknown = send(&app, post("/conversations/99/read", Some(AGENT), &json!({})).to_request()).await;
        assert_error(&unknown, 404, "NOT_FOUND");
        let invalid = send(
            &app,
            post("/conversations/4/read", Some(AGENT), &json!({ "readUntilMessageId": "John Doe" })).to_request(),
        )
        .await;
        assert_eq!(
            invalid.body["error"]["details"],
            json!([{ "path": "body.readUntilMessageId", "message": "Expected a message identifier" }])
        );
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/read/").await,
            [json!({ "readUntilMessageId": 42 }), json!({ "readUntilMessageId": 42 })]
        );
        assert_eq!(
            calls(&server).await,
            [
                "POST /api/v1/chats/4/read/",
                "GET /api/v1/chats/4/?limit=1",
                "POST /api/v1/chats/4/read/",
                "GET /api/v1/chats/5/?limit=1",
                // A 404 is not retried.
                "GET /api/v1/chats/99/?limit=1",
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mark_as_read_maps_the_message_api_errors() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        for (upstream_status, status, code) in [
            (404, 404, "NOT_FOUND"),
            (403, 403, "FORBIDDEN"),
            (401, 401, "UNAUTHORIZED"),
            (500, 502, "BAD_GATEWAY"),
            (409, 502, "BAD_GATEWAY"),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .and(path("/api/v1/chats/4/read/"))
                .respond_with(
                    ResponseTemplate::new(upstream_status).set_body_string("Database error."),
                )
                .mount(&server)
                .await;
            let answer = send(
                &app,
                post(
                    "/conversations/conversation-4/read",
                    Some(AGENT),
                    &json!({ "readUntilMessageId": 42 }),
                )
                .to_request(),
            )
            .await;
            assert_error(&answer, status, code);
            assert_contract(
                "POST",
                "/conversations/{conversationId}/read",
                status,
                &answer.body,
            );
            assert!(!answer.body.to_string().contains("Database error"));
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_groups_creates_a_chat_with_the_numeric_member_ids_and_never_retries() {
    let server = upstream(Scenario::default()).await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/"))
        .respond_with(reply(200, &json!({ "id": 18 })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(
            &app,
            post("/groups", Some(AGENT), &json!({ "name": "Équipe voirie", "memberIds": ["user-8", 9] })).to_request(),
        )
        .await;
        assert_eq!(answer.status, 201);
        assert_contract("POST", "/groups", 201, &answer.body);
        assert_eq!(
            answer.body,
            json!({ "conversation": { "id": "conversation-18", "name": "Équipe voirie", "department": "3 membres", "kind": "group", "initials": "ÉV", "unreadCount": 0, "memberCount": 3 } })
        );
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/").await,
            [json!({ "name": "Équipe voirie", "members": [8, 9] })]
        );
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/"))
            .respond_with(reply(422, &json!({ "error": "duplicate key value violates unique constraint \"chats_pkey\"" })))
            .mount(&server)
            .await;
        let failed = send(
            &app,
            post("/groups", Some(AGENT), &json!({ "name": "Équipe", "memberIds": [8] })).to_request(),
        )
        .await;
        assert_error(&failed, 502, "BAD_GATEWAY");
        assert_eq!(failed.body["error"]["details"], json!([]));
        assert!(!failed.body.to_string().contains("chats_pkey"));
        assert_eq!(bodies(&server, "POST", "/api/v1/chats/").await.len(), 2);
    })
    .await;
}

// --- Messages ---

#[actix_web::test]
#[serial]
async fn get_conversation_opens_it_with_its_members_and_one_page_of_messages() {
    let long = "x".repeat(100);
    let mut messages = HashMap::new();
    messages.insert(
        4,
        vec![
            message_view(40, SOPHIE, &json!({ "content": "Ancien", "created_at": "2026-09-15T08:00:00Z" })),
            message_view(41, AGENT, &json!({ "content": "Mon message", "created_at": "2026-09-15T09:00:00Z" })),
            message_view(42, SOPHIE, &json!({
                "content": "Réponse reçue", "created_at": "2026-09-15T09:01:00Z", "citation": 40,
                "quoted": { "id": 40, "sender_id": SOPHIE, "excerpt": long, "deleted": false },
            })),
        ],
    );
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe communication", 1, 2)],
        messages,
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/conversations/conversation-4?limit=2", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200);
        assert_contract("GET", "/conversations/{conversationId}", 200, &answer.body);
        let mut sequence = calls(&server).await;
        sequence.sort();
        assert_eq!(
            sequence,
            ["GET /api/v1/chats/4/?limit=2", "GET /api/v1/chats/4/users/?limit=100&offset=0"]
        );
        assert_eq!(
            answer.body["conversation"],
            json!({
                "id": "conversation-4", "name": "Équipe communication", "department": "2 membres", "kind": "group", "initials": "ÉC",
                "lastMessage": "Réponse reçue", "lastMessageAt": "2026-09-15T09:01:00Z", "unreadCount": 1, "memberCount": 2,
            })
        );
        assert_eq!(
            answer.body["participants"],
            json!([
                { "id": "user-7", "name": "Agent Test", "initials": "AT", "presence": "offline" },
                { "id": "user-8", "name": "Sophie Leroy", "initials": "SL", "presence": "offline" },
            ])
        );
        let mut quoted = v2_defaults(json!({
            "id": "message-42", "conversationId": "conversation-4", "content": "Réponse reçue", "sentAt": "2026-09-15T09:01:00Z",
            "authorId": "user-8", "authorName": "Sophie Leroy", "direction": "incoming", "attachments": [], "mentions": [],
        }));
        quoted["citation"] = json!("message-40");
        quoted["quoted"] = json!({ "id": "message-40", "authorId": "user-8", "authorName": "Sophie Leroy", "excerpt": long, "deleted": false });
        assert_eq!(
            answer.body["messages"],
            json!([
                v2_defaults(json!({
                    "id": "message-41", "conversationId": "conversation-4", "content": "Mon message", "sentAt": "2026-09-15T09:00:00Z",
                    "authorId": "user-7", "authorName": "Agent Test", "direction": "outgoing", "attachments": [], "mentions": [],
                })),
                quoted,
            ])
        );
        assert_eq!(answer.body["hasMore"], true);
        assert_eq!(answer.body["nextCursor"], "41");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn get_messages_goes_back_page_by_page_and_validates_its_query() {
    let messages: Vec<Value> = (10..15)
        .map(|id| message_view(id, 99, &json!({})))
        .collect();
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe", 0, 3)],
        messages: HashMap::from([(4, messages)]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        directory: vec![AGENT, SOPHIE, THOMAS],
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let latest = send(
            &app,
            get(
                "/conversations/conversation-4/messages?limit=2",
                Some(AGENT),
            )
            .to_request(),
        )
        .await;
        let older = send(
            &app,
            get("/conversations/4/messages?limit=2&before=13", Some(AGENT)).to_request(),
        )
        .await;
        let oldest = send(
            &app,
            get("/conversations/4/messages?limit=2&before=11", Some(AGENT)).to_request(),
        )
        .await;
        for page in [&latest, &older, &oldest] {
            assert_eq!(page.status, 200);
            assert_contract(
                "GET",
                "/conversations/{conversationId}/messages",
                200,
                &page.body,
            );
            assert!(page.body.get("participants").is_none());
            // A former member (99) keeps its id, without a name.
            assert!(page.body["messages"][0].get("authorName").is_none());
            assert_eq!(page.body["messages"][0]["authorId"], "user-99");
        }
        assert_eq!(ids(&latest.body["messages"]), ["message-13", "message-14"]);
        assert_eq!(ids(&older.body["messages"]), ["message-11", "message-12"]);
        assert_eq!(ids(&oldest.body["messages"]), ["message-10"]);
        assert_eq!(latest.body["nextCursor"], "13");
        assert!(oldest.body.get("nextCursor").is_none());
        // The author's name only comes from the members: no directory read for it.
        assert!(!calls(&server)
            .await
            .iter()
            .any(|call| call.starts_with("GET /api/v1/user/")));
        server.reset().await;
        for query in [
            "before=2026-06-23T12:32:00Z",
            "before=message-41",
            "limit=101",
            "limit=1.5",
            "limit=-1",
        ] {
            let answer = send(
                &app,
                get(&format!("/conversations/4/messages?{query}"), Some(AGENT)).to_request(),
            )
            .await;
            assert_error(&answer, 400, "BAD_REQUEST");
            assert_contract(
                "GET",
                "/conversations/{conversationId}/messages",
                400,
                &answer.body,
            );
        }
        let wrong_kind = send(
            &app,
            get("/conversations/user-4/messages", Some(AGENT)).to_request(),
        )
        .await;
        assert_error(&wrong_kind, 400, "BAD_REQUEST");
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn get_messages_reads_thirty_messages_by_default_and_maps_upstream_failures() {
    let server = upstream(Scenario {
        messages: HashMap::from([(
            4,
            (100..145)
                .map(|id| message_view(id, SOPHIE, &json!({})))
                .collect(),
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(
            &app,
            get("/conversations/4/messages", Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(answer.body["messages"].as_array().unwrap().len(), 30);
        let unknown = send(
            &app,
            get("/conversations/conversation-77", Some(AGENT)).to_request(),
        )
        .await;
        assert_error(&unknown, 404, "NOT_FOUND");
        assert_contract("GET", "/conversations/{conversationId}", 404, &unknown.body);
        server.reset().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/chats/4/"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Database error"))
            .mount(&server)
            .await;
        let failed = send(&app, get("/conversations/4", Some(AGENT)).to_request()).await;
        assert_error(&failed, 502, "BAD_GATEWAY");
        assert!(!failed.body.to_string().contains("Database error"));
        server.reset().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/chats/4/"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let refused = send(&app, get("/conversations/4", Some(AGENT)).to_request()).await;
        assert_error(&refused, 401, "UNAUTHORIZED");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_message_sends_a_contract_valid_body_and_answers_the_outgoing_message() {
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe communication", 0, 2)],
        messages: HashMap::from([(
            4,
            vec![message_view(
                40,
                SOPHIE,
                &json!({ "content": "Question ?" }),
            )],
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/messages/"))
        .respond_with(reply(
            200,
            &json!({ "id": 31, "message": message_view(31, AGENT, &json!({
                "content": "Bonjour à tous", "citation": 40, "mentions": [8], "mentions_everyone": true,
                "quoted": { "id": 40, "sender_id": SOPHIE, "excerpt": "Question ?", "deleted": false },
            })) }),
        ))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(
            &app,
            post(
                "/conversations/4/messages",
                Some(AGENT),
                &json!({
                    "content": "Bonjour à tous", "attachmentIds": [], "mentionIds": ["user-8"], "mentionEveryone": true,
                    "groupMentionIds": ["group-4", 5], "links": [{ "id": "task-3" }], "replyTo": "message-40",
                }),
            )
            .to_request(),
        )
        .await;
        assert_eq!(answer.status, 201, "{:#}", answer.body);
        assert_contract("POST", "/conversations/{conversationId}/messages", 201, &answer.body);
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/messages/").await,
            [json!({
                "content": "Bonjour à tous", "citation": 40, "mentions": [8], "mentions_everyone": true,
                "group_mentions": [4, 5], "links": [{ "kind": "task", "id": 3 }],
            })]
        );
        let message = &answer.body["message"];
        assert_eq!(message["conversationId"], "conversation-4");
        assert_eq!(message["direction"], "outgoing");
        assert_eq!(message["citation"], "message-40");
        assert_eq!(message["mentions"], json!([{ "id": "user-8", "name": "Sophie Leroy" }]));
        assert_eq!(
            message["quoted"],
            json!({ "id": "message-40", "authorId": "user-8", "authorName": "Sophie Leroy", "excerpt": "Question ?", "deleted": false })
        );
        assert_eq!(answer.body["conversation"]["lastMessage"], "Bonjour à tous");
        let mut sequence = calls(&server).await;
        sequence.sort();
        assert_eq!(
            sequence,
            [
                "GET /api/v1/chats/4/?limit=1",
                "GET /api/v1/chats/4/users/?limit=100&offset=0",
                "POST /api/v1/chats/4/messages/",
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_message_validates_its_body_issue_by_issue() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        let cases: Vec<(Value, Value)> = vec![
            (json!({ "content": 42 }), json!([{ "path": "body.content", "message": "Invalid input: expected string, received number" }])),
            (json!({ "text": "Mauvais champ" }), json!([{ "path": "body.content", "message": "Invalid input: expected string, received undefined" }])),
            (json!({ "content": "" }), json!([{ "path": "body.content", "message": "Too small: expected string to have >=1 characters" }])),
            (
                json!({ "content": format!("<{}", "a".repeat(5000)) }),
                json!([
                    { "path": "body.content", "message": "Too big: expected string to have <=5000 characters" },
                    { "path": "body.content", "message": "Must not contain < or >" },
                ]),
            ),
            (
                json!({ "content": "Onze fichiers", "attachmentIds": (1..=11).collect::<Vec<_>>() }),
                json!([{ "path": "body.attachmentIds", "message": "Too big: expected array to have <=10 items" }]),
            ),
            (
                json!({ "content": "", "attachmentIds": [] }),
                json!([{ "path": "body.content", "message": "Too small: expected string to have >=1 characters" }]),
            ),
            (
                json!({ "content": "", "attachmentIds": ["fichier-1"] }),
                json!([
                    { "path": "body.content", "message": "Too small: expected string to have >=1 characters" },
                    { "path": "body.attachmentIds.0", "message": "Expected a attachment identifier" },
                ]),
            ),
            (
                json!({ "content": "x", "mentionIds": ["user-8", "inconnu"], "links": [{ "id": "folder-1" }, 3], "replyTo": 0 }),
                json!([
                    { "path": "body.mentionIds.1", "message": "Expected a user identifier" },
                    { "path": "body.links.0.id", "message": "Expected project-<id>, task-<id> or event-<id>" },
                    { "path": "body.links.1", "message": "Invalid input: expected object, received number" },
                    { "path": "body.replyTo", "message": "Too small: expected number to be >0" },
                ]),
            ),
            (
                json!({ "content": "x", "mentionEveryone": "yes", "groupMentionIds": null }),
                json!([
                    { "path": "body.mentionEveryone", "message": "Invalid input: expected boolean, received string" },
                    { "path": "body.groupMentionIds", "message": "Invalid input: expected array, received null" },
                ]),
            ),
            (json!(["content"]), json!([{ "path": "body", "message": "Invalid input: expected object, received array" }])),
        ];
        for (body, details) in cases {
            let answer = send(&app, post("/conversations/4/messages", Some(AGENT), &body).to_request()).await;
            assert_error(&answer, 400, "BAD_REQUEST");
            assert_eq!(answer.body["error"]["message"], "Validation failed");
            assert_eq!(answer.body["error"]["details"], details, "{body}");
            assert_contract("POST", "/conversations/{conversationId}/messages", 400, &answer.body);
        }
        // A body that is not JSON is `undefined` for the schema.
        let text = send(
            &app,
            with_user(
                TestRequest::post().uri("/conversations/4/messages").insert_header((header::CONTENT_TYPE, "text/plain")).set_payload("hi"),
                Some(AGENT),
            )
            .to_request(),
        )
        .await;
        assert_eq!(
            text.body["error"]["details"],
            json!([{ "path": "body", "message": "Invalid input: expected object, received undefined" }])
        );
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_direct_message_finds_the_conversation_then_posts_in_it() {
    let server = upstream(Scenario {
        chats: vec![direct_chat_view(21, SOPHIE, "Sophie Leroy", 0)],
        messages: HashMap::from([(21, Vec::new())]),
        members: HashMap::from([(21, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/direct/"))
        .respond_with(reply(200, &json!({ "id": 21, "created": false })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/21/messages/"))
        .respond_with(reply(
            200,
            &json!({ "id": 50, "message": message_view(50, AGENT, &json!({ "content": "Bonjour Sophie", "links": [{ "kind": "project", "id": 12 }] })) }),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/12/"))
        .respond_with(reply(
            200,
            &json!({ "project": { "id": 12, "name": "Médiathèque" } }),
        ))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(
            &app,
            post(
                "/direct-messages",
                Some(AGENT),
                &json!({ "recipientId": "user-8", "message": "Bonjour Sophie", "links": [{ "id": "project-12" }] }),
            )
            .to_request(),
        )
        .await;
        assert_eq!(answer.status, 201, "{:#}", answer.body);
        assert_contract("POST", "/direct-messages", 201, &answer.body);
        assert_eq!(bodies(&server, "POST", "/api/v1/chats/direct/").await, [json!({ "contact_id": 8 })]);
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/21/messages/").await,
            [json!({ "content": "Bonjour Sophie", "links": [{ "kind": "project", "id": 12 }] })]
        );
        assert_eq!(answer.body["conversation"]["id"], answer.body["message"]["conversationId"]);
        assert_eq!(answer.body["conversation"]["contactId"], "user-8");
        assert_eq!(
            answer.body["message"]["links"],
            json!([{ "id": "project-12", "kind": "project", "title": "Médiathèque" }])
        );
        assert!(!calls(&server).await.iter().any(|call| call.starts_with("GET /api/v1/chats/?")));
        let to_self = send(
            &app,
            post("/direct-messages", Some(AGENT), &json!({ "recipientId": AGENT, "message": "Note" })).to_request(),
        )
        .await;
        assert_error(&to_self, 400, "BAD_REQUEST");
        assert_eq!(to_self.body["error"]["message"], "A direct message cannot be sent to oneself");
        let invalid = send(
            &app,
            post("/direct-messages", Some(AGENT), &json!({ "recipientId": "conversation-8" })).to_request(),
        )
        .await;
        assert_eq!(
            invalid.body["error"]["details"],
            json!([
                { "path": "body.recipientId", "message": "Expected a user identifier" },
                { "path": "body.message", "message": "Invalid input: expected string, received undefined" },
            ])
        );
        assert_eq!(bodies(&server, "POST", "/api/v1/chats/direct/").await.len(), 1);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_direct_message_maps_the_failures_of_the_find_or_create_and_of_the_post() {
    let server = upstream(Scenario {
        chats: vec![direct_chat_view(21, SOPHIE, "Sophie Leroy", 0)],
        messages: HashMap::from([(21, Vec::new())]),
        members: HashMap::from([(21, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let body = json!({ "recipientId": 8, "message": "Bonjour" });
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/direct/"))
            .respond_with(ResponseTemplate::new(404).set_body_string("Database error chats"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let not_found = send(
            &app,
            post("/direct-messages", Some(AGENT), &body).to_request(),
        )
        .await;
        assert_error(&not_found, 502, "BAD_GATEWAY");
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/direct/"))
            .respond_with(reply(200, &json!({ "id": 21, "created": true })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/21/messages/"))
            .respond_with(ResponseTemplate::new(400).set_body_string("link not readable"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let refused = send(
            &app,
            post("/direct-messages", Some(AGENT), &body).to_request(),
        )
        .await;
        assert_error(&refused, 400, "BAD_REQUEST");
        assert_contract("POST", "/direct-messages", 400, &refused.body);
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/21/messages/"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Database error messages"))
            .mount(&server)
            .await;
        let failed = send(
            &app,
            post("/direct-messages", Some(AGENT), &body).to_request(),
        )
        .await;
        assert_error(&failed, 502, "BAD_GATEWAY");
        assert!(!failed.body.to_string().contains("Database error"));
        // A write is never retried.
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/21/messages/")
                .await
                .len(),
            2
        );
    })
    .await;
}

// --- Profile, contacts, bootstrap, attachments ---

#[actix_web::test]
#[serial]
async fn messaging_me_resolves_the_token_subject_in_the_directory() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        let sophie = send(&app, get("/messaging/me", Some(SOPHIE)).to_request()).await;
        assert_eq!(sophie.status, 200);
        assert_contract("GET", "/messaging/me", 200, &sophie.body);
        assert_eq!(
            sophie.body,
            json!({ "currentUser": { "id": "user-8", "name": "Sophie Leroy", "email": "sophie.leroy@mairie360.fr", "role": "User" } })
        );
        let thomas = send(&app, get("/messaging/me", Some(THOMAS)).to_request()).await;
        assert_eq!(thomas.body["currentUser"], json!({ "id": "user-9", "name": "Thomas Bernard", "role": "User" }));
        assert_eq!(
            calls(&server).await,
            ["GET /api/v1/user/?ids=8", "GET /api/v1/user/?ids=9"]
        );
        let unknown = send(&app, get("/messaging/me", Some(404)).to_request()).await;
        assert_error(&unknown, 401, "UNAUTHORIZED");
        assert_eq!(unknown.body["error"]["message"], "Authenticated user not found");
        assert_contract("GET", "/messaging/me", 401, &unknown.body);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn contacts_list_the_directory_without_the_caller() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        let app = init_service(app()).await;
        let all = send(&app, get("/contacts", Some(AGENT)).to_request()).await;
        assert_eq!(all.status, 200);
        assert_contract("GET", "/contacts", 200, &all.body);
        assert_eq!(
            all.body["contacts"],
            json!([
                { "id": "user-8", "name": "Sophie Leroy", "initials": "SL", "presence": "offline", "email": "sophie.leroy@mairie360.fr" },
                { "id": "user-9", "name": "Thomas Bernard", "initials": "TB", "presence": "offline" },
            ])
        );
        send(&app, get("/contacts?search=le&limit=5", Some(AGENT)).to_request()).await;
        assert_eq!(
            calls(&server).await.last().unwrap(),
            "GET /api/v1/user/?search=le&limit=5"
        );
        server.reset().await;
        let invalid = send(&app, get("/contacts?search=any%0D%0ASet-cookie&limit=101", Some(AGENT)).to_request()).await;
        assert_error(&invalid, 400, "BAD_REQUEST");
        assert_eq!(
            invalid.body["error"]["details"],
            json!([
                { "path": "query.search", "message": "must not contain control characters" },
                { "path": "query.limit", "message": "Too big: expected number to be <=100" },
            ])
        );
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn core_failures_of_the_messaging_screens_are_502_and_idempotent_reads_are_retried_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/user/"))
        .respond_with(ResponseTemplate::new(503).set_body_string("Database error users"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/"))
        .respond_with(reply(200, &json!({ "chats": [], "has_more": false })))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        for (route, template) in [
            ("/contacts", "/contacts"),
            ("/messaging/me", "/messaging/me"),
            ("/messaging/bootstrap", "/messaging/bootstrap"),
        ] {
            let answer = send(&app, get(route, Some(AGENT)).to_request()).await;
            assert_error(&answer, 502, "BAD_GATEWAY");
            assert_contract("GET", template, 502, &answer.body);
            assert!(!answer.body.to_string().contains("Database error"));
        }
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user/"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        send(&app, get("/messaging/me", Some(AGENT)).to_request()).await;
        assert_eq!(calls(&server).await.len(), 2);
    })
    .await;
}

/// A chat of the Message API list with its latest message, as the API now sends it.
fn chat_with_latest(mut chat: Value, content: Option<&str>, at: Option<&str>) -> Value {
    chat["last_message"] = json!(content);
    chat["last_message_at"] = json!(at);
    chat
}

/// A direct chat of the Message API list with what it tells about the contact.
fn direct_chat(id: i64, name: &str, online: bool, department: Option<&str>) -> Value {
    let mut chat = chat_view(id, name, 0, 2);
    chat["kind"] = json!("direct");
    chat["contact_id"] = json!(SOPHIE);
    chat["contact_online"] = json!(online);
    chat["contact_department"] = json!(department);
    chat
}

#[actix_web::test]
#[serial]
async fn mair_1483_the_list_tells_the_presence_and_department_of_direct_contacts() {
    let server = upstream(Scenario {
        chats: vec![
            direct_chat(5, "Sophie Martin", true, Some("Urbanisme")),
            direct_chat(6, "Julien Moreau", false, None),
            chat_view(7, "Voirie", 0, 3),
        ],
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/conversations", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/conversations", 200, &answer.body);
        let list = answer.body["conversations"].as_array().unwrap();
        assert_eq!(list[0]["presence"], "online");
        assert_eq!(list[0]["department"], "Urbanisme");
        assert_eq!(list[1]["presence"], "offline");
        assert!(list[1].get("department").is_none());
        assert!(list[2].get("presence").is_none());
        assert_eq!(list[2]["department"], "3 membres");
        // Still one upstream call for the whole list.
        assert_eq!(
            calls(&server).await,
            ["GET /api/v1/chats/?limit=20&offset=0"]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1375_list_and_bootstrap_carry_the_preview_without_opening_a_thread() {
    let server = upstream(Scenario {
        chats: vec![
            // Opened by the bootstrap: its thread is read, so the preview of the other one is the proof.
            chat_with_latest(chat_view(4, "Équipe communication", 2, 2), None, None),
            chat_with_latest(
                chat_view(5, "Conseil municipal", 0, 1),
                Some("Le dossier est prêt"),
                Some("2026-09-15T09:01:00Z"),
            ),
            // A chat without message: the keys are null upstream and absent here, never an empty preview.
            chat_with_latest(chat_view(6, "Voirie", 0, 1), None, None),
        ],
        messages: HashMap::from([(
            4,
            vec![message_view(41, SOPHIE, &json!({ "content": "Bienvenue" }))],
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/conversations", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/conversations", 200, &answer.body);
        let list = answer.body["conversations"].as_array().unwrap();
        assert_eq!(list[1]["lastMessage"], "Le dossier est prêt");
        assert_eq!(list[1]["lastMessageAt"], "2026-09-15T09:01:00Z");
        assert!(list[2].get("lastMessage").is_none() && list[2].get("lastMessageAt").is_none());
        // One call for the whole list: no thread was read to find the previews.
        assert_eq!(
            calls(&server).await,
            ["GET /api/v1/chats/?limit=20&offset=0"]
        );

        let answer = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/messaging/bootstrap", 200, &answer.body);
        let listed = answer.body["conversations"].as_array().unwrap();
        let other = listed
            .iter()
            .find(|conversation| conversation["id"] == "conversation-5")
            .unwrap();
        assert_eq!(other["lastMessage"], "Le dossier est prêt");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn bootstrap_aggregates_the_screen_and_skips_the_conversations_deleted_meanwhile() {
    let server = upstream(Scenario {
        chats: vec![
            chat_view(3, "Supprimée", 0, 2),
            chat_view(4, "Équipe communication", 2, 2),
            chat_view(5, "Conseil municipal", 0, 2),
        ],
        messages: HashMap::from([(
            4,
            vec![message_view(41, SOPHIE, &json!({ "content": "Bienvenue" }))],
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/messaging/bootstrap", 200, &answer.body);
        assert_eq!(answer.body["currentUser"]["id"], "user-7");
        assert_eq!(answer.body["activeConversationId"], "conversation-4");
        assert_eq!(
            ids(&answer.body["conversations"]),
            ["conversation-4", "conversation-5"]
        );
        assert_eq!(ids(&answer.body["contacts"]), ["user-8", "user-9"]);
        assert_eq!(answer.body["messages"][0]["content"], "Bienvenue");
        assert_eq!(answer.body["messages"][0]["direction"], "incoming");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn bootstrap_without_an_openable_conversation_answers_no_active_one() {
    let server = upstream(Scenario {
        chats: vec![
            chat_view(4, "Supprimée", 0, 2),
            chat_view(5, "Supprimée aussi", 0, 2),
        ],
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_eq!(answer.status, 200);
        assert_contract("GET", "/messaging/bootstrap", 200, &answer.body);
        assert!(answer.body.get("activeConversationId").is_none());
        assert_eq!(answer.body["conversations"], json!([]));
        assert_eq!(answer.body["messages"], json!([]));
    })
    .await;
    let empty = upstream(Scenario::default()).await;
    run(&empty, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_eq!(answer.body["messages"], json!([]));
        assert!(!calls(&empty)
            .await
            .iter()
            .any(|call| call.starts_with("GET /api/v1/chats/4")));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn bootstrap_relays_a_persistent_429_with_its_retry_after_and_a_500_as_502() {
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe communication", 0, 2)],
        members: HashMap::from([(4, vec![AGENT])]),
        ..Scenario::default()
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "30")
                .set_body_string("Too many"),
        )
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_error(&answer, 429, "TOO_MANY_REQUESTS");
        assert_eq!(answer.headers.get(header::RETRY_AFTER).unwrap(), "30");
        assert_contract("GET", "/messaging/bootstrap", 429, &answer.body);
        server.reset().await;
        Scenario {
            chats: vec![chat_view(4, "Équipe communication", 0, 2)],
            members: HashMap::from([(4, vec![AGENT])]),
            directory: vec![AGENT],
            ..Scenario::default()
        }
        .mount(&server)
        .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/chats/4/"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Database error"))
            .mount(&server)
            .await;
        let failed = send(&app, get("/messaging/bootstrap", Some(AGENT)).to_request()).await;
        assert_error(&failed, 502, "BAD_GATEWAY");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1321_a_member_signs_a_file_posts_it_and_downloads_it() {
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe communication", 0, 2)],
        messages: HashMap::from([(4, Vec::new())]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    let file = json!({ "id": 31, "file_name": "Compte rendu été.pdf", "content_type": "application/pdf", "size_bytes": 2048 });
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/attachments/"))
        .respond_with(reply(
            200,
            &json!({
                "id": 31, "upload_url": "https://storage.test/messages/4/0b6c?sig", "method": "PUT",
                "headers": { "Content-Type": "application/pdf" }, "expires_in_seconds": 900,
            }),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/messages/"))
        .respond_with(reply(
            200,
            &json!({ "id": 50, "message": message_view(50, AGENT, &json!({ "content": "", "attachments": [file] })) }),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/attachments/31/"))
        .respond_with(reply(
            200,
            &json!({
                "id": 31, "url": "https://storage.test/messages/4/0b6c?download", "file_name": "Compte rendu été.pdf",
                "content_type": "application/pdf", "size_bytes": 2048, "expires_in_seconds": 900,
            }),
        ))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let signed = send(
            &app,
            post(
                "/conversations/conversation-4/attachments",
                Some(AGENT),
                &json!({ "fileName": "  Compte rendu été.pdf ", "contentType": "application/pdf", "sizeBytes": 2048 }),
            )
            .to_request(),
        )
        .await;
        assert_eq!(signed.status, 201, "{:#}", signed.body);
        assert_contract("POST", "/conversations/{conversationId}/attachments", 201, &signed.body);
        assert_eq!(
            signed.body,
            json!({
                "id": "attachment-31", "uploadUrl": "https://storage.test/messages/4/0b6c?sig", "method": "PUT",
                "headers": { "Content-Type": "application/pdf" }, "expiresInSeconds": 900,
            })
        );
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/attachments/").await,
            [json!({ "file_name": "Compte rendu été.pdf", "content_type": "application/pdf", "size_bytes": 2048 })]
        );

        let posted = send(
            &app,
            post(
                "/conversations/4/messages",
                Some(AGENT),
                &json!({ "content": "", "attachmentIds": ["attachment-31"] }),
            )
            .to_request(),
        )
        .await;
        assert_eq!(posted.status, 201, "{:#}", posted.body);
        assert_contract("POST", "/conversations/{conversationId}/messages", 201, &posted.body);
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/messages/").await,
            [json!({ "content": "", "attachment_ids": [31] })]
        );
        assert_eq!(
            posted.body["message"]["attachments"],
            json!([{ "id": "attachment-31", "name": "Compte rendu été.pdf", "type": "application/pdf", "size": 2048 }])
        );

        let download = send(
            &app,
            get("/conversations/4/attachments/attachment-31", Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(download.status, 200, "{:#}", download.body);
        assert_contract(
            "GET",
            "/conversations/{conversationId}/attachments/{attachmentId}",
            200,
            &download.body,
        );
        assert_eq!(download.body["url"], "https://storage.test/messages/4/0b6c?download");
        assert_eq!(download.body["fileName"], "Compte rendu été.pdf");
        assert_eq!(download.body["size"], 2048);
        assert_eq!(
            download.headers.get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1321_a_file_read_with_its_message_is_listed_without_url() {
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe communication", 0, 2)],
        messages: HashMap::from([(
            4,
            vec![
                message_view(40, SOPHIE, &json!({
                    "content": "Voici le plan",
                    "attachments": [{ "id": 7, "file_name": "plan.png", "content_type": "image/png", "size_bytes": 512 }],
                })),
                message_view(41, SOPHIE, &json!({ "content": "", "deleted": true, "attachments": [] })),
            ],
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    run(&server, async {
        let app = init_service(app()).await;
        let answer = send(
            &app,
            get("/conversations/4/messages", Some(AGENT)).to_request(),
        )
        .await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract(
            "GET",
            "/conversations/{conversationId}/messages",
            200,
            &answer.body,
        );
        let messages = answer.body["messages"].as_array().unwrap();
        let with_file = messages.iter().find(|m| m["id"] == "message-40").unwrap();
        assert_eq!(
            with_file["attachments"],
            json!([{ "id": "attachment-7", "name": "plan.png", "type": "image/png", "size": 512 }])
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1321_attachments_validate_their_input_and_relay_the_refusals() {
    let server = upstream(Scenario::default()).await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/attachments/"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_string("content_type: this file type cannot be attached"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/5/attachments/"))
        .respond_with(ResponseTemplate::new(404).set_body_string("Unknown chat."))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/attachments/32/"))
        .respond_with(ResponseTemplate::new(404).set_body_string("Unknown attachment."))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/6/attachments/31/"))
        .respond_with(ResponseTemplate::new(403).set_body_string("Members only."))
        .mount(&server)
        .await;
    run(&server, async {
        let app = init_service(app()).await;
        let sign = |chat: &str, body: Value| post(&format!("/conversations/{chat}/attachments"), Some(AGENT), &body).to_request();
        for (body, issue) in [
            (json!({ "contentType": "application/pdf", "sizeBytes": 10 }), "body.fileName"),
            (json!({ "fileName": "   ", "contentType": "application/pdf", "sizeBytes": 10 }), "body.fileName"),
            (json!({ "fileName": "a.pdf", "sizeBytes": 10 }), "body.contentType"),
            (json!({ "fileName": "a.pdf", "contentType": "application/pdf", "sizeBytes": 0 }), "body.sizeBytes"),
            (json!({ "fileName": "a.pdf", "contentType": "application/pdf", "sizeBytes": 26_214_401 }), "body.sizeBytes"),
            (json!({ "fileName": "a.pdf", "contentType": "application/pdf", "sizeBytes": "10" }), "body.sizeBytes"),
        ] {
            let answer = send(&app, sign("4", body.clone())).await;
            assert_error(&answer, 400, "BAD_REQUEST");
            assert_eq!(answer.body["error"]["details"][0]["path"], issue, "{body}");
            assert_contract("POST", "/conversations/{conversationId}/attachments", 400, &answer.body);
        }
        let pdf = json!({ "fileName": "page.html", "contentType": "text/html", "sizeBytes": 10 });
        let refused = send(&app, sign("4", pdf.clone())).await;
        assert_error(&refused, 400, "BAD_REQUEST");
        assert_contract("POST", "/conversations/{conversationId}/attachments", 400, &refused.body);
        let not_member = send(&app, sign("5", pdf.clone())).await;
        assert_error(&not_member, 404, "NOT_FOUND");
        let bad_id = send(&app, sign("salon-4", pdf)).await;
        assert_error(&bad_id, 400, "BAD_REQUEST");

        let gone = send(&app, get("/conversations/4/attachments/32", Some(AGENT)).to_request()).await;
        assert_error(&gone, 404, "NOT_FOUND");
        assert_contract("GET", "/conversations/{conversationId}/attachments/{attachmentId}", 404, &gone.body);
        let admin = send(&app, get("/conversations/6/attachments/31", Some(AGENT)).to_request()).await;
        assert_error(&admin, 403, "FORBIDDEN");
        let bad_file = send(&app, get("/conversations/4/attachments/fichier-31", Some(AGENT)).to_request()).await;
        assert_error(&bad_file, 400, "BAD_REQUEST");
        let mut sequence = calls(&server).await;
        sequence.sort();
        assert_eq!(
            sequence,
            [
                "GET /api/v1/chats/4/attachments/32/",
                "GET /api/v1/chats/6/attachments/31/",
                "POST /api/v1/chats/4/attachments/",
                "POST /api/v1/chats/5/attachments/",
            ]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn names_the_missing_message_api_in_a_503() {
    let server = upstream(Scenario::default()).await;
    run(&server, async {
        temp_env::async_with_vars([("MESSAGE_API_URL", None::<&str>)], async {
            let app = init_service(app()).await;
            let answer = send(&app, get("/conversations", Some(AGENT)).to_request()).await;
            assert_error(&answer, 503, "SERVICE_UNAVAILABLE");
            assert!(answer.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("MESSAGE_API"));
            assert_contract("GET", "/conversations", 503, &answer.body);
        })
        .await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn a_dropped_message_api_connection_is_a_502() {
    let server = MockServer::start().await;
    let uri = server.uri();
    drop(server);
    temp_env::async_with_vars(
        [("RATE_LIMIT_ENABLED", Some("false"))],
        with_env(Some(&uri), async {
            let app = init_service(app()).await;
            let answer = send(&app, get("/conversations", Some(AGENT)).to_request()).await;
            assert_error(&answer, 502, "BAD_GATEWAY");
            assert_contract("GET", "/conversations", 502, &answer.body);
        }),
    )
    .await;
}

#[actix_web::test]
#[serial]
async fn without_its_service_url_each_route_answers_a_declared_503_and_calls_no_default_host() {
    let table: [(&str, &str, &str, &str, Option<Value>); 12] = [
        (
            "MESSAGE_API",
            "GET",
            "/conversations",
            "/conversations",
            None,
        ),
        (
            "MESSAGE_API",
            "DELETE",
            "/conversations/conversation-4",
            "/conversations/{conversationId}",
            None,
        ),
        (
            "MESSAGE_API",
            "GET",
            "/conversations/conversation-4/messages",
            "/conversations/{conversationId}/messages",
            None,
        ),
        (
            "MESSAGE_API",
            "POST",
            "/conversations/conversation-4/messages",
            "/conversations/{conversationId}/messages",
            Some(json!({ "content": "Bonjour" })),
        ),
        (
            "MESSAGE_API",
            "POST",
            "/direct-messages",
            "/direct-messages",
            Some(json!({ "recipientId": "user-8", "message": "Bonjour" })),
        ),
        (
            "MESSAGE_API",
            "POST",
            "/groups",
            "/groups",
            Some(json!({ "name": "Équipe", "memberIds": [8] })),
        ),
        (
            "MESSAGE_API",
            "GET",
            "/messaging/bootstrap",
            "/messaging/bootstrap",
            None,
        ),
        ("CORE_API", "GET", "/messaging/me", "/messaging/me", None),
        ("CORE_API", "GET", "/contacts", "/contacts", None),
        (
            "MESSAGE_API",
            "POST",
            "/conversations/conversation-4/read",
            "/conversations/{conversationId}/read",
            Some(json!({ "readUntilMessageId": "message-42" })),
        ),
        (
            "MESSAGE_API",
            "POST",
            "/conversations/conversation-4/attachments",
            "/conversations/{conversationId}/attachments",
            Some(
                json!({ "fileName": "note.pdf", "contentType": "application/pdf", "sizeBytes": 10 }),
            ),
        ),
        (
            "MESSAGE_API",
            "GET",
            "/conversations/conversation-4/attachments/attachment-31",
            "/conversations/{conversationId}/attachments/{attachmentId}",
            None,
        ),
    ];
    for (service, verb, uri, template, body) in table {
        let server = upstream(Scenario {
            chats: vec![chat_view(4, "Équipe communication", 0, 2)],
            messages: HashMap::from([(4, Vec::new())]),
            members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
            ..Scenario::default()
        })
        .await;
        run(&server, async {
            let variable = format!("{service}_URL");
            temp_env::async_with_vars([(variable.as_str(), None::<&str>)], async {
                let app = init_service(app()).await;
                let mut request = with_user(
                    TestRequest::default()
                        .method(verb.parse().unwrap())
                        .uri(uri),
                    Some(AGENT),
                );
                if let Some(body) = &body {
                    request = request.set_json(body);
                }
                let answer = send(&app, request.to_request()).await;
                assert_error(&answer, 503, "SERVICE_UNAVAILABLE");
                assert_eq!(
                    answer.body["error"]["message"],
                    format!("The {service} service is not configured."),
                    "{verb} {uri}"
                );
                assert_contract(verb, template, 503, &answer.body);
            })
            .await;
            let prefix = if service == "CORE_API" {
                "/api/v1/user"
            } else {
                "/api/v1/chats"
            };
            assert!(
                !calls(&server)
                    .await
                    .iter()
                    .any(|call| call.contains(prefix)),
                "{verb} {uri} called {service}"
            );
        })
        .await;
    }
}
