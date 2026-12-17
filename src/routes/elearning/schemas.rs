//! Request schemas of the e-learning routes (the zod schemas of the contract).

use super::validate::{Field, NumRule, Presence, Rule, StrRule, STRING};

/// `^[1-9]\d{0,14}$`: E-learning API identifiers are positive integers, exposed as decimal strings.
fn is_numeric_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=15).contains(&bytes.len())
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(u8::is_ascii_digit)
}

/// No control character (`^[^\u0000-\u001f\u007f]*$`).
fn has_no_control(text: &str) -> bool {
    !text.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
}

pub const NUMERIC_ID: Rule = Rule::Str(StrRule {
    trim: false,
    min: None,
    max: None,
    pattern: Some((is_numeric_id, "Expected a positive integer identifier")),
});

const fn field(name: &'static str, rule: Rule) -> Field {
    Field {
        name,
        rule,
        presence: Presence::Required,
    }
}

const fn optional(name: &'static str, rule: Rule) -> Field {
    Field {
        name,
        rule,
        presence: Presence::Optional,
    }
}

const fn number(int: bool, min: Option<f64>, max: Option<f64>) -> Rule {
    Rule::Num(NumRule {
        coerce: false,
        int,
        min,
        max,
    })
}

const fn coerced(min: f64, max: Option<f64>) -> Rule {
    Rule::Num(NumRule {
        coerce: true,
        int: true,
        min: Some(min),
        max,
    })
}

pub const COURSE_ID_PARAMS: Rule = Rule::Obj(&[field("courseId", NUMERIC_ID)]);
pub const COURSE_CONTENT_PARAMS: Rule = Rule::Obj(&[
    field("courseId", NUMERIC_ID),
    field("contentId", NUMERIC_ID),
]);
pub const CHAPTER_CONTENT_PARAMS: Rule = Rule::Obj(&[
    field("courseId", NUMERIC_ID),
    field("chapterId", NUMERIC_ID),
    field("contentId", NUMERIC_ID),
]);
pub const ADMIN_LEARNER_PARAMS: Rule =
    Rule::Obj(&[field("courseId", NUMERIC_ID), field("userId", NUMERIC_ID)]);

pub const COMPLETE_CONTENT_BODY: Rule = Rule::Obj(&[
    field("chapterId", NUMERIC_ID),
    field("completed", Rule::Bool),
]);
pub const SUBMIT_RATING_BODY: Rule =
    Rule::Obj(&[field("rating", number(true, Some(1.0), Some(5.0)))]);
/// Written review: the rating and its comment, 1 to 5 000 characters once trimmed.
pub const SUBMIT_REVIEW_BODY: Rule = Rule::Obj(&[
    field("rating", number(true, Some(1.0), Some(5.0))),
    field(
        "comment",
        Rule::Str(StrRule {
            trim: true,
            min: Some(1),
            max: Some(5000),
            pattern: None,
        }),
    ),
]);
pub const YEAR_QUERY: Rule = Rule::Obj(&[optional("year", coerced(2000.0, Some(2100.0)))]);

pub const CATALOG_STATUSES: &[&str] = &["all", "not-started", "in-progress", "completed"];
pub const CATALOG_QUERY: Rule = Rule::Obj(&[
    optional("search", STRING),
    optional("category", STRING),
    optional("status", Rule::Enum(CATALOG_STATUSES)),
    optional("page", coerced(1.0, None)),
    optional("pageSize", coerced(1.0, Some(100.0))),
]);

const LIMIT: Field = Field {
    name: "limit",
    rule: coerced(1.0, Some(200.0)),
    presence: Presence::Default(50.0),
};
const OFFSET: Field = Field {
    name: "offset",
    rule: coerced(0.0, Some(1_000_000.0)),
    presence: Presence::Default(0.0),
};
pub const ADMIN_AGENTS_QUERY: Rule = Rule::Obj(&[
    optional(
        "search",
        Rule::Str(StrRule {
            trim: true,
            min: Some(1),
            max: Some(100),
            pattern: Some((has_no_control, "Must not contain a control character")),
        }),
    ),
    LIMIT,
    OFFSET,
    optional("excludeCourseId", NUMERIC_ID),
]);
pub const LEARNERS_QUERY: Rule = Rule::Obj(&[LIMIT, OFFSET]);

/// `AdminUploadBody`: the file a course content is about to upload (the E-learning API checks the limits).
pub const ADMIN_UPLOAD_BODY: Rule = Rule::Obj(&[
    field("type", Rule::Enum(&["pdf", "video"])),
    field(
        "fileName",
        Rule::Str(StrRule {
            trim: true,
            min: Some(1),
            max: Some(255),
            pattern: Some((has_no_control, "Expected no control character")),
        }),
    ),
    field(
        "contentType",
        Rule::Str(StrRule {
            trim: false,
            min: Some(1),
            max: Some(255),
            pattern: None,
        }),
    ),
    field(
        "sizeBytes",
        number(true, Some(1.0), Some(9_007_199_254_740_991.0)),
    ),
]);
pub const SEND_REMINDERS_BODY: Rule = Rule::Obj(&[optional(
    "userIds",
    Rule::Arr {
        item: &NUMERIC_ID,
        min: None,
        max: Some(1000),
    },
)]);
pub const ENROL_LEARNERS_BODY: Rule = Rule::Obj(&[field(
    "userIds",
    Rule::Arr {
        item: &NUMERIC_ID,
        min: Some(1),
        max: Some(200),
    },
)]);

