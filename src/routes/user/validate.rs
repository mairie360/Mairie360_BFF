//! Request validation with the rules and messages of the zod schemas of the Express BFF: one
//! `{ path: "<location>.<field>", message }` detail per issue, unknown keys dropped (or refused by a strict schema),
//! strings trimmed where zod trimmed them, `z.coerce` numbers read like JavaScript's `Number()`. Handlers forward the
//! parsed value, never the raw body.

use std::sync::LazyLock;

use actix_web::HttpRequest;
use mairie360_bffs_lib::errors::HttpError;
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use regex::Regex;
use serde_json::{Map, Number, Value};

/// zod's e-mail pattern.
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$")
        .expect("valid regex")
});
/// zod's UUID pattern (any version, nil and max).
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$")
        .expect("valid regex")
});
/// zod's IPv4 pattern.
static IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])$")
        .expect("valid regex")
});
/// zod's IPv6 pattern.
static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(([0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}|([0-9a-fA-F]{1,4}:){1,7}:|([0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}|([0-9a-fA-F]{1,4}:){1,5}(:[0-9a-fA-F]{1,4}){1,2}|([0-9a-fA-F]{1,4}:){1,4}(:[0-9a-fA-F]{1,4}){1,3}|([0-9a-fA-F]{1,4}:){1,3}(:[0-9a-fA-F]{1,4}){1,4}|([0-9a-fA-F]{1,4}:){1,2}(:[0-9a-fA-F]{1,4}){1,5}|[0-9a-fA-F]{1,4}:((:[0-9a-fA-F]{1,4}){1,6})|:((:[0-9a-fA-F]{1,4}){1,7}|:))$")
        .expect("valid regex")
});

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A custom check of a string: the message when `accepts` is false.
pub type StringCheck = (fn(&str) -> bool, &'static str);

/// Rules of a string field (`z.string()...`), checked in this order on the trimmed value when `trim`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Text {
    pub trim: bool,
    pub min: Option<usize>,
    pub max: Option<usize>,
    pub email: bool,
    pub uuid: bool,
    pub checks: &'static [StringCheck],
}

/// Rules of a number field (`z.number().int()...`, or `z.coerce.number()...` with `coerce`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Integer {
    pub coerce: bool,
    /// `.positive()`: above 0.
    pub positive: bool,
    pub min: Option<i64>,
    pub max: Option<i64>,
}

/// The type of a field.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Text(Text),
    Integer(Integer),
    Boolean,
    Enum(&'static [&'static str]),
    /// `z.array(z.enum(values)).max(max)`.
    EnumList {
        values: &'static [&'static str],
        max: usize,
    },
    /// `z.record(z.string(), z.unknown())`: any JSON object.
    Record,
    /// `z.union([z.ipv4(), z.ipv6()])`.
    IpAddress,
}

/// One field of an object schema.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
    pub optional: bool,
    pub nullable: bool,
    /// `.default(n)` of an optional number.
    pub default: Option<i64>,
}

impl Field {
    #[must_use]
    pub const fn required(name: &'static str, kind: Kind) -> Self {
        Self {
            name,
            kind,
            optional: false,
            nullable: false,
            default: None,
        }
    }

    #[must_use]
    pub const fn optional(name: &'static str, kind: Kind) -> Self {
        Self {
            name,
            kind,
            optional: true,
            nullable: false,
            default: None,
        }
    }

    #[must_use]
    pub const fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }

    #[must_use]
    pub const fn or(mut self, default: i64) -> Self {
        self.default = Some(default);
        self
    }
}

/// zod's name of a JSON value's type.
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

