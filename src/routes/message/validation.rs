//! Validation of the messaging requests, issue for issue like the schemas of the former TypeScript module: one
//! `{ path: "<location>.<field>", message }` detail per broken rule, with the same messages, so the 400 the fronts
//! read does not change.

use std::sync::LazyLock;

use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::HttpError;
use regex::Regex;
use serde_json::{Map, Value};

/// Largest safe integer of a JavaScript number.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// The issues of one request part, in the order of the schema's fields.
#[derive(Debug, Default)]
pub struct Issues(Vec<ValidationIssue>);

impl Issues {
    /// Appends the issues of `other`, after the ones already recorded.
    pub fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub fn push(&mut self, path: &str, message: impl Into<String>) {
        self.0.push(ValidationIssue::new(path, message));
    }

    /// Records the messages of `result` at `path` and returns its value.
    pub fn take<T>(&mut self, path: &str, result: Result<T, Vec<String>>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(messages) => {
                for message in messages {
                    self.push(path, message);
                }
                None
            }
        }
    }

    /// 400 `Validation failed` listing every issue, or `Ok` when there is none.
    ///
    /// # Errors
    /// The 400 when an issue was recorded.
    pub fn finish(self, location: RequestLocation) -> Result<(), HttpError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(validation_error(location, &self.0))
        }
    }
}

/// What a value is called in an `Invalid input: expected X, received Y` message.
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

fn expected(kind: &str, value: Option<&Value>) -> Vec<String> {
    vec![format!(
        "Invalid input: expected {kind}, received {}",
        received(value)
    )]
}

/// The object a request part must be (the whole body), or the single issue at its root.
///
/// # Errors
/// The 400 naming the location itself (`body`).
pub fn object(
    value: Option<&Value>,
    location: RequestLocation,
) -> Result<&Map<String, Value>, HttpError> {
    match value {
        Some(Value::Object(map)) => Ok(map),
        other => {
            let mut issues = Issues::default();
            issues.push("", expected("object", other).remove(0));
            Err(issues.finish(location).unwrap_err())
        }
    }
}

/// Rules of a string field.
#[derive(Debug, Clone, Copy, Default)]
pub struct Text {
    pub min: Option<usize>,
    pub max: usize,
    /// `<` and `>` refused (`Must not contain < or >`).
    pub no_markup: bool,
    /// Control characters refused (`must not contain control characters`).
    pub no_control: bool,
    /// A blank text refused (`must not be blank`).
    pub not_blank: bool,
}

impl Text {
    pub const fn max(max: usize) -> Self {
        Self {
            min: None,
            max,
            no_markup: false,
            no_control: false,
            not_blank: false,
        }
    }

    /// A text read from the user: 1 to `max` characters, no `<` nor `>`.
    pub const fn written(max: usize) -> Self {
        Self {
            min: Some(1),
            max,
            no_markup: true,
            no_control: false,
            not_blank: false,
        }
    }

    /// A search term: at most `max` characters, no control character.
    pub const fn search(max: usize) -> Self {
        Self {
            min: None,
            max,
            no_markup: false,
            no_control: true,
            not_blank: false,
        }
    }

    /// Checks a present string; every broken rule is reported, in the order of the schema.
    pub fn check(&self, text: &str) -> Vec<String> {
        let length = text.chars().count();
        let mut messages = Vec::new();
        if let Some(min) = self.min {
            if length < min {
                messages.push(format!(
                    "Too small: expected string to have >={min} characters"
                ));
            }
        }
        if length > self.max {
            messages.push(format!(
                "Too big: expected string to have <={} characters",
                self.max
            ));
        }
        if self.no_markup && text.contains(['<', '>']) {
            messages.push("Must not contain < or >".to_owned());
        }
        if self.no_control && text.chars().any(char::is_control) {
            messages.push("must not contain control characters".to_owned());
        }
        if self.not_blank && text.trim().is_empty() {
            messages.push("must not be blank".to_owned());
        }
        messages
    }

    /// A required string field.
    pub fn required(&self, value: Option<&Value>) -> Result<String, Vec<String>> {
        match value {
            Some(Value::String(text)) => {
                let messages = self.check(text);
                if messages.is_empty() {
                    Ok(text.clone())
                } else {
                    Err(messages)
                }
            }
            other => Err(expected("string", other)),
        }
    }

    /// An optional string field (absent is fine, `null` is not).
    pub fn optional(&self, value: Option<&Value>) -> Result<Option<String>, Vec<String>> {
        match value {
            None => Ok(None),
            some => self.required(some).map(Some),
        }
    }
}

/// An id received from the client: a positive integer, or a string `<kind>-<digits>` / `<digits>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputId {
    Number(i64),
    Text(String),
}

impl InputId {
    /// The id as the helpers read it (`String(value)`).
    pub fn as_text(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text.clone(),
        }
    }
}

