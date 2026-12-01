//! Bodies of the Project API writes, built from the BFF's inputs, and the writes made of several calls (members of a
//! project, rollback of a partial creation).

use std::collections::HashSet;
use std::future::Future;

use futures_util::future::try_join_all;
use mairie360_bffs_lib::describe_error::describe_error;
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::logger::current_request_id;
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use serde_json::{json, Map, Value};

use super::api::{
    add_project_member, delete_project, get_project_bundle, list_project_users,
    remove_project_member, update_project_member_role, Caller, ProjectBundle, ProjectUserView,
};
use super::dates::{parse_js_iso, to_backend_deadline, to_backend_due_date};
use super::input::prefixed_id;
use super::mapping::{priority_to_backend, project_status_to_backend, task_status_to_backend};
use super::schemas::{Field, ProjectInput, TaskInput};

fn body_issue(path: &str, message: &str) -> HttpError {
    validation_error(
        RequestLocation::Body,
        &[ValidationIssue::new(path, message)],
    )
}

/// `status_id` of a `statusId`: only its shape is checked here (Project API refuses a status of another project).
///
/// # Errors
/// 400 on `body.statusId` for an id beyond the safe integers.
pub fn status_id_to_backend(status_id: &str) -> HttpResult<i64> {
    prefixed_id("status", status_id)
        .ok_or_else(|| body_issue("statusId", "Expected a status-<id> identifier"))
}

/// A start date after the due date is the 400 of `body.startDate`.
///
/// # Errors
/// That 400.
pub fn require_start_before_due(start: Option<&str>, due: Option<&str>) -> HttpResult<()> {
    if let (Some(start), Some(due)) = (
        start.filter(|s| !s.is_empty()),
        due.filter(|d| !d.is_empty()),
    ) {
        if let (Some(start), Some(due)) = (parse_js_iso(start), parse_js_iso(due)) {
            if start > due {
                return Err(body_issue(
                    "startDate",
                    "startDate must be at or before dueDate",
                ));
            }
        }
    }
    Ok(())
}

/// The fields of a task to create.
#[derive(Debug, Clone, Default)]
pub struct NewTask {
    pub title: String,
    pub description: Option<String>,
    pub status: &'static str,
    pub priority: &'static str,
    pub responsible_id: Option<String>,
    pub labels: Vec<String>,
    pub due_date: String,
    pub start_date: Option<String>,
    pub status_id: Option<String>,
}

impl NewTask {
    /// The task of a `CreateTaskBody` already validated.
    #[must_use]
    pub fn of(input: &TaskInput) -> Self {
        Self {
            title: input.title.clone().unwrap_or_default(),
            description: input.description.clone(),
            status: input.status.unwrap_or("todo"),
            priority: input.priority.unwrap_or("medium"),
            responsible_id: input.responsible_id.clone(),
            labels: input.labels.clone().unwrap_or_default(),
            due_date: input.due_date.clone().unwrap_or_default(),
            start_date: input.start_date.value().cloned(),
            status_id: input.status_id.clone(),
        }
    }
}

/// Body of Project API's task creation.
///
/// # Errors
/// 400 for a start after the due date or a `statusId` beyond the safe integers.
pub fn task_create_body(task: &NewTask) -> HttpResult<Value> {
    let assigned_to = task
        .responsible_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .and_then(|id| prefixed_id("user", id));
    let due = to_backend_due_date(&task.due_date);
    let start = task
        .start_date
        .as_deref()
        .filter(|start| !start.is_empty())
        .and_then(to_backend_due_date);
    require_start_before_due(start.as_deref(), due.as_deref())?;
    let mut body = Map::new();
    body.insert("name".into(), json!(task.title));
    body.insert("status".into(), json!(task_status_to_backend(task.status)));
    if let Some(status_id) = &task.status_id {
        body.insert("status_id".into(), json!(status_id_to_backend(status_id)?));
    }
    body.insert("priority".into(), json!(priority_to_backend(task.priority)));
    body.insert("assigned_to".into(), json!(assigned_to));
    body.insert("description".into(), json!(task.description));
    body.insert("due_date".into(), json!(due));
    if let Some(start) = &start {
        body.insert("start_date".into(), json!(start));
    }
    let mut fields = vec![json!({
        "label": "Date",
        "task_type": "date",
        "fields_options": [{ "option": due.as_deref().unwrap_or(""), "is_selected": true }],
    })];
    fields.extend(task.labels.iter().map(|label| {
        json!({ "label": label, "task_type": "select", "fields_options": [{ "option": label, "is_selected": true }] })
    }));
    body.insert("fields".into(), Value::Array(fields));
    Ok(Value::Object(body))
}

