//! `GET /ws`: the WebSocket relayed to Message API, on a real server with a real client and a fake Message API.

// The handshake callback's error type is imposed by tungstenite.
#![allow(clippy::result_large_err)]

mod support;

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actix_web::test::{call_service, init_service, read_body, TestRequest};
use actix_web::{web, HttpServer};
use bff_mairie360::app;
use bff_mairie360::routes::message::{close_all, connection_count, RealtimeTimings};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use serial_test::serial;
use support::{bearer, with_env};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Upstream = WebSocketStream<TcpStream>;

/// What the fake Message API saw of one handshake.
#[derive(Debug, Clone, Default)]
struct Seen {
    path: String,
    query: Option<String>,
    authorization: Option<String>,
}

/// A fake Message API: accepts `/api/v1/chats/ws` handshakes (or refuses them with `refuse` when non-zero) and hands
/// every accepted socket to the test.
struct FakeMessageApi {
    url: String,
    refuse: Arc<AtomicU16>,
    sockets: mpsc::UnboundedReceiver<(Seen, Upstream)>,
    handshakes: Arc<Mutex<Vec<Seen>>>,
}

impl FakeMessageApi {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let refuse = Arc::new(AtomicU16::new(0));
        let handshakes = Arc::new(Mutex::new(Vec::new()));
        let (sender, sockets) = mpsc::unbounded_channel();
        let (refusal, seen_all) = (refuse.clone(), handshakes.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (sender, refusal, seen_all) =
                    (sender.clone(), refusal.clone(), seen_all.clone());
                tokio::spawn(async move {
                    let seen = Arc::new(Mutex::new(Seen::default()));
                    let recorded = seen.clone();
                    let callback = move |request: &Request,
                                         response: Response|
                          -> Result<Response, ErrorResponse> {
                        let entry = Seen {
                            path: request.uri().path().to_owned(),
                            query: request.uri().query().map(str::to_owned),
                            authorization: request
                                .headers()
                                .get("authorization")
                                .map(|value| value.to_str().unwrap().to_owned()),
                        };
                        *recorded.lock().unwrap() = entry.clone();
                        seen_all.lock().unwrap().push(entry);
                        let status = refusal.load(Ordering::SeqCst);
                        if status == 0 {
                            Ok(response)
                        } else {
                            Err(tokio_tungstenite::tungstenite::http::Response::builder()
                                .status(status)
                                .body(Some("refused".to_owned()))
                                .unwrap())
                        }
                    };
                    if let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await
                    {
                        let entry = seen.lock().unwrap().clone();
                        let _ = sender.send((entry, socket));
                    }
                });
            }
        });
        Self {
            url,
            refuse,
            sockets,
            handshakes,
        }
    }

    async fn next(&mut self) -> (Seen, Upstream) {
        tokio::time::timeout(Duration::from_secs(5), self.sockets.recv())
            .await
            .expect("an upstream connection")
            .unwrap()
    }

    fn handshake_count(&self) -> usize {
        self.handshakes.lock().unwrap().len()
    }
}

/// The BFF on a free port with `timings`; answers its `ws://` URL.
fn serve(timings: RealtimeTimings) -> (String, actix_web::dev::ServerHandle) {
    let server = HttpServer::new(move || app().app_data(web::Data::new(timings)))
        .workers(1)
        .bind(("127.0.0.1", 0))
        .unwrap();
    let address = server.addrs()[0];
    let server = server.run();
    let handle = server.handle();
    actix_web::rt::spawn(server);
    (format!("ws://{address}/ws"), handle)
}

fn fast() -> RealtimeTimings {
    RealtimeTimings {
        ping_interval: Duration::from_millis(50),
        pong_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(2),
        max_lifetime: Some(Duration::from_secs(60)),
    }
}

async fn connect(url: &str, authorization: Option<&str>) -> Result<Client, WsError> {
    let mut request = url.into_client_request().unwrap();
    if let Some(value) = authorization {
        request
            .headers_mut()
            .insert("authorization", value.parse().unwrap());
    }
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(socket, _)| socket)
}

