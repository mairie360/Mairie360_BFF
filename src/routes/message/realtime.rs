//! `GET /ws`: the real-time WebSocket of the caller's conversations, relayed from Message API's `GET /api/v1/chats/ws`.
//!
//! The session is verified before any upstream call (the scope's `require_session`), the client is upgraded only once
//! Message API accepted its own handshake (a refusal is a real status with the error envelope), each upstream text
//! frame is translated to the front's ids and anything else is dropped. The channel is server to client: a client
//! data frame is dropped, a frame over 4 KiB closes with `1009`. Pings every 15 s, `1001` after 45 s without a pong or
//! at the end of the socket's lifetime (`MESSAGE_WS_MAX_MS`, 30 minutes ± 10 %), and on shutdown.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use actix_web::http::header;
use actix_web::{web, HttpRequest, HttpResponse};
use actix_ws::{CloseCode, CloseReason, Message as ClientMessage, ProtocolError};
use futures_util::{SinkExt, StreamExt};
use mairie360_bffs_lib::auth::INVALID_SESSION_MESSAGE;
use mairie360_bffs_lib::config::base_url;
use mairie360_bffs_lib::describe_error::describe_error;
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use regex::Regex;
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as UpstreamMessage};

use super::validation::MAX_SAFE_INTEGER;

/// Path of Message API's WebSocket.
pub const UPSTREAM_WS_PATH: &str = "/api/v1/chats/ws";
/// Largest frame accepted from either side, in bytes (`1009` beyond).
pub const MAX_FRAME_SIZE: usize = 4 * 1024;

const NORMAL: u16 = 1000;
const GOING_AWAY: u16 = 1001;
const MESSAGE_TOO_BIG: u16 = 1009;
const UPSTREAM_UNAVAILABLE: u16 = 1013;
const SESSION_ENDED: u16 = 4001;
const EVICTED: u16 = 4008;

/// Intervals of the relay; tests shorten them through `app_data(web::Data<RealtimeTimings>)`.
#[derive(Debug, Clone, Copy)]
pub struct RealtimeTimings {
    /// A ping is sent to the client this often.
    pub ping_interval: Duration,
    /// A client that answered no ping for this long is closed with `1001`.
    pub pong_timeout: Duration,
    /// Message API must accept the handshake within this delay, `502` otherwise.
    pub handshake_timeout: Duration,
    /// Longest life of one connection before the jitter; `MESSAGE_WS_MAX_MS` when `None`.
    pub max_lifetime: Option<Duration>,
}

impl Default for RealtimeTimings {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(15),
            pong_timeout: Duration::from_secs(45),
            handshake_timeout: Duration::from_secs(10),
            max_lifetime: None,
        }
    }
}

/// Longest life of one WebSocket (`MESSAGE_WS_MAX_MS`, 30 minutes by default), before the jitter.
#[must_use]
pub fn ws_max_ms() -> u64 {
    std::env::var("MESSAGE_WS_MAX_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1_800_000)
}

/// `max` ± 10 %, so the clients of a replica do not all reconnect at once (`random` in `[0, 1)`).
#[must_use]
pub fn jittered_lifetime(max: Duration, random: f64) -> Duration {
    max.mul_f64(0.9 + 0.2 * random)
}

/// A pseudo-random number in `[0, 1)`: the jitter needs no cryptographic quality.
fn random_unit() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    f64::from(nanos % 1_000_000) / 1_000_000.0
}

const SIGNAL_TYPES: [&str; 5] = [
    "NEW_MSG",
    "MSG_EDITED",
    "MSG_DELETED",
    "CHAT_READ",
    "MENTIONED",
];

/// A non-negative safe integer of a frame (`None` when absent; `Err` when present but invalid).
fn frame_integer(value: Option<&Value>) -> Result<Option<i64>, ()> {
    let Some(value) = value else {
        return Ok(None);
    };
    let number = value.as_f64().ok_or(())?;
    #[allow(clippy::cast_precision_loss)]
    let valid = number.fract() == 0.0 && number >= 0.0 && number <= MAX_SAFE_INTEGER as f64;
    #[allow(clippy::cast_possible_truncation)]
    valid.then_some(Some(number as i64)).ok_or(())
}

