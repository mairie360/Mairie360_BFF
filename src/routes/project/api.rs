//! Project API and Core API calls of the project module. Every project datum comes from Project API and the directory
//! of agents from Core API: the BFF reads no database.
//!
//! A call is made on behalf of the caller (their Bearer token is forwarded) with the error statuses its route declares:
//! 401 without a session, 503 when the API is not configured, a declared upstream 4xx relayed, anything else 502.

use futures_util::future::try_join;
use mairie360_bffs_lib::concurrency::{
    map_with_concurrency, read_offset_pages, OffsetPages, DEFAULT_CONCURRENCY,
};
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::upstream::{
    upstream_error, with_authorization, with_retry, RetryOptions, UpstreamError,
};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::context::{ProjectUser, UPSTREAM_TIMEOUT};

const PROJECT_API: &str = "PROJECT_API";
const CORE_API: &str = "CORE_API";

/// Body of the `409` answered for a write on a closed project, as Project API words it.
pub const PROJECT_CLOSED_MESSAGE: &str = "Project is closed.";

/// Page size asked of Project API's paginated lists: its maximum.
pub const PAGE_SIZE: usize = 500;

/// The session-bound request an upstream call is made for and the error statuses its route declares.
#[derive(Debug, Clone)]
pub struct Caller {
    pub authorization: String,
    pub declared: &'static [u16],
}

impl Caller {
    #[must_use]
    pub fn of(user: &ProjectUser, declared: &'static [u16]) -> Self {
        Self {
            authorization: user.authorization.clone(),
            declared,
        }
    }
}

/// Method of an upstream call.
#[derive(Debug, Clone, Copy)]
enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

/// One upstream call.
#[derive(Debug, Clone)]
pub struct Call {
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Value>,
    /// Read the JSON answer (otherwise its body is ignored).
    read: bool,
    /// Idempotent read: retried once on a transient failure.
    retry: bool,
    /// An upstream 404 is `None` (not an error).
    missing: bool,
    /// Upstream statuses relayed on top of the route's ones.
    extra_declared: &'static [u16],
}

impl Call {
    fn new(method: Method, path: String) -> Self {
        Self {
            method,
            path,
            query: Vec::new(),
            body: None,
            read: true,
            retry: false,
            missing: false,
            extra_declared: &[],
        }
    }

    /// A read, retried once on a transient failure.
    #[must_use]
    pub fn get(path: String) -> Self {
        Self {
            retry: true,
            ..Self::new(Method::Get, path)
        }
    }

    #[must_use]
    pub fn post(path: String, body: Value) -> Self {
        Self::new(Method::Post, path).body(body)
    }

    #[must_use]
    pub fn patch(path: String, body: Value) -> Self {
        Self::new(Method::Patch, path).body(body)
    }

    #[must_use]
    pub fn delete(path: String) -> Self {
        Self::new(Method::Delete, path)
    }

    #[must_use]
    pub fn body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    #[must_use]
    pub fn query(mut self, key: &'static str, value: impl ToString) -> Self {
        self.query.push((key, value.to_string()));
        self
    }

    /// The body of the answer is not read.
    #[must_use]
    pub const fn ignore_answer(mut self) -> Self {
        self.read = false;
        self
    }

    /// An upstream 404 reads as `None`.
    #[must_use]
    pub const fn missing_is_none(mut self) -> Self {
        self.missing = true;
        self
    }

    #[must_use]
    pub const fn also_declared(mut self, statuses: &'static [u16]) -> Self {
        self.extra_declared = statuses;
        self
    }
}

async fn send(service: &str, caller: &Caller, call: &Call) -> Result<Option<Value>, UpstreamError> {
    let api = with_authorization(service, caller.authorization.clone()).timeout(UPSTREAM_TIMEOUT);
    let mut request = match call.method {
        Method::Get => api.get(&call.path),
        Method::Post => api.post(&call.path),
        Method::Patch => api.patch(&call.path),
        Method::Delete => api.delete(&call.path),
    };
    if !call.query.is_empty() {
        request = request.query(&call.query);
    }
    if let Some(body) = &call.body {
        request = request.json(body);
    }
    let answer = if call.read {
        request.send_json::<Value>().await.map(Some)
    } else {
        request.send_empty().await.map(|()| Some(Value::Null))
    };
    match answer {
        Err(error) if call.missing && error.status() == Some(404) => Ok(None),
        other => other,
    }
}

