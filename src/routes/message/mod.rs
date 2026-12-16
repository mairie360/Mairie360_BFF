//! Messaging module: conversations, messages, members, contacts, the messaging profile and bootstrap, the business
//! references of the `#` links, attachments (presigned upload and download) and the real-time WebSocket, upstream Message API (with
//! Core API for the directory, Project API and Calendar API for the business objects).
//!
//! Mounted last, at the root: its paths share no prefix. Every one of them is session-bound (`no-store`, and a 401
//! before any validation or upstream call).

mod helpers;
mod realtime;
mod references;
mod upstream;
mod validation;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::validation::RequestLocation;
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde_json::{json, Map, Value};

pub use realtime::{close_all, connection_count, RealtimeTimings};

use crate::body::JsonBody;
use helpers::MessageTags;
use references::{BUSINESS_REFERENCES_LIMITER, LINK_SUGGESTIONS_LIMITER};
use upstream::Ctx;
use validation::{
    array, coerced_int, input_id, object, optional_bool, optional_enum, optional_id, parse_query,
    InputId, Issues, Text, MAX_SAFE_INTEGER,
};

const MAX_MESSAGE_LENGTH: usize = 5000;
const MAX_NAME_LENGTH: usize = 100;
const MAX_DESCRIPTION_LENGTH: usize = 500;
const MAX_LIMIT: i64 = 100;
const MAX_CONVERSATIONS_LIMIT: i64 = 30;
const MAX_GROUP_MEMBERS: usize = 100;
const MAX_MESSAGE_TAGS: usize = 50;
const MAX_MESSAGE_ATTACHMENTS: usize = 10;
const MAX_ATTACHMENT_NAME_LENGTH: usize = 255;
const MAX_ATTACHMENT_TYPE_LENGTH: usize = 100;
/// 25 MiB, the limit of Message API.
const MAX_ATTACHMENT_SIZE: i64 = 25 * 1024 * 1024;
const SEARCH_TYPES: [&str; 3] = ["messages", "files", "people"];

/// The session-bound prefixes of the module.
pub const SESSION_BOUND_PATHS: [&str; 8] = [
    "/business-references",
    "/contacts",
    "/conversations",
    "/direct-messages",
    "/groups",
    "/link-suggestions",
    "/messaging",
    "/ws",
];

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/business-references")
            .route("", web::get().to(business_references))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/messaging")
            .route("/bootstrap", web::get().to(bootstrap))
            .route("/me", web::get().to(messaging_me))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/contacts")
            .route("", web::get().to(contacts))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/conversations")
            .route("", web::get().to(list_conversations))
            .route("/{conversationId}", web::get().to(open_conversation))
            .route("/{conversationId}", web::delete().to(delete_conversation))
            .route("/{conversationId}/read", web::post().to(mark_as_read))
            .route("/{conversationId}/members", web::get().to(list_members))
            .route("/{conversationId}/members", web::post().to(add_members))
            .route(
                "/{conversationId}/members/{userId}",
                web::delete().to(remove_member),
            )
            .route("/{conversationId}/leave", web::post().to(leave))
            .route("/{conversationId}/search", web::get().to(search))
            .route(
                "/{conversationId}/mention-suggestions",
                web::get().to(mention_suggestions),
            )
            .route(
                "/{conversationId}/attachments",
                web::post().to(sign_attachment),
            )
            .route(
                "/{conversationId}/attachments/{attachmentId}",
                web::get().to(attachment_download),
            )
            .route("/{conversationId}/messages", web::get().to(list_messages))
            .route("/{conversationId}/messages", web::post().to(send_message))
            .route(
                "/{conversationId}/messages/{messageId}",
                web::patch().to(edit_message),
            )
            .route(
                "/{conversationId}/messages/{messageId}",
                web::delete().to(delete_message),
            )
            .route(
                "/{conversationId}/messages/{messageId}/reactions",
                web::post().to(add_reaction),
            )
            .route(
                "/{conversationId}/messages/{messageId}/reactions",
                web::delete().to(remove_reaction),
            )
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/groups")
            .route("", web::post().to(create_group))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/link-suggestions")
            .route("", web::get().to(link_suggestions))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/direct-messages")
            .route("", web::post().to(direct_message))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    )
    .service(
        web::scope("/ws")
            .route("", web::get().to(realtime::handshake))
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store)),
    );
}

