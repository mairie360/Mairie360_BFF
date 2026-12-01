//! Request validation with the paths and messages of the zod schemas the Express BFF used: one issue per broken rule,
//! `{ path: "<location>.<field>", message }`, in the order zod reports them (the fields in schema order, then the
//! unknown keys of a strict object).

use std::collections::HashMap;

use actix_web::web::Query;
use actix_web::HttpRequest;
use mairie360_bffs_lib::errors::HttpResult;
use mairie360_bffs_lib::validation::{
    validation_error, RequestLocation, TextField, ValidationIssue,
};
use serde_json::{Map, Value};

/// Largest safe integer of JavaScript, the bound of zod's `int()`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// The issues found in one request location.
#[derive(Debug)]
pub struct Issues {
    location: RequestLocation,
    issues: Vec<ValidationIssue>,
}

impl Issues {
    #[must_use]
    pub const fn new(location: RequestLocation) -> Self {
        Self {
            location,
            issues: Vec::new(),
        }
    }

    pub fn push(&mut self, path: &str, message: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, message));
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.issues.is_empty()
    }

    /// 400 `Validation failed` listing every issue, or `Ok`.
    ///
    /// # Errors
    /// The 400 when an issue was found.
    pub fn finish(self) -> HttpResult<()> {
        if self.issues.is_empty() {
            Ok(())
        } else {
            Err(validation_error(self.location, &self.issues))
        }
    }
}

/// `parent.key` (or `key` at the root).
#[must_use]
pub fn join(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

/// The type zod names in `received <type>`.
#[must_use]
pub const fn type_name(value: Option<&Value>) -> &'static str {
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

fn expected(issues: &mut Issues, path: &str, kind: &str, value: Option<&Value>) {
    issues.push(
        path,
        format!(
            "Invalid input: expected {kind}, received {}",
            type_name(value)
        ),
    );
}

/// An object, or the issue of another type.
pub fn object<'a>(
    issues: &mut Issues,
    path: &str,
    value: Option<&'a Value>,
) -> Option<&'a Map<String, Value>> {
    if let Some(Value::Object(map)) = value {
        Some(map)
    } else {
        expected(issues, path, "object", value);
        None
    }
}

/// The issue of a strict object holding keys outside `allowed` (one issue naming them all).
pub fn strict(issues: &mut Issues, path: &str, map: &Map<String, Value>, allowed: &[&str]) {
    let unknown: Vec<String> = map
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .map(|key| format!("\"{key}\""))
        .collect();
    if !unknown.is_empty() {
        let plural = if unknown.len() > 1 { "s" } else { "" };
        issues.push(
            path,
            format!("Unrecognized key{plural}: {}", unknown.join(", ")),
        );
    }
}

/// A string, or the issue of another type.
pub fn string<'a>(issues: &mut Issues, path: &str, value: Option<&'a Value>) -> Option<&'a str> {
    if let Some(Value::String(text)) = value {
        Some(text)
    } else {
        expected(issues, path, "string", value);
        None
    }
}

/// Length of a string as JavaScript counts it (UTF-16 code units), the unit of zod's `min` / `max`.
#[must_use]
pub fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `String.prototype.trim`: Unicode white space and the byte order mark.
#[must_use]
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// zod's `z.string().min(min).max(max)` (lengths in UTF-16 code units).
pub fn check_length(issues: &mut Issues, path: &str, text: &str, min: usize, max: usize) -> bool {
    let length = js_length(text);
    let mut valid = true;
    if length < min {
        issues.push(
            path,
            format!("Too small: expected string to have >={min} characters"),
        );
        valid = false;
    }
    if length > max {
        issues.push(
            path,
            format!("Too big: expected string to have <={max} characters"),
        );
        valid = false;
    }
    valid
}

/// A text field validated like the Rust APIs (`textField` of the lib): one issue per broken rule.
pub fn text(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    rules: TextField,
) -> Option<String> {
    let text = string(issues, path, value)?;
    let messages = rules.check(text);
    if messages.is_empty() {
        return Some(text.to_owned());
    }
    for message in messages {
        issues.push(path, message);
    }
    None
}

/// `<` and `>` refused.
#[must_use]
pub fn has_markup(text: &str) -> bool {
    text.contains(['<', '>'])
}

