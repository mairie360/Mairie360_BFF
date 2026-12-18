//! What the messaging routes do: the Message API calls of each operation and the mapping of its answers to the ids
//! and shapes of the contract (`conversation-<n>`, `message-<n>`, `user-<n>`, `group-<n>`).

use std::collections::{HashMap, HashSet};

use mairie360_bffs_lib::dates::{utc_to_wall_clock, PARIS_TIME_ZONE};
use mairie360_bffs_lib::roles::is_admin_role;
use mairie360_bffs_lib::{HttpError, HttpResult};
use regex::Regex;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use super::references::read_link_titles;
use super::upstream::{
    caller_roles, list_contacts_by_ids, list_directory, AddedUsers, AttachmentView, Call, ChatPage,
    ChatUser, ChatView, ChatsPage, Ctx, DirectoryUser, IdView, LinkView, MentionGroup,
    MentionGroups, MessageView, Method, PostedMessage, ReactionView, ReactionsView, SearchPage,
    UnreadView, UsersPage, MESSAGE_API,
};
use super::validation::{numeric_id, InputId};

/// Largest page a Message API listing serves.
pub const MESSAGE_API_PAGE_SIZE: i64 = 100;
/// Conversations per page of `GET /conversations` when `limit` is absent.
pub const DEFAULT_CONVERSATIONS_LIMIT: i64 = 20;
/// Messages per page of a conversation when `limit` is absent.
pub const DEFAULT_MESSAGES_LIMIT: i64 = 30;
/// Most pages read when listing the members of one chat (20 pages of 100 members).
const MAX_MESSAGE_API_PAGES: i64 = 20;
/// Conversations the bootstrap tries to open when the first ones are deleted while it runs.
const MAX_BOOTSTRAP_ATTEMPTS: usize = 3;
/// How far back the read of a deleted message looks for its tombstone.
const TOMBSTONE_LOOKBACK_MS: i64 = 5 * 60_000;
/// Messages read back after a membership change to find the system note it wrote.
const SYSTEM_NOTE_LOOKUP: i64 = 5;
/// Longest excerpt of a message found by a search, in UTF-16 code units (as the front counts them).
pub const SEARCH_EXCERPT_LENGTH: usize = 200;

pub fn public_chat_id(id: i64) -> String {
    format!("conversation-{id}")
}

fn public_message_id(id: i64) -> String {
    format!("message-{id}")
}

pub fn public_user_id(id: i64) -> String {
    format!("user-{id}")
}

fn public_group_id(id: i64) -> String {
    format!("group-{id}")
}

