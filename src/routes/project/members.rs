//! The members, milestones and activity of a project.

use actix_web::{HttpRequest, HttpResponse};
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use serde_json::{json, Map, Value};

use super::access::{
    require_assignable_users, require_open_project_management, require_project_id,
    require_project_view, ProjectMembers,
};
use super::api::{
    add_project_comment, add_project_member, create_project_milestone, delete_project_milestone,
    list_project_activity, list_project_milestones, remove_project_member,
    update_project_member_role, update_project_milestone, Caller,
};
use super::context::ProjectUser;
use super::input::{prefixed_id, query_of};
use super::mapping::{activity_item, milestone, pagination, project_member};
use super::param;
use super::schemas::{
    add_member_body, comment_body, member_params, milestone_body, page_query, update_member_body,
};
use super::writes::fetch_project_bundle;
use crate::body::JsonBody;

const READ_STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503];
const WRITE_STATUSES: &[u16] = &[400, 401, 403, 404, 409, 500, 502, 503];
const COMMENT_STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503, 409];

async fn answer_members(
    caller: &Caller,
    project_id: i64,
    created: bool,
) -> HttpResult<HttpResponse> {
    let bundle = fetch_project_bundle(caller, project_id).await?;
    let members: Vec<Value> = bundle
        .users
        .iter()
        .map(|user| project_member(user, &bundle.tasks))
        .collect();
    let body = json!({ "members": members });
    Ok(if created {
        HttpResponse::Created().json(body)
    } else {
        HttpResponse::Ok().json(body)
    })
}

/// The id of a `user-<id>` already checked by its schema (1 to 15 digits).
fn member_id(public_id: &str) -> i64 {
    prefixed_id("user", public_id).unwrap_or_default()
}

/// `POST /projects/{projectId}/members`: adds an agent the caller may assign.
pub async fn add_member(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let (user_id, role) = add_member_body(body.0.as_ref())?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    require_assignable_users(
        &caller,
        &user,
        std::slice::from_ref(&user_id),
        ProjectMembers::None,
    )
    .await?;
    add_project_member(&caller, project_id, member_id(&user_id), role).await?;
    answer_members(&caller, project_id, true).await
}

/// `PATCH /projects/{projectId}/members/{userId}`: changes the role of a member.
pub async fn update_member(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let user_id = param(&req, "userId");
    member_params(&user_id)?;
    let role = update_member_body(body.0.as_ref())?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    update_project_member_role(&caller, project_id, member_id(&user_id), role).await?;
    answer_members(&caller, project_id, false).await
}

/// `DELETE /projects/{projectId}/members/{userId}`.
pub async fn remove_member(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let user_id = param(&req, "userId");
    member_params(&user_id)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    remove_project_member(&caller, project_id, member_id(&user_id), &[]).await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `project-<id>` then `milestone-<id>` of the path.
fn milestone_params(req: &HttpRequest) -> HttpResult<(i64, i64)> {
    let project_id = require_project_id(&param(req, "projectId"))?;
    let milestone_id = prefixed_id("milestone", &param(req, "milestoneId")).ok_or_else(|| {
        validation_error(
            RequestLocation::Params,
            &[ValidationIssue::new(
                "milestoneId",
                "milestoneId must be a milestone-<id> identifier",
            )],
        )
    })?;
    Ok((project_id, milestone_id))
}

/// `GET /projects/{projectId}/milestones`: a page of the milestones.
pub async fn list_milestones(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (page, limit) = page_query(&query_of(&req), 10_000, 500)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, READ_STATUSES);
    let (page, limit) = (page.unwrap_or(1), limit.unwrap_or(100));
    require_project_view(&caller, &user, project_id).await?;
    let result = list_project_milestones(&caller, project_id, limit, (page - 1) * limit).await?;
    Ok(HttpResponse::Ok().json(json!({
        "milestones": result.milestones.iter().map(milestone).collect::<Vec<_>>(),
        "pagination": pagination(result.total, page, limit),
    })))
}

fn milestone_to_api(
    title: Option<&String>,
    due_date: Option<&String>,
    reached: Option<bool>,
) -> Value {
    let mut body = Map::new();
    if let Some(title) = title {
        body.insert("title".into(), json!(title));
    }
    if let Some(due_date) = due_date {
        body.insert("due_date".into(), json!(due_date));
    }
    if let Some(reached) = reached {
        body.insert("reached".into(), json!(reached));
    }
    Value::Object(body)
}

/// `POST /projects/{projectId}/milestones`.
pub async fn create_milestone(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = milestone_body(body.0.as_ref(), false)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    let created = create_project_milestone(
        &caller,
        project_id,
        milestone_to_api(input.title.as_ref(), input.due_date.as_ref(), input.reached),
    )
    .await?;
    Ok(HttpResponse::Created().json(milestone(&created)))
}

/// `PATCH /projects/{projectId}/milestones/{milestoneId}`: the fields sent.
pub async fn update_milestone(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = milestone_body(body.0.as_ref(), true)?;
    let (project_id, milestone_id) = milestone_params(&req)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    let updated = update_project_milestone(
        &caller,
        project_id,
        milestone_id,
        milestone_to_api(input.title.as_ref(), input.due_date.as_ref(), input.reached),
    )
    .await?;
    Ok(HttpResponse::Ok().json(milestone(&updated)))
}

/// `DELETE /projects/{projectId}/milestones/{milestoneId}`.
pub async fn delete_milestone(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (project_id, milestone_id) = milestone_params(&req)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    delete_project_milestone(&caller, project_id, milestone_id).await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `GET /projects/{projectId}/activity`: a page of the comments and task history of a project.
pub async fn activity(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (page, limit) = page_query(&query_of(&req), 10_000, 500)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, READ_STATUSES);
    let (page, limit) = (page.unwrap_or(1), limit.unwrap_or(50));
    let result = list_project_activity(&caller, project_id, limit, (page - 1) * limit).await?;
    Ok(HttpResponse::Ok().json(json!({
        "items": result.items.iter().map(activity_item).collect::<Vec<_>>(),
        "pagination": pagination(result.total, page, limit),
    })))
}

/// `POST /projects/{projectId}/comments`: a comment signed by the caller.
pub async fn add_project_comment_route(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let message = comment_body(body.0.as_ref(), true)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, COMMENT_STATUSES);
    let created = add_project_comment(&caller, project_id, &message).await?;
    Ok(HttpResponse::Created().json(activity_item(&created)))
}
