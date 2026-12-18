//! What the settings routes accept from the front and read from Core API, as zod schemas did: the request bodies give
//! a 400 naming every invalid field, Core's answers are whitelisted (unknown fields stripped) or invalid.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::validate::{js_trim, optional_fields, Check};

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid regex")
}

static NO_MARKUP: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[^<>]*$"));
static PHONE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:\+?[0-9\s.()\-]+)?$"));
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Z]{2}$"));
static ONE_LINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[^\r\n]*$"));
static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[a-z]{2,3}(-[A-Z]{2})?$"));
static NOT_BLANK: LazyLock<Regex> = LazyLock::new(|| pattern(r"\S"));
static NO_CONTROL: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\P{Cc}*$"));

const NO_MARKUP_MESSAGE: &str = "Must not contain < or >";

/// Profile fields an edit can change (`current_password` alone is not one).
pub const PROFILE_FIELDS: [&str; 7] = [
    "first_name",
    "last_name",
    "email",
    "phone",
    "phone_country",
    "biography",
    "job_title",
];
const PROFILE_PATCH_KEYS: [&str; 8] = [
    "first_name",
    "last_name",
    "email",
    "phone",
    "phone_country",
    "current_password",
    "biography",
    "job_title",
];

pub const THEMES: [&str; 3] = ["light", "dark", "system"];
/// The fonts the Settings front offers; `null` resets to the system font.
const FONT_FAMILIES: [&str; 4] = ["system", "geist", "atkinson", "lora"];
/// The values the Settings front offers. Core stores any short text, so the BFF is stricter.
const DENSITIES: [&str; 3] = ["compact", "normal", "comfortable"];
const DATE_FORMATS: [&str; 3] = ["DD/MM/YYYY", "MM/DD/YYYY", "YYYY-MM-DD"];

pub const APPEARANCE_FIELDS: [&str; 4] = ["theme", "font_family", "font_size", "density"];
pub const GENERAL_FIELDS: [&str; 6] = [
    "language",
    "timezone",
    "date_format",
    "home_page",
    "auto_open_notifications",
    "autosave",
];
pub const NOTIFICATION_FIELDS: [&str; 10] = [
    "email",
    "push",
    "desktop",
    "messages",
    "projects",
    "calendar",
    "system_updates",
    "login_alerts",
    "training",
    "email_frequency",
];

/// How the notifications are e-mailed (MAIR-1397): one each, or a digest every hour or every day.
pub const EMAIL_FREQUENCIES: [&str; 3] = ["immediate", "hourly", "daily"];

/// The valid value, or the issues.
pub type Parsed<T> = Result<T, Check>;

fn done<T>(check: Check, value: T) -> Parsed<T> {
    if check.is_valid() {
        Ok(value)
    } else {
        Err(check)
    }
}

/// A trimmed string of `min` to `max` characters.
fn trimmed(
    check: &mut Check,
    path: &str,
    value: Option<&Value>,
    min: usize,
    max: usize,
) -> Option<String> {
    let text = js_trim(&check.string(path, value)?).to_owned();
    check.length(path, &text, min, max);
    Some(text)
}

fn person_name(check: &mut Check, path: &str, value: Option<&Value>) -> Option<Value> {
    let text = trimmed(check, path, value, 1, 64)?;
    check.matches(path, &text, &NO_MARKUP, NO_MARKUP_MESSAGE);
    Some(Value::String(text))
}