/// One text frame of Message API turned into the BFF's, or `None` to drop it: only the five types of the contract,
/// and a `MENTIONED` needs its message id.
#[must_use]
pub fn translate_frame(frame: &str) -> Option<String> {
    let signal: Value = serde_json::from_str(frame).ok()?;
    let object = signal.as_object()?;
    let kind = object.get("type")?.as_str()?;
    if !SIGNAL_TYPES.contains(&kind) {
        return None;
    }
    let chat_id = frame_integer(object.get("chat_id")).ok()??;
    let message_id = frame_integer(object.get("message_id")).ok()?;
    let unread_count = frame_integer(object.get("unread_count")).ok()?;
    if kind == "MENTIONED" && message_id.is_none() {
        return None;
    }
    let mut event = json!({ "type": kind, "conversationId": format!("conversation-{chat_id}") });
    if let Some(message_id) = message_id {
        event["messageId"] = json!(format!("message-{message_id}"));
    }
    if kind == "CHAT_READ" {
        if let Some(unread_count) = unread_count {
            event["unreadCount"] = json!(unread_count);
        }
    }
    Some(event.to_string())
}

/// Close code sent to the client when Message API's connection ends with `code`.
#[must_use]
pub const fn client_code_for_upstream_close(code: u16) -> u16 {
    match code {
        NORMAL | GOING_AWAY | SESSION_ENDED | EVICTED => code,
        _ => UPSTREAM_UNAVAILABLE,
    }
}

/// Close code sent to Message API when the client's connection ends with `code`.
#[must_use]
pub const fn upstream_code_for_client_close(code: u16) -> u16 {
    if code == NORMAL || code == GOING_AWAY || (code >= 4000 && code <= 4999) {
        code
    } else {
        NORMAL
    }
}

/// Short reason of the close frames the BFF sends itself.
const fn default_reason(code: u16) -> &'static str {
    match code {
        SESSION_ENDED => "session expired",
        EVICTED => "evicted",
        UPSTREAM_UNAVAILABLE => "upstream unavailable",
        GOING_AWAY => "going away",
        _ => "",
    }
}

/// Whether the request asks for a protocol upgrade (`Upgrade` and `Connection: upgrade`), as Node routes it.
fn asks_upgrade(req: &HttpRequest) -> bool {
    let connection_upgrade = req
        .headers()
        .get_all(header::CONNECTION)
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    connection_upgrade && req.headers().contains_key(header::UPGRADE)
}

/// Whether the headers make a valid WebSocket handshake (RFC 6455 §4.2.1).
fn is_websocket_handshake(req: &HttpRequest) -> bool {
    static KEY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+/0-9A-Za-z]{22}==$").expect("valid pattern"));
    let text = |name: header::HeaderName| {
        req.headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    text(header::UPGRADE).is_some_and(|upgrade| upgrade.eq_ignore_ascii_case("websocket"))
        && text(header::SEC_WEBSOCKET_VERSION).as_deref() == Some("13")
        && text(header::SEC_WEBSOCKET_KEY).is_some_and(|key| KEY.is_match(&key))
}

/// Open relays, and the signal that closes them all.
static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
static SHUTDOWN: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(4).0);
static SIGNAL_LISTENER: AtomicBool = AtomicBool::new(false);

/// Number of client connections relayed now.
#[must_use]
pub fn connection_count() -> usize {
    CONNECTIONS.load(Ordering::SeqCst)
}

/// Closes every relayed connection with `1001` (`server shutdown`), e.g. on SIGTERM so the drain does not wait.
pub fn close_all() {
    let _ = SHUTDOWN.send(());
}

/// Listens once per process for SIGTERM and then closes the relayed sockets, so the server's graceful stop is not held
/// by them (the entry point keeps draining the plain requests).
fn listen_for_shutdown() {
    if SIGNAL_LISTENER.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(unix)]
    actix_web::rt::spawn(async {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            if terminate.recv().await.is_some() {
                close_all();
            }
        }
    });
}

type UpstreamSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Opens Message API's WebSocket with the caller's session; a refusal is the status to answer.
async fn open_upstream(authorization: &str, timeout: Duration) -> HttpResult<UpstreamSocket> {
    let base = base_url("MESSAGE_API")?;
    let url = format!(
        "{}{UPSTREAM_WS_PATH}",
        base.strip_prefix("http")
            .map_or(base.clone(), |rest| format!("ws{rest}"))
    );
    let mut request = url.into_client_request().map_err(|error| {
        tracing::warn!(error = %describe_error(&error), "websocket upstream unreachable");
        HttpError::new(502)
    })?;
    let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(authorization)
        .map_err(|_| HttpError::with_message(401, INVALID_SESSION_MESSAGE))?;
    request.headers_mut().insert("authorization", value);
    let config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_FRAME_SIZE))
        .max_message_size(Some(MAX_FRAME_SIZE));
    match tokio::time::timeout(
        timeout,
        tokio_tungstenite::connect_async_with_config(request, Some(config), false),
    )
    .await
    {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(WsError::Http(response))) => {
            let status = response.status().as_u16();
            // 401: refused token; 404: unknown or archived account. Both mean the session is no longer valid.
            if status == 401 || status == 404 {
                Err(HttpError::with_message(401, INVALID_SESSION_MESSAGE))
            } else {
                tracing::warn!(status, "websocket upstream refused");
                Err(HttpError::new(502))
            }
        }
        Ok(Err(error)) => {
            tracing::warn!(error = %describe_error(&error), "websocket upstream unreachable");
            Err(HttpError::new(502))
        }
        Err(_) => {
            tracing::warn!(
                error = "handshake timeout",
                "websocket upstream unreachable"
            );
            Err(HttpError::new(502))
        }
    }
}

