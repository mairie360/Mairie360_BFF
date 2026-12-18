//! `/notifications` (MAIR-1398) against a wiremock business API: the list and its pages, the badge, consuming one or
//! all, the session checked before any call, and the errors of the API.

mod support;
#[path = "support/upstreams.rs"]
mod upstreams;

use actix_web::test::TestRequest;
use serde_json::{json, Value};
use serial_test::serial;
use support::{assert_contract, bearer};
use upstreams::{
    answer, calls_to, header, json, no_store, rate_limited, received, send, text_error, with_vars,
};
use wiremock::MockServer;

const LIST: &str = "/api/v1/notifications/";
const COUNT: &str = "/api/v1/notifications/unread-count/";

fn caller() -> String {
    bearer(2, "User")
}

/// One notification of each type, as the API lists them, plus one of a type the BFF does not know.
fn api_page() -> Value {
    json!({
        "items": [
            { "id": 6, "type": "poll_opened", "actor": null, "target": { "kind": "poll", "id": 1 }, "created_at": "2026-12-17T10:00:00+00:00" },
            { "id": 5, "type": "login_alert", "actor": null, "target": { "kind": "session", "alert_id": 4, "level": "certain" }, "created_at": "2026-12-17T09:50:00+00:00" },
            { "id": 4, "type": "training_reminder", "actor": { "id": 1, "first_name": "Admin", "last_name": "Mairie" }, "target": { "kind": "course", "id": 11, "title": "RGPD" }, "created_at": "2026-12-17T09:40:00+00:00" },
            { "id": 3, "type": "event_invited", "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" }, "target": { "kind": "event", "id": 21, "title": "Réunion de service", "date": "2026-12-18" }, "created_at": "2026-12-17T09:30:00+00:00" },
            { "id": 2, "type": "task_assigned", "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" }, "target": { "kind": "task", "id": 9, "project_id": 3, "title": "Préparer le conseil" }, "created_at": "2026-12-17T09:20:00+00:00" },
            { "id": 1, "type": "mention", "actor": null, "target": { "kind": "message", "id": 118, "chat_id": 5, "title": "Service urbanisme" }, "created_at": "2026-12-17T09:10:00+00:00" }
        ],
        "next_before": 1
    })
}

async fn call(method: &str, path: &str, template: &str) -> (u16, Value) {
    let request = match method {
        "GET" => TestRequest::get(),
        _ => TestRequest::delete(),
    }
    .uri(path)
    .insert_header(("Authorization", caller()));
    let (status, body, headers) = send(request).await;
    assert!(no_store(&headers), "{method} {path}");
    if status != 204 {
        assert_contract(method, template, status, &body);
    }
    (status, body)
}