/// JavaScript's `Number(value)` for a string: trimmed, empty is 0, `0x` / `0o` / `0b` prefixes, `Infinity`.
#[must_use]
pub fn js_number(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if text.len() > 2 && text[..2].eq_ignore_ascii_case(prefix) {
            return u64::from_str_radix(&text[2..], radix).map_or(f64::NAN, |value| value as f64);
        }
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    if unsigned == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let numeric = text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !numeric || text.matches(['+', '-']).count() > 2 {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// A finite number as JSON, an integer when it is one.
fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER {
        #[allow(clippy::cast_possible_truncation)]
        Value::Number(Number::from(number as i64))
    } else {
        Number::from_f64(number).map_or(Value::Null, Value::Number)
    }
}

fn check_text(rules: &Text, raw: &str, issues: &mut Vec<String>) -> String {
    let text = if rules.trim { raw.trim() } else { raw };
    let length = text.encode_utf16().count();
    if let Some(min) = rules.min {
        if length < min {
            issues.push(format!(
                "Too small: expected string to have >={min} characters"
            ));
        }
    }
    if let Some(max) = rules.max {
        if length > max {
            issues.push(format!(
                "Too big: expected string to have <={max} characters"
            ));
        }
    }
    if rules.email && !EMAIL.is_match(text) {
        issues.push("Invalid email address".to_owned());
    }
    if rules.uuid && !UUID.is_match(text) {
        issues.push("Invalid UUID".to_owned());
    }
    for (accepts, message) in rules.checks {
        if !accepts(text) {
            issues.push((*message).to_owned());
        }
    }
    text.to_owned()
}

fn check_integer(rules: &Integer, value: &Value, issues: &mut Vec<String>) -> Option<Value> {
    let number = match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if rules.coerce => js_number(text),
        Value::Bool(flag) if rules.coerce => f64::from(u8::from(*flag)),
        Value::Null if rules.coerce => 0.0,
        Value::Array(_) | Value::Object(_) if rules.coerce => f64::NAN,
        other => {
            issues.push(expected("number", Some(other)));
            return None;
        }
    };
    if number.is_nan() {
        issues.push("Invalid input: expected number, received NaN".to_owned());
        return None;
    }
    if number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER {
        issues.push("Invalid input: expected int, received number".to_owned());
    }
    if rules.positive && number <= 0.0 {
        issues.push("Too small: expected number to be >0".to_owned());
    }
    if let Some(min) = rules.min {
        #[allow(clippy::cast_precision_loss)]
        if number < min as f64 {
            issues.push(format!("Too small: expected number to be >={min}"));
        }
    }
    if let Some(max) = rules.max {
        #[allow(clippy::cast_precision_loss)]
        if number > max as f64 {
            issues.push(format!("Too big: expected number to be <={max}"));
        }
    }
    Some(number_value(number))
}

fn options(values: &[&str]) -> String {
    format!(
        "Invalid option: expected one of {}",
        values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join("|")
    )
}

/// Checks one present value; pushes `(sub-path, message)` issues.
fn check_value(kind: &Kind, value: &Value, issues: &mut Vec<(String, String)>) -> Option<Value> {
    let mut messages = Vec::new();
    let parsed = match kind {
        Kind::Text(rules) => match value {
            Value::String(raw) => Some(Value::String(check_text(rules, raw, &mut messages))),
            other => {
                messages.push(expected("string", Some(other)));
                None
            }
        },
        Kind::Integer(rules) => check_integer(rules, value, &mut messages),
        Kind::Boolean => {
            if value.is_boolean() {
                Some(value.clone())
            } else {
                messages.push(expected("boolean", Some(value)));
                None
            }
        }
        Kind::Enum(values) => {
            if value.as_str().is_some_and(|text| values.contains(&text)) {
                Some(value.clone())
            } else {
                messages.push(options(values));
                None
            }
        }
        Kind::EnumList { values, max } => match value {
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    if !item.as_str().is_some_and(|text| values.contains(&text)) {
                        issues.push((index.to_string(), options(values)));
                    }
                }
                if items.len() > *max {
                    messages.push(format!("Too big: expected array to have <={max} items"));
                }
                Some(value.clone())
            }
            other => {
                messages.push(expected("array", Some(other)));
                None
            }
        },
        Kind::Record => {
            if value.is_object() {
                Some(value.clone())
            } else {
                messages.push(expected("record", Some(value)));
                None
            }
        }
        Kind::IpAddress => {
            if value
                .as_str()
                .is_some_and(|text| IPV4.is_match(text) || IPV6.is_match(text))
            {
                Some(value.clone())
            } else {
                messages.push("Invalid input".to_owned());
                None
            }
        }
    };
    issues.extend(messages.into_iter().map(|message| (String::new(), message)));
    parsed
}

/// Parses `input` as an object of `fields`: the parsed object (declared fields only), or the issues. A `strict`
/// schema refuses unknown keys.
///
/// # Errors
/// The issues, with paths relative to the object.
pub fn parse_object(
    input: Option<&Value>,
    fields: &[Field],
    strict: bool,
) -> Result<Map<String, Value>, Vec<ValidationIssue>> {
    let Some(Value::Object(object)) = input else {
        return Err(vec![ValidationIssue::new("", expected("object", input))]);
    };
    let mut issues = Vec::new();
    let mut parsed = Map::new();
    for field in fields {
        match object.get(field.name) {
            None => {
                if let Some(default) = field.default {
                    parsed.insert(field.name.to_owned(), Value::from(default));
                } else if !field.optional {
                    let kind = match field.kind {
                        Kind::Text(_) | Kind::Enum(_) | Kind::IpAddress => "string",
                        Kind::Integer(_) => "number",
                        Kind::Boolean => "boolean",
                        Kind::EnumList { .. } => "array",
                        Kind::Record => "record",
                    };
                    issues.push(ValidationIssue::new(field.name, expected(kind, None)));
                }
            }
            Some(Value::Null) if field.nullable => {
                parsed.insert(field.name.to_owned(), Value::Null);
            }
            Some(value) => {
                let mut found = Vec::new();
                let value = check_value(&field.kind, value, &mut found);
                for (sub_path, message) in found {
                    let path = if sub_path.is_empty() {
                        field.name.to_owned()
                    } else {
                        format!("{}.{sub_path}", field.name)
                    };
                    issues.push(ValidationIssue::new(&path, message));
                }
                if let Some(value) = value {
                    parsed.insert(field.name.to_owned(), value);
                }
            }
        }
    }
    if strict {
        let unknown: Vec<String> = object
            .keys()
            .filter(|key| !fields.iter().any(|field| field.name == key.as_str()))
            .map(|key| format!("\"{key}\""))
            .collect();
        if !unknown.is_empty() {
            let plural = if unknown.len() > 1 { "s" } else { "" };
            issues.push(ValidationIssue::new(
                "",
                format!("Unrecognized key{plural}: {}", unknown.join(", ")),
            ));
        }
    }
    if issues.is_empty() {
        Ok(parsed)
    } else {
        Err(issues)
    }
}

