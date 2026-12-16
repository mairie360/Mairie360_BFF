//! The business objects a message can refer to (`GET /business-references`, `GET /link-suggestions`), read from
//! Project API and Calendar API with the caller's session, the titles of the objects messages link to, and the
//! per-caller limiter of the two listings.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex};

use actix_web::HttpRequest;
use mairie360_bffs_lib::auth::{parse_trust_proxy, TrustProxy};
use mairie360_bffs_lib::concurrency::map_with_concurrency;
use mairie360_bffs_lib::dates::{
    add_days, paris_date, utc_to_wall_clock, wall_clock_to_utc, PARIS_TIME_ZONE,
};
use mairie360_bffs_lib::roles::{has_role, is_admin_role, project_task_manager_roles};
use mairie360_bffs_lib::security::{session_key, RateLimiter, RateLimiterOptions};
use mairie360_bffs_lib::HttpResult;
use serde_json::{json, Value};

use super::helpers::business_object_url;
use super::upstream::{
    caller_roles, CalendarPage, Call, Ctx, LinkView, NamedView, ProjectDetail, ProjectsPage,
    TasksPage, TitledView, BUSINESS_TIMEOUT, CALENDAR_API, PROJECT_API, TITLE_TIMEOUT,
};

/// Projects listed per call.
pub const PROJECTS_PAGE_LIMIT: i64 = 50;
/// Most projects whose task list is read.
pub const MAX_PROJECT_DETAILS: usize = 20;
/// Task lists read at once.
pub const PROJECT_DETAILS_CONCURRENCY: usize = 4;
/// Days on each side of today (Paris) of the calendar window, under one year in all.
pub const CALENDAR_WINDOW_HALF_DAYS: i64 = 182;
/// Distinct objects whose title is read for one answer.
pub const MAX_LINK_TITLES: usize = 50;
/// Title reads in flight at once.
pub const LINK_TITLES_CONCURRENCY: usize = 5;
/// Most link suggestions answered at once.
pub const MAX_LINK_SUGGESTIONS: usize = 50;

/// Only a refused session is relayed by a business read; any other failure degrades its source.
const READ: &[u16] = &[401];
/// A title the caller may not read, or of a deleted object, is expected.
const QUIET_READ: &[u16] = &[401, 403, 404];

/// A project, task or event a message can refer to. `project_id` / `start` only build the front URL.
#[derive(Debug, Clone)]
pub struct BusinessReference {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    /// `Projet`, `Tâche · <project>` or `Calendrier · <Paris date>` (French: shown as is by the front).
    pub description: String,
    pub project_id: Option<i64>,
    pub start: Option<String>,
}

impl BusinessReference {
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "title": self.title, "kind": self.kind, "description": self.description })
    }
}

/// Whether the caller sees every task of a visible project; unreadable roles fall back to the caller's own tasks.
async fn sees_every_task(ctx: &Ctx) -> bool {
    let roles = caller_roles(ctx, READ).await;
    roles.iter().any(|role| is_admin_role(role)) || has_role(&roles, &project_task_manager_roles())
}

