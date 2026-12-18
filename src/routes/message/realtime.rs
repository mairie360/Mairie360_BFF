//! `GET /ws`: the real-time WebSocket of the caller's conversations, relayed from Message API's `GET /api/v1/chats/ws`
//! (the relay itself: [`crate::realtime`]).

use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::{HttpResult, Session};
use serde_json::{json, Value};

use crate::realtime::Channel;
pub use crate::realtime::{close_all, connection_count, RealtimeTimings};

use super::validation::MAX_SAFE_INTEGER;

/// Path of Message API's WebSocket.
pub const UPSTREAM_WS_PATH: &str = "/api/v1/chats/ws";

/// The chats of Message API.
static CHANNEL: Channel = Channel {
    service: "MESSAGE_API",
    path: UPSTREAM_WS_PATH,
    translate: translate_frame,
};

/// See [`crate::realtime::handshake`].
///
/// # Errors
/// 400, 401, 502 or 503.
pub async fn handshake(
    req: HttpRequest,
    payload: web::Payload,
    session: Session,
    timings: Option<web::Data<RealtimeTimings>>,
) -> HttpResult<HttpResponse> {
    crate::realtime::handshake(&CHANNEL, req, payload, session, timings).await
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
}