/// Body of Project API's task update: only the fields sent.
///
/// # Errors
/// 400 for a start after the due date or a `statusId` beyond the safe integers.
pub fn task_update_body(task: &TaskInput) -> HttpResult<Map<String, Value>> {
    let mut body = Map::new();
    if let Some(title) = &task.title {
        body.insert("name".into(), json!(title));
    }
    if let Some(description) = &task.description {
        body.insert("description".into(), json!(description));
    }
    if let Some(status) = task.status {
        body.insert("status".into(), json!(task_status_to_backend(status)));
    }
    if let Some(status_id) = &task.status_id {
        body.insert("status_id".into(), json!(status_id_to_backend(status_id)?));
    }
    if let Some(priority) = task.priority {
        body.insert("priority".into(), json!(priority_to_backend(priority)));
    }
    if let Some(responsible) = &task.responsible_id {
        body.insert(
            "assigned_to".into(),
            json!(prefixed_id("user", responsible)),
        );
    }
    let due = task.due_date.as_deref().and_then(to_backend_due_date);
    if let Some(due) = &due {
        body.insert("due_date".into(), json!(due));
    }
    match &task.start_date {
        Field::Absent => {}
        Field::Null => {
            body.insert("start_date".into(), Value::Null);
        }
        Field::Value(start) => {
            let start = Some(start.as_str())
                .filter(|s| !s.is_empty())
                .and_then(to_backend_due_date);
            body.insert("start_date".into(), json!(start));
        }
    }
    require_start_before_due(
        body.get("start_date").and_then(Value::as_str),
        due.as_deref(),
    )?;
    Ok(body)
}

/// Body of Project API's project creation for a `CreateProjectBody`, its status apart.
///
/// # Errors
/// 400 for a `templateId` beyond the safe integers.
pub fn project_create_body(
    input: &ProjectInput,
) -> HttpResult<(Map<String, Value>, Option<&'static str>)> {
    let mut body = Map::new();
    body.insert("name".into(), json!(input.title));
    body.insert("description".into(), json!(input.description));
    let status = input.status.map(project_status_to_backend);
    if let Some(priority) = input.priority {
        body.insert("priority".into(), json!(priority_to_backend(priority)));
    }
    if let Some(template) = &input.template_id {
        let id = prefixed_id("template", template)
            .ok_or_else(|| body_issue("templateId", "Expected a template-<id> identifier"))?;
        body.insert("template_id".into(), json!(id));
    }
    let group = input
        .group_id
        .as_deref()
        .and_then(group_id_of)
        .unwrap_or_default();
    body.insert("group_id".into(), json!(group));
    if let Some(responsible) = responsible_id_of(input.responsible_id.as_deref()) {
        body.insert("responsible_id".into(), json!(responsible));
    }
    if let Some(deadline) = input.due_date.as_deref().and_then(to_backend_deadline) {
        body.insert("deadline".into(), json!(deadline));
    }
    Ok((body, status))
}

/// The id of a `group-<id>` already checked by the body schema (1 to 15 digits).
#[must_use]
pub fn group_id_of(group: &str) -> Option<i64> {
    group.strip_prefix("group-")?.parse().ok()
}

/// `responsible_id` of a `user-<id>`: an empty or malformed one sends nothing.
#[must_use]
pub fn responsible_id_of(responsible: Option<&str>) -> Option<i64> {
    responsible
        .filter(|id| !id.is_empty())
        .and_then(|id| prefixed_id("user", id))
}

fn user_ids(public_ids: &[String]) -> Vec<i64> {
    let mut seen = HashSet::new();
    public_ids
        .iter()
        .filter_map(|id| prefixed_id("user", id))
        .filter(|id| seen.insert(*id))
        .collect()
}