fn digits_pattern(kind: &str) -> Regex {
    Regex::new(&format!(r"^(?:{kind}-)?\d+$")).expect("valid id pattern")
}

static ID_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    ["conversation", "message", "user", "group", "attachment"]
        .into_iter()
        .map(|kind| (kind, digits_pattern(kind)))
        .collect()
});

/// An id of `kind` (`conversation`, `message`, `user`, `group`, `attachment`).
pub fn input_id(kind: &str, value: Option<&Value>) -> Result<InputId, Vec<String>> {
    match value {
        Some(Value::String(text)) => {
            let matches = ID_PATTERNS
                .iter()
                .find(|(name, _)| *name == kind)
                .map_or_else(
                    || digits_pattern(kind).is_match(text),
                    |(_, pattern)| pattern.is_match(text),
                );
            if matches {
                Ok(InputId::Text(text.clone()))
            } else {
                Err(vec![format!("Expected a {kind} identifier")])
            }
        }
        Some(Value::Number(number)) => {
            let float = number.as_f64().unwrap_or(f64::NAN);
            if !float.is_finite() || float.fract() != 0.0 {
                return Err(vec!["Invalid input".to_owned()]);
            }
            let mut messages = Vec::new();
            #[allow(clippy::cast_precision_loss)]
            if float > MAX_SAFE_INTEGER as f64 {
                messages.push(format!("Too big: expected int to be <={MAX_SAFE_INTEGER}"));
            }
            #[allow(clippy::cast_precision_loss)]
            if float < -(MAX_SAFE_INTEGER as f64) {
                messages.push(format!(
                    "Too small: expected int to be >=-{MAX_SAFE_INTEGER}"
                ));
            }
            if float <= 0.0 {
                messages.push("Too small: expected number to be >0".to_owned());
            }
            if messages.is_empty() {
                #[allow(clippy::cast_possible_truncation)]
                Ok(InputId::Number(float as i64))
            } else {
                Err(messages)
            }
        }
        _ => Err(vec!["Invalid input".to_owned()]),
    }
}

/// An optional id of `kind`.
pub fn optional_id(kind: &str, value: Option<&Value>) -> Result<Option<InputId>, Vec<String>> {
    match value {
        None => Ok(None),
        some => input_id(kind, some).map(Some),
    }
}

/// An optional boolean field.
pub fn optional_bool(value: Option<&Value>) -> Result<Option<bool>, Vec<String>> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        other => Err(expected("boolean", other)),
    }
}

/// An array field: its size first (alone when broken, with `too_many` as the message past `max` when given), then
/// each item at `<path>.<index>`.
pub fn array<T>(
    issues: &mut Issues,
    path: &str,
    value: Option<&Value>,
    bounds: (Option<usize>, usize, Option<&str>),
    mut item: impl FnMut(&mut Issues, &str, &Value) -> Option<T>,
) -> Option<Vec<T>> {
    let (min, max, too_many) = bounds;
    let Some(Value::Array(items)) = value else {
        issues.take::<()>(path, Err(expected("array", value)));
        return None;
    };
    if let Some(min) = min {
        if items.len() < min {
            issues.push(
                path,
                format!("Too small: expected array to have >={min} items"),
            );
            return None;
        }
    }
    if items.len() > max {
        issues.push(
            path,
            too_many.map_or_else(
                || format!("Too big: expected array to have <={max} items"),
                str::to_owned,
            ),
        );
        return None;
    }
    let before = issues.0.len();
    let parsed: Vec<Option<T>> = items
        .iter()
        .enumerate()
        .map(|(index, value)| item(issues, &format!("{path}.{index}"), value))
        .collect();
    (issues.0.len() == before).then(|| parsed.into_iter().flatten().collect())
}

/// `Number(value)` of JavaScript, for `z.coerce.number()` on a query value (a string, or an array of them).
#[must_use]
pub fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js_string_number(text),
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [single] => match single {
                Value::Array(_) | Value::String(_) | Value::Number(_) => js_number(single),
                Value::Null => 0.0,
                _ => f64::NAN,
            },
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