/// The handshake: a plain `GET` answers 400, an invalid handshake 400, then Message API is called and the client is
/// upgraded only once it accepted.
///
/// # Errors
/// 400, 401, 502 or 503 as above.
pub async fn handshake(
    req: HttpRequest,
    payload: web::Payload,
    session: Session,
    timings: Option<web::Data<RealtimeTimings>>,
) -> HttpResult<HttpResponse> {
    listen_for_shutdown();
    if !asks_upgrade(&req) {
        return Err(HttpError::bad_request(
            "Not a WebSocket handshake: send Upgrade: websocket.",
        ));
    }
    if !is_websocket_handshake(&req) {
        return Err(HttpError::bad_request("Not a WebSocket handshake."));
    }
    let timings = timings.map_or_else(RealtimeTimings::default, |data| **data);
    let upstream = open_upstream(&session.authorization(), timings.handshake_timeout).await?;
    let (response, client, stream) = actix_ws::handle(&req, payload).map_err(|error| {
        tracing::warn!(error = %error, "websocket upgrade failed");
        HttpError::bad_request("Not a WebSocket handshake.")
    })?;
    let stream = stream.max_frame_size(MAX_FRAME_SIZE);
    CONNECTIONS.fetch_add(1, Ordering::SeqCst);
    actix_web::rt::spawn(async move {
        relay(client, stream, upstream, timings).await;
        CONNECTIONS.fetch_sub(1, Ordering::SeqCst);
    });
    Ok(response)
}

fn close_reason(code: u16, reason: &str) -> Option<CloseReason> {
    Some(CloseReason {
        code: CloseCode::from(code),
        description: (!reason.is_empty()).then(|| reason.to_owned()),
    })
}

async fn close_upstream(upstream: &mut UpstreamSocket, code: u16) {
    let frame = CloseFrame {
        code: code.into(),
        reason: "".into(),
    };
    let _ = upstream.send(UpstreamMessage::Close(Some(frame))).await;
    let _ = upstream.close(None).await;
}

