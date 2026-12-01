//! Validation of the calendar request bodies, issue for issue as the zod schemas of the Express BFF reported them:
//! same paths (`body.date`, `body.recurrence.interval`...), same messages, same order (the keys of the schema, then the
//! checks of each key). Unknown keys are dropped, except on the participation body, which is strict.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::HttpResult;

/// Source of the date pattern, as zod prints it in its message.
const CALENDAR_DATE_SOURCE: &str = r"^(?:(\d{4})-(\d{2})-(\d{2})|(\d{2})[-/](\d{2})[-/](\d{4}))$";
/// Source of the time pattern, as zod prints it in its message.
const CLOCK_TIME_SOURCE: &str = r"^([01]\d|2[0-3]):[0-5]\d$";
/// Largest integer zod's `int()` accepts.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

static CALENDAR_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:([0-9]{4})-([0-9]{2})-([0-9]{2})|([0-9]{2})[-/]([0-9]{2})[-/]([0-9]{4}))$")
        .expect("valid regex")
});
static CLOCK_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([01][0-9]|2[0-3]):[0-5][0-9]$").expect("valid regex"));
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$")
        .expect("valid regex")
});

/// A recurrence rule of the BFF contract.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recurrence {
    pub frequency: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_on: Option<String>,
}

/// The fields of a creation or update body the BFF uses (the others are validated, then dropped).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventInput {
    pub title: Option<String>,
    pub date: Option<String>,
    pub end_date: Option<String>,
    pub category: Option<String>,
    pub service: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub assignee_ids: Option<Vec<Value>>,
    pub recurrence: Option<Recurrence>,
    pub visibility: Option<String>,
}

/// True for a real calendar day, `YYYY-MM-DD` or `DD-MM-YYYY` / `DD/MM/YYYY`, of year 1000 or later.
#[must_use]
pub fn is_calendar_date(value: &str) -> bool {
    let Some(captures) = CALENDAR_DATE.captures(value) else {
        return false;
    };
    let number = |index: usize| {
        captures
            .get(index)
            .and_then(|part| part.as_str().parse::<u32>().ok())
    };
    let (year, month, day) = if captures.get(1).is_some() {
        (number(1), number(2), number(3))
    } else {
        (number(6), number(5), number(4))
    };
    let (Some(year), Some(month), Some(day)) = (year, month, day) else {
        return false;
    };
    year >= 1000
        && i32::try_from(year)
            .ok()
            .and_then(|year| chrono::NaiveDate::from_ymd_opt(year, month, day))
            .is_some()
}

/// The issues of one body, in zod's order.
struct Issues(Vec<ValidationIssue>);

impl Issues {
    fn push(&mut self, path: &str, message: impl Into<String>) {
        self.0.push(ValidationIssue::new(path, message));
    }
}

/// zod's name of the type of a value (`undefined` when absent).
fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected(kind: &str, value: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {kind}, received {}",
        received(value)
    )
}

/// A string check of the schemas.
#[derive(Clone, Copy)]
enum Check {
    NoMarkup,
    CalendarDate,
    ClockTime,
    Email,
    Url,
}

fn run_check(issues: &mut Issues, path: &str, value: &str, check: Check) {
    match check {
        Check::NoMarkup => {
            if value.contains(['<', '>']) {
                issues.push(path, "Must not contain < or >");
            }
        }
        Check::CalendarDate => {
            if !CALENDAR_DATE.is_match(value) {
                issues.push(
                    path,
                    format!("Invalid string: must match pattern /{CALENDAR_DATE_SOURCE}/"),
                );
            }
            if !is_calendar_date(value) {
                issues.push(path, "Must be a real calendar day");
            }
        }
        Check::ClockTime => {
            if !CLOCK_TIME.is_match(value) {
                issues.push(
                    path,
                    format!("Invalid string: must match pattern /{CLOCK_TIME_SOURCE}/"),
                );
            }
        }
        Check::Email => {
            if !EMAIL.is_match(value) {
                issues.push(path, "Invalid email address");
            }
        }
        Check::Url => {
            if url::Url::parse(value.trim()).is_err() {
                issues.push(path, "Invalid URL");
            }
        }
    }
}

