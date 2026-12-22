//! Administration: a course as the front edits it (`ElearningCourse`) -> the body of `POST` / `PATCH` of the
//! E-learning API formations (`CourseBody`). The rules the API checks are checked here first, so a bad value gets a
//! 400 naming the BFF field (the API's own 400 is a text body, never relayed).

use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::HttpResult;
use serde_json::{json, Map, Value};

use super::js;
use super::shape::{level_label, mandatory_badge};

const LEVELS: [&str; 3] = ["beginner", "intermediate", "advanced"];
const NEW_CONTENT_TYPES: [&str; 3] = ["link", "quiz", "other"];
/// Types of a new content whose file is uploaded first (`POST /elearning/admin/uploads`), then named by `uploadKey`.
const UPLOADED_CONTENT_TYPES: [&str; 2] = ["pdf", "video"];
const MAX_ROWS: usize = 100;
const FRENCH_MONTHS: [&str; 12] = [
    "janvier",
    "fevrier",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "aout",
    "septembre",
    "octobre",
    "novembre",
    "decembre",
];
const HOUR_UNITS: [&str; 7] = ["h", "hr", "hrs", "heure", "heures", "hour", "hours"];
const MINUTE_UNITS: [&str; 6] = ["m", "mn", "min", "mins", "minute", "minutes"];
const SECOND_UNITS: [&str; 7] = [
    "s", "sec", "secs", "seconde", "secondes", "second", "seconds",
];

/// Existing rows of the E-learning API have a decimal id (`^[1-9]\d{0,9}$`); any other id is a row just added.
fn upstream_id(id: &str) -> Option<i64> {
    let bytes = id.as_bytes();
    ((1..=10).contains(&bytes.len())
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(u8::is_ascii_digit))
    .then(|| id.parse().ok())
    .flatten()
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// `^(\d+):([0-5]\d)(?::([0-5]\d))?$` -> seconds.
fn clock(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts[0].is_empty() || !parts[0].chars().all(is_digit) {
        return None;
    }
    let sexagesimal = |part: &str| {
        let b = part.as_bytes();
        (b.len() == 2 && (b'0'..=b'5').contains(&b[0]) && b[1].is_ascii_digit())
            .then(|| f64::from((b[0] - b'0') * 10 + (b[1] - b'0')))
    };
    let first = js::number_of_text(parts[0]);
    let second = sexagesimal(parts[1])?;
    Some(match parts.get(2) {
        None => first * 60.0 + second,
        Some(third) => first * 3600.0 + second * 60.0 + sexagesimal(third)?,
    })
}

fn is_js_space(c: char) -> bool {
    js::trim(&c.to_string()).is_empty()
}

/// Seconds of a human duration: `12 min`, `1 h 30`, `1h30`, `2 h 15 min`, `90 s`, `12:30` (minutes:seconds),
/// `1:02:00`, or a bare number of minutes. `Some(None)` for a blank one, `None` when it cannot be read.
#[must_use]
pub fn parse_duration(value: &str) -> Option<Option<f64>> {
    let text = js::normalize(value).replacen(',', ".", 1);
    if text.is_empty() {
        return Some(None);
    }
    if let Some(seconds) = clock(&text) {
        return Some(Some(seconds));
    }
    // Tokens `(\d+(?:\.\d+)?)\s*([a-z]*)\s*`, contiguous from the start to the end.
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<(f64, String)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        while i < chars.len() && is_digit(chars[i]) {
            i += 1;
        }
        if i == start {
            return None;
        }
        if i + 1 < chars.len() && chars[i] == '.' && is_digit(chars[i + 1]) {
            i += 1;
            while i < chars.len() && is_digit(chars[i]) {
                i += 1;
            }
        }
        let amount: String = chars[start..i].iter().collect();
        while i < chars.len() && is_js_space(chars[i]) {
            i += 1;
        }
        let unit_start = i;
        while i < chars.len() && chars[i].is_ascii_lowercase() {
            i += 1;
        }
        let unit: String = chars[unit_start..i].iter().collect();
        while i < chars.len() && is_js_space(chars[i]) {
            i += 1;
        }
        tokens.push((js::number_of_text(&amount), unit));
    }
    let single = tokens.len() == 1;
    let mut seconds = 0.0;
    let mut previous: Option<&str> = None;
    for (amount, raw) in &tokens {
        let raw = raw.as_str();
        let unit = if HOUR_UNITS.contains(&raw) {
            "h"
        } else if MINUTE_UNITS.contains(&raw) {
            "min"
        } else if SECOND_UNITS.contains(&raw) {
            "s"
        } else if !raw.is_empty() {
            return None;
        } else {
            // A number without unit follows the unit before it: `1 h 30` is 30 minutes, `2 min 10` 10 seconds.
            match previous {
                Some("h") => "min",
                Some("min") => "s",
                None if single => "min",
                _ => return None,
            }
        };
        seconds += amount
            * match unit {
                "h" => 3600.0,
                "min" => 60.0,
                _ => 1.0,
            };
        previous = Some(unit);
    }
    Some(Some(js::round(seconds)))
}

const fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn digits(text: &str, count: std::ops::RangeInclusive<usize>) -> Option<i64> {
    (count.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// `YYYY-MM-DD` of an ISO date (or date-time) or of a French date (`30 juin 2026`, `1er mars 2027`). `Some(None)` for
/// a blank one, `None` when it cannot be read.
#[must_use]
pub fn parse_deadline(value: &str) -> Option<Option<String>> {
    let text = js::trim(value);
    if text.is_empty() {
        return Some(None);
    }
    let iso = || -> Option<(i64, i64, i64)> {
        let date = text.get(..10)?;
        let rest = &text[10..];
        let rest_ok = rest.is_empty()
            || ((rest.starts_with('T') || rest.starts_with(' '))
                && !rest.contains(['\n', '\r', '\u{2028}', '\u{2029}']));
        let bytes = date.as_bytes();
        (rest_ok && date.is_ascii() && bytes[4] == b'-' && bytes[7] == b'-').then_some(())?;
        Some((
            digits(&date[..4], 4..=4)?,
            digits(&date[5..7], 2..=2)?,
            digits(&date[8..], 2..=2)?,
        ))
    };
    let french = || -> Option<(i64, i64, i64)> {
        let normalized = js::normalize(text);
        let words: Vec<&str> = normalized
            .split(is_js_space)
            .filter(|w| !w.is_empty())
            .collect();
        if words.len() != 3 {
            return None;
        }
        let day = words[0].strip_suffix("er").unwrap_or(words[0]);
        let month = FRENCH_MONTHS.iter().position(|month| *month == words[1])?;
        let month = i64::try_from(month).ok()? + 1;
        Some((digits(words[2], 4..=4)?, month, digits(day, 1..=2)?))
    };
    let (year, month, day) = iso().or_else(french)?;
    // `Date.UTC` maps the years 0 to 99 to 1900-1999: such a date never reads back.
    (year >= 100 && (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day))
        .then(|| Some(format!("{year:04}-{month:02}-{day:02}")))
}

/// Field of the BFF body named by an E-learning API 400 text, from a closed list (the text itself is never relayed):
/// the last known snake_case word (`modules[0].files[1].url` -> `href`).
#[must_use]
pub fn field_of_upstream_error(text: Option<&str>) -> Option<&'static str> {
    const WORDS: [(&str, &str); 17] = [
        ("is_mandatory", "mandatory"),
        ("upload_key", "uploadKey"),
        ("file_type", "type"),
        ("duration_seconds", "duration"),
        ("is_required", "required"),
        ("name", "title"),
        ("title", "title"),
        ("description", "description"),
        ("category", "category"),
        ("instructor", "instructor"),
        ("deadline", "deadline"),
        ("level", "level"),
        ("source", "source"),
        ("modules", "details.chapters"),
        ("files", "contents"),
        ("url", "href"),
        ("id", "id"),
    ];
    let bytes = text?.as_bytes();
    let word = |i: usize| {
        bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    };
    let mut found = None;
    let mut i = 0;
    while i < bytes.len() {
        let matched = (i == 0 || !word(i - 1))
            .then(|| {
                WORDS.iter().find(|(name, _)| {
                    bytes[i..].starts_with(name.as_bytes()) && !word(i + name.len())
                })
            })
            .flatten();
        if let Some((name, field)) = matched {
            found = Some(*field);
            i += name.len();
        } else {
            i += 1;
        }
    }
    found
}

fn https_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https" && url.host_str().is_some_and(|host| !host.is_empty())
    }) && !value.chars().any(is_js_space)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn blank_to_null(value: Option<&str>) -> Value {
    match value.map(js::trim) {
        Some(text) if !text.is_empty() => text.into(),
        _ => Value::Null,
    }
}

