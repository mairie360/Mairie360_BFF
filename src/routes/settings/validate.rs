//! A small validator over JSON values with the semantics and the English messages of zod 4, so the 400 of a request
//! names the same fields with the same messages as before, and Core's answers are checked the same way (an absent key
//! stays absent, `null` stays `null`, unknown keys are stripped).

use std::sync::LazyLock;

use mairie360_bffs_lib::validation::ValidationIssue;
use regex::Regex;
use serde_json::{Map, Value};

/// zod's "practical" e-mail format.
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$")
        .expect("valid regex")
});

/// zod's UUID format (any version, nil and max).
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$",
    )
    .expect("valid regex")
});

/// The type name zod reports for a received value.
fn type_name(value: Option<&Value>) -> &'static str {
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

/// `"a"|"b"` as zod joins the accepted values.
fn quoted(values: &[&str], separator: &str) -> String {
    values
        .iter()
        .map(|value| format!("\"{value}\""))
        .collect::<Vec<_>>()
        .join(separator)
}

/// JavaScript's `String.prototype.trim`.
#[must_use]
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Length as JavaScript counts it (UTF-16 code units).
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The issues found while reading one value.
#[derive(Debug, Default)]
pub struct Check {
    pub issues: Vec<ValidationIssue>,
}

impl Check {
    pub fn issue(&mut self, path: &str, message: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, message));
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.issues.is_empty()
    }

    fn expected(&mut self, path: &str, expected: &str, value: Option<&Value>) {
        self.issue(
            path,
            format!(
                "Invalid input: expected {expected}, received {}",
                type_name(value)
            ),
        );
    }

    /// The object at `path`.
    pub fn object<'a>(
        &mut self,
        path: &str,
        value: Option<&'a Value>,
    ) -> Option<&'a Map<String, Value>> {
        if let Some(Value::Object(map)) = value {
            Some(map)
        } else {
            self.expected(path, "object", value);
            None
        }
    }

    /// A `.strict()` object: one issue for the keys it does not know.
    pub fn strict(&mut self, map: &Map<String, Value>, known: &[&str]) {
        let unknown: Vec<&str> = map
            .keys()
            .map(String::as_str)
            .filter(|key| !known.contains(key))
            .collect();
        if !unknown.is_empty() {
            let plural = if unknown.len() > 1 { "s" } else { "" };
            self.issue(
                "",
                format!("Unrecognized key{plural}: {}", quoted(&unknown, ", ")),
            );
        }
    }

    /// A string.
    pub fn string(&mut self, path: &str, value: Option<&Value>) -> Option<String> {
        if let Some(Value::String(text)) = value {
            Some(text.clone())
        } else {
            self.expected(path, "string", value);
            None
        }
    }

    /// `.min(min).max(max)` of a string (UTF-16 length).
    pub fn length(&mut self, path: &str, text: &str, min: usize, max: usize) {
        let length = js_length(text);
        if length < min {
            self.issue(
                path,
                format!("Too small: expected string to have >={min} characters"),
            );
        }
        if length > max {
            self.issue(
                path,
                format!("Too big: expected string to have <={max} characters"),
            );
        }
    }

    /// `.regex(pattern, message)`.
    pub fn matches(&mut self, path: &str, text: &str, pattern: &Regex, message: &str) {
        if !pattern.is_match(text) {
            self.issue(path, message);
        }
    }

    /// `.email()`.
    pub fn email(&mut self, path: &str, text: &str) {
        if !EMAIL.is_match(text) {
            self.issue(path, "Invalid email address");
        }
    }

    /// `.uuid()`.
    pub fn uuid(&mut self, path: &str, text: &str) {
        if !UUID.is_match(text) {
            self.issue(path, "Invalid UUID");
        }
    }

    /// `z.enum(values)`.
    pub fn one_of(&mut self, path: &str, value: Option<&Value>, values: &[&str]) -> Option<Value> {
        match value {
            Some(Value::String(text)) if values.contains(&text.as_str()) => {
                Some(Value::String(text.clone()))
            }
            _ => {
                self.issue(
                    path,
                    format!("Invalid option: expected one of {}", quoted(values, "|")),
                );
                None
            }
        }
    }

    /// `z.boolean()`.
    pub fn boolean(&mut self, path: &str, value: Option<&Value>) -> Option<Value> {
        if let Some(Value::Bool(flag)) = value {
            Some(Value::Bool(*flag))
        } else {
            self.expected(path, "boolean", value);
            None
        }
    }

    /// `z.number().int()` with optional inclusive bounds.
    pub fn integer(
        &mut self,
        path: &str,
        value: Option<&Value>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Option<Value> {
        let Some(Value::Number(number)) = value else {
            self.expected(path, "number", value);
            return None;
        };
        let float = number.as_f64().unwrap_or(f64::NAN);
        let before = self.issues.len();
        self.number_checks(path, float, min, max);
        (self.issues.len() == before).then(|| Value::Number(number.clone()))
    }

    /// The `.int()`, `.min()` and `.max()` checks of a number.
    pub fn number_checks(&mut self, path: &str, float: f64, min: Option<f64>, max: Option<f64>) {
        // zod stops at a number that is no integer: its bounds are not checked.
        if float.fract() != 0.0 || float.abs() > 9_007_199_254_740_991.0 {
            self.issue(path, "Invalid input: expected int, received number");
            return;
        }
        if let Some(min) = min.filter(|min| float < *min) {
            self.issue(path, format!("Too small: expected number to be >={min}"));
        }
        if let Some(max) = max.filter(|max| float > *max) {
            self.issue(path, format!("Too big: expected number to be <={max}"));
        }
    }

    /// `.nullable()` around `read`: `null` is kept as is.
    pub fn nullable(
        &mut self,
        path: &str,
        value: Option<&Value>,
        read: impl FnOnce(&mut Self, &str, Option<&Value>) -> Option<Value>,
    ) -> Option<Value> {
        if value == Some(&Value::Null) {
            Some(Value::Null)
        } else {
            read(self, path, value)
        }
    }

    /// `.nullish()` around `read`: absent or `null` is `null`.
    pub fn nullish(
        &mut self,
        path: &str,
        value: Option<&Value>,
        read: impl FnOnce(&mut Self, &str, Option<&Value>) -> Option<Value>,
    ) -> Option<Value> {
        match value {
            None | Some(Value::Null) => Some(Value::Null),
            Some(_) => read(self, path, value),
        }
    }
}