/// `z.string()` with `checks`; `optional` accepts an absent key.
fn string(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    optional: bool,
    checks: &[Check],
) -> Option<String> {
    match value {
        None if optional => None,
        Some(Value::String(text)) => {
            for check in checks {
                run_check(issues, path, text, *check);
            }
            Some(text.clone())
        }
        other => {
            issues.push(path, expected("string", other));
            None
        }
    }
}

/// `z.enum(options)`.
fn one_of(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    optional: bool,
    options: &[&str],
) -> Option<String> {
    match value {
        None if optional => None,
        Some(Value::String(text)) if options.contains(&text.as_str()) => Some(text.clone()),
        _ => {
            let listed: Vec<String> = options
                .iter()
                .map(|option| format!("\"{option}\""))
                .collect();
            issues.push(
                path,
                format!("Invalid option: expected one of {}", listed.join("|")),
            );
            None
        }
    }
}

/// `z.boolean().optional()`.
fn boolean(issues: &mut Issues, path: &str, value: Option<&Value>) {
    if !matches!(value, None | Some(Value::Bool(_))) {
        issues.push(path, expected("boolean", value));
    }
}

/// `z.string().or(z.number())`.
fn string_or_number(issues: &mut Issues, path: &str, value: Option<&Value>, optional: bool) {
    match value {
        None if optional => {}
        Some(Value::String(_) | Value::Number(_)) => {}
        _ => issues.push(path, "Invalid input"),
    }
}

/// `z.number().int()` with optional bounds.
fn integer(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    optional: bool,
    min: Option<i64>,
    max: Option<i64>,
) -> Option<i64> {
    let number = match value {
        None if optional => return None,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        other => {
            issues.push(path, expected("number", other));
            return None;
        }
    };
    if number.fract() != 0.0 || !number.is_finite() {
        issues.push(path, "Invalid input: expected int, received number");
        return None;
    }
    if number > MAX_SAFE_INTEGER {
        issues.push(path, "Too big: expected int to be <=9007199254740991");
        return None;
    }
    if number < -MAX_SAFE_INTEGER {
        issues.push(path, "Too small: expected int to be >=-9007199254740991");
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let integer = number as i64;
    let mut valid = true;
    if let Some(min) = min.filter(|min| integer < *min) {
        issues.push(path, format!("Too small: expected number to be >={min}"));
        valid = false;
    }
    if let Some(max) = max.filter(|max| integer > *max) {
        issues.push(path, format!("Too big: expected number to be <={max}"));
        valid = false;
    }
    valid.then_some(integer)
}

/// `z.array(item).optional()`: `item` validates each element at `path.<index>`.
fn array<T>(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    mut item: impl FnMut(&mut Issues, &str, &Value) -> Option<T>,
) -> Option<Vec<T>> {
    match value {
        None => None,
        Some(Value::Array(items)) => {
            let mut parsed = Vec::with_capacity(items.len());
            for (index, element) in items.iter().enumerate() {
                if let Some(value) = item(issues, &format!("{path}.{index}"), element) {
                    parsed.push(value);
                }
            }
            Some(parsed)
        }
        other => {
            issues.push(path, expected("array", other));
            None
        }
    }
}

/// An object value, or the issue of a value that is not one.
fn object<'a>(
    issues: &mut Issues,
    path: &str,
    value: Option<&'a Value>,
) -> Option<&'a Map<String, Value>> {
    if let Some(Value::Object(fields)) = value {
        Some(fields)
    } else {
        issues.push(path, expected("object", value));
        None
    }
}

