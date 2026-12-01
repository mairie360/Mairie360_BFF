//! `/projects-page` and the project routes of `/projects`: detail, creation, update, deletion, duplication, closing,
//! bulk deletion.

use actix_web::{HttpRequest, HttpResponse};
use futures_util::future::join3;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use serde_json::{json, Map, Value};

use super::access::{
    project_closed_error, require_assignable_users, require_manager_role, require_project_id,
    require_project_management, require_project_view, ProjectMembers,
};
use super::api::{
    bulk_delete_projects, create_project, create_task, delete_project, get_project_bundle,
    is_project_closed, list_assignable_users, list_project_groups, list_projects_page,
    set_project_closed, update_project_record, Caller,
};
use super::context::ProjectUser;
use super::dates::{js_date_to_iso, now_iso};
use super::input::{js_trim, prefixed_id, query_of};
use super::mapping::{
    collect_members, kanban_columns, map_priority, map_task_status, pagination, pick_responsible,
    priority_to_backend, project_answer, project_list_item, project_permissions,
    project_status_to_backend, summary_from_counts, task_dto_for,
};
use super::param;
use super::schemas::{
    bulk_delete_body, close_body, project_body, projects_page_query, Field, ProjectInput,
};
use super::writes::{
    add_project_users, fetch_project_bundle, group_id_of, project_create_body, responsible_id_of,
    sync_project_users, task_create_body, with_created_project_rollback, NewTask,
};
use crate::body::JsonBody;

const PAGE_STATUSES: &[u16] = &[400, 401, 500, 502, 503];
const DETAIL_STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503];
const MANAGE_STATUSES: &[u16] = &[400, 401, 403, 404, 500, 502, 503];
const UPDATE_STATUSES: &[u16] = &[400, 401, 403, 404, 409, 500, 502, 503];

fn is_unauthorized(error: &HttpError) -> bool {
    error.status == 401
}

/// `GET /projects-page`: the projects, the filters, the options and the Kanban data of the page.
pub async fn projects_page(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let query = projects_page_query(&query_of(&req))?;
    let caller = Caller::of(&user, PAGE_STATUSES);
    let page = query.page.unwrap_or(1);
    let limit = query.limit.unwrap_or(10);

    let mut params: Vec<(&'static str, String)> = vec![
        ("limit", limit.to_string()),
        ("offset", ((page - 1) * limit).to_string()),
    ];
    if let Some(search) = query
        .q
        .as_deref()
        .map(js_trim)
        .filter(|search| !search.is_empty())
    {
        params.push(("search", search.to_owned()));
    }
    if let Some(status) = query.status.filter(|status| *status != "all") {
        params.push(("status", project_status_to_backend(status).to_owned()));
    }
    if let Some(priority) = query.priority.filter(|priority| *priority != "all") {
        params.push(("priority", priority_to_backend(priority).to_owned()));
    }
    for (key, value) in [
        ("due_before", &query.due_before),
        ("due_after", &query.due_after),
    ] {
        if let Some(iso) = value
            .as_deref()
            .filter(|date| !date.is_empty())
            .and_then(js_date_to_iso)
        {
            params.push((key, iso));
        }
    }

    // The caller's name: a rejected session (401) fails the page, any other failure only leaves the name out.
    let shell_user = async {
        match user.profile().await {
            Ok(profile) => Ok(Some(
                json!({ "id": format!("user-{}", user.id), "name": profile.name }),
            )),
            Err(error) if is_unauthorized(&error) => Err(error),
            Err(_) => Ok(None),
        }
    };
    let assignable = async {
        if !user.is_global() {
            match user.profile().await {
                Err(error) if is_unauthorized(&error) => return Err(error),
                Err(_) => return Ok(Vec::new()),
                Ok(_) => {}
            }
        }
        list_assignable_users(&caller, &user).await
    };
    let (me, result, assignable) =
        join3(shell_user, list_projects_page(&caller, params), assignable).await;
    let me = me?;
    let (result, assignable) = (result?, assignable?);

    let projects: Vec<Value> = result
        .projects
        .iter()
        .map(|project| {
            project_list_item(
                project,
                project_permissions(
                    &user,
                    true,
                    project.can_manage,
                    is_project_closed(&project.status),
                ),
            )
        })
        .collect();
    let (summary, by_status) = summary_from_counts(&result);
    let members = collect_members(
        &assignable
            .into_iter()
            .map(|entry| (entry.id, entry.name))
            .collect::<Vec<_>>(),
    );
    let manages = user.can_manage_projects();
    let mut access = json!({
        "role": user.role,
        "scope": if user.is_global() { "all" } else if user.role == "Responsable" { "team" } else { "assigned" },
        "canCreateProject": manages,
        "canManageProjects": manages,
        "canManageTasks": manages,
        "canUpdateAssignedTaskStatus": true,
        "canCommentTasks": true,
    });
    if let Some(me) = me {
        access["user"] = me;
    }
    Ok(HttpResponse::Ok().json(json!({
        "access": access,
        "page": {
            "title": "Projets",
            "subtitle": "Vue consolidée des projets",
            "defaultView": query.view.unwrap_or("kanban"),
            "views": [
                { "value": "kanban", "label": "Kanban" },
                { "value": "grid", "label": "Grille" },
                { "value": "table", "label": "Tableau" },
            ],
        },
        "filters": {
            "search": query.q,
            "status": query.status.unwrap_or("all"),
            "priority": query.priority.unwrap_or("all"),
            "statuses": [
                { "label": "Toutes", "value": "all" },
                { "label": "À faire", "value": "todo" },
                { "label": "En cours", "value": "in-progress" },
                { "label": "En revue", "value": "review" },
                { "label": "En pause", "value": "on-hold" },
                { "label": "Terminées", "value": "done" },
            ],
            "priorities": [
                { "label": "Toutes", "value": "all" },
                { "label": "Haute", "value": "high" },
                { "label": "Moyenne", "value": "medium" },
                { "label": "Basse", "value": "low" },
            ],
        },
        "options": { "members": members, "labels": [] },
        "summary": summary,
        "kanban": { "columns": kanban_columns(&projects, &by_status) },
        "projects": projects,
        "pagination": pagination(result.total, page, limit),
    })))
}