fn js_string_number(text: &str) -> f64 {
    static DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$").expect("valid pattern")
    });
    let trimmed = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix = |digits: &str, base: u32| {
        u64::from_str_radix(digits, base).map_or(f64::NAN, |number| {
            #[allow(clippy::cast_precision_loss)]
            let float = number as f64;
            float
        })
    };
    let lower = trimmed.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        return radix(digits, 16);
    }
    if let Some(digits) = lower.strip_prefix("0o") {
        return radix(digits, 8);
    }
    if let Some(digits) = lower.strip_prefix("0b") {
        return radix(digits, 2);
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if DECIMAL.is_match(trimmed) {
        trimmed.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// `z.coerce.number().int().min(min).max(max)`, optional: absent is `None`.
pub fn coerced_int(value: Option<&Value>, min: i64, max: i64) -> Result<Option<i64>, Vec<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let number = js_number(value);
    if number.is_nan() {
        return Err(vec![
            "Invalid input: expected number, received NaN".to_owned()
        ]);
    }
    if number.is_infinite() {
        return Err(vec![
            "Invalid input: expected number, received Infinity".to_owned()
        ]);
    }
    if number.fract() != 0.0 {
        return Err(vec![
            "Invalid input: expected int, received number".to_owned()
        ]);
    }
    let mut messages = Vec::new();
    #[allow(clippy::cast_precision_loss)]
    let (min_f, max_f, safe) = (min as f64, max as f64, MAX_SAFE_INTEGER as f64);
    if number > safe {
        messages.push(format!("Too big: expected int to be <={MAX_SAFE_INTEGER}"));
    }
    if number < -safe {
        messages.push(format!(
            "Too small: expected int to be >=-{MAX_SAFE_INTEGER}"
        ));
    }
    if number < min_f {
        messages.push(format!("Too small: expected number to be >={min}"));
    }
    if number > max_f {
        messages.push(format!("Too big: expected number to be <={max}"));
    }
    if messages.is_empty() {
        #[allow(clippy::cast_possible_truncation)]
        Ok(Some(number as i64))
    } else {
        Err(messages)
    }
}

/// An optional value of `options` (`z.enum`).
pub fn optional_enum(
    value: Option<&Value>,
    options: &[&'static str],
) -> Result<Option<&'static str>, Vec<String>> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => options
            .iter()
            .find(|option| *option == text)
            .copied()
            .map(Some)
            .ok_or_else(|| enum_message(options)),
        Some(_) => Err(enum_message(options)),
    }
}

fn enum_message(options: &[&str]) -> Vec<String> {
    let listed: Vec<String> = options
        .iter()
        .map(|option| format!("\"{option}\""))
        .collect();
    vec![format!(
        "Invalid option: expected one of {}",
        listed.join("|")
    )]
}

/// Decodes one component of a query string like Express (`+` is a space, `%XX` a byte, invalid UTF-8 replaced).
fn decode_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..=index + 2]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The query string as Express 5's default (`simple`, Node's `querystring`) parser gives it: each key once, a repeated
/// key as an array of strings, `a[]` kept as a plain key.
#[must_use]
pub fn parse_query(query: &str) -> Map<String, Value> {
    let mut map = Map::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(raw_key);
        let value = Value::String(decode_component(raw_value));
        match map.get_mut(&key) {
            Some(Value::Array(items)) => items.push(value),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, value]);
            }
            None => {
                map.insert(key, value);
            }
        }
    }
    map
}

