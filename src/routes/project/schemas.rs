//! The request schemas of the project routes, checked field by field in the order of the zod schemas of the Express
//! BFF so that a 400 lists the same issues.

use std::collections::HashMap;

use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::validation::{RequestLocation, TextField};
use serde_json::{Map, Value};

use super::dates::{is_due_date, is_milestone_day, parse_js_iso};
use super::input::{
    array, boolean, check_length, has_markup, int, is_prefixed, join, js_trim, matching, object,
    one_of, query_int, strict, string, text, Issues, QueryValue,
};

pub const PROJECT_STATUS_VALUES: [&str; 5] = ["todo", "in-progress", "review", "on-hold", "done"];
const PRIORITY_VALUES: [&str; 3] = ["high", "medium", "low"];
const CATEGORY_VALUES: [&str; 3] = ["todo", "in-progress", "done"];
pub const MEMBER_ROLES: [&str; 3] = ["manager", "contributor", "reader"];

const TITLE: TextField = TextField {
    max: 255,
    min: 1,
    multiline: false,
    no_markup: true,
};
const DESCRIPTION: TextField = TextField {
    max: 5_000,
    min: 0,
    multiline: true,
    no_markup: true,
};
const STATUS_NAME: TextField = TextField {
    max: 100,
    min: 1,
    multiline: false,
    no_markup: true,
};
const TEMPLATE_DESCRIPTION: TextField = TextField {
    max: 1_000,
    min: 0,
    multiline: true,
    no_markup: true,
};

const USER_ID_MESSAGE: &str = "Expected a user-<id> identifier";
const DUE_DATE_MESSAGE: &str = "Expected a date (YYYY-MM-DD) or an ISO 8601 date-time";
const STATUS_ID_MESSAGE: &str = "Expected a status-<id> identifier";
const TASK_STATUS_MESSAGE: &str =
    "review and on-hold are not available for tasks: use todo, in-progress or done, or a statusId of the project";

fn is_user_id(value: &str) -> bool {
    is_prefixed("user", value, 1, usize::MAX)
}

fn is_person_id(value: &str) -> bool {
    value.is_empty() || is_user_id(value)
}

fn is_status_id(value: &str) -> bool {
    is_prefixed("status", value, 1, usize::MAX)
}

fn is_template_id(value: &str) -> bool {
    is_prefixed("template", value, 1, usize::MAX)
}

fn is_group_id(value: &str) -> bool {
    is_prefixed("group", value, 1, 15)
}

fn is_member_user_id(value: &str) -> bool {
    is_prefixed("user", value, 1, 15)
}

fn is_project_public_id(value: &str) -> bool {
    is_prefixed("project", value, 1, 15)
}

fn is_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_day_shape(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(index, b)| {
            if index == 4 || index == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// The JSON body, an object: zod's object check at the root.
fn root<'a>(issues: &mut Issues, body: Option<&'a Value>) -> Option<&'a Map<String, Value>> {
    object(issues, "", body)
}