/// `PATCH /settings/profile`: the fields sent, trimmed where the schema trims; no unknown field.
pub fn profile_patch(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    let Some(input) = check.object("", body) else {
        return Err(check);
    };
    optional_fields(
        &mut check,
        input,
        &mut output,
        &PROFILE_PATCH_KEYS,
        |check, field, value| {
            let value = Some(value);
            match field {
                "first_name" | "last_name" => person_name(check, field, value),
                "email" => {
                    let text = js_trim(&check.string(field, value)?).to_owned();
                    check.email(field, &text);
                    check.length(field, &text, 0, 320);
                    Some(Value::String(text))
                }
                // Core parses the number as typed against `phone_country`, or its own `+` prefix; `null` or `""` clears it.
                "phone" => check.nullable(field, value, |check, path, value| {
                    let text = check.string(path, value)?;
                    check.length(path, &text, 0, 32);
                    check.matches(
                    path,
                    &text,
                    &PHONE,
                    "Expected a phone number: digits, spaces, `.`, `-`, `(`, `)` and a leading `+`",
                );
                    Some(Value::String(text))
                }),
                "phone_country" => check.nullable(field, value, |check, path, value| {
                    let text = check.string(path, value)?;
                    check.matches(path, &text, &COUNTRY, "Expected an ISO 3166-1 alpha-2 code");
                    Some(Value::String(text))
                }),
                "current_password" => {
                    let text = check.string(field, value)?;
                    check.length(field, &text, 1, 255);
                    Some(Value::String(text))
                }
                "biography" => check.nullable(field, value, |check, path, value| {
                    let text = check.string(path, value)?;
                    check.length(path, &text, 0, 1000);
                    Some(Value::String(text))
                }),
                _ => check.nullable(field, value, |check, path, value| {
                    let text = check.string(path, value)?;
                    check.length(path, &text, 0, 100);
                    check.matches(path, &text, &ONE_LINE, "Must fit on one line");
                    Some(Value::String(text))
                }),
            }
        },
    );
    check.strict(input, &PROFILE_PATCH_KEYS);
    done(check, output)
}

/// Core's `check_text`: 1 to `max` characters, not blank, no control character.
fn preference_text(
    check: &mut Check,
    path: &str,
    value: Option<&Value>,
    max: usize,
) -> Option<Value> {
    let text = check.string(path, value)?;
    check.length(path, &text, 0, max);
    check.matches(path, &text, &NOT_BLANK, "Must not be blank");
    check.matches(
        path,
        &text,
        &NO_CONTROL,
        "Must not contain control characters",
    );
    Some(Value::String(text))
}

/// The edit of one preference section: only its own fields, each nullable (`null` resets it).
pub fn section_patch(section: &str, body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    let Some(input) = check.object("", body) else {
        return Err(check);
    };
    let fields: &[&str] = match section {
        "appearance" => &APPEARANCE_FIELDS,
        "general" => &GENERAL_FIELDS,
        _ => &NOTIFICATION_FIELDS,
    };
    optional_fields(
        &mut check,
        input,
        &mut output,
        fields,
        |check, field, value| {
            check.nullable(field, Some(value), |check, path, value| match path {
                "theme" => check.one_of(path, value, &THEMES),
                "font_family" => check.one_of(path, value, &FONT_FAMILIES),
                "font_size" => check.integer(path, value, Some(1.0), Some(32767.0)),
                "density" => check.one_of(path, value, &DENSITIES),
                "language" => {
                    let text = check.string(path, value)?;
                    check.matches(
                        path,
                        &text,
                        &LANGUAGE,
                        "Must be a language code such as `fr` or `fr-FR`",
                    );
                    Some(Value::String(text))
                }
                "timezone" => preference_text(check, path, value, 64),
                "date_format" => check.one_of(path, value, &DATE_FORMATS),
                "home_page" => preference_text(check, path, value, 128),
                "email_frequency" => check.one_of(path, value, &EMAIL_FREQUENCIES),
                _ => check.boolean(path, value),
            })
        },
    );
    check.strict(input, fields);
    done(check, output)
}

/// `{ code }` of the second factor: six digits or a backup code, trimmed.
pub fn two_factor_code(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    if let Some(input) = check.object("", body) {
        if let Some(code) = trimmed(&mut check, "code", input.get("code"), 1, 32) {
            output.insert("code".into(), Value::String(code));
        }
    }
    done(check, output)
}

/// `{ password, code }` turning the second factor off.
pub fn two_factor_disable(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    if let Some(input) = check.object("", body) {
        if let Some(password) = check.string("password", input.get("password")) {
            check.length("password", &password, 1, 255);
            output.insert("password".into(), Value::String(password));
        }
        if let Some(code) = trimmed(&mut check, "code", input.get("code"), 1, 32) {
            output.insert("code".into(), Value::String(code));
        }
    }
    done(check, output)
}