/// The numeric part of an id: its trailing digits (`conversation-12` -> 12), like the helpers read every id.
#[must_use]
pub fn numeric_id(value: &str) -> Option<i64> {
    let digits: String = value
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_strings_like_zod() {
        let rules = Text::written(5);
        assert_eq!(rules.required(Some(&json!("abc"))), Ok("abc".to_owned()));
        assert_eq!(
            rules.required(Some(&json!(42))),
            Err(vec![
                "Invalid input: expected string, received number".to_owned()
            ])
        );
        assert_eq!(
            rules.required(None),
            Err(vec![
                "Invalid input: expected string, received undefined".to_owned()
            ])
        );
        assert_eq!(
            rules.required(Some(&json!("<abcdef"))),
            Err(vec![
                "Too big: expected string to have <=5 characters".to_owned(),
                "Must not contain < or >".to_owned()
            ])
        );
        assert_eq!(
            rules.required(Some(&json!(""))).unwrap_err(),
            ["Too small: expected string to have >=1 characters"]
        );
        // Code points, like zod 4.
        assert!(rules.required(Some(&json!("😀😀😀😀😀"))).is_ok());
        assert_eq!(
            Text::search(10)
                .optional(Some(&json!("a\u{0}b")))
                .unwrap_err(),
            ["must not contain control characters"]
        );
        assert_eq!(Text::search(10).optional(None), Ok(None));
    }

    #[test]
    fn checks_ids_like_zod() {
        assert_eq!(
            input_id("user", Some(&json!("user-3"))),
            Ok(InputId::Text("user-3".to_owned()))
        );
        assert_eq!(input_id("user", Some(&json!(3))), Ok(InputId::Number(3)));
        assert_eq!(
            input_id("user", Some(&json!("conversation-3"))).unwrap_err(),
            ["Expected a user identifier"]
        );
        assert_eq!(
            input_id("message", Some(&json!(0))).unwrap_err(),
            ["Too small: expected number to be >0"]
        );
        assert_eq!(
            input_id("message", Some(&json!(2.5))).unwrap_err(),
            ["Invalid input"]
        );
        assert_eq!(
            input_id("message", Some(&json!(true))).unwrap_err(),
            ["Invalid input"]
        );
        assert_eq!(
            input_id("group", Some(&json!(null))).unwrap_err(),
            ["Invalid input"]
        );
        assert_eq!(
            input_id("user", Some(&json!(1e17))).unwrap_err(),
            ["Too big: expected int to be <=9007199254740991"]
        );
    }

    #[test]
    fn coerces_numbers_like_javascript() {
        assert_eq!(coerced_int(Some(&json!("5")), 1, 30), Ok(Some(5)));
        assert_eq!(coerced_int(Some(&json!(" 5 ")), 1, 30), Ok(Some(5)));
        assert_eq!(coerced_int(Some(&json!("1e1")), 1, 30), Ok(Some(10)));
        assert_eq!(coerced_int(Some(&json!("0x10")), 1, 30), Ok(Some(16)));
        assert_eq!(coerced_int(Some(&json!(["7"])), 1, 30), Ok(Some(7)));
        assert_eq!(
            coerced_int(Some(&json!("abc")), 1, 30).unwrap_err(),
            ["Invalid input: expected number, received NaN"]
        );
        assert_eq!(
            coerced_int(Some(&json!(["1", "2"])), 1, 30).unwrap_err(),
            ["Invalid input: expected number, received NaN"]
        );
        assert_eq!(
            coerced_int(Some(&json!("1.5")), 1, 30).unwrap_err(),
            ["Invalid input: expected int, received number"]
        );
        assert_eq!(
            coerced_int(Some(&json!("")), 1, 30).unwrap_err(),
            ["Too small: expected number to be >=1"]
        );
        assert_eq!(
            coerced_int(Some(&json!("31")), 1, 30).unwrap_err(),
            ["Too big: expected number to be <=30"]
        );
        assert_eq!(
            coerced_int(Some(&json!("1e400")), 1, 30).unwrap_err(),
            ["Invalid input: expected number, received Infinity"]
        );
        assert_eq!(
            coerced_int(Some(&json!("99999999999999999")), 1, MAX_SAFE_INTEGER).unwrap_err(),
            [
                "Too big: expected int to be <=9007199254740991",
                "Too big: expected number to be <=9007199254740991"
            ]
        );
        assert_eq!(js_number(&json!(true)), 1.0);
        assert!(js_number(&json!({})).is_nan());
        assert!(js_number(&json!("0b2")).is_nan());
        assert_eq!(js_number(&json!("-Infinity")), f64::NEG_INFINITY);
        assert_eq!(coerced_int(None, 1, 30), Ok(None));
    }

    #[test]
    fn checks_arrays_enums_and_booleans() {
        let mut issues = Issues::default();
        let ids = array(
            &mut issues,
            "ids",
            Some(&json!(["user-1", "bad"])),
            (None, 1, None),
            |issues, path, value| issues.take(path, input_id("user", Some(value))),
        );
        assert!(ids.is_none());
        assert_eq!(issues.0.len(), 1);
        assert_eq!(
            issues.0[0].message,
            "Too big: expected array to have <=1 items"
        );
        let mut issues = Issues::default();
        array(
            &mut issues,
            "ids",
            Some(&json!(["bad", 2])),
            (None, 5, None),
            |issues, path, value| issues.take(path, input_id("user", Some(value))),
        );
        assert_eq!(issues.0[0].path, ["ids", "0"]);
        let mut issues = Issues::default();
        array(
            &mut issues,
            "ids",
            Some(&json!([])),
            (Some(1), 5, None),
            |issues, path, value| issues.take(path, input_id("user", Some(value))),
        );
        assert_eq!(
            issues.0[0].message,
            "Too small: expected array to have >=1 items"
        );
        assert_eq!(
            optional_enum(Some(&json!("nope")), &["a", "b"]).unwrap_err(),
            ["Invalid option: expected one of \"a\"|\"b\""]
        );
        assert_eq!(optional_enum(Some(&json!("b")), &["a", "b"]), Ok(Some("b")));
        assert_eq!(
            optional_bool(Some(&json!("yes"))).unwrap_err(),
            ["Invalid input: expected boolean, received string"]
        );
    }

    #[test]
    fn parses_queries_like_express() {
        let query = parse_query("a=1&b=x+y%20z&a=2&c[]=3&d=%E0%A4%A&&e&a=3");
        assert_eq!(query["a"], json!(["1", "2", "3"]));
        assert_eq!(query["b"], json!("x y z"));
        assert_eq!(query["c[]"], json!("3"));
        assert_eq!(query["e"], json!(""));
        assert!(query["d"].is_string());
        assert_eq!(numeric_id("conversation-12"), Some(12));
        assert_eq!(numeric_id("general"), None);
        assert_eq!(numeric_id("99999999999999999999"), None);
    }
}