#[actix_web::test]
#[serial]
async fn mair_1398_the_list_gives_each_notification_its_sentence_and_its_link() {
    let server = MockServer::start().await;
    answer(&server, "GET", LIST, json(200, &api_page())).await;
    with_vars(&server.uri(), &[], async {
        let (status, body) = call("GET", "/notifications?limit=20&before=40", "/notifications").await;
        assert_eq!(status, 200, "{body}");
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 5, "the unknown type is left out");
        let by_type = |kind: &str| items.iter().find(|item| item["type"] == kind).unwrap().clone();
        assert_eq!(
            by_type("task_assigned"),
            json!({
                "id": 2, "type": "task_assigned", "label": "Marie Dupont vous a assigné la tâche « Préparer le conseil »",
                "href": "/projets?project=3&task=9", "actor": { "id": 7, "name": "Marie Dupont" },
                "createdAt": "2026-12-17T09:20:00+00:00"
            })
        );
        assert_eq!(by_type("mention")["href"], json!("/messagerie?conversation=5&message=118"));
        assert_eq!(by_type("mention")["label"], json!("Quelqu’un vous a mentionné dans « Service urbanisme »"));
        assert_eq!(by_type("event_invited")["href"], json!("/calendrier?date=2026-12-18&event=21"));
        assert_eq!(by_type("training_reminder")["href"], json!("/e-learning?course=11"));
        assert_eq!(by_type("login_alert")["href"], json!("/parametres?tab=sessions"));
        assert_eq!(by_type("login_alert")["actor"], Value::Null);
        assert_eq!(body["nextBefore"], json!(1));

        let calls = calls_to(&server, "GET", LIST).await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].url.query(), Some("limit=20&before=40"));
        assert_eq!(header(&calls[0], "authorization"), Some(caller().as_str()));
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1398_wrong_parameters_are_refused_before_any_call() {
    let server = MockServer::start().await;
    with_vars(&server.uri(), &[], async {
        for (path, field) in [
            ("/notifications?limit=0", "limit"),
            ("/notifications?limit=101", "limit"),
            ("/notifications?before=abc", "before"),
            ("/notifications?before=-3", "before"),
        ] {
            let (status, body) = call("GET", path, "/notifications").await;
            assert_eq!(status, 400, "{path}");
            assert_eq!(
                body["error"]["details"][0]["path"],
                json!(format!("query.{field}")),
                "{path}: {body}"
            );
        }
        let (status, body) = call(
            "DELETE",
            "/notifications/abc",
            "/notifications/{notificationId}",
        )
        .await;
        assert_eq!(status, 400, "{body}");
        assert!(received(&server).await.is_empty(), "no call to the API");
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1398_every_route_needs_a_session_before_any_call() {
    let server = MockServer::start().await;
    with_vars(&server.uri(), &[], async {
        for (verb, path) in [
            ("GET", "/notifications"),
            ("GET", "/notifications/unread-count"),
            ("DELETE", "/notifications"),
            ("DELETE", "/notifications/5"),
            ("GET", "/notifications/ws"),
        ] {
            let request = if verb == "GET" {
                TestRequest::get()
            } else {
                TestRequest::delete()
            };
            let (status, body, _) = send(request.uri(path)).await;
            assert_eq!(status, 401, "{verb} {path}: {body}");
        }
        assert!(received(&server).await.is_empty());
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn mair_1398_the_badge_and_the_consumption_are_relayed() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        COUNT,
        json(200, &json!({ "unread_count": 3 })),
    )
    .await;
    answer(
        &server,
        "DELETE",
        "/api/v1/notifications/5/",
        upstreams_no_content(),
    )
    .await;
    answer(
        &server,
        "DELETE",
        "/api/v1/notifications/6/",
        text_error(404, "Unknown notification."),
    )
    .await;
    answer(&server, "DELETE", LIST, upstreams_no_content()).await;
    with_vars(&server.uri(), &[], async {
        let (status, body) = call(
            "GET",
            "/notifications/unread-count",
            "/notifications/unread-count",
        )
        .await;
        assert_eq!((status, body), (200, json!({ "unreadCount": 3 })));

        let (status, _) = call(
            "DELETE",
            "/notifications/5",
            "/notifications/{notificationId}",
        )
        .await;
        assert_eq!(status, 204);
        // Another agent's notification, or one consumed already: the 404 of the API, never a 502.
        let (status, body) = call(
            "DELETE",
            "/notifications/6",
            "/notifications/{notificationId}",
        )
        .await;
        assert_eq!(status, 404, "{body}");
        assert!(
            !body.to_string().contains("Unknown notification."),
            "the upstream text is not relayed"
        );

        let (status, _) = call("DELETE", "/notifications", "/notifications").await;
        assert_eq!(status, 204);
        assert_eq!(calls_to(&server, "DELETE", LIST).await.len(), 1);
    })
    .await;
}

fn upstreams_no_content() -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(204)
}

#[actix_web::test]
#[serial]
async fn mair_1398_the_errors_of_the_api_are_mapped() {
    let server = MockServer::start().await;
    answer(&server, "GET", COUNT, rate_limited("7")).await;
    answer(
        &server,
        "GET",
        LIST,
        json(
            200,
            &json!({ "items": [{ "id": 1, "type": "mention" }], "next_before": null }),
        ),
    )
    .await;
    answer(&server, "DELETE", LIST, text_error(500, "boom")).await;
    with_vars(&server.uri(), &[], async {
        let request = TestRequest::get()
            .uri("/notifications/unread-count")
            .insert_header(("Authorization", caller()));
        let (status, _, headers) = send(request).await;
        assert_eq!(status, 429);
        assert_eq!(
            headers
                .get("retry-after")
                .and_then(|value| value.to_str().ok()),
            Some("7")
        );

        let (status, body) = call("GET", "/notifications", "/notifications").await;
        assert_eq!(status, 502, "a notification out of contract: {body}");
        let (status, _) = call("DELETE", "/notifications", "/notifications").await;
        assert_eq!(status, 502);
    })
    .await;
    with_vars(upstreams::UNREACHABLE, &[], async {
        let (status, _) = call(
            "GET",
            "/notifications/unread-count",
            "/notifications/unread-count",
        )
        .await;
        assert_eq!(status, 502);
    })
    .await;
    with_vars(upstreams::UNREACHABLE, &[("CORE_API_URL", None)], async {
        let (status, _) = call("GET", "/notifications", "/notifications").await;
        assert_eq!(status, 503);
    })
    .await;
}
