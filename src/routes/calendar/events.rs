//! Calendar API calls and the events of the BFF contract built from them: list and detail reads, creation, update,
//! deletion, approval and participation. Calendar API computes the rights on an event (edit, delete, validate) and
//! enforces them; the BFF refuses early with the rights it relays.

use std::collections::HashSet;

use chrono_tz::Tz;
use mairie360_bffs_lib::concurrency::map_with_concurrency;
use mairie360_bffs_lib::upstream::{call_upstream, with_authorization, CallOptions, Upstream};
use mairie360_bffs_lib::{HttpError, HttpResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::dates::{split_date_range, to_utc, to_wall_clock};
use super::directory::{
    clear_directory_cache, current_calendar_user, list_directory_users, primary_calendar_role,
    resolve_authorized_assignee_ids, CallContext, DirectoryUser,
};
use super::validation::{EventInput, Recurrence};

/// Upstream calls run at the same time when one request needs several of them.
const UPSTREAM_CONCURRENCY: usize = 5;

const CALENDAR_API: &str = "CALENDAR_API";

// ---------------------------------------------------------------------------------------------------------------
// Calendar API models (only what the BFF reads; lenient where the Express BFF was).
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct Member {
    id: i64,
    #[serde(default)]
    validation_status: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ApiRecurrence {
    frequency: String,
    #[serde(default)]
    interval: Option<i64>,
    #[serde(default)]
    days_of_week: Option<Vec<i64>>,
    #[serde(default)]
    ends_on: Option<String>,
}

/// An event of `GET /api/v1/calendar`.
#[derive(Debug, Clone, Deserialize)]
struct EventView {
    id: i64,
    name: String,
    start: String,
    end: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    recurrence: Option<ApiRecurrence>,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    my_participation: Option<String>,
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct CalendarAnswer {
    events: Vec<EventView>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Permissions {
    #[serde(default)]
    can_edit: bool,
    #[serde(default)]
    can_delete: bool,
    #[serde(default)]
    can_validate: bool,
    #[serde(default)]
    can_respond: bool,
}

/// `GET /api/v1/events/{eventId}/`: the event, its members, its approval and the caller's rights.
#[derive(Debug, Clone, Deserialize)]
struct EventDetails {
    id: i64,
    name: String,
    #[serde(default)]
    description: Option<String>,
    events_start_time: String,
    events_end_time: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    recurrence: Option<ApiRecurrence>,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    created_by: Option<i64>,
    members: Vec<Member>,
    #[serde(default)]
    approval_status: String,
    #[serde(default)]
    my_participation: Option<String>,
    permissions: Permissions,
}

#[derive(Deserialize)]
struct CreatedEvent {
    event_id: i64,
}

// ---------------------------------------------------------------------------------------------------------------
// BFF contract models.
// ---------------------------------------------------------------------------------------------------------------

/// A person of the contract (`CalendarAssignee`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assignee {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

/// An event of the contract (`CalendarEvent`); absent fields are not sent.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BffEvent {
    pub id: i64,
    pub title: String,
    pub date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<Recurrence>,
    pub start_time: String,
    pub end_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_participation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_respond: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignees: Option<Vec<Assignee>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_validate: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_edit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_delete: Option<bool>,
}

/// The public id of a staff member.
fn user_id(id: i64) -> String {
    format!("user-{id}")
}

/// A directory entry as a person of the contract.
#[must_use]
pub fn to_assignee(user: &DirectoryUser) -> Assignee {
    Assignee {
        id: user_id(user.id),
        name: format!("{} {}", user.first_name, user.last_name)
            .trim()
            .to_owned(),
        email: user.email.clone(),
        role: primary_calendar_role(user),
    }
}

fn visibility_to_bff(visibility: &str) -> Option<&'static str> {
    match visibility {
        "Public" => Some("public"),
        "Private" => Some("private"),
        _ => None,
    }
}

fn recurrence_to_bff(recurrence: Option<&ApiRecurrence>) -> Option<Recurrence> {
    recurrence.map(|recurrence| Recurrence {
        frequency: recurrence.frequency.clone(),
        interval: recurrence.interval,
        days_of_week: recurrence
            .days_of_week
            .clone()
            .filter(|days| !days.is_empty()),
        ends_on: recurrence
            .ends_on
            .clone()
            .filter(|ends_on| !ends_on.is_empty()),
    })
}

/// The answer of the caller to the invitation, when they gave one (an empty value is none).
fn participation(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

fn list_item_to_bff(event: &EventView, tz: Tz) -> BffEvent {
    let (date, start_time) = to_wall_clock(&event.start, tz);
    let (end, end_time) = to_wall_clock(&event.end, tz);
    BffEvent {
        id: event.id,
        title: event.name.clone(),
        end_date: (end != date).then_some(end),
        date,
        category: event.category.clone().unwrap_or_else(|| "other".to_owned()),
        service: event.service.clone(),
        location: event.location.clone(),
        recurrence: recurrence_to_bff(event.recurrence.as_ref()),
        start_time,
        end_time,
        visibility: visibility_to_bff(&event.visibility),
        my_participation: participation(event.my_participation.as_ref()),
        ..BffEvent::default()
    }
}

fn details_to_bff(event: &EventDetails, tz: Tz) -> BffEvent {
    let (date, start_time) = to_wall_clock(&event.events_start_time, tz);
    let (end, end_time) = to_wall_clock(&event.events_end_time, tz);
    BffEvent {
        id: event.id,
        title: event.name.clone(),
        end_date: (end != date).then_some(end),
        date,
        category: event.category.clone().unwrap_or_else(|| "other".to_owned()),
        service: event.service.clone(),
        location: event.location.clone(),
        recurrence: recurrence_to_bff(event.recurrence.as_ref()),
        start_time,
        end_time,
        description: event.description.clone(),
        visibility: visibility_to_bff(&event.visibility),
        my_participation: participation(event.my_participation.as_ref()),
        can_respond: Some(event.permissions.can_respond),
        ..BffEvent::default()
    }
}

/// The directory entries of `directory` that are members (`ids`), in the directory's order, each person once
/// (MAIR-1419: a participant must never be listed twice, even when an upstream answer repeats them).
fn members_of(directory: &[DirectoryUser], ids: &HashSet<i64>) -> Vec<Assignee> {
    let mut seen = HashSet::new();
    directory
        .iter()
        .filter(|user| ids.contains(&user.id) && seen.insert(user.id))
        .map(to_assignee)
        .collect()
}

/// The approval of an event in the vocabulary of the `validation_status` repeated on each member.
fn approval_of_validation(status: &str) -> Option<String> {
    match status {
        "validated" => Some("approved".to_owned()),
        "refused" => Some("rejected".to_owned()),
        "pending" => Some("pending".to_owned()),
        _ => None,
    }
}

/// A listed event with its members (resolved in `directory`) and its approval, both from the list view. The rights,
/// the creator and the description are only in the detail.
fn listed_event_to_bff(event: &EventView, directory: &[DirectoryUser], tz: Tz) -> BffEvent {
    let ids: HashSet<i64> = event.members.iter().map(|member| member.id).collect();
    let assignees = members_of(directory, &ids);
    BffEvent {
        assignee_ids: Some(
            assignees
                .iter()
                .map(|assignee| assignee.id.clone())
                .collect(),
        ),
        assignees: Some(assignees),
        approval_status: event
            .members
            .first()
            .and_then(|member| approval_of_validation(&member.validation_status)),
        ..list_item_to_bff(event, tz)
    }
}

/// The detail of an event with its members, its approval, its creator and the caller's rights.
fn enrich(event: &EventDetails, directory: &[DirectoryUser], tz: Tz) -> BffEvent {
    let ids: HashSet<i64> = event.members.iter().map(|member| member.id).collect();
    let assignees = members_of(directory, &ids);
    BffEvent {
        assignee_ids: Some(
            assignees
                .iter()
                .map(|assignee| assignee.id.clone())
                .collect(),
        ),
        assignees: Some(assignees),
        approval_status: Some(event.approval_status.clone()),
        created_by_id: event.created_by.map(user_id),
        can_validate: Some(event.permissions.can_validate),
        can_edit: Some(event.permissions.can_edit),
        can_delete: Some(event.permissions.can_delete),
        ..details_to_bff(event, tz)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Write bodies.
// ---------------------------------------------------------------------------------------------------------------

/// `DD-MM-YYYY` / `DD/MM/YYYY` as `YYYY-MM-DD`; any other text cut to its first ten characters.
fn normalize_calendar_date(date: &str) -> String {
    let date = date.trim();
    let bytes = date.as_bytes();
    let french = bytes.len() == 10
        && [2, 5].iter().all(|i| matches!(bytes[*i], b'-' | b'/'))
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 2 || i == 5 || b.is_ascii_digit());
    if french {
        return format!("{}-{}-{}", &date[6..10], &date[3..5], &date[0..2]);
    }
    date.chars().take(10).collect()
}

/// UTC instant of a date and an optional time typed in `tz` (midnight without time).
fn combine_date_time(date: &str, time: Option<&str>, tz: Tz) -> HttpResult<String> {
    let time = time
        .map(|time| time.strip_suffix('Z').unwrap_or(time))
        .filter(|time| !time.is_empty())
        .unwrap_or("00:00");
    to_utc(&normalize_calendar_date(date), time, tz)
}

/// The Calendar API recurrence (`none` and no recurrence both mean "does not repeat").
fn recurrence_to_api(recurrence: Option<&Recurrence>) -> Value {
    let Some(recurrence) = recurrence.filter(|recurrence| recurrence.frequency != "none") else {
        return Value::Null;
    };
    let mut api = Map::new();
    api.insert("frequency".into(), json!(recurrence.frequency));
    api.insert("interval".into(), json!(recurrence.interval.unwrap_or(1)));
    if let Some(days) = recurrence
        .days_of_week
        .as_ref()
        .filter(|days| !days.is_empty())
    {
        api.insert("days_of_week".into(), json!(days));
    }
    if let Some(ends_on) = recurrence
        .ends_on
        .as_deref()
        .map(str::trim)
        .filter(|ends_on| !ends_on.is_empty())
    {
        api.insert("ends_on".into(), json!(normalize_calendar_date(ends_on)));
    }
    Value::Object(api)
}

fn visibility_to_api(visibility: Option<&str>) -> &'static str {
    if visibility == Some("private") {
        "Private"
    } else {
        "Public"
    }
}

/// The fields of an event a write sends: the body of a creation, or the current event with the update applied.
#[derive(Debug, Clone, Default)]
struct EventFields {
    title: String,
    date: String,
    end_date: Option<String>,
    category: Option<String>,
    service: Option<String>,
    start_time: Option<String>,
    end_time: Option<String>,
    location: Option<String>,
    description: Option<String>,
    recurrence: Option<Recurrence>,
}

impl EventFields {
    fn of_input(input: &EventInput) -> Self {
        Self {
            title: input.title.clone().unwrap_or_default(),
            date: input.date.clone().unwrap_or_default(),
            end_date: input.end_date.clone(),
            category: input.category.clone(),
            service: input.service.clone(),
            start_time: input.start_time.clone(),
            end_time: input.end_time.clone(),
            location: input.location.clone(),
            description: input.description.clone(),
            recurrence: input.recurrence.clone(),
        }
    }

    /// The current event with each field of the update that was sent.
    fn merged(current: BffEvent, patch: &EventInput) -> Self {
        Self {
            title: patch.title.clone().unwrap_or(current.title),
            date: patch.date.clone().unwrap_or(current.date),
            end_date: patch.end_date.clone().or(current.end_date),
            category: patch.category.clone().or(Some(current.category)),
            service: patch.service.clone().or(current.service),
            start_time: patch.start_time.clone().or(Some(current.start_time)),
            end_time: patch.end_time.clone().or(Some(current.end_time)),
            location: patch.location.clone().or(current.location),
            description: patch.description.clone().or(current.description),
            recurrence: patch.recurrence.clone().or(current.recurrence),
        }
    }

    /// The fields shared by the creation and the update bodies, in the order Calendar API documents them.
    fn api_fields(&self, tz: Tz) -> HttpResult<Map<String, Value>> {
        let mut body = Map::new();
        body.insert("name".into(), json!(self.title));
        body.insert("description".into(), json!(self.description));
        body.insert(
            "events_start_time".into(),
            json!(combine_date_time(
                &self.date,
                self.start_time.as_deref(),
                tz
            )?),
        );
        body.insert(
            "events_end_time".into(),
            json!(combine_date_time(
                self.end_date.as_deref().unwrap_or(&self.date),
                self.end_time.as_deref(),
                tz
            )?),
        );
        body.insert(
            "category".into(),
            json!(self.category.as_deref().unwrap_or("other")),
        );
        body.insert("service".into(), json!(self.service));
        body.insert("location".into(), json!(self.location));
        body.insert(
            "recurrence".into(),
            recurrence_to_api(self.recurrence.as_ref()),
        );
        Ok(body)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Calendar API calls.
// ---------------------------------------------------------------------------------------------------------------

fn calendar(context: &CallContext) -> Upstream {
    with_authorization(CALENDAR_API, context.authorization.clone())
}

/// An idempotent read: transient failures and 429 are retried once.
fn read_options(context: &CallContext) -> CallOptions<'static> {
    CallOptions::declared(context.declared).with_retry()
}

/// A write: only a 429 is retried, within its `Retry-After` (a rate-limited request was not applied).
fn write_options(context: &CallContext) -> CallOptions<'static> {
    CallOptions::declared(context.declared).with_rate_limit_retry()
}

/// The events the caller may see over `from`..`to`, window by window, each event once.
async fn list_event_views(
    from: &str,
    to: &str,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<Vec<EventView>> {
    let upstream = calendar(context);
    let windows = split_date_range(from, to)
        .into_iter()
        .map(|(start, end)| {
            Ok((
                to_utc(&start, "00:00:00", tz)?,
                to_utc(&end, "23:59:59", tz)?,
            ))
        })
        .collect::<HttpResult<Vec<_>>>()?;
    let pages = map_with_concurrency(windows, UPSTREAM_CONCURRENCY, |(start, end)| {
        let path = format!("/api/v1/calendar?start={start}&end={end}");
        let upstream = &upstream;
        async move {
            call_upstream(CALENDAR_API, read_options(context), || {
                upstream.get(&path).send_json::<CalendarAnswer>()
            })
            .await
            .map(|answer| answer.events)
        }
    })
    .await?;
    let mut seen = HashSet::new();
    Ok(pages
        .into_iter()
        .flatten()
        .filter(|event| seen.insert(event.id))
        .collect())
}

/// The directory entries of the members of events, in one Core call (or a few, for many ids).
async fn members_directory<'a>(
    members: impl Iterator<Item = &'a Member>,
    context: &CallContext,
) -> HttpResult<Vec<DirectoryUser>> {
    let mut seen = HashSet::new();
    let ids: Vec<i64> = members
        .map(|member| member.id)
        .filter(|id| seen.insert(*id))
        .collect();
    list_directory_users(None, Some(&ids), context).await
}

/// The event `event_id` read from Calendar API, with the directory entries of its members.
async fn load_event(
    event_id: i64,
    context: &CallContext,
) -> HttpResult<(EventDetails, Vec<DirectoryUser>)> {
    let upstream = calendar(context);
    let path = format!("/api/v1/events/{event_id}/");
    let event: EventDetails = call_upstream(CALENDAR_API, read_options(context), || {
        upstream.get(&path).send_json::<EventDetails>()
    })
    .await?;
    let directory = members_directory(event.members.iter(), context).await?;
    Ok((event, directory))
}

/// `GET /calendar/events`: the events of the period, without their members.
///
/// # Errors
/// The mapped failure of an upstream call.
pub async fn fetch_events(
    from: &str,
    to: &str,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<Vec<BffEvent>> {
    Ok(list_event_views(from, to, context, tz)
        .await?
        .iter()
        .map(|event| list_item_to_bff(event, tz))
        .collect())
}

/// The events of `from`..`to` with their members and approval, in a fixed number of calls whatever the number of
/// events: the listing, then one directory read for the members of all of them.
///
/// # Errors
/// The mapped failure of an upstream call.
pub async fn read_period_events(
    from: &str,
    to: &str,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<Vec<BffEvent>> {
    let events = list_event_views(from, to, context, tz).await?;
    let directory = members_directory(
        events.iter().flat_map(|event| event.members.iter()),
        context,
    )
    .await?;
    Ok(events
        .iter()
        .map(|event| listed_event_to_bff(event, &directory, tz))
        .collect())
}

/// `GET /calendar/events/{id}`: the event with its members, approval, creator and the caller's rights.
///
/// # Errors
/// The mapped failure of an upstream call.
pub async fn fetch_event(event_id: i64, context: &CallContext, tz: Tz) -> HttpResult<BffEvent> {
    let (event, directory) = load_event(event_id, context).await?;
    Ok(enrich(&event, &directory, tz))
}

/// Runs a write, then drops the directory cache whatever its outcome.
async fn clearing_cache<T>(
    write: impl std::future::Future<Output = HttpResult<T>>,
) -> HttpResult<T> {
    let result = write.await;
    clear_directory_cache();
    result
}

/// `POST /calendar/events`: every assignee is authorized on fresh directory data, then the event and its members are
/// written in one call (Calendar API's transaction), then read back.
///
/// # Errors
/// 400 / 403 on the assignees, the mapped failure of an upstream call.
pub async fn create_event(
    input: &EventInput,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<BffEvent> {
    let user = current_calendar_user(context, true).await?;
    let members = resolve_authorized_assignee_ids(
        &user,
        input.assignee_ids.as_deref().unwrap_or_default(),
        context,
    )
    .await?;
    let mut body = Map::new();
    body.insert("members".into(), json!(members));
    body.extend(EventFields::of_input(input).api_fields(tz)?);
    body.insert(
        "visibility".into(),
        json!(visibility_to_api(input.visibility.as_deref())),
    );
    let upstream = calendar(context);
    let created: CreatedEvent =
        clearing_cache(call_upstream(CALENDAR_API, write_options(context), || {
            upstream
                .post("/api/v1/events/")
                .json(&body)
                .send_json::<CreatedEvent>()
        }))
        .await?;
    fetch_event(created.event_id, context, tz).await
}

/// `PATCH /calendar/events/{id}`: refused unless Calendar API lets the caller edit; the assignees are authorized
/// before any write; the event is patched, then its members aligned, then read back.
///
/// # Errors
/// 403 when the caller may not edit, 400 / 403 on the assignees, the mapped failure of an upstream call.
pub async fn patch_event(
    event_id: i64,
    patch: &EventInput,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<BffEvent> {
    let (current, _) = load_event(event_id, context).await?;
    if !current.permissions.can_edit {
        return Err(HttpError::forbidden(
            "Only the creator, or an assigned manager, mayor or administrator, can edit this event.",
        ));
    }
    let assignee_ids = match &patch.assignee_ids {
        Some(requested) => {
            let user = current_calendar_user(context, true).await?;
            Some(resolve_authorized_assignee_ids(&user, requested, context).await?)
        }
        None => None,
    };
    let mut body = EventFields::merged(details_to_bff(&current, tz), patch).api_fields(tz)?;
    if let Some(visibility) = &patch.visibility {
        body.insert(
            "visibility".into(),
            json!(visibility_to_api(Some(visibility))),
        );
    }
    let current_members: Vec<i64> = current.members.iter().map(|member| member.id).collect();
    clearing_cache(async {
        let upstream = calendar(context);
        let path = format!("/api/v1/events/{event_id}/");
        call_upstream(CALENDAR_API, write_options(context), || {
            upstream.patch(&path).json(&body).send_empty()
        })
        .await?;
        if let Some(next) = &assignee_ids {
            sync_members(event_id, &current_members, next, context).await?;
        }
        Ok(())
    })
    .await?;
    fetch_event(event_id, context, tz).await
}

/// Aligns the members of an event: removals first, then additions (Calendar API recomputes the validation on each).
async fn sync_members(
    event_id: i64,
    current: &[i64],
    next: &[i64],
    context: &CallContext,
) -> HttpResult<()> {
    let upstream = calendar(context);
    let current_set: HashSet<i64> = current.iter().copied().collect();
    let next_set: HashSet<i64> = next.iter().copied().collect();
    let mut seen = HashSet::new();
    let removed: Vec<i64> = current
        .iter()
        .copied()
        .filter(|id| seen.insert(*id) && !next_set.contains(id))
        .collect();
    let mut seen = HashSet::new();
    let added: Vec<i64> = next
        .iter()
        .copied()
        .filter(|id| seen.insert(*id) && !current_set.contains(id))
        .collect();
    let upstream = &upstream;
    map_with_concurrency(removed, UPSTREAM_CONCURRENCY, |member| {
        let path = format!("/api/v1/events/{event_id}/members/{member}/");
        async move {
            call_upstream(CALENDAR_API, write_options(context), || {
                upstream.delete(&path).send_empty()
            })
            .await
        }
    })
    .await?;
    map_with_concurrency(added, UPSTREAM_CONCURRENCY, |member| {
        let path = format!("/api/v1/events/{event_id}/members/");
        let body = json!({ "user_id": member });
        async move {
            call_upstream(CALENDAR_API, write_options(context), || {
                upstream.post(&path).json(&body).send_empty()
            })
            .await
        }
    })
    .await?;
    Ok(())
}

/// `DELETE /calendar/events/{id}`: refused unless Calendar API lets the caller delete.
///
/// # Errors
/// 403 when the caller may not delete, the mapped failure of an upstream call.
pub async fn delete_event(event_id: i64, context: &CallContext) -> HttpResult<()> {
    let (current, _) = load_event(event_id, context).await?;
    if !current.permissions.can_delete {
        return Err(HttpError::forbidden(
            "Only the creator of the event can delete it.",
        ));
    }
    let upstream = calendar(context);
    let path = format!("/api/v1/events/{event_id}/");
    clearing_cache(call_upstream(CALENDAR_API, write_options(context), || {
        upstream.delete(&path).send_empty()
    }))
    .await
}

/// `PATCH /calendar/events/{id}/approval`: refused unless Calendar API lets the caller validate.
///
/// # Errors
/// 403 when the caller may not validate, the mapped failure of an upstream call.
pub async fn update_approval(
    event_id: i64,
    status: &str,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<BffEvent> {
    let (current, _) = load_event(event_id, context).await?;
    if !current.permissions.can_validate {
        return Err(HttpError::forbidden(
            "Only an assigned manager of the group can approve this event.",
        ));
    }
    let upstream = calendar(context);
    let path = format!("/api/v1/events/{event_id}/validation");
    let body = json!({ "status": status });
    clearing_cache(call_upstream(CALENDAR_API, write_options(context), || {
        upstream.patch(&path).json(&body).send_empty()
    }))
    .await?;
    fetch_event(event_id, context, tz).await
}

/// `PUT /calendar/events/{id}/participation`: the caller's answer to the invitation (Calendar API refuses a caller who
/// is not assigned), then the event read back.
///
/// # Errors
/// The mapped failure of an upstream call.
pub async fn update_participation(
    event_id: i64,
    status: &str,
    context: &CallContext,
    tz: Tz,
) -> HttpResult<BffEvent> {
    let upstream = calendar(context);
    let path = format!("/api/v1/events/{event_id}/participation");
    let body = json!({ "status": status });
    call_upstream(CALENDAR_API, write_options(context), || {
        upstream.put(&path).json(&body).send_empty()
    })
    .await?;
    fetch_event(event_id, context, tz).await
}

/// Adds `users` to `index`, by public id: each person once, at the place of their first mention.
pub fn index_users<'a>(users: impl Iterator<Item = &'a Assignee>, index: &mut Map<String, Value>) {
    for user in users {
        index.insert(user.id.clone(), json!(user));
    }
}

/// The people of `events` indexed by id.
#[must_use]
pub fn users_of_events(events: &[BffEvent]) -> Map<String, Value> {
    let mut index = Map::new();
    index_users(
        events
            .iter()
            .flat_map(|event| event.assignees.iter().flatten()),
        &mut index,
    );
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use mairie360_bffs_lib::dates::PARIS_TIME_ZONE;

    #[test]
    fn normalizes_typed_dates() {
        assert_eq!(normalize_calendar_date(" 20-09-2026 "), "2026-09-20");
        assert_eq!(normalize_calendar_date("20/09/2026"), "2026-09-20");
        assert_eq!(normalize_calendar_date("2026-09-20T10:00"), "2026-09-20");
        assert_eq!(
            combine_date_time("2026-09-20", Some("14:00Z"), PARIS_TIME_ZONE).unwrap(),
            "2026-09-20T12:00:00Z"
        );
        assert_eq!(
            combine_date_time("2026-09-20", None, PARIS_TIME_ZONE).unwrap(),
            "2026-09-19T22:00:00Z"
        );
    }

    #[test]
    fn maps_recurrences_and_visibility() {
        assert_eq!(recurrence_to_api(None), Value::Null);
        let none = Recurrence {
            frequency: "none".into(),
            interval: None,
            days_of_week: None,
            ends_on: None,
        };
        assert_eq!(recurrence_to_api(Some(&none)), Value::Null);
        let weekly = Recurrence {
            frequency: "weekly".into(),
            interval: None,
            days_of_week: Some(vec![]),
            ends_on: Some(" 31/12/2026 ".into()),
        };
        assert_eq!(
            recurrence_to_api(Some(&weekly)),
            json!({"frequency": "weekly", "interval": 1, "ends_on": "2026-12-31"})
        );
        assert_eq!(visibility_to_api(None), "Public");
        assert_eq!(visibility_to_api(Some("private")), "Private");
        assert_eq!(visibility_to_bff("Hidden"), None);
        assert_eq!(approval_of_validation("other"), None);
    }

    #[test]
    fn mair_1419_lists_each_participant_once() {
        let person = |id: i64| DirectoryUser {
            id,
            first_name: format!("Prénom{id}"),
            last_name: "Nom".to_owned(),
            email: format!("p{id}@mairie.test"),
            roles: vec!["User".to_owned()],
            group_ids: vec![],
        };
        let directory = [person(2), person(3), person(2), person(4)];
        let ids: HashSet<i64> = [2, 3].into_iter().collect();
        let members: Vec<String> = members_of(&directory, &ids)
            .into_iter()
            .map(|assignee| assignee.id)
            .collect();
        assert_eq!(members, ["user-2", "user-3"]);
    }
}