/// [`parse_object`] with the 400 of `location`.
///
/// # Errors
/// 400 `Validation failed` naming every issue.
pub fn parse(
    location: RequestLocation,
    input: Option<&Value>,
    fields: &[Field],
    strict: bool,
) -> Result<Map<String, Value>, HttpError> {
    parse_object(input, fields, strict).map_err(|issues| validation_error(location, &issues))
}

/// A 400 with a single issue at `path` of `location`.
#[must_use]
pub fn single_issue(location: RequestLocation, path: &str, message: &str) -> HttpError {
    validation_error(location, &[ValidationIssue::new(path, message)])
}

/// The path parameters of the request as strings, like Express' `req.params`.
#[must_use]
pub fn params(req: &HttpRequest) -> Value {
    Value::Object(
        req.match_info()
            .iter()
            .map(|(name, value)| (name.to_owned(), Value::String(value.to_owned())))
            .collect(),
    )
}

/// The query string as Express parses it: a key given once is a string, a repeated key an array of strings.
#[must_use]
pub fn query(req: &HttpRequest) -> Value {
    let pairs = actix_web::web::Query::<Vec<(String, String)>>::from_query(req.query_string())
        .map(actix_web::web::Query::into_inner)
        .unwrap_or_default();
    let mut object = Map::new();
    for (key, value) in pairs {
        match object.get_mut(&key) {
            Some(Value::Array(values)) => values.push(Value::String(value)),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, Value::String(value)]);
            }
            None => {
                object.insert(key, Value::String(value));
            }
        }
    }
    Value::Object(object)
}

/// A positive integer id of the path (`z.coerce.number().int().positive()`, optionally `.max(max)`).
#[must_use]
pub const fn path_id(max: Option<i64>) -> Kind {
    Kind::Integer(Integer {
        coerce: true,
        positive: true,
        min: None,
        max,
    })
}

/// The integer `name` of a parsed object.
#[must_use]
pub fn integer(parsed: &Map<String, Value>, name: &str) -> i64 {
    parsed.get(name).and_then(Value::as_i64).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_numbers_like_javascript() {
        assert_eq!(js_number(" 7 "), 7.0);
        assert_eq!(js_number(""), 0.0);
        assert_eq!(js_number("0x10"), 16.0);
        assert_eq!(js_number("1e2"), 100.0);
        assert_eq!(js_number("-1"), -1.0);
        assert!(js_number("abc").is_nan());
        assert!(js_number("inf").is_nan());
        assert!(js_number("Infinity").is_infinite());
    }

    #[test]
    fn reports_zod_issues_and_strips_unknown_keys() {
        const FIELDS: [Field; 3] = [
            Field::required(
                "name",
                Kind::Text(Text {
                    trim: true,
                    min: Some(1),
                    max: Some(5),
                    email: false,
                    uuid: false,
                    checks: &[],
                }),
            ),
            Field::optional("id", path_id(None)).or(1),
            Field::optional("color", Kind::Enum(&["blue"])).nullable(),
        ];
        let parsed = parse_object(
            Some(&json!({"name": " ab ", "color": null, "extra": 1})),
            &FIELDS,
            false,
        )
        .unwrap();
        assert_eq!(
            Value::Object(parsed),
            json!({"name": "ab", "id": 1, "color": null})
        );
        let issues = parse_object(
            Some(&json!({"name": "", "id": "1.5", "color": "red"})),
            &FIELDS,
            true,
        )
        .unwrap_err();
        let paths: Vec<String> = issues.iter().map(|issue| issue.path.join(".")).collect();
        assert_eq!(paths, ["name", "id", "color"]);
        assert_eq!(
            parse_object(Some(&json!({"name": "a", "x": 1})), &FIELDS, true).unwrap_err()[0]
                .message,
            "Unrecognized key: \"x\""
        );
        assert_eq!(
            parse_object(None, &FIELDS, false).unwrap_err()[0].message,
            "Invalid input: expected object, received undefined"
        );
    }
}