fn json_ok(status: u16, body: &Value) -> HttpResult<HttpResponse> {
    let status = actix_web::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(HttpResponse::build(status).json(body))
}

/// The path parameters of the route, checked in order (`<name>`, id kind); answered as their raw strings.
fn params(req: &HttpRequest, names: &[(&str, &str)]) -> HttpResult<Vec<String>> {
    let mut issues = Issues::default();
    let values: Vec<String> = names
        .iter()
        .map(|(name, kind)| {
            let raw = req.match_info().get(name).unwrap_or_default().to_owned();
            issues.take(name, input_id(kind, Some(&Value::String(raw.clone()))));
            raw
        })
        .collect();
    issues.finish(RequestLocation::Params)?;
    Ok(values)
}

fn query_of(req: &HttpRequest) -> Map<String, Value> {
    parse_query(req.query_string())
}

fn ids(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    kind: &str,
    bounds: (Option<usize>, usize, Option<&str>),
) -> Option<Vec<InputId>> {
    array(issues, path, value, bounds, |issues, path, item| {
        issues.take(path, input_id(kind, Some(item)))
    })
}

/// `links`: at most 50 `{ id: project-<n> | task-<n> | event-<n> }`.
fn links(issues: &mut Issues, value: Option<&Value>) -> Option<Vec<String>> {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:project|task|event)-\d{1,9}$").expect("valid pattern")
    });
    array(
        issues,
        "links",
        value,
        (None, MAX_MESSAGE_TAGS, None),
        |issues, path, item| {
            let Value::Object(link) = item else {
                issues.push(
                    path,
                    format!(
                        "Invalid input: expected object, received {}",
                        received_name(item)
                    ),
                );
                return None;
            };
            let id_path = format!("{path}.id");
            match link.get("id") {
                Some(Value::String(id)) if LINK.is_match(id) => Some(id.clone()),
                Some(Value::String(_)) => {
                    issues.push(&id_path, "Expected project-<id>, task-<id> or event-<id>");
                    None
                }
                other => {
                    issues.take::<()>(&id_path, Text::max(usize::MAX).required(other).map(drop));
                    None
                }
            }
        },
    )
}

fn received_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The tag fields shared by a new and an edited message.
fn message_tags(issues: &mut Issues, body: &Map<String, Value>) -> MessageTags {
    let mention_ids = body.get("mentionIds").and_then(|value| {
        ids(
            issues,
            "mentionIds",
            Some(value),
            "user",
            (None, MAX_MESSAGE_TAGS, None),
        )
    });
    let mention_everyone = issues
        .take(
            "mentionEveryone",
            optional_bool(body.get("mentionEveryone")),
        )
        .flatten();
    let group_mention_ids = body.get("groupMentionIds").and_then(|value| {
        ids(
            issues,
            "groupMentionIds",
            Some(value),
            "group",
            (None, MAX_MESSAGE_TAGS, None),
        )
    });
    let links = body
        .get("links")
        .and_then(|value| links(issues, Some(value)));
    MessageTags {
        reply_to: None,
        mention_ids,
        mention_everyone,
        group_mention_ids,
        links,
    }
}

fn ctx(session: &Session, declared: &'static [u16]) -> Ctx {
    Ctx::new(session, declared)
}

// --- Conversations ---