fn recurrence(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<Recurrence> {
    value?;
    let fields = object(issues, path, value)?;
    let frequency = one_of(
        issues,
        &format!("{path}.frequency"),
        fields.get("frequency"),
        false,
        &["none", "daily", "weekly", "monthly"],
    );
    let interval = integer(
        issues,
        &format!("{path}.interval"),
        fields.get("interval"),
        true,
        Some(1),
        None,
    );
    let days_of_week = array(
        issues,
        &format!("{path}.daysOfWeek"),
        fields.get("daysOfWeek"),
        |issues, path, day| integer(issues, path, Some(day), false, Some(0), Some(6)),
    );
    let ends_on = string(
        issues,
        &format!("{path}.endsOn"),
        fields.get("endsOn"),
        true,
        &[Check::CalendarDate],
    );
    Some(Recurrence {
        frequency: frequency?,
        interval,
        days_of_week,
        ends_on,
    })
}

fn assignee(issues: &mut Issues, path: &str, value: &Value) -> Option<()> {
    let fields = object(issues, path, Some(value))?;
    string_or_number(issues, &format!("{path}.id"), fields.get("id"), false);
    string(
        issues,
        &format!("{path}.name"),
        fields.get("name"),
        false,
        &[],
    );
    string(
        issues,
        &format!("{path}.email"),
        fields.get("email"),
        true,
        &[Check::Email],
    );
    string(
        issues,
        &format!("{path}.role"),
        fields.get("role"),
        true,
        &[],
    );
    string(
        issues,
        &format!("{path}.avatarUrl"),
        fields.get("avatarUrl"),
        true,
        &[Check::Url],
    );
    Some(())
}

/// The body of `POST /calendar/events` (`partial` false) or `PATCH /calendar/events/{id}` (`partial` true): the
/// `CalendarEvent` schema without `id`.
fn event_input(body: Option<&Value>, partial: bool) -> Result<EventInput, Vec<ValidationIssue>> {
    let mut issues = Issues(Vec::new());
    let Some(fields) = object(&mut issues, "", body) else {
        return Err(issues.0);
    };
    let issues = &mut issues;
    let get = |key: &str| fields.get(key);
    let text = |issues: &mut Issues, key: &str, optional: bool, checks: &[Check]| {
        string(issues, key, get(key), optional, checks)
    };
    let input = EventInput {
        title: text(issues, "title", partial, &[Check::NoMarkup]),
        date: text(issues, "date", partial, &[Check::CalendarDate]),
        end_date: text(issues, "endDate", true, &[Check::CalendarDate]),
        category: one_of(
            issues,
            "category",
            get("category"),
            true,
            &["meeting", "activity", "ceremony", "other"],
        ),
        service: text(issues, "service", true, &[Check::NoMarkup]),
        start_time: text(issues, "startTime", true, &[Check::ClockTime]),
        end_time: text(issues, "endTime", true, &[Check::ClockTime]),
        location: text(issues, "location", true, &[Check::NoMarkup]),
        description: text(issues, "description", true, &[Check::NoMarkup]),
        assignee_ids: array(
            issues,
            "assigneeIds",
            get("assigneeIds"),
            |issues, path, id| {
                string_or_number(issues, path, Some(id), false);
                Some(id.clone())
            },
        ),
        recurrence: None,
        visibility: None,
    };
    array(issues, "assignees", get("assignees"), assignee);
    let recurrence = recurrence(issues, "recurrence", get("recurrence"));
    one_of(
        issues,
        "approvalStatus",
        get("approvalStatus"),
        true,
        &["pending", "approved", "rejected"],
    );
    string_or_number(issues, "createdById", get("createdById"), true);
    for key in ["canValidate", "canEdit", "canDelete"] {
        boolean(issues, key, get(key));
    }
    one_of(
        issues,
        "myParticipation",
        get("myParticipation"),
        true,
        &["accepted", "pending", "declined"],
    );
    boolean(issues, "canRespond", get("canRespond"));
    let visibility = one_of(
        issues,
        "visibility",
        get("visibility"),
        true,
        &["public", "private"],
    );
    array(
        issues,
        "visibleToRoles",
        get("visibleToRoles"),
        |issues, path, role| {
            one_of(
                issues,
                path,
                Some(role),
                false,
                &["user", "responsable", "mayor"],
            )
        },
    );
    if issues.0.is_empty() {
        Ok(EventInput {
            recurrence,
            visibility,
            ..input
        })
    } else {
        Err(std::mem::take(&mut issues.0))
    }
}

fn body_error(issues: &[ValidationIssue]) -> mairie360_bffs_lib::HttpError {
    validation_error(RequestLocation::Body, issues)
}

/// The body of `POST /calendar/events`.
///
/// # Errors
/// 400 `Validation failed` listing every issue.
pub fn create_event_body(body: Option<&Value>) -> HttpResult<EventInput> {
    event_input(body, false).map_err(|issues| body_error(&issues))
}

/// The body of `PATCH /calendar/events/{id}`: every field optional.
///
/// # Errors
/// 400 `Validation failed` listing every issue.
pub fn update_event_body(body: Option<&Value>) -> HttpResult<EventInput> {
    event_input(body, true).map_err(|issues| body_error(&issues))
}

/// `approvalStatus` of `PATCH /calendar/events/{id}/approval`.
///
/// # Errors
/// 400 `Validation failed`.
pub fn approval_body(body: Option<&Value>) -> HttpResult<String> {
    let mut issues = Issues(Vec::new());
    let status = object(&mut issues, "", body).and_then(|fields| {
        one_of(
            &mut issues,
            "approvalStatus",
            fields.get("approvalStatus"),
            false,
            &["pending", "approved", "rejected"],
        )
    });
    status
        .filter(|_| issues.0.is_empty())
        .ok_or_else(|| body_error(&issues.0))
}

/// `status` of `PUT /calendar/events/{id}/participation`, a strict object.
///
/// # Errors
/// 400 `Validation failed`, unknown keys included.
pub fn participation_body(body: Option<&Value>) -> HttpResult<String> {
    let mut issues = Issues(Vec::new());
    let status = object(&mut issues, "", body).and_then(|fields| {
        let status = one_of(
            &mut issues,
            "status",
            fields.get("status"),
            false,
            &["accepted", "declined"],
        );
        let unknown: Vec<String> = fields
            .keys()
            .filter(|key| key.as_str() != "status")
            .map(|key| format!("\"{key}\""))
            .collect();
        match unknown.len() {
            0 => {}
            1 => issues.push("", format!("Unrecognized key: {}", unknown[0])),
            _ => issues.push("", format!("Unrecognized keys: {}", unknown.join(", "))),
        }
        status
    });
    status
        .filter(|_| issues.0.is_empty())
        .ok_or_else(|| body_error(&issues.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn issues_of(result: HttpResult<impl std::fmt::Debug>) -> Vec<(String, String)> {
        let error = result.unwrap_err();
        assert_eq!(
            (error.status, error.message.as_str()),
            (400, "Validation failed")
        );
        error
            .details
            .iter()
            .map(|detail| {
                (
                    detail.path.clone().unwrap_or_default(),
                    detail.message.clone(),
                )
            })
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(path, message)| ((*path).to_owned(), (*message).to_owned()))
            .collect()
    }

    const DATE_PATTERN: &str = r"Invalid string: must match pattern /^(?:(\d{4})-(\d{2})-(\d{2})|(\d{2})[-/](\d{2})[-/](\d{4}))$/";
    const TIME_PATTERN: &str = r"Invalid string: must match pattern /^([01]\d|2[0-3]):[0-5]\d$/";

    /// The issues zod 4.6.7 reports for the schemas of the Express BFF (outputs of the real schemas).
    #[test]
    fn reports_the_issues_of_zod() {
        let create = |body: Value| issues_of(create_event_body(Some(&body)));
        assert_eq!(
            create(json!({"date": "2026-09-20"})),
            pairs(&[(
                "body.title",
                "Invalid input: expected string, received undefined"
            )])
        );
        assert_eq!(
            issues_of(create_event_body(None)),
            pairs(&[("body", "Invalid input: expected object, received undefined")])
        );
        assert_eq!(
            create(json!([1])),
            pairs(&[("body", "Invalid input: expected object, received array")])
        );
        assert_eq!(
            create(json!({"title": 1, "date": "ZAP"})),
            pairs(&[
                (
                    "body.title",
                    "Invalid input: expected string, received number"
                ),
                ("body.date", DATE_PATTERN),
                ("body.date", "Must be a real calendar day"),
            ])
        );
        assert_eq!(
            create(json!({"title": "a", "date": "2026-02-30"})),
            pairs(&[("body.date", "Must be a real calendar day")])
        );
        assert_eq!(
            create(json!({"title": "a", "date": "0099-01-01"})),
            pairs(&[("body.date", "Must be a real calendar day")])
        );
        assert_eq!(
            create(
                json!({"title": "<b>", "date": "2026-09-20", "startTime": "24:00", "endTime": 5})
            ),
            pairs(&[
                ("body.title", "Must not contain < or >"),
                ("body.startTime", TIME_PATTERN),
                (
                    "body.endTime",
                    "Invalid input: expected string, received number"
                ),
            ])
        );
        assert_eq!(
            create(json!({"title": "a", "date": "2026-09-20", "category": "x", "visibility": null, "assigneeIds": [true, "a"], "extra": 1})),
            pairs(&[
                ("body.category", "Invalid option: expected one of \"meeting\"|\"activity\"|\"ceremony\"|\"other\""),
                ("body.assigneeIds.0", "Invalid input"),
                ("body.visibility", "Invalid option: expected one of \"public\"|\"private\""),
            ])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "recurrence": {"frequency": "x", "interval": 0.5, "daysOfWeek": [7, -1, 1.5], "endsOn": "bad"}})
            ),
            pairs(&[
                (
                    "body.recurrence.frequency",
                    "Invalid option: expected one of \"none\"|\"daily\"|\"weekly\"|\"monthly\""
                ),
                (
                    "body.recurrence.interval",
                    "Invalid input: expected int, received number"
                ),
                (
                    "body.recurrence.daysOfWeek.0",
                    "Too big: expected number to be <=6"
                ),
                (
                    "body.recurrence.daysOfWeek.1",
                    "Too small: expected number to be >=0"
                ),
                (
                    "body.recurrence.daysOfWeek.2",
                    "Invalid input: expected int, received number"
                ),
                ("body.recurrence.endsOn", DATE_PATTERN),
                ("body.recurrence.endsOn", "Must be a real calendar day"),
            ])
        );
        assert_eq!(
            create(json!({"title": "a", "date": "2026-09-20", "recurrence": {"interval": "1"}})),
            pairs(&[
                (
                    "body.recurrence.frequency",
                    "Invalid option: expected one of \"none\"|\"daily\"|\"weekly\"|\"monthly\""
                ),
                (
                    "body.recurrence.interval",
                    "Invalid input: expected number, received string"
                ),
            ])
        );
        assert_eq!(
            create(json!({"title": "a", "date": "2026-09-20", "recurrence": null})),
            pairs(&[(
                "body.recurrence",
                "Invalid input: expected object, received null"
            )])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "assignees": [{"id": 1, "name": "n", "email": "bad", "avatarUrl": "nope"}, {}]})
            ),
            pairs(&[
                ("body.assignees.0.email", "Invalid email address"),
                ("body.assignees.0.avatarUrl", "Invalid URL"),
                ("body.assignees.1.id", "Invalid input"),
                (
                    "body.assignees.1.name",
                    "Invalid input: expected string, received undefined"
                ),
            ])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "visibleToRoles": ["x"], "canEdit": "true", "id": 5, "createdById": null})
            ),
            pairs(&[
                ("body.createdById", "Invalid input"),
                (
                    "body.canEdit",
                    "Invalid input: expected boolean, received string"
                ),
                (
                    "body.visibleToRoles.0",
                    "Invalid option: expected one of \"user\"|\"responsable\"|\"mayor\""
                ),
            ])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "approvalStatus": "x", "myParticipation": "y", "assigneeIds": "user-1"})
            ),
            pairs(&[
                (
                    "body.assigneeIds",
                    "Invalid input: expected array, received string"
                ),
                (
                    "body.approvalStatus",
                    "Invalid option: expected one of \"pending\"|\"approved\"|\"rejected\""
                ),
                (
                    "body.myParticipation",
                    "Invalid option: expected one of \"accepted\"|\"pending\"|\"declined\""
                ),
            ])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "assignees": "x", "recurrence": "x"})
            ),
            pairs(&[
                (
                    "body.assignees",
                    "Invalid input: expected array, received string"
                ),
                (
                    "body.recurrence",
                    "Invalid input: expected object, received string"
                ),
            ])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "recurrence": {"frequency": "daily", "interval": 1e17}})
            ),
            pairs(&[(
                "body.recurrence.interval",
                "Too big: expected int to be <=9007199254740991"
            )])
        );
        assert_eq!(
            create(
                json!({"title": "a", "date": "2026-09-20", "assignees": [{"id": 1, "name": "n", "email": "a@b.co", "avatarUrl": "mailto:x"}, {"id": 1, "name": "n", "avatarUrl": "http://"}]})
            ),
            pairs(&[("body.assignees.1.avatarUrl", "Invalid URL")])
        );
        assert_eq!(
            issues_of(update_event_body(Some(&json!({"title": null})))),
            pairs(&[(
                "body.title",
                "Invalid input: expected string, received null"
            )])
        );
        let enum_issue = "Invalid option: expected one of \"pending\"|\"approved\"|\"rejected\"";
        assert_eq!(
            issues_of(approval_body(Some(&json!({})))),
            pairs(&[("body.approvalStatus", enum_issue)])
        );
        assert_eq!(
            issues_of(participation_body(Some(
                &json!({"status": "maybe", "extra": 1})
            ))),
            pairs(&[
                (
                    "body.status",
                    "Invalid option: expected one of \"accepted\"|\"declined\""
                ),
                ("body", "Unrecognized key: \"extra\""),
            ])
        );
        assert_eq!(
            issues_of(participation_body(Some(
                &json!({"status": "accepted", "extra": true, "more": 1})
            ))),
            pairs(&[("body", "Unrecognized keys: \"extra\", \"more\"")])
        );
        assert_eq!(
            issues_of(participation_body(Some(&Value::Null))),
            pairs(&[("body", "Invalid input: expected object, received null")])
        );
    }

    #[test]
    fn keeps_the_fields_of_a_valid_body() {
        let input = create_event_body(Some(&json!({
            "title": "Atelier", "date": "20/09/2026", "startTime": "14:00", "assigneeIds": ["user-3", 4],
            "recurrence": {"frequency": "weekly", "interval": 2.0, "daysOfWeek": [1], "endsOn": "2026-12-31"},
            "visibility": "private", "id": 9, "unknown": true,
        })))
        .unwrap();
        assert_eq!(input.title.as_deref(), Some("Atelier"));
        assert_eq!(input.date.as_deref(), Some("20/09/2026"));
        assert_eq!(input.assignee_ids, Some(vec![json!("user-3"), json!(4)]));
        assert_eq!(
            input.recurrence,
            Some(Recurrence {
                frequency: "weekly".into(),
                interval: Some(2),
                days_of_week: Some(vec![1]),
                ends_on: Some("2026-12-31".into()),
            })
        );
        assert_eq!(input.visibility.as_deref(), Some("private"));
        assert_eq!(
            update_event_body(Some(&json!({}))).unwrap(),
            EventInput::default()
        );
        assert_eq!(
            approval_body(Some(&json!({"approvalStatus": "approved"}))).unwrap(),
            "approved"
        );
        assert_eq!(
            participation_body(Some(&json!({"status": "declined"}))).unwrap(),
            "declined"
        );
    }

    #[test]
    fn recognises_real_calendar_days() {
        for value in ["2026-09-20", "20-09-2026", "20/09/2026", "2028-02-29"] {
            assert!(is_calendar_date(value), "{value}");
        }
        for value in [
            "2026-02-30",
            "31-04-2026",
            "0099-01-01",
            "2026-09-20T10:00",
            "tomorrow",
            "2026-١٠-01",
        ] {
            assert!(!is_calendar_date(value), "{value}");
        }
    }
}
