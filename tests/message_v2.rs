//! Messaging V2: tags, links and their titles, reactions, edits, deletions, members, search, mention and link
//! suggestions, business references and their rate limit, against wiremock upstreams.

#[path = "support/message.rs"]
mod message_support;
mod support;

use std::collections::HashMap;

use actix_web::http::header;
use actix_web::test::{init_service, TestRequest};
use bff_mairie360::app;
use message_support::{
    assert_error, auth, bodies, calls, chat_view, direct_chat_view, message_view, reply, send,
    system_note, Scenario, AGENT, SOPHIE, THOMAS,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, bearer, with_env};
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

async fn upstream(mut scenario: Scenario) -> MockServer {
    if scenario.directory.is_empty() {
        scenario.directory = vec![AGENT, SOPHIE, THOMAS];
    }
    let server = MockServer::start().await;
    scenario.mount(&server).await;
    server
}

async fn run<F: std::future::Future<Output = ()>>(
    server: &MockServer,
    vars: &[(&str, Option<&str>)],
    test: F,
) {
    let mut all: Vec<(&str, Option<&str>)> = vec![("RATE_LIMIT_ENABLED", Some("false"))];
    all.extend_from_slice(vars);
    // The test variables win over the upstream environment.
    with_env(Some(&server.uri()), temp_env::async_with_vars(all, test)).await;
}

fn with(request: TestRequest, authorization: &str) -> TestRequest {
    request.insert_header((header::AUTHORIZATION, authorization))
}

/// Sends a `TestRequest` to the app (a future of its answer).
macro_rules! call {
    ($app:expr, $request:expr $(,)?) => {
        send($app, $request.to_request())
    };
}

fn scenario_4(messages: Vec<Value>, members: Vec<i64>) -> Scenario {
    Scenario {
        chats: vec![chat_view(4, "Équipe communication", 0, 2)],
        messages: HashMap::from([(4, messages)]),
        members: HashMap::from([(4, members)]),
        ..Scenario::default()
    }
}

// --- Tags, links and titles ---

