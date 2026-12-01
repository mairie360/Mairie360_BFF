//! The task routes of `/projects/{projectId}`: creation, update, status, deletion, follow-up, comments, archive.

use actix_web::{HttpRequest, HttpResponse};
use futures_util::future::try_join3;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use serde_json::{json, Map, Value};

use super::access::{
    require_assignable_users, require_open_project_management, require_project_id,
    require_task_assignee_or_manager, require_task_management, require_task_params,
    require_task_view, ProjectMembers,
};
use super::api::{
    add_task_comment, caller_project_rights, create_task, delete_task, get_task_collaboration,
    get_task_with_members, list_archived_tasks, list_project_users, patch_task, Caller,
};
use super::context::ProjectUser;
use super::input::query_of;
use super::mapping::{pagination, task_dto_for, task_status_to_backend};
use super::param;
use super::schemas::{comment_body, page_query, task_body, task_status_body};
use super::writes::{
    fetch_project_bundle, status_id_to_backend, task_create_body, task_update_body, NewTask,
};
use crate::body::JsonBody;

const WRITE_STATUSES: &[u16] = &[400, 401, 403, 404, 409, 500, 502, 503];
const COLLABORATION_STATUSES: &[u16] = &[400, 401, 403, 404, 500, 502, 503];
const ARCHIVE_STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503];

fn task_params(req: &HttpRequest) -> HttpResult<(i64, i64)> {
    require_task_params(&param(req, "projectId"), &param(req, "taskId"))
}

/// `POST /projects/{projectId}/tasks`.
pub async fn create_task_route(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = task_body(body.0.as_ref(), false)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);

    let current = require_open_project_management(&caller, &user, project_id)
        .await?
        .bundle;
    let checked: Vec<String> = input
        .responsible_id
        .iter()
        .chain(input.assignee_ids.iter().flatten())
        .cloned()
        .collect();
    let member_ids = current.users.iter().map(|member| member.id).collect();
    require_assignable_users(&caller, &user, &checked, ProjectMembers::Known(member_ids)).await?;
    let task_id = create_task(&caller, project_id, task_create_body(&NewTask::of(&input))?).await?;

    let bundle = fetch_project_bundle(&caller, project_id).await?;
    let task = bundle
        .tasks
        .iter()
        .find(|task| task.id == task_id)
        .ok_or_else(|| HttpError::not_found("Task not found after creation"))?;
    Ok(HttpResponse::Created().json(task_dto_for(
        &user,
        task,
        &bundle.users,
        bundle.project.can_manage,
        false,
    )))
}

async fn answer_task(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    task_id: i64,
    can_manage: bool,
) -> HttpResult<HttpResponse> {
    let (task, users) = get_task_with_members(caller, project_id, task_id)
        .await?
        .ok_or_else(|| HttpError::not_found("Task not found after update"))?;
    Ok(HttpResponse::Ok().json(task_dto_for(user, &task, &users, can_manage, false)))
}

/// `PATCH /projects/{projectId}/tasks/{taskId}`: the fields sent.
pub async fn modify_task(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = task_body(body.0.as_ref(), true)?;
    let (project_id, task_id) = task_params(&req)?;
    let caller = Caller::of(&user, WRITE_STATUSES);

    let access = require_task_management(&caller, &user, project_id, task_id).await?;
    let checked: Vec<String> = input
        .responsible_id
        .iter()
        .filter(|id| !id.is_empty())
        .chain(input.assignee_ids.iter().flatten())
        .cloned()
        .collect();
    require_assignable_users(
        &caller,
        &user,
        &checked,
        ProjectMembers::Read(&caller, project_id),
    )
    .await?;
    let patch = task_update_body(&input)?;
    if !patch.is_empty() {
        patch_task(&caller, project_id, task_id, patch).await?;
    }
    answer_task(
        &caller,
        &user,
        project_id,
        task_id,
        access.project_can_manage,
    )
    .await
}

