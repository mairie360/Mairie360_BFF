//! The checks of the project routes: identifiers of the path, roles, visibility and management of a project or a task.

use std::collections::HashSet;

use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};

use super::api::{
    caller_project_rights, get_project_bundle, get_project_task, is_project_closed,
    list_assignable_users, list_project_users, Caller, ProjectBundle, TaskView,
    PROJECT_CLOSED_MESSAGE,
};
use super::context::ProjectUser;
use super::input::prefixed_id;
use super::mapping::{project_permissions, task_permissions, ProjectPermissions, TaskPermissions};

/// `project-<id>` of the path, or the 400 of `params.projectId`.
///
/// # Errors
/// 400 for another identifier.
pub fn require_project_id(value: &str) -> HttpResult<i64> {
    prefixed_id("project", value).ok_or_else(|| {
        validation_error(
            RequestLocation::Params,
            &[ValidationIssue::new(
                "projectId",
                "projectId must be a project-<id> identifier",
            )],
        )
    })
}

/// `project-<id>` and `task-<id>` of the path, or the 400 of `params`.
///
/// # Errors
/// 400 when either is another identifier.
pub fn require_task_params(project: &str, task: &str) -> HttpResult<(i64, i64)> {
    match (prefixed_id("project", project), prefixed_id("task", task)) {
        (Some(project), Some(task)) => Ok((project, task)),
        _ => Err(validation_error(
            RequestLocation::Params,
            &[ValidationIssue::new(
                "",
                "projectId and taskId must be project-<id> and task-<id> identifiers",
            )],
        )),
    }
}

/// `status-<id>` of the path, or 404.
///
/// # Errors
/// 404 for another identifier.
pub fn require_status_id(value: &str) -> HttpResult<i64> {
    prefixed_id("status", value).ok_or_else(|| HttpError::with_message(404, "Status not found"))
}

/// `template-<id>` of the path, or 404.
///
/// # Errors
/// 404 for another identifier.
pub fn require_template_id(value: &str) -> HttpResult<i64> {
    prefixed_id("template", value).ok_or_else(|| HttpError::with_message(404, "Template not found"))
}

/// Only an Admin or a Responsable manages the templates.
///
/// # Errors
/// 403 for the other roles.
pub fn require_template_management(user: &ProjectUser) -> HttpResult<()> {
    if matches!(user.role, "Admin" | "Responsable") {
        Ok(())
    } else {
        Err(HttpError::forbidden(
            "The Responsable or Admin role is required to manage project templates.",
        ))
    }
}

/// # Errors
/// 403 for a role that manages no project.
pub fn require_manager_role(user: &ProjectUser) -> HttpResult<()> {
    if user.can_manage_projects() {
        Ok(())
    } else {
        Err(HttpError::forbidden(
            "The Responsable, Maire or Admin role is required.",
        ))
    }
}

#[must_use]
pub fn project_closed_error() -> HttpError {
    HttpError::with_message(409, PROJECT_CLOSED_MESSAGE)
}

/// The members of the project, allowed on top of the assignable agents (already a member of the project).
pub enum ProjectMembers<'a> {
    /// Not allowed.
    None,
    /// Already read.
    Known(Vec<i64>),
    /// Read from Project API when needed.
    Read(&'a Caller, i64),
}

/// Refuses an agent the caller may not assign: everyone is assignable for an Admin or a Maire, the members of their
/// groups for a Responsable, themselves otherwise; the members of the project when given.
///
/// # Errors
/// 403 for an agent outside them, or the failure of a read.
pub async fn require_assignable_users(
    caller: &Caller,
    user: &ProjectUser,
    public_ids: &[String],
    members: ProjectMembers<'_>,
) -> HttpResult<()> {
    if user.is_global() || public_ids.is_empty() {
        return Ok(());
    }
    let mut allowed: HashSet<i64> = list_assignable_users(caller, user)
        .await?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    let outside = |allowed: &HashSet<i64>| {
        public_ids
            .iter()
            .any(|id| prefixed_id("user", id).is_none_or(|id| !allowed.contains(&id)))
    };
    let mut refused = outside(&allowed);
    if refused {
        let extra = match members {
            ProjectMembers::None => None,
            ProjectMembers::Known(ids) => Some(ids),
            ProjectMembers::Read(caller, project_id) => Some(
                list_project_users(caller, project_id)
                    .await?
                    .into_iter()
                    .map(|member| member.id)
                    .collect(),
            ),
        };
        if let Some(extra) = extra {
            allowed.extend(extra);
            refused = outside(&allowed);
        }
    }
    if refused {
        return Err(HttpError::forbidden(
            "You can only assign agents of your team.",
        ));
    }
    Ok(())
}

