//! Pure shaping of E-learning API data into the payloads of the e-learning screens. Nothing is stored: every value
//! comes from the upstream answer of the current request.

use std::cmp::Ordering;

use mairie360_bffs_lib::{HttpError, HttpResult};
use serde_json::{json, Map, Value};

use super::js;

/// The values of an unexpected upstream shape the Express BFF failed on with a `TypeError`: a generic 500.
fn internal() -> HttpError {
    HttpError::new(500).cause("unexpected shape of an E-learning API answer")
}

/// Footer of the screens.
#[must_use]
pub fn footer() -> Value {
    json!({
        "productName": "Mairie360",
        "version": "2.1.0",
        "links": [
            { "label": "Support technique", "href": "/support" },
            { "label": "Documentation", "href": "/documentation" },
            { "label": "Conditions d'utilisation", "href": "/conditions" },
        ],
    })
}

/// Upstream status (`NotStarted`, `InProgress`, `Completed`), or the one the progress tells for `Error` / none.
#[must_use]
pub fn course_status(status: Option<&Value>, progress: f64) -> &'static str {
    match status.and_then(Value::as_str) {
        Some("NotStarted") => "not-started",
        Some("InProgress") => "in-progress",
        Some("Completed") => "completed",
        _ if progress >= 100.0 => "completed",
        _ if progress > 0.0 => "in-progress",
        _ => "not-started",
    }
}

fn status_badge(status: &str) -> Value {
    match status {
        "completed" => json!({ "label": "Termine", "variant": "completed" }),
        "in-progress" => json!({ "label": "En cours", "variant": "inProgress" }),
        _ => json!({ "label": "Non commence", "variant": "notStarted" }),
    }
}

/// French label of a course level.
#[must_use]
pub fn level_label(level: &str) -> Option<&'static str> {
    match level {
        "beginner" => Some("Débutant"),
        "intermediate" => Some("Intermédiaire"),
        "advanced" => Some("Avancé"),
        _ => None,
    }
}

/// `{ label, variant }` of a level (no label for an unknown one).
#[must_use]
pub fn level_badge(level: &Value) -> Value {
    let mut badge = Map::new();
    if let Some(label) = level.as_str().and_then(level_label) {
        badge.insert("label".into(), label.into());
    }
    badge.insert("variant".into(), level.clone());
    Value::Object(badge)
}

/// The mandatory badge.
#[must_use]
pub fn mandatory_badge() -> Value {
    json!({ "label": "Obligatoire", "variant": "mandatory" })
}

const CONTENT_TYPES: [&str; 7] = ["video", "pdf", "document", "link", "quiz", "audio", "other"];
/// Contents whose file is stored by the e-learning service (opened through a signed URL).
const STORED_TYPES: [&str; 4] = ["video", "pdf", "document", "audio"];

/// The exact `kind` of the content, else its legacy `file_type` (`Video`, `Pdf`).
fn content_type(file: &Map<String, Value>) -> &'static str {
    if let Some(kind) = file.get("kind").and_then(Value::as_str) {
        if let Some(found) = CONTENT_TYPES.iter().find(|known| **known == kind) {
            return found;
        }
    }
    match file.get("file_type").and_then(Value::as_str) {
        Some("Video") => "video",
        Some("Pdf") => "pdf",
        _ => "other",
    }
}

/// A number of seconds as the screens show it: `45 s`, `12 min`, `1 h`, `2 h 15`. `None` for none.
#[must_use]
pub fn format_duration(seconds: Option<f64>) -> Option<String> {
    let seconds = seconds.filter(|s| s.is_finite() && *s > 0.0)?;
    if seconds < 60.0 {
        return Some(format!("{} s", js::number_text(js::round(seconds))));
    }
    let minutes = js::round(seconds / 60.0);
    if minutes < 60.0 {
        return Some(format!("{} min", js::number_text(minutes)));
    }
    let hours = (minutes / 60.0).floor();
    let rest = minutes % 60.0;
    Some(if rest == 0.0 {
        format!("{} h", js::number_text(hours))
    } else {
        format!("{} h {:0>2}", js::number_text(hours), js::number_text(rest))
    })
}