/// `title`-like text field.
fn title(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<String> {
    text(issues, path, value, TITLE)
}

fn priority(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<&'static str> {
    one_of(issues, path, value, &PRIORITY_VALUES)
}

/// A task status: a project status, then neither `review` nor `on-hold`.
fn task_status(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<&'static str> {
    let status = one_of(issues, path, value, &PROJECT_STATUS_VALUES)?;
    if matches!(status, "review" | "on-hold") {
        issues.push(path, TASK_STATUS_MESSAGE);
        return None;
    }
    Some(status)
}

fn person_ids(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<Vec<String>> {
    let items = array(issues, path, value, None, None)?;
    let mut ids = Vec::with_capacity(items.len());
    let mut valid = true;
    for (index, item) in items.iter().enumerate() {
        match matching(
            issues,
            &join(path, &index.to_string()),
            Some(item),
            is_user_id,
            USER_ID_MESSAGE,
        ) {
            Some(id) => ids.push(id),
            None => valid = false,
        }
    }
    valid.then_some(ids)
}

fn labels(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<Vec<String>> {
    let items = array(issues, path, value, None, None)?;
    let mut labels = Vec::with_capacity(items.len());
    let mut valid = true;
    for (index, item) in items.iter().enumerate() {
        match title(issues, &join(path, &index.to_string()), Some(item)) {
            Some(label) => labels.push(label),
            None => valid = false,
        }
    }
    valid.then_some(labels)
}

fn due_date(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<String> {
    matching(issues, path, value, is_due_date, DUE_DATE_MESSAGE)
}

/// The value of `key` when present: `Some(None)` for an invalid one.
fn present<'a, T>(
    map: &'a Map<String, Value>,
    key: &str,
    check: impl FnOnce(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    map.get(key).map(check)
}

/// A field that is absent, `null` or a value (`null` allowed).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<T> Field<T> {
    #[must_use]
    pub const fn is_present(&self) -> bool {
        !matches!(self, Self::Absent)
    }

    #[must_use]
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------------------------------------------

/// A task created with its project.
#[derive(Debug, Clone, Default)]
pub struct TaskItemInput {
    pub title: String,
    pub status: &'static str,
    pub priority: &'static str,
    pub assignee_ids: Vec<String>,
    pub labels: Vec<String>,
    pub due_date: String,
}

/// `CreateProjectBody`, and `UpdateProjectBody` (every field optional) for a PATCH.
#[derive(Debug, Clone, Default)]
pub struct ProjectInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<&'static str>,
    pub priority: Option<&'static str>,
    pub responsible_id: Option<String>,
    pub assignee_ids: Option<Vec<String>>,
    pub labels: Option<Vec<String>>,
    pub due_date: Option<String>,
    pub task_items: Option<Vec<TaskItemInput>>,
    pub template_id: Option<String>,
    pub group_id: Option<String>,
    pub budget_voted: Field<i64>,
    pub budget_committed: Field<i64>,
}

fn task_item(issues: &mut Issues, path: &str, value: &Value) -> Option<TaskItemInput> {
    let map = object(issues, path, Some(value))?;
    let at = |key: &str| join(path, key);
    let item = TaskItemInput {
        title: title(issues, &at("title"), map.get("title")).unwrap_or_default(),
        status: task_status(issues, &at("status"), map.get("status")).unwrap_or_default(),
        priority: priority(issues, &at("priority"), map.get("priority")).unwrap_or_default(),
        assignee_ids: person_ids(issues, &at("assigneeIds"), map.get("assigneeIds"))
            .unwrap_or_default(),
        labels: labels(issues, &at("labels"), map.get("labels")).unwrap_or_default(),
        due_date: due_date(issues, &at("dueDate"), map.get("dueDate")).unwrap_or_default(),
    };
    Some(item)
}

fn budget(issues: &mut Issues, map: &Map<String, Value>, key: &str) -> Field<i64> {
    match map.get(key) {
        None => Field::Absent,
        Some(Value::Null) => Field::Null,
        value => int(issues, key, value, Some(0), None).map_or(Field::Absent, Field::Value),
    }
}

/// `CreateProjectBody` (`update: false`) or `UpdateProjectBody` (`update: true`).
///
/// # Errors
/// The 400 listing every issue.
pub fn project_body(body: Option<&Value>, update: bool) -> HttpResult<ProjectInput> {
    let mut issues = Issues::new(RequestLocation::Body);
    let Some(map) = root(&mut issues, body) else {
        issues.finish()?;
        return Ok(ProjectInput::default());
    };
    let issues = &mut issues;
    // A required field is checked even when absent; an optional one only when present.
    let field = |issues: &mut Issues,
                 key: &str,
                 check: &dyn Fn(&mut Issues, &str, Option<&Value>) -> bool| {
        if !update || map.contains_key(key) {
            check(issues, key, map.get(key));
        }
    };
    let mut input = ProjectInput::default();
    field(issues, "title", &|i, k, v| title(i, k, v).is_some());
    input.title = map.get("title").and_then(Value::as_str).map(str::to_owned);
    field(issues, "description", &|i, k, v| {
        text(i, k, v, DESCRIPTION).is_some()
    });
    input.description = map
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if !update || map.contains_key("status") {
        input.status = one_of(issues, "status", map.get("status"), &PROJECT_STATUS_VALUES);
    }
    if !update || map.contains_key("priority") {
        input.priority = priority(issues, "priority", map.get("priority"));
    }
    if !update || map.contains_key("responsibleId") {
        input.responsible_id = matching(
            issues,
            "responsibleId",
            map.get("responsibleId"),
            is_person_id,
            USER_ID_MESSAGE,
        );
    }
    if !update || map.contains_key("assigneeIds") {
        input.assignee_ids = person_ids(issues, "assigneeIds", map.get("assigneeIds"));
    }
    if !update || map.contains_key("labels") {
        input.labels = labels(issues, "labels", map.get("labels"));
    }
    if !update || map.contains_key("dueDate") {
        input.due_date = due_date(issues, "dueDate", map.get("dueDate"));
    }
    if let Some(value) = map.get("taskItems") {
        if let Some(items) = array(issues, "taskItems", Some(value), None, None) {
            input.task_items = Some(
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        task_item(issues, &join("taskItems", &index.to_string()), item)
                    })
                    .collect(),
            );
        }
    }
    if update {
        input.budget_voted = budget(issues, map, "budgetVoted");
        input.budget_committed = budget(issues, map, "budgetCommitted");
        if let Some(value) = present(map, "groupId", |value| {
            matching(
                issues,
                "groupId",
                Some(value),
                is_group_id,
                "Expected a group-<id> identifier",
            )
        }) {
            input.group_id = value;
        }
    } else {
        if let Some(value) = present(map, "templateId", |value| {
            matching(
                issues,
                "templateId",
                Some(value),
                is_template_id,
                "Expected a template-<id> identifier",
            )
        }) {
            input.template_id = value;
        }
        input.group_id = matching(
            issues,
            "groupId",
            map.get("groupId"),
            is_group_id,
            "Expected a group-<id> identifier",
        );
    }
    let issues = std::mem::replace(issues, Issues::new(RequestLocation::Body));
    issues.finish()?;
    Ok(input)
}

/// `CloseProjectBody`: the status to set, `done` by default.
///
/// # Errors
/// The 400 listing every issue.
pub fn close_body(body: Option<&Value>) -> HttpResult<&'static str> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut status = "done";
    if let Some(map) = root(&mut issues, body) {
        if map.contains_key("status") {
            status = one_of(
                &mut issues,
                "status",
                map.get("status"),
                &["done", "review", "on-hold"],
            )
            .unwrap_or("done");
        }
    }
    issues.finish()?;
    Ok(status)
}