struct Issues(Vec<ValidationIssue>);

impl Issues {
    fn push(&mut self, path: &[String], message: impl Into<String>) {
        self.0.push(ValidationIssue {
            path: path.to_vec(),
            message: message.into(),
        });
    }

    /// A text the E-learning API bounds (length in code points).
    fn check_text(&mut self, path: &[String], value: &str, min: usize, max: usize) {
        if js::trim(value).chars().count() < min {
            self.push(path, "Required.");
        } else if value.chars().count() > max {
            self.push(path, format!("At most {max} characters."));
        }
    }

    /// A text inserted as it is in the HTML of an e-mail (MAIR-1509).
    fn check_no_markup(&mut self, path: &[String], value: &str) {
        if value.contains(['<', '>']) {
            self.push(path, "Must not contain < or >");
        }
    }
}

fn at(base: &[String], parts: &[&str]) -> Vec<String> {
    base.iter()
        .cloned()
        .chain(parts.iter().map(|p| (*p).to_owned()))
        .collect()
}

/// The level of the course: `level`, else its `levelBadge` (variant or French label).
fn level_of(course: &Value) -> Value {
    if let Some(level) = text(course, "level").filter(|level| !level.is_empty()) {
        return level.into();
    }
    let Some(badge) = course.get("levelBadge") else {
        return Value::Null;
    };
    if let Some(variant) = text(badge, "variant").filter(|variant| LEVELS.contains(variant)) {
        return variant.into();
    }
    let label = js::normalize(text(badge, "label").unwrap_or_default());
    LEVELS
        .iter()
        .find(|level| level_label(level).is_some_and(|known| js::normalize(known) == label))
        .map_or(Value::Null, |level| (*level).into())
}

fn content_body(content: &Value, base: &[String], keep_ids: bool, issues: &mut Issues) -> Value {
    let kind = text(content, "type").unwrap_or_default();
    let id = keep_ids
        .then(|| text(content, "id").and_then(upstream_id))
        .flatten();
    issues.check_text(
        &at(base, &["title"]),
        text(content, "title").unwrap_or_default(),
        1,
        255,
    );
    if let Some(description) = text(content, "description") {
        issues.check_text(&at(base, &["description"]), description, 0, 10_000);
    }
    let upload_key = text(content, "uploadKey")
        .map(js::trim)
        .filter(|key| !key.is_empty());
    if id.is_none() && UPLOADED_CONTENT_TYPES.contains(&kind) {
        if upload_key.is_none() {
            issues.push(
                &at(base, &["uploadKey"]),
                "A new pdf or video needs the uploadKey of its upload.",
            );
        }
    } else if id.is_none() && !NEW_CONTENT_TYPES.contains(&kind) {
        issues.push(
            &at(base, &["type"]),
            "A new content can only be a pdf, a video, a link, a quiz or other.",
        );
    } else if upload_key.is_some() {
        issues.push(
            &at(base, &["uploadKey"]),
            "Only a new pdf or video carries an uploadKey.",
        );
    }
    let href = if kind == "link" {
        js::trim(text(content, "href").unwrap_or_default())
    } else {
        ""
    };
    if kind == "link" && !(https_url(href) && js::utf16_len(href) <= 2048) {
        issues.push(
            &at(base, &["href"]),
            "A link needs an absolute https:// URL.",
        );
    }
    let mut seconds = content.get("durationSeconds").and_then(Value::as_f64);
    if content.get("durationSeconds").is_none() {
        if let Some(duration) = text(content, "duration") {
            match parse_duration(duration) {
                Some(parsed) => seconds = parsed,
                None => issues.push(
                    &at(base, &["duration"]),
                    "Expected a duration such as 12 min or 1 h 30.",
                ),
            }
        }
    }
    if seconds.is_some_and(|seconds| seconds > 2_147_483_647.0) {
        issues.push(&at(base, &["duration"]), "Too long.");
    }
    let mut file = Map::new();
    if let Some(id) = id {
        file.insert("id".into(), id.into());
    }
    file.insert(
        "title".into(),
        js::trim(text(content, "title").unwrap_or_default()).into(),
    );
    file.insert(
        "description".into(),
        blank_to_null(text(content, "description")),
    );
    file.insert("file_type".into(), kind.into());
    file.insert(
        "duration_seconds".into(),
        seconds.map_or(Value::Null, js::number),
    );
    file.insert(
        "is_required".into(),
        content
            .get("required")
            .cloned()
            .unwrap_or(Value::Bool(true)),
    );
    if kind == "link" {
        file.insert("url".into(), href.into());
    }
    if let Some(key) = upload_key {
        file.insert("upload_key".into(), key.into());
    }
    Value::Object(file)
}