#[actix_web::test]
#[serial]
async fn get_conversation_maps_tags_reactions_and_system_notes_naming_former_members_in_one_directory_read(
) {
    let server = upstream(scenario_4(
        vec![
            message_view(41, SOPHIE, &json!({
                "mentions": [AGENT, 99], "mentions_everyone": true, "group_mentions": [3],
                "links": [
                    { "kind": "project", "id": 12 }, { "kind": "task", "id": 6, "project_id": 12 },
                    { "kind": "task", "id": 8 }, { "kind": "event", "id": 5, "start": "2026-09-30T22:30:00Z" },
                ],
                "reactions": [{ "emoji": "👍", "count": 2, "user_ids": [AGENT, THOMAS] }],
                "edited_at": "2026-09-15T09:05:00Z",
            })),
            system_note(42, AGENT, "member_removed", &[THOMAS]),
        ],
        vec![AGENT, SOPHIE],
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/mention-groups/"))
        .respond_with(reply(
            200,
            &json!({ "groups": [{ "id": 3, "name": "Urbanisme" }] }),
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
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/12/tasks/6/"))
        .respond_with(reply(200, &json!({ "id": 6, "title": "Devis toiture" })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/events/5/"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;
    // MAIR-1499: the links need no front URL variable.
    let vars: [(&str, Option<&str>); 0] = [];
    run(&server, &vars, async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/conversations/4"), &auth(AGENT))).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/conversations/{conversationId}", 200, &answer.body);
        let tagged = &answer.body["messages"][0];
        assert_eq!(tagged["kind"], "user");
        assert_eq!(tagged["editedAt"], "2026-09-15T09:05:00Z");
        assert_eq!(tagged["mentionsEveryone"], true);
        assert_eq!(tagged["mentions"], json!([{ "id": "user-7", "name": "Agent Test" }]));
        assert_eq!(tagged["groupMentions"], json!([{ "id": "group-3", "name": "Urbanisme" }]));
        assert_eq!(
            tagged["links"],
            json!([
                { "id": "project-12", "kind": "project", "title": "Médiathèque", "url": "/projets?project=12" },
                { "id": "task-6", "kind": "task", "title": "Devis toiture", "url": "/projets?project=12&task=6" },
                { "id": "task-8", "kind": "task" },
                { "id": "event-5", "kind": "event", "url": "/calendrier?date=2026-10-01&event=5" },
            ])
        );
        assert_eq!(
            tagged["reactions"],
            json!([{ "emoji": "👍", "count": 2, "reactedByMe": true, "userNames": ["Agent Test", "Thomas Bernard"] }])
        );
        let note = &answer.body["messages"][1];
        assert_eq!(note["kind"], "system");
        assert_eq!(note["content"], "");
        assert_eq!(
            note["systemEvent"],
            json!({ "action": "member_removed", "actorId": "user-7", "actorName": "Agent Test", "userIds": ["user-9"], "userNames": ["Thomas Bernard"] })
        );
        let sequence = calls(&server).await;
        let directory: Vec<&String> = sequence.iter().filter(|call| call.starts_with("GET /api/v1/user/")).collect();
        assert_eq!(directory, ["GET /api/v1/user/?ids=99%2C9"]);
        let tasks: Vec<&String> = sequence.iter().filter(|call| call.contains("/tasks/")).collect();
        assert_eq!(tasks, ["GET /api/v1/projects/12/tasks/6/"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1202_the_links_of_a_page_carry_the_titles_read_once_and_refused_objects_stay_untitled(
) {
    let server = upstream(scenario_4(
        vec![
            message_view(41, SOPHIE, &json!({ "links": [
                { "kind": "project", "id": 12 }, { "kind": "task", "id": 6, "project_id": 12 }, { "kind": "event", "id": 5 },
            ] })),
            message_view(42, AGENT, &json!({ "links": [{ "kind": "project", "id": 12 }, { "kind": "project", "id": 13 }] })),
            message_view(43, AGENT, &json!({ "deleted": true, "content": "", "links": [{ "kind": "project", "id": 14 }] })),
        ],
        vec![AGENT, SOPHIE],
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/12/"))
        .respond_with(reply(
            200,
            &json!({ "project": { "id": 12, "name": "Médiathèque" } }),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/1[34]/$"))
        .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/12/tasks/6/"))
        .respond_with(reply(200, &json!({ "id": 6, "title": "Devis toiture" })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/events/5/"))
        .respond_with(reply(200, &json!({ "id": 5, "name": "Conseil municipal" })))
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/conversations/4/messages"), &auth(AGENT))).await;
        assert_eq!(answer.status, 200);
        assert_contract("GET", "/conversations/{conversationId}/messages", 200, &answer.body);
        assert_eq!(
            answer.body["messages"][0]["links"],
            json!([
                { "id": "project-12", "kind": "project", "title": "Médiathèque", "url": "/projets?project=12" },
                { "id": "task-6", "kind": "task", "title": "Devis toiture", "url": "/projets?project=12&task=6" },
                { "id": "event-5", "kind": "event", "title": "Conseil municipal" },
            ])
        );
        assert_eq!(
            answer.body["messages"][1]["links"],
            json!([{ "id": "project-12", "kind": "project", "title": "Médiathèque", "url": "/projets?project=12" }, { "id": "project-13", "kind": "project", "url": "/projets?project=13" }])
        );
        let received = server.received_requests().await.unwrap();
        let mut projects: Vec<&str> = received
            .iter()
            .map(|request| request.url.path())
            .filter(|path| path.starts_with("/api/v1/projects/") && !path.contains("tasks"))
            .collect();
        projects.sort_unstable();
        assert_eq!(projects, ["/api/v1/projects/12/", "/api/v1/projects/13/"]);
        assert!(received
            .iter()
            .filter(|request| !request.url.path().starts_with("/api/v1/chats"))
            .filter(|request| !request.url.path().starts_with("/api/v1/user"))
            .all(|request| request.headers.get("authorization").unwrap().to_str().unwrap() == auth(AGENT)));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1202_at_most_fifty_titles_are_read_per_answer_and_a_business_api_down_leaves_links_untitled(
) {
    let page: Vec<Value> = (0..12)
        .map(|index| {
            let links: Vec<Value> = (0..5)
                .map(|link| json!({ "kind": "project", "id": 100 + index * 5 + link }))
                .collect();
            message_view(41 + index, SOPHIE, &json!({ "links": links }))
        })
        .collect();
    let server = upstream(scenario_4(page, vec![AGENT, SOPHIE])).await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/\d+/$"))
        .respond_with(|request: &Request| {
            let id: i64 = request
                .url
                .path()
                .split('/')
                .nth(4)
                .unwrap()
                .parse()
                .unwrap();
            ResponseTemplate::new(200)
                .set_body_json(json!({ "project": { "id": id, "name": format!("Projet {id}") } }))
        })
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::get().uri("/conversations/4/messages?limit=30"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(answer.status, 200);
        let reads = calls(&server)
            .await
            .iter()
            .filter(|call| call.starts_with("GET /api/v1/projects/"))
            .count();
        assert_eq!(reads, 50);
        let titled = answer.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["links"].as_array().unwrap().clone())
            .filter(|link| link.get("title").is_some())
            .count();
        assert_eq!(titled, 50);
    })
    .await;
    let down = upstream(scenario_4(
        vec![message_view(
            41,
            SOPHIE,
            &json!({ "links": [{ "kind": "project", "id": 12 }, { "kind": "event", "id": 5 }] }),
        )],
        vec![AGENT, SOPHIE],
    ))
    .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/(projects|events)/"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&down)
        .await;
    run(&down, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::get().uri("/conversations/4/messages"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_contract(
            "GET",
            "/conversations/{conversationId}/messages",
            200,
            &answer.body,
        );
        assert_eq!(
            answer.body["messages"][0]["links"],
            json!([{ "id": "project-12", "kind": "project", "url": "/projets?project=12" }, { "id": "event-5", "kind": "event" }])
        );
        // A title read is never retried.
        assert_eq!(
            calls(&down)
                .await
                .iter()
                .filter(|call| call.contains("/projects/"))
                .count(),
            1
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_message_forwards_the_reply_and_the_tags_and_answers_the_quote_at_once() {
    let server = upstream(scenario_4(
        vec![message_view(
            41,
            SOPHIE,
            &json!({ "content": "Le permis de la rue Pasteur ?" }),
        )],
        vec![AGENT, SOPHIE],
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/mention-groups/"))
        .respond_with(reply(
            200,
            &json!({ "groups": [{ "id": 3, "name": "Urbanisme" }] }),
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
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/messages/"))
        .respond_with(|request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let mut message = message_view(50, AGENT, &json!({
                "content": body["content"], "citation": body["citation"],
                "mentions": body.get("mentions").cloned().unwrap_or(json!([])),
                "group_mentions": body.get("group_mentions").cloned().unwrap_or(json!([])),
                "links": body.get("links").cloned().unwrap_or(json!([])),
            }));
            message["quoted"] = json!({ "id": 41, "sender_id": SOPHIE, "excerpt": "Le permis de la rue Pasteur ?", "deleted": false });
            ResponseTemplate::new(200).set_body_json(json!({ "id": 50, "message": message }))
        })
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::post().uri("/conversations/conversation-4/messages").set_json(json!({
                    "content": "Voir le projet", "replyTo": "message-41", "mentionIds": ["user-8"], "mentionEveryone": false,
                    "groupMentionIds": ["group-3"], "links": [{ "id": "project-12" }, { "id": "task-5" }],
                })),
                &auth(AGENT),
            ),
        )
        .await;
        assert_eq!(answer.status, 201, "{:#}", answer.body);
        assert_contract("POST", "/conversations/{conversationId}/messages", 201, &answer.body);
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/messages/").await,
            [json!({
                "content": "Voir le projet", "citation": 41, "mentions": [8], "mentions_everyone": false, "group_mentions": [3],
                "links": [{ "kind": "project", "id": 12 }, { "kind": "task", "id": 5 }],
            })]
        );
        let message = &answer.body["message"];
        assert_eq!(message["id"], "message-50");
        assert_eq!(message["citation"], "message-41");
        assert_eq!(message["groupMentions"], json!([{ "id": "group-3", "name": "Urbanisme" }]));
        assert_eq!(
            message["links"],
            json!([{ "id": "project-12", "kind": "project", "title": "Médiathèque", "url": "/projets?project=12" }, { "id": "task-5", "kind": "task" }])
        );
        assert_eq!(
            message["quoted"],
            json!({ "id": "message-41", "authorId": "user-8", "authorName": "Sophie Leroy", "excerpt": "Le permis de la rue Pasteur ?", "deleted": false })
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1220_a_reply_to_a_deleted_message_keeps_its_citation_marked_deleted() {
    let server = upstream(scenario_4(
        vec![message_view(42, AGENT, &json!({ "content": "Accordé hier.", "citation": 41, "quoted": { "id": 41, "deleted": true } }))],
        vec![AGENT, SOPHIE],
    ))
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::get().uri("/conversations/conversation-4"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_contract("GET", "/conversations/{conversationId}", 200, &answer.body);
        assert_eq!(answer.body["messages"][0]["citation"], "message-41");
        assert_eq!(
            answer.body["messages"][0]["quoted"],
            json!({ "id": "message-41", "deleted": true })
        );
    })
    .await;
}

// --- Edit, delete, reactions ---

#[actix_web::test]
#[serial]
async fn patch_message_sends_only_the_tags_present_and_keeps_the_declared_refusals() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT, SOPHIE])).await;
    Mock::given(method("PATCH"))
        .and(path("/api/v1/chats/4/messages/41/"))
        .respond_with(|request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            ResponseTemplate::new(200).set_body_json(message_view(41, AGENT, &json!({
                "content": body["content"], "edited_at": "2026-09-15T10:00:00Z", "mentions": [8],
            })))
        })
        .up_to_n_times(1)
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::patch()
                    .uri("/conversations/4/messages/message-41")
                    .set_json(json!({ "content": "Corrigé", "mentionIds": [8] })),
                &auth(AGENT),
            ),
        )
        .await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract(
            "PATCH",
            "/conversations/{conversationId}/messages/{messageId}",
            200,
            &answer.body,
        );
        assert_eq!(
            bodies(&server, "PATCH", "/api/v1/chats/4/messages/41/").await,
            [json!({ "content": "Corrigé", "mentions": [8] })]
        );
        let message = &answer.body["message"];
        assert_eq!(message["content"], "Corrigé");
        assert_eq!(message["editedAt"], "2026-09-15T10:00:00Z");
        assert_eq!(message["direction"], "outgoing");
        assert_eq!(
            message["mentions"],
            json!([{ "id": "user-8", "name": "Sophie Leroy" }])
        );
        for (upstream_status, code) in [
            (400, "BAD_REQUEST"),
            (403, "FORBIDDEN"),
            (404, "NOT_FOUND"),
            (500, "BAD_GATEWAY"),
        ] {
            server.reset().await;
            scenario_4(Vec::new(), vec![AGENT]).mount(&server).await;
            Mock::given(method("PATCH"))
                .and(path("/api/v1/chats/4/messages/41/"))
                .respond_with(ResponseTemplate::new(upstream_status).set_body_string("refused"))
                .mount(&server)
                .await;
            let refused = call!(
                &app,
                with(
                    TestRequest::patch()
                        .uri("/conversations/4/messages/41")
                        .set_json(json!({ "content": "x" })),
                    &auth(AGENT)
                ),
            )
            .await;
            let status = if upstream_status == 500 {
                502
            } else {
                upstream_status
            };
            assert_error(&refused, status, code);
            assert_contract(
                "PATCH",
                "/conversations/{conversationId}/messages/{messageId}",
                status,
                &refused.body,
            );
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn delete_message_answers_the_tombstone_read_back_or_a_fallback_one() {
    let server = upstream(Scenario {
        chats: vec![chat_view(4, "Équipe", 0, 2)],
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        ..Scenario::default()
    })
    .await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/4/messages/41/"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/"))
        .and(wiremock::matchers::query_param_contains("since", "T"))
        .respond_with(reply(
            200,
            &json!({
                "chat": chat_view(4, "Équipe", 0, 2), "has_more": false, "next_before": null,
                "messages": [message_view(41, AGENT, &json!({ "content": "", "deleted": true, "created_at": "2026-09-15T08:00:00Z" }))],
            }),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::delete().uri("/conversations/4/messages/41"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract(
            "DELETE",
            "/conversations/{conversationId}/messages/{messageId}",
            200,
            &answer.body,
        );
        let message = &answer.body["message"];
        assert_eq!(message["id"], "message-41");
        assert_eq!(message["deleted"], true);
        assert_eq!(message["content"], "");
        assert_eq!(message["sentAt"], "2026-09-15T08:00:00Z");
        assert_eq!(message["authorName"], "Agent Test");
        Mock::given(method("GET"))
            .and(path("/api/v1/chats/4/"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let fallback = call!(
            &app,
            with(
                TestRequest::delete().uri("/conversations/4/messages/41"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(fallback.status, 200);
        assert_contract(
            "DELETE",
            "/conversations/{conversationId}/messages/{messageId}",
            200,
            &fallback.body,
        );
        assert_eq!(fallback.body["message"]["id"], "message-41");
        assert_eq!(fallback.body["message"]["deleted"], true);
        assert_eq!(fallback.body["message"]["reactions"], json!([]));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn reactions_answer_every_reaction_with_the_callers_own_and_the_names() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT, SOPHIE])).await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/messages/41/reactions/"))
        .respond_with(reply(
            200,
            &json!({ "reactions": [{ "emoji": "👍", "count": 2, "user_ids": [SOPHIE, AGENT] }] }),
        ))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/4/messages/41/reactions/"))
        .and(query_param("emoji", "👍"))
        .respond_with(reply(
            200,
            &json!({ "reactions": [{ "emoji": "👍", "count": 1, "user_ids": [SOPHIE] }] }),
        ))
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let added = call!(
            &app,
            with(TestRequest::post().uri("/conversations/4/messages/41/reactions").set_json(json!({ "emoji": "👍" })), &auth(AGENT)),
        )
        .await;
        assert_eq!(added.status, 200, "{:#}", added.body);
        assert_contract("POST", "/conversations/{conversationId}/messages/{messageId}/reactions", 200, &added.body);
        assert_eq!(
            added.body,
            json!({ "reactions": [{ "emoji": "👍", "count": 2, "reactedByMe": true, "userNames": ["Sophie Leroy", "Agent Test"] }] })
        );
        assert_eq!(bodies(&server, "POST", "/api/v1/chats/4/messages/41/reactions/").await, [json!({ "emoji": "👍" })]);
        let removed = call!(
            &app,
            with(TestRequest::delete().uri("/conversations/4/messages/41/reactions?emoji=%F0%9F%91%8D"), &auth(AGENT)),
        )
        .await;
        assert_eq!(removed.status, 200, "{:#}", removed.body);
        assert_eq!(
            removed.body,
            json!({ "reactions": [{ "emoji": "👍", "count": 1, "reactedByMe": false, "userNames": ["Sophie Leroy"] }] })
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1203_a_reaction_refuses_non_emoji_text_on_add_and_removal_and_accepts_real_emojis() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT])).await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let refused = [
            "a b".to_owned(),
            "😀".repeat(33),
            String::new(),
            "<script>alert(1);</script>".to_owned(),
            "../../etc/passwd".to_owned(),
            "abc".to_owned(),
            "123".to_owned(),
            "👍x".to_owned(),
            "\u{200d}".to_owned(),
        ];
        for emoji in &refused {
            let added = call!(
                &app,
                with(
                    TestRequest::post()
                        .uri("/conversations/4/messages/41/reactions")
                        .set_json(json!({ "emoji": emoji })),
                    &auth(AGENT)
                ),
            )
            .await;
            assert_error(&added, 400, "BAD_REQUEST");
            assert!(
                added.body["error"]["details"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|detail| detail["path"] == "body.emoji"),
                "{emoji}"
            );
            let encoded: String = url::form_urlencoded::byte_serialize(emoji.as_bytes()).collect();
            let removed = call!(
                &app,
                with(
                    TestRequest::delete().uri(&format!(
                        "/conversations/4/messages/41/reactions?emoji={encoded}"
                    )),
                    &auth(AGENT)
                ),
            )
            .await;
            assert_error(&removed, 400, "BAD_REQUEST");
        }
        assert!(calls(&server).await.is_empty());
        Mock::given(method("POST"))
            .and(path("/api/v1/chats/4/messages/41/reactions/"))
            .respond_with(reply(200, &json!({ "reactions": [] })))
            .mount(&server)
            .await;
        for emoji in ["👍", "❤️", "👍🏽", "👨‍👩‍👧", "🇫🇷", "1️⃣", "🏴󠁧󠁢󠁳󠁣󠁴󠁿", "👍🎉"]
        {
            let answer = call!(
                &app,
                with(
                    TestRequest::post()
                        .uri("/conversations/4/messages/41/reactions")
                        .set_json(json!({ "emoji": emoji })),
                    &auth(AGENT)
                ),
            )
            .await;
            assert_eq!(answer.status, 200, "{emoji}: {:#}", answer.body);
        }
    })
    .await;
}

// --- Members ---

#[actix_web::test]
#[serial]
async fn members_list_the_group_administrator_and_who_can_manage_it() {
    let server = upstream(Scenario {
        chats: vec![
            chat_view(4, "Équipe", 0, 2),
            direct_chat_view(5, SOPHIE, "Sophie Leroy", 0),
        ],
        messages: HashMap::from([(4, Vec::new()), (5, Vec::new())]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE]), (5, vec![AGENT, SOPHIE])]),
        admins: vec![AGENT],
        ..Scenario::default()
    })
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/conversations/4/members"), &auth(AGENT))).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/conversations/{conversationId}/members", 200, &answer.body);
        assert_eq!(
            answer.body,
            json!({
                "members": [{ "id": "user-7", "name": "Agent Test", "isAdmin": true }, { "id": "user-8", "name": "Sophie Leroy", "isAdmin": false }],
                "canManage": true,
            })
        );
        let plain = call!(&app, with(TestRequest::get().uri("/conversations/4/members"), &auth(SOPHIE))).await;
        let admin = call!(&app, with(TestRequest::get().uri("/conversations/4/members"), &bearer(SOPHIE, "Admin"))).await;
        let direct = call!(&app, with(TestRequest::get().uri("/conversations/5/members"), &bearer(AGENT, "Admin"))).await;
        assert_eq!(
            [&plain.body["canManage"], &admin.body["canManage"], &direct.body["canManage"]],
            [&json!(false), &json!(true), &json!(false)]
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn post_members_adds_the_agents_and_answers_the_members_and_the_system_note() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT, SOPHIE, THOMAS])).await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chats/4/users/"))
        .respond_with(reply(
            200,
            &json!({ "added": [THOMAS], "chat_id": 4, "system_message": system_note(60, AGENT, "members_added", &[THOMAS]) }),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::post()
                    .uri("/conversations/4/members")
                    .set_json(json!({ "userIds": ["user-9"] })),
                &auth(AGENT)
            ),
        )
        .await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract(
            "POST",
            "/conversations/{conversationId}/members",
            200,
            &answer.body,
        );
        assert_eq!(
            bodies(&server, "POST", "/api/v1/chats/4/users/").await,
            [json!({ "users_id": [9] })]
        );
        let members: Vec<&str> = answer.body["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["id"].as_str().unwrap())
            .collect();
        assert_eq!(members, ["user-7", "user-8", "user-9"]);
        let note = &answer.body["systemMessage"];
        assert_eq!(note["id"], "message-60");
        assert_eq!(note["kind"], "system");
        assert_eq!(note["systemEvent"]["action"], "members_added");
        assert_eq!(note["systemEvent"]["actorName"], "Agent Test");
        assert_eq!(note["systemEvent"]["userNames"], json!(["Thomas Bernard"]));
        for status in [403, 409] {
            Mock::given(method("POST"))
                .and(path("/api/v1/chats/4/users/"))
                .respond_with(ResponseTemplate::new(status).set_body_string("refused"))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let refused = call!(
                &app,
                with(
                    TestRequest::post()
                        .uri("/conversations/4/members")
                        .set_json(json!({ "userIds": [9] })),
                    &auth(AGENT)
                ),
            )
            .await;
            assert_eq!(refused.status, status);
            assert_contract(
                "POST",
                "/conversations/{conversationId}/members",
                status,
                &refused.body,
            );
        }
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn delete_member_removes_it_finds_its_system_note_and_refuses_the_caller() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/chats/4/users/9/"))
        .respond_with(ResponseTemplate::new(204))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Scenario {
        chats: vec![chat_view(4, "Équipe", 0, 2)],
        messages: HashMap::from([(
            4,
            vec![
                message_view(61, SOPHIE, &json!({})),
                system_note(62, AGENT, "member_removed", &[THOMAS]),
            ],
        )]),
        members: HashMap::from([(4, vec![AGENT, SOPHIE])]),
        directory: vec![AGENT, SOPHIE, THOMAS],
        ..Scenario::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::delete().uri("/conversations/4/members/user-9"),
                &auth(AGENT)
            )
        )
        .await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract(
            "DELETE",
            "/conversations/{conversationId}/members/{userId}",
            200,
            &answer.body,
        );
        assert_eq!(answer.body["members"].as_array().unwrap().len(), 2);
        assert_eq!(answer.body["systemMessage"]["id"], "message-62");
        assert_eq!(
            answer.body["systemMessage"]["systemEvent"]["userNames"],
            json!(["Thomas Bernard"])
        );
        Mock::given(method("DELETE"))
            .and(path_regex(r"^/api/v1/chats/4/users/\d+/$"))
            .respond_with(ResponseTemplate::new(400).set_body_string("Not a member."))
            .mount(&server)
            .await;
        let before = calls(&server).await.len();
        let caller = call!(
            &app,
            with(
                TestRequest::delete().uri("/conversations/4/members/7"),
                &auth(AGENT)
            )
        )
        .await;
        assert_error(&caller, 400, "BAD_REQUEST");
        assert_eq!(calls(&server).await.len(), before);
        let other = call!(
            &app,
            with(
                TestRequest::delete().uri("/conversations/4/members/9"),
                &auth(AGENT)
            )
        )
        .await;
        assert_error(&other, 404, "NOT_FOUND");
        assert_eq!(
            other.body["error"]["message"],
            "This agent is not a member of the conversation"
        );
    })
    .await;
}

// --- Search and suggestions ---

#[actix_web::test]
#[serial]
async fn search_answers_messages_with_highlights_people_and_files() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT, SOPHIE])).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/search/"))
        .respond_with(|request: &Request| {
            let kind = request.url.query_pairs().find(|(key, _)| key == "type").map(|(_, value)| value.into_owned());
            let body = match kind.as_deref() {
                Some("people") => json!({ "type": "people", "items": [{ "id": 8, "first_name": "Sophie", "last_name": "Leroy" }], "has_more": false, "total": 1 }),
                Some("files") => json!({ "type": "files", "items": [], "has_more": false, "total": 0 }),
                _ => json!({ "type": "messages", "items": [{ "id": 41, "sender_id": SOPHIE, "created_at": "2026-09-15T09:00:00Z", "content": "Le Permis et le permis" }], "has_more": true, "total": 3 }),
            };
            ResponseTemplate::new(200).set_body_json(body)
        })
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let messages = call!(&app, with(TestRequest::get().uri("/conversations/4/search?q=permis&limit=1"), &auth(AGENT))).await;
        assert_eq!(messages.status, 200, "{:#}", messages.body);
        assert_contract("GET", "/conversations/{conversationId}/search", 200, &messages.body);
        assert_eq!(
            messages.body,
            json!({
                "type": "messages", "hasMore": true, "total": 3,
                "items": [{
                    "messageId": "message-41", "authorId": "user-8", "authorName": "Sophie Leroy", "createdAt": "2026-09-15T09:00:00Z",
                    "excerpt": "Le Permis et le permis", "highlights": [{ "start": 3, "length": 6 }, { "start": 16, "length": 6 }],
                }],
            })
        );
        assert!(calls(&server).await.contains(&"GET /api/v1/chats/4/search/?q=permis&type=messages&limit=1".to_owned()));
        let people = call!(&app, with(TestRequest::get().uri("/conversations/4/search?q=sop&type=people"), &auth(AGENT))).await;
        assert_eq!(
            people.body,
            json!({ "type": "people", "items": [{ "id": "user-8", "name": "Sophie Leroy" }], "hasMore": false, "total": 1 })
        );
        let files = call!(&app, with(TestRequest::get().uri("/conversations/4/search?q=x&type=files"), &auth(AGENT))).await;
        assert_eq!(files.body, json!({ "type": "files", "items": [], "hasMore": false, "total": 0 }));
        server.reset().await;
        let blank = call!(&app, with(TestRequest::get().uri("/conversations/4/search?q=%20%20"), &auth(AGENT))).await;
        assert_error(&blank, 400, "BAD_REQUEST");
        assert!(calls(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mention_suggestions_match_other_members_without_accents_groups_and_everyone() {
    let server = upstream(scenario_4(Vec::new(), vec![AGENT, SOPHIE, THOMAS])).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/chats/4/mention-groups/"))
        .respond_with(reply(
            200,
            &json!({ "groups": [{ "id": 3, "name": "Équipe Sophie" }] }),
        ))
        .mount(&server)
        .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/conversations/4/mention-suggestions?q=SOPHIE"), &auth(AGENT))).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/conversations/{conversationId}/mention-suggestions", 200, &answer.body);
        assert_eq!(
            answer.body,
            json!({ "everyone": false, "groups": [{ "id": "group-3", "name": "Équipe Sophie" }], "people": [{ "id": "user-8", "name": "Sophie Leroy" }] })
        );
        assert!(calls(&server).await.contains(&"GET /api/v1/chats/4/mention-groups/?q=SOPHIE".to_owned()));
        let empty = call!(&app, with(TestRequest::get().uri("/conversations/4/mention-suggestions"), &auth(AGENT))).await;
        assert_eq!(empty.body["everyone"], true);
        let people: Vec<&str> = empty.body["people"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(people, ["user-8", "user-9"]);
        let everyone = call!(&app, with(TestRequest::get().uri("/conversations/4/mention-suggestions?q=tout%20le"), &auth(AGENT))).await;
        assert_eq!(everyone.body["everyone"], true);
    })
    .await;
}

// --- Business references and link suggestions ---

struct Business {
    projects: Vec<Value>,
    tasks: HashMap<i64, Vec<Value>>,
    events: Vec<Value>,
    core_roles: Vec<&'static str>,
}

impl Default for Business {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            tasks: HashMap::new(),
            events: Vec::new(),
            core_roles: vec!["User"],
        }
    }
}