/// One of `options`, or zod's `Invalid option` issue (whatever the type of the value).
pub fn one_of(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    options: &[&'static str],
) -> Option<&'static str> {
    if let Some(found) = value
        .and_then(Value::as_str)
        .and_then(|text| options.iter().find(|option| **option == text))
    {
        return Some(found);
    }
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

/// A string matching `rule`, else the issue `message`.
pub fn matching(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    rule: fn(&str) -> bool,
    message: &str,
) -> Option<String> {
    let text = string(issues, path, value)?;
    if rule(text) {
        Some(text.to_owned())
    } else {
        issues.push(path, message);
        None
    }
}

/// A boolean, or the issue of another type.
pub fn boolean(issues: &mut Issues, path: &str, value: Option<&Value>) -> Option<bool> {
    if let Some(Value::Bool(flag)) = value {
        Some(*flag)
    } else {
        expected(issues, path, "boolean", value);
        None
    }
}

/// zod's `int().min(min).max(max)` on a number already read: a fraction stops the checks, the bounds of a safe
/// integer and the given bounds are all reported.
pub fn check_int(
    issues: &mut Issues,
    path: &str,
    number: f64,
    min: Option<i64>,
    max: Option<i64>,
) -> Option<i64> {
    if !number.is_finite() {
        issues.push(
            path,
            format!(
                "Invalid input: expected number, received {}",
                js_number(number)
            ),
        );
        return None;
    }
    if number.fract() != 0.0 {
        issues.push(path, "Invalid input: expected int, received number");
        return None;
    }
    let mut valid = true;
    if number > MAX_SAFE_INTEGER {
        issues.push(path, "Too big: expected int to be <=9007199254740991");
        valid = false;
    }
    if number < -MAX_SAFE_INTEGER {
        issues.push(path, "Too small: expected int to be >=-9007199254740991");
        valid = false;
    }
    #[allow(clippy::cast_precision_loss)]
    if let Some(min) = min.filter(|min| number < *min as f64) {
        issues.push(path, format!("Too small: expected number to be >={min}"));
        valid = false;
    }
    #[allow(clippy::cast_precision_loss)]
    if let Some(max) = max.filter(|max| number > *max as f64) {
        issues.push(path, format!("Too big: expected number to be <={max}"));
        valid = false;
    }
    #[allow(clippy::cast_possible_truncation)]
    valid.then_some(number as i64)
}

/// `String(number)` for the values zod quotes (`Infinity`, `NaN`).
fn js_number(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_owned()
    } else if number.is_infinite() {
        if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned()
    } else {
        number.to_string()
    }
}

/// zod's `z.number().int()` with bounds, on a JSON value.
pub fn int(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    min: Option<i64>,
    max: Option<i64>,
) -> Option<i64> {
    match value {
        Some(Value::Number(number)) => {
            check_int(issues, path, number.as_f64().unwrap_or(f64::NAN), min, max)
        }
        _ => {
            expected(issues, path, "number", value);
            None
        }
    }
}

/// An array with `min..=max` items (a length out of bounds stops the checks, as zod does), or the issue of another
/// type. The items are left to the caller.
pub fn array<'a>(
    issues: &mut Issues,
    path: &str,
    value: Option<&'a Value>,
    min: Option<usize>,
    max: Option<usize>,
) -> Option<&'a Vec<Value>> {
    let Some(Value::Array(items)) = value else {
        expected(issues, path, "array", value);
        return None;
    };
    if let Some(min) = min.filter(|min| items.len() < *min) {
        issues.push(
            path,
            format!("Too small: expected array to have >={min} items"),
        );
        return None;
    }
    if let Some(max) = max.filter(|max| items.len() > *max) {
        issues.push(
            path,
            format!("Too big: expected array to have <={max} items"),
        );
        return None;
    }
    Some(items)
}

/// A query parameter as Express' simple parser reads it: one value, or every value of a repeated key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryValue {
    One(String),
    Many(Vec<String>),
}

impl QueryValue {
    /// The JSON value zod sees (a string or an array of strings).
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::One(text) => Value::String(text.clone()),
            Self::Many(texts) => texts.iter().cloned().map(Value::String).collect(),
        }
    }

    /// `String(value)`: an array joins its items with commas.
    #[must_use]
    pub fn to_js_string(&self) -> String {
        match self {
            Self::One(text) => text.clone(),
            Self::Many(texts) => texts.join(","),
        }
    }
}

/// The query string of `req`, its repeated keys grouped.
#[must_use]
pub fn query_of(req: &HttpRequest) -> HashMap<String, QueryValue> {
    let pairs = Query::<Vec<(String, String)>>::from_query(req.query_string())
        .map(Query::into_inner)
        .unwrap_or_default();
    let mut query: HashMap<String, QueryValue> = HashMap::new();
    for (key, value) in pairs {
        match query.remove(&key) {
            None => {
                query.insert(key, QueryValue::One(value));
            }
            Some(QueryValue::One(first)) => {
                query.insert(key, QueryValue::Many(vec![first, value]));
            }
            Some(QueryValue::Many(mut values)) => {
                values.push(value);
                query.insert(key, QueryValue::Many(values));
            }
        }
    }
    query
}

