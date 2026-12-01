//! The statuses of a project, the project templates and the groups a project may be linked to.

use actix_web::{HttpRequest, HttpResponse};
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use serde_json::{json, Map, Value};

use super::access::{
    require_open_project_management, require_project_id, require_project_view, require_status_id,
    require_template_id, require_template_management,
};
use super::api::{
    create_project_status, create_template, delete_project_status, delete_template, get_template,
    list_project_groups, list_project_statuses, list_projects_without_group_views, list_templates,
    update_project_status, update_template, Caller,
};
use super::context::ProjectUser;
use super::input::{prefixed_id, query_of};
use super::mapping::{category_to_backend, project_task_status, project_template};
use super::param;
use super::schemas::{move_to_query, status_body, template_body, StatusInput};
use crate::body::JsonBody;

const READ_STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503];
const WRITE_STATUSES: &[u16] = &[400, 401, 403, 404, 409, 500, 502, 503];
const GROUPS_STATUSES: &[u16] = &[401, 500, 502, 503];
const WITHOUT_GROUP_STATUSES: &[u16] = &[401, 403, 500, 502, 503];

async fn answer_statuses(
    caller: &Caller,
    project_id: i64,
    created: bool,
) -> HttpResult<HttpResponse> {
    let statuses: Vec<Value> = list_project_statuses(caller, project_id)
        .await?
        .iter()
        .map(project_task_status)
        .collect();
    let body = json!({ "statuses": statuses });
    Ok(if created {
        HttpResponse::Created().json(body)
    } else {
        HttpResponse::Ok().json(body)
    })
}

/// A status of a body as Project API takes it: the fields sent only.
fn status_to_api(status: &StatusInput, with_position: bool) -> Value {
    let mut body = Map::new();
    if let Some(name) = &status.name {
        body.insert("name".into(), json!(name));
    }
    if let Some(color) = &status.color {
        body.insert("color".into(), json!(color));
    }
    if let Some(category) = status.category {
        body.insert("category".into(), json!(category_to_backend(category)));
    }
    if with_position {
        if let Some(position) = status.position {
            body.insert("position".into(), json!(position));
        }
    }
    Value::Object(body)
}

/// `GET /projects/{projectId}/statuses`.
pub async fn list_statuses(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, READ_STATUSES);
    require_project_view(&caller, &user, project_id).await?;
    answer_statuses(&caller, project_id, false).await
}

/// `POST /projects/{projectId}/statuses`: answers every status of the project.
pub async fn create_status(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = status_body(body.0.as_ref(), false)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    create_project_status(&caller, project_id, status_to_api(&input, true)).await?;
    answer_statuses(&caller, project_id, true).await
}

/// `PATCH /projects/{projectId}/statuses/{statusId}`.
pub async fn update_status(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = status_body(body.0.as_ref(), true)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let status_id = require_status_id(&param(&req, "statusId"))?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    update_project_status(&caller, project_id, status_id, status_to_api(&input, true)).await?;
    answer_statuses(&caller, project_id, false).await
}

/// `DELETE /projects/{projectId}/statuses/{statusId}`: its tasks move to `moveTo`.
pub async fn delete_status(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let move_to = move_to_query(&query_of(&req))?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let status_id = require_status_id(&param(&req, "statusId"))?;
    let move_to = match move_to {
        None => None,
        Some(move_to) => Some(prefixed_id("status", &move_to).ok_or_else(|| {
            HttpError::bad_request("moveTo must be a status-<id> of the project")
        })?),
    };
    let caller = Caller::of(&user, WRITE_STATUSES);
    require_open_project_management(&caller, &user, project_id).await?;
    delete_project_status(&caller, project_id, status_id, move_to).await?;
    answer_statuses(&caller, project_id, false).await
}