fn project(id: i64, name: &str, total: i64, completed: i64) -> Value {
    json!({ "id": id, "name": name, "tasks_total": total, "tasks_completed": completed })
}

fn task(id: i64, title: &str, assigned_to: Option<i64>) -> Value {
    json!({ "id": id, "title": title, "assigned_to": assigned_to })
}

fn event(id: i64, name: &str, start: &str, member: bool) -> Value {
    json!({ "id": id, "name": name, "start": start, "is_member": member })
}

impl Business {
    async fn mount(self, server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v1/projects/"))
            .respond_with(reply(200, &json!({ "projects": self.projects })))
            .with_priority(10)
            .mount(server)
            .await;
        let known: Vec<i64> = self
            .projects
            .iter()
            .map(|project| project["id"].as_i64().unwrap())
            .collect();
        let tasks = self.tasks;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/projects/\d+/tasks/$"))
            .respond_with(move |request: &Request| {
                let id: i64 = request
                    .url
                    .path()
                    .split('/')
                    .nth(4)
                    .unwrap()
                    .parse()
                    .unwrap();
                if known.contains(&id) {
                    ResponseTemplate::new(200).set_body_json(
                        json!({ "tasks": tasks.get(&id).cloned().unwrap_or_default() }),
                    )
                } else {
                    ResponseTemplate::new(404).set_body_string("Unknown project.")
                }
            })
            .with_priority(10)
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/calendar"))
            .respond_with(reply(200, &json!({ "events": self.events })))
            .with_priority(10)
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user/me/"))
            .respond_with(reply(
                200,
                &json!({ "first_name": "Agent", "last_name": "Test", "role": self.core_roles.first().copied().unwrap_or(""), "roles": self.core_roles }),
            ))
            .with_priority(10)
            .mount(server)
            .await;
    }
}