async fn list_conversations(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let query = query_of(&req);
    let mut issues = Issues::default();
    let search = issues
        .take(
            "search",
            Text::search(MAX_NAME_LENGTH).optional(query.get("search")),
        )
        .flatten();
    let limit = issues
        .take(
            "limit",
            coerced_int(query.get("limit"), 1, MAX_CONVERSATIONS_LIMIT),
        )
        .flatten();
    let cursor = issues
        .take(
            "cursor",
            Text::max(usize::MAX)
                .optional(query.get("cursor"))
                .and_then(|cursor| match cursor {
                    Some(text)
                        if !(1..=9).contains(&text.len())
                            || !text.bytes().all(|byte| byte.is_ascii_digit()) =>
                    {
                        Err(vec!["must be the nextCursor of a previous page".to_owned()])
                    }
                    other => Ok(other),
                }),
        )
        .flatten();
    issues.finish(RequestLocation::Query)?;
    let answer = helpers::fetch_conversations(
        search.as_deref(),
        limit,
        cursor.as_deref(),
        &ctx(&session, &[401]),
    )
    .await?;
    json_ok(200, &answer)
}

/// `limit` and `before` of a page of messages.
fn messages_query(req: &HttpRequest) -> HttpResult<(Option<i64>, Option<i64>)> {
    let query = query_of(req);
    let mut issues = Issues::default();
    let limit = issues
        .take("limit", coerced_int(query.get("limit"), 1, MAX_LIMIT))
        .flatten();
    let before = issues
        .take(
            "before",
            coerced_int(query.get("before"), 1, MAX_SAFE_INTEGER),
        )
        .flatten();
    issues.finish(RequestLocation::Query)?;
    Ok((limit, before))
}

async fn open_conversation(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let (limit, before) = messages_query(&req)?;
    let loaded =
        helpers::load_conversation(&conversation_id, limit, before, &ctx(&session, &[401, 404]))
            .await?;
    json_ok(200, &loaded.to_json(true))
}

async fn list_messages(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let (limit, before) = messages_query(&req)?;
    let loaded =
        helpers::load_conversation(&conversation_id, limit, before, &ctx(&session, &[401, 404]))
            .await?;
    json_ok(200, &loaded.to_json(false))
}

async fn delete_conversation(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    helpers::delete_conversation(&conversation_id, &ctx(&session, &[401, 403, 404])).await?;
    json_ok(
        200,
        &json!({ "deleted": true, "conversationId": conversation_id }),
    )
}

