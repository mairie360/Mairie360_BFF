//! Administration routes: courses, reminders, indicators and the enrolment of agents. The caller must hold an
//! `admin` role (checked after the request is validated); the E-learning API checks the administrator again.

use actix_web::{HttpRequest, HttpResponse};
use futures_util::stream::{self, StreamExt};
use mairie360_bffs_lib::concurrency::DEFAULT_CONCURRENCY;
use mairie360_bffs_lib::upstream::{Upstream, UpstreamError};
use mairie360_bffs_lib::validation::RequestLocation;
use mairie360_bffs_lib::{ErrorDetail, HttpError, HttpResult, Session};
use reqwest::Method;
use serde_json::{json, Value};

use super::admin_body::{field_of_upstream_error, saved_course, to_course_body};
use super::js;
use super::schemas::{
    ADMIN_AGENTS_QUERY, ADMIN_COURSE_CREATE_BODY, ADMIN_LEARNER_PARAMS, ADMIN_UPLOAD_BODY,
    COURSE_ID_PARAMS, ELEARNING_COURSE, ENROL_LEARNERS_BODY, LEARNERS_QUERY, SEND_REMINDERS_BODY,
};
use super::shape::{admin_stats, agent_identity, course_learner};
use super::upstream::{
    array_of, course_not_found, elearning, ensure_admin, error_text, forbidden, invalid_answer,
    Call,
};
use super::validate::{integer, params_of, parse, query_of, text};
use crate::body::JsonBody;

const FORMATIONS: &str = "/api/v1/admin/elearning/formations/";
const UPLOADS: &str = "/api/v1/admin/elearning/uploads/";

/// An E-learning API 400 on a course body: the BFF field it names when it can be read safely, never its text.
fn refused_course(error: &UpstreamError) -> HttpError {
    let text = error_text(error);
    let details = field_of_upstream_error(text.as_deref())
        .map(|field| {
            vec![ErrorDetail::at(
                format!("body.{field}"),
                "Refused by the e-learning service.",
            )]
        })
        .unwrap_or_default();
    HttpError::bad_request("The e-learning service refused the course.").details(details)
}

fn admin_statuses(status: u16, error: &UpstreamError) -> Option<HttpError> {
    match status {
        400 => Some(refused_course(error)),
        403 => Some(forbidden()),
        _ => None,
    }
}

fn only_forbidden(status: u16, _: &UpstreamError) -> Option<HttpError> {
    (status == 403).then(forbidden)
}

fn course_id_of(body: &Value) -> HttpResult<Value> {
    body.get("id")
        .filter(|id| id.is_number())
        .cloned()
        .ok_or_else(invalid_answer)
}

fn course_id_param(req: &HttpRequest) -> HttpResult<String> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(req, &["courseId"])),
        RequestLocation::Params,
    )?;
    Ok(text(&params, "courseId").to_owned())
}

/// `POST /elearning/admin/courses`.
pub async fn create_course(
    session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let course = parse(
        &ADMIN_COURSE_CREATE_BODY,
        body.0.as_ref(),
        RequestLocation::Body,
    )?;
    let upstream_body = to_course_body(&course, false)?;
    ensure_admin(&req, &session).await?;

    let answer = Call::write(Method::POST, FORMATIONS.into(), &admin_statuses)
        .json(upstream_body.clone())
        .send(&elearning(&req)?)
        .await?;
    let id = course_id_of(&answer)?;
    Ok(HttpResponse::Created().json(json!({
        "id": js::string(Some(&id)),
        "course": saved_course(&course, &upstream_body, &id),
    })))
}

/// `PATCH /elearning/admin/courses/{courseId}`: full replacement, the rows with a decimal id are kept.
pub async fn update_course(
    session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let course_id = course_id_param(&req)?;
    let course = parse(&ELEARNING_COURSE, body.0.as_ref(), RequestLocation::Body)?;
    let upstream_body = to_course_body(&course, true)?;
    ensure_admin(&req, &session).await?;

    let errors = |status: u16, error: &UpstreamError| {
        admin_statuses(status, error)
            .or_else(|| (status == 404).then(|| course_not_found(&course_id)))
    };
    let answer = Call::write(Method::PATCH, format!("{FORMATIONS}{course_id}/"), &errors)
        .json(upstream_body.clone())
        .send(&elearning(&req)?)
        .await?;
    let id = course_id_of(&answer)?;
    Ok(HttpResponse::Ok().json(json!({
        "id": js::string(Some(&id)),
        "course": saved_course(&course, &upstream_body, &id),
    })))
}