// The course as the front edits it (`ElearningCourse`).

const BADGE_VARIANTS: &[&str] = &[
    "default",
    "beginner",
    "intermediate",
    "advanced",
    "inProgress",
    "completed",
    "mandatory",
    "notStarted",
];
pub const CONTENT_TYPES: &[&str] = &["video", "pdf", "document", "link", "quiz", "audio", "other"];
pub const COURSE_LEVELS: &[&str] = &["beginner", "intermediate", "advanced"];
const COURSE_SOURCES: &[&str] = &["internal", "platform"];
const COURSE_STATUSES: &[&str] = &["not-started", "in-progress", "completed"];

const RATING_DISTRIBUTION: Rule = Rule::Obj(&[
    optional("1", number(false, Some(0.0), None)),
    optional("2", number(false, Some(0.0), None)),
    optional("3", number(false, Some(0.0), None)),
    optional("4", number(false, Some(0.0), None)),
    optional("5", number(false, Some(0.0), None)),
]);
const COMPLETION_RATING: Rule = Rule::Obj(&[
    optional("initialValue", number(false, Some(1.0), Some(5.0))),
    optional("max", number(false, Some(1.0), None)),
    optional("submitted", Rule::Bool),
    optional("disabled", Rule::Bool),
    optional("title", STRING),
    optional("helperText", STRING),
    optional("submitLabel", STRING),
    optional("submittedLabel", STRING),
]);
const COURSE_BADGE: Rule = Rule::Obj(&[
    field("label", STRING),
    optional("variant", Rule::Enum(BADGE_VARIANTS)),
]);
const COURSE_CONTENT: Rule = Rule::Obj(&[
    field("id", STRING),
    field("title", STRING),
    field("type", Rule::Enum(CONTENT_TYPES)),
    optional("description", STRING),
    optional("duration", STRING),
    optional("durationSeconds", number(true, Some(0.0), None)),
    optional("fileName", STRING),
    optional("href", STRING),
    optional("uploadKey", STRING),
    optional("completed", Rule::Bool),
    optional("required", Rule::Bool),
]);
const COURSE_CHAPTER: Rule = Rule::Obj(&[
    field("id", STRING),
    field("title", STRING),
    optional("description", STRING),
    optional("duration", STRING),
    optional("durationSeconds", number(true, Some(0.0), None)),
    optional("completed", Rule::Bool),
    optional("active", Rule::Bool),
    optional(
        "contents",
        Rule::Arr {
            item: &COURSE_CONTENT,
            min: None,
            max: None,
        },
    ),
]);
const COURSE_DETAILS: Rule = Rule::Obj(&[
    field("title", STRING),
    optional("subtitle", STRING),
    field("description", STRING),
    optional("instructor", STRING),
    optional("duration", STRING),
    optional("rating", Rule::NumOrStr),
    optional("ratingLabel", STRING),
    optional("ratingDistribution", RATING_DISTRIBUTION),
    optional("progress", number(false, Some(0.0), Some(100.0))),
    optional("completed", Rule::Bool),
    optional("completionRating", COMPLETION_RATING),
    field(
        "chapters",
        Rule::Arr {
            item: &COURSE_CHAPTER,
            min: None,
            max: None,
        },
    ),
]);

macro_rules! course_fields {
    ($id:expr) => {
        &[
            $id,
            field("title", STRING),
            field("description", STRING),
            optional("instructor", STRING),
            optional("rating", Rule::NumOrStr),
            optional("ratingCount", number(true, Some(0.0), None)),
            optional("duration", STRING),
            optional("durationSeconds", number(true, Some(0.0), None)),
            optional("chapters", Rule::NumOrStr),
            optional("learners", Rule::NumOrStr),
            optional("category", STRING),
            optional("level", Rule::Enum(COURSE_LEVELS)),
            optional("mandatory", Rule::Bool),
            optional("source", Rule::Enum(COURSE_SOURCES)),
            optional("statusValue", Rule::Enum(COURSE_STATUSES)),
            optional("titleBadge", COURSE_BADGE),
            optional("levelBadge", COURSE_BADGE),
            optional("statusBadge", COURSE_BADGE),
            optional("progress", number(false, Some(0.0), Some(100.0))),
            optional("deadline", STRING),
            optional("startedAt", STRING),
            optional("completedAt", STRING),
            optional("lastActivityAt", STRING),
            optional("lastReminderAt", STRING),
            optional("ratingDistribution", RATING_DISTRIBUTION),
            optional("details", COURSE_DETAILS),
        ]
    };
}

/// `ElearningCourse`: the body of `PATCH /elearning/admin/courses/{courseId}`.
pub const ELEARNING_COURSE: Rule = Rule::Obj(course_fields!(field("id", STRING)));
/// `AdminCourseCreateBody`: the same, its `id` optional.
pub const ADMIN_COURSE_CREATE_BODY: Rule = Rule::Obj(course_fields!(optional("id", STRING)));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_ids_and_control_characters() {
        assert!(is_numeric_id("1"));
        assert!(is_numeric_id("999999999999999"));
        assert!(!is_numeric_id("1000000000000000"));
        assert!(!is_numeric_id("0"));
        assert!(!is_numeric_id("01"));
        assert!(!is_numeric_id("1a"));
        assert!(!is_numeric_id(""));
        assert!(has_no_control("martin"));
        assert!(!has_no_control("mar\u{0}tin"));
        assert!(!has_no_control("a\u{7f}b"));
    }
}