/// `{ duration, durationSeconds }` of a positive number of seconds, nothing otherwise.
fn put_duration(target: &mut Map<String, Value>, seconds: Option<f64>) {
    if let (Some(duration), Some(seconds)) = (format_duration(seconds), seconds) {
        target.insert("duration".into(), duration.into());
        target.insert("durationSeconds".into(), js::number(js::round(seconds)));
    }
}

/// `4,5 (12 avis)`, `4 (1 avis)`.
#[must_use]
pub fn rating_label(average: f64, count: &Value) -> String {
    format!(
        "{} ({} avis)",
        js::number_text(js::round(average * 10.0) / 10.0).replace('.', ","),
        js::string(Some(count))
    )
}

/// Display order: `sort_order` (absent last), then the upstream order.
fn by_sort_order<T>(items: Vec<T>, rank: impl Fn(&T) -> Option<f64>) -> Vec<T> {
    let mut ranked: Vec<(f64, T)> = items
        .into_iter()
        .map(|item| (rank(&item).unwrap_or(f64::INFINITY), item))
        .collect();
    ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn put(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        target.insert(key.to_owned(), value.clone());
    }
}

/// `value` under `key` when it is a non-empty string.
fn put_text(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(text) = value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        target.insert(key.to_owned(), text.into());
    }
}

/// `value` when it is truthy.
fn put_truthy(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if js::truthy(value) {
        put(target, key, value);
    }
}

fn object(value: &Value) -> HttpResult<&Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        Value::Null => Err(internal()),
        _ => Ok(empty()),
    }
}

fn empty() -> &'static Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(Map::new)
}

fn to_content(file: &Map<String, Value>, completed: Option<&Value>) -> Value {
    let kind = content_type(file);
    let mut content = Map::new();
    content.insert("id".into(), js::string(file.get("id")).into());
    match file.get("title") {
        Some(Value::String(title)) if !title.is_empty() => {
            content.insert("title".into(), title.clone().into());
        }
        _ => put(&mut content, "title", file.get("file_name")),
    }
    content.insert("type".into(), kind.into());
    put_truthy(&mut content, "description", file.get("description"));
    put_duration(&mut content, js::as_number(file.get("duration_seconds")));
    // A link, a quiz or `other` has no file: `file_name` only repeats its title.
    if STORED_TYPES.contains(&kind) {
        put(&mut content, "fileName", file.get("file_name"));
    }
    if kind == "link" {
        put_truthy(&mut content, "href", file.get("url"));
    }
    put(&mut content, "completed", completed);
    if let Some(required @ Value::Bool(_)) = file.get("is_required") {
        content.insert("required".into(), required.clone());
    }
    Value::Object(content)
}

/// A module of the catalogue with its files. Progress is tracked per module upstream: a content is completed when
/// its chapter is.
///
/// # Errors
/// 500 on a module without a file list.
pub fn to_chapter(module: &Map<String, Value>) -> HttpResult<Value> {
    let Some(Value::Array(files)) = module.get("files") else {
        return Err(internal());
    };
    let files = files.iter().map(object).collect::<HttpResult<Vec<_>>>()?;
    let completed = module.get("completed");
    let contents: Vec<Value> = by_sort_order(files, |file| js::as_number(file.get("sort_order")))
        .into_iter()
        .map(|file| to_content(file, completed))
        .collect();
    let seconds = match module.get("duration_seconds") {
        None | Some(Value::Null) => Some(
            contents
                .iter()
                .filter_map(|content| js::as_number(content.get("durationSeconds")))
                .sum(),
        ),
        Some(other) => other.as_f64(),
    };
    let mut chapter = Map::new();
    chapter.insert("id".into(), js::string(module.get("id")).into());
    put(&mut chapter, "title", module.get("name"));
    put_truthy(&mut chapter, "description", module.get("description"));
    put_duration(&mut chapter, seconds);
    put(&mut chapter, "completed", completed);
    chapter.insert("active".into(), false.into());
    chapter.insert("contents".into(), Value::Array(contents));
    Ok(Value::Object(chapter))
}