/// Adds the `user_ids` missing from `members` (the `manager_ids` among them as managers) and promotes to manager the
/// `manager_ids` already members without that role.
fn missing_member_writes<'a>(
    caller: &'a Caller,
    project_id: i64,
    user_ids: &[i64],
    manager_ids: &[i64],
    members: &[ProjectUserView],
) -> Vec<std::pin::Pin<Box<dyn Future<Output = HttpResult<()>> + 'a>>> {
    let current: HashSet<i64> = members.iter().map(|member| member.id).collect();
    let mut writes: Vec<std::pin::Pin<Box<dyn Future<Output = HttpResult<()>> + 'a>>> = Vec::new();
    for user_id in user_ids.iter().copied().filter(|id| !current.contains(id)) {
        let role = manager_ids.contains(&user_id).then_some("manager");
        writes.push(Box::pin(add_project_member(
            caller, project_id, user_id, role,
        )));
    }
    for member in members.iter().filter(|member| {
        manager_ids.contains(&member.id)
            && user_ids.contains(&member.id)
            && member.role != "manager"
    }) {
        writes.push(Box::pin(update_project_member_role(
            caller, project_id, member.id, "manager",
        )));
    }
    writes
}

/// Removes a member; the owner of the project cannot be removed (Project API's 409) and simply stays.
async fn remove_member_unless_owner(
    caller: &Caller,
    project_id: i64,
    user_id: i64,
) -> HttpResult<()> {
    match remove_project_member(caller, project_id, user_id, &[409]).await {
        Err(error) if error.status == 409 => Ok(()),
        other => other,
    }
}

/// Makes the members of the project exactly `public_ids` (the `manager_ids` among them as managers): adds the missing
/// ones and removes the others, in parallel. `current` are the members already read (read here when `None`).
///
/// # Errors
/// The first failed write.
pub async fn sync_project_users(
    caller: &Caller,
    project_id: i64,
    public_ids: &[String],
    current: Option<&[ProjectUserView]>,
    manager_ids: &[String],
) -> HttpResult<()> {
    let desired = user_ids(public_ids);
    let read;
    let members = match current {
        Some(members) => members,
        None => {
            read = list_project_users(caller, project_id).await?;
            &read
        }
    };
    let mut writes = missing_member_writes(
        caller,
        project_id,
        &desired,
        &user_ids(manager_ids),
        members,
    );
    for member in members
        .iter()
        .filter(|member| !desired.contains(&member.id))
    {
        writes.push(Box::pin(remove_member_unless_owner(
            caller, project_id, member.id,
        )));
    }
    try_join_all(writes).await.map(drop)
}

/// Adds the given members not already in `current` (the `manager_ids` as managers); removes nobody.
///
/// # Errors
/// The first failed write.
pub async fn add_project_users(
    caller: &Caller,
    project_id: i64,
    public_ids: &[String],
    current: &[ProjectUserView],
    manager_ids: &[String],
) -> HttpResult<()> {
    let writes = missing_member_writes(
        caller,
        project_id,
        &user_ids(public_ids),
        &user_ids(manager_ids),
        current,
    );
    try_join_all(writes).await.map(drop)
}

/// Runs the writes that follow the creation of a project; if one fails, deletes the project (best effort) so that a
/// client retrying after the error does not leave a partial duplicate behind, then answers the first error.
///
/// # Errors
/// The failure of `steps`.
pub async fn with_created_project_rollback<T>(
    caller: &Caller,
    project_id: i64,
    steps: impl Future<Output = HttpResult<T>>,
) -> HttpResult<T> {
    match steps.await {
        Ok(value) => Ok(value),
        Err(error) => {
            if let Err(rollback_error) = delete_project(caller, project_id).await {
                tracing::error!(
                    request_id = current_request_id().unwrap_or_default(),
                    project_id,
                    error = describe_error(&rollback_error),
                    "project rollback failed after a partial creation"
                );
            }
            Err(error)
        }
    }
}

/// The project, or 404 `Project not found.`.
///
/// # Errors
/// That 404, or the failure of a read.
pub async fn fetch_project_bundle(caller: &Caller, project_id: i64) -> HttpResult<ProjectBundle> {
    get_project_bundle(caller, project_id)
        .await?
        .ok_or_else(|| HttpError::not_found("Project not found."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_start_against_the_due_date() {
        assert!(require_start_before_due(
            Some("2026-01-02T00:00:00.000Z"),
            Some("2026-01-01T00:00:00.000Z")
        )
        .is_err());
        assert!(require_start_before_due(
            Some("2026-01-01T00:00:00.000Z"),
            Some("2026-01-01T00:00:00.000Z")
        )
        .is_ok());
        assert!(require_start_before_due(None, Some("2026-01-01T00:00:00.000Z")).is_ok());
        assert_eq!(group_id_of("group-12"), Some(12));
        assert_eq!(responsible_id_of(Some("")), None);
        assert_eq!(
            user_ids(&[
                "user-1".into(),
                "x".into(),
                "user-1".into(),
                "user-2".into()
            ]),
            [1, 2]
        );
    }
}