/// Relays the upstream signals to the client until one side ends, the client stops answering pings, its lifetime ends
/// or the server shuts down.
async fn relay(
    mut client: actix_ws::Session,
    mut stream: actix_ws::MessageStream,
    mut upstream: UpstreamSocket,
    timings: RealtimeTimings,
) {
    let mut shutdown = SHUTDOWN.subscribe();
    let lifetime = jittered_lifetime(
        timings
            .max_lifetime
            .unwrap_or_else(|| Duration::from_millis(ws_max_ms())),
        random_unit(),
    );
    let lifetime = tokio::time::sleep(lifetime);
    tokio::pin!(lifetime);
    let mut ping = tokio::time::interval_at(
        tokio::time::Instant::now() + timings.ping_interval,
        timings.ping_interval,
    );
    let mut last_pong = Instant::now();
    // The close code sent to the client by the BFF, which then closes Message API's side.
    let ended_by_bff: Option<(u16, &str)> = loop {
        tokio::select! {
            frame = upstream.next() => match frame {
                Some(Ok(UpstreamMessage::Text(text))) => {
                    if let Some(event) = translate_frame(text.as_str()) {
                        if client.text(event).await.is_err() {
                            break None;
                        }
                    }
                }
                Some(Ok(UpstreamMessage::Close(frame))) => {
                    let (code, reason) = frame.map_or((1005, String::new()), |frame| {
                        (u16::from(frame.code), frame.reason.as_str().to_owned())
                    });
                    let relayed = client_code_for_upstream_close(code);
                    let text = if relayed == code && !reason.is_empty() {
                        reason
                    } else {
                        default_reason(relayed).to_owned()
                    };
                    let _ = client.close(close_reason(relayed, &text)).await;
                    return;
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => {
                    let _ = client
                        .close(close_reason(UPSTREAM_UNAVAILABLE, default_reason(UPSTREAM_UNAVAILABLE)))
                        .await;
                    return;
                }
            },
            message = stream.recv() => match message {
                Some(Ok(ClientMessage::Ping(bytes))) => {
                    if client.pong(&bytes).await.is_err() {
                        break None;
                    }
                }
                Some(Ok(ClientMessage::Pong(_))) => last_pong = Instant::now(),
                Some(Ok(ClientMessage::Close(reason))) => {
                    let code = reason.as_ref().map_or(1005, |reason| u16::from(reason.code));
                    let _ = client.close(reason).await;
                    close_upstream(&mut upstream, upstream_code_for_client_close(code)).await;
                    return;
                }
                // The channel is server to client: a data frame of the client is dropped.
                Some(Ok(_)) => {}
                Some(Err(ProtocolError::Overflow)) => break Some((MESSAGE_TOO_BIG, "")),
                Some(Err(_)) | None => {
                    close_upstream(&mut upstream, NORMAL).await;
                    return;
                }
            },
            _ = ping.tick() => {
                if last_pong.elapsed() >= timings.pong_timeout {
                    break Some((GOING_AWAY, "pong timeout"));
                }
                if client.ping(b"").await.is_err() {
                    break None;
                }
            }
            () = &mut lifetime => break Some((GOING_AWAY, "max lifetime")),
            _ = shutdown.recv() => break Some((GOING_AWAY, "server shutdown")),
        }
    };
    match ended_by_bff {
        Some((code, reason)) => {
            let _ = client.close(close_reason(code, reason)).await;
            close_upstream(&mut upstream, upstream_code_for_client_close(code)).await;
        }
        None => close_upstream(&mut upstream, NORMAL).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_the_signals_of_the_contract_and_drops_the_rest() {
        assert_eq!(
            translate_frame(r#"{"type":"NEW_MSG","chat_id":5,"message_id":118}"#).as_deref(),
            Some(
                r#"{"type":"NEW_MSG","conversationId":"conversation-5","messageId":"message-118"}"#
            )
        );
        assert_eq!(
            translate_frame(r#"{"type":"CHAT_READ","chat_id":5,"unread_count":0}"#).as_deref(),
            Some(r#"{"type":"CHAT_READ","conversationId":"conversation-5","unreadCount":0}"#)
        );
        assert_eq!(
            translate_frame(r#"{"type":"NEW_MSG","chat_id":5,"unread_count":3}"#).as_deref(),
            Some(r#"{"type":"NEW_MSG","conversationId":"conversation-5"}"#)
        );
        assert_eq!(translate_frame(r#"{"type":"MENTIONED","chat_id":5}"#), None);
        assert_eq!(translate_frame(r#"{"type":"TYPING","chat_id":5}"#), None);
        assert_eq!(translate_frame(r#"{"type":"NEW_MSG","chat_id":-1}"#), None);
        assert_eq!(translate_frame(r#"{"type":"NEW_MSG","chat_id":1.5}"#), None);
        assert_eq!(
            translate_frame(r#"{"type":"NEW_MSG","chat_id":1,"message_id":null}"#),
            None
        );
        assert_eq!(translate_frame("not json"), None);
        assert_eq!(translate_frame("[]"), None);
    }

    #[test]
    fn maps_the_close_codes() {
        for code in [1000, 1001, 4001, 4008] {
            assert_eq!(client_code_for_upstream_close(code), code);
        }
        assert_eq!(client_code_for_upstream_close(1006), 1013);
        assert_eq!(upstream_code_for_client_close(4100), 4100);
        assert_eq!(upstream_code_for_client_close(1009), 1000);
        assert_eq!(default_reason(4001), "session expired");
        assert_eq!(default_reason(4008), "evicted");
        assert_eq!(default_reason(1000), "");
    }

    #[test]
    fn jitters_the_lifetime_by_ten_percent() {
        let max = Duration::from_secs(100);
        assert_eq!(jittered_lifetime(max, 0.0), Duration::from_secs(90));
        assert_eq!(jittered_lifetime(max, 0.5), Duration::from_secs(100));
        assert!(jittered_lifetime(max, 0.999_999) < Duration::from_secs(110));
        temp_env::with_var("MESSAGE_WS_MAX_MS", Some("abc"), || {
            assert_eq!(ws_max_ms(), 1_800_000)
        });
        temp_env::with_var("MESSAGE_WS_MAX_MS", Some("5000"), || {
            assert_eq!(ws_max_ms(), 5000)
        });
        let unit = random_unit();
        assert!((0.0..1.0).contains(&unit));
    }
}