async fn mark_as_read(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    // The body is optional.
    let body = body.0.unwrap_or_else(|| json!({}));
    let body = object(Some(&body), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let read_until = issues
        .take(
            "readUntilMessageId",
            optional_id("message", body.get("readUntilMessageId")),
        )
        .flatten();
    issues.finish(RequestLocation::Body)?;
    let answer = helpers::mark_as_read(
        &conversation_id,
        read_until.as_ref(),
        &ctx(&session, &[401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn create_group(session: Session, body: JsonBody) -> HttpResult<HttpResponse> {
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let name = issues.take(
        "name",
        Text::written(MAX_NAME_LENGTH).required(body.get("name")),
    );
    issues.take(
        "description",
        Text {
            no_markup: true,
            ..Text::max(MAX_DESCRIPTION_LENGTH)
        }
        .optional(body.get("description")),
    );
    let members = ids(
        &mut issues,
        "memberIds",
        body.get("memberIds"),
        "user",
        (None, MAX_GROUP_MEMBERS, None),
    );
    issues.finish(RequestLocation::Body)?;
    let (Some(name), Some(members)) = (name, members) else {
        return Err(HttpError::bad_request("Validation failed"));
    };
    let conversation = helpers::create_group(&name, &members, &ctx(&session, &[400, 401])).await?;
    json_ok(201, &json!({ "conversation": conversation }))
}

// --- Messages ---

async fn send_message(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    // `attachmentIds` is read first (it decides whether `content` may be empty) but reported after it, in the
    // order of the schema.
    let mut attachment_issues = Issues::default();
    let attachments = match body.get("attachmentIds") {
        Some(value) => ids(
            &mut attachment_issues,
            "attachmentIds",
            Some(value),
            "attachment",
            (None, MAX_MESSAGE_ATTACHMENTS, None),
        ),
        None => Some(Vec::new()),
    };
    // A message that carries files may have no text.
    let with_files = attachments.as_ref().is_some_and(|ids| !ids.is_empty());
    let content_rule = Text {
        min: (!with_files).then_some(1),
        ..Text::written(MAX_MESSAGE_LENGTH)
    };
    let mut issues = Issues::default();
    let content = issues.take("content", content_rule.required(body.get("content")));
    issues.append(attachment_issues);
    let mut tags = message_tags(&mut issues, body);
    tags.reply_to = issues
        .take("replyTo", optional_id("message", body.get("replyTo")))
        .flatten();
    issues.finish(RequestLocation::Body)?;
    let content = content.unwrap_or_default();
    let answer = helpers::send_message(
        &conversation_id,
        &content,
        &tags,
        &attachments.unwrap_or_default(),
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(201, &answer)
}

async fn edit_message(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id, message_id] = <[String; 2]>::try_from(params(
        &req,
        &[("conversationId", "conversation"), ("messageId", "message")],
    )?)
    .unwrap_or_default();
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let content = issues.take(
        "content",
        Text::written(MAX_MESSAGE_LENGTH).required(body.get("content")),
    );
    let tags = message_tags(&mut issues, body);
    issues.finish(RequestLocation::Body)?;
    let answer = helpers::edit_message(
        &conversation_id,
        &message_id,
        &content.unwrap_or_default(),
        &tags,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn delete_message(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id, message_id] = <[String; 2]>::try_from(params(
        &req,
        &[("conversationId", "conversation"), ("messageId", "message")],
    )?)
    .unwrap_or_default();
    let answer = helpers::delete_message(
        &conversation_id,
        &message_id,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

/// The emoji of a reaction: 1 to 32 characters of emoji only.
fn emoji(value: Option<&Value>) -> Result<String, Vec<String>> {
    static HAS_EMOJI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\p{Extended_Pictographic}\p{Regional_Indicator}\x{20E3}]")
            .expect("valid pattern")
    });
    static ONLY_EMOJI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[\p{Extended_Pictographic}\p{Emoji_Component}\x{20E3}]+$")
            .expect("valid pattern")
    });
    let Some(Value::String(text)) = value else {
        return Text::max(64).required(value);
    };
    let mut messages = Text {
        min: Some(1),
        ..Text::max(64)
    }
    .check(text);
    if text.chars().count() > 32 {
        messages.push("must be at most 32 characters".to_owned());
    }
    if text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\u{feff}')
    {
        messages.push("must not contain whitespace or control characters".to_owned());
    }
    if !(HAS_EMOJI.is_match(text) && ONLY_EMOJI.is_match(text)) {
        messages.push("must be an emoji".to_owned());
    }
    if messages.is_empty() {
        Ok(text.clone())
    } else {
        Err(messages)
    }
}

async fn add_reaction(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id, message_id] = <[String; 2]>::try_from(params(
        &req,
        &[("conversationId", "conversation"), ("messageId", "message")],
    )?)
    .unwrap_or_default();
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let emoji = issues.take("emoji", emoji(body.get("emoji")));
    issues.finish(RequestLocation::Body)?;
    let answer = helpers::react(
        &conversation_id,
        &message_id,
        &emoji.unwrap_or_default(),
        true,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn remove_reaction(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id, message_id] = <[String; 2]>::try_from(params(
        &req,
        &[("conversationId", "conversation"), ("messageId", "message")],
    )?)
    .unwrap_or_default();
    let query = query_of(&req);
    let mut issues = Issues::default();
    let emoji = issues.take("emoji", emoji(query.get("emoji")));
    issues.finish(RequestLocation::Query)?;
    let answer = helpers::react(
        &conversation_id,
        &message_id,
        &emoji.unwrap_or_default(),
        false,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn direct_message(session: Session, body: JsonBody) -> HttpResult<HttpResponse> {
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let recipient = issues.take("recipientId", input_id("user", body.get("recipientId")));
    let message = issues.take(
        "message",
        Text::written(MAX_MESSAGE_LENGTH).required(body.get("message")),
    );
    let links = body
        .get("links")
        .and_then(|value| links(&mut issues, Some(value)));
    issues.finish(RequestLocation::Body)?;
    let (Some(recipient), Some(message)) = (recipient, message) else {
        return Err(HttpError::bad_request("Validation failed"));
    };
    let answer =
        helpers::create_direct_message(&recipient, &message, links, &ctx(&session, &[400, 401]))
            .await?;
    json_ok(201, &answer)
}

// --- Members, search, suggestions ---

async fn list_members(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let answer = helpers::fetch_members(&conversation_id, &ctx(&session, &[401, 404])).await?;
    json_ok(200, &answer)
}

async fn add_members(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let user_ids = ids(
        &mut issues,
        "userIds",
        body.get("userIds"),
        "user",
        (Some(1), MAX_MESSAGE_TAGS, None),
    );
    issues.finish(RequestLocation::Body)?;
    let answer = helpers::add_members(
        &conversation_id,
        &user_ids.unwrap_or_default(),
        &ctx(&session, &[400, 401, 403, 404, 409]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn remove_member(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id, user_id] = <[String; 2]>::try_from(params(
        &req,
        &[("conversationId", "conversation"), ("userId", "user")],
    )?)
    .unwrap_or_default();
    let answer =
        helpers::remove_member(&conversation_id, &user_id, &ctx(&session, &[401, 403, 404]))
            .await?;
    json_ok(200, &answer)
}

async fn leave(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    helpers::delete_conversation(&conversation_id, &ctx(&session, &[401, 403, 404])).await?;
    Ok(HttpResponse::NoContent().finish())
}

async fn search(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let query = query_of(&req);
    let mut issues = Issues::default();
    let q = issues.take(
        "q",
        Text {
            not_blank: true,
            ..Text::search(150)
        }
        .required(query.get("q")),
    );
    let kind = issues
        .take("type", optional_enum(query.get("type"), &SEARCH_TYPES))
        .flatten();
    let limit = issues
        .take("limit", coerced_int(query.get("limit"), 1, 50))
        .flatten();
    let offset = issues
        .take("offset", coerced_int(query.get("offset"), 0, 1_000_000))
        .flatten();
    issues.finish(RequestLocation::Query)?;
    let answer = helpers::search_conversation(
        &conversation_id,
        &q.unwrap_or_default(),
        kind,
        limit,
        offset,
        &ctx(&session, &[400, 401, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

async fn mention_suggestions(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let query = query_of(&req);
    let mut issues = Issues::default();
    let q = issues
        .take("q", Text::search(64).optional(query.get("q")))
        .flatten();
    issues.finish(RequestLocation::Query)?;
    let answer = helpers::fetch_mention_suggestions(
        &conversation_id,
        q.as_deref(),
        &ctx(&session, &[400, 401, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

// --- Contacts, profile, bootstrap, attachments ---

async fn contacts(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let query = query_of(&req);
    let mut issues = Issues::default();
    let search = issues
        .take(
            "search",
            Text::search(MAX_NAME_LENGTH).optional(query.get("search")),
        )
        .flatten();
    let limit = issues
        .take("limit", coerced_int(query.get("limit"), 1, MAX_LIMIT))
        .flatten();
    issues.finish(RequestLocation::Query)?;
    let contacts =
        helpers::fetch_contacts(search.as_deref(), limit, &ctx(&session, &[401])).await?;
    json_ok(200, &json!({ "contacts": contacts }))
}

async fn messaging_me(session: Session) -> HttpResult<HttpResponse> {
    let user = helpers::fetch_current_user(&ctx(&session, &[401])).await?;
    json_ok(200, &json!({ "currentUser": user }))
}

async fn bootstrap(session: Session) -> HttpResult<HttpResponse> {
    let answer = helpers::fetch_bootstrap(&ctx(&session, &[401])).await?;
    json_ok(200, &answer)
}

/// `POST /conversations/{conversationId}/attachments`: a presigned `PUT` for one file of the conversation. The
/// type allowlist and the storage belong to Message API (its 400 is relayed).
async fn sign_attachment(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let [conversation_id] =
        <[String; 1]>::try_from(params(&req, &[("conversationId", "conversation")])?)
            .unwrap_or_default();
    let body = object(body.0.as_ref(), RequestLocation::Body)?;
    let mut issues = Issues::default();
    let file_name = issues.take(
        "fileName",
        Text {
            min: Some(1),
            no_control: true,
            not_blank: true,
            ..Text::max(MAX_ATTACHMENT_NAME_LENGTH)
        }
        .required(body.get("fileName")),
    );
    let content_type = issues.take(
        "contentType",
        Text {
            min: Some(1),
            no_control: true,
            not_blank: true,
            ..Text::max(MAX_ATTACHMENT_TYPE_LENGTH)
        }
        .required(body.get("contentType")),
    );
    let size = issues
        .take(
            "sizeBytes",
            strict_int(body.get("sizeBytes"), 1, MAX_ATTACHMENT_SIZE),
        )
        .flatten();
    issues.finish(RequestLocation::Body)?;
    let (Some(file_name), Some(content_type), Some(size)) = (file_name, content_type, size) else {
        return Err(HttpError::bad_request("Validation failed"));
    };
    let answer = helpers::sign_attachment(
        &conversation_id,
        file_name.trim(),
        &content_type,
        size,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(201, &answer)
}

/// `GET /conversations/{conversationId}/attachments/{attachmentId}`: a short-lived URL that downloads the file
/// under its name. Members only (Message API's 403 / 404 relayed).
async fn attachment_download(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let [conversation_id, attachment_id] = <[String; 2]>::try_from(params(
        &req,
        &[
            ("conversationId", "conversation"),
            ("attachmentId", "attachment"),
        ],
    )?)
    .unwrap_or_default();
    let answer = helpers::attachment_download(
        &conversation_id,
        &attachment_id,
        &ctx(&session, &[400, 401, 403, 404]),
    )
    .await?;
    json_ok(200, &answer)
}

/// A required JSON integer in `min..=max` (no string, no fraction).
fn strict_int(value: Option<&Value>, min: i64, max: i64) -> Result<Option<i64>, Vec<String>> {
    let Some(Value::Number(number)) = value else {
        return Err(vec![format!(
            "Invalid input: expected int, received {}",
            value.map_or("undefined", received_name)
        )]);
    };
    let Some(int) = number.as_i64() else {
        return Err(vec![
            "Invalid input: expected int, received number".to_owned()
        ]);
    };
    if int < min {
        return Err(vec![format!("Too small: expected int to be >={min}")]);
    }
    if int > max {
        return Err(vec![format!("Too big: expected int to be <={max}")]);
    }
    Ok(Some(int))
}

// --- Business references and link suggestions ---

async fn business_references(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    BUSINESS_REFERENCES_LIMITER.check(&req)?;
    let answer = references::business_references(&ctx(&session, &[401])).await;
    json_ok(200, &answer)
}

async fn link_suggestions(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    LINK_SUGGESTIONS_LIMITER.check(&req)?;
    let query = query_of(&req);
    let mut issues = Issues::default();
    let q = issues
        .take("q", Text::search(MAX_NAME_LENGTH).optional(query.get("q")))
        .flatten();
    issues.finish(RequestLocation::Query)?;
    let needle = helpers::fold_text(q.as_deref().unwrap_or_default());
    let (found, sources) = references::load_references(&ctx(&session, &[401])).await;
    let items: Vec<Value> = found
        .iter()
        .filter(|reference| helpers::fold_text(&reference.title).contains(&needle))
        .filter_map(references::link_suggestion)
        .take(references::MAX_LINK_SUGGESTIONS)
        .collect();
    json_ok(200, &json!({ "items": items, "sources": sources }))
}