/// A relayed `409` whose Project API body is `Project is closed.` (as text or as a JSON string).
fn is_project_closed_refusal(error: &UpstreamError) -> bool {
    error.status() == Some(409)
        && error.body().is_some_and(|body| {
            body == PROJECT_CLOSED_MESSAGE.as_bytes()
                || serde_json::from_slice::<Value>(body)
                    .is_ok_and(|value| value == Value::String(PROJECT_CLOSED_MESSAGE.to_owned()))
        })
}

async fn call_service(service: &str, caller: &Caller, call: Call) -> HttpResult<Option<Value>> {
    let result = if call.retry {
        with_retry(|| send(service, caller, &call), RetryOptions::default()).await
    } else {
        send(service, caller, &call).await
    };
    result.map_err(|error| {
        let declared: Vec<u16> = caller
            .declared
            .iter()
            .chain(call.extra_declared)
            .copied()
            .collect();
        let mapped = upstream_error(service, &error, &declared);
        // The message of a closed project is kept (a relayed error otherwise gets a generic one), so that the fronts
        // tell a closed project from the other conflicts.
        if service == PROJECT_API && mapped.status == 409 && is_project_closed_refusal(&error) {
            let mut closed = HttpError::with_message(409, PROJECT_CLOSED_MESSAGE);
            closed.cause = mapped.cause;
            closed
        } else {
            mapped
        }
    })
}

/// A Project API call; `None` only for a 404 of a `missing_is_none` call.
///
/// # Errors
/// See the module documentation.
pub async fn project(caller: &Caller, call: Call) -> HttpResult<Option<Value>> {
    call_service(PROJECT_API, caller, call).await
}

/// A Core API call.
///
/// # Errors
/// See the module documentation.
pub async fn core(caller: &Caller, call: Call) -> HttpResult<Option<Value>> {
    call_service(CORE_API, caller, call).await
}

/// An answer read into `T`; an answer of another shape is an unexpected failure (500), as the Express BFF failed on
/// it while mapping it.
///
/// # Errors
/// 500 when the answer does not have the expected shape.
pub fn decode<T: DeserializeOwned>(value: Value) -> HttpResult<T> {
    serde_json::from_value(value).map_err(|error| {
        HttpError::new(500).cause(format!(
            "unexpected upstream answer shape: {:?}",
            error.classify()
        ))
    })
}

async fn project_json<T: DeserializeOwned>(caller: &Caller, call: Call) -> HttpResult<T> {
    decode(project(caller, call).await?.unwrap_or(Value::Null))
}

async fn project_optional<T: DeserializeOwned>(
    caller: &Caller,
    call: Call,
) -> HttpResult<Option<T>> {
    project(caller, call.missing_is_none())
        .await?
        .map(decode)
        .transpose()
}

async fn project_write(caller: &Caller, call: Call) -> HttpResult<()> {
    project(caller, call.ignore_answer()).await.map(drop)
}