fn refused_status(result: Result<Client, WsError>) -> u16 {
    match result {
        Err(WsError::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("expected an HTTP refusal, got {other}"),
        Ok(_) => panic!("expected an HTTP refusal, got an open socket"),
    }
}

/// The next text frame of `client` as JSON (pings are skipped).
async fn next_event(client: &mut Client) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(3), client.next())
            .await
            .expect("a frame");
        match frame.expect("an open socket").expect("a valid frame") {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

/// The close code `socket` receives (pings skipped), `None` when it ends without a close frame.
async fn close_code<S>(socket: &mut WebSocketStream<S>) -> Option<u16>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a close");
        match frame {
            Some(Ok(Message::Close(close))) => return close.map(|frame| u16::from(frame.code)),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return None,
        }
    }
}

/// Whether `socket` receives no text or binary frame for 300 ms.
async fn silent<S>(socket: &mut WebSocketStream<S>) -> bool
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
    loop {
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Err(_) => return true,
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(_) => return false,
        }
    }
}

/// Runs `test` with Message API at `api` (and every other upstream there too).
async fn with_api<F: std::future::Future<Output = ()>>(api: &str, test: F) {
    with_env(Some(api), test).await;
}

#[actix_web::test]
#[serial]
async fn a_plain_get_or_an_invalid_handshake_is_400_and_a_missing_session_401_before_any_upstream_call(
) {
    let api = FakeMessageApi::start().await;
    with_api(&api.url, async {
        let app = init_service(app()).await;
        let plain = call_service(
            &app,
            TestRequest::get()
                .uri("/ws")
                .insert_header(("authorization", bearer(7, "User")))
                .to_request(),
        )
        .await;
        assert_eq!(plain.status(), 400);
        let body: Value = serde_json::from_slice(&read_body(plain).await).unwrap();
        assert_eq!(
            body["error"]["message"],
            "Not a WebSocket handshake: send Upgrade: websocket."
        );
        support::assert_contract("GET", "/ws", 400, &body);
        let invalid = call_service(
            &app,
            TestRequest::get()
                .uri("/ws")
                .insert_header(("authorization", bearer(7, "User")))
                .insert_header(("upgrade", "websocket"))
                .insert_header(("connection", "Upgrade"))
                .insert_header(("sec-websocket-version", "8"))
                .insert_header(("sec-websocket-key", generate_key()))
                .to_request(),
        )
        .await;
        assert_eq!(invalid.status(), 400);
        let body: Value = serde_json::from_slice(&read_body(invalid).await).unwrap();
        assert_eq!(body["error"]["message"], "Not a WebSocket handshake.");
        let (url, server) = serve(fast());
        assert_eq!(refused_status(connect(&url, None).await), 401);
        let forged = format!("Bearer {}", support::token(7, "User").replace('.', "x."));
        assert_eq!(refused_status(connect(&url, Some(&forged)).await), 401);
        assert_eq!(api.handshake_count(), 0);
        server.stop(false).await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn the_handshake_maps_message_api_refusals_and_a_missing_configuration() {
    let api = FakeMessageApi::start().await;
    with_api(&api.url, async {
        let (url, server) = serve(fast());
        api.refuse.store(401, Ordering::SeqCst);
        assert_eq!(
            refused_status(connect(&url, Some(&bearer(7, "User"))).await),
            401
        );
        api.refuse.store(404, Ordering::SeqCst);
        assert_eq!(
            refused_status(connect(&url, Some(&bearer(7, "User"))).await),
            401
        );
        api.refuse.store(500, Ordering::SeqCst);
        assert_eq!(
            refused_status(connect(&url, Some(&bearer(7, "User"))).await),
            502
        );
        temp_env::async_with_vars([("MESSAGE_API_URL", Some("http://127.0.0.1:9"))], async {
            assert_eq!(
                refused_status(connect(&url, Some(&bearer(7, "User"))).await),
                502
            );
        })
        .await;
        temp_env::async_with_vars([("MESSAGE_API_URL", None::<&str>)], async {
            assert_eq!(
                refused_status(connect(&url, Some(&bearer(7, "User"))).await),
                503
            );
        })
        .await;
        server.stop(false).await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn relays_the_signals_with_the_front_ids_in_order_and_drops_the_rest() {
    let mut api = FakeMessageApi::start().await;
    let api_url = api.url.clone();
    with_api(&api_url, async {
        let (url, server) = serve(fast());
        let authorization = bearer(7, "User");
        let mut client = connect(&url, Some(&authorization)).await.unwrap();
        let (seen, mut upstream) = api.next().await;
        assert_eq!(seen.path, "/api/v1/chats/ws");
        assert_eq!(seen.query, None);
        assert_eq!(seen.authorization.as_deref(), Some(authorization.as_str()));
        for frame in [
            r#"{"type":"NEW_MSG","chat_id":101,"message_id":9001}"#,
            r#"{"type":"TYPING","chat_id":101}"#,
            "not json",
            r#"{"type":"MSG_EDITED","chat_id":101,"message_id":9001}"#,
            r#"{"type":"MSG_DELETED","chat_id":101,"message_id":9001}"#,
            r#"{"type":"MENTIONED","chat_id":101}"#,
            r#"{"type":"CHAT_READ","chat_id":101,"message_id":9001,"unread_count":0}"#,
            r#"{"type":"MENTIONED","chat_id":101,"message_id":9002,"unread_count":3}"#,
        ] {
            upstream.send(Message::text(frame)).await.unwrap();
        }
        upstream.send(Message::binary(br#"{"type":"NEW_MSG","chat_id":101}"#.to_vec())).await.unwrap();
        let mut events = Vec::new();
        for _ in 0..5 {
            events.push(next_event(&mut client).await);
        }
        assert_eq!(
            events,
            [
                json!({ "type": "NEW_MSG", "conversationId": "conversation-101", "messageId": "message-9001" }),
                json!({ "type": "MSG_EDITED", "conversationId": "conversation-101", "messageId": "message-9001" }),
                json!({ "type": "MSG_DELETED", "conversationId": "conversation-101", "messageId": "message-9001" }),
                json!({ "type": "CHAT_READ", "conversationId": "conversation-101", "messageId": "message-9001", "unreadCount": 0 }),
                json!({ "type": "MENTIONED", "conversationId": "conversation-101", "messageId": "message-9002" }),
            ]
        );
        assert!(silent(&mut client).await);
        // A data frame of the client is never forwarded.
        client.send(Message::text(r#"{"type":"NEW_MSG","chat_id":1}"#)).await.unwrap();
        client.send(Message::binary(vec![1, 2, 3])).await.unwrap();
        assert!(silent(&mut upstream).await);
        assert_eq!(connection_count(), 1);
        // A second client has its own upstream connection and only its signals.
        let mut other = connect(&url, Some(&bearer(8, "User"))).await.unwrap();
        let (_, _other_upstream) = api.next().await;
        upstream.send(Message::text(r#"{"type":"NEW_MSG","chat_id":1,"message_id":2}"#)).await.unwrap();
        assert_eq!(next_event(&mut client).await["conversationId"], "conversation-1");
        assert!(silent(&mut other).await);
        server.stop(false).await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn close_codes_are_relayed_both_ways() {
    let mut api = FakeMessageApi::start().await;
    let api_url = api.url.clone();
    with_api(&api_url, async {
        let (url, server) = serve(fast());
        for (upstream_code, client_code) in [
            (4001, 4001),
            (4008, 4008),
            (1000, 1000),
            (1011, 1013),
            (3000, 1013),
        ] {
            let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
            let (_, mut upstream) = api.next().await;
            upstream
                .close(Some(CloseFrame {
                    code: CloseCode::from(upstream_code),
                    reason: "".into(),
                }))
                .await
                .unwrap();
            assert_eq!(
                close_code(&mut client).await,
                Some(client_code),
                "{upstream_code}"
            );
        }
        // An abrupt drop of Message API's connection.
        let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let (_, upstream) = api.next().await;
        drop(upstream);
        assert_eq!(close_code(&mut client).await, Some(1013));
        for (sent, forwarded) in [(4000, 4000), (1001, 1001), (3000, 1000)] {
            let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
            let (_, mut upstream) = api.next().await;
            client
                .close(Some(CloseFrame {
                    code: CloseCode::from(sent),
                    reason: "".into(),
                }))
                .await
                .unwrap();
            assert_eq!(close_code(&mut upstream).await, Some(forwarded), "{sent}");
        }
        // A client that drops without a close frame: Message API's connection is closed with 1000.
        let client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let (_, mut upstream) = api.next().await;
        drop(client);
        assert_eq!(close_code(&mut upstream).await, Some(1000));
        server.stop(false).await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn closes_with_1009_a_client_frame_larger_than_4_kib_and_message_api_too() {
    let mut api = FakeMessageApi::start().await;
    let api_url = api.url.clone();
    with_api(&api_url, async {
        let (url, server) = serve(fast());
        let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let (_, mut upstream) = api.next().await;
        client
            .send(Message::text("x".repeat(4 * 1024 + 1)))
            .await
            .unwrap();
        assert_eq!(close_code(&mut client).await, Some(1009));
        assert!(close_code(&mut upstream).await.is_some());
        server.stop(false).await;
    })
    .await;
}

#[actix_web::test]
#[serial]
async fn closes_with_1001_a_silent_client_after_the_lifetime_and_on_shutdown() {
    let mut api = FakeMessageApi::start().await;
    let api_url = api.url.clone();
    with_api(&api_url, async {
        // A client answering no ping.
        let (url, server) = serve(RealtimeTimings {
            pong_timeout: Duration::from_millis(200),
            ..fast()
        });
        let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let (_, mut upstream) = api.next().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(close_code(&mut client).await, Some(1001));
        assert!(close_code(&mut upstream).await.is_some());
        server.stop(false).await;
        // A client answering the pings stays open until its maximum lifetime.
        let (url, server) = serve(RealtimeTimings {
            pong_timeout: Duration::from_millis(200),
            max_lifetime: Some(Duration::from_millis(700)),
            ..fast()
        });
        let mut client = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let (_, _upstream) = api.next().await;
        assert!(silent(&mut client).await);
        assert_eq!(close_code(&mut client).await, Some(1001));
        // The shutdown closes every client.
        let mut first = connect(&url, Some(&bearer(7, "User"))).await.unwrap();
        let mut second = connect(&url, Some(&bearer(8, "User"))).await.unwrap();
        let (_, _a) = api.next().await;
        let (_, _b) = api.next().await;
        close_all();
        assert_eq!(close_code(&mut first).await, Some(1001));
        assert_eq!(close_code(&mut second).await, Some(1001));
        server.stop(false).await;
    })
    .await;
}

/// MAIR-1398: `GET /notifications/ws` goes through the same relay to the stream of the business API, with the caller's
/// session, and only the frames of the notifications reach the client, with their sentence and link.
#[actix_web::test]
#[serial]
async fn mair_1398_the_notifications_stream_is_relayed_with_the_bells_frames() {
    let mut api = FakeMessageApi::start().await;
    let api_url = api.url.clone();
    with_api(&api_url, async {
        let (url, server) = serve(fast());
        let url = url.replace("/ws", "/notifications/ws");
        assert_eq!(refused_status(connect(&url, None).await), 401);
        assert_eq!(api.handshake_count(), 0, "no upstream call without a session");

        let authorization = bearer(2, "User");
        let mut client = connect(&url, Some(&authorization)).await.expect("upgraded");
        let (seen, mut upstream) = api.next().await;
        assert_eq!(seen.path, "/api/v1/notifications/ws");
        assert_eq!(seen.query, None);
        assert_eq!(seen.authorization.as_deref(), Some(authorization.as_str()));

        let notification = json!({
            "type": "NOTIFICATION", "unread_count": 2,
            "notification": {
                "id": 41, "type": "task_assigned",
                "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" },
                "target": { "kind": "task", "id": 9, "project_id": 3, "title": "Préparer le conseil" },
                "created_at": "2026-12-17T09:30:00+00:00"
            }
        });
        upstream.send(Message::text(notification.to_string())).await.unwrap();
        let event = next_event(&mut client).await;
        assert_eq!(event["type"], json!("NOTIFICATION"));
        assert_eq!(event["unreadCount"], json!(2));
        assert_eq!(event["notification"]["href"], json!("/projets?project=3&task=9"));
        assert_eq!(
            event["notification"]["label"],
            json!("Marie Dupont vous a assigné la tâche « Préparer le conseil »")
        );

        // A frame of the chats, or an unknown one, never reaches the bell.
        upstream
            .send(Message::text(r#"{"type":"NEW_MSG","chat_id":5,"message_id":118}"#))
            .await
            .unwrap();
        assert!(silent(&mut client).await);
        upstream
            .send(Message::text(r#"{"type":"UNREAD_COUNT","unread_count":0}"#))
            .await
            .unwrap();
        assert_eq!(next_event(&mut client).await, json!({ "type": "UNREAD_COUNT", "unreadCount": 0 }));

        client.close(None).await.unwrap();
        assert_eq!(close_code(&mut upstream).await, Some(1000));
        server.stop(true).await;
    })
    .await;
}
