//! Learner routes: catalogue, profile, progress, rating, training time, attestations and stored files.

use actix_web::http::header;
use actix_web::{HttpRequest, HttpResponse};
use futures_util::future::try_join;
use mairie360_bffs_lib::upstream::UpstreamError;
use mairie360_bffs_lib::validation::RequestLocation;
use mairie360_bffs_lib::{ErrorDetail, HttpError, HttpResult, Session};
use reqwest::Method;
use serde_json::{json, Value};

use super::admin;
use super::js;
use super::schemas::{
    CATALOG_QUERY, CHAPTER_CONTENT_PARAMS, COMPLETE_CONTENT_BODY, COURSE_CONTENT_PARAMS,
    COURSE_ID_PARAMS, SUBMIT_RATING_BODY, SUBMIT_REVIEW_BODY, YEAR_QUERY,
};
use super::shape::{
    catalog_response, chapters_of, course_progress, footer, next_content_id, rating_label,
    to_course, training_time,
};
use super::upstream::{
    array_of, authenticated_user, course_not_found, elearning, invalid_answer, is_caller_admin,
    pdf, plain, Call, PdfFile, Special,
};
use super::validate::{integer, params_of, parse, query_of, text};
use crate::body::JsonBody;

/// Courses the caller is enrolled in, with their chapters, contents and progress, in one E-learning call whatever
/// their number (`GET /api/v1/formations/catalog/`).
async fn load_courses(req: &HttpRequest) -> HttpResult<Vec<Value>> {
    let upstream = elearning(req)?;
    let body = Call::get("/api/v1/formations/catalog/".into(), &plain)
        .send(&upstream)
        .await?;
    array_of(&body, "formations")?
        .iter()
        .map(|formation| {
            let modules = array_of(formation, "modules")?;
            to_course(formation.as_object().ok_or_else(invalid_answer)?, modules)
        })
        .collect()
}

/// One course of the caller; 404 when it does not exist or the caller is not enrolled in it.
async fn load_course(req: &HttpRequest, course_id: &str) -> HttpResult<Value> {
    load_courses(req)
        .await?
        .into_iter()
        .find(|course| course["id"] == course_id)
        .ok_or_else(|| course_not_found(course_id))
}

/// `GET /elearning/catalog`.
pub async fn catalog(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let query = parse(
        &CATALOG_QUERY,
        Some(&query_of(&req)),
        RequestLocation::Query,
    )?;
    // Independent reads: the Core profile and the courses start together.
    let (user, courses) = try_join(authenticated_user(&req, &session), load_courses(&req)).await?;
    Ok(HttpResponse::Ok().json(catalog_response(&query, user, courses)))
}

/// `GET /elearning/profile`: read-only, a user edits their own profile in Settings.
pub async fn profile(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let user = authenticated_user(&req, &session).await?;
    Ok(HttpResponse::Ok().json(json!({ "user": user, "footer": footer() })))
}

fn not_found_at(path: &str, message: &str, detail: String) -> HttpError {
    HttpError::not_found(message).details(vec![ErrorDetail::at(path, detail)])
}