// ---------------------------------------------------------------------------------------------------------------
// Project API models (only the fields the BFF reads)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct GroupRef {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Responsible {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectView {
    #[serde(default)]
    pub budget_committed: Option<i64>,
    #[serde(default)]
    pub budget_voted: Option<i64>,
    pub can_manage: bool,
    #[serde(default)]
    pub deadline: Option<String>,
    pub description: String,
    #[serde(default)]
    pub group: Option<GroupRef>,
    pub id: i64,
    #[serde(default)]
    pub my_role: Option<String>,
    pub name: String,
    pub priority: String,
    #[serde(default)]
    pub responsible: Option<Responsible>,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaskView {
    #[serde(default)]
    pub assigned_to: Option<i64>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    pub id: i64,
    pub priority: String,
    #[serde(default)]
    pub start_date: Option<String>,
    pub status: String,
    #[serde(default)]
    pub status_id: Option<i64>,
    #[serde(default)]
    pub status_name: Option<String>,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectUserView {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MilestoneView {
    pub due_date: String,
    pub id: i64,
    pub reached: bool,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GetProjectResult {
    milestones: Vec<MilestoneView>,
    milestones_total: i64,
    project: ProjectView,
    tasks: Vec<TaskView>,
    tasks_archived: i64,
    tasks_total: usize,
    users: Vec<ProjectUserView>,
    users_total: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectHead {
    project: ProjectView,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectListItemView {
    #[serde(default)]
    pub budget_committed: Option<i64>,
    #[serde(default)]
    pub budget_voted: Option<i64>,
    pub can_manage: bool,
    #[serde(default)]
    pub deadline: Option<String>,
    pub description: String,
    #[serde(default)]
    pub due_date: Option<String>,
    pub id: i64,
    #[serde(default)]
    pub members: Option<Vec<ProjectUserView>>,
    #[serde(default)]
    pub my_role: Option<String>,
    pub name: String,
    pub priority: String,
    #[serde(default)]
    pub responsible: Option<Responsible>,
    pub status: String,
    pub tasks_completed: i64,
    pub tasks_total: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StatusCounts {
    pub active: i64,
    pub completed: i64,
    pub other: i64,
    pub review: i64,
    pub suspended: i64,
    pub todo: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PriorityCounts {
    pub high: i64,
    pub low: i64,
    pub medium: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectsSummary {
    pub by_priority: PriorityCounts,
    pub by_status: StatusCounts,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectsPage {
    pub projects: Vec<ProjectListItemView>,
    pub summary: ProjectsSummary,
    pub total: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArchivedTasks {
    pub tasks: Vec<TaskView>,
    pub total: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectUsersPage {
    users: Vec<ProjectUserView>,
    total: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MilestonesPage {
    pub milestones: Vec<MilestoneView>,
    pub total: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActivityItemView {
    #[serde(default)]
    pub author_id: Option<i64>,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub changes: Option<Value>,
    pub created_at: String,
    pub id: i64,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub task_id: Option<i64>,
    #[serde(default)]
    pub task_title: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityItemView>,
    pub total: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BulkDeleteItem {
    pub id: i64,
    pub status: Value,
}

#[derive(Debug, Clone, Deserialize)]
struct BulkDeleteResult {
    results: Vec<BulkDeleteItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectStatusView {
    pub category: String,
    pub color: String,
    pub id: i64,
    pub name: String,
    pub position: i64,
    pub task_count: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectStatuses {
    statuses: Vec<ProjectStatusView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TemplateStatusView {
    pub category: String,
    pub color: String,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TemplateFieldView {
    pub label: String,
    pub task_type: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectTemplateView {
    pub can_manage: bool,
    pub custom_fields: Vec<TemplateFieldView>,
    #[serde(default)]
    pub description: Option<String>,
    pub id: i64,
    pub is_default: bool,
    pub name: String,
    pub statuses: Vec<TemplateStatusView>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectTemplates {
    templates: Vec<ProjectTemplateView>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectGroups {
    groups: Vec<GroupRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectWithoutGroupView {
    #[serde(default)]
    pub created_at: Option<String>,
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ProjectsWithoutGroup {
    projects: Vec<ProjectWithoutGroupView>,
}

#[derive(Debug, Clone, Deserialize)]
struct DirectoryUser {
    first_name: String,
    id: i64,
    last_name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Directory {
    users: Vec<DirectoryUser>,
}

// ---------------------------------------------------------------------------------------------------------------
// Reads and writes
// ---------------------------------------------------------------------------------------------------------------

/// A project visible to the caller, its tasks, members and first milestones.
#[derive(Debug, Clone)]
pub struct ProjectBundle {
    pub project: ProjectView,
    /// Its active tasks: a completed task is archived and only counted in `archived_tasks`.
    pub tasks: Vec<TaskView>,
    pub users: Vec<ProjectUserView>,
    pub archived_tasks: i64,
    pub milestones: Vec<MilestoneView>,
    pub milestones_total: i64,
}

fn project_path(project_id: i64) -> String {
    format!("/api/v1/projects/{project_id}/")
}

async fn project_page(
    caller: &Caller,
    project_id: i64,
    limit: usize,
    offset: usize,
) -> HttpResult<Option<GetProjectResult>> {
    project_optional(
        caller,
        Call::get(project_path(project_id))
            .query("limit", limit)
            .query("offset", offset),
    )
    .await
}

/// A project visible to the caller, or `None` when it does not exist or is not visible to them (404). Once the first
/// page gives the totals, the other task pages and the members are read in parallel.
///
/// # Errors
/// The failure of a read.
pub async fn get_project_bundle(
    caller: &Caller,
    project_id: i64,
) -> HttpResult<Option<ProjectBundle>> {
    let Some(first) = project_page(caller, project_id, PAGE_SIZE, 0).await? else {
        return Ok(None);
    };
    // The pages step by the size Project API actually served, whatever limit it applied.
    let served = first.tasks.len();
    let offsets: Vec<usize> = if served > 0 {
        (1..)
            .map(|page| page * served)
            .take_while(|offset| *offset < first.tasks_total)
            .collect()
    } else {
        Vec::new()
    };
    let read_users = async {
        if first.users.len() < first.users_total {
            list_project_users(caller, project_id).await
        } else {
            Ok(first.users.clone())
        }
    };
    let (pages, users) = try_join(
        map_with_concurrency(offsets, DEFAULT_CONCURRENCY, |offset| {
            project_page(caller, project_id, PAGE_SIZE, offset)
        }),
        read_users,
    )
    .await?;
    // A project deleted between two pages ends the list where it stopped.
    let mut tasks = first.tasks;
    for page in pages {
        match page {
            Some(page) if !page.tasks.is_empty() => tasks.extend(page.tasks),
            _ => break,
        }
    }
    Ok(Some(ProjectBundle {
        project: first.project,
        tasks,
        users,
        archived_tasks: first.tasks_archived,
        milestones: first.milestones,
        milestones_total: first.milestones_total,
    }))
}

/// Whether a project is closed (`Completed`): read-only until one of its managers reopens it.
#[must_use]
pub fn is_project_closed(status: &str) -> bool {
    status == "Completed"
}

/// The caller's rights on a project they see, and whether it is closed.
#[derive(Debug, Clone, Copy)]
pub struct ProjectRights {
    pub can_manage: bool,
    pub closed: bool,
}

/// Whether the caller manages a project (their role, or else Project API's `can_manage`) and whether it is closed,
/// read with a single task. A project that is not visible reads as open and unmanaged. A manager role skips the read
/// unless `read_closed` asks for the closed state.
///
/// # Errors
/// The failure of the read.
pub async fn caller_project_rights(
    caller: &Caller,
    user: &ProjectUser,
    project_id: i64,
    read_closed: bool,
) -> HttpResult<ProjectRights> {
    let by_role = user.can_manage_projects();
    if by_role && !read_closed {
        return Ok(ProjectRights {
            can_manage: true,
            closed: false,
        });
    }
    let head: Option<ProjectHead> = project_optional(
        caller,
        Call::get(project_path(project_id))
            .query("limit", 1)
            .query("offset", 0),
    )
    .await?;
    Ok(head.map_or(
        ProjectRights {
            can_manage: by_role,
            closed: false,
        },
        |head| ProjectRights {
            can_manage: by_role || head.project.can_manage,
            closed: is_project_closed(&head.project.status),
        },
    ))
}

/// One page of the projects visible to the caller that match `query`, with the counts of every match.
///
/// # Errors
/// The failure of the read.
pub async fn list_projects_page(
    caller: &Caller,
    query: Vec<(&'static str, String)>,
) -> HttpResult<ProjectsPage> {
    let mut call = Call::get("/api/v1/projects/".to_owned());
    call.query = query;
    project_json(caller, call).await
}

fn task_path(project_id: i64, task_id: i64) -> String {
    format!("/api/v1/projects/{project_id}/tasks/{task_id}/")
}

/// One task of a project visible to the caller, or `None` (404).
///
/// # Errors
/// The failure of the read.
pub async fn get_project_task(
    caller: &Caller,
    project_id: i64,
    task_id: i64,
) -> HttpResult<Option<TaskView>> {
    project_optional(caller, Call::get(task_path(project_id, task_id))).await
}

/// A task of a project and every member of the project, read in parallel.
///
/// # Errors
/// The failure of a read.
pub async fn get_task_with_members(
    caller: &Caller,
    project_id: i64,
    task_id: i64,
) -> HttpResult<Option<(TaskView, Vec<ProjectUserView>)>> {
    let (task, users) = try_join(
        get_project_task(caller, project_id, task_id),
        list_project_users(caller, project_id),
    )
    .await?;
    Ok(task.map(|task| (task, users)))
}

/// One page of the archived tasks of a project, or `None` when the project is unknown or not visible (404).
///
/// # Errors
/// The failure of the read.
pub async fn list_archived_tasks(
    caller: &Caller,
    project_id: i64,
    limit: i64,
    offset: i64,
) -> HttpResult<Option<ArchivedTasks>> {
    project_optional(
        caller,
        Call::get(format!("/api/v1/projects/{project_id}/archived-tasks/"))
            .query("limit", limit)
            .query("offset", offset),
    )
    .await
}

async fn project_users_page(
    caller: &Caller,
    project_id: i64,
    offset: usize,
) -> HttpResult<ProjectUsersPage> {
    project_json(
        caller,
        Call::get(format!("/api/v1/projects/{project_id}/users/"))
            .query("limit", PAGE_SIZE)
            .query("offset", offset),
    )
    .await
}

/// Every member of a project: the first page gives the total, the other pages are then read in parallel.
///
/// # Errors
/// The failure of a read.
pub async fn list_project_users(
    caller: &Caller,
    project_id: i64,
) -> HttpResult<Vec<ProjectUserView>> {
    let pages = read_offset_pages(OffsetPages {
        fetch_page: |offset| project_users_page(caller, project_id, offset),
        served: |page: &ProjectUsersPage| page.users.len(),
        total: |page: &ProjectUsersPage| page.total,
        concurrency: DEFAULT_CONCURRENCY,
        max_pages: 100,
    })
    .await?;
    Ok(pages.into_iter().flat_map(|page| page.users).collect())
}

fn milestones_path(project_id: i64) -> String {
    format!("/api/v1/projects/{project_id}/milestones/")
}

/// # Errors
/// The failure of the read.
pub async fn list_project_milestones(
    caller: &Caller,
    project_id: i64,
    limit: i64,
    offset: i64,
) -> HttpResult<MilestonesPage> {
    project_json(
        caller,
        Call::get(milestones_path(project_id))
            .query("limit", limit)
            .query("offset", offset),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn create_project_milestone(
    caller: &Caller,
    project_id: i64,
    body: Value,
) -> HttpResult<MilestoneView> {
    project_json(caller, Call::post(milestones_path(project_id), body)).await
}

/// # Errors
/// The failure of the write.
pub async fn update_project_milestone(
    caller: &Caller,
    project_id: i64,
    milestone_id: i64,
    body: Value,
) -> HttpResult<MilestoneView> {
    project_json(
        caller,
        Call::patch(
            format!("{}{milestone_id}/", milestones_path(project_id)),
            body,
        ),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn delete_project_milestone(
    caller: &Caller,
    project_id: i64,
    milestone_id: i64,
) -> HttpResult<()> {
    project_write(
        caller,
        Call::delete(format!("{}{milestone_id}/", milestones_path(project_id))),
    )
    .await
}

fn members_path(project_id: i64) -> String {
    format!("/api/v1/projects/{project_id}/users/")
}

/// Adds a member to a project, with a role (absent, Project API makes them a contributor).
///
/// # Errors
/// The failure of the write.
pub async fn add_project_member(
    caller: &Caller,
    project_id: i64,
    user_id: i64,
    role: Option<&str>,
) -> HttpResult<()> {
    let mut body = Map::new();
    body.insert("user_id".into(), json!(user_id));
    if let Some(role) = role {
        body.insert("role".into(), json!(role));
    }
    project_write(
        caller,
        Call::post(members_path(project_id), Value::Object(body)),
    )
    .await
}

/// Changes the role of a member.
///
/// # Errors
/// The failure of the write.
pub async fn update_project_member_role(
    caller: &Caller,
    project_id: i64,
    user_id: i64,
    role: &str,
) -> HttpResult<()> {
    project_write(
        caller,
        Call::patch(
            format!("{}{user_id}/", members_path(project_id)),
            json!({ "role": role }),
        ),
    )
    .await
}

/// Removes a member from a project; `also_declared` adds statuses to relay (409 for the owner).
///
/// # Errors
/// The failure of the write.
pub async fn remove_project_member(
    caller: &Caller,
    project_id: i64,
    user_id: i64,
    also_declared: &'static [u16],
) -> HttpResult<()> {
    project_write(
        caller,
        Call::delete(format!("{}{user_id}/", members_path(project_id)))
            .also_declared(also_declared),
    )
    .await
}

/// # Errors
/// The failure of the read.
pub async fn list_project_activity(
    caller: &Caller,
    project_id: i64,
    limit: i64,
    offset: i64,
) -> HttpResult<ActivityPage> {
    project_json(
        caller,
        Call::get(format!("/api/v1/projects/{project_id}/activity/"))
            .query("limit", limit)
            .query("offset", offset),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn add_project_comment(
    caller: &Caller,
    project_id: i64,
    message: &str,
) -> HttpResult<ActivityItemView> {
    project_json(
        caller,
        Call::post(
            format!("/api/v1/projects/{project_id}/comments/"),
            json!({ "message": message }),
        ),
    )
    .await
}

/// Deletes projects one by one in Project API.
///
/// # Errors
/// The failure of the write.
pub async fn bulk_delete_projects(caller: &Caller, ids: &[i64]) -> HttpResult<Vec<BulkDeleteItem>> {
    let result: BulkDeleteResult = project_json(
        caller,
        Call::post(
            "/api/v1/projects/bulk-delete/".to_owned(),
            json!({ "ids": ids }),
        ),
    )
    .await?;
    Ok(result.results)
}

/// An agent the caller may assign: their Core id and name.
#[derive(Debug, Clone)]
pub struct AssignableUser {
    pub id: i64,
    pub name: Option<String>,
}

async fn list_directory_users(
    caller: &Caller,
    group_ids: &[i64],
) -> HttpResult<Vec<AssignableUser>> {
    let mut call = Call::get("/api/v1/user/".to_owned());
    if !group_ids.is_empty() {
        let joined: Vec<String> = group_ids.iter().map(i64::to_string).collect();
        call = call.query("group_ids", joined.join(","));
    }
    let directory: Directory = decode(core(caller, call).await?.unwrap_or(Value::Null))?;
    Ok(directory
        .users
        .into_iter()
        .map(|user| AssignableUser {
            id: user.id,
            name: Some(
                format!("{} {}", user.first_name, user.last_name)
                    .trim()
                    .to_owned(),
            ),
        })
        .collect())
}

/// Agents the caller may assign: everyone for an Admin or a Maire, the members of their groups for a Responsable,
/// themselves otherwise.
///
/// # Errors
/// The failure of a read.
pub async fn list_assignable_users(
    caller: &Caller,
    user: &ProjectUser,
) -> HttpResult<Vec<AssignableUser>> {
    if user.is_global() {
        return list_directory_users(caller, &[]).await;
    }
    let profile = user.profile().await?;
    if user.role == "Responsable" && !profile.group_ids.is_empty() {
        return list_directory_users(caller, &profile.group_ids).await;
    }
    Ok(vec![AssignableUser {
        id: user.id,
        name: Some(profile.name),
    }])
}

/// Updates the fields `body` holds (built by the caller: absent keeps a field).
///
/// # Errors
/// The failure of the write.
pub async fn update_project_record(
    caller: &Caller,
    project_id: i64,
    body: Map<String, Value>,
) -> HttpResult<()> {
    project_write(
        caller,
        Call::patch(project_path(project_id), Value::Object(body)),
    )
    .await
}

/// Closes (`Completed`), puts on hold (`Suspended`) or in review (`Review`) a project. Closing goes through Project
/// API's close route, which also answers 200 for a project already closed.
///
/// # Errors
/// The failure of the write.
pub async fn set_project_closed(caller: &Caller, project_id: i64, status: &str) -> HttpResult<()> {
    if status == "Completed" {
        return project_write(
            caller,
            Call::new(
                Method::Patch,
                format!("/api/v1/projects/{project_id}/close"),
            ),
        )
        .await;
    }
    update_project_record(caller, project_id, json_map(json!({ "status": status }))).await
}

fn json_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Page `page` (from 1) of the follow-up of a task: its `limit` most recent comments, put back in reading order, and
/// its `limit` most recent history entries, with both totals.
///
/// # Errors
/// The failure of the read; 500 for an answer without the expected lists.
pub async fn get_task_collaboration(
    caller: &Caller,
    project_id: i64,
    task_id: i64,
    page: i64,
    limit: i64,
) -> HttpResult<Map<String, Value>> {
    let answer = project(
        caller,
        Call::get(format!(
            "/api/v1/projects/{project_id}/tasks/{task_id}/collaboration"
        ))
        .query("limit", limit)
        .query("offset", (page - 1) * limit)
        .query("comments_order", "latest"),
    )
    .await?
    .unwrap_or(Value::Null);
    let mut data = match answer {
        Value::Object(map) => map,
        _ => return Err(HttpError::new(500).cause("unexpected upstream answer shape")),
    };
    match data.get_mut("comments") {
        Some(Value::Array(comments)) => comments.reverse(),
        _ => return Err(HttpError::new(500).cause("unexpected upstream answer shape")),
    }
    Ok(data)
}

/// Adds a comment signed by the caller; Project API's answer as is.
///
/// # Errors
/// The failure of the write.
pub async fn add_task_comment(
    caller: &Caller,
    project_id: i64,
    task_id: i64,
    message: &str,
) -> HttpResult<Value> {
    Ok(project(
        caller,
        Call::post(
            format!("/api/v1/projects/{project_id}/tasks/{task_id}/comments"),
            json!({ "message": message }),
        ),
    )
    .await?
    .unwrap_or(Value::Null))
}

/// Creates a project; its id must be a positive integer.
///
/// # Errors
/// The failure of the write; 502 for an answer without a valid id.
pub async fn create_project(caller: &Caller, body: Map<String, Value>) -> HttpResult<i64> {
    let answer = project(
        caller,
        Call::post("/api/v1/projects/".to_owned(), Value::Object(body)),
    )
    .await?;
    positive_id(answer.as_ref(), "project_id").ok_or_else(|| {
        HttpError::with_message(
            502,
            "Project API answered an invalid body when creating the project.",
        )
    })
}

/// Creates a task; its id must be a positive integer.
///
/// # Errors
/// The failure of the write; 502 for an answer without a valid id.
pub async fn create_task(caller: &Caller, project_id: i64, body: Value) -> HttpResult<i64> {
    let answer = project(
        caller,
        Call::post(format!("/api/v1/projects/{project_id}/tasks/"), body),
    )
    .await?;
    positive_id(answer.as_ref(), "task_id").ok_or_else(|| {
        HttpError::with_message(
            502,
            "Project API answered an invalid body when creating the task.",
        )
    })
}

fn positive_id(answer: Option<&Value>, key: &str) -> Option<i64> {
    let id = answer?.get(key)?;
    let number = id.as_f64()?;
    #[allow(clippy::cast_possible_truncation)]
    (number.fract() == 0.0 && number > 0.0 && number <= 9_007_199_254_740_991.0)
        .then_some(number as i64)
}

/// # Errors
/// The failure of the write.
pub async fn delete_project(caller: &Caller, project_id: i64) -> HttpResult<()> {
    project_write(caller, Call::delete(project_path(project_id))).await
}

/// # Errors
/// The failure of the write.
pub async fn patch_task(
    caller: &Caller,
    project_id: i64,
    task_id: i64,
    body: Map<String, Value>,
) -> HttpResult<()> {
    project_write(
        caller,
        Call::patch(task_path(project_id, task_id), Value::Object(body)),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn delete_task(caller: &Caller, project_id: i64, task_id: i64) -> HttpResult<()> {
    project_write(caller, Call::delete(task_path(project_id, task_id))).await
}

/// Groups the caller may link to a project, as Project API lists them.
///
/// # Errors
/// The failure of the read.
pub async fn list_project_groups(caller: &Caller) -> HttpResult<Vec<GroupRef>> {
    let groups: ProjectGroups =
        project_json(caller, Call::get("/api/v1/project-groups/".to_owned())).await?;
    Ok(groups.groups)
}

/// Projects linked to no group (Project API answers 403 to the roles other than Admin and Maire).
///
/// # Errors
/// The failure of the read.
pub async fn list_projects_without_group_views(
    caller: &Caller,
) -> HttpResult<Vec<ProjectWithoutGroupView>> {
    let result: ProjectsWithoutGroup = project_json(
        caller,
        Call::get("/api/v1/project-groups/projects-without-group/".to_owned()),
    )
    .await?;
    Ok(result.projects)
}

fn statuses_path(project_id: i64) -> String {
    format!("/api/v1/projects/{project_id}/statuses/")
}

/// The statuses of a project, by position.
///
/// # Errors
/// The failure of the read.
pub async fn list_project_statuses(
    caller: &Caller,
    project_id: i64,
) -> HttpResult<Vec<ProjectStatusView>> {
    let mut statuses =
        project_json::<ProjectStatuses>(caller, Call::get(statuses_path(project_id)))
            .await?
            .statuses;
    statuses.sort_by_key(|status| status.position);
    Ok(statuses)
}

/// # Errors
/// The failure of the write.
pub async fn create_project_status(
    caller: &Caller,
    project_id: i64,
    body: Value,
) -> HttpResult<()> {
    project_write(caller, Call::post(statuses_path(project_id), body)).await
}

/// # Errors
/// The failure of the write.
pub async fn update_project_status(
    caller: &Caller,
    project_id: i64,
    status_id: i64,
    body: Value,
) -> HttpResult<()> {
    project_write(
        caller,
        Call::patch(format!("{}{status_id}/", statuses_path(project_id)), body),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn delete_project_status(
    caller: &Caller,
    project_id: i64,
    status_id: i64,
    move_to: Option<i64>,
) -> HttpResult<()> {
    let mut call = Call::delete(format!("{}{status_id}/", statuses_path(project_id)));
    if let Some(move_to) = move_to {
        call = call.query("move_to", move_to);
    }
    project_write(caller, call).await
}

/// # Errors
/// The failure of the read.
pub async fn list_templates(caller: &Caller) -> HttpResult<Vec<ProjectTemplateView>> {
    Ok(
        project_json::<ProjectTemplates>(
            caller,
            Call::get("/api/v1/project-templates/".to_owned()),
        )
        .await?
        .templates,
    )
}

/// # Errors
/// The failure of the read.
pub async fn get_template(caller: &Caller, template_id: i64) -> HttpResult<ProjectTemplateView> {
    project_json(
        caller,
        Call::get(format!("/api/v1/project-templates/{template_id}/")),
    )
    .await
}

#[derive(Debug, Clone, Deserialize)]
struct CreatedTemplate {
    template_id: i64,
}

/// # Errors
/// The failure of the write.
pub async fn create_template(caller: &Caller, body: Value) -> HttpResult<i64> {
    let created: CreatedTemplate = project_json(
        caller,
        Call::post("/api/v1/project-templates/".to_owned(), body),
    )
    .await?;
    Ok(created.template_id)
}

/// # Errors
/// The failure of the write.
pub async fn update_template(caller: &Caller, template_id: i64, body: Value) -> HttpResult<()> {
    project_write(
        caller,
        Call::patch(format!("/api/v1/project-templates/{template_id}/"), body),
    )
    .await
}

/// # Errors
/// The failure of the write.
pub async fn delete_template(caller: &Caller, template_id: i64) -> HttpResult<()> {
    project_write(
        caller,
        Call::delete(format!("/api/v1/project-templates/{template_id}/")),
    )
    .await
}
