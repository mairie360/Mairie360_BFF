//! Dashboard module (`/dashboard`, behind `noStore` + `requireSession`): a read-only aggregation over the business APIs.
//! It calls the APIs directly, never another BFF, in one parallel wave.

pub mod occurrences;

use std::cmp::Ordering;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpResponse};
use chrono::{DateTime, Utc};
use futures_util::FutureExt;
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::dates::{paris_date_window, parse_instant};
use mairie360_bffs_lib::roles::{has_role, is_admin_role, project_task_manager_roles};
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::upstream::{
    call_upstream, with_authorization, CallOptions, UpstreamCall, UpstreamError,
};
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Number, Value};

use occurrences::{
    calendar_query, count_occurrences, next_occurrence, paris_month, CalendarSeries, Period,
    Recurrence,
};

const CORE: &str = "CORE_API";
const PROJECT: &str = "PROJECT_API";
const CALENDAR: &str = "CALENDAR_API";
const ELEARNING: &str = "ELEARNING_API";
const MESSAGE: &str = "MESSAGE_API";

/// Only a refused session is relayed (the one upstream status the contract declares); anything else is a 502.
const DECLARED: &[u16] = &[401];
const PROJECTS_SHOWN: usize = 6;
const TASKS_SHOWN: usize = 8;
const EVENTS_SHOWN: usize = 6;
const TRAININGS_SHOWN: usize = 3;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/dashboard")
            .wrap(from_fn(require_session))
            .wrap(from_fn(no_store))
            .route("/bootstrap", web::get().to(bootstrap))
            .route("/onboarding", web::put().to(onboarding)),
    );
}

// What the dashboard reads from each API answer. A body that does not match is an invalid answer (502 `The <SERVICE>
// answer is invalid.`), which marks its section unavailable.

