//! Project API answers mapped to the BFF's contract, and the caller's rights on projects and tasks.

use serde_json::{json, Map, Value};

use super::api::{
    ActivityItemView, MilestoneView, ProjectBundle, ProjectListItemView, ProjectStatusView,
    ProjectTemplateView, ProjectUserView, ProjectView, ProjectsPage, Responsible, TaskView,
};
use super::context::{can_manage_projects, ProjectUser};
use super::dates::{deadline_to_iso, now_iso};

/// The five statuses of a project, in the order of the Kanban columns.
pub const PROJECT_STATUSES: [&str; 5] = ["todo", "in-progress", "review", "on-hold", "done"];

#[must_use]
pub fn status_label(status: &str) -> &'static str {
    match status {
        "todo" => "À faire",
        "in-progress" => "En cours",
        "review" => "En revue",
        "on-hold" => "En pause",
        _ => "Terminé",
    }
}

#[must_use]
pub fn priority_label(priority: &str) -> &'static str {
    match priority {
        "high" => "Haute",
        "medium" => "Moyenne",
        _ => "Basse",
    }
}

/// BFF status of a Project API project status.
#[must_use]
pub fn map_project_status(status: &str) -> &'static str {
    match status {
        "Active" => "in-progress",
        "Review" => "review",
        "Suspended" => "on-hold",
        "Completed" => "done",
        _ => "todo",
    }
}

/// Project API status of a BFF project status.
#[must_use]
pub fn project_status_to_backend(status: &str) -> &'static str {
    match status {
        "in-progress" => "Active",
        "review" => "Review",
        "on-hold" => "Suspended",
        "done" => "Completed",
        _ => "Todo",
    }
}

/// BFF status of a Project API task status.
#[must_use]
pub fn map_task_status(status: &str) -> &'static str {
    match status {
        "InProgress" => "in-progress",
        "Completed" => "done",
        "Error" => "review",
        _ => "todo",
    }
}

/// Project API status of a BFF task status (`review` and `on-hold` are no task status: `Error`).
#[must_use]
pub fn task_status_to_backend(status: &str) -> &'static str {
    match status {
        "in-progress" => "InProgress",
        "review" | "on-hold" => "Error",
        "done" => "Completed",
        _ => "Todo",
    }
}

/// BFF priority of a Project API priority.
#[must_use]
pub fn map_priority(priority: &str) -> &'static str {
    match priority {
        "Low" => "low",
        "High" | "Urgent" => "high",
        _ => "medium",
    }
}

/// Project API priority of a BFF priority.
#[must_use]
pub fn priority_to_backend(priority: &str) -> &'static str {
    match priority {
        "low" => "Low",
        "high" => "High",
        _ => "Medium",
    }
}

/// Rights on a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectPermissions {
    pub can_view: bool,
    pub can_edit: bool,
    pub can_duplicate: bool,
    pub can_delete: bool,
    pub can_create_task: bool,
    pub can_assign_members: bool,
    pub can_close: bool,
    pub can_reopen: bool,
}

impl ProjectPermissions {
    fn to_json(self) -> Value {
        json!({
            "canView": self.can_view,
            "canEdit": self.can_edit,
            "canDuplicate": self.can_duplicate,
            "canDelete": self.can_delete,
            "canCreateTask": self.can_create_task,
            "canAssignMembers": self.can_assign_members,
            "canClose": self.can_close,
            "canReopen": self.can_reopen,
        })
    }
}

/// Rights on a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskPermissions {
    pub can_view: bool,
    pub can_edit: bool,
    pub can_delete: bool,
    pub can_update_status: bool,
    pub can_comment: bool,
}

/// Rights on a project the caller can see (`visible`): managing it needs a manager role, or Project API's
/// `can_manage` for the caller. A closed project is read-only: its managers may still duplicate, delete or reopen it.
#[must_use]
pub fn project_permissions(
    user: &ProjectUser,
    visible: bool,
    api_can_manage: bool,
    closed: bool,
) -> ProjectPermissions {
    let can_manage = visible && (can_manage_projects(user.role) || api_can_manage);
    let can_write = can_manage && !closed;
    ProjectPermissions {
        can_view: visible,
        can_edit: can_write,
        can_duplicate: can_manage,
        can_delete: can_manage,
        can_create_task: can_write,
        can_assign_members: can_write,
        can_close: can_write,
        can_reopen: can_manage && closed,
    }
}