/// The first visible projects, then the active tasks of those that have some (bounded list reads).
///
/// # Errors
/// The failure of the project listing (a failed task list only drops its tasks).
pub async fn load_project_references(ctx: &Ctx) -> HttpResult<Vec<BusinessReference>> {
    let ctx = ctx.with_declared(READ);
    let listing_query = [("limit", PROJECTS_PAGE_LIMIT.to_string())];
    let (page, every_task) = futures_util::join!(
        Call::get(PROJECT_API, "/api/v1/projects/", &listing_query)
            .timeout(BUSINESS_TIMEOUT)
            .json::<ProjectsPage>(&ctx, true),
        sees_every_task(&ctx)
    );
    let page = page?;
    let with_tasks: Vec<_> = page
        .projects
        .iter()
        .filter(|project| project.tasks_total > project.tasks_completed)
        .take(MAX_PROJECT_DETAILS)
        .collect();
    let ctx_ref = &ctx;
    let lists = map_with_concurrency(
        with_tasks.clone(),
        PROJECT_DETAILS_CONCURRENCY,
        |project| async move {
            let path = format!("/api/v1/projects/{}/tasks/", project.id);
            let query = [("limit", "500".to_owned())];
            let tasks = Call::get(PROJECT_API, &path, &query)
                .timeout(BUSINESS_TIMEOUT)
                .json::<TasksPage>(ctx_ref, true)
                .await
                .ok();
            Ok::<_, ()>(tasks)
        },
    )
    .await
    .unwrap_or_default();
    let tasks = with_tasks
        .iter()
        .zip(lists)
        .flat_map(|(project, list)| {
            list.map(|list| list.tasks)
                .unwrap_or_default()
                .into_iter()
                .filter(|task| every_task || task.assigned_to == Some(ctx.user_id))
                .map(|task| BusinessReference {
                    id: format!("task:task-{}", task.id),
                    title: task.title,
                    kind: "task",
                    description: format!("Tâche · {}", project.name),
                    project_id: Some(project.id),
                    start: None,
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut references: Vec<BusinessReference> = page
        .projects
        .iter()
        .map(|project| BusinessReference {
            id: format!("project:project-{}", project.id),
            title: project.name.clone(),
            kind: "project",
            description: "Projet".to_owned(),
            project_id: None,
            start: None,
        })
        .collect();
    references.extend(tasks);
    Ok(references)
}

/// About six months on each side of today (Paris day).
#[must_use]
pub fn calendar_date_range(at: chrono::DateTime<chrono::Utc>) -> (String, String) {
    let today = paris_date(at);
    (
        add_days(&today, -CALENDAR_WINDOW_HALF_DAYS).unwrap_or_else(|| today.clone()),
        add_days(&today, CALENDAR_WINDOW_HALF_DAYS).unwrap_or(today),
    )
}

/// The caller's events of the window, from one Calendar API list.
///
/// # Errors
/// The failure of the listing.
pub async fn load_calendar_references(ctx: &Ctx) -> HttpResult<Vec<BusinessReference>> {
    let ctx = ctx.with_declared(READ);
    let (from, to) = calendar_date_range(chrono::Utc::now());
    let query = [
        (
            "start",
            wall_clock_to_utc(&from, "00:00:00", PARIS_TIME_ZONE).unwrap_or_default(),
        ),
        (
            "end",
            wall_clock_to_utc(&to, "23:59:59", PARIS_TIME_ZONE).unwrap_or_default(),
        ),
    ];
    let calendar: CalendarPage = Call::get(CALENDAR_API, "/api/v1/calendar", &query)
        .timeout(BUSINESS_TIMEOUT)
        .json(&ctx, true)
        .await?;
    Ok(calendar
        .events
        .into_iter()
        .filter(|event| event.is_member)
        .map(|event| BusinessReference {
            id: format!("event:{}", event.id),
            title: event.name,
            kind: "event",
            description: format!(
                "Calendrier · {}",
                utc_to_wall_clock(&event.start, PARIS_TIME_ZONE).0
            ),
            project_id: None,
            start: Some(event.start),
        })
        .collect())
}

/// Both sources read together; a failed source gives no reference and is reported `unavailable`.
pub async fn load_references(ctx: &Ctx) -> (Vec<BusinessReference>, Value) {
    let (projects, calendar) =
        futures_util::join!(load_project_references(ctx), load_calendar_references(ctx));
    let state = |available: bool| {
        if available {
            "available"
        } else {
            "unavailable"
        }
    };
    let sources = json!({
        "projects": state(projects.is_ok()),
        "calendar": state(calendar.is_ok()),
    });
    let mut references = projects.unwrap_or_default();
    references.extend(calendar.unwrap_or_default());
    (references, sources)
}

/// The answer of `GET /business-references`.
pub async fn business_references(ctx: &Ctx) -> Value {
    let (references, sources) = load_references(ctx).await;
    json!({
        "references": references.iter().map(BusinessReference::to_json).collect::<Vec<_>>(),
        "sources": sources,
    })
}

/// `project:project-12`, `task:task-5`, `event:7` as a link suggestion (`None` without a safe integer id).
#[must_use]
pub fn link_suggestion(reference: &BusinessReference) -> Option<Value> {
    let digits: String = reference
        .id
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let id: i64 = digits.parse().ok()?;
    if id > super::validation::MAX_SAFE_INTEGER {
        return None;
    }
    let mut item = serde_json::Map::new();
    item.insert("id".into(), json!(format!("{}-{id}", reference.kind)));
    item.insert("kind".into(), json!(reference.kind));
    item.insert("title".into(), json!(reference.title));
    if !reference.description.is_empty() {
        item.insert("detail".into(), json!(reference.description));
    }
    if let Some(url) = business_object_url(
        reference.kind,
        id,
        reference.project_id,
        reference.start.as_deref(),
    ) {
        item.insert("url".into(), json!(url));
    }
    Some(Value::Object(item))
}

/// Title of one linked object; `None` when it cannot be read.
async fn read_title(ctx: &Ctx, link: &LinkView) -> Option<String> {
    let ctx = ctx.with_declared(QUIET_READ);
    match link.kind.as_str() {
        "project" => {
            let path = format!("/api/v1/projects/{}/", link.id);
            let query = [("limit", "1".to_owned())];
            let detail: ProjectDetail = Call::get(PROJECT_API, &path, &query)
                .timeout(TITLE_TIMEOUT)
                .json(&ctx, false)
                .await
                .ok()?;
            detail.project.name
        }
        "task" => {
            let path = format!("/api/v1/projects/{}/tasks/{}/", link.project_id?, link.id);
            let task: TitledView = Call::get(PROJECT_API, &path, &[])
                .timeout(TITLE_TIMEOUT)
                .json(&ctx, false)
                .await
                .ok()?;
            task.title
        }
        _ => {
            let path = format!("/api/v1/events/{}/", link.id);
            let event: NamedView = Call::get(CALENDAR_API, &path, &[])
                .timeout(TITLE_TIMEOUT)
                .json(&ctx, false)
                .await
                .ok()?;
            event.name
        }
    }
}

/// The title of each object `links` name that the caller may read, by `<kind>-<id>`: one read per distinct object (at
/// most 50, 5 at once). Never fails.
pub async fn read_link_titles(ctx: &Ctx, links: &[LinkView]) -> HashMap<String, String> {
    let mut distinct: Vec<(String, &LinkView)> = Vec::new();
    for link in links {
        if distinct.len() >= MAX_LINK_TITLES {
            break;
        }
        let key = super::helpers::link_key(link);
        if !distinct.iter().any(|(known, _)| *known == key) {
            distinct.push((key, link));
        }
    }
    let titles = map_with_concurrency(
        distinct.clone(),
        LINK_TITLES_CONCURRENCY,
        |(_, link)| async move {
            Ok::<_, ()>(
                read_title(ctx, link)
                    .await
                    .filter(|title| !title.trim().is_empty()),
            )
        },
    )
    .await
    .unwrap_or_default();
    distinct
        .into_iter()
        .zip(titles)
        .filter_map(|((key, _), title)| title.map(|title| (key, title)))
        .collect()
}

/// The client's IP as Express gives `req.ip` under `TRUST_PROXY` (a list of trusted proxies is read as none).
fn client_ip(req: &HttpRequest) -> String {
    let peer = req
        .peer_addr()
        .map_or_else(|| "unknown".to_owned(), |addr| addr.ip().to_string());
    let forwarded: Vec<String> = req
        .headers()
        .get_all("x-forwarded-for")
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect();
    // The hops from the closest: the peer, then X-Forwarded-For from right to left.
    let mut hops = vec![peer];
    hops.extend(forwarded.into_iter().rev());
    let index = match parse_trust_proxy(std::env::var("TRUST_PROXY").ok().as_deref()) {
        TrustProxy::None | TrustProxy::List(_) => 0,
        TrustProxy::All => hops.len() - 1,
        TrustProxy::Hops(count) => usize::try_from(count)
            .unwrap_or(usize::MAX)
            .min(hops.len() - 1),
    };
    mask_ipv6(&hops[index])
}

/// IPv6 addresses count per /56 subnet, like `express-rate-limit`'s `ipKeyGenerator`.
fn mask_ipv6(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let bits = u128::from(v6) & (!0u128 << 72);
                format!("{}/56", std::net::Ipv6Addr::from(bits))
            }
        },
        _ => ip.to_owned(),
    }
}

/// The configuration a limiter was built from: rebuilt when the environment changes.
type LimiterConfig = (Option<String>, Option<String>, bool);

/// Per-caller limiter of one listing route (`BUSINESS_REFERENCES_RATE_LIMIT_{MAX,WINDOW_MS}`, 30 per minute by default,
/// off with `RATE_LIMIT_ENABLED=false`). Each route has its own counters.
pub struct ReferencesLimiter {
    state: Mutex<Option<(LimiterConfig, Arc<RateLimiter>)>>,
}

const LIMIT_PREFIX: &str = "BUSINESS_REFERENCES_RATE_LIMIT";

impl ReferencesLimiter {
    const fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }

    fn current(&self) -> Arc<RateLimiter> {
        let set = |name: &str| {
            std::env::var(format!("{LIMIT_PREFIX}_{name}"))
                .ok()
                .filter(|value| !value.is_empty())
        };
        let enabled = std::env::var("RATE_LIMIT_ENABLED")
            .map_or(true, |value| !value.trim().eq_ignore_ascii_case("false"));
        let config: LimiterConfig = (set("WINDOW_MS"), set("MAX"), enabled);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((built, limiter)) = state.as_ref() {
            if *built == config {
                return Arc::clone(limiter);
            }
        }
        let limiter = Arc::new(RateLimiter::new(&RateLimiterOptions {
            env_prefix: Some(LIMIT_PREFIX.to_owned()),
            // The lib's defaults are meant for sign-in routes: this route keeps its own unless the environment sets them.
            window_ms: config.0.is_none().then_some(60_000),
            limit: config.1.is_none().then_some(30),
            enabled: Some(enabled),
        }));
        *state = Some((config, Arc::clone(&limiter)));
        limiter
    }

    /// Counts one request of the caller (client IP and session).
    ///
    /// # Errors
    /// 429 with `Retry-After` past the budget.
    pub fn check(&self, req: &HttpRequest) -> HttpResult<()> {
        let key = format!("{}|{}", client_ip(req), session_key(req.headers()));
        self.current().check(&key)
    }
}