/// `PATCH /projects/{projectId}/tasks/{taskId}/status`: a status category or a status of the project.
pub async fn modify_task_status(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let (status, status_id) = task_status_body(body.0.as_ref())?;
    let (project_id, task_id) = task_params(&req)?;
    let caller = Caller::of(&user, WRITE_STATUSES);

    let access = require_task_assignee_or_manager(
        &caller,
        &user,
        project_id,
        task_id,
        "Only the assigned agent or a manager can change this status.",
    )
    .await?;
    let mut patch = Map::new();
    match status_id {
        Some(status_id) => {
            patch.insert("status_id".into(), json!(status_id_to_backend(&status_id)?));
        }
        None => {
            patch.insert(
                "status".into(),
                json!(task_status_to_backend(status.unwrap_or("todo"))),
            );
        }
    }
    patch_task(&caller, project_id, task_id, patch).await?;
    answer_task(
        &caller,
        &user,
        project_id,
        task_id,
        access.project_can_manage,
    )
    .await
}

/// `DELETE /projects/{projectId}/tasks/{taskId}`.
pub async fn delete_task_route(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (project_id, task_id) = task_params(&req)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_task_management(&caller, &user, project_id, task_id).await?;
    delete_task(&caller, project_id, task_id).await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `GET /projects/{projectId}/tasks/{taskId}/collaboration`: a page of the comments and of the history of a task.
pub async fn task_collaboration(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (project_id, task_id) = task_params(&req)?;
    let caller = Caller::of(&user, COLLABORATION_STATUSES);
    let (page, limit) = page_query(&query_of(&req), 100_000, 100)?;
    let (page, limit) = (page.unwrap_or(1), limit.unwrap_or(50));

    require_task_view(&caller, &user, project_id, task_id).await?;
    let mut collaboration =
        get_task_collaboration(&caller, project_id, task_id, page, limit).await?;
    let total = |key: &str| collaboration.get(key).cloned().unwrap_or(Value::Null);
    let (comments_total, history_total) = (total("comments_total"), total("history_total"));
    let largest = comments_total
        .as_f64()
        .unwrap_or(f64::NAN)
        .max(history_total.as_f64().unwrap_or(f64::NAN));
    #[allow(clippy::cast_precision_loss)]
    let has_next_page = ((page * limit) as f64) < largest;
    Ok(HttpResponse::Ok().json(json!({
        "comments": collaboration.remove("comments").unwrap_or(Value::Null),
        "history": collaboration.remove("history").unwrap_or(Value::Null),
        "pagination": {
            "page": page,
            "limit": limit,
            "commentsTotal": comments_total,
            "historyTotal": history_total,
            "hasNextPage": has_next_page,
        },
    })))
}

/// `POST /projects/{projectId}/tasks/{taskId}/comments`: Project API's answer as is.
pub async fn add_task_comment_route(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let (project_id, task_id) = task_params(&req)?;
    let message = comment_body(body.0.as_ref(), false)?;
    let caller = Caller::of(&user, WRITE_STATUSES);

    require_task_assignee_or_manager(
        &caller,
        &user,
        project_id,
        task_id,
        "You cannot comment on this task.",
    )
    .await?;
    let created = add_task_comment(&caller, project_id, task_id, &message).await?;
    Ok(HttpResponse::Created().json(created))
}

/// `GET /projects/{projectId}/archived-tasks`: a page of the archived tasks the caller may see.
pub async fn archived_tasks(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let (page, limit) = page_query(&query_of(&req), 100_000, 100)?;
    let (page, limit) = (page.unwrap_or(1), limit.unwrap_or(20));
    let caller = Caller::of(&user, ARCHIVE_STATUSES);

    let users = async {
        match list_project_users(&caller, project_id).await {
            Err(error) if error.status == 404 => Ok(Vec::new()),
            other => other,
        }
    };
    let (archived, users, rights) = try_join3(
        list_archived_tasks(&caller, project_id, limit, (page - 1) * limit),
        users,
        caller_project_rights(&caller, &user, project_id, true),
    )
    .await?;
    let archived =
        archived.ok_or_else(|| HttpError::not_found("Project not found or not visible."))?;
    let tasks: Vec<Value> = archived
        .tasks
        .iter()
        .map(|task| task_dto_for(&user, task, &users, rights.can_manage, rights.closed))
        .filter(|task| task["permissions"]["canView"] == true)
        .collect();
    Ok(HttpResponse::Ok().json(json!({
        "tasks": tasks,
        "pagination": pagination(archived.total, page, limit),
    })))
}