/// `Bearer` of the agent with `claims` merged on the standard ones (no `role` unless given).
fn token_with(claims: &Value) -> String {
    let key = support::signing_key();
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let mut payload = json!({
        "sub": AGENT.to_string(), "exp": exp,
        "iss": mairie360_bffs_lib::session::SESSION_JWT_ISSUER, "aud": mairie360_bffs_lib::session::SESSION_JWT_AUDIENCE,
    });
    for (name, value) in claims.as_object().unwrap() {
        payload[name] = value.clone();
    }
    let header = json!({ "alg": "EdDSA", "typ": "JWT", "kid": mairie360_bffs_lib::session::thumbprint(&key.verifying_key()) });
    format!("Bearer {}", support::sign(&key, &header, &payload))
}

fn task_ids(body: &Value) -> Vec<String> {
    body["references"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|reference| reference["kind"] == "task")
        .map(|reference| reference["id"].as_str().unwrap().to_owned())
        .collect()
}

#[actix_web::test]
#[serial]
async fn mair_525_business_references_aggregate_projects_tasks_and_events_from_the_apis() {
    let server = MockServer::start().await;
    Business {
        projects: vec![
            project(42, "Budget participatif", 2, 0),
            project(43, "École", 0, 0),
        ],
        tasks: HashMap::from([(42, vec![task(7, "Validation", Some(AGENT))])]),
        events: vec![
            event(9, "Conseil", "2026-09-08T08:00:00Z", true),
            event(10, "Permanence", "2026-09-12T22:30:00Z", true),
        ],
        ..Business::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/business-references"), &auth(AGENT))).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/business-references", 200, &answer.body);
        assert_eq!(answer.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(
            answer.body,
            json!({
                "references": [
                    { "id": "project:project-42", "title": "Budget participatif", "kind": "project", "description": "Projet" },
                    { "id": "project:project-43", "title": "École", "kind": "project", "description": "Projet" },
                    { "id": "task:task-7", "title": "Validation", "kind": "task", "description": "Tâche · Budget participatif" },
                    { "id": "event:9", "title": "Conseil", "kind": "event", "description": "Calendrier · 2026-09-08" },
                    { "id": "event:10", "title": "Permanence", "kind": "event", "description": "Calendrier · 2026-09-13" },
                ],
                "sources": { "projects": "available", "calendar": "available" },
            })
        );
        let received = server.received_requests().await.unwrap();
        let sequence = calls(&server).await;
        assert!(sequence.contains(&"GET /api/v1/projects/?limit=50".to_owned()));
        let tasks: Vec<&String> = sequence.iter().filter(|call| call.contains("/tasks/")).collect();
        assert_eq!(tasks, ["GET /api/v1/projects/42/tasks/?limit=500"]);
        let calendar = received.iter().find(|request| request.url.path() == "/api/v1/calendar").unwrap();
        let query: HashMap<String, String> = calendar.url.query_pairs().into_owned().collect();
        assert_eq!(query.len(), 2);
        let start = chrono::DateTime::parse_from_rfc3339(&query["start"]).unwrap();
        let end = chrono::DateTime::parse_from_rfc3339(&query["end"]).unwrap();
        let days = (end - start).num_days();
        assert!((300..366).contains(&days), "{days}");
        assert!(received
            .iter()
            .all(|request| request.headers.get("authorization").unwrap().to_str().unwrap() == auth(AGENT)));
        // The token carries a role: Core is never asked for it.
        assert!(!sequence.iter().any(|call| call.starts_with("GET /api/v1/user/me/")));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_525_business_references_offer_the_tasks_the_callers_role_lets_them_see() {
    let cases: Vec<(String, Vec<&'static str>, Vec<&str>)> = vec![
        (token_with(&json!({})), vec!["User"], vec!["task:task-1"]),
        (
            token_with(&json!({})),
            vec!["Responsable"],
            vec!["task:task-1", "task:task-2"],
        ),
        (
            token_with(&json!({ "role": "Admin" })),
            vec!["User"],
            vec!["task:task-1", "task:task-2"],
        ),
        (
            token_with(&json!({ "role": "Administrateur" })),
            vec!["User"],
            vec!["task:task-1"],
        ),
        (
            token_with(&json!({ "role": "User" })),
            vec!["admin"],
            vec!["task:task-1"],
        ),
        (
            token_with(&json!({ "role": "" })),
            vec!["User"],
            vec!["task:task-1"],
        ),
        (
            token_with(&json!({ "roles": ["admin"] })),
            vec!["User"],
            vec!["task:task-1"],
        ),
    ];
    for (authorization, core_roles, expected) in cases {
        let server = MockServer::start().await;
        Business {
            projects: vec![project(1, "Projet 1", 2, 0)],
            tasks: HashMap::from([(
                1,
                vec![
                    task(1, "Tâche 1", Some(AGENT)),
                    task(2, "Tâche 2", Some(999)),
                ],
            )]),
            core_roles,
            ..Business::default()
        }
        .mount(&server)
        .await;
        run(&server, &[], async {
            let app = init_service(app()).await;
            let answer = call!(
                &app,
                with(
                    TestRequest::get().uri("/business-references"),
                    &authorization
                )
            )
            .await;
            assert_eq!(answer.status, 200);
            assert_eq!(task_ids(&answer.body), expected);
        })
        .await;
    }
    // Roles Core cannot give: the caller's own tasks, the projects stay available.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/user/me/"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    Business {
        projects: vec![project(1, "Projet 1", 2, 0)],
        tasks: HashMap::from([(
            1,
            vec![task(1, "Tâche 1", Some(AGENT)), task(2, "Tâche 2", None)],
        )]),
        ..Business::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(
                TestRequest::get().uri("/business-references"),
                &token_with(&json!({}))
            )
        )
        .await;
        assert_eq!(answer.body["sources"]["projects"], "available");
        assert_eq!(task_ids(&answer.body), ["task:task-1"]);
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn business_references_keep_member_events_and_projects_whose_tasks_fail_and_cap_the_task_reads(
) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/projects/42/tasks/$"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    Business {
        projects: vec![project(42, "Budget participatif", 2, 0)],
        events: vec![
            event(1, "Membre", "2026-09-08T08:00:00Z", true),
            event(2, "Autre", "2026-09-08T08:00:00Z", false),
        ],
        ..Business::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(TestRequest::get().uri("/business-references"), &auth(AGENT))
        )
        .await;
        assert_eq!(answer.status, 200);
        let ids: Vec<&str> = answer.body["references"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["project:project-42", "event:1"]);
        assert_eq!(
            answer.body["sources"],
            json!({ "projects": "available", "calendar": "available" })
        );
    })
    .await;
    let busy: Vec<Value> = (0..25)
        .map(|index| project(100 + index, &format!("Projet {index}"), 1, 0))
        .collect();
    let mut projects = vec![project(1, "Terminé", 3, 3)];
    projects.extend(busy);
    let events: Vec<Value> = (1..=100)
        .map(|id| event(id, "Réunion", "2026-09-08T08:00:00Z", true))
        .collect();
    let server = MockServer::start().await;
    Business {
        projects,
        events,
        ..Business::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(TestRequest::get().uri("/business-references"), &auth(AGENT))
        )
        .await;
        let references = answer.body["references"].as_array().unwrap();
        assert_eq!(
            references.iter().filter(|r| r["kind"] == "project").count(),
            26
        );
        assert_eq!(
            references.iter().filter(|r| r["kind"] == "event").count(),
            100
        );
        let sequence = calls(&server).await;
        let reads: Vec<&String> = sequence
            .iter()
            .filter(|call| call.contains("/tasks/"))
            .collect();
        assert_eq!(reads.len(), 20);
        assert!(!reads
            .iter()
            .any(|call| call.starts_with("GET /api/v1/projects/1/")));
        assert_eq!(
            sequence
                .iter()
                .filter(|call| call.starts_with("GET /api/v1/calendar"))
                .count(),
            1
        );
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn business_references_mark_each_failing_or_unconfigured_source_unavailable() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/"))
        .respond_with(ResponseTemplate::new(502).set_body_string("Project API indisponible"))
        .mount(&server)
        .await;
    Business {
        events: vec![event(9, "Conseil", "2026-09-08T08:00:00Z", true)],
        ..Business::default()
    }
    .mount(&server)
    .await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(
            &app,
            with(TestRequest::get().uri("/business-references"), &auth(AGENT))
        )
        .await;
        assert_eq!(answer.status, 200);
        assert_contract("GET", "/business-references", 200, &answer.body);
        assert_eq!(
            answer.body["sources"],
            json!({ "projects": "unavailable", "calendar": "available" })
        );
        assert_eq!(answer.body["references"][0]["id"], "event:9");
        assert!(!calls(&server)
            .await
            .iter()
            .any(|call| call.contains("/tasks/")));
    })
    .await;
    let server = MockServer::start().await;
    Business {
        projects: vec![project(1, "Projet", 0, 0)],
        ..Business::default()
    }
    .mount(&server)
    .await;
    for (service, sources) in [
        (
            "PROJECT_API_URL",
            json!({ "projects": "unavailable", "calendar": "available" }),
        ),
        (
            "CALENDAR_API_URL",
            json!({ "projects": "available", "calendar": "unavailable" }),
        ),
    ] {
        run(&server, &[(service, None)], async {
            let app = init_service(app()).await;
            let answer = call!(
                &app,
                with(TestRequest::get().uri("/business-references"), &auth(AGENT))
            )
            .await;
            assert_eq!(answer.status, 200);
            assert_eq!(answer.body["sources"], sources);
        })
        .await;
    }
}