/// `DELETE /elearning/admin/courses/{courseId}`: the course with its chapters, contents and enrolments.
pub async fn delete_course(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let course_id = course_id_param(&req)?;
    ensure_admin(&req, &session).await?;

    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        404 => Some(course_not_found(&course_id)),
        _ => None,
    };
    Call::write(Method::DELETE, format!("{FORMATIONS}{course_id}/"), &errors)
        .send_empty(&elearning(&req)?)
        .await?;
    Ok(HttpResponse::Ok().json(json!({ "deleted": true, "courseId": course_id })))
}

/// An E-learning API 400 on an upload: the BFF field it names (`file_type` -> `type`, ...), never its text.
fn refused_upload(error: &UpstreamError) -> HttpError {
    const WORDS: [(&str, &str); 4] = [
        ("file_type", "type"),
        ("file_name", "fileName"),
        ("content_type", "contentType"),
        ("size_bytes", "sizeBytes"),
    ];
    let text = error_text(error).unwrap_or_default();
    let details = WORDS
        .iter()
        .filter(|(word, _)| text.contains(&format!("`{word}`")))
        .map(|(_, field)| {
            ErrorDetail::at(
                format!("body.{field}"),
                "Refused by the e-learning service.",
            )
        })
        .collect();
    HttpError::bad_request("The e-learning service refused the file.").details(details)
}

fn upload_answer(answer: &Value) -> Option<Value> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    let headers = answer.get("headers").and_then(Value::as_object)?;
    let headers: serde_json::Map<String, Value> = headers
        .iter()
        .filter(|(_, value)| value.is_string())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    Some(json!({
        "uploadKey": text("upload_key")?,
        "uploadUrl": text("upload_url")?,
        "method": text("method")?,
        "headers": headers,
        "expiresInSeconds": answer.get("expires_in_seconds").filter(|s| s.is_u64())?,
        "fileName": text("file_name")?,
    }))
}

/// `POST /elearning/admin/uploads`: a presigned URL the browser sends one course file to, and the `uploadKey` the
/// new content then names. Nothing is stored until the course is saved.
pub async fn sign_upload(
    session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let upload = parse(&ADMIN_UPLOAD_BODY, body.0.as_ref(), RequestLocation::Body)?;
    ensure_admin(&req, &session).await?;

    let errors = |status: u16, error: &UpstreamError| match status {
        400 => Some(refused_upload(error)),
        403 => Some(forbidden()),
        _ => None,
    };
    let answer = Call::write(Method::POST, UPLOADS.into(), &errors)
        .json(json!({
            "file_type": upload["type"],
            "file_name": js::trim(text(&upload, "fileName")),
            "content_type": upload["contentType"],
            "size_bytes": upload["sizeBytes"],
        }))
        .send(&elearning(&req)?)
        .await?;
    Ok(HttpResponse::Created().json(upload_answer(&answer).ok_or_else(invalid_answer)?))
}

/// `POST /elearning/admin/courses/{courseId}/reminders`: the given agents, or every late agent of the course.
pub async fn send_reminders(
    session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let course_id = course_id_param(&req)?;
    let empty = json!({});
    let body = parse(
        &SEND_REMINDERS_BODY,
        Some(body.0.as_ref().unwrap_or(&empty)),
        RequestLocation::Body,
    )?;
    ensure_admin(&req, &session).await?;

    let upstream_body = match body.get("userIds").and_then(Value::as_array) {
        Some(ids) => {
            json!({ "user_ids": ids.iter().map(|id| id.as_str().and_then(|id| id.parse::<i64>().ok())).collect::<Vec<_>>() })
        }
        None => json!({}),
    };
    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        409 => Some(HttpError::with_message(
            409,
            "Reminders are only sent for a mandatory course.",
        )),
        404 => Some(course_not_found(&course_id)),
        _ => None,
    };
    let answer = Call::write(
        Method::POST,
        format!("{FORMATIONS}{course_id}/reminders/"),
        &errors,
    )
    .json(upstream_body)
    .send(&elearning(&req)?)
    .await?;
    let sent = answer
        .get("sent")
        .filter(|sent| sent.is_number())
        .ok_or_else(invalid_answer)?;
    Ok(HttpResponse::Ok().json(json!({ "sent": sent })))
}