/// `BulkDeleteProjectsBody`: the public ids.
///
/// # Errors
/// The 400 listing every issue.
pub fn bulk_delete_body(body: Option<&Value>) -> HttpResult<Vec<String>> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut ids = Vec::new();
    if let Some(map) = root(&mut issues, body) {
        if let Some(items) = array(
            &mut issues,
            "projectIds",
            map.get("projectIds"),
            Some(1),
            Some(100),
        ) {
            for (index, item) in items.iter().enumerate() {
                if let Some(id) = matching(
                    &mut issues,
                    &join("projectIds", &index.to_string()),
                    Some(item),
                    is_project_public_id,
                    "Expected a project-<id> identifier",
                ) {
                    ids.push(id);
                }
            }
        }
        strict(&mut issues, "", map, &["projectIds"]);
    }
    issues.finish()?;
    Ok(ids)
}

// ---------------------------------------------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------------------------------------------

/// `CreateTaskBody`, and `UpdateTaskBody` (every field optional).
#[derive(Debug, Clone, Default)]
pub struct TaskInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<&'static str>,
    pub priority: Option<&'static str>,
    pub responsible_id: Option<String>,
    pub assignee_ids: Option<Vec<String>>,
    pub labels: Option<Vec<String>>,
    pub due_date: Option<String>,
    pub start_date: Field<String>,
    pub status_id: Option<String>,
}