pub static BUSINESS_REFERENCES_LIMITER: LazyLock<ReferencesLimiter> =
    LazyLock::new(ReferencesLimiter::new);
pub static LINK_SUGGESTIONS_LIMITER: LazyLock<ReferencesLimiter> =
    LazyLock::new(ReferencesLimiter::new);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_window_stays_under_one_year_around_the_paris_day() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-06-30T23:30:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            calendar_date_range(at),
            ("2025-12-31".to_owned(), "2026-12-30".to_owned())
        );
    }

    #[test]
    fn masks_ipv6_addresses_per_subnet() {
        assert_eq!(mask_ipv6("10.0.0.1"), "10.0.0.1");
        assert_eq!(mask_ipv6("::ffff:10.0.0.1"), "10.0.0.1");
        assert_eq!(mask_ipv6("2001:db8:1:2ff:5::1"), "2001:db8:1:200::/56");
        assert_eq!(mask_ipv6("unknown"), "unknown");
    }

    #[test]
    fn a_reference_needs_a_safe_integer_id_to_be_suggested() {
        let reference = BusinessReference {
            id: "project:project-99999999999999999".into(),
            title: "x".into(),
            kind: "project",
            description: String::new(),
            project_id: None,
            start: None,
        };
        assert!(link_suggestion(&reference).is_none());
        let reference = BusinessReference {
            id: "event:7".into(),
            kind: "event",
            ..reference
        };
        assert_eq!(link_suggestion(&reference).unwrap()["id"], "event-7");
    }
}