/// The proof asked before a passkey is added: exactly one of `current_password` (1 to 255 characters) or
/// `code` (a TOTP or backup code, trimmed, 1 to 32 characters). Core checks it; a session alone starts nothing.
pub fn passkey_reverification(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    if let Some(input) = check.object("", body) {
        check.strict(input, &["current_password", "code"]);
        match (input.get("current_password"), input.get("code")) {
            (Some(password), None) => {
                if let Some(password) = check.string("current_password", Some(password)) {
                    check.length("current_password", &password, 1, 255);
                    output.insert("current_password".into(), Value::String(password));
                }
            }
            (None, Some(code)) => {
                if let Some(code) = trimmed(&mut check, "code", Some(code), 1, 32) {
                    output.insert("code".into(), Value::String(code));
                }
            }
            _ => check.issue("", "Give exactly one of current_password or code"),
        }
    }
    done(check, output)
}

/// `{ label, credential }` of a passkey registration; the credential is forwarded as is (Core verifies it).
pub fn passkey_register(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    if let Some(input) = check.object("", body) {
        if let Some(label) = trimmed(&mut check, "label", input.get("label"), 1, 100) {
            check.matches("label", &label, &NO_MARKUP, NO_MARKUP_MESSAGE);
            output.insert("label".into(), Value::String(label));
        }
        match input.get("credential") {
            Some(credential @ Value::Object(_)) => {
                output.insert("credential".into(), credential.clone());
            }
            other => check.issue(
                "credential",
                format!(
                    "Invalid input: expected record, received {}",
                    match other {
                        None => "undefined",
                        Some(Value::Null) => "null",
                        Some(Value::Array(_)) => "array",
                        Some(Value::String(_)) => "string",
                        Some(Value::Number(_)) => "number",
                        _ => "boolean",
                    }
                ),
            ),
        }
    }
    done(check, output)
}

/// `{ current_password, new_password }` of a password change; no other field.
pub fn password_change(body: Option<&Value>) -> Parsed<Map<String, Value>> {
    let mut check = Check::default();
    let mut output = Map::new();
    let Some(input) = check.object("", body) else {
        return Err(check);
    };
    for (field, min) in [("current_password", 1), ("new_password", 8)] {
        if let Some(text) = check.string(field, input.get(field)) {
            check.length(field, &text, min, 255);
            output.insert(field.into(), Value::String(text));
        }
    }
    check.strict(input, &["current_password", "new_password"]);
    done(check, output)
}

// --- Core answers ---

fn string_field(
    check: &mut Check,
    input: &Map<String, Value>,
    output: &mut Map<String, Value>,
    field: &str,
) {
    if let Some(text) = check.string(field, input.get(field)) {
        output.insert(field.into(), Value::String(text));
    }
}

fn nullable_string(check: &mut Check, path: &str, value: Option<&Value>) -> Option<Value> {
    check.nullable(path, value, |check, path, value| {
        check.string(path, value).map(Value::String)
    })
}

/// Core's profile (`GET /api/v1/user/me/`) as the settings profile: groups, role and status do not leave the BFF.
pub fn profile(value: &Value) -> Option<Value> {
    let mut check = Check::default();
    let input = check.object("", Some(value))?;
    let mut output = Map::new();
    for field in ["first_name", "last_name", "email"] {
        string_field(&mut check, input, &mut output, field);
    }
    if let Some(Value::String(email)) = output.get("email") {
        let email = email.clone();
        check.email("email", &email);
    }
    optional_fields(
        &mut check,
        input,
        &mut output,
        &["phone", "phone_country"],
        |check, field, value| nullable_string(check, field, Some(value)),
    );
    optional_fields(
        &mut check,
        input,
        &mut output,
        &["pending_email"],
        |check, field, value| {
            check.nullable(field, Some(value), |check, path, value| {
                let text = check.string(path, value)?;
                check.email(path, &text);
                Some(Value::String(text))
            })
        },
    );
    optional_fields(
        &mut check,
        input,
        &mut output,
        &["biography", "job_title"],
        |check, field, value| nullable_string(check, field, Some(value)),
    );
    let has_photo = match input.get("has_photo") {
        None => Some(Value::Bool(false)),
        value => check.boolean("has_photo", value),
    };
    if let Some(has_photo) = has_photo {
        output.insert("has_photo".into(), has_photo);
    }
    optional_fields(
        &mut check,
        input,
        &mut output,
        &["service"],
        |check, field, value| {
            check.nullable(field, Some(value), |check, path, value| {
                let service = check.object(path, value)?;
                let id = check.integer(&format!("{path}.id"), service.get("id"), None, None)?;
                let name = check.string(&format!("{path}.name"), service.get("name"))?;
                Some(serde_json::json!({ "id": id, "name": name }))
            })
        },
    );
    check.is_valid().then_some(Value::Object(output))
}

