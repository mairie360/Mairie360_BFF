//! The calendar module (`/calendar`, upstream Calendar API, members resolved through Core's directory).
//!
//! The bootstrap, events, period and assignees routes are session-bound: never cached, and refused with a 401 before
//! any validation or upstream call without a verified session. Categories and services are static lists and stay
//! public. Each route relays only the upstream 4xx its contract declares; any other upstream failure is a 502.

pub mod dates;
pub mod directory;
pub mod events;
pub mod validation;

use actix_web::middleware::from_fn;
use actix_web::{web, HttpRequest, HttpResponse};
use mairie360_bffs_lib::auth::no_store;
use mairie360_bffs_lib::session::require_session;
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde_json::{json, Map, Value};

use crate::body::JsonBody;
use dates::{calendar_time_zone, default_date_range, parse_date_range, parse_event_id, QueryValue};
use directory::{
    calendar_assignee_scope, current_calendar_user, list_assignable_calendar_users,
    primary_calendar_role, CallContext,
};
use events::{index_users, to_assignee, users_of_events};

/// Upstream statuses relayed by the reads of a period.
const READ_DECLARED: &[u16] = &[400, 401];
/// Upstream statuses relayed by the creation.
const CREATE_DECLARED: &[u16] = &[400, 401, 403];
/// Upstream statuses relayed by the routes of one event.
const EVENT_DECLARED: &[u16] = &[400, 401, 403, 404];

/// A department or a category of the contract.
fn labelled(entries: &[(&str, &str)]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|(label, value)| json!({ "label": label, "value": value }))
            .collect(),
    )
}

fn categories() -> Value {
    labelled(&[
        ("Réunion", "meeting"),
        ("Animation", "activity"),
        ("Cérémonie", "ceremony"),
        ("Autre", "other"),
    ])
}

fn services() -> Value {
    labelled(&[
        ("Direction générale", "direction"),
        ("Communication", "communication"),
        ("Culture", "culture"),
        ("Logistique", "logistique"),
        ("Accueil", "accueil"),
        ("Sécurité", "securite"),
    ])
}

/// A session-bound scope: `no_store` outermost, so the 401 of `require_session` is not cacheable either.
fn session_scope(
    path: &str,
) -> actix_web::Scope<
    impl actix_web::dev::ServiceFactory<
        actix_web::dev::ServiceRequest,
        Config = (),
        Response = actix_web::dev::ServiceResponse<impl actix_web::body::MessageBody>,
        Error = actix_web::Error,
        InitError = (),
    >,
> {
    web::scope(path)
        .wrap(from_fn(require_session))
        .wrap(from_fn(no_store))
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(session_scope("/calendar/bootstrap").route("", web::get().to(bootstrap)))
        .service(
            session_scope("/calendar/events")
                .service(
                    web::resource("")
                        .route(web::get().to(list_events))
                        .route(web::post().to(create_event)),
                )
                .service(web::resource("/{id}/approval").route(web::patch().to(update_approval)))
                .service(
                    web::resource("/{id}/participation").route(web::put().to(update_participation)),
                )
                .service(
                    web::resource("/{id}")
                        .route(web::get().to(get_event))
                        .route(web::patch().to(patch_event))
                        .route(web::delete().to(delete_event)),
                ),
        )
        .service(session_scope("/calendar/period").route("", web::get().to(period)))
        .service(session_scope("/calendar/assignees").route("", web::get().to(assignees)))
        .route("/calendar/categories", web::get().to(list_categories))
        .route("/calendar/services", web::get().to(list_services));
}

async fn list_categories() -> HttpResponse {
    HttpResponse::Ok().json(categories())
}

async fn list_services() -> HttpResponse {
    HttpResponse::Ok().json(services())
}

/// The event id of the path, or a 400 before any upstream call.
fn event_id_of(req: &HttpRequest) -> HttpResult<i64> {
    req.match_info()
        .get("id")
        .and_then(parse_event_id)
        .ok_or_else(|| HttpError::bad_request("The event id must be a positive integer."))
}

fn query(req: &HttpRequest, key: &str) -> QueryValue {
    QueryValue::of(req.query_string(), key)
}

/// The `from`..`to` range of a read, the current month of the instance by default.
fn range_or_month(req: &HttpRequest, tz: chrono_tz::Tz) -> HttpResult<(String, String)> {
    let (from, to) = default_date_range(chrono::Utc::now(), tz);
    parse_date_range(&query(req, "from").or(from), &query(req, "to").or(to))
}