/// JavaScript's `Number(text)`: trimmed, empty is 0, decimal, `Infinity`, or `0x` / `0o` / `0b` integers.
#[must_use]
pub fn js_number_of(text: &str) -> f64 {
    let text = js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &str, radix: u32| {
        text.get(..2)
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &text[2..])
            .filter(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)))
            .map(|digits| {
                digits.chars().fold(0.0, |value, c| {
                    value * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
                })
            })
    };
    if let Some(value) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return value;
    }
    let (sign, unsigned) = match text.as_bytes()[0] {
        b'+' => (1.0, &text[1..]),
        b'-' => (-1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if is_decimal_literal(unsigned) {
        unsigned
            .parse::<f64>()
            .map_or(f64::NAN, |value| sign * value)
    } else {
        f64::NAN
    }
}

/// `digits[.digits][e[+-]digits]`, `.digits` or `digits.` (no sign, no `inf` / `nan`).
fn is_decimal_literal(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok =
        digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    mantissa_ok && exponent_ok
}

/// zod's `z.coerce.number().int().min(min).max(max).optional()` on a query parameter.
pub fn query_int(
    issues: &mut Issues,
    query: &HashMap<String, QueryValue>,
    key: &str,
    min: i64,
    max: i64,
) -> Option<i64> {
    let value = query.get(key)?;
    check_int(
        issues,
        key,
        js_number_of(&value.to_js_string()),
        Some(min),
        Some(max),
    )
}

/// The number of `<prefix>-<digits>` when it is a safe integer, `None` for anything else (`user-5` is not a project
/// and `abc12` is not 12).
#[must_use]
pub fn prefixed_id(prefix: &str, value: &str) -> Option<i64> {
    let digits = value.strip_prefix(prefix)?.strip_prefix('-')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.len() > 16 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    trimmed
        .parse::<i64>()
        .ok()
        .or(Some(0))
        .filter(|id| (*id as f64) <= MAX_SAFE_INTEGER)
}

/// `<prefix>-` followed by `min..=max` digits (a regular expression of the schemas, e.g. `^group-\d{1,15}$`).
#[must_use]
pub fn is_prefixed(prefix: &str, value: &str, min: usize, max: usize) -> bool {
    value
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|digits| {
            (min..=max).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_like_javascript() {
        for (text, expected) in [
            ("", 0.0),
            (" 7 ", 7.0),
            ("0x10", 16.0),
            ("0b11", 3.0),
            ("0o7", 7.0),
            ("+5", 5.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("1e3", 1000.0),
            ("-0", 0.0),
        ] {
            assert!(
                (js_number_of(text) - expected).abs() < f64::EPSILON,
                "{text}"
            );
        }
        for text in ["abc", "1,2", "inf", "nan", "1_000", "0x", "e5", "1e", "--1"] {
            assert!(js_number_of(text).is_nan(), "{text}");
        }
        assert!(js_number_of("Infinity").is_infinite());
        assert!(js_number_of("1e400").is_infinite());
    }

    #[test]
    fn checks_integers_like_zod() {
        let mut issues = Issues::new(RequestLocation::Query);
        assert_eq!(
            check_int(&mut issues, "page", 3.0, Some(1), Some(10)),
            Some(3)
        );
        assert_eq!(check_int(&mut issues, "page", 1.5, Some(1), Some(10)), None);
        assert_eq!(
            check_int(&mut issues, "page", 1e20, Some(1), Some(10)),
            None
        );
        assert_eq!(
            check_int(&mut issues, "page", f64::NAN, Some(1), Some(10)),
            None
        );
        let messages: Vec<String> = issues
            .issues
            .iter()
            .map(|issue| issue.message.clone())
            .collect();
        assert_eq!(
            messages,
            [
                "Invalid input: expected int, received number",
                "Too big: expected int to be <=9007199254740991",
                "Too big: expected number to be <=10",
                "Invalid input: expected number, received NaN",
            ]
        );
    }

    #[test]
    fn parses_prefixed_ids() {
        assert_eq!(prefixed_id("project", "project-12"), Some(12));
        assert_eq!(prefixed_id("project", "project-007"), Some(7));
        assert_eq!(prefixed_id("project", "project-"), None);
        assert_eq!(prefixed_id("project", "project-1x"), None);
        assert_eq!(prefixed_id("project", "user-1"), None);
        assert_eq!(prefixed_id("project", "project-99999999999999999"), None);
        assert!(is_prefixed("group", "group-3", 1, 15));
        assert!(!is_prefixed("group", "group-1234567890123456", 1, 15));
    }

    #[test]
    fn reports_unknown_keys_and_types() {
        let mut issues = Issues::new(RequestLocation::Body);
        let body = serde_json::json!({"a": 1, "b": 2});
        strict(&mut issues, "", body.as_object().unwrap(), &["a"]);
        assert!(object(&mut issues, "", None).is_none());
        assert!(array(
            &mut issues,
            "ids",
            Some(&serde_json::json!([])),
            Some(1),
            None
        )
        .is_none());
        let messages: Vec<String> = issues
            .issues
            .iter()
            .map(|issue| issue.message.clone())
            .collect();
        assert_eq!(
            messages,
            [
                "Unrecognized key: \"b\"",
                "Invalid input: expected object, received undefined",
                "Too small: expected array to have >=1 items",
            ]
        );
    }
}