/// `POST /elearning/courses/{courseId}/contents/{contentId}/complete`: completes (or, with `completed: false`,
/// un-completes) the chapter (E-learning API module) holding the content, then reads the course again.
pub async fn complete_content(
    _session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_CONTENT_PARAMS,
        Some(&params_of(&req, &["courseId", "contentId"])),
        RequestLocation::Params,
    )?;
    let body = parse(
        &COMPLETE_CONTENT_BODY,
        body.0.as_ref(),
        RequestLocation::Body,
    )?;
    let (course_id, content_id, chapter_id) = (
        text(&params, "courseId"),
        text(&params, "contentId"),
        text(&body, "chapterId"),
    );
    // No profile read: the session was verified and the E-learning API checks it again.
    // `completed: false` un-completes the chapter (only that one, the following chapters keep their state).
    let completed = body["completed"] == Value::Bool(true);

    let upstream = elearning(&req)?;
    let module_path = format!("/api/v1/formations/{course_id}/{chapter_id}/");
    // 403: not enrolled in the course; 404: the chapter is not a module of this course.
    let module_errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(course_not_found(course_id)),
        404 => Some(not_found_at(
            "body.chapterId",
            "Chapter not found.",
            format!("No chapter {chapter_id} in course {course_id}."),
        )),
        _ => None,
    };
    let module = Call::get(module_path.clone(), &module_errors)
        .send(&upstream)
        .await?;
    if !array_of(&module, "files")?
        .iter()
        .any(|file| js::string(file.get("id")) == content_id)
    {
        return Err(not_found_at(
            "params.contentId",
            "Content not found.",
            format!("No content {content_id} in chapter {chapter_id}."),
        ));
    }

    // PATCH: not retried.
    // 409 (MAIR-1405): the E-learning API completes a chapter only once the previous ones are completed.
    let not_enrolled = |status: u16, _: &UpstreamError| match status {
        403 | 404 => Some(course_not_found(course_id)),
        409 => Some(
            HttpError::with_message(409, "Complete the previous chapters first.").details(vec![
                ErrorDetail::at(
                    "body.chapterId",
                    format!("The chapters before {chapter_id} are not completed."),
                ),
            ]),
        ),
        _ => None,
    };
    Call::write(Method::PATCH, module_path, &not_enrolled)
        .json(json!({ "completed": completed }))
        .send_empty(&upstream)
        .await?;

    let course = load_course(&req, course_id).await?;
    let chapters = chapters_of(&course);
    let chapter = chapters.iter().find(|chapter| chapter["id"] == chapter_id);
    let content = chapter
        .and_then(|chapter| chapter.get("contents"))
        .and_then(Value::as_array)
        .and_then(|contents| contents.iter().find(|content| content["id"] == content_id));
    // The module was found a moment ago: missing now means the course changed under the request.
    let (Some(chapter), Some(content)) = (chapter.cloned(), content.cloned()) else {
        return Err(invalid_answer());
    };
    let progress = course_progress(&chapters);
    Ok(HttpResponse::Ok().json(json!({
        "completedRequiredContents": progress.completed_required_contents,
        "totalRequiredContents": progress.total_required_contents,
        "completedChapters": progress.completed_chapters,
        "totalChapters": progress.total_chapters,
        "progress": js::number(progress.progress),
        "completed": progress.completed,
        "chapters": chapters,
        "chapter": chapter,
        "content": content,
    })))
}

/// `POST /elearning/courses/{courseId}/rating`: rates a course the caller completed.
pub async fn rate(_session: Session, req: HttpRequest, body: JsonBody) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(&req, &["courseId"])),
        RequestLocation::Params,
    )?;
    let body = parse(&SUBMIT_RATING_BODY, body.0.as_ref(), RequestLocation::Body)?;
    let course_id = text(&params, "courseId");

    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| match status {
        409 => Some(HttpError::with_message(
            409,
            "The course must be completed before it is rated.",
        )),
        403 | 404 => Some(course_not_found(course_id)),
        _ => None,
    };
    // POST: not retried.
    let answer = Call::write(
        Method::POST,
        format!("/api/v1/formations/{course_id}/rating/"),
        &errors,
    )
    .json(json!({ "rating": body["rating"] }))
    .send(&upstream)
    .await?;
    let number = |key: &str| answer.get(key).filter(|value| value.is_number());
    let (Some(average), Some(count), Some(mine)) = (
        number("rating_average"),
        number("rating_count"),
        number("my_rating"),
    ) else {
        return Err(invalid_answer());
    };
    Ok(HttpResponse::Ok().json(json!({
        "rating": average,
        "ratingCount": count,
        "ratingLabel": rating_label(average.as_f64().unwrap_or_default(), count),
        "myRating": mine,
        "ratingDistribution": {},
        "submitted": true,
    })))
}