/// `GET /projects/{projectId}`: the project and the tasks the caller may see.
pub async fn project_details(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, DETAIL_STATUSES);
    let access = require_project_view(&caller, &user, project_id).await?;
    let bundle = &access.bundle;
    let task_items: Vec<Value> = bundle
        .tasks
        .iter()
        .map(|task| {
            task_dto_for(
                &user,
                task,
                &bundle.users,
                bundle.project.can_manage,
                access.closed,
            )
        })
        .filter(|task| task["permissions"]["canView"] == true)
        .collect();
    Ok(HttpResponse::Ok().json(json!({
        "project": super::mapping::project_detail_for(&user, bundle),
        "taskItems": task_items,
    })))
}

fn non_empty_ids(responsible: Option<&String>, assignees: Option<&Vec<String>>) -> Vec<String> {
    responsible
        .into_iter()
        .chain(assignees.into_iter().flatten())
        .filter(|id| !id.is_empty())
        .cloned()
        .collect()
}

/// `POST /projects`: creates a project, its members and its first tasks; a failure after the creation deletes it.
pub async fn create_project_route(user: ProjectUser, body: JsonBody) -> HttpResult<HttpResponse> {
    let input = project_body(body.0.as_ref(), false)?;
    let caller = Caller::of(&user, MANAGE_STATUSES);
    require_manager_role(&user)?;
    let responsible = input.responsible_id.clone().unwrap_or_default();
    let assignees = input.assignee_ids.clone().unwrap_or_default();
    let checked: Vec<String> = std::iter::once(responsible.clone())
        .chain(assignees.iter().cloned())
        .collect();
    require_assignable_users(&caller, &user, &checked, ProjectMembers::None).await?;
    let (mut created, status) = project_create_body(&input)?;
    let close_at_the_end = status == Some("Completed");
    if let Some(status) = status.filter(|_| !close_at_the_end) {
        created.insert("status".into(), json!(status));
    }
    let project_id = create_project(&caller, created).await?;

    let bundle = with_created_project_rollback(&caller, project_id, async {
        let member_ids = non_empty_ids(Some(&responsible), Some(&assignees));
        if !member_ids.is_empty() {
            sync_project_users(
                &caller,
                project_id,
                &member_ids,
                None,
                std::slice::from_ref(&responsible),
            )
            .await?;
        }
        // The tasks are created in the order of the body.
        for task in input.task_items.iter().flatten() {
            let body = task_create_body(&NewTask {
                title: task.title.clone(),
                status: task.status,
                priority: task.priority,
                labels: task.labels.clone(),
                due_date: task.due_date.clone(),
                ..NewTask::default()
            })?;
            create_task(&caller, project_id, body).await?;
        }
        if close_at_the_end {
            set_project_closed(&caller, project_id, "Completed").await?;
        }
        fetch_project_bundle(&caller, project_id).await
    })
    .await?;
    Ok(HttpResponse::Created().json(project_answer(&user, &bundle)))
}