fn session(check: &mut Check, value: &Value) -> Option<Value> {
    let input = check.object("", Some(value))?;
    let mut output = Map::new();
    for field in [
        "id",
        "device_info",
        "ip_address",
        "created_at",
        "expires_at",
    ] {
        string_field(check, input, &mut output, field);
    }
    optional_fields(
        check,
        input,
        &mut output,
        &["revoked_at"],
        |check, field, value| nullable_string(check, field, Some(value)),
    );
    Some(Value::Object(output))
}

/// `{ sessions }` of Core's active sessions or history, each session whitelisted.
pub fn sessions(value: &Value) -> Option<Vec<Value>> {
    let mut check = Check::default();
    let input = check.object("", Some(value))?;
    let Some(Value::Array(items)) = input.get("sessions") else {
        return None;
    };
    let sessions: Vec<Value> = items
        .iter()
        .filter_map(|item| session(&mut check, item))
        .collect();
    (check.is_valid() && sessions.len() == items.len()).then_some(sessions)
}

/// Core's preferences (`UserPreferences`): every field optional and nullable, a missing one being `null`.
pub fn preferences(value: &Value) -> Option<Map<String, Value>> {
    let mut check = Check::default();
    let input = check.object("", Some(value))?;
    let mut output = Map::new();
    for field in APPEARANCE_FIELDS.iter().chain(GENERAL_FIELDS.iter()) {
        let read = check.nullish(field, input.get(*field), |check, path, value| match path {
            "theme" => check.one_of(path, value, &THEMES),
            "font_size" => check.integer(path, value, None, None),
            "auto_open_notifications" | "autosave" => check.boolean(path, value),
            _ => check.string(path, value).map(Value::String),
        });
        if let Some(read) = read {
            output.insert((*field).to_owned(), read);
        }
    }
    check.is_valid().then_some(output)
}

/// Core's notification settings: nine nullable flags and the e-mail frequency, a missing one being `null`.
pub fn notifications(value: &Value) -> Option<Map<String, Value>> {
    let mut check = Check::default();
    let input = check.object("", Some(value))?;
    let mut output = Map::new();
    for field in NOTIFICATION_FIELDS {
        if let Some(read) = check.nullish(field, input.get(field), |check, path, value| {
            if path == "email_frequency" {
                check.one_of(path, value, &EMAIL_FREQUENCIES)
            } else {
                check.boolean(path, value)
            }
        }) {
            output.insert(field.to_owned(), read);
        }
    }
    check.is_valid().then_some(output)
}