/// Review of the API shaped for the fronts: `id` is a string, the date is `updatedAt`.
fn review_of(review: &Value) -> HttpResult<Value> {
    let (Some(id), Some(author), Some(rating), Some(comment), Some(updated_at)) = (
        review.get("id").and_then(Value::as_u64),
        review.get("author").and_then(Value::as_str),
        review.get("rating").filter(|value| value.is_number()),
        review.get("comment").and_then(Value::as_str),
        review.get("updated_at").and_then(Value::as_str),
    ) else {
        return Err(invalid_answer());
    };
    Ok(json!({
        "id": id.to_string(),
        "author": author,
        "rating": rating,
        "comment": comment,
        "updatedAt": updated_at,
    }))
}

fn comment_issue() -> HttpError {
    HttpError::bad_request("Invalid review.").details(vec![ErrorDetail::at(
        "body.comment",
        "The comment holds characters that are not accepted.",
    )])
}

/// `GET /elearning/courses/{courseId}/reviews`: the written reviews of a course the caller is enrolled in.
pub async fn reviews(_session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(&req, &["courseId"])),
        RequestLocation::Params,
    )?;
    let course_id = text(&params, "courseId");
    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| match status {
        403 | 404 => Some(course_not_found(course_id)),
        _ => None,
    };
    let answer = Call::get(format!("/api/v1/formations/{course_id}/reviews/"), &errors)
        .send(&upstream)
        .await?;
    let reviews = array_of(&answer, "reviews")?
        .iter()
        .map(review_of)
        .collect::<HttpResult<Vec<_>>>()?;
    Ok(HttpResponse::Ok().json(json!({ "reviews": reviews })))
}

/// `POST /elearning/courses/{courseId}/reviews`: publishes the written review of a course the caller completed.
pub async fn review(
    _session: Session,
    req: HttpRequest,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(&req, &["courseId"])),
        RequestLocation::Params,
    )?;
    let body = parse(&SUBMIT_REVIEW_BODY, body.0.as_ref(), RequestLocation::Body)?;
    let course_id = text(&params, "courseId");

    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| match status {
        // The API also refuses control and invisible characters, which `SUBMIT_REVIEW_BODY` lets through.
        400 => Some(comment_issue()),
        409 => Some(HttpError::with_message(
            409,
            "The course must be completed before it is reviewed.",
        )),
        403 | 404 => Some(course_not_found(course_id)),
        _ => None,
    };
    // POST: not retried.
    let answer = Call::write(
        Method::POST,
        format!("/api/v1/formations/{course_id}/reviews/"),
        &errors,
    )
    .json(json!({ "rating": body["rating"], "comment": body["comment"] }))
    .send(&upstream)
    .await?;
    Ok(HttpResponse::Ok().json(review_of(&answer)?))
}

/// `POST /elearning/courses/{courseId}/start`: the course, the next content to open and the course URL. The body is
/// ignored. Nothing is written for an agent (only an administrator enrols an agent); an administrator is enrolled in
/// the course, if they are not yet, because the API refuses the content of a course to anyone who is not enrolled.
pub async fn start(session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(&req, &["courseId"])),
        RequestLocation::Params,
    )?;
    let course_id = text(&params, "courseId");
    let course = load_course(&req, course_id).await?;
    if is_caller_admin(&req, &session).await? {
        admin::enrol_caller(&elearning(&req)?, course_id, session.user_id).await?;
    }
    let mut answer = serde_json::Map::new();
    if let Some(next) = next_content_id(&course) {
        answer.insert("nextContentId".into(), next);
    }
    answer.insert(
        "redirectUrl".into(),
        format!("/courses/{}", js::string(course.get("id"))).into(),
    );
    answer.insert("course".into(), course);
    Ok(HttpResponse::Ok().json(answer))
}

fn year_issue() -> HttpError {
    HttpError::bad_request("Invalid year.").details(vec![ErrorDetail::at(
        "query.year",
        "Expected a year from 2000 to 2100.",
    )])
}

fn year_query(query: &Value) -> Vec<(&'static str, String)> {
    integer(query, "year")
        .map(|year| vec![("year", year.to_string())])
        .unwrap_or_default()
}