/// Rights on a task given the agent it is assigned to; the task of a closed project is read-only.
#[must_use]
pub fn task_permissions(
    user: &ProjectUser,
    assigned_to: Option<i64>,
    api_can_manage: bool,
    project_closed: bool,
) -> TaskPermissions {
    let can_manage = project_permissions(user, true, api_can_manage, false).can_edit;
    let mine = assigned_to == Some(user.id);
    let can_write = !project_closed;
    TaskPermissions {
        can_view: can_manage || mine,
        can_edit: can_write && can_manage,
        can_delete: can_write && can_manage,
        can_update_status: can_write && (can_manage || mine),
        can_comment: can_write && (can_manage || mine),
    }
}

/// A person: `user-<id>` and their name.
#[must_use]
pub fn person(id: i64, name: Option<&str>) -> Value {
    json!({ "id": format!("user-{id}"), "name": name.unwrap_or("Inconnu"), "avatarUrl": Value::Null })
}

/// An agent as an activity author or a task assignee: `user-<id>` and their display name, nothing else.
fn named_agent(id: i64, name: Option<&str>) -> Value {
    json!({ "id": format!("user-{id}"), "name": name.unwrap_or("Inconnu") })
}

/// The assignee of a task of Project API's cross-project list, `null` when it is assigned to nobody. An API that does
/// not send the name yet still gives who it is: the id, under the usual fallback name.
#[must_use]
pub fn task_assignee(assigned_to: Option<i64>, name: Option<&str>) -> Value {
    assigned_to.map_or(Value::Null, |id| named_agent(id, name))
}

fn fallback_person(id: String, name: &str) -> Value {
    json!({ "id": id, "name": name, "avatarUrl": Value::Null })
}

fn member_person(user: &ProjectUserView) -> Value {
    person(user.id, user.name.as_deref())
}

/// The responsible of a project that Project API records none for: its first `manager` member, else its first member.
#[must_use]
pub fn pick_responsible(members: &[ProjectUserView]) -> Option<&ProjectUserView> {
    members
        .iter()
        .find(|member| member.role == "manager")
        .or_else(|| members.first())
}

/// The responsible of a project as Project API records it, else picked among its members.
fn responsible_of(
    recorded: Option<&Responsible>,
    members: &[ProjectUserView],
) -> Option<(i64, Option<String>)> {
    recorded
        .map(|responsible| (responsible.id, responsible.name.clone()))
        .or_else(|| pick_responsible(members).map(|member| (member.id, member.name.clone())))
}

/// A member and their role in the project.
#[must_use]
pub fn member_summary(user: &ProjectUserView) -> Value {
    let mut summary = member_person(user);
    summary["role"] = json!(user.role);
    summary
}

/// A member, their role and their load, counted on the active tasks of the project.
#[must_use]
pub fn project_member(user: &ProjectUserView, tasks: &[TaskView]) -> Value {
    let assigned: Vec<&TaskView> = tasks
        .iter()
        .filter(|task| task.assigned_to == Some(user.id))
        .collect();
    let open = assigned
        .iter()
        .filter(|task| map_task_status(&task.status) != "done")
        .count();
    let mut member = member_summary(user);
    member["load"] = json!({ "tasksOpen": open, "tasksTotal": assigned.len() });
    member
}

#[must_use]
pub fn milestone(milestone: &MilestoneView) -> Value {
    json!({
        "id": format!("milestone-{}", milestone.id),
        "title": milestone.title,
        "dueDate": milestone.due_date,
        "reached": milestone.reached,
    })
}

/// `round(x * 100)` of JavaScript for a share of done tasks.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn percent(completed: i64, total: i64) -> i64 {
    if total == 0 {
        return 0;
    }
    (completed as f64 / total as f64 * 100.0 + 0.5).floor() as i64
}

/// Due date of a project: its recorded deadline, else the earliest due date of its tasks, else now.
fn project_due_date(tasks: &[TaskView], deadline: Option<&str>) -> String {
    if let Some(deadline) = deadline.filter(|deadline| !deadline.is_empty()) {
        return deadline_to_iso(deadline);
    }
    tasks
        .iter()
        .filter_map(|task| task.due_date.as_deref())
        .filter(|due| !due.is_empty())
        .min()
        .map_or_else(now_iso, str::to_owned)
}