/// A project the caller sees and their rights on it.
#[derive(Debug, Clone)]
pub struct ProjectAccess {
    pub bundle: ProjectBundle,
    pub permissions: ProjectPermissions,
    pub closed: bool,
}

/// # Errors
/// 404 when the project is not visible, or the failure of a read.
pub async fn require_project_view(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
) -> HttpResult<ProjectAccess> {
    let bundle = get_project_bundle(caller, project_id)
        .await?
        .ok_or_else(|| HttpError::not_found("Project not found or not visible."))?;
    let closed = is_project_closed(&bundle.project.status);
    let permissions = project_permissions(user, true, bundle.project.can_manage, closed);
    Ok(ProjectAccess {
        bundle,
        permissions,
        closed,
    })
}

/// # Errors
/// 404 / 403, or the failure of a read.
pub async fn require_project_management(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
) -> HttpResult<ProjectAccess> {
    let access = require_project_view(caller, user, project_id).await?;
    if !access.permissions.can_delete {
        return Err(HttpError::forbidden("You cannot manage this project."));
    }
    Ok(access)
}

/// # Errors
/// 404 / 403, 409 for a closed project, or the failure of a read.
pub async fn require_open_project_management(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
) -> HttpResult<ProjectAccess> {
    let access = require_project_management(caller, user, project_id).await?;
    if access.closed {
        return Err(project_closed_error());
    }
    Ok(access)
}

/// A task and the caller's rights on it and on its project.
#[derive(Debug, Clone)]
pub struct TaskAccess {
    pub task: TaskView,
    pub task_permissions: TaskPermissions,
    pub project_can_manage: bool,
    pub project_closed: bool,
}

async fn load_task_access(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    task_id: i64,
) -> HttpResult<TaskAccess> {
    let (task, rights) = futures_util::future::try_join(
        get_project_task(caller, project_id, task_id),
        caller_project_rights(caller, user, project_id, false),
    )
    .await?;
    let task = task.ok_or_else(|| HttpError::not_found("Task not found or not visible."))?;
    Ok(TaskAccess {
        task_permissions: task_permissions(
            user,
            task.assigned_to,
            rights.can_manage,
            rights.closed,
        ),
        task,
        project_can_manage: rights.can_manage,
        project_closed: rights.closed,
    })
}

/// # Errors
/// 404 when the caller may not see the task.
pub async fn require_task_view(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    task_id: i64,
) -> HttpResult<TaskAccess> {
    let access = load_task_access(caller, user, project_id, task_id).await?;
    if !access.task_permissions.can_view {
        return Err(HttpError::not_found("Task not found or not visible."));
    }
    Ok(access)
}

/// # Errors
/// 404, 403 for a caller who does not manage the project, 409 for a closed project.
pub async fn require_task_management(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    task_id: i64,
) -> HttpResult<TaskAccess> {
    let access = require_task_view(caller, user, project_id, task_id).await?;
    if !access.project_can_manage {
        return Err(HttpError::forbidden(
            "You cannot edit the content of this task.",
        ));
    }
    if access.project_closed {
        return Err(project_closed_error());
    }
    Ok(access)
}

/// The assigned agent or a manager; `refusal` otherwise, 409 on a closed project.
///
/// # Errors
/// 404, 403 or 409.
pub async fn require_task_assignee_or_manager(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    task_id: i64,
    refusal: &str,
) -> HttpResult<TaskAccess> {
    let access = load_task_access(caller, user, project_id, task_id).await?;
    if !access.project_can_manage && access.task.assigned_to != Some(user.id) {
        return Err(HttpError::forbidden(refusal));
    }
    if access.project_closed {
        return Err(project_closed_error());
    }
    Ok(access)
}