/// Copies to `output` each `fields` entry present in `input`, as `read` returns it (absent keys stay absent).
pub fn optional_fields(
    check: &mut Check,
    input: &Map<String, Value>,
    output: &mut Map<String, Value>,
    fields: &[&str],
    mut read: impl FnMut(&mut Check, &str, &Value) -> Option<Value>,
) {
    for field in fields {
        if let Some(value) = input.get(*field) {
            if let Some(read) = read(check, field, value) {
                output.insert((*field).to_owned(), read);
            }
        }
    }
}

/// JavaScript's `Number(text)` of a path parameter (`z.coerce.number()`): decimal, exponent, `0x` / `0o` / `0b`,
/// `Infinity`, blank is 0, anything else NaN.
#[must_use]
pub fn js_number(text: &str) -> f64 {
    static DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$").expect("valid regex")
    });
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &str, radix: u32| {
        trimmed
            .get(..2)
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| {
                u64::from_str_radix(&trimmed[2..], radix)
                    .ok()
                    .and_then(|value| format!("{value}").parse::<f64>().ok())
                    .unwrap_or(f64::NAN)
            })
    };
    if let Some(value) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return value;
    }
    match trimmed {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if DECIMAL.is_match(trimmed) => trimmed.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_like_zod() {
        let mut check = Check::default();
        check.string("first_name", Some(&json!(42)));
        check.length("last_name", &"x".repeat(65), 1, 64);
        check.one_of("theme", Some(&json!("neon")), &["light", "dark"]);
        check.integer("font_size", Some(&json!(12.5)), Some(1.0), Some(32767.0));
        check.object("", Some(&json!([])));
        let mut map = Map::new();
        map.insert("a".into(), json!(1));
        map.insert("b".into(), json!(1));
        check.strict(&map, &[]);
        check.email("email", "anne-at-mairie");
        check.uuid("id", "abc");
        let messages: Vec<&str> = check
            .issues
            .iter()
            .map(|issue| issue.message.as_str())
            .collect();
        assert_eq!(
            messages,
            [
                "Invalid input: expected string, received number",
                "Too big: expected string to have <=64 characters",
                "Invalid option: expected one of \"light\"|\"dark\"",
                "Invalid input: expected int, received number",
                "Invalid input: expected object, received array",
                "Unrecognized keys: \"a\", \"b\"",
                "Invalid email address",
                "Invalid UUID",
            ]
        );
        assert!(EMAIL.is_match("anne.le-gall@mairie.test"));
        assert!(UUID.is_match("0b6f2a54-3c1d-4e0a-9f41-6d2b1c7e8a90"));
    }

    #[test]
    fn coerces_numbers_like_javascript() {
        assert_eq!(js_number(" 12 "), 12.0);
        assert_eq!(js_number("0x10"), 16.0);
        assert_eq!(js_number("1e3"), 1000.0);
        assert_eq!(js_number(""), 0.0);
        assert!(js_number("abc").is_nan());
        assert!(js_number("inf").is_nan());
        assert!(js_number("Infinity").is_infinite());
        assert_eq!(js_trim("\u{feff} a "), "a");
    }
}