/// The E-learning API body of `course` (already parsed by its schema). `keep_ids` (PATCH) sends the decimal ids of
/// the existing chapters and contents so that they are kept; a creation sends none.
///
/// # Errors
/// 400 naming every invalid field of the BFF body.
pub fn to_course_body(course: &Value, keep_ids: bool) -> HttpResult<Value> {
    let mut issues = Issues(Vec::new());
    let title = text(course, "title").unwrap_or_default();
    let description = text(course, "description").unwrap_or_default();
    issues.check_text(&at(&[], &["title"]), title, 1, 255);
    // The training reminder e-mail shows the title of the course, not those of its chapters and contents.
    issues.check_no_markup(&at(&[], &["title"]), title);
    issues.check_text(&at(&[], &["description"]), description, 0, 10_000);
    if let Some(category) = text(course, "category") {
        issues.check_text(&at(&[], &["category"]), category, 0, 128);
    }
    let details = course.get("details");
    let instructor =
        text(course, "instructor").or_else(|| details.and_then(|d| text(d, "instructor")));
    if let Some(instructor) = instructor {
        let path = if course.get("instructor").is_some() {
            at(&[], &["instructor"])
        } else {
            at(&[], &["details", "instructor"])
        };
        issues.check_text(&path, instructor, 0, 255);
    }
    let deadline = match text(course, "deadline") {
        None => Some(None),
        Some(deadline) => parse_deadline(deadline),
    };
    if deadline.is_none() {
        issues.push(&at(&[], &["deadline"]), "Expected a date (YYYY-MM-DD).");
    }

    let chapters = details
        .and_then(|d| d.get("chapters"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if chapters.len() > MAX_ROWS {
        issues.push(
            &at(&[], &["details", "chapters"]),
            format!("At most {MAX_ROWS} chapters."),
        );
    }
    let modules: Vec<Value> = chapters
        .iter()
        .enumerate()
        .map(|(c, chapter)| {
            let base = at(&[], &["details", "chapters", &c.to_string()]);
            issues.check_text(
                &at(&base, &["title"]),
                text(chapter, "title").unwrap_or_default(),
                1,
                255,
            );
            if let Some(description) = text(chapter, "description") {
                issues.check_text(&at(&base, &["description"]), description, 0, 10_000);
            }
            let contents = chapter
                .get("contents")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if contents.len() > MAX_ROWS {
                issues.push(
                    &at(&base, &["contents"]),
                    format!("At most {MAX_ROWS} contents."),
                );
            }
            let files: Vec<Value> = contents
                .iter()
                .enumerate()
                .map(|(f, content)| {
                    content_body(
                        content,
                        &at(&base, &["contents", &f.to_string()]),
                        keep_ids,
                        &mut issues,
                    )
                })
                .collect();
            let mut module = Map::new();
            if let Some(id) = keep_ids
                .then(|| text(chapter, "id").and_then(upstream_id))
                .flatten()
            {
                module.insert("id".into(), id.into());
            }
            module.insert(
                "name".into(),
                js::trim(text(chapter, "title").unwrap_or_default()).into(),
            );
            module.insert(
                "description".into(),
                blank_to_null(text(chapter, "description")),
            );
            module.insert("files".into(), Value::Array(files));
            Value::Object(module)
        })
        .collect();

    if !issues.0.is_empty() {
        return Err(validation_error(RequestLocation::Body, &issues.0));
    }
    let mandatory = course
        .get("mandatory")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            course
                .get("titleBadge")
                .and_then(|badge| text(badge, "variant"))
                == Some("mandatory")
        });
    Ok(json!({
        "name": js::trim(title),
        "description": if js::trim(description).is_empty() { Value::Null } else { description.into() },
        "category": blank_to_null(text(course, "category")),
        "level": level_of(course),
        "is_mandatory": mandatory,
        "deadline": deadline.flatten(),
        "source": text(course, "source").unwrap_or("internal"),
        "instructor": blank_to_null(instructor),
        "modules": modules,
    }))
}

