//! `GET /projects-tasks`: the pending tasks of the caller across every project they can see.
//!
//! One page of Project API's `GET /api/v1/tasks/`, which only lists the tasks of the projects visible to the caller
//! (the projects of `GET /projects-page`): a task of a project the caller cannot see is never listed. The scope is the
//! one of the dashboard summary (`/dashboard/bootstrap`): Admin, Maire and Responsable see every task of a visible
//! project, anyone else their own.

use actix_web::{HttpRequest, HttpResponse};
use mairie360_bffs_lib::errors::HttpResult;
use serde::Deserialize;
use serde_json::{json, Value};

use super::api::{decode, project, Call, Caller};
use super::context::ProjectUser;
use super::input::query_of;
use super::mapping::{
    map_priority, map_task_status, pagination, priority_label, status_label, task_assignee,
};
use super::schemas::page_query;

const STATUSES: &[u16] = &[400, 401, 404, 500, 502, 503];
const DEFAULT_LIMIT: i64 = 20;

/// A task of Project API's cross-project list: the fields of a project's task and the project it belongs to.
#[derive(Debug, Deserialize)]
struct PendingTaskView {
    id: i64,
    title: String,
    status: String,
    #[serde(default)]
    status_name: Option<String>,
    priority: String,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    assigned_to: Option<i64>,
    #[serde(default)]
    assigned_to_name: Option<String>,
    project_id: i64,
    project_name: String,
}

#[derive(Debug, Deserialize)]
struct PendingTasksPage {
    tasks: Vec<PendingTaskView>,
    total: i64,
}

/// A task as the « Mes tâches » view shows it.
fn pending_task(task: &PendingTaskView, caller_id: i64) -> Value {
    let status = map_task_status(&task.status);
    let priority = map_priority(&task.priority);
    let mut item = json!({
        "id": format!("task-{}", task.id),
        "title": task.title,
        "status": status,
        "statusLabel": status_label(status),
        "priority": priority,
        "priorityLabel": priority_label(priority),
        // No deadline is an empty string, as on the dashboard (the front reads « Sans échéance »).
        "dueDate": task.due_date.clone().unwrap_or_default(),
        "projectId": format!("project-{}", task.project_id),
        "projectName": task.project_name,
        "assignee": task_assignee(task.assigned_to, task.assigned_to_name.as_deref()),
        "assignedToMe": task.assigned_to == Some(caller_id),
    });
    if let Some(name) = &task.status_name {
        item["statusName"] = json!(name);
    }
    item
}

/// `GET /projects-tasks`.
pub async fn pending_tasks(req: HttpRequest, user: ProjectUser) -> HttpResult<HttpResponse> {
    let (page, limit) = page_query(&query_of(&req), 100_000, 100)?;
    let (page, limit) = (page.unwrap_or(1), limit.unwrap_or(DEFAULT_LIMIT));
    let caller = Caller::of(&user, STATUSES);

    let mut call = Call::get("/api/v1/tasks/".to_owned())
        .query("limit", limit)
        .query("offset", (page - 1) * limit);
    if !user.can_manage_projects() {
        call = call.query("assigned_to", user.id);
    }
    let answer: PendingTasksPage = decode(project(&caller, call).await?.unwrap_or(Value::Null))?;

    let tasks: Vec<Value> = answer
        .tasks
        .iter()
        .map(|task| pending_task(task, user.id))
        .collect();
    Ok(HttpResponse::Ok().json(json!({
        "tasks": tasks,
        "pagination": pagination(answer.total, page, limit),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(overrides: Value) -> PendingTaskView {
        let mut base = json!({"id": 87, "title": "Consult the residents", "status": "InProgress", "priority": "High",
            "due_date": "2026-10-15T00:00:00Z", "assigned_to": 42, "project_id": 12, "project_name": "Market square"});
        for (key, value) in overrides.as_object().into_iter().flatten() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn mair_1495_a_task_carries_its_project_status_priority_and_due_date() {
        let item = pending_task(&view(json!({"status_name": "En cours"})), 42);
        assert_eq!(item["id"], "task-87");
        assert_eq!(item["projectId"], "project-12");
        assert_eq!(item["projectName"], "Market square");
        assert_eq!(item["status"], "in-progress");
        assert_eq!(item["statusName"], "En cours");
        assert_eq!(item["priority"], "high");
        assert_eq!(item["priorityLabel"], "Haute");
        assert_eq!(item["dueDate"], "2026-10-15T00:00:00Z");
        assert_eq!(item["assignedToMe"], true);
    }

    #[test]
    fn mair_1495_a_task_without_deadline_or_assignee_is_not_mine_and_has_an_empty_due_date() {
        let item = pending_task(
            &view(json!({"due_date": null, "assigned_to": null, "priority": "Urgent"})),
            42,
        );
        assert_eq!(item["dueDate"], "");
        assert_eq!(item["assignedToMe"], false);
        assert_eq!(item["priority"], "high");
        assert!(item.get("statusName").is_none());
    }

    #[test]
    fn mair_1513_a_task_names_its_assignee() {
        for (overrides, expected) in [
            (
                json!({"assigned_to_name": "Marie Dupont"}),
                json!({"id": "user-42", "name": "Marie Dupont"}),
            ),
            // An API that does not send the name yet.
            (json!({}), json!({"id": "user-42", "name": "Inconnu"})),
            (json!({"assigned_to": null}), Value::Null),
            (
                json!({"assigned_to": null, "assigned_to_name": null}),
                Value::Null,
            ),
        ] {
            let item = pending_task(&view(overrides), 7);
            assert_eq!(item.get("assignee"), Some(&expected));
            assert_eq!(item["assignedToMe"], false);
        }
    }
}