fn group_of(project: &ProjectView) -> Value {
    project.group.as_ref().map_or(
        Value::Null,
        |group| json!({ "id": format!("group-{}", group.id), "name": group.name }),
    )
}

/// The detail of a project.
#[must_use]
pub fn project_detail(bundle: &ProjectBundle, permissions: ProjectPermissions) -> Value {
    let ProjectBundle {
        project,
        tasks,
        users,
        archived_tasks,
        milestones,
        milestones_total,
    } = bundle;
    let status = map_project_status(&project.status);
    let priority = map_priority(&project.priority);
    let responsible = responsible_of(project.responsible.as_ref(), users).map_or_else(
        || fallback_person(format!("project-{}", project.id), &project.name),
        |(id, name)| person(id, name.as_deref()),
    );
    let assignees: Vec<Value> = if users.is_empty() {
        vec![responsible.clone()]
    } else {
        users.iter().map(member_person).collect()
    };
    let active = i64::try_from(tasks.len()).unwrap_or(i64::MAX);
    let done = i64::try_from(
        tasks
            .iter()
            .filter(|task| map_task_status(&task.status) == "done")
            .count(),
    )
    .unwrap_or(i64::MAX);
    json!({
        "id": format!("project-{}", project.id),
        "title": project.name,
        "description": project.description,
        "status": status,
        "statusLabel": status_label(status),
        "priority": priority,
        "priorityLabel": priority_label(priority),
        "responsible": responsible,
        "assignees": assignees,
        "labels": [],
        "progress": percent(done + archived_tasks, active + archived_tasks),
        "dueDate": project_due_date(tasks, project.deadline.as_deref()),
        "createdAt": now_iso(),
        "budgetVoted": project.budget_voted,
        "budgetCommitted": project.budget_committed,
        "tasks": {
            "total": active + archived_tasks,
            "completed": done + archived_tasks,
            "active": active,
            "archived": archived_tasks,
        },
        "group": group_of(project),
        "members": users.iter().map(|user| project_member(user, tasks)).collect::<Vec<_>>(),
        "myRole": project.my_role,
        "milestones": milestones.iter().map(milestone).collect::<Vec<_>>(),
        "milestonesTotal": milestones_total,
        "permissions": permissions.to_json(),
    })
}

/// The detail of a project with the caller's rights on it.
#[must_use]
pub fn project_detail_for(user: &ProjectUser, bundle: &ProjectBundle) -> Value {
    let closed = super::api::is_project_closed(&bundle.project.status);
    project_detail(
        bundle,
        project_permissions(user, true, bundle.project.can_manage, closed),
    )
}

/// A project of Project API's list: its task aggregates and first members come computed.
#[must_use]
pub fn project_list_item(project: &ProjectListItemView, permissions: ProjectPermissions) -> Value {
    let status = map_project_status(&project.status);
    let priority = map_priority(&project.priority);
    let members = project.members.as_deref().unwrap_or_default();
    let responsible = responsible_of(project.responsible.as_ref(), members).map_or_else(
        || fallback_person(format!("project-{}", project.id), &project.name),
        |(id, name)| person(id, name.as_deref()),
    );
    let assignees: Vec<Value> = if members.is_empty() {
        vec![responsible.clone()]
    } else {
        members.iter().map(member_person).collect()
    };
    let due_date = match (project.deadline.as_deref(), project.due_date.as_deref()) {
        (Some(deadline), _) if !deadline.is_empty() => deadline_to_iso(deadline),
        (_, Some(due)) => due.to_owned(),
        _ => now_iso(),
    };
    json!({
        "id": format!("project-{}", project.id),
        "title": project.name,
        "description": project.description,
        "status": status,
        "statusLabel": status_label(status),
        "priority": priority,
        "priorityLabel": priority_label(priority),
        "responsible": responsible,
        "assignees": assignees,
        "members": members.iter().map(member_summary).collect::<Vec<_>>(),
        "myRole": project.my_role,
        "labels": [],
        "progress": if project.tasks_total > 0 { percent(project.tasks_completed, project.tasks_total) } else { 0 },
        "dueDate": due_date,
        "createdAt": now_iso(),
        "budgetVoted": project.budget_voted,
        "budgetCommitted": project.budget_committed,
        "tasks": {
            "total": project.tasks_total,
            "completed": project.tasks_completed,
            "active": project.tasks_total - project.tasks_completed,
            "archived": project.tasks_completed,
        },
        "permissions": permissions.to_json(),
    })
}