/// `GET /elearning/admin/stats`.
pub async fn stats(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    ensure_admin(&req, &session).await?;
    let body = Call::get("/api/v1/admin/elearning/stats/".into(), &only_forbidden)
        .send(&elearning(&req)?)
        .await?;
    let map = body.as_object().ok_or_else(invalid_answer)?;
    for key in ["by_service", "by_formation", "late_agents"] {
        array_of(&body, key)?;
    }
    Ok(HttpResponse::Ok().json(admin_stats(map)?))
}

fn is_agent(user: &Value) -> bool {
    user.get("id").is_some_and(Value::is_number)
        && ["name", "first_name", "last_name"]
            .iter()
            .all(|key| user.get(*key).is_some_and(Value::is_string))
}

/// `GET /elearning/admin/agents`: one page of the agents an administrator can enrol, in one upstream call.
pub async fn agents(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let query = parse(
        &ADMIN_AGENTS_QUERY,
        Some(&query_of(&req)),
        RequestLocation::Query,
    )?;
    ensure_admin(&req, &session).await?;

    let limit = integer(&query, "limit").unwrap_or(50);
    let offset = integer(&query, "offset").unwrap_or(0);
    let mut params = vec![("limit", limit.to_string()), ("offset", offset.to_string())];
    if let Some(search) = query
        .get("search")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        params.push(("search", search.to_owned()));
    }
    if let Some(excluded) = query
        .get("excludeCourseId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        params.push(("exclude_formation_id", excluded.to_owned()));
    }
    let body = Call::get("/api/v1/admin/elearning/users/".into(), &only_forbidden)
        .query(params)
        .send(&elearning(&req)?)
        .await?;
    let users = array_of(&body, "users")?;
    if !users.iter().all(is_agent) {
        return Err(invalid_answer());
    }
    let count = i64::try_from(users.len()).unwrap_or(i64::MAX);
    Ok(HttpResponse::Ok().json(json!({
        "agents": users.iter().map(agent_identity).collect::<Vec<_>>(),
        "limit": limit,
        "offset": offset,
        "nextOffset": if count < limit { Value::Null } else { (offset + count).into() },
    })))
}

/// `GET /elearning/admin/courses/{courseId}/learners`: one page of the learners, with their progress, in one call.
pub async fn learners(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let course_id = course_id_param(&req)?;
    let query = parse(
        &LEARNERS_QUERY,
        Some(&query_of(&req)),
        RequestLocation::Query,
    )?;
    ensure_admin(&req, &session).await?;

    let limit = integer(&query, "limit").unwrap_or(50);
    let offset = integer(&query, "offset").unwrap_or(0);
    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        404 => Some(course_not_found(&course_id)),
        _ => None,
    };
    let body = Call::get(format!("{FORMATIONS}{course_id}/learners/"), &errors)
        .query(vec![
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
        ])
        .send(&elearning(&req)?)
        .await?;
    let total = body
        .get("total")
        .and_then(Value::as_f64)
        .ok_or_else(invalid_answer)?;
    let learners = array_of(&body, "learners")?;
    let valid = |learner: &Value| {
        learner.get("user_id").is_some_and(Value::is_number)
            && learner.get("first_name").is_some_and(Value::is_string)
            && learner.get("last_name").is_some_and(Value::is_string)
            && learner.get("progress").is_some_and(Value::is_number)
    };
    if !learners.iter().all(valid) {
        return Err(invalid_answer());
    }
    let end = offset + i64::try_from(learners.len()).unwrap_or(i64::MAX);
    #[allow(clippy::cast_precision_loss)]
    let next_offset = if !learners.is_empty() && (end as f64) < total {
        end.into()
    } else {
        Value::Null
    };
    Ok(HttpResponse::Ok().json(json!({
        "courseId": course_id,
        "learners": learners.iter().map(course_learner).collect::<Vec<_>>(),
        "total": body["total"],
        "limit": limit,
        "offset": offset,
        "nextOffset": next_offset,
    })))
}

/// Outcome of the enrolment of one agent; a refused session or administrator fails the whole request.
enum Enrolment {
    Enrolled,
    AlreadyEnrolled,
    Failed,
    Fatal(HttpError),
}

/// Whether `user_id` is enrolled in the course (`GET /api/v1/admin/elearning/users/{user_id}/`).
async fn is_enrolled(upstream: &Upstream, user_id: &str, course_id: &str) -> HttpResult<bool> {
    let body = Call::get(
        format!("/api/v1/admin/elearning/users/{user_id}/"),
        &only_forbidden,
    )
    .send(upstream)
    .await?;
    let found = array_of(&body, "formations")?
        .iter()
        .find(|formation| formation.is_object() && js::string(formation.get("id")) == course_id);
    match found {
        Some(formation)
            if !formation
                .get("progress_status")
                .is_some_and(Value::is_string) =>
        {
            Err(invalid_answer())
        }
        found => Ok(found.is_some()),
    }
}