/// `CreateTaskBody` (`update: false`) or `UpdateTaskBody` (`update: true`).
///
/// # Errors
/// The 400 listing every issue.
pub fn task_body(body: Option<&Value>, update: bool) -> HttpResult<TaskInput> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut input = TaskInput::default();
    if let Some(map) = root(&mut issues, body) {
        let required = |key: &str| !update || map.contains_key(key);
        if required("title") {
            input.title = title(&mut issues, "title", map.get("title"));
        }
        if map.contains_key("description") {
            input.description = text(
                &mut issues,
                "description",
                map.get("description"),
                DESCRIPTION,
            );
        }
        if required("status") {
            input.status = task_status(&mut issues, "status", map.get("status"));
        }
        if required("priority") {
            input.priority = priority(&mut issues, "priority", map.get("priority"));
        }
        if required("responsibleId") {
            input.responsible_id = matching(
                &mut issues,
                "responsibleId",
                map.get("responsibleId"),
                is_person_id,
                USER_ID_MESSAGE,
            );
        }
        if required("assigneeIds") {
            input.assignee_ids = person_ids(&mut issues, "assigneeIds", map.get("assigneeIds"));
        }
        if required("labels") {
            input.labels = labels(&mut issues, "labels", map.get("labels"));
        }
        if required("dueDate") {
            input.due_date = due_date(&mut issues, "dueDate", map.get("dueDate"));
        }
        input.start_date = match map.get("startDate") {
            None => Field::Absent,
            Some(Value::Null) => Field::Null,
            value => due_date(&mut issues, "startDate", value).map_or(Field::Absent, Field::Value),
        };
        if map.contains_key("statusId") {
            input.status_id = matching(
                &mut issues,
                "statusId",
                map.get("statusId"),
                is_status_id,
                STATUS_ID_MESSAGE,
            );
        }
    }
    issues.finish()?;
    Ok(input)
}

/// `UpdateTaskStatusBody`: a status or a `statusId`.
///
/// # Errors
/// The 400 listing every issue.
pub fn task_status_body(
    body: Option<&Value>,
) -> HttpResult<(Option<&'static str>, Option<String>)> {
    let mut issues = Issues::new(RequestLocation::Body);
    let (mut status, mut status_id) = (None, None);
    if let Some(map) = root(&mut issues, body) {
        if map.contains_key("status") {
            status = task_status(&mut issues, "status", map.get("status"));
        }
        if map.contains_key("statusId") {
            status_id = matching(
                &mut issues,
                "statusId",
                map.get("statusId"),
                is_status_id,
                STATUS_ID_MESSAGE,
            );
        }
        // The refinement of the object runs once its fields are valid.
        if issues.is_empty() && status.is_none() && status_id.is_none() {
            issues.push("", "Give status or statusId");
        }
    }
    issues.finish()?;
    Ok((status, status_id))
}

/// A comment message: trimmed, then 1 to 2000 characters without `<` or `>`.
fn comment_message(issues: &mut Issues, value: Option<&Value>) -> Option<String> {
    let message = js_trim(string(issues, "message", value)?).to_owned();
    let length_ok = check_length(issues, "message", &message, 1, 2_000);
    let markup_ok = !has_markup(&message);
    if !markup_ok {
        issues.push("message", "Must not contain < or >");
    }
    (length_ok && markup_ok).then_some(message)
}

/// `TaskCommentBody` (`strict: false`) or `ProjectCommentBody` (`strict: true`): the trimmed message.
///
/// # Errors
/// The 400 listing every issue.
pub fn comment_body(body: Option<&Value>, strict_object: bool) -> HttpResult<String> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut message = String::new();
    if let Some(map) = root(&mut issues, body) {
        message = comment_message(&mut issues, map.get("message")).unwrap_or_default();
        if strict_object {
            strict(&mut issues, "", map, &["message"]);
        }
    }
    issues.finish()?;
    Ok(message)
}

// ---------------------------------------------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------------------------------------------

/// `page` and `limit` of a paged read, `None` when absent.
///
/// # Errors
/// The 400 listing every issue.
pub fn page_query(
    query: &HashMap<String, QueryValue>,
    max_page: i64,
    max_limit: i64,
) -> HttpResult<(Option<i64>, Option<i64>)> {
    let mut issues = Issues::new(RequestLocation::Query);
    let page = query_int(&mut issues, query, "page", 1, max_page);
    let limit = query_int(&mut issues, query, "limit", 1, max_limit);
    issues.finish()?;
    Ok((page, limit))
}