/// The course as it was saved: the parsed body, its fields normalised, under the id the E-learning API gave it.
#[must_use]
pub fn saved_course(course: &Value, body: &Value, id: &Value) -> Value {
    let mut saved = course.as_object().cloned().unwrap_or_default();
    // The badges, level, flag and deadline are rebuilt from what was sent upstream.
    for key in [
        "titleBadge",
        "levelBadge",
        "mandatory",
        "level",
        "deadline",
        "category",
        "source",
    ] {
        saved.shift_remove(key);
    }
    saved.insert("id".into(), js::string(Some(id)).into());
    saved.insert("title".into(), body["name"].clone());
    saved.insert(
        "description".into(),
        course.get("description").cloned().unwrap_or(Value::Null),
    );
    if js::truthy(body.get("category")) {
        saved.insert("category".into(), body["category"].clone());
    }
    if js::truthy(body.get("level")) {
        saved.insert("level".into(), body["level"].clone());
        saved.insert(
            "levelBadge".into(),
            super::shape::level_badge(&body["level"]),
        );
    }
    let mandatory = js::truthy(body.get("is_mandatory"));
    saved.insert("mandatory".into(), mandatory.into());
    if mandatory {
        saved.insert("titleBadge".into(), mandatory_badge());
    }
    if js::truthy(body.get("deadline")) {
        saved.insert("deadline".into(), body["deadline"].clone());
    }
    saved.insert(
        "source".into(),
        body.get("source")
            .filter(|s| !s.is_null())
            .cloned()
            .unwrap_or_else(|| "internal".into()),
    );
    Value::Object(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(error: &mairie360_bffs_lib::HttpError) -> Vec<String> {
        error
            .details
            .iter()
            .filter_map(|detail| detail.path.clone())
            .collect()
    }

    #[test]
    fn mair_1150_parse_duration() {
        for (text, seconds) in [
            ("12 min", Some(720.0)),
            ("1 h 30", Some(5400.0)),
            ("1h30", Some(5400.0)),
            ("2 h 15 min", Some(8100.0)),
            ("90 s", Some(90.0)),
            ("2 min 10", Some(130.0)),
            ("12:30", Some(750.0)),
            ("1:02:00", Some(3720.0)),
            ("45", Some(2700.0)),
            ("1,5 h", Some(5400.0)),
            ("  ", None),
            ("", None),
        ] {
            assert_eq!(parse_duration(text), Some(seconds), "{text}");
        }
        for text in [
            "deux heures",
            "10 jours",
            "1 h 30 15 20",
            "12:75",
            "min",
            "30 s 10",
            "1.",
            "1 2",
        ] {
            assert_eq!(parse_duration(text), None, "{text}");
        }
    }

    #[test]
    fn mair_1150_parse_deadline() {
        for (text, date) in [
            ("2026-06-30", Some("2026-06-30")),
            ("2026-06-30T23:00:00Z", Some("2026-06-30")),
            ("30 juin 2026", Some("2026-06-30")),
            ("1er mars 2027", Some("2027-03-01")),
            ("15 Août 2026", Some("2026-08-15")),
            ("2024-02-29", Some("2024-02-29")),
            ("", None),
        ] {
            assert_eq!(
                parse_deadline(text),
                Some(date.map(str::to_owned)),
                "{text}"
            );
        }
        for text in [
            "2026-02-30",
            "30 brumaire 2026",
            "demain",
            "0050-01-01",
            "2026-06-30X",
            "2025-02-29",
            "2026/06/30",
        ] {
            assert_eq!(parse_deadline(text), None, "{text}");
        }
    }

    #[test]
    fn mair_1150_field_of_upstream_error() {
        for (text, field) in [
            ("url: not https", Some("href")),
            ("modules[2].files[0].file_type", Some("type")),
            ("is_mandatory", Some("mandatory")),
            (
                "modules[0].files[1].duration_seconds is negative",
                Some("duration"),
            ),
            ("nothing known", None),
            ("identifier", None),
        ] {
            assert_eq!(field_of_upstream_error(Some(text)), field, "{text}");
        }
        assert_eq!(field_of_upstream_error(None), None);
    }

    const BASE: &str = r#"{"id": "7", "title": "Cours", "description": ""}"#;

    fn base() -> Value {
        serde_json::from_str(BASE).unwrap()
    }

    #[test]
    fn mair_1150_an_admin_body_without_anything_optional_sends_the_defaults() {
        assert_eq!(
            to_course_body(&base(), true).unwrap(),
            json!({"name": "Cours", "description": null, "category": null, "level": null, "is_mandatory": false,
                "deadline": null, "source": "internal", "instructor": null, "modules": []})
        );
    }

    #[test]
    fn mair_1150_the_level_is_read_from_the_badge_and_duration_seconds_wins() {
        let mut course = base();
        course["levelBadge"] = json!({"label": "x", "variant": "intermediate"});
        course["details"] = json!({"title": "Cours", "description": "", "chapters": [{"id": "3", "title": "C", "contents": [{"id": "4", "title": "Q", "type": "quiz", "duration": "???", "durationSeconds": 60}]}]});
        let body = to_course_body(&course, true).unwrap();
        assert_eq!(body["level"], "intermediate");
        assert_eq!(body["modules"][0]["id"], 3);
        assert_eq!(body["modules"][0]["files"][0]["id"], 4);
        assert_eq!(body["modules"][0]["files"][0]["duration_seconds"], 60);
        let mut course = base();
        course["levelBadge"] = json!({"label": "Debutant"});
        assert_eq!(to_course_body(&course, false).unwrap()["level"], "beginner");
        course["levelBadge"] = json!({"label": "Expert"});
        assert_eq!(
            to_course_body(&course, false).unwrap()["level"],
            Value::Null
        );
    }

    #[test]
    fn mair_1500_the_course_and_chapter_durations_of_a_client_are_ignored() {
        let mut course = base();
        course["duration"] = json!("99 h");
        course["durationSeconds"] = json!(356_400);
        course["details"] = json!({"title": "Cours", "description": "", "duration": "77 h", "chapters": [
            {"id": "3", "title": "C", "duration": "88 h", "durationSeconds": 316_800, "contents": [
                {"id": "4", "title": "Q", "type": "quiz", "duration": "10 min"},
                {"id": "5", "title": "R", "type": "quiz"},
            ]},
        ]});
        let body = to_course_body(&course, true).unwrap();
        assert_eq!(body.get("duration"), None);
        assert_eq!(body.get("duration_seconds"), None);
        let module = &body["modules"][0];
        assert_eq!(module.get("duration"), None);
        assert_eq!(module.get("duration_seconds"), None);
        assert_eq!(module["files"][0]["duration_seconds"], 600);
        assert_eq!(module["files"][1]["duration_seconds"], Value::Null);
    }

    #[test]
    fn mair_1150_every_bound_of_the_api_is_a_400_naming_the_field() {
        let mut contents: Vec<Value> = (0..101)
            .map(|i| json!({"id": format!("n{i}"), "title": "Q", "type": "quiz"}))
            .collect();
        contents[0]["description"] = "d".repeat(10_001).into();
        contents[0]["durationSeconds"] = json!(3_000_000_000_i64);
        let mut course = base();
        course["title"] = "x".repeat(256).into();
        course["category"] = "c".repeat(129).into();
        course["details"] = json!({"title": "Cours", "description": "", "instructor": "i".repeat(256),
            "chapters": [{"id": "1", "title": "", "description": "d".repeat(10_001), "contents": contents}]});
        let error = to_course_body(&course, true).unwrap_err();
        assert_eq!(
            paths(&error),
            [
                "body.title",
                "body.category",
                "body.details.instructor",
                "body.details.chapters.0.title",
                "body.details.chapters.0.description",
                "body.details.chapters.0.contents",
                "body.details.chapters.0.contents.0.description",
                "body.details.chapters.0.contents.0.duration",
            ]
        );
    }

    #[test]
    fn mair_1509_a_course_title_holding_markup_is_a_400_and_an_ampersand_is_kept() {
        for title in ["<b>RGPD</b>", "RGPD <", "> RGPD"] {
            for keep_ids in [false, true] {
                let mut course = base();
                course["title"] = title.into();
                let error = to_course_body(&course, keep_ids).unwrap_err();
                assert_eq!(paths(&error), ["body.title"], "{title}");
                assert_eq!(error.details[0].message, "Must not contain < or >");
            }
        }
        let mut course = base();
        course["title"] = "Été & \"RGPD\" : l'essentiel".into();
        assert_eq!(
            to_course_body(&course, true).unwrap()["name"],
            "Été & \"RGPD\" : l'essentiel"
        );
    }

    /// Only the title of the course reaches an e-mail (the training reminder).
    #[test]
    fn mair_1509_chapter_and_content_titles_are_not_restricted() {
        let mut course = base();
        course["details"] = json!({"title": "Cours", "description": "", "chapters": [{"id": "1", "title": "a < b", "contents": [{"id": "2", "title": "b > a", "type": "quiz"}]}]});
        let body = to_course_body(&course, true).unwrap();
        assert_eq!(body["modules"][0]["name"], "a < b");
        assert_eq!(body["modules"][0]["files"][0]["title"], "b > a");
    }

    #[test]
    fn mair_1150_a_link_url_must_be_an_absolute_https_url() {
        let with_href = |href: Option<&str>| {
            let mut content = json!({"id": "l", "title": "L", "type": "link"});
            if let Some(href) = href {
                content["href"] = href.into();
            }
            let mut course = base();
            course["details"] = json!({"title": "Cours", "description": "", "chapters": [{"id": "1", "title": "C", "contents": [content]}]});
            to_course_body(&course, false)
        };
        assert_eq!(
            with_href(Some("https://example.org/a")).unwrap()["modules"][0]["files"][0]["url"],
            "https://example.org/a"
        );
        for href in [
            None,
            Some("not a url"),
            Some("ftp://example.org"),
            Some("https://exa mple.org"),
        ] {
            assert!(with_href(href).is_err(), "{href:?}");
        }
    }

    #[test]
    fn saved_course_rebuilds_the_badges() {
        let mut course = base();
        course["titleBadge"] = json!({"label": "x"});
        course["extra"] = json!(1);
        let body = json!({"name": "Cours", "category": null, "level": "advanced", "is_mandatory": true, "deadline": "2027-01-01", "source": "platform"});
        let saved = saved_course(&course, &body, &json!(42));
        assert_eq!(saved["id"], "42");
        assert_eq!(saved["titleBadge"], mandatory_badge());
        assert_eq!(
            saved["levelBadge"],
            json!({"label": "Avancé", "variant": "advanced"})
        );
        assert_eq!(saved["deadline"], "2027-01-01");
        assert_eq!(saved["source"], "platform");
        assert!(saved.get("category").is_none());
    }
}