#[derive(Debug, Clone, Deserialize)]
struct CoreMe {
    first_name: String,
    last_name: Option<String>,
    roles: Option<Vec<String>>,
    role: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProjectItem {
    id: Number,
    name: String,
    status: String,
    tasks_total: f64,
    tasks_completed: f64,
    /// The project's own deadline (`YYYY-MM-DD`, `projects.due_date`), `null` when none was entered. The list's
    /// `due_date` is the earliest deadline of its tasks, not the project's: never read it as the project's deadline.
    #[serde(default)]
    deadline: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProjectsPage {
    projects: Vec<ProjectItem>,
    total: Number,
}

#[derive(Debug, Deserialize)]
struct TaskItem {
    id: Number,
    project_id: Number,
    title: String,
    priority: String,
    due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TasksPage {
    tasks: Vec<TaskItem>,
}

#[derive(Debug, Deserialize)]
struct CalendarPage {
    events: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct RecurrenceView {
    frequency: String,
    interval: f64,
    days_of_week: Option<Vec<f64>>,
    ends_on: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CalendarEvent {
    id: Number,
    name: String,
    start: String,
    end: String,
    location: Option<String>,
    recurrence: Option<RecurrenceView>,
}

impl CalendarEvent {
    fn series(&self) -> CalendarSeries {
        CalendarSeries {
            start: self.start.clone(),
            end: self.end.clone(),
            recurrence: self.recurrence.as_ref().map(|rule| Recurrence {
                frequency: rule.frequency.clone(),
                interval: rule.interval,
                days_of_week: rule.days_of_week.clone(),
                ends_on: rule.ends_on.clone(),
            }),
        }
    }
}

#[derive(Debug, Deserialize)]
struct CatalogModule {
    completed: bool,
}

#[derive(Debug, Deserialize)]
struct Formation {
    id: Number,
    name: String,
    status: String,
    modules: Vec<CatalogModule>,
    deadline: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CatalogPage {
    formations: Vec<Formation>,
}

#[derive(Debug, Deserialize)]
struct UnreadTotal {
    unread_count: f64,
}

/// Core answers `true` once the welcome tour is done, `false` while it is not (nullable in its contract).
#[derive(Debug, Deserialize)]
struct Preferences {
    onboarding_completed: Option<bool>,
}

/// An object of the expected shape (an array or a scalar never is, even when its items would fit).
fn object_of<T: DeserializeOwned>(value: Value) -> Option<T> {
    value
        .is_object()
        .then(|| serde_json::from_value(value).ok())
        .flatten()
}

/// Sends `call` and reads its JSON answer as `T`.
async fn read_json<T: DeserializeOwned>(
    call: UpstreamCall,
    label: String,
) -> Result<T, UpstreamError> {
    let value: Value = call.send_json().await?;
    object_of(value).ok_or(UpstreamError::Invalid {
        call: label,
        reason: "out of contract".to_owned(),
    })
}

/// An idempotent read of `path` on `service` as the caller, retried once on a transient failure.
async fn read<T: DeserializeOwned>(
    service: &'static str,
    authorization: &str,
    path: &'static str,
    query: &[(&str, String)],
) -> Result<T, HttpError> {
    let api = with_authorization(service, authorization);
    call_upstream(
        service,
        CallOptions::declared(DECLARED).with_retry(),
        || {
            read_json(
                api.get(path)
                    .header("accept", "application/json")
                    .query(query),
                format!("GET {path}"),
            )
        },
    )
    .await
}

/// A JavaScript number as text (`42`, `1.5`).
fn js_number(number: &Number) -> String {
    match number.as_f64() {
        Some(value) if number.is_f64() && value.fract() == 0.0 && value.abs() < 1e21 => {
            format!("{value:.0}")
        }
        _ => number.to_string(),
    }
}

/// `Math.round` of JavaScript (halves go up).
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Date.parse(value) || Infinity`: sort key of a due date, none or unreadable last.
fn due_key(due_date: Option<&str>) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let millis = due_date
        .and_then(parse_instant)
        .map_or(0.0, |instant| instant.timestamp_millis() as f64);
    if millis == 0.0 {
        f64::INFINITY
    } else {
        millis
    }
}

fn by_key(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// A training deadline is a calendar date (`YYYY-MM-DD`); anything else is dropped rather than relayed.
fn calendar_date(value: Option<&str>) -> Option<String> {
    let value = value?;
    let shape = value.len() == 10
        && value.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        });
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    (shape && date.format("%Y-%m-%d").to_string() == value).then(|| value.to_owned())
}

/// Same vocabulary as the project module, so both pages show the same words. The dashboard has no `on-hold`: a
/// suspended project shows as `review`, as in the Express BFF. `Review` used to fall to `todo` (MAIR-1419).
fn project_status(status: &str) -> &'static str {
    match status {
        "Active" => "in-progress",
        "Review" | "Suspended" => "review",
        "Completed" => "done",
        _ => "todo",
    }
}

fn task_priority(priority: &str) -> &'static str {
    match priority {
        "Low" => "low",
        "High" | "Urgent" => "high",
        _ => "medium",
    }
}

/// ELearning API progress -> dashboard status, with its rank: unfinished first (in progress, then to do), then done.
/// `Error` (a value the API cannot interpret) is left out.
fn training_status(status: &str) -> Option<(&'static str, u8)> {
    match status {
        "InProgress" => Some(("in-progress", 0)),
        "NotStarted" => Some(("todo", 1)),
        "Completed" => Some(("done", 2)),
        _ => None,
    }
}

fn availability<T, E>(result: &Result<T, E>) -> &'static str {
    if result.is_ok() {
        "available"
    } else {
        "unavailable"
    }
}

/// The instance's municipality name (`MAIRIE_NAME`, the variable Core uses in its e-mails), optional.
fn commune_name() -> Option<String> {
    std::env::var("MAIRIE_NAME")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The caller's events of `period` (Paris days).
async fn read_events(authorization: &str, period: &Period) -> Result<CalendarPage, HttpError> {
    let (start, end) = calendar_query(period).unwrap_or_default();
    read(
        CALENDAR,
        authorization,
        "/api/v1/calendar",
        &[("start", start), ("end", end)],
    )
    .await
}

/// The first active tasks the caller sees, across every visible project, soonest due first, in one call. Admin, Maire
/// and Responsable see every task of a visible project, others their own (`assigned_to`). Without a status filter
/// Project API lists the active tasks only.
async fn read_tasks(
    authorization: &str,
    roles: &[String],
    user_id: i64,
) -> Result<TasksPage, HttpError> {
    let mut query = vec![("limit", TASKS_SHOWN.to_string())];
    if !(roles.iter().any(|role| is_admin_role(role))
        || has_role(roles, &project_task_manager_roles()))
    {
        query.push(("assigned_to", user_id.to_string()));
    }
    read(PROJECT, authorization, "/api/v1/tasks/", &query).await
}

/// The deadline of a project row: the project's own deadline, an empty string when none was entered (MAIR-1419). It
/// used to be the earliest deadline of the project's tasks, and the current instant when no task had one, so the
/// dashboard showed a date that was not the project's.
fn project_due_date(project: &ProjectItem) -> String {
    calendar_date(project.deadline.as_deref()).unwrap_or_default()
}

fn project_rows(page: Option<&ProjectsPage>) -> Vec<Value> {
    page.map(|page| {
        page.projects
            .iter()
            .map(|project| {
                let progress = if project.tasks_total > 0.0 {
                    js_round(project.tasks_completed / project.tasks_total * 100.0)
                } else {
                    0.0
                };
                json!({
                    "id": format!("project-{}", js_number(&project.id)),
                    "title": project.name,
                    "progress": number(progress),
                    "status": project_status(&project.status),
                    "dueDate": project_due_date(project),
                })
            })
            .collect()
    })
    .unwrap_or_default()
}

fn task_rows(page: Option<TasksPage>) -> Vec<Value> {
    let Some(page) = page else {
        return Vec::new();
    };
    let mut tasks = page.tasks;
    // Soonest due first, tasks without due date last: Project API answers in that order, kept even if not.
    tasks.sort_by(|a, b| {
        by_key(
            due_key(a.due_date.as_deref()),
            due_key(b.due_date.as_deref()),
        )
    });
    tasks
        .iter()
        .take(TASKS_SHOWN)
        .map(|task| {
            json!({
                "id": format!("task-{}", js_number(&task.id)),
                "title": task.title,
                // No deadline is an empty string (the front reads « Sans échéance »), never the current instant.
                "dueDate": task.due_date.clone().unwrap_or_default(),
                "priority": task_priority(&task.priority),
                "completed": false,
                "projectId": format!("project-{}", js_number(&task.project_id)),
            })
        })
        .collect()
}

fn calendar_event(raw: &Value) -> Option<CalendarEvent> {
    object_of(raw.clone())
}

/// Unusable events are skipped one by one; the wall clock is the Europe/Paris one. A recurring event is shown at its
/// next repetition, and an occurrence already over is left out.
fn event_rows(page: Option<&CalendarPage>, last_day: &str, now: DateTime<Utc>) -> Vec<Value> {
    let Some(page) = page else {
        return Vec::new();
    };
    let mut events: Vec<(String, Value)> = page
        .events
        .iter()
        .filter_map(|raw| {
            let event = calendar_event(raw)?;
            let next = next_occurrence(&event.series(), last_day, now)?;
            let mut row = json!({
                "id": event.id,
                "title": event.name,
                "date": next.date,
                "startTime": next.time,
            });
            if let Some(location) = event.location.filter(|location| !location.is_empty()) {
                row["location"] = Value::String(location);
            }
            Some((format!("{}T{}", next.date, next.time), row))
        })
        .collect();
    events.sort_by(|a, b| a.0.cmp(&b.0));
    events
        .into_iter()
        .take(EVENTS_SHOWN)
        .map(|(_, row)| row)
        .collect()
}

/// Occurrences of the month; unusable events (missing fields, a start or an end that is not an instant) are skipped.
fn events_this_month(page: &CalendarPage, month: &Period) -> u64 {
    page.events
        .iter()
        .filter_map(calendar_event)
        .filter(|event| {
            parse_instant(&event.start).is_some() && parse_instant(&event.end).is_some()
        })
        .map(|event| count_occurrences(&event.series(), month))
        .sum()
}

fn training_rows(page: Option<CatalogPage>) -> Vec<Value> {
    let Some(page) = page else {
        return Vec::new();
    };
    let mut trainings: Vec<(u8, f64, Value)> = page
        .formations
        .iter()
        .filter_map(|formation| {
            let (status, rank) = training_status(&formation.status)?;
            let completed = formation
                .modules
                .iter()
                .filter(|module| module.completed)
                .count();
            let total = formation.modules.len();
            #[allow(clippy::cast_precision_loss)]
            let progress = if status == "done" {
                100.0
            } else if total > 0 {
                js_round(completed as f64 / total as f64 * 100.0)
            } else {
                0.0
            };
            let due_date = calendar_date(formation.deadline.as_deref());
            let key = due_key(due_date.as_deref());
            Some((
                rank,
                key,
                json!({
                    "id": format!("training-{}", js_number(&formation.id)),
                    "title": formation.name,
                    "status": status,
                    "completedModules": completed,
                    "totalModules": total,
                    "progress": number(progress),
                    "dueDate": due_date,
                }),
            ))
        })
        .collect();
    // Inside each status group, soonest due date first (none last), then ELearning API's order.
    trainings.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| by_key(a.1, b.1)));
    trainings
        .into_iter()
        .take(TRAININGS_SHOWN)
        .map(|(_, _, row)| row)
        .collect()
}

/// A whole number as a JSON integer (`50`, not `50.0`).
fn number(value: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if value.fract() == 0.0 && value.abs() < 9e15 {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// `GET /dashboard/bootstrap`: the profile, the projects, the tasks, the events (next 30 days and current month), the
/// trainings, the unread total and the welcome tour state, read together. A refused session (401) from any call fails
/// the whole answer; the profile is required; every other source only marks its section unavailable.
async fn bootstrap(session: Session) -> HttpResult<HttpResponse> {
    let authorization = session.authorization();
    let auth = authorization.as_str();
    let now = Utc::now();
    let (window_from, window_to) = paris_date_window(30, now);
    let window = Period {
        from: window_from,
        to: window_to,
    };
    let month = paris_month(now);
    // The role comes from the verified token; only a token without it waits for Core's profile to read the tasks.
    let token_role = session.role.clone();
    let user_id = session.user_id;

    let me = read::<CoreMe>(CORE, auth, "/api/v1/user/me/", &[]).shared();
    let tasks = {
        let me = me.clone();
        let token_role = token_role.clone();
        async move {
            let roles = match token_role {
                Some(role) => vec![role],
                None => {
                    let profile = me.await?;
                    profile.roles.clone().unwrap_or_else(|| {
                        profile
                            .role
                            .iter()
                            .filter(|role| !role.is_empty())
                            .cloned()
                            .collect()
                    })
                }
            };
            read_tasks(auth, &roles, user_id).await
        }
    };
    let projects_query = [("limit", PROJECTS_SHOWN.to_string())];
    let (me, projects, tasks, calendar, trainings, unread, month_events, onboarding) = futures_util::join!(
        me,
        read::<ProjectsPage>(PROJECT, auth, "/api/v1/projects/", &projects_query),
        tasks,
        read_events(auth, &window),
        read::<CatalogPage>(ELEARNING, auth, "/api/v1/formations/catalog/", &[]),
        read::<UnreadTotal>(MESSAGE, auth, "/api/v1/chats/unread/", &[]),
        read_events(auth, &month),
        read::<Preferences>(CORE, auth, "/api/v1/user/me/preferences/", &[]),
    );
    for error in [
        projects.as_ref().err(),
        tasks.as_ref().err(),
        calendar.as_ref().err(),
        trainings.as_ref().err(),
        unread.as_ref().err(),
        month_events.as_ref().err(),
        onboarding.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    {
        if error.status == 401 {
            return Err(error.clone());
        }
    }
    // The profile is required: its failure is the answer.
    let profile = me?;

    // A count that is not a non-negative integer is an invalid answer: the badge is left out.
    let unread_messages = unread
        .as_ref()
        .ok()
        .map(|total| total.unread_count)
        .filter(|count| *count >= 0.0 && count.fract() == 0.0);
    let messages_available = if unread_messages.is_some() {
        "available"
    } else {
        "unavailable"
    };
    let events_count = month_events
        .as_ref()
        .ok()
        .map(|page| events_this_month(page, &month));
    let sources = json!({
        "projects": availability(&projects),
        "tasks": availability(&tasks),
        "calendar": availability(&calendar),
        "trainings": availability(&trainings),
        "messages": messages_available,
    });
    let page = projects.as_ref().ok();
    let body = json!({
        "userFirstName": profile.first_name,
        "projects": project_rows(page),
        "tasks": task_rows(tasks.ok()),
        "events": event_rows(calendar.as_ref().ok(), &window.to, now),
        "metrics": {
            "totalProjects": page.map(|page| page.total.clone()),
            "eventsThisMonth": events_count,
            "eventsPeriod": { "from": month.from, "to": month.to },
        },
        "sources": sources,
        "userLastName": profile.last_name.clone().unwrap_or_default(),
        // One role per user: the profile's, else the token's; an empty string is no role.
        "userRole": profile.role.clone().filter(|role| !role.is_empty()).or(token_role),
        "communeName": commune_name(),
        "trainings": training_rows(trainings.ok()),
        "unreadMessages": unread_messages.map(number),
        // When Core cannot tell, the front shows no tour rather than one the user may have done.
        "onboardingCompleted": onboarding.ok().map(|preferences| preferences.onboarding_completed == Some(true)),
    });
    Ok(HttpResponse::Ok().json(body))
}

/// `PUT /dashboard/onboarding`: records in Core that the caller finished or skipped the welcome tour. Setting `true`
/// again changes nothing, so a transient failure is retried once like a read.
async fn onboarding(session: Session) -> HttpResult<HttpResponse> {
    let api = with_authorization(CORE, session.authorization());
    let path = "/api/v1/user/me/preferences/";
    call_upstream(CORE, CallOptions::declared(DECLARED).with_retry(), || {
        read_json::<Preferences>(
            api.patch(path)
                .header("accept", "application/json")
                .json(&json!({ "onboarding_completed": true })),
            format!("PATCH {path}"),
        )
    })
    .await?;
    Ok(HttpResponse::NoContent().finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_like_javascript() {
        assert_eq!(js_number(&Number::from(42)), "42");
        assert_eq!(js_number(&Number::from_f64(42.0).unwrap()), "42");
        assert_eq!(js_number(&Number::from_f64(1.5).unwrap()), "1.5");
        assert_eq!(js_round(66.5), 67.0);
        assert_eq!(number(50.0), json!(50));
        assert_eq!(number(33.5), json!(33.5));
    }

    #[test]
    fn mair_1110_keeps_only_calendar_dates() {
        assert_eq!(
            calendar_date(Some("2026-12-15")).as_deref(),
            Some("2026-12-15")
        );
        for deadline in [
            "not-a-date",
            "2026-02-30",
            "15/12/2026",
            "2026-12-15T00:00:00Z",
            "",
            "2026-1-05",
        ] {
            assert_eq!(calendar_date(Some(deadline)), None, "{deadline}");
        }
        assert_eq!(calendar_date(None), None);
    }

    #[test]
    fn mair_1419_maps_every_project_status_and_reads_the_projects_own_deadline() {
        assert_eq!(project_status("Todo"), "todo");
        assert_eq!(project_status("Active"), "in-progress");
        assert_eq!(project_status("Review"), "review");
        assert_eq!(project_status("Suspended"), "review");
        assert_eq!(project_status("Completed"), "done");
        let project = |deadline: Option<&str>| ProjectItem {
            id: Number::from(1),
            name: "Projet".to_owned(),
            status: "Todo".to_owned(),
            tasks_total: 0.0,
            tasks_completed: 0.0,
            deadline: deadline.map(str::to_owned),
        };
        assert_eq!(project_due_date(&project(Some("2027-09-30"))), "2027-09-30");
        assert_eq!(project_due_date(&project(None)), "");
        assert_eq!(project_due_date(&project(Some("2027-02-30"))), "");
    }

    #[test]
    fn sorts_unknown_due_dates_last() {
        assert!(due_key(Some("2026-10-01T00:00:00Z")).is_finite());
        assert!(due_key(None).is_infinite());
        assert!(due_key(Some("nope")).is_infinite());
        assert!(due_key(Some("1970-01-01T00:00:00Z")).is_infinite());
    }
}