#[actix_web::test]
#[serial]
async fn link_suggestions_filter_the_references_by_title_and_add_the_front_urls() {
    let server = MockServer::start().await;
    Business {
        projects: vec![
            project(12, "Médiathèque", 1, 0),
            project(13, "Voirie", 1, 0),
        ],
        tasks: HashMap::from([(12, vec![task(5, "Devis médiathèque", Some(AGENT))])]),
        events: vec![event(
            7,
            "Inauguration mediatheque",
            "2026-09-08T08:00:00Z",
            true,
        )],
        ..Business::default()
    }
    .mount(&server)
    .await;
    // MAIR-1499: the links need no front URL variable.
    let vars: [(&str, Option<&str>); 0] = [];
    run(&server, &vars, async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/link-suggestions?q=mediathe"), &bearer(AGENT, "Admin"))).await;
        assert_eq!(answer.status, 200, "{:#}", answer.body);
        assert_contract("GET", "/link-suggestions", 200, &answer.body);
        assert_eq!(
            answer.body,
            json!({
                "items": [
                    { "id": "project-12", "kind": "project", "title": "Médiathèque", "detail": "Projet", "url": "/projets?project=12" },
                    { "id": "task-5", "kind": "task", "title": "Devis médiathèque", "detail": "Tâche · Médiathèque", "url": "/projets?project=12&task=5" },
                    { "id": "event-7", "kind": "event", "title": "Inauguration mediatheque", "detail": "Calendrier · 2026-09-08", "url": "/calendrier?date=2026-09-08&event=7" },
                ],
                "sources": { "projects": "available", "calendar": "available" },
            })
        );
    })
    .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/projects/"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    Business::default().mount(&server).await;
    run(&server, &[], async {
        let app = init_service(app()).await;
        let answer = call!(&app, with(TestRequest::get().uri("/link-suggestions"), &auth(AGENT))).await;
        assert_eq!(answer.body, json!({ "items": [], "sources": { "projects": "unavailable", "calendar": "available" } }));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn business_references_are_rate_limited_per_session_unless_disabled() {
    let server = MockServer::start().await;
    Business::default().mount(&server).await;
    let limited = [
        ("RATE_LIMIT_ENABLED", None),
        ("BUSINESS_REFERENCES_RATE_LIMIT_MAX", Some("2")),
        ("BUSINESS_REFERENCES_RATE_LIMIT_WINDOW_MS", Some("60000")),
    ];
    temp_env::async_with_vars(
        limited,
        with_env(Some(&server.uri()), async {
            let app = init_service(app()).await;
            let first = auth(AGENT);
            for _ in 0..2 {
                let answer = call!(
                    &app,
                    with(TestRequest::get().uri("/business-references"), &first)
                )
                .await;
                assert_eq!(answer.status, 200);
            }
            let refused = call!(
                &app,
                with(TestRequest::get().uri("/business-references"), &first)
            )
            .await;
            assert_error(&refused, 429, "TOO_MANY_REQUESTS");
            assert_contract("GET", "/business-references", 429, &refused.body);
            assert!(refused.headers.get(header::RETRY_AFTER).is_some());
            // Another session has its own counter; the link suggestions have theirs.
            let other = call!(
                &app,
                with(
                    TestRequest::get().uri("/business-references"),
                    &auth(SOPHIE)
                )
            )
            .await;
            assert_eq!(other.status, 200);
            let suggestions = call!(
                &app,
                with(TestRequest::get().uri("/link-suggestions"), &first)
            )
            .await;
            assert_eq!(suggestions.status, 200);
            let before = calls(&server).await.len();
            call!(
                &app,
                with(TestRequest::get().uri("/business-references"), &first)
            )
            .await;
            assert_eq!(calls(&server).await.len(), before);
        }),
    )
    .await;
    run(
        &server,
        &[("BUSINESS_REFERENCES_RATE_LIMIT_MAX", Some("1"))],
        async {
            let app = init_service(app()).await;
            for _ in 0..3 {
                let answer = call!(
                    &app,
                    with(
                        TestRequest::get().uri("/business-references"),
                        &auth(THOMAS)
                    )
                )
                .await;
                assert_eq!(answer.status, 200);
            }
        },
    )
    .await;
}