/// `GET /project-templates`.
pub async fn templates(user: ProjectUser) -> HttpResult<HttpResponse> {
    let caller = Caller::of(&user, READ_STATUSES);
    let templates: Vec<Value> = list_templates(&caller)
        .await?
        .iter()
        .map(project_template)
        .collect();
    Ok(HttpResponse::Ok().json(json!({ "templates": templates })))
}

fn template_to_api(
    name: Option<&String>,
    description: Option<Value>,
    statuses: Option<&Vec<StatusInput>>,
) -> Map<String, Value> {
    let mut body = Map::new();
    if let Some(name) = name {
        body.insert("name".into(), json!(name));
    }
    if let Some(description) = description {
        body.insert("description".into(), description);
    }
    if let Some(statuses) = statuses {
        body.insert(
            "statuses".into(),
            statuses
                .iter()
                .map(|status| status_to_api(status, false))
                .collect(),
        );
    }
    body
}

/// `POST /project-templates` (Admin, Responsable): answers the template as re-read.
pub async fn create_template_route(user: ProjectUser, body: JsonBody) -> HttpResult<HttpResponse> {
    let input = template_body(body.0.as_ref(), false)?;
    require_template_management(&user)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    let mut created = template_to_api(
        input.name.as_ref(),
        Some(json!(input.description)),
        input.statuses.as_ref(),
    );
    created.insert("custom_fields".into(), json!([]));
    let template_id = create_template(&caller, Value::Object(created)).await?;
    let template = get_template(&caller, template_id).await?;
    Ok(HttpResponse::Created().json(project_template(&template)))
}

/// `PATCH /project-templates/{templateId}` (Admin, Responsable): the fields sent.
pub async fn update_template_route(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = template_body(body.0.as_ref(), true)?;
    let template_id = require_template_id(&param(&req, "templateId"))?;
    require_template_management(&user)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    let changes = template_to_api(
        input.name.as_ref(),
        input
            .description
            .as_ref()
            .map(|description| json!(description)),
        input.statuses.as_ref(),
    );
    update_template(&caller, template_id, Value::Object(changes)).await?;
    let template = get_template(&caller, template_id).await?;
    Ok(HttpResponse::Ok().json(project_template(&template)))
}

/// `DELETE /project-templates/{templateId}` (Admin, Responsable).
pub async fn delete_template_route(
    req: HttpRequest,
    user: ProjectUser,
) -> HttpResult<HttpResponse> {
    let template_id = require_template_id(&param(&req, "templateId"))?;
    require_template_management(&user)?;
    let caller = Caller::of(&user, WRITE_STATUSES);
    delete_template(&caller, template_id).await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `GET /project-groups`: the groups the caller may link to a project.
pub async fn groups(user: ProjectUser) -> HttpResult<HttpResponse> {
    let caller = Caller::of(&user, GROUPS_STATUSES);
    let groups: Vec<Value> = list_project_groups(&caller)
        .await?
        .iter()
        .map(|group| json!({ "id": format!("group-{}", group.id), "name": group.name }))
        .collect();
    Ok(HttpResponse::Ok().json(json!({ "groups": groups })))
}

/// The projects linked to no group, as the BFF returns them (Project API answers 403 to the roles other than Admin
/// and Maire). Also read in process by the administration.
///
/// # Errors
/// The failure of the read.
pub async fn list_projects_without_group(caller: &Caller) -> HttpResult<Vec<Value>> {
    Ok(list_projects_without_group_views(caller)
        .await?
        .iter()
        .map(|project| {
            json!({ "id": format!("project-{}", project.id), "title": project.name, "createdAt": project.created_at })
        })
        .collect())
}

/// `GET /project-groups/projects-without-group`.
pub async fn projects_without_group(user: ProjectUser) -> HttpResult<HttpResponse> {
    let caller = Caller::of(&user, WITHOUT_GROUP_STATUSES);
    Ok(HttpResponse::Ok().json(json!({ "projects": list_projects_without_group(&caller).await? })))
}