/// The `fields` of a Core answer, in that order.
#[must_use]
pub fn pick(fields: &[&str], source: &Map<String, Value>) -> Value {
    Value::Object(
        fields
            .iter()
            .map(|field| {
                (
                    (*field).to_owned(),
                    source.get(*field).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}

/// Reads the listed fields of an object answer with `read`; any other field is stripped.
fn whitelist(
    value: &Value,
    fields: &[&str],
    read: impl Fn(&mut Check, &str, Option<&Value>) -> Option<Value>,
) -> Option<Value> {
    let mut check = Check::default();
    let input = check.object("", Some(value))?;
    let mut output = Map::new();
    for field in fields {
        if let Some(read) = read(&mut check, field, input.get(*field)) {
            output.insert((*field).to_owned(), read);
        }
    }
    check.is_valid().then_some(Value::Object(output))
}

/// `{ enabled, backup_codes_remaining }`.
pub fn two_factor_status(value: &Value) -> Option<Value> {
    whitelist(
        value,
        &["enabled", "backup_codes_remaining"],
        |check, path, value| {
            if path == "enabled" {
                check.boolean(path, value)
            } else {
                check.integer(path, value, None, None)
            }
        },
    )
}

/// `{ secret, otpauth_uri }` of a new enrolment.
pub fn two_factor_setup(value: &Value) -> Option<Value> {
    whitelist(value, &["secret", "otpauth_uri"], |check, path, value| {
        check.string(path, value).map(Value::String)
    })
}

/// `{ backup_codes }`: ten single-use codes.
pub fn backup_codes(value: &Value) -> Option<Value> {
    whitelist(value, &["backup_codes"], |check, path, value| match value {
        Some(Value::Array(codes)) if codes.iter().all(Value::is_string) => {
            Some(Value::Array(codes.clone()))
        }
        _ => {
            check.issue(path, "Invalid input");
            None
        }
    })
}

/// A passkey: never the key, only its id, label, manager name and dates.
pub fn passkey(value: &Value) -> Option<Value> {
    whitelist(
        value,
        &["id", "label", "provider", "created_at", "last_used_at"],
        |check, path, value| match path {
            "id" => check.integer(path, value, None, None),
            "label" | "created_at" => check.string(path, value).map(Value::String),
            _ => nullable_string(check, path, value),
        },
    )
}

/// The list of the caller's passkeys.
pub fn passkeys(value: &Value) -> Option<Value> {
    let Value::Array(items) = value else {
        return None;
    };
    items
        .iter()
        .map(passkey)
        .collect::<Option<Vec<_>>>()
        .map(Value::Array)
}

/// `{ options }`: the WebAuthn creation options, relayed whole.
pub fn passkey_options(value: &Value) -> Option<Value> {
    whitelist(value, &["options"], |check, path, value| match value {
        Some(options @ Value::Object(_)) => Some(options.clone()),
        _ => {
            check.issue(path, "Invalid input");
            None
        }
    })
}

/// `{ revoked }`: how many sessions Core ended.
pub fn revoked(value: &Value) -> Option<Value> {
    whitelist(value, &["revoked"], |check, path, value| {
        check.integer(path, value, None, None)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(check: &Check) -> Vec<String> {
        check
            .issues
            .iter()
            .map(|issue| issue.path.join("."))
            .collect()
    }

    #[test]
    fn trims_and_checks_the_profile_patch() {
        let patch = profile_patch(Some(
            &json!({ "first_name": " Anne ", "email": " a@b.fr ", "phone": null }),
        ))
        .unwrap();
        assert_eq!(
            Value::Object(patch),
            json!({ "first_name": "Anne", "email": "a@b.fr", "phone": null })
        );
        let check = profile_patch(Some(&json!({ "email": "nope", "status": "x" }))).unwrap_err();
        assert_eq!(paths(&check), ["email", ""]);
        let check = profile_patch(None).unwrap_err();
        assert_eq!(
            check.issues[0].message,
            "Invalid input: expected object, received undefined"
        );
    }

    #[test]
    fn checks_the_preference_sections() {
        assert!(section_patch(
            "appearance",
            Some(&json!({ "theme": null, "font_family": "lora" }))
        )
        .is_ok());
        let check = section_patch(
            "general",
            Some(&json!({ "timezone": "Europe/\u{0}Paris", "theme": "dark" })),
        )
        .unwrap_err();
        assert_eq!(paths(&check), ["timezone", ""]);
        assert!(section_patch("notifications", Some(&json!({ "email": "yes" }))).is_err());
    }

    #[test]
    fn whitelists_core_answers() {
        let me = json!({ "first_name": "A", "last_name": "B", "email": "a@b.fr", "groups": [], "service": { "id": 3, "name": "Voirie", "x": 1 } });
        assert_eq!(
            profile(&me).unwrap(),
            json!({ "first_name": "A", "last_name": "B", "email": "a@b.fr", "has_photo": false, "service": { "id": 3, "name": "Voirie" } })
        );
        assert!(profile(&json!({ "first_name": "A", "last_name": "B" })).is_none());
        assert!(sessions(&json!({ "sessions": [{ "id": "s" }] })).is_none());
        assert!(preferences(&json!({ "theme": "neon" })).is_none());
        assert!(passkeys(
            &json!([{ "id": 1, "label": "x", "created_at": "t", "last_used_at": null }])
        )
        .is_none());
        assert!(backup_codes(&json!({ "backup_codes": [1] })).is_none());
        assert!(passkey_options(&json!({ "options": [] })).is_none());
    }
}