/// Summary of the projects page from Project API's counts over every matching project.
#[must_use]
pub fn summary_from_counts(page: &ProjectsPage) -> (Value, Map<String, Value>) {
    let status = &page.summary.by_status;
    let priority = &page.summary.by_priority;
    let by_status = match json!({
        "todo": status.todo + status.other,
        "in-progress": status.active,
        "review": status.review,
        "on-hold": status.suspended,
        "done": status.completed,
    }) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let summary = json!({
        "totalProjects": page.total,
        "projectsByStatus": by_status,
        "projectsByPriority": { "high": priority.high, "medium": priority.medium, "low": priority.low },
    });
    (summary, by_status)
}

/// Kanban columns: every column counts all the matching projects of its status, and lists the ids of the projects of
/// the current page in it.
#[must_use]
pub fn kanban_columns(projects: &[Value], counts: &Map<String, Value>) -> Vec<Value> {
    PROJECT_STATUSES
        .iter()
        .map(|status| {
            let ids: Vec<&Value> = projects
                .iter()
                .filter(|project| project["status"] == *status)
                .map(|project| &project["id"])
                .collect();
            json!({
                "status": status,
                "label": status_label(status),
                "projectIds": ids,
                "count": counts.get(*status).cloned().unwrap_or(Value::Null),
            })
        })
        .collect()
}

/// A task of a project.
#[must_use]
pub fn task_dto(task: &TaskView, users: &[ProjectUserView], permissions: TaskPermissions) -> Value {
    let status = map_task_status(&task.status);
    let responsible_user = users
        .iter()
        .find(|user| Some(user.id) == task.assigned_to)
        .or_else(|| users.first());
    let responsible = responsible_user.map_or_else(
        || fallback_person(format!("task-{}", task.id), &task.title),
        member_person,
    );
    let assignees: Vec<Value> = if task.assigned_to.is_some_and(|id| id != 0) {
        vec![responsible.clone()]
    } else {
        Vec::new()
    };
    let priority = map_priority(&task.priority);
    let mut dto = json!({
        "id": format!("task-{}", task.id),
        "title": task.title,
        "description": task.description.clone().unwrap_or_default(),
        "status": status,
        "statusLabel": status_label(status),
        "responsible": responsible,
        "assignees": assignees,
        "priority": priority,
        "priorityLabel": priority_label(priority),
        "labels": [],
        "dueDate": task.due_date.clone().unwrap_or_else(now_iso),
        "startDate": task.start_date,
        "completed": status == "done",
        "createdAt": now_iso(),
    });
    if let Some(status_id) = task.status_id {
        dto["statusId"] = json!(format!("status-{status_id}"));
    }
    if let Some(name) = &task.status_name {
        dto["statusName"] = json!(name);
    }
    dto["permissions"] = json!({
        "canView": permissions.can_view,
        "canEdit": permissions.can_edit,
        "canDelete": permissions.can_delete,
        "canUpdateStatus": permissions.can_update_status,
        "canComment": permissions.can_comment,
    });
    dto
}

/// A task with the caller's rights on it.
#[must_use]
pub fn task_dto_for(
    user: &ProjectUser,
    task: &TaskView,
    users: &[ProjectUserView],
    project_can_manage: bool,
    project_closed: bool,
) -> Value {
    task_dto(
        task,
        users,
        task_permissions(user, task.assigned_to, project_can_manage, project_closed),
    )
}

/// The tasks of a bundle with the caller's rights on them.
#[must_use]
pub fn bundle_task_dtos(user: &ProjectUser, bundle: &ProjectBundle) -> Vec<Value> {
    let closed = super::api::is_project_closed(&bundle.project.status);
    bundle
        .tasks
        .iter()
        .map(|task| task_dto_for(user, task, &bundle.users, bundle.project.can_manage, closed))
        .collect()
}