/// `GET /elearning/training-time`.
pub async fn training(_session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let query = parse(&YEAR_QUERY, Some(&query_of(&req)), RequestLocation::Query)?;
    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| (status == 400).then(year_issue);
    let summary = Call::get("/api/v1/formations/summary/".into(), &errors)
        .query(year_query(&query))
        .send(&upstream)
        .await?;
    let numbers = [
        "year",
        "annual_goal_minutes",
        "time_spent_seconds",
        "completed_count",
    ];
    let Some(map) = summary.as_object().filter(|map| {
        numbers
            .iter()
            .all(|key| map.get(*key).is_some_and(Value::is_number))
    }) else {
        return Err(invalid_answer());
    };
    let formations = array_of(&summary, "formations")?;
    Ok(HttpResponse::Ok().json(training_time(map, formations)?))
}

/// A PDF of the E-learning API as it is, with its file name (or `fallback_name`).
fn send_pdf(file: PdfFile, fallback_name: &str) -> HttpResponse {
    HttpResponse::Ok()
        .content_type("application/pdf")
        .insert_header((
            header::CONTENT_DISPOSITION,
            file.disposition
                .unwrap_or_else(|| format!("attachment; filename=\"{fallback_name}\"")),
        ))
        .body(file.content)
}

/// `GET /elearning/courses/{courseId}/certificate`.
pub async fn certificate(_session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let params = parse(
        &COURSE_ID_PARAMS,
        Some(&params_of(&req, &["courseId"])),
        RequestLocation::Params,
    )?;
    let course_id = text(&params, "courseId");
    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| match status {
        409 => Some(HttpError::with_message(
            409,
            "The course is not completed yet.",
        )),
        403 | 404 => Some(course_not_found(course_id)),
        _ => None,
    };
    let file = pdf(
        &upstream,
        &format!("/api/v1/formations/{course_id}/certificate/"),
        &[],
        &errors,
    )
    .await?;
    Ok(send_pdf(file, &format!("attestation-{course_id}.pdf")))
}

/// `GET /elearning/certificates`.
pub async fn certificates(_session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let query = parse(&YEAR_QUERY, Some(&query_of(&req)), RequestLocation::Query)?;
    let upstream = elearning(&req)?;
    let errors: Special<'_> = &|status, _| match status {
        404 => Some(HttpError::not_found(
            "No course completed during this year.",
        )),
        400 => Some(year_issue()),
        _ => None,
    };
    let file = pdf(
        &upstream,
        "/api/v1/formations/certificates/",
        &year_query(&query),
        errors,
    )
    .await?;
    let year = integer(&query, "year")
        .unwrap_or_else(|| i64::from(chrono::Datelike::year(&chrono::Utc::now())));
    Ok(send_pdf(file, &format!("attestations-{year}.pdf")))
}

/// `GET /elearning/courses/{courseId}/chapters/{chapterId}/contents/{contentId}/file`: signed URL of a stored file.
pub async fn content_file(_session: Session, req: HttpRequest) -> HttpResult<HttpResponse> {
    let params = parse(
        &CHAPTER_CONTENT_PARAMS,
        Some(&params_of(&req, &["courseId", "chapterId", "contentId"])),
        RequestLocation::Params,
    )?;
    let (course_id, chapter_id, content_id) = (
        text(&params, "courseId"),
        text(&params, "chapterId"),
        text(&params, "contentId"),
    );
    let upstream = elearning(&req)?;
    let errors = |status: u16, _: &UpstreamError| match status {
        403 => Some(course_not_found(course_id)),
        404 => Some(not_found_at(
            "params.contentId",
            "File not found.",
            format!("No stored file {content_id} in chapter {chapter_id}."),
        )),
        _ => None,
    };
    let body = Call::get(
        format!("/api/v1/formations/{course_id}/{chapter_id}/{content_id}/"),
        &errors,
    )
    .send(&upstream)
    .await?;
    match body.get("url") {
        Some(Value::String(url)) if !url.is_empty() && body.is_object() => {
            Ok(HttpResponse::Ok().json(json!({ "url": url })))
        }
        _ => Err(invalid_answer()),
    }
}
