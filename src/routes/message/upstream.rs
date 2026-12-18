//! Upstream calls of the messaging module: Message API (conversations), Core API (directory, roles), Project API and
//! Calendar API (business references, titles of the linked objects). Every call carries the caller's session; the
//! base URL is read on every call (503 when the service is not configured).

use std::time::Duration;

use mairie360_bffs_lib::upstream::{
    call_upstream, upstream_error, with_authorization, CallOptions, UpstreamCall, UpstreamError,
};
use mairie360_bffs_lib::{HttpResult, Session};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The HTTP method of an upstream call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

pub const MESSAGE_API: &str = "MESSAGE_API";
pub const CORE_API: &str = "CORE_API";
pub const PROJECT_API: &str = "PROJECT_API";
pub const CALENDAR_API: &str = "CALENDAR_API";

/// Timeout of a Message API or Core API call.
pub const MESSAGE_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout of a Project API / Calendar API read of the business references.
pub const BUSINESS_TIMEOUT: Duration = Duration::from_secs(8);
/// Timeout of the read of a linked object's title.
pub const TITLE_TIMEOUT: Duration = Duration::from_secs(3);

/// What every upstream call of a route needs: the caller's verified session and the upstream 4xx the route declares
/// (relayed as is; any other failure becomes a 502).
#[derive(Debug, Clone)]
pub struct Ctx {
    /// `Bearer <token>`, forwarded upstream.
    pub authorization: String,
    /// The verified `sub`.
    pub user_id: i64,
    /// The verified `role` claim, `None` when missing or blank.
    pub role: Option<String>,
    pub declared: &'static [u16],
}

impl Ctx {
    pub fn new(session: &Session, declared: &'static [u16]) -> Self {
        Self {
            authorization: session.authorization(),
            user_id: session.user_id,
            role: session.role.clone(),
            declared,
        }
    }

    /// The same caller, with other declared statuses.
    #[must_use]
    pub fn with_declared(&self, declared: &'static [u16]) -> Self {
        Self {
            declared,
            ..self.clone()
        }
    }
}

/// One upstream request.
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub service: &'a str,
    pub method: Method,
    pub path: &'a str,
    pub query: &'a [(&'a str, String)],
    pub body: Option<&'a Value>,
    pub timeout: Duration,
}

impl<'a> Call<'a> {
    pub const fn get(service: &'a str, path: &'a str, query: &'a [(&'a str, String)]) -> Self {
        Self {
            service,
            method: Method::Get,
            path,
            query,
            body: None,
            timeout: MESSAGE_TIMEOUT,
        }
    }

    pub const fn with(
        method: Method,
        service: &'a str,
        path: &'a str,
        body: Option<&'a Value>,
    ) -> Self {
        Self {
            service,
            method,
            path,
            query: &[],
            body,
            timeout: MESSAGE_TIMEOUT,
        }
    }

    #[must_use]
    pub const fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub const fn query(mut self, query: &'a [(&'a str, String)]) -> Self {
        self.query = query;
        self
    }

    fn build(&self, authorization: &str) -> UpstreamCall {
        let upstream = with_authorization(self.service, authorization);
        let call = match self.method {
            Method::Get => upstream.get(self.path),
            Method::Post => upstream.post(self.path),
            Method::Patch => upstream.patch(self.path),
            Method::Delete => upstream.delete(self.path),
        };
        let mut call = call.timeout(self.timeout);
        if !self.query.is_empty() {
            call = call.query(self.query);
        }
        if let Some(body) = self.body {
            call = call.json(body);
        }
        call
    }

    /// Sends the call and reads its JSON answer; `retry` only for idempotent reads.
    ///
    /// # Errors
    /// The mapped failure: a declared 4xx relayed, a 429 with its delay, else 502 (503 when not configured).
    pub async fn json<T: DeserializeOwned>(self, ctx: &Ctx, retry: bool) -> HttpResult<T> {
        let options = CallOptions::declared(ctx.declared);
        let options = if retry { options.with_retry() } else { options };
        call_upstream(self.service, options, || {
            self.build(&ctx.authorization).send_json::<T>()
        })
        .await
    }

    /// Sends the call and ignores its body.
    ///
    /// # Errors
    /// See [`Call::json`].
    pub async fn empty(self, ctx: &Ctx) -> HttpResult<()> {
        self.raw(ctx)
            .await
            .map_err(|error| upstream_error(self.service, &error, ctx.declared))
    }

    /// Sends the call once and keeps the upstream failure as is, for routes that read its status.
    ///
    /// # Errors
    /// The upstream failure.
    pub async fn raw(self, ctx: &Ctx) -> Result<(), UpstreamError> {
        self.build(&ctx.authorization).send_empty().await
    }
}