/// Progress of a course from its chapters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CourseProgress {
    pub completed_required_contents: usize,
    pub total_required_contents: usize,
    pub completed_chapters: usize,
    pub total_chapters: usize,
    pub progress: f64,
    pub completed: bool,
}

#[must_use]
pub fn course_progress(chapters: &[Value]) -> CourseProgress {
    let contents: Vec<&Value> = chapters
        .iter()
        .filter_map(|chapter| chapter.get("contents").and_then(Value::as_array))
        .flatten()
        .collect();
    let completed_chapters = chapters
        .iter()
        .filter(|chapter| js::truthy(chapter.get("completed")))
        .count();
    #[allow(clippy::cast_precision_loss)]
    let progress = if chapters.is_empty() {
        0.0
    } else {
        js::round(completed_chapters as f64 / chapters.len() as f64 * 100.0)
    };
    CourseProgress {
        completed_required_contents: contents
            .iter()
            .filter(|content| js::truthy(content.get("completed")))
            .count(),
        total_required_contents: contents.len(),
        completed_chapters,
        total_chapters: chapters.len(),
        progress,
        completed: !chapters.is_empty() && completed_chapters == chapters.len(),
    }
}

/// A formation of `GET /api/v1/formations/catalog/` with its modules, as the screens show a course.
///
/// # Errors
/// 500 on a module that is not an object or has no file list.
pub fn to_course(formation: &Map<String, Value>, modules: &[Value]) -> HttpResult<Value> {
    let modules = modules.iter().map(object).collect::<HttpResult<Vec<_>>>()?;
    let mut chapters = by_sort_order(modules, |module| js::as_number(module.get("sort_order")))
        .into_iter()
        .map(to_chapter)
        .collect::<HttpResult<Vec<_>>>()?;
    if let Some(active) = chapters
        .iter_mut()
        .find(|chapter| !js::truthy(chapter.get("completed")))
    {
        active["active"] = Value::Bool(true);
    }

    let CourseProgress {
        progress,
        completed,
        ..
    } = course_progress(&chapters);
    let status = course_status(formation.get("status"), progress);
    let description = match formation.get("description") {
        None | Some(Value::Null) => Value::String(String::new()),
        Some(other) => other.clone(),
    };
    let seconds: f64 = chapters
        .iter()
        .filter_map(|chapter| js::as_number(chapter.get("durationSeconds")))
        .sum();
    let average = js::as_number(formation.get("rating_average"));
    let rating_count = formation.get("rating_count").filter(|v| v.is_number());
    let my_rating = js::as_number(formation.get("my_rating")).filter(|rating| *rating >= 1.0);
    let mandatory = formation.get("is_mandatory");

    let mut course = Map::new();
    course.insert("id".into(), js::string(formation.get("id")).into());
    put(&mut course, "title", formation.get("name"));
    course.insert("description".into(), description.clone());
    put_text(&mut course, "instructor", formation.get("instructor"));
    if average.is_some() {
        put(&mut course, "rating", formation.get("rating_average"));
    }
    put(&mut course, "ratingCount", rating_count);
    put_duration(&mut course, Some(seconds));
    course.insert("chapters".into(), chapters.len().into());
    put(
        &mut course,
        "learners",
        formation.get("learners").filter(|v| v.is_number()),
    );
    put_text(&mut course, "category", formation.get("category"));
    let level = formation
        .get("level")
        .filter(|level| js::truthy(Some(level)));
    if let Some(level) = level {
        course.insert("level".into(), level.clone());
        course.insert("levelBadge".into(), level_badge(level));
    }
    if let Some(flag @ Value::Bool(_)) = mandatory {
        course.insert("mandatory".into(), flag.clone());
    }
    if js::truthy(mandatory) {
        course.insert("titleBadge".into(), mandatory_badge());
    }
    put_truthy(&mut course, "source", formation.get("source"));
    course.insert("statusValue".into(), status.into());
    course.insert("statusBadge".into(), status_badge(status));
    course.insert("progress".into(), js::number(progress));
    put_text(&mut course, "deadline", formation.get("deadline"));
    put_text(&mut course, "startedAt", formation.get("started_at"));
    put_text(&mut course, "completedAt", formation.get("completed_at"));
    put_text(
        &mut course,
        "lastActivityAt",
        formation.get("last_activity_at"),
    );
    put_text(
        &mut course,
        "lastReminderAt",
        formation.get("last_reminder_at"),
    );

    let mut details = Map::new();
    put(&mut details, "title", formation.get("name"));
    details.insert("description".into(), description);
    put_text(&mut details, "instructor", formation.get("instructor"));
    put_duration(&mut details, Some(seconds));
    if let Some(average) = average {
        put(&mut details, "rating", formation.get("rating_average"));
        if let Some(count) = rating_count {
            details.insert("ratingLabel".into(), rating_label(average, count).into());
        }
    }
    details.insert("progress".into(), js::number(progress));
    details.insert("completed".into(), completed.into());
    if my_rating.is_some() || formation.contains_key("my_rating") {
        details.insert(
            "completionRating".into(),
            match my_rating {
                Some(_) => json!({ "submitted": true, "initialValue": formation.get("my_rating"), "max": 5 }),
                None => json!({ "submitted": false, "max": 5 }),
            },
        );
    }
    details.insert("chapters".into(), Value::Array(chapters));
    course.insert("details".into(), Value::Object(details));
    Ok(Value::Object(course))
}