/// A PATCH holding only a status other than `done`: the reopening of a closed project.
fn only_reopens(input: &ProjectInput) -> bool {
    input.status.is_some_and(|status| status != "done")
        && input.title.is_none()
        && input.description.is_none()
        && input.priority.is_none()
        && input.responsible_id.is_none()
        && input.assignee_ids.is_none()
        && input.labels.is_none()
        && input.due_date.is_none()
        && input.task_items.is_none()
        && !input.budget_voted.is_present()
        && !input.budget_committed.is_present()
        && input.group_id.is_none()
}

fn budget_value(field: &Field<i64>) -> Option<Value> {
    match field {
        Field::Absent => None,
        Field::Null => Some(Value::Null),
        Field::Value(amount) => Some(json!(amount)),
    }
}

/// `PATCH /projects/{projectId}`: updates the fields sent, the members and the group.
pub async fn modify_project(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let input = project_body(body.0.as_ref(), true)?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, UPDATE_STATUSES);

    let access = require_project_management(&caller, &user, project_id).await?;
    let current = access.bundle;
    if access.closed && !only_reopens(&input) {
        return Err(project_closed_error());
    }
    let checked: Vec<String> = input
        .responsible_id
        .iter()
        .filter(|id| !id.is_empty())
        .chain(input.assignee_ids.iter().flatten())
        .cloned()
        .collect();
    let member_ids: Vec<i64> = current.users.iter().map(|member| member.id).collect();
    require_assignable_users(&caller, &user, &checked, ProjectMembers::Known(member_ids)).await?;

    let group_id = input.group_id.as_deref().and_then(group_id_of);
    if let Some(group_id) = group_id {
        let groups = list_project_groups(&caller).await?;
        if !groups.iter().any(|group| group.id == group_id) {
            return Err(HttpError::not_found("Unknown group."));
        }
    }
    let responsible_id = responsible_id_of(input.responsible_id.as_deref());
    let deadline = input
        .due_date
        .as_deref()
        .and_then(super::dates::to_backend_deadline);

    let mut record = Map::new();
    if let Some(group_id) = group_id {
        record.insert("group_id".into(), json!(group_id));
    }
    if let Some(title) = &input.title {
        record.insert("name".into(), json!(title));
    }
    if let Some(description) = &input.description {
        record.insert("description".into(), json!(description));
    }
    if let Some(status) = input.status {
        record.insert("status".into(), json!(project_status_to_backend(status)));
    }
    if let Some(priority) = input.priority {
        record.insert("priority".into(), json!(priority_to_backend(priority)));
    }
    if let Some(budget) = budget_value(&input.budget_voted) {
        record.insert("budget_voted".into(), budget);
    }
    if let Some(budget) = budget_value(&input.budget_committed) {
        record.insert("budget_committed".into(), budget);
    }
    if let Some(responsible_id) = responsible_id {
        record.insert("responsible_id".into(), json!(responsible_id));
    }
    if let Some(deadline) = &deadline {
        record.insert("deadline".into(), json!(deadline));
    }
    let update_record = || async {
        if record.is_empty() {
            Ok(())
        } else {
            update_project_record(&caller, project_id, record.clone()).await
        }
    };
    let update_members = || async {
        let manager_ids: Vec<String> = input
            .responsible_id
            .iter()
            .filter(|id| !id.is_empty())
            .cloned()
            .collect();
        if let Some(assignees) = &input.assignee_ids {
            let current_responsible = current
                .project
                .responsible
                .as_ref()
                .map(|responsible| responsible.id)
                .or_else(|| pick_responsible(&current.users).map(|member| member.id));
            let responsible = input.responsible_id.clone().unwrap_or_else(|| {
                current_responsible.map_or_else(String::new, |id| format!("user-{id}"))
            });
            let wanted: Vec<String> = std::iter::once(responsible)
                .filter(|id| !id.is_empty())
                .chain(assignees.iter().cloned())
                .collect();
            sync_project_users(
                &caller,
                project_id,
                &wanted,
                Some(&current.users),
                &manager_ids,
            )
            .await
        } else if let Some(responsible) = input.responsible_id.as_ref().filter(|id| !id.is_empty())
        {
            add_project_users(
                &caller,
                project_id,
                std::slice::from_ref(responsible),
                &current.users,
                &manager_ids,
            )
            .await
        } else {
            Ok(())
        }
    };

    // A new group or responsible: the members first, so that the record's rights checks see them.
    let changes_group = input.group_id.is_some();
    if changes_group || responsible_id.is_some() {
        update_members().await?;
        update_record().await?;
    } else {
        update_record().await?;
        update_members().await?;
    }

    match get_project_bundle(&caller, project_id).await? {
        Some(bundle) => Ok(HttpResponse::Ok().json(project_answer(&user, &bundle))),
        // Moved to a group the caller is not in: the project is no longer visible to them.
        None if changes_group => Ok(HttpResponse::NoContent().finish()),
        None => Err(HttpError::not_found("Project not found.")),
    }
}