// --- Message API ---

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ChatView {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub contact_id: Option<i64>,
    #[serde(default)]
    pub member_count: i64,
    #[serde(default)]
    pub unread_count: i64,
    /// Start of the latest message that is not deleted, `None` for a chat without one.
    #[serde(default)]
    pub last_message: Option<String>,
    /// Sending date (RFC 3339) of that message.
    #[serde(default)]
    pub last_message_at: Option<String>,
    /// Whether the contact of a direct chat is connected, `None` for a group chat.
    #[serde(default)]
    pub contact_online: Option<bool>,
    /// Groups of the contact of a direct chat, `None` for a group chat or a contact without group.
    #[serde(default)]
    pub contact_department: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatsPage {
    #[serde(default)]
    pub chats: Vec<ChatView>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatPage {
    pub chat: ChatView,
    #[serde(default)]
    pub messages: Vec<MessageView>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub next_before: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct QuotedView {
    pub id: i64,
    #[serde(default)]
    pub sender_id: Option<i64>,
    #[serde(default)]
    pub excerpt: Option<String>,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SystemEventView {
    pub action: String,
    pub actor_id: i64,
    #[serde(default)]
    pub user_ids: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct LinkView {
    pub kind: String,
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReactionView {
    pub emoji: String,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub user_ids: Vec<i64>,
}

/// A message as Message API answers it; every field but the id is optional, like what the TypeScript BFF read.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct MessageView {
    pub id: i64,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub sender_id: Option<i64>,
    #[serde(default)]
    pub citation: Option<i64>,
    #[serde(default)]
    pub quoted: Option<QuotedView>,
    #[serde(default)]
    pub deleted: Option<bool>,
    #[serde(default)]
    pub edited_at: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub system_event: Option<SystemEventView>,
    #[serde(default)]
    pub mentions: Option<Vec<i64>>,
    #[serde(default)]
    pub mentions_everyone: Option<bool>,
    #[serde(default)]
    pub group_mentions: Option<Vec<i64>>,
    #[serde(default)]
    pub links: Option<Vec<LinkView>>,
    #[serde(default)]
    pub reactions: Option<Vec<ReactionView>>,
    #[serde(default)]
    pub attachments: Option<Vec<AttachmentView>>,
}

/// A file of a message (Message API `attachments`).
#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentView {
    pub id: i64,
    pub file_name: String,
    pub content_type: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatUser {
    pub id: i64,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub is_admin: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UsersPage {
    #[serde(default)]
    pub users: Vec<ChatUser>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MentionGroup {
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MentionGroups {
    #[serde(default)]
    pub groups: Vec<MentionGroup>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IdView {
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PostedMessage {
    pub message: MessageView,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UnreadView {
    #[serde(default)]
    pub unread_count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReactionsView {
    #[serde(default)]
    pub reactions: Vec<ReactionView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddedUsers {
    #[serde(default)]
    pub system_message: Option<MessageView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchPage {
    #[serde(default)]
    pub items: Vec<Value>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub total: i64,
}

// --- Core API ---

#[derive(Debug, Clone, Deserialize, Default)]
pub struct DirectoryUser {
    pub id: i64,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub roles: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Directory {
    #[serde(default)]
    pub users: Vec<DirectoryUser>,
}

// --- Project API and Calendar API ---

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectItem {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tasks_total: i64,
    #[serde(default)]
    pub tasks_completed: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectsPage {
    #[serde(default)]
    pub projects: Vec<ProjectItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaskItem {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub assigned_to: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TasksPage {
    #[serde(default)]
    pub tasks: Vec<TaskItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EventItem {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub is_member: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CalendarPage {
    #[serde(default)]
    pub events: Vec<EventItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectDetail {
    pub project: NamedView,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NamedView {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TitledView {
    #[serde(default)]
    pub title: Option<String>,
}

/// Names of the caller's roles from Core API `GET /api/v1/user/me/` (`roles`, else `[role]`), retried once.
///
/// # Errors
/// The mapped failure of the call.
pub async fn read_caller_roles(ctx: &Ctx) -> HttpResult<Vec<String>> {
    let me: Value = Call::get(CORE_API, "/api/v1/user/me/", &[])
        .json(ctx, true)
        .await?;
    let roles = match me.get("roles") {
        Some(Value::Array(roles)) => roles.clone(),
        Some(Value::Null) | None => match me.get("role") {
            Some(Value::String(role)) if !role.is_empty() => vec![Value::String(role.clone())],
            _ => Vec::new(),
        },
        Some(_) => Vec::new(),
    };
    Ok(roles
        .into_iter()
        .filter_map(|role| match role {
            Value::String(role) => Some(role),
            _ => None,
        })
        .collect())
}

/// The caller's roles: the role of the token, or Core's when the token has none (an unreadable answer is no role).
pub async fn caller_roles(ctx: &Ctx, declared: &'static [u16]) -> Vec<String> {
    match &ctx.role {
        Some(role) => vec![role.clone()],
        None => read_caller_roles(&ctx.with_declared(declared))
            .await
            .unwrap_or_default(),
    }
}

/// Longest `ids` query Core API accepts.
const MAX_IDS_QUERY_LENGTH: usize = 255;

/// Splits `ids` (deduplicated, in order) into comma-separated lists of at most 255 characters.
#[must_use]
pub fn ids_queries(ids: &[i64]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut queries = Vec::new();
    let mut current = String::new();
    for id in ids.iter().filter(|id| seen.insert(**id)) {
        let next = if current.is_empty() {
            id.to_string()
        } else {
            format!("{current},{id}")
        };
        if next.len() > MAX_IDS_QUERY_LENGTH && !current.is_empty() {
            queries.push(std::mem::replace(&mut current, id.to_string()));
        } else {
            current = next;
        }
    }
    if !current.is_empty() {
        queries.push(current);
    }
    queries
}

/// One directory listing (an idempotent read: retried once).
///
/// # Errors
/// The mapped failure.
pub async fn list_directory(ctx: &Ctx, query: &[(&str, String)]) -> HttpResult<Vec<DirectoryUser>> {
    let directory: Directory = Call::get(CORE_API, "/api/v1/user/", query)
        .json(ctx, true)
        .await?;
    Ok(directory.users)
}

/// Agents by id (unknown ids are absent): one directory read per `ids` list, all at once.
///
/// # Errors
/// The first failure.
pub async fn list_contacts_by_ids(ctx: &Ctx, ids: &[i64]) -> HttpResult<Vec<DirectoryUser>> {
    let queries = ids_queries(ids);
    let pages = futures_util::future::try_join_all(
        queries
            .into_iter()
            .map(|ids| async move { list_directory(ctx, &[("ids", ids)]).await }),
    )
    .await?;
    Ok(pages.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_ids_into_lists_core_accepts() {
        let ids: Vec<i64> = (0..100).map(|index| 1_000_000 + index).collect();
        let queries = ids_queries(&ids);
        assert!(queries.len() > 1);
        assert!(queries.iter().all(|query| query.len() <= 255));
        let back: Vec<i64> = queries
            .join(",")
            .split(',')
            .map(|id| id.parse().unwrap())
            .collect();
        assert_eq!(back, ids);
        assert_eq!(ids_queries(&[7, 8, 7]), ["7,8"]);
        assert!(ids_queries(&[]).is_empty());
    }
}