/// The chapters of a course.
#[must_use]
pub fn chapters_of(course: &Value) -> Vec<Value> {
    course
        .get("details")
        .and_then(|details| details.get("chapters"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// First content of the first chapter not completed yet, where a learner resumes the course.
#[must_use]
pub fn next_content_id(course: &Value) -> Option<Value> {
    chapters_of(course)
        .iter()
        .find(|chapter| {
            !js::truthy(chapter.get("completed"))
                && chapter
                    .get("contents")
                    .and_then(Value::as_array)
                    .is_some_and(|contents| !contents.is_empty())
        })
        .and_then(|chapter| chapter["contents"][0].get("id").cloned())
}

/// Primary key of `localeCompare(…, 'fr')`: punctuation and spaces, then digits, then letters, accents and case
/// ignored; ties broken by the accented, then the original text.
fn collation_key(text: &str) -> (Vec<(u8, char)>, String, String) {
    let base = js::normalize(text);
    let primary = base
        .chars()
        .map(|c| {
            let class = if c.is_alphabetic() {
                2
            } else if c.is_numeric() {
                1
            } else {
                0
            };
            (class, c)
        })
        .collect();
    (primary, text.to_lowercase(), text.to_owned())
}

fn search_text(course: &Value) -> String {
    ["title", "description", "category"]
        .iter()
        .map(|key| course.get(*key))
        .filter(|value| js::truthy(*value))
        .map(js::string)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The catalogue page of the caller: filters and pages `courses`.
#[must_use]
pub fn catalog_response(query: &Value, user: Value, courses: Vec<Value>) -> Value {
    let search = query
        .get("search")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(js::normalize)
        .unwrap_or_default();
    let category = query
        .get("category")
        .and_then(Value::as_str)
        .filter(|category| !category.is_empty() && *category != "all");
    let status = query
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| *status != "all");
    let filtered: Vec<&Value> = courses
        .iter()
        .filter(|course| {
            (search.is_empty() || js::normalize(&search_text(course)).contains(&search))
                && category.is_none_or(|category| {
                    course.get("category").and_then(Value::as_str) == Some(category)
                })
                && status.is_none_or(|status| {
                    course.get("statusValue").and_then(Value::as_str) == Some(status)
                })
        })
        .collect();
    let page = query.get("page").and_then(Value::as_u64).unwrap_or(1);
    let page_size =
        query
            .get("pageSize")
            .and_then(Value::as_u64)
            .unwrap_or(if filtered.is_empty() {
                20
            } else {
                filtered.len() as u64
            });
    let start =
        usize::try_from(page.saturating_sub(1).saturating_mul(page_size)).unwrap_or(usize::MAX);
    let end = usize::try_from(page.saturating_mul(page_size)).unwrap_or(usize::MAX);
    let paged: Vec<Value> = filtered
        .iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .map(|course| (*course).clone())
        .collect();
    let count_status = |wanted: &str| {
        courses
            .iter()
            .filter(|course| course.get("statusValue").and_then(Value::as_str) == Some(wanted))
            .count()
    };
    let completed = count_status("completed");
    let mut names: Vec<String> = Vec::new();
    for course in &courses {
        if let Some(name) = course.get("category").and_then(Value::as_str) {
            if !name.is_empty() && !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
    }
    names.sort_by_cached_key(|name| collation_key(name));
    let mut categories = vec![json!({ "label": "Toutes les categories", "value": "all" })];
    categories.extend(
        names
            .into_iter()
            .map(|name| json!({ "label": name, "value": name })),
    );

    json!({
        "user": user,
        // No notification source is wired into this BFF: nothing is reported as unread.
        "notifications": { "unreadCount": 0 },
        "catalog": {
            "title": "Centre de Formation",
            "subtitle": "Developpez vos competences professionnelles",
            "certificationCount": completed,
            "emptyLabel": "Aucune formation ne correspond a votre recherche.",
            "statuses": [
                { "label": "Tous les statuts", "value": "all" },
                { "label": "Non commence", "value": "not-started" },
                { "label": "En cours", "value": "in-progress" },
                { "label": "Termine", "value": "completed" },
            ],
            "categories": categories,
            "stats": [
                { "label": "Formations disponibles", "value": courses.len() },
                { "label": "En cours", "value": count_status("in-progress") },
                { "label": "Terminees", "value": completed },
            ],
            "courses": paged,
        },
        "footer": footer(),
    })
}

// --- Training time and indicators: the E-learning API answers in snake_case, the screens read camelCase. ---

fn count(value: Option<&Value>) -> Value {
    value
        .filter(|value| value.as_f64().is_some_and(f64::is_finite))
        .cloned()
        .unwrap_or_else(|| Value::from(0))
}

fn nullable_text(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map_or(Value::Null, |text| text.into())
}

fn records(items: &[Value]) -> HttpResult<Vec<&Map<String, Value>>> {
    items.iter().map(object).collect()
}

/// `GET /api/v1/formations/summary/` as the training time screen reads it.
///
/// # Errors
/// 500 on a formation that is `null`.
pub fn training_time(summary: &Map<String, Value>, formations: &[Value]) -> HttpResult<Value> {
    let courses = records(formations)?
        .into_iter()
        .map(|formation| {
            let progress = if js::truthy(formation.get("completed_at")) {
                100.0
            } else {
                0.0
            };
            let mut course = Map::new();
            course.insert("id".into(), js::string(formation.get("id")).into());
            put(&mut course, "title", formation.get("name"));
            course.insert(
                "status".into(),
                course_status(formation.get("status"), progress).into(),
            );
            course.insert(
                "timeSpentSeconds".into(),
                count(formation.get("time_spent_seconds")),
            );
            course.insert(
                "completedAt".into(),
                nullable_text(formation.get("completed_at")),
            );
            Value::Object(course)
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "year": summary.get("year"),
        "goalMinutes": count(summary.get("annual_goal_minutes")),
        "timeSpentSeconds": count(summary.get("time_spent_seconds")),
        "completedCount": count(summary.get("completed_count")),
        "courses": courses,
    }))
}

fn copy(target: &mut Map<String, Value>, key: &str, source: &Map<String, Value>, from: &str) {
    put(target, key, source.get(from));
}

/// `GET /api/v1/admin/stats/` as the administration screen reads it.
///
/// # Errors
/// 500 on an entry that is `null`.
pub fn admin_stats(stats: &Map<String, Value>) -> HttpResult<Value> {
    let list = |key: &str| {
        stats
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let by_service = records(list("by_service"))?
        .into_iter()
        .map(|service| {
            json!({
                "serviceId": service.get("service_id").filter(|id| id.is_number()).map_or(Value::Null, |id| js::string(Some(id)).into()),
                "serviceName": nullable_text(service.get("service_name")),
                "agents": count(service.get("agents")),
                "participants": count(service.get("participants")),
                "participationRate": count(service.get("participation_rate")),
            })
        })
        .collect::<Vec<_>>();
    let by_course = records(list("by_formation"))?
        .into_iter()
        .map(|formation| {
            let mut course = Map::new();
            course.insert("id".into(), js::string(formation.get("id")).into());
            copy(&mut course, "title", formation, "name");
            let platform = formation.get("source").and_then(Value::as_str) == Some("platform");
            course.insert(
                "source".into(),
                if platform { "platform" } else { "internal" }.into(),
            );
            course.insert(
                "mandatory".into(),
                (formation.get("is_mandatory") == Some(&Value::Bool(true))).into(),
            );
            course.insert("enrolled".into(), count(formation.get("enrolled")));
            course.insert("completed".into(), count(formation.get("completed")));
            course.insert(
                "averageProgress".into(),
                count(formation.get("average_progress")),
            );
            Value::Object(course)
        })
        .collect::<Vec<_>>();
    let late_agents = records(list("late_agents"))?
        .into_iter()
        .map(|agent| {
            let mut late = Map::new();
            late.insert("userId".into(), js::string(agent.get("user_id")).into());
            copy(&mut late, "firstName", agent, "first_name");
            copy(&mut late, "lastName", agent, "last_name");
            late.insert(
                "courseId".into(),
                js::string(agent.get("formation_id")).into(),
            );
            copy(&mut late, "courseTitle", agent, "formation_name");
            copy(&mut late, "deadline", agent, "deadline");
            late.insert("progress".into(), count(agent.get("progress")));
            late.insert(
                "lastReminderAt".into(),
                nullable_text(agent.get("last_reminder_at")),
            );
            Value::Object(late)
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "internalCourses": count(stats.get("internal_courses")),
        "platformCourses": count(stats.get("platform_courses")),
        "mandatoryInternalCourses": count(stats.get("mandatory_internal_courses")),
        "agents": count(stats.get("agents")),
        "participants": count(stats.get("participants")),
        "participationRate": count(stats.get("participation_rate")),
        "averageCompletion": count(stats.get("average_completion")),
        "lateMandatory": count(stats.get("late_mandatory")),
        "byService": by_service,
        "byCourse": by_course,
        "lateAgents": late_agents,
    }))
}

/// An agent of `GET /api/v1/admin/users/` (checked before: numeric `id`, string names).
#[must_use]
pub fn agent_identity(user: &Value) -> Value {
    json!({
        "userId": js::string(user.get("id")),
        "name": js::trim(user["name"].as_str().unwrap_or_default()),
        "firstName": user["first_name"],
        "lastName": user["last_name"],
    })
}

/// A learner of `GET /api/v1/admin/formations/{formation_id}/learners/` (checked before), as the learners panel reads it.
#[must_use]
pub fn course_learner(learner: &Value) -> Value {
    let progress = js::round(learner["progress"].as_f64().unwrap_or(0.0)).clamp(0.0, 100.0);
    let first_name = learner["first_name"].as_str().unwrap_or_default();
    let last_name = learner["last_name"].as_str().unwrap_or_default();
    json!({
        "userId": js::string(learner.get("user_id")),
        "name": js::trim(&format!("{first_name} {last_name}")),
        "firstName": first_name,
        "lastName": last_name,
        "status": course_status(learner.get("status"), progress),
        "progress": js::number(progress),
        "startedAt": nullable_text(learner.get("started_at")),
        "completedAt": nullable_text(learner.get("completed_at")),
        "lastActivityAt": nullable_text(learner.get("last_activity_at")),
        "lastReminderAt": nullable_text(learner.get("last_reminder_at")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mair_1150_format_duration() {
        for (seconds, text) in [
            (Some(0.0), None),
            (None, None),
            (Some(45.0), Some("45 s")),
            (Some(60.0), Some("1 min")),
            (Some(720.0), Some("12 min")),
            (Some(3600.0), Some("1 h")),
            (Some(8100.0), Some("2 h 15")),
            (Some(3900.0), Some("1 h 05")),
        ] {
            assert_eq!(format_duration(seconds).as_deref(), text, "{seconds:?}");
        }
    }

    #[test]
    fn mair_1150_a_legacy_file_without_kind_and_a_module_without_duration() {
        let module = json!({
            "id": 1, "name": "Intro", "completed": false,
            "files": [
                { "id": 2, "file_name": "a.mp4", "file_type": "Video", "duration_seconds": 120 },
                { "id": 3, "file_name": "b", "file_type": "Error" },
            ],
        });
        let chapter = to_chapter(module.as_object().unwrap()).unwrap();
        assert_eq!(chapter["duration"], "2 min");
        assert_eq!(chapter["durationSeconds"], 120);
        assert_eq!(chapter["contents"][0]["type"], "video");
        assert_eq!(chapter["contents"][1]["type"], "other");
        assert!(chapter["contents"][1].get("fileName").is_none());
        assert!(to_chapter(json!({"id": 1}).as_object().unwrap()).is_err());
        assert!(to_chapter(json!({"files": [null]}).as_object().unwrap()).is_err());
    }

    #[test]
    fn mair_1150_a_formation_without_rating_count_and_level() {
        let formation = json!({ "id": 1, "name": "Sécurité", "rating_average": 3, "level": null, "is_mandatory": false });
        let course = to_course(formation.as_object().unwrap(), &[]).unwrap();
        assert_eq!(course["rating"], 3);
        assert_eq!(course["mandatory"], false);
        assert!(course.get("titleBadge").is_none());
        assert!(course.get("levelBadge").is_none());
        assert!(course["details"].get("ratingLabel").is_none());
        assert!(course["details"].get("completionRating").is_none());
        assert_eq!(course["details"]["rating"], 3);
    }

    #[test]
    fn labels_and_statuses() {
        assert_eq!(rating_label(4.25, &json!(12)), "4,3 (12 avis)");
        assert_eq!(rating_label(4.0, &json!(1)), "4 (1 avis)");
        assert_eq!(course_status(Some(&json!("Error")), 100.0), "completed");
        assert_eq!(course_status(None, 40.0), "in-progress");
        assert_eq!(level_badge(&json!("expert")), json!({"variant": "expert"}));
        let mut categories = vec![
            "Écologie".to_owned(),
            "droit".to_owned(),
            "Accueil".to_owned(),
            "2 roues".to_owned(),
        ];
        categories.sort_by_cached_key(|name| collation_key(name));
        assert_eq!(categories, ["2 roues", "Accueil", "droit", "Écologie"]);
    }

    #[test]
    fn admin_stats_and_training_time_refuse_null_entries() {
        assert!(admin_stats(json!({"by_service": [null]}).as_object().unwrap()).is_err());
        assert!(training_time(&Map::new(), &[Value::Null]).is_err());
        let stats = admin_stats(
            json!({"by_service": [{"service_id": "3"}], "agents": "x"})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stats["byService"][0]["serviceId"], Value::Null);
        assert_eq!(stats["agents"], 0);
    }
}