/// `DELETE /projects/{projectId}`.
pub async fn delete_project_route(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, MANAGE_STATUSES);
    require_project_management(&caller, &user, project_id).await?;
    delete_project(&caller, project_id).await?;
    Ok(HttpResponse::NoContent().finish())
}

/// `POST /projects/{projectId}/duplicate`: a copy of the project, its members and its active tasks.
pub async fn duplicate_project(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, MANAGE_STATUSES);
    let source = require_project_management(&caller, &user, project_id)
        .await?
        .bundle;
    let Some(group) = source.project.group.clone() else {
        return Err(HttpError::bad_request(
            "The project has no group: choose one before duplicating it.",
        ));
    };
    let groups = list_project_groups(&caller).await?;
    if !groups.iter().any(|linkable| linkable.id == group.id) {
        return Err(HttpError::forbidden(
            "You may not use the group of this project.",
        ));
    }
    let mut created = Map::new();
    created.insert("name".into(), json!(source.project.name));
    created.insert("description".into(), json!(source.project.description));
    created.insert("group_id".into(), json!(group.id));
    if let Some(responsible) = &source.project.responsible {
        created.insert("responsible_id".into(), json!(responsible.id));
    }
    if let Some(deadline) = source
        .project
        .deadline
        .as_deref()
        .filter(|deadline| !deadline.is_empty())
    {
        created.insert("deadline".into(), json!(deadline));
    }
    let duplicate_id = create_project(&caller, created).await?;

    let bundle = with_created_project_rollback(&caller, duplicate_id, async {
        let member_ids: Vec<String> = source
            .users
            .iter()
            .map(|member| format!("user-{}", member.id))
            .collect();
        let manager_ids: Vec<String> = source
            .users
            .iter()
            .filter(|member| member.role == "manager")
            .map(|member| format!("user-{}", member.id))
            .collect();
        if !member_ids.is_empty() {
            sync_project_users(&caller, duplicate_id, &member_ids, None, &manager_ids).await?;
        }
        // The tasks are created in the order of the source.
        for task in &source.tasks {
            let has_due = task.due_date.as_deref().is_some_and(|due| !due.is_empty());
            let body = task_create_body(&NewTask {
                title: task.title.clone(),
                description: task.description.clone(),
                status: map_task_status(&task.status),
                priority: map_priority(&task.priority),
                due_date: task.due_date.clone().unwrap_or_else(now_iso),
                start_date: if has_due {
                    task.start_date.clone()
                } else {
                    None
                },
                ..NewTask::default()
            })?;
            create_task(&caller, duplicate_id, body).await?;
        }
        fetch_project_bundle(&caller, duplicate_id).await
    })
    .await?;
    Ok(HttpResponse::Created().json(project_answer(&user, &bundle)))
}

/// `PATCH /projects/{projectId}/close`: closes the project, puts it on hold or in review.
pub async fn close_project(
    req: HttpRequest,
    user: ProjectUser,
    body: JsonBody,
) -> HttpResult<HttpResponse> {
    let status = close_body(body.0.as_ref())?;
    let project_id = require_project_id(&param(&req, "projectId"))?;
    let caller = Caller::of(&user, MANAGE_STATUSES);
    require_project_management(&caller, &user, project_id).await?;
    let backend = match status {
        "on-hold" => "Suspended",
        "review" => "Review",
        _ => "Completed",
    };
    set_project_closed(&caller, project_id, backend).await?;
    let bundle = fetch_project_bundle(&caller, project_id).await?;
    Ok(HttpResponse::Ok().json(project_answer(&user, &bundle)))
}

/// `POST /projects/bulk-delete`: deletes projects one by one, a repeated id once.
pub async fn bulk_delete(user: ProjectUser, body: JsonBody) -> HttpResult<HttpResponse> {
    let public_ids = bulk_delete_body(body.0.as_ref())?;
    let caller = Caller::of(&user, PAGE_STATUSES);
    let mut ids: Vec<i64> = Vec::new();
    for id in public_ids
        .iter()
        .filter_map(|id| prefixed_id("project", id))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let results = bulk_delete_projects(&caller, &ids).await?;
    let results: Vec<Value> = results
        .iter()
        .map(|item| json!({ "projectId": format!("project-{}", item.id), "status": item.status }))
        .collect();
    Ok(HttpResponse::Ok().json(json!({ "results": results })))
}