/// `{ project, taskItems }` of a bundle, every task listed.
#[must_use]
pub fn project_answer(user: &ProjectUser, bundle: &ProjectBundle) -> Value {
    json!({
        "project": project_detail_for(user, bundle),
        "taskItems": bundle_task_dtos(user, bundle),
    })
}

/// Pagination of a page.
#[must_use]
pub fn pagination(total: i64, page: i64, limit: i64) -> Value {
    let page = page.max(1);
    let limit = limit.max(1);
    json!({ "page": page, "limit": limit, "total": total, "hasNextPage": page * limit < total })
}

/// Options of the members filter: every agent once.
#[must_use]
pub fn collect_members(users: &[(i64, Option<String>)]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    users
        .iter()
        .filter(|(id, _)| seen.insert(*id))
        .map(|(id, name)| {
            let name = name.as_deref().unwrap_or("Inconnu");
            json!({ "label": name, "value": format!("user-{id}"), "name": name, "avatarUrl": Value::Null })
        })
        .collect()
}

/// An item of the activity of a project.
#[must_use]
pub fn activity_item(item: &ActivityItemView) -> Value {
    json!({
        "kind": item.kind,
        "id": format!("{}-{}", if item.kind == "comment" { "comment" } else { "history" }, item.id),
        "taskId": item.task_id.map(|id| format!("task-{id}")),
        "taskTitle": item.task_title,
        "author": item.author_id.map(|id| named_agent(id, item.author_name.as_deref())),
        "message": item.message,
        "changes": item.changes.clone().unwrap_or(Value::Null),
        "label": item.label,
        "createdAt": item.created_at,
    })
}

/// BFF category of a Project API status category.
#[must_use]
pub fn map_category(category: &str) -> Option<&'static str> {
    match category {
        "Todo" => Some("todo"),
        "InProgress" => Some("in-progress"),
        "Completed" => Some("done"),
        _ => None,
    }
}

/// Project API category of a BFF status category.
#[must_use]
pub fn category_to_backend(category: &str) -> &'static str {
    match category {
        "in-progress" => "InProgress",
        "done" => "Completed",
        _ => "Todo",
    }
}

fn with_category(mut value: Value, category: &str) -> Value {
    if let (Some(category), Value::Object(map)) = (map_category(category), &mut value) {
        map.insert("category".into(), json!(category));
    }
    value
}

/// A status of a project.
#[must_use]
pub fn project_task_status(status: &ProjectStatusView) -> Value {
    let mut value = json!({ "id": format!("status-{}", status.id), "name": status.name, "color": status.color });
    value = with_category(value, &status.category);
    value["position"] = json!(status.position);
    value["taskCount"] = json!(status.task_count);
    value
}

/// A project template.
#[must_use]
pub fn project_template(template: &ProjectTemplateView) -> Value {
    let mut statuses = template.statuses.clone();
    statuses.sort_by_key(|status| status.position);
    json!({
        "id": format!("template-{}", template.id),
        "name": template.name,
        "description": template.description,
        "isDefault": template.is_default,
        "canManage": template.can_manage,
        "statuses": statuses.iter().map(|status| {
            let mut value = with_category(json!({ "name": status.name, "color": status.color }), &status.category);
            value["position"] = json!(status.position);
            value
        }).collect::<Vec<_>>(),
        "customFields": template.custom_fields.iter().map(|field| json!({ "label": field.label, "type": field.task_type })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_like_javascript() {
        assert_eq!(percent(3, 4), 75);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(1, 8), 13);
        assert_eq!(percent(0, 0), 0);
    }

    #[test]
    fn maps_the_statuses_both_ways() {
        for status in PROJECT_STATUSES {
            assert_eq!(
                map_project_status(project_status_to_backend(status)),
                status
            );
        }
        assert_eq!(map_project_status("Error"), "todo");
        assert_eq!(map_task_status(task_status_to_backend("on-hold")), "review");
        assert_eq!(map_priority("Urgent"), "high");
        assert_eq!(map_priority("Error"), "medium");
        assert_eq!(
            priority_label(map_priority(priority_to_backend("low"))),
            "Basse"
        );
        assert_eq!(category_to_backend("done"), "Completed");
        assert_eq!(map_category("Other"), None);
        assert_eq!(pagination(0, 0, 0)["page"], 1);
    }
}