/// `ProjectsPageQuery`.
#[derive(Debug, Clone, Default)]
pub struct ProjectsPageQuery {
    pub q: Option<String>,
    pub status: Option<&'static str>,
    pub priority: Option<&'static str>,
    pub due_before: Option<String>,
    pub due_after: Option<String>,
    pub view: Option<&'static str>,
    pub page: Option<i64>,
    pub limit: Option<i64>,
}

/// # Errors
/// The 400 listing every issue.
pub fn projects_page_query(query: &HashMap<String, QueryValue>) -> HttpResult<ProjectsPageQuery> {
    let mut issues = Issues::new(RequestLocation::Query);
    let value = |key: &str| query.get(key).map(QueryValue::to_json);
    let mut parsed = ProjectsPageQuery::default();
    if let Some(q) = value("q") {
        if let Some(text) = string(&mut issues, "q", Some(&q)) {
            if check_length(&mut issues, "q", text, 0, 255) {
                parsed.q = Some(text.to_owned());
            }
        }
    }
    if let Some(status) = value("status") {
        parsed.status = one_of(
            &mut issues,
            "status",
            Some(&status),
            &["all", "todo", "in-progress", "review", "on-hold", "done"],
        );
    }
    if let Some(priority) = value("priority") {
        parsed.priority = one_of(
            &mut issues,
            "priority",
            Some(&priority),
            &["all", "high", "medium", "low"],
        );
    }
    for (key, slot) in [
        ("dueBefore", &mut parsed.due_before),
        ("dueAfter", &mut parsed.due_after),
    ] {
        if let Some(date) = value(key) {
            *slot = matching(
                &mut issues,
                key,
                Some(&date),
                |text| parse_js_iso(text).is_some(),
                "Expected a date",
            );
        }
    }
    if let Some(view) = value("view") {
        parsed.view = one_of(
            &mut issues,
            "view",
            Some(&view),
            &["kanban", "grid", "table"],
        );
    }
    parsed.page = query_int(&mut issues, query, "page", 1, 10_000);
    parsed.limit = query_int(&mut issues, query, "limit", 1, 500);
    issues.finish()?;
    Ok(parsed)
}

/// `moveTo` of `DeleteProjectStatusQuery`.
///
/// # Errors
/// The 400 listing every issue.
pub fn move_to_query(query: &HashMap<String, QueryValue>) -> HttpResult<Option<String>> {
    let mut issues = Issues::new(RequestLocation::Query);
    let move_to = query
        .get("moveTo")
        .map(QueryValue::to_json)
        .and_then(|value| {
            matching(
                &mut issues,
                "moveTo",
                Some(&value),
                is_status_id,
                STATUS_ID_MESSAGE,
            )
        });
    issues.finish()?;
    Ok(move_to)
}

// ---------------------------------------------------------------------------------------------------------------
// Statuses and templates
// ---------------------------------------------------------------------------------------------------------------

/// A status of a project or of a template.
#[derive(Debug, Clone, Default)]
pub struct StatusInput {
    pub name: Option<String>,
    pub color: Option<String>,
    pub category: Option<&'static str>,
    pub position: Option<i64>,
}

fn status_fields(
    issues: &mut Issues,
    path: &str,
    map: &Map<String, Value>,
    update: bool,
    with_position: bool,
) -> StatusInput {
    let at = |key: &str| join(path, key);
    let mut input = StatusInput::default();
    if !update || map.contains_key("name") {
        input.name = text(issues, &at("name"), map.get("name"), STATUS_NAME);
    }
    if map.contains_key("color") {
        input.color = matching(
            issues,
            &at("color"),
            map.get("color"),
            is_color,
            "Expected # followed by 6 hexadecimal digits",
        );
    }
    if !update || map.contains_key("category") {
        input.category = one_of(
            issues,
            &at("category"),
            map.get("category"),
            &CATEGORY_VALUES,
        );
    }
    if with_position {
        if map.contains_key("position") {
            input.position = int(issues, &at("position"), map.get("position"), Some(0), None);
        }
        strict(
            issues,
            path,
            map,
            &["name", "color", "category", "position"],
        );
    } else {
        strict(issues, path, map, &["name", "color", "category"]);
    }
    input
}