async fn enrol(upstream: &Upstream, course_id: &str, user_id: &str) -> HttpResult<Enrolment> {
    if is_enrolled(upstream, user_id, course_id).await? {
        return Ok(Enrolment::AlreadyEnrolled);
    }
    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        404 => Some(HttpError::not_found("Unknown agent or course.")),
        _ => None,
    };
    // POST: not retried.
    Call::write(Method::POST, format!("{FORMATIONS}{course_id}/"), &errors)
        .json(json!({ "user_id": user_id.parse::<i64>().unwrap_or_default() }))
        .send_empty(upstream)
        .await?;
    Ok(Enrolment::Enrolled)
}

/// Enrols the caller themselves in the course, a no-op when they already are (their progress is kept). Used by the
/// learner `start` route, for an administrator: the API gives no administrator access to the content of a course
/// they are not enrolled in.
pub(super) async fn enrol_caller(
    upstream: &Upstream,
    course_id: &str,
    user_id: i64,
) -> HttpResult<()> {
    enrol(upstream, course_id, &user_id.to_string())
        .await
        .map(|_| ())
}

/// `POST /elearning/admin/courses/{courseId}/learners`: enrols each agent, 5 at a time. The API answers the same 200
/// to an agent who was enrolled already, so each enrolment is read first. Per agent, an unknown account or any other
/// failure lands in `failed`; a refused session (401) or administrator (403) fails the whole request.
pub async fn enrol_learners(
    session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let course_id = course_id_param(&req)?;
    let body = parse(&ENROL_LEARNERS_BODY, body.0.as_ref(), RequestLocation::Body)?;
    ensure_admin(&req, &session).await?;

    let mut user_ids: Vec<String> = Vec::new();
    for id in body["userIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !user_ids.iter().any(|known| known == id) {
            user_ids.push(id.to_owned());
        }
    }
    let upstream = elearning(&req)?;
    // 404 unless the formation exists (its structure only).
    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        404 => Some(course_not_found(&course_id)),
        _ => None,
    };
    Call::get(format!("{FORMATIONS}{course_id}/"), &errors)
        .send_empty(&upstream)
        .await?;

    let outcomes: Vec<Enrolment> = stream::iter(user_ids.iter())
        .map(|user_id| {
            let upstream = &upstream;
            let course_id = &course_id;
            async move {
                match enrol(upstream, course_id, user_id).await {
                    Ok(outcome) => outcome,
                    Err(error) if matches!(error.status, 401 | 403) => Enrolment::Fatal(error),
                    Err(_) => Enrolment::Failed,
                }
            }
        })
        .buffered(DEFAULT_CONCURRENCY)
        .collect()
        .await;
    let (mut enrolled, mut already, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for (outcome, user_id) in outcomes.into_iter().zip(user_ids) {
        match outcome {
            Enrolment::Fatal(error) => return Err(error),
            Enrolment::Enrolled => enrolled.push(user_id),
            Enrolment::AlreadyEnrolled => already.push(user_id),
            Enrolment::Failed => failed.push(user_id),
        }
    }
    Ok(HttpResponse::Ok().json(json!({
        "courseId": course_id,
        "enrolled": enrolled,
        "alreadyEnrolled": already,
        "failed": failed,
    })))
}

/// `DELETE /elearning/admin/courses/{courseId}/learners/{userId}`: removes the enrolment and the progress.
pub async fn remove_learner(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let params = parse(
        &ADMIN_LEARNER_PARAMS,
        Some(&params_of(&req, &["courseId", "userId"])),
        RequestLocation::Params,
    )?;
    let (course_id, user_id) = (text(&params, "courseId"), text(&params, "userId"));
    ensure_admin(&req, &session).await?;

    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(forbidden()),
        404 => Some(
            HttpError::not_found("Enrolment not found.").details(vec![ErrorDetail::at(
                "params.userId",
                format!("Agent {user_id} is not enrolled in course {course_id}."),
            )]),
        ),
        _ => None,
    };
    Call::write(
        Method::DELETE,
        format!("/api/v1/admin/elearning/users/{user_id}/{course_id}/"),
        &errors,
    )
    .send_empty(&elearning(&req)?)
    .await?;
    Ok(HttpResponse::Ok()
        .json(json!({ "removed": true, "courseId": course_id, "userId": user_id })))
}