/// The first letters of the first two words, upper-cased.
#[must_use]
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .take(2)
        .filter_map(|part| part.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

fn full_name(first: Option<&str>, last: Option<&str>) -> String {
    [first, last]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn chat_user_name(user: &ChatUser) -> String {
    full_name(user.first_name.as_deref(), user.last_name.as_deref())
}

fn directory_name(user: &DirectoryUser) -> String {
    full_name(user.first_name.as_deref(), user.last_name.as_deref())
}

/// A contact: the name, else the e-mail, else `Utilisateur <id>`; an empty e-mail is left out.
fn contact(id: i64, name: &str, email: Option<&str>) -> Value {
    let trimmed_email = email.map(str::trim).filter(|email| !email.is_empty());
    let name = if name.is_empty() {
        trimmed_email.map_or_else(|| format!("Utilisateur {id}"), str::to_owned)
    } else {
        name.to_owned()
    };
    let mut contact = json!({
        "id": public_user_id(id),
        "name": name,
        "initials": initials(&name),
    });
    if let (Some(email), Some(_)) = (email, trimmed_email) {
        contact["email"] = json!(email);
    }
    contact
}

fn directory_contact(user: &DirectoryUser) -> Value {
    contact(user.id, &directory_name(user), user.email.as_deref())
}

/// A member of an opened chat; the contact of a direct chat carries what the chat tells about them.
fn participant(chat: &ChatView, id: i64, name: &str) -> Value {
    let mut member = contact(id, name, None);
    if chat.contact_id == Some(id) {
        if let Some(online) = chat.contact_online {
            member["presence"] = json!(if online { "online" } else { "offline" });
        }
        if let Some(department) = chat.contact_department.as_deref().filter(|d| !d.is_empty()) {
            member["department"] = json!(department);
        }
    }
    member
}

fn member_count_label(count: i64) -> String {
    format!("{count} {}", if count > 1 { "membres" } else { "membre" })
}

/// A conversation as the list shows it; `last` is its latest message (content, date) when the caller knows it,
/// otherwise the one the Message API sent with the chat.
#[must_use]
pub fn conversation_of(chat: &ChatView, last: Option<(&str, &str)>) -> Value {
    let last = last.or_else(|| {
        chat.last_message
            .as_deref()
            .zip(chat.last_message_at.as_deref())
    });
    let mut conversation = Map::new();
    conversation.insert("id".into(), json!(public_chat_id(chat.id)));
    if let Some((content, created_at)) = last {
        conversation.insert("lastMessage".into(), json!(content));
        conversation.insert("lastMessageAt".into(), json!(created_at));
    }
    conversation.insert("unreadCount".into(), json!(chat.unread_count));
    conversation.insert("memberCount".into(), json!(chat.member_count));
    if chat.kind == "direct" {
        let name = if chat.name.is_empty() {
            chat.contact_id
                .map_or_else(String::new, |id| format!("Utilisateur {id}"))
        } else {
            chat.name.clone()
        };
        conversation.insert("name".into(), json!(name));
        conversation.insert("kind".into(), json!("direct"));
        if let Some(contact_id) = chat.contact_id {
            conversation.insert("contactId".into(), json!(public_user_id(contact_id)));
        }
        conversation.insert("initials".into(), json!(initials(&name)));
        if let Some(online) = chat.contact_online {
            let presence = if online { "online" } else { "offline" };
            conversation.insert("presence".into(), json!(presence));
        }
        if let Some(department) = chat.contact_department.as_deref().filter(|d| !d.is_empty()) {
            conversation.insert("department".into(), json!(department));
        }
    } else {
        conversation.insert("name".into(), json!(chat.name));
        if chat.member_count > 0 {
            conversation.insert(
                "department".into(),
                json!(member_count_label(chat.member_count)),
            );
        }
        conversation.insert("kind".into(), json!("group"));
        conversation.insert("initials".into(), json!(initials(&chat.name)));
    }
    Value::Object(conversation)
}

/// Names a page of messages refers to: agents and groups by id, linked objects by `<kind>-<id>`.
#[derive(Debug, Default)]
pub struct NameBook {
    pub users: HashMap<i64, String>,
    pub groups: HashMap<i64, String>,
    pub links: HashMap<String, String>,
}

fn member_names(users: &[ChatUser]) -> HashMap<i64, String> {
    users
        .iter()
        .filter_map(|user| {
            let name = chat_user_name(user);
            (!name.is_empty()).then_some((user.id, name))
        })
        .collect()
}

/// Agents a message names without being its author: mentions, reactions, the actor and the targets of a system note.
fn referenced_user_ids(message: &MessageView) -> Vec<i64> {
    let mut ids: Vec<i64> = message.mentions.clone().unwrap_or_default();
    for reaction in message.reactions.iter().flatten() {
        ids.extend(&reaction.user_ids);
    }
    if let Some(event) = &message.system_event {
        ids.push(event.actor_id);
        ids.extend(&event.user_ids);
    }
    ids
}

/// Base URL of a front (`PROJECT_FRONT_URL`, `CALENDAR_FRONT_URL`), read on every call; `None` when unset or not http(s).
fn front_url(variable: &str) -> Option<String> {
    let value = std::env::var(variable).ok()?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// Page of a business object in its front: a project, a task with its project, an event on its Paris day.
#[must_use]
pub fn business_object_url(
    kind: &str,
    id: i64,
    project_id: Option<i64>,
    start: Option<&str>,
) -> Option<String> {
    let base = front_url(if kind == "event" {
        "CALENDAR_FRONT_URL"
    } else {
        "PROJECT_FRONT_URL"
    })?;
    let query = match kind {
        "project" => format!("project={id}"),
        "task" => format!("project={}&task={id}", project_id?),
        _ => {
            let (date, _) = utc_to_wall_clock(start?, PARIS_TIME_ZONE);
            let date: String = url::form_urlencoded::byte_serialize(date.as_bytes()).collect();
            format!("date={date}&event={id}")
        }
    };
    Some(format!("{base}/?{query}"))
}

pub fn link_key(link: &LinkView) -> String {
    format!("{}-{}", link.kind, link.id)
}

fn link_of(link: &LinkView, titles: &HashMap<String, String>) -> Value {
    let mut value = Map::new();
    value.insert("id".into(), json!(link_key(link)));
    value.insert("kind".into(), json!(link.kind));
    if let Some(title) = titles.get(&link_key(link)) {
        value.insert("title".into(), json!(title));
    }
    if let Some(url) =
        business_object_url(&link.kind, link.id, link.project_id, link.start.as_deref())
    {
        value.insert("url".into(), json!(url));
    }
    Value::Object(value)
}

fn reactions_of(reactions: &[ReactionView], current_user_id: i64, names: &NameBook) -> Value {
    Value::Array(
        reactions
            .iter()
            .map(|reaction| {
                json!({
                    "emoji": reaction.emoji,
                    "count": reaction.count,
                    "reactedByMe": reaction.user_ids.contains(&current_user_id),
                    "userNames": reaction
                        .user_ids
                        .iter()
                        .filter_map(|id| names.users.get(id))
                        .collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

pub fn public_attachment_id(id: i64) -> String {
    format!("attachment-{id}")
}

/// A file of a message of the contract: downloaded through `GET /conversations/{id}/attachments/{attachmentId}`,
/// so it carries no URL.
fn attachment_of(attachment: &AttachmentView) -> Value {
    json!({
        "id": public_attachment_id(attachment.id),
        "name": attachment.file_name,
        "type": attachment.content_type,
        "size": attachment.size_bytes,
    })
}

/// A message of the contract. The author's name is the one of a current member; a deleted quote keeps only its id.
#[must_use]
pub fn message_of(
    message: &MessageView,
    current_user_id: i64,
    chat_id: i64,
    names: &NameBook,
) -> Value {
    let mut dto = Map::new();
    dto.insert("id".into(), json!(public_message_id(message.id)));
    dto.insert("conversationId".into(), json!(public_chat_id(chat_id)));
    dto.insert("content".into(), json!(message.content));
    dto.insert("sentAt".into(), json!(message.created_at));
    if let Some(sender) = message.sender_id {
        dto.insert("authorId".into(), json!(public_user_id(sender)));
        if let Some(name) = names.users.get(&sender) {
            dto.insert("authorName".into(), json!(name));
        }
    }
    let outgoing = message.sender_id == Some(current_user_id);
    dto.insert(
        "direction".into(),
        json!(if outgoing { "outgoing" } else { "incoming" }),
    );
    dto.insert(
        "attachments".into(),
        Value::Array(
            message
                .attachments
                .iter()
                .flatten()
                .map(attachment_of)
                .collect(),
        ),
    );
    let mentions: Vec<Value> = message
        .mentions
        .iter()
        .flatten()
        .filter_map(|id| {
            names
                .users
                .get(id)
                .map(|name| json!({ "id": public_user_id(*id), "name": name }))
        })
        .collect();
    dto.insert("mentions".into(), Value::Array(mentions));
    if let Some(citation) = message.citation {
        dto.insert("citation".into(), json!(public_message_id(citation)));
    }
    if let Some(quoted) = &message.quoted {
        let value = if quoted.deleted {
            json!({ "id": public_message_id(quoted.id), "deleted": true })
        } else {
            let mut value = Map::new();
            value.insert("id".into(), json!(public_message_id(quoted.id)));
            if let Some(sender) = quoted.sender_id {
                value.insert("authorId".into(), json!(public_user_id(sender)));
                if let Some(name) = names.users.get(&sender) {
                    value.insert("authorName".into(), json!(name));
                }
            }
            value.insert(
                "excerpt".into(),
                json!(quoted.excerpt.clone().unwrap_or_default()),
            );
            value.insert("deleted".into(), json!(false));
            Value::Object(value)
        };
        dto.insert("quoted".into(), value);
    }
    dto.insert(
        "kind".into(),
        json!(message.kind.clone().unwrap_or_else(|| "user".to_owned())),
    );
    if let Some(event) = &message.system_event {
        let mut value = Map::new();
        value.insert("action".into(), json!(event.action));
        value.insert("actorId".into(), json!(public_user_id(event.actor_id)));
        if let Some(name) = names.users.get(&event.actor_id) {
            value.insert("actorName".into(), json!(name));
        }
        value.insert(
            "userIds".into(),
            json!(event
                .user_ids
                .iter()
                .map(|id| public_user_id(*id))
                .collect::<Vec<_>>()),
        );
        value.insert(
            "userNames".into(),
            json!(event
                .user_ids
                .iter()
                .filter_map(|id| names.users.get(id))
                .collect::<Vec<_>>()),
        );
        dto.insert("systemEvent".into(), Value::Object(value));
    }
    if let Some(edited_at) = message.edited_at.as_deref().filter(|at| !at.is_empty()) {
        dto.insert("editedAt".into(), json!(edited_at));
    }
    dto.insert("deleted".into(), json!(message.deleted.unwrap_or(false)));
    dto.insert(
        "mentionsEveryone".into(),
        json!(message.mentions_everyone.unwrap_or(false)),
    );
    let groups: Vec<Value> = message
        .group_mentions
        .iter()
        .flatten()
        .map(|id| match names.groups.get(id) {
            Some(name) => json!({ "id": public_group_id(*id), "name": name }),
            None => json!({ "id": public_group_id(*id) }),
        })
        .collect();
    dto.insert("groupMentions".into(), Value::Array(groups));
    dto.insert(
        "links".into(),
        Value::Array(
            message
                .links
                .iter()
                .flatten()
                .map(|link| link_of(link, &names.links))
                .collect(),
        ),
    );
    dto.insert(
        "reactions".into(),
        reactions_of(
            message.reactions.as_deref().unwrap_or_default(),
            current_user_id,
            names,
        ),
    );
    Value::Object(dto)
}

/// Every member of the chat with their names, page by page (Message API gives `has_more`, no total).
async fn list_chat_users(chat_id: i64, ctx: &Ctx) -> HttpResult<Vec<ChatUser>> {
    let path = format!("/api/v1/chats/{chat_id}/users/");
    let mut users: Vec<ChatUser> = Vec::new();
    let mut index: HashMap<i64, usize> = HashMap::new();
    for page in 0..MAX_MESSAGE_API_PAGES {
        let query = [
            ("limit", MESSAGE_API_PAGE_SIZE.to_string()),
            ("offset", (page * MESSAGE_API_PAGE_SIZE).to_string()),
        ];
        // Sequential on purpose: the next page is only known once this one says `has_more`.
        let response: UsersPage = Call::get(MESSAGE_API, &path, &query)
            .json(ctx, true)
            .await?;
        for user in response.users {
            match index.get(&user.id) {
                Some(position) => users[*position] = user,
                None => {
                    index.insert(user.id, users.len());
                    users.push(user);
                }
            }
        }
        if !response.has_more {
            break;
        }
    }
    Ok(users)
}

/// One page of the messages of the chat, oldest first, with the chat itself.
async fn get_chat_page(chat_id: i64, query: &[(&str, String)], ctx: &Ctx) -> HttpResult<ChatPage> {
    let path = format!("/api/v1/chats/{chat_id}/");
    Call::get(MESSAGE_API, &path, query).json(ctx, true).await
}

/// The groups of the members of the chat whose name contains `q` (at most 20).
async fn list_mention_groups(
    chat_id: i64,
    q: Option<&str>,
    ctx: &Ctx,
) -> HttpResult<Vec<MentionGroup>> {
    let path = format!("/api/v1/chats/{chat_id}/mention-groups/");
    let query: Vec<(&str, String)> = q.map(|q| ("q", q.to_owned())).into_iter().collect();
    let groups: MentionGroups = Call::get(MESSAGE_API, &path, &query)
        .json(ctx, true)
        .await?;
    Ok(groups.groups)
}

/// The names `messages` refer to: the members', completed by one directory read for the others they name, the groups
/// when a message mentions one, and the titles of the linked objects. A failed read only leaves names out.
async fn name_book(
    chat_id: i64,
    users: &[ChatUser],
    messages: &[&MessageView],
    ctx: &Ctx,
) -> NameBook {
    let mut known = member_names(users);
    let mut seen = HashSet::new();
    let missing: Vec<i64> = messages
        .iter()
        .flat_map(|message| referenced_user_ids(message))
        .filter(|id| seen.insert(*id) && !known.contains_key(id))
        .collect();
    let mentions_group = messages.iter().any(|message| {
        message
            .group_mentions
            .as_ref()
            .is_some_and(|ids| !ids.is_empty())
    });
    let links: Vec<LinkView> = messages
        .iter()
        .filter(|message| !message.deleted.unwrap_or(false))
        .flat_map(|message| message.links.clone().unwrap_or_default())
        .collect();
    let quiet = ctx.with_declared(&[]);
    let (directory, groups, titles) = futures_util::join!(
        async {
            if missing.is_empty() {
                Vec::new()
            } else {
                list_contacts_by_ids(&quiet, &missing)
                    .await
                    .unwrap_or_default()
            }
        },
        async {
            if mentions_group {
                list_mention_groups(chat_id, None, &quiet)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        },
        async {
            if links.is_empty() {
                HashMap::new()
            } else {
                read_link_titles(ctx, &links).await
            }
        },
    );
    for user in directory {
        let name = directory_name(&user);
        if !name.is_empty() {
            known.entry(user.id).or_insert(name);
        }
    }
    NameBook {
        users: known,
        groups: groups
            .into_iter()
            .map(|group| (group.id, group.name))
            .collect(),
        links: titles,
    }
}

fn require_chat_id(conversation_id: &str) -> HttpResult<i64> {
    numeric_id(conversation_id).ok_or_else(|| HttpError::bad_request("Invalid conversation id"))
}

fn require_message_id(message_id: &str) -> HttpResult<i64> {
    numeric_id(message_id).ok_or_else(|| HttpError::bad_request("Invalid message id"))
}

/// The caller's profile from Core API's directory (401 when the directory does not know the caller).
///
/// # Errors
/// 401 `Authenticated user not found`, or the mapped failure of the read.
pub async fn fetch_current_user(ctx: &Ctx) -> HttpResult<Value> {
    let users = list_contacts_by_ids(ctx, &[ctx.user_id]).await?;
    let user = users
        .first()
        .ok_or_else(|| HttpError::with_message(401, "Authenticated user not found"))?;
    let name = [user.first_name.as_deref(), user.last_name.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let roles: Vec<&str> = user
        .roles
        .iter()
        .flatten()
        .map(String::as_str)
        .filter(|role| !role.trim().is_empty())
        .collect();
    let mut profile = Map::new();
    profile.insert("id".into(), json!(public_user_id(ctx.user_id)));
    profile.insert("name".into(), json!(name.trim()));
    if let Some(email) = user
        .email
        .as_deref()
        .filter(|email| !email.trim().is_empty())
    {
        profile.insert("email".into(), json!(email));
    }
    if !roles.is_empty() {
        profile.insert("role".into(), json!(roles.join(", ")));
    }
    Ok(Value::Object(profile))
}

/// One page of the caller's conversations, newest first (one Message API call); `nextCursor` absent on the last page.
///
/// # Errors
/// 400 `Invalid cursor`, or the mapped failure of the call.
pub async fn fetch_conversations(
    search: Option<&str>,
    limit: Option<i64>,
    cursor: Option<&str>,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let page_size = limit
        .unwrap_or(DEFAULT_CONVERSATIONS_LIMIT)
        .min(MESSAGE_API_PAGE_SIZE);
    let offset: i64 = match cursor {
        None => 0,
        Some(cursor)
            if (1..=9).contains(&cursor.len()) && cursor.bytes().all(|b| b.is_ascii_digit()) =>
        {
            cursor.parse().unwrap_or(0)
        }
        Some(_) => return Err(HttpError::bad_request("Invalid cursor")),
    };
    let mut query = vec![
        ("limit", page_size.to_string()),
        ("offset", offset.to_string()),
    ];
    if let Some(search) = search.map(str::trim).filter(|search| !search.is_empty()) {
        query.push(("search", search.to_owned()));
    }
    let page: ChatsPage = Call::get(MESSAGE_API, "/api/v1/chats/", &query)
        .json(ctx, true)
        .await?;
    let mut answer = json!({
        "conversations": page.chats.iter().map(|chat| conversation_of(chat, None)).collect::<Vec<_>>(),
    });
    if page.has_more {
        answer["nextCursor"] = json!((offset + page_size).to_string());
    }
    Ok(answer)
}

/// A page of a conversation (`GET /conversations/{id}` and `/messages`).
pub struct LoadedConversation {
    pub conversation: Value,
    pub participants: Vec<Value>,
    pub messages: Vec<Value>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

impl LoadedConversation {
    /// The answer of `GET /conversations/{id}` (with the participants) or of `/messages` (without).
    #[must_use]
    pub fn to_json(&self, with_participants: bool) -> Value {
        let mut answer = Map::new();
        answer.insert("conversation".into(), self.conversation.clone());
        if with_participants {
            answer.insert("participants".into(), json!(self.participants));
        }
        answer.insert("messages".into(), json!(self.messages));
        answer.insert("hasMore".into(), json!(self.has_more));
        if let Some(cursor) = &self.next_cursor {
            answer.insert("nextCursor".into(), json!(cursor));
        }
        Value::Object(answer)
    }
}

/// Opens a conversation: the members and one page of messages, two Message API calls made together.
///
/// # Errors
/// 400 `Invalid conversation id`, or the mapped failure of a call.
pub async fn load_conversation(
    conversation_id: &str,
    limit: Option<i64>,
    before: Option<i64>,
    ctx: &Ctx,
) -> HttpResult<LoadedConversation> {
    let chat_id = require_chat_id(conversation_id)?;
    let mut query = vec![(
        "limit",
        limit
            .unwrap_or(DEFAULT_MESSAGES_LIMIT)
            .min(MESSAGE_API_PAGE_SIZE)
            .to_string(),
    )];
    if let Some(before) = before {
        query.push(("before", before.to_string()));
    }
    let (page, users) = futures_util::try_join!(
        get_chat_page(chat_id, &query, ctx),
        list_chat_users(chat_id, ctx)
    )?;
    let participants = users
        .iter()
        .map(|user| participant(&page.chat, user.id, &chat_user_name(user)))
        .collect();
    let latest = page
        .messages
        .last()
        .map(|message| (message.content.as_str(), message.created_at.as_str()));
    let refs: Vec<&MessageView> = page.messages.iter().collect();
    let names = name_book(chat_id, &users, &refs, ctx).await;
    Ok(LoadedConversation {
        conversation: conversation_of(&page.chat, latest),
        participants,
        messages: page
            .messages
            .iter()
            .map(|message| message_of(message, ctx.user_id, chat_id, &names))
            .collect(),
        has_more: page.has_more,
        next_cursor: page
            .next_before
            .filter(|_| page.has_more)
            .map(|before| before.to_string()),
    })
}

/// Tags of a message written through the BFF, as the routes validated them.
#[derive(Debug, Default, Clone)]
pub struct MessageTags {
    pub reply_to: Option<InputId>,
    pub mention_ids: Option<Vec<InputId>>,
    pub mention_everyone: Option<bool>,
    pub group_mention_ids: Option<Vec<InputId>>,
    pub links: Option<Vec<String>>,
}

fn numeric_ids(ids: &[InputId]) -> Vec<i64> {
    ids.iter()
        .filter_map(|id| numeric_id(&id.as_text()))
        .collect()
}

/// A link of a request (`project-12`) as Message API takes it.
fn upstream_link(id: &str) -> HttpResult<Value> {
    static LINK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"^(project|task|event)-(\d+)$").expect("valid pattern")
    });
    let captures = LINK
        .captures(id)
        .ok_or_else(|| HttpError::bad_request("Invalid link id"))?;
    let number: i64 = captures[2]
        .parse()
        .map_err(|_| HttpError::bad_request("Invalid link id"))?;
    Ok(json!({ "kind": &captures[1], "id": number }))
}

/// The tag fields of a Message API write: only those the request carries.
fn upstream_tags(tags: &MessageTags, body: &mut Map<String, Value>) -> HttpResult<()> {
    if let Some(ids) = &tags.mention_ids {
        body.insert("mentions".into(), json!(numeric_ids(ids)));
    }
    if let Some(everyone) = tags.mention_everyone {
        body.insert("mentions_everyone".into(), json!(everyone));
    }
    if let Some(ids) = &tags.group_mention_ids {
        body.insert("group_mentions".into(), json!(numeric_ids(ids)));
    }
    if let Some(links) = &tags.links {
        let links: HttpResult<Vec<Value>> = links.iter().map(|id| upstream_link(id)).collect();
        body.insert("links".into(), Value::Array(links?));
    }
    Ok(())
}

/// Posts a message, then answers it with its conversation (read in the same wave).
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a call.
pub async fn send_message(
    conversation_id: &str,
    content: &str,
    tags: &MessageTags,
    attachment_ids: &[InputId],
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let citation = tags
        .reply_to
        .as_ref()
        .map(|id| require_message_id(&id.as_text()))
        .transpose()?;
    let mut body = Map::new();
    body.insert("content".into(), json!(content));
    if let Some(citation) = citation {
        body.insert("citation".into(), json!(citation));
    }
    upstream_tags(tags, &mut body)?;
    if !attachment_ids.is_empty() {
        body.insert("attachment_ids".into(), json!(numeric_ids(attachment_ids)));
    }
    let body = Value::Object(body);
    let path = format!("/api/v1/chats/{chat_id}/messages/");
    let header_query = [("limit", "1".to_owned())];
    let (posted, header, users) = futures_util::try_join!(
        Call::with(Method::Post, MESSAGE_API, &path, Some(&body)).json::<PostedMessage>(ctx, false),
        get_chat_page(chat_id, &header_query, ctx),
        list_chat_users(chat_id, ctx),
    )?;
    let sent = posted.message;
    let names = name_book(chat_id, &users, &[&sent], ctx).await;
    Ok(json!({
        "conversation": conversation_of(&header.chat, Some((&sent.content, &sent.created_at))),
        "message": message_of(&sent, ctx.user_id, chat_id, &names),
    }))
}

/// Finds or creates the caller's direct conversation with the recipient (Message API), then posts in it.
///
/// # Errors
/// 400 on an invalid recipient or a message to oneself, or the mapped failure of a call.
pub async fn create_direct_message(
    recipient: &InputId,
    message: &str,
    links: Option<Vec<String>>,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let recipient_id = numeric_id(&recipient.as_text())
        .ok_or_else(|| HttpError::bad_request("Invalid recipient id"))?;
    if recipient_id == ctx.user_id {
        return Err(HttpError::bad_request(
            "A direct message cannot be sent to oneself",
        ));
    }
    let body = json!({ "contact_id": recipient_id });
    let opened: IdView = Call::with(
        Method::Post,
        MESSAGE_API,
        "/api/v1/chats/direct/",
        Some(&body),
    )
    .json(ctx, false)
    .await?;
    let tags = MessageTags {
        links,
        ..MessageTags::default()
    };
    send_message(&opened.id.to_string(), message, &tags, &[], ctx).await
}

/// Creates a group chat; the creator is a member too.
///
/// # Errors
/// The mapped failure of the call.
pub async fn create_group(name: &str, member_ids: &[InputId], ctx: &Ctx) -> HttpResult<Value> {
    let members = numeric_ids(member_ids);
    let body = json!({ "name": name, "members": members });
    let created: IdView = Call::with(Method::Post, MESSAGE_API, "/api/v1/chats/", Some(&body))
        .json(ctx, false)
        .await?;
    let mut everyone: HashSet<i64> = members.iter().copied().collect();
    everyone.insert(ctx.user_id);
    let chat = ChatView {
        id: created.id,
        name: name.to_owned(),
        kind: "group".to_owned(),
        contact_id: None,
        member_count: i64::try_from(everyone.len()).unwrap_or(i64::MAX),
        unread_count: 0,
        ..ChatView::default()
    };
    Ok(conversation_of(&chat, None))
}

/// Removes `user_id` from the chat; Message API's 400 (not a member) becomes 404 `not_member`.
async fn remove_user(chat_id: i64, user_id: i64, not_member: &str, ctx: &Ctx) -> HttpResult<()> {
    let path = format!("/api/v1/chats/{chat_id}/users/{user_id}/");
    match Call::with(Method::Delete, MESSAGE_API, &path, None)
        .raw(ctx)
        .await
    {
        Ok(()) => Ok(()),
        Err(error) if error.status() == Some(400) => Err(HttpError::not_found(not_member)),
        Err(error) => Err(mairie360_bffs_lib::upstream::upstream_error(
            MESSAGE_API,
            &error,
            ctx.declared,
        )),
    }
}

/// "Deletes" a conversation from the caller's list: the caller leaves it (Message API deletes it with its last member).
///
/// # Errors
/// 400 on an invalid id, 404 when the caller is not a member, or the mapped failure of the call.
pub async fn delete_conversation(conversation_id: &str, ctx: &Ctx) -> HttpResult<()> {
    let chat_id = require_chat_id(conversation_id)?;
    remove_user(chat_id, ctx.user_id, "Conversation not found", ctx).await
}

/// Acknowledges the messages as read up to `read_until`, or up to the latest one.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a call.
pub async fn mark_as_read(
    conversation_id: &str,
    read_until: Option<&InputId>,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let requested = read_until
        .map(|id| require_message_id(&id.as_text()))
        .transpose()?;
    let until = match requested {
        Some(until) => until,
        None => {
            let page = get_chat_page(chat_id, &[("limit", "1".to_owned())], ctx).await?;
            match page.messages.last() {
                Some(message) => message.id,
                None => return Ok(json!({ "conversationId": conversation_id, "unreadCount": 0 })),
            }
        }
    };
    let path = format!("/api/v1/chats/{chat_id}/read/");
    let body = json!({ "readUntilMessageId": until });
    let read: UnreadView = Call::with(Method::Post, MESSAGE_API, &path, Some(&body))
        .json(ctx, false)
        .await?;
    Ok(json!({ "conversationId": conversation_id, "unreadCount": read.unread_count }))
}

/// The directory without the caller (search and limit forwarded to Core API).
///
/// # Errors
/// The mapped failure of a read.
pub async fn fetch_contacts(
    search: Option<&str>,
    limit: Option<i64>,
    ctx: &Ctx,
) -> HttpResult<Vec<Value>> {
    let current = fetch_current_user(ctx).await?;
    let current_id = current["id"]
        .as_str()
        .and_then(|id| id.strip_prefix("user-"))
        .and_then(|id| id.parse::<i64>().ok());
    let mut query = Vec::new();
    if let Some(search) = search.filter(|search| !search.is_empty()) {
        query.push(("search", search.to_owned()));
    }
    if let Some(limit) = limit.filter(|limit| *limit != 0) {
        query.push(("limit", limit.to_string()));
    }
    let users = list_directory(ctx, &query).await?;
    Ok(users
        .iter()
        .filter(|user| Some(user.id) != current_id)
        .map(directory_contact)
        .collect())
}

/// The messaging screen at once: the caller, the first conversations, the contacts and the first conversation opened.
///
/// # Errors
/// The mapped failure of a read.
pub async fn fetch_bootstrap(ctx: &Ctx) -> HttpResult<Value> {
    let (user, listed, contacts) = futures_util::try_join!(
        fetch_current_user(ctx),
        fetch_conversations(None, Some(DEFAULT_CONVERSATIONS_LIMIT), None, ctx),
        fetch_contacts(None, None, ctx),
    )?;
    let mut conversations: Vec<Value> = listed["conversations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // A conversation deleted between the list and the read of its messages answers 404: open the next one.
    let with_not_found = Ctx {
        declared: &[401, 404],
        ..ctx.clone()
    };
    let mut active = None;
    for _ in 0..MAX_BOOTSTRAP_ATTEMPTS {
        let Some(first) = conversations.first() else {
            break;
        };
        let id = first["id"].as_str().unwrap_or_default().to_owned();
        // Sequential on purpose: the next conversation is only read when this one was deleted meanwhile.
        match load_conversation(&id, Some(DEFAULT_MESSAGES_LIMIT), None, &with_not_found).await {
            Ok(loaded) => {
                active = Some(loaded);
                break;
            }
            Err(error) if error.status == 404 => {
                conversations.remove(0);
            }
            Err(error) => return Err(error),
        }
    }
    let mut answer = Map::new();
    answer.insert("currentUser".into(), user);
    let active_id = active
        .as_ref()
        .and_then(|_| conversations.first())
        .map(|conversation| conversation["id"].clone());
    answer.insert("conversations".into(), Value::Array(conversations));
    answer.insert("contacts".into(), Value::Array(contacts));
    if let Some(id) = active_id {
        answer.insert("activeConversationId".into(), id);
    }
    answer.insert(
        "messages".into(),
        json!(active.map(|loaded| loaded.messages).unwrap_or_default()),
    );
    Ok(Value::Object(answer))
}

/// The author edits the content and, for each tag field present, replaces those tags.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a call.
pub async fn edit_message(
    conversation_id: &str,
    message_id: &str,
    content: &str,
    tags: &MessageTags,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let id = require_message_id(message_id)?;
    let mut body = Map::new();
    body.insert("content".into(), json!(content));
    upstream_tags(tags, &mut body)?;
    let body = Value::Object(body);
    let path = format!("/api/v1/chats/{chat_id}/messages/{id}/");
    let (edited, users) = futures_util::try_join!(
        Call::with(Method::Patch, MESSAGE_API, &path, Some(&body)).json::<MessageView>(ctx, false),
        list_chat_users(chat_id, ctx),
    )?;
    let names = name_book(chat_id, &users, &[&edited], ctx).await;
    Ok(json!({ "message": message_of(&edited, ctx.user_id, chat_id, &names) }))
}

/// Deletes a message and answers its tombstone, read back from the changes of the conversation (built from the id
/// alone when that read fails).
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of the deletion.
pub async fn delete_message(
    conversation_id: &str,
    message_id: &str,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let id = require_message_id(message_id)?;
    let since = (chrono::Utc::now() - chrono::Duration::milliseconds(TOMBSTONE_LOOKBACK_MS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let path = format!("/api/v1/chats/{chat_id}/messages/{id}/");
    Call::with(Method::Delete, MESSAGE_API, &path, None)
        .empty(ctx)
        .await?;
    let quiet = ctx.with_declared(&[]);
    let query = [
        ("since", since),
        ("limit", MESSAGE_API_PAGE_SIZE.to_string()),
    ];
    let (changes, users) = futures_util::join!(
        get_chat_page(chat_id, &query, &quiet),
        list_chat_users(chat_id, &quiet)
    );
    let mut tombstone = changes
        .ok()
        .and_then(|page| page.messages.into_iter().find(|message| message.id == id))
        .unwrap_or_else(|| MessageView {
            id,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ..MessageView::default()
        });
    tombstone.deleted = Some(true);
    let names = NameBook {
        users: member_names(&users.unwrap_or_default()),
        ..NameBook::default()
    };
    Ok(json!({ "message": message_of(&tombstone, ctx.user_id, chat_id, &names) }))
}

/// Adds or removes the caller's reaction and answers every reaction of the message.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a call.
pub async fn react(
    conversation_id: &str,
    message_id: &str,
    emoji: &str,
    add: bool,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let id = require_message_id(message_id)?;
    let path = format!("/api/v1/chats/{chat_id}/messages/{id}/reactions/");
    let body = json!({ "emoji": emoji });
    let query = [("emoji", emoji.to_owned())];
    let call = if add {
        Call::with(Method::Post, MESSAGE_API, &path, Some(&body))
    } else {
        Call::with(Method::Delete, MESSAGE_API, &path, None).query(&query)
    };
    let (reactions, users) = futures_util::try_join!(
        call.json::<ReactionsView>(ctx, false),
        list_chat_users(chat_id, ctx)
    )?;
    let holder = MessageView {
        id,
        reactions: Some(reactions.reactions),
        ..MessageView::default()
    };
    let names = name_book(chat_id, &users, &[&holder], ctx).await;
    Ok(json!({
        "reactions": reactions_of(holder.reactions.as_deref().unwrap_or_default(), ctx.user_id, &names),
    }))
}

/// Whether the caller is a platform administrator: the system role `Admin` (exact name, never a custom role named
/// like it), from the token, or Core's when the token has none.
async fn is_platform_admin(ctx: &Ctx) -> bool {
    caller_roles(ctx, &[])
        .await
        .iter()
        .any(|role| is_admin_role(role))
}

struct MembersRead {
    users: Vec<ChatUser>,
    members: Vec<Value>,
    can_manage: bool,
}

/// The members of the chat and whether the caller may manage them (a group administered by the caller, or a
/// platform administrator).
async fn read_members(chat_id: i64, ctx: &Ctx) -> HttpResult<MembersRead> {
    let header_query = [("limit", "1".to_owned())];
    let (users, header) = futures_util::try_join!(
        list_chat_users(chat_id, ctx),
        get_chat_page(chat_id, &header_query, ctx)
    )?;
    let members = users
        .iter()
        .map(|user| {
            json!({
                "id": public_user_id(user.id),
                "name": chat_user_name(user),
                "isAdmin": user.is_admin.unwrap_or(false),
            })
        })
        .collect();
    let can_manage = header.chat.kind == "group"
        && (users
            .iter()
            .any(|user| user.id == ctx.user_id && user.is_admin.unwrap_or(false))
            || is_platform_admin(ctx).await);
    Ok(MembersRead {
        users,
        members,
        can_manage,
    })
}

fn members_answer(read: MembersRead, system_message: Option<Value>) -> Value {
    let mut answer = Map::new();
    answer.insert("members".into(), Value::Array(read.members));
    answer.insert("canManage".into(), json!(read.can_manage));
    if let Some(message) = system_message {
        answer.insert("systemMessage".into(), message);
    }
    Value::Object(answer)
}

/// `GET /conversations/{id}/members`.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a read.
pub async fn fetch_members(conversation_id: &str, ctx: &Ctx) -> HttpResult<Value> {
    let read = read_members(require_chat_id(conversation_id)?, ctx).await?;
    Ok(members_answer(read, None))
}

/// Adds members to a group; answers the members after the change and the system note Message API wrote.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a call.
pub async fn add_members(
    conversation_id: &str,
    user_ids: &[InputId],
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let path = format!("/api/v1/chats/{chat_id}/users/");
    let body = json!({ "users_id": numeric_ids(user_ids) });
    let added: AddedUsers = Call::with(Method::Post, MESSAGE_API, &path, Some(&body))
        .json(ctx, false)
        .await?;
    let read = read_members(chat_id, ctx).await?;
    let Some(note) = added.system_message else {
        return Ok(members_answer(read, None));
    };
    let names = name_book(chat_id, &read.users, &[&note], ctx).await;
    let message = message_of(&note, ctx.user_id, chat_id, &names);
    Ok(members_answer(read, Some(message)))
}

/// Removes another member from a group; answers the members and the system note read back from the latest messages.
///
/// # Errors
/// 400 on an invalid id or the caller themself, 404 for a non-member, or the mapped failure of a call.
pub async fn remove_member(conversation_id: &str, user_id: &str, ctx: &Ctx) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let member_id = numeric_id(user_id).ok_or_else(|| HttpError::bad_request("Invalid user id"))?;
    if member_id == ctx.user_id {
        return Err(HttpError::bad_request(
            "Use POST /conversations/{conversationId}/leave to leave a conversation",
        ));
    }
    remove_user(
        chat_id,
        member_id,
        "This agent is not a member of the conversation",
        ctx,
    )
    .await?;
    let quiet = ctx.with_declared(&[]);
    let query = [("limit", SYSTEM_NOTE_LOOKUP.to_string())];
    let (read, latest) = futures_util::join!(
        read_members(chat_id, ctx),
        get_chat_page(chat_id, &query, &quiet)
    );
    let read = read?;
    let note = latest.ok().and_then(|page| {
        page.messages.into_iter().rev().find(|message| {
            message.kind.as_deref() == Some("system")
                && message.system_event.as_ref().is_some_and(|event| {
                    event.action == "member_removed" && event.user_ids.contains(&member_id)
                })
        })
    });
    let Some(note) = note else {
        return Ok(members_answer(read, None));
    };
    let names = name_book(chat_id, &read.users, &[&note], ctx).await;
    let message = message_of(&note, ctx.user_id, chat_id, &names);
    Ok(members_answer(read, Some(message)))
}

/// UTF-16 offset of a byte offset of `text`.
fn utf16_offset(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

/// The excerpt of a message found by `q`: the whole content when short, else 200 UTF-16 units around the first match
/// with `…` at each cut; and every case-insensitive match of `q` in it (UTF-16 offsets).
#[must_use]
pub fn search_excerpt(content: &str, q: &str) -> (String, Vec<(usize, usize)>) {
    let needle = q.trim();
    let pattern = Regex::new(&format!("(?i){}", regex::escape(needle))).ok();
    let units: Vec<u16> = content.encode_utf16().collect();
    let mut excerpt = content.to_owned();
    if units.len() > SEARCH_EXCERPT_LENGTH {
        let first: i64 = if needle.is_empty() {
            -1
        } else {
            pattern
                .as_ref()
                .and_then(|pattern| pattern.find(content))
                .map_or(-1, |found| {
                    i64::try_from(utf16_offset(content, found.start())).unwrap_or(i64::MAX)
                })
        };
        let length = i64::try_from(units.len()).unwrap_or(i64::MAX);
        let window = i64::try_from(SEARCH_EXCERPT_LENGTH).unwrap_or(i64::MAX);
        let start = (first - window / 3).min(length - window).max(0);
        let end = start + window;
        let start_index = usize::try_from(start).unwrap_or(0);
        let end_index = usize::try_from(end).unwrap_or(units.len()).min(units.len());
        excerpt = format!(
            "{}{}{}",
            if start > 0 { "…" } else { "" },
            String::from_utf16_lossy(&units[start_index..end_index]),
            if end < length { "…" } else { "" }
        );
    }
    let highlights = match (&pattern, needle.is_empty()) {
        (Some(pattern), false) => pattern
            .find_iter(&excerpt)
            .map(|found| {
                let start = utf16_offset(&excerpt, found.start());
                (start, found.as_str().encode_utf16().count())
            })
            .collect(),
        _ => Vec::new(),
    };
    (excerpt, highlights)
}

/// One page of a search in the conversation: messages (with the members' names), people, or files.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a read.
pub async fn search_conversation(
    conversation_id: &str,
    q: &str,
    kind: Option<&str>,
    limit: Option<i64>,
    offset: Option<i64>,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let kind = kind.unwrap_or("messages");
    let mut query = vec![("q", q.to_owned()), ("type", kind.to_owned())];
    if let Some(limit) = limit {
        query.push(("limit", limit.to_string()));
    }
    if let Some(offset) = offset {
        query.push(("offset", offset.to_string()));
    }
    let path = format!("/api/v1/chats/{chat_id}/search/");
    let (page, users) = futures_util::try_join!(
        Call::get(MESSAGE_API, &path, &query).json::<SearchPage>(ctx, true),
        async {
            if kind == "messages" {
                list_chat_users(chat_id, ctx).await
            } else {
                Ok(Vec::new())
            }
        }
    )?;
    let names = member_names(&users);
    let items: Vec<Value> = page
        .items
        .iter()
        .map(|item| {
            let id = item["id"].as_i64().unwrap_or_default();
            if let Some(content) = item.get("content") {
                let content = content.as_str().unwrap_or_default();
                let sender = item["sender_id"].as_i64();
                let mut found = Map::new();
                found.insert("messageId".into(), json!(public_message_id(id)));
                if let Some(sender) = sender {
                    found.insert("authorId".into(), json!(public_user_id(sender)));
                    if let Some(name) = names.get(&sender) {
                        found.insert("authorName".into(), json!(name));
                    }
                }
                found.insert("createdAt".into(), item["created_at"].clone());
                let (excerpt, highlights) = search_excerpt(content, q);
                found.insert("excerpt".into(), json!(excerpt));
                found.insert(
                    "highlights".into(),
                    json!(highlights
                        .iter()
                        .map(|(start, length)| json!({ "start": start, "length": length }))
                        .collect::<Vec<_>>()),
                );
                Value::Object(found)
            } else {
                json!({
                    "id": public_user_id(id),
                    "name": full_name(item["first_name"].as_str(), item["last_name"].as_str()),
                })
            }
        })
        .collect();
    Ok(json!({ "type": kind, "items": items, "hasMore": page.has_more, "total": page.total }))
}

/// Lower case, without accents: « Éloïse » matches « elo ».
#[must_use]
pub fn fold_text(text: &str) -> String {
    text.nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .trim()
        .to_owned()
}

const EVERYONE_LABELS: [&str; 2] = ["tout le monde", "everyone"];

/// What the caller may mention after `@q`: everyone, the groups of the members, the other members.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of a read.
pub async fn fetch_mention_suggestions(
    conversation_id: &str,
    q: Option<&str>,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let needle = fold_text(q.unwrap_or_default());
    let trimmed = q.map(str::trim).filter(|q| !q.is_empty());
    let (users, groups) = futures_util::try_join!(
        list_chat_users(chat_id, ctx),
        list_mention_groups(chat_id, trimmed, ctx)
    )?;
    let people: Vec<Value> = users
        .iter()
        .filter(|user| user.id != ctx.user_id)
        .map(|user| (user.id, chat_user_name(user)))
        .filter(|(_, name)| !name.is_empty() && fold_text(name).contains(&needle))
        .map(|(id, name)| json!({ "id": public_user_id(id), "name": name }))
        .collect();
    Ok(json!({
        "everyone": needle.is_empty() || EVERYONE_LABELS.iter().any(|label| label.starts_with(&needle)),
        "groups": groups
            .iter()
            .map(|group| json!({ "id": public_group_id(group.id), "name": group.name }))
            .collect::<Vec<_>>(),
        "people": people,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_initials_of_the_first_two_words() {
        assert_eq!(initials("alice  dupont martin"), "AD");
        assert_eq!(initials(""), "");
        assert_eq!(initials("éloïse"), "É");
    }

    #[test]
    fn keeps_a_short_content_whole_and_marks_every_case_insensitive_match() {
        let (excerpt, highlights) =
            search_excerpt("Permis de construire, PERMIS accordé", "permis");
        assert_eq!(excerpt, "Permis de construire, PERMIS accordé");
        assert_eq!(highlights, [(0, 6), (22, 6)]);
    }

    #[test]
    fn cuts_a_long_content_around_the_first_match() {
        let content = format!("{}permis{}", "a".repeat(300), "b".repeat(300));
        let (excerpt, highlights) = search_excerpt(&content, "permis");
        assert!(excerpt.starts_with('…') && excerpt.ends_with('…'));
        assert_eq!(excerpt.encode_utf16().count(), SEARCH_EXCERPT_LENGTH + 2);
        assert_eq!(highlights, [(67, 6)]);
        let (start, _) = search_excerpt(&format!("permis{}", "c".repeat(300)), "permis");
        assert!(!start.starts_with('…') && start.ends_with('…'));
        let (missing, none) = search_excerpt(&"d".repeat(300), "zzz");
        assert!(missing.ends_with('…') && none.is_empty());
    }

    #[test]
    fn treats_the_query_as_text_and_counts_utf16_units() {
        let (_, highlights) = search_excerpt("a.b axb 😀 a.b", "a.b");
        assert_eq!(highlights, [(0, 3), (11, 3)]);
        let (_, blank) = search_excerpt("abc", "  ");
        assert!(blank.is_empty());
    }

    #[test]
    fn folds_accents_and_case() {
        assert_eq!(fold_text("  Éloïse "), "eloise");
    }

    #[test]
    fn builds_the_front_urls_of_the_business_objects() {
        temp_env::with_vars(
            [
                ("PROJECT_FRONT_URL", Some("https://projets.example.fr//")),
                ("CALENDAR_FRONT_URL", Some("ftp://calendar")),
            ],
            || {
                assert_eq!(
                    business_object_url("project", 12, None, None).as_deref(),
                    Some("https://projets.example.fr/?project=12")
                );
                assert_eq!(
                    business_object_url("task", 5, Some(12), None).as_deref(),
                    Some("https://projets.example.fr/?project=12&task=5")
                );
                assert_eq!(business_object_url("task", 5, None, None), None);
                assert_eq!(
                    business_object_url("event", 7, None, Some("2026-06-01T22:30:00Z")),
                    None
                );
            },
        );
        temp_env::with_vars(
            [("CALENDAR_FRONT_URL", Some("http://calendar.example.fr"))],
            || {
                assert_eq!(
                    business_object_url("event", 7, None, Some("2026-06-01T22:30:00Z")).as_deref(),
                    Some("http://calendar.example.fr/?date=2026-06-02&event=7")
                );
                assert_eq!(business_object_url("event", 7, None, None), None);
            },
        );
    }

    #[test]
    fn maps_a_group_and_a_direct_conversation() {
        let group = ChatView {
            id: 3,
            name: "Projet autoroute".into(),
            kind: "group".into(),
            contact_id: None,
            member_count: 8,
            unread_count: 2,
            ..ChatView::default()
        };
        let value = conversation_of(&group, None);
        assert_eq!(value["department"], "8 membres");
        assert_eq!(value["initials"], "PA");
        let direct = ChatView {
            kind: "direct".into(),
            name: String::new(),
            contact_id: Some(9),
            ..group
        };
        let value = conversation_of(&direct, Some(("hi", "2026-01-01T00:00:00Z")));
        assert_eq!(value["name"], "Utilisateur 9");
        assert_eq!(value["contactId"], "user-9");
        assert_eq!(value["lastMessage"], "hi");
    }

    #[test]
    fn mair_1375_a_chat_of_the_list_keeps_the_latest_message_the_api_sent() {
        let chat = ChatView {
            id: 3,
            name: "Projet autoroute".into(),
            kind: "group".into(),
            member_count: 8,
            last_message: Some("Le dossier est prêt".into()),
            last_message_at: Some("2026-09-15T09:01:00Z".into()),
            ..ChatView::default()
        };
        let value = conversation_of(&chat, None);
        assert_eq!(value["lastMessage"], "Le dossier est prêt");
        assert_eq!(value["lastMessageAt"], "2026-09-15T09:01:00Z");
        // A message the caller just read or sent wins over the list's one.
        let value = conversation_of(&chat, Some(("hi", "2026-09-16T09:00:00Z")));
        assert_eq!(value["lastMessage"], "hi");
    }

    #[test]
    fn mair_1483_a_direct_chat_carries_the_presence_and_department_of_the_contact() {
        let mut chat = ChatView {
            id: 4,
            name: "Julien Moreau".into(),
            kind: "direct".into(),
            contact_id: Some(9),
            member_count: 2,
            contact_online: Some(true),
            contact_department: Some("Urbanisme".into()),
            ..ChatView::default()
        };
        let value = conversation_of(&chat, None);
        assert_eq!(value["presence"], "online");
        assert_eq!(value["department"], "Urbanisme");

        chat.contact_online = Some(false);
        chat.contact_department = None;
        let value = conversation_of(&chat, None);
        assert_eq!(value["presence"], "offline");
        assert!(value.get("department").is_none());

        // An API that does not send them yet: no key, rather than a presence the BFF would invent.
        chat.contact_online = None;
        assert!(conversation_of(&chat, None).get("presence").is_none());
    }

    #[test]
    fn mair_1483_only_the_contact_of_a_direct_chat_has_a_presence() {
        let chat = ChatView {
            kind: "direct".into(),
            contact_id: Some(9),
            contact_online: Some(true),
            contact_department: Some("Urbanisme".into()),
            ..ChatView::default()
        };
        let other = participant(&chat, 9, "Julien Moreau");
        assert_eq!(other["presence"], "online");
        assert_eq!(other["department"], "Urbanisme");
        // Nothing is known about anybody else: no invented « offline ».
        assert!(participant(&chat, 7, "Claire Martin")
            .get("presence")
            .is_none());
    }

    #[test]
    fn mair_1375_a_chat_without_message_has_no_preview_keys() {
        let chat = ChatView {
            id: 3,
            kind: "group".into(),
            ..ChatView::default()
        };
        let value = conversation_of(&chat, None);
        assert!(value.get("lastMessage").is_none());
        assert!(value.get("lastMessageAt").is_none());
    }
}

/// Signs the upload of one file to a conversation (Message API): the browser `PUT`s the file to `uploadUrl`, then
/// names its id in `attachmentIds` when it posts the message.
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of the call.
pub async fn sign_attachment(
    conversation_id: &str,
    file_name: &str,
    content_type: &str,
    size_bytes: i64,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let body = json!({
        "file_name": file_name,
        "content_type": content_type,
        "size_bytes": size_bytes,
    });
    let path = format!("/api/v1/chats/{chat_id}/attachments/");
    let signed: SignedAttachment = Call::with(Method::Post, MESSAGE_API, &path, Some(&body))
        .json(ctx, false)
        .await?;
    Ok(json!({
        "id": public_attachment_id(signed.id),
        "uploadUrl": signed.upload_url,
        "method": signed.method,
        "headers": signed.headers,
        "expiresInSeconds": signed.expires_in_seconds,
    }))
}

/// The short-lived download URL of a file of a message of the conversation (Message API).
///
/// # Errors
/// 400 on an invalid id, or the mapped failure of the call.
pub async fn attachment_download(
    conversation_id: &str,
    attachment_id: &str,
    ctx: &Ctx,
) -> HttpResult<Value> {
    let chat_id = require_chat_id(conversation_id)?;
    let attachment =
        numeric_id(attachment_id).ok_or_else(|| HttpError::bad_request("Invalid attachment id"))?;
    let path = format!("/api/v1/chats/{chat_id}/attachments/{attachment}/");
    let download: AttachmentDownload = Call::get(MESSAGE_API, &path, &[]).json(ctx, true).await?;
    Ok(json!({
        "id": public_attachment_id(download.id),
        "url": download.url,
        "fileName": download.file_name,
        "contentType": download.content_type,
        "size": download.size_bytes,
        "expiresInSeconds": download.expires_in_seconds,
    }))
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SignedAttachment {
    id: i64,
    upload_url: String,
    method: String,
    headers: std::collections::BTreeMap<String, String>,
    expires_in_seconds: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct AttachmentDownload {
    id: i64,
    url: String,
    file_name: String,
    content_type: String,
    size_bytes: i64,
    expires_in_seconds: u64,
}