/// `CreateProjectTaskStatusBody` (`update: false`) or `UpdateProjectTaskStatusBody` (`update: true`).
///
/// # Errors
/// The 400 listing every issue.
pub fn status_body(body: Option<&Value>, update: bool) -> HttpResult<StatusInput> {
    let mut issues = Issues::new(RequestLocation::Body);
    let input = root(&mut issues, body)
        .map(|map| status_fields(&mut issues, "", map, update, true))
        .unwrap_or_default();
    issues.finish()?;
    Ok(input)
}

/// `CreateProjectTemplateBody` / `UpdateProjectTemplateBody`.
#[derive(Debug, Clone, Default)]
pub struct TemplateInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub statuses: Option<Vec<StatusInput>>,
}

/// # Errors
/// The 400 listing every issue.
pub fn template_body(body: Option<&Value>, update: bool) -> HttpResult<TemplateInput> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut input = TemplateInput::default();
    if let Some(map) = root(&mut issues, body) {
        if !update || map.contains_key("name") {
            input.name = text(&mut issues, "name", map.get("name"), STATUS_NAME);
        }
        if map.contains_key("description") {
            input.description = text(
                &mut issues,
                "description",
                map.get("description"),
                TEMPLATE_DESCRIPTION,
            );
        }
        if !update || map.contains_key("statuses") {
            if let Some(items) = array(
                &mut issues,
                "statuses",
                map.get("statuses"),
                Some(1),
                Some(30),
            ) {
                let mut statuses = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let path = join("statuses", &index.to_string());
                    if let Some(status) = object(&mut issues, &path, Some(item)) {
                        statuses.push(status_fields(&mut issues, &path, status, false, false));
                    }
                }
                input.statuses = Some(statuses);
            }
        }
        strict(&mut issues, "", map, &["name", "description", "statuses"]);
    }
    issues.finish()?;
    Ok(input)
}

// ---------------------------------------------------------------------------------------------------------------
// Members and milestones
// ---------------------------------------------------------------------------------------------------------------

/// `userId` of `ProjectMemberParams`.
///
/// # Errors
/// The 400 of the params.
pub fn member_params(user_id: &str) -> HttpResult<()> {
    let mut issues = Issues::new(RequestLocation::Params);
    matching(
        &mut issues,
        "userId",
        Some(&Value::String(user_id.to_owned())),
        is_member_user_id,
        USER_ID_MESSAGE,
    );
    issues.finish()
}

/// `AddProjectMemberBody`: the agent and their role.
///
/// # Errors
/// The 400 listing every issue.
pub fn add_member_body(body: Option<&Value>) -> HttpResult<(String, Option<&'static str>)> {
    let mut issues = Issues::new(RequestLocation::Body);
    let (mut user_id, mut role) = (String::new(), None);
    if let Some(map) = root(&mut issues, body) {
        user_id = matching(
            &mut issues,
            "userId",
            map.get("userId"),
            is_member_user_id,
            USER_ID_MESSAGE,
        )
        .unwrap_or_default();
        if map.contains_key("role") {
            role = one_of(&mut issues, "role", map.get("role"), &MEMBER_ROLES);
        }
        strict(&mut issues, "", map, &["userId", "role"]);
    }
    issues.finish()?;
    Ok((user_id, role))
}

/// `UpdateProjectMemberBody`: the role.
///
/// # Errors
/// The 400 listing every issue.
pub fn update_member_body(body: Option<&Value>) -> HttpResult<&'static str> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut role = "";
    if let Some(map) = root(&mut issues, body) {
        role = one_of(&mut issues, "role", map.get("role"), &MEMBER_ROLES).unwrap_or_default();
        strict(&mut issues, "", map, &["role"]);
    }
    issues.finish()?;
    Ok(role)
}