/// `GET /calendar/bootstrap`: the events of the period, the assignable people, the categories, the departments and
/// the caller, read together.
async fn bootstrap(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let tz = calendar_time_zone()?;
    let (from, to) = range_or_month(&req, tz)?;
    let context = CallContext::new(&session, READ_DECLARED);
    let (events, (user, assignable)) = futures_util::try_join!(
        events::read_period_events(&from, &to, &context, tz),
        async {
            let user = current_calendar_user(&context, false).await?;
            let assignable = list_assignable_calendar_users(&user, &context, false).await?;
            Ok::<_, HttpError>((user, assignable))
        }
    )?;
    let assignees: Vec<_> = assignable.iter().map(to_assignee).collect();
    let mut users = Map::new();
    index_users(assignees.iter(), &mut users);
    for (id, person) in users_of_events(&events) {
        users.insert(id, person);
    }
    Ok(HttpResponse::Ok().json(json!({
        "events": events,
        "users": users,
        "assignees": assignees,
        "categories": categories(),
        "services": services(),
        "currentUser": {
            "id": format!("user-{}", user.id),
            "name": format!("{} {}", user.first_name, user.last_name).trim(),
            "email": user.email,
            "role": primary_calendar_role(&user),
            "groupIds": user.group_ids,
        },
        "assigneeScope": calendar_assignee_scope(&user),
    })))
}

/// `GET /calendar/period`: the events of a period only, normalized (each lists its `assigneeIds`, the people come
/// once in `users`).
async fn period(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let (from, to) = parse_date_range(&query(&req, "from"), &query(&req, "to"))?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, READ_DECLARED);
    let mut events = events::read_period_events(&from, &to, &context, tz).await?;
    let users = users_of_events(&events);
    for event in &mut events {
        event.assignees = None;
    }
    Ok(HttpResponse::Ok().json(json!({ "events": events, "users": users })))
}

/// `GET /calendar/assignees`: the people the caller may assign. The range is still validated, though the answer does
/// not depend on it.
async fn assignees(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let tz = calendar_time_zone()?;
    range_or_month(&req, tz)?;
    let context = CallContext::new(&session, READ_DECLARED);
    let user = current_calendar_user(&context, false).await?;
    let assignable = list_assignable_calendar_users(&user, &context, false).await?;
    Ok(HttpResponse::Ok().json(assignable.iter().map(to_assignee).collect::<Vec<_>>()))
}

/// `GET /calendar/events`: the events of a date range.
async fn list_events(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let (from, to) = (query(&req, "from"), query(&req, "to"));
    if from == QueryValue::Absent || to == QueryValue::Absent {
        return Err(HttpError::bad_request(
            "The from and to parameters are required.",
        ));
    }
    let (from, to) = parse_date_range(&from, &to)?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, READ_DECLARED);
    Ok(HttpResponse::Ok().json(events::fetch_events(&from, &to, &context, tz).await?))
}

/// `POST /calendar/events`.
async fn create_event(session: Session, body: JsonBody) -> HttpResult<HttpResponse> {
    let input = validation::create_event_body(body.0.as_ref())?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, CREATE_DECLARED);
    Ok(HttpResponse::Created().json(events::create_event(&input, &context, tz).await?))
}

/// `GET /calendar/events/{id}`.
async fn get_event(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let event_id = event_id_of(&req)?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, EVENT_DECLARED);
    Ok(HttpResponse::Ok().json(events::fetch_event(event_id, &context, tz).await?))
}

/// `PATCH /calendar/events/{id}`.
async fn patch_event(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let event_id = event_id_of(&req)?;
    let patch = validation::update_event_body(body.0.as_ref())?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, EVENT_DECLARED);
    Ok(HttpResponse::Ok().json(events::patch_event(event_id, &patch, &context, tz).await?))
}

/// `PATCH /calendar/events/{id}/approval`.
async fn update_approval(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let event_id = event_id_of(&req)?;
    let status = validation::approval_body(body.0.as_ref())?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, EVENT_DECLARED);
    Ok(HttpResponse::Ok().json(events::update_approval(event_id, &status, &context, tz).await?))
}

/// `PUT /calendar/events/{id}/participation`.
async fn update_participation(
    req: HttpRequest,
    session: Session,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let event_id = event_id_of(&req)?;
    let status = validation::participation_body(body.0.as_ref())?;
    let tz = calendar_time_zone()?;
    let context = CallContext::new(&session, EVENT_DECLARED);
    Ok(HttpResponse::Ok()
        .json(events::update_participation(event_id, &status, &context, tz).await?))
}

/// `DELETE /calendar/events/{id}`.
async fn delete_event(req: HttpRequest, session: Session) -> HttpResult<HttpResponse> {
    let event_id = event_id_of(&req)?;
    let context = CallContext::new(&session, EVENT_DECLARED);
    events::delete_event(event_id, &context).await?;
    Ok(HttpResponse::NoContent().finish())
}