/// `CreateMilestoneBody` / `UpdateMilestoneBody`.
#[derive(Debug, Clone, Default)]
pub struct MilestoneInput {
    pub title: Option<String>,
    pub due_date: Option<String>,
    pub reached: Option<bool>,
}

/// A milestone day: its shape, then a real calendar day (both rules are reported for a value of another shape).
fn milestone_day(issues: &mut Issues, value: Option<&Value>) -> Option<String> {
    const MESSAGE: &str = "Expected a date (YYYY-MM-DD)";
    let day = string(issues, "dueDate", value)?;
    let shaped = is_day_shape(day);
    if !shaped {
        issues.push("dueDate", MESSAGE);
    }
    if !is_milestone_day(day) {
        issues.push("dueDate", MESSAGE);
        return None;
    }
    shaped.then(|| day.to_owned())
}

/// # Errors
/// The 400 listing every issue.
pub fn milestone_body(body: Option<&Value>, update: bool) -> HttpResult<MilestoneInput> {
    let mut issues = Issues::new(RequestLocation::Body);
    let mut input = MilestoneInput::default();
    if let Some(map) = root(&mut issues, body) {
        if !update || map.contains_key("title") {
            input.title = title(&mut issues, "title", map.get("title"));
        }
        if !update || map.contains_key("dueDate") {
            input.due_date = milestone_day(&mut issues, map.get("dueDate"));
        }
        if map.contains_key("reached") {
            input.reached = boolean(&mut issues, "reached", map.get("reached"));
        }
        strict(&mut issues, "", map, &["title", "dueDate", "reached"]);
    }
    issues.finish()?;
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn details(error: mairie360_bffs_lib::errors::HttpError) -> Vec<(String, String)> {
        error
            .details
            .into_iter()
            .map(|detail| (detail.path.unwrap_or_default(), detail.message))
            .collect()
    }

    #[test]
    fn reports_the_issues_in_schema_order() {
        let error =
            project_body(Some(&json!({"title": "", "status": "x", "a": 1})), false).unwrap_err();
        let paths: Vec<String> = details(error).into_iter().map(|(path, _)| path).collect();
        assert_eq!(
            paths,
            [
                "body.title",
                "body.description",
                "body.status",
                "body.priority",
                "body.responsibleId",
                "body.assigneeIds",
                "body.labels",
                "body.dueDate",
                "body.groupId"
            ]
        );
        assert_eq!(
            details(project_body(None, true).unwrap_err()),
            [(
                "body".to_owned(),
                "Invalid input: expected object, received undefined".to_owned()
            )]
        );
        let update = project_body(
            Some(&json!({"budgetVoted": null, "budgetCommitted": 5})),
            true,
        )
        .unwrap();
        assert_eq!(
            (update.budget_voted, update.budget_committed),
            (Field::Null, Field::Value(5))
        );
    }

    #[test]
    fn checks_the_milestone_days_twice_like_zod() {
        assert_eq!(
            details(
                milestone_body(Some(&json!({"title": "a", "dueDate": "x"})), false).unwrap_err()
            )
            .len(),
            2
        );
        assert_eq!(
            details(
                milestone_body(Some(&json!({"title": "a", "dueDate": "2026-02-30"})), false)
                    .unwrap_err()
            )
            .len(),
            1
        );
        assert!(
            milestone_body(Some(&json!({"title": "a", "dueDate": "2026-02-28"})), false).is_ok()
        );
    }

    #[test]
    fn refines_the_task_status_body_once_its_fields_are_valid() {
        assert_eq!(
            details(task_status_body(Some(&json!({}))).unwrap_err()),
            [("body".to_owned(), "Give status or statusId".to_owned())]
        );
        assert_eq!(
            details(task_status_body(Some(&json!({"status": "review"}))).unwrap_err()),
            [("body.status".to_owned(), TASK_STATUS_MESSAGE.to_owned())]
        );
        assert_eq!(close_body(Some(&json!({}))).unwrap(), "done");
        assert!(close_body(Some(&json!({"status": null}))).is_err());
    }
}
