//! Request validation with the rules and the messages of the zod schemas of the Express BFF: one issue per broken
//! rule, in the order of the schema's keys, and the parsed value stripped of the keys the schema does not know.

use actix_web::HttpRequest;
use mairie360_bffs_lib::validation::{validation_error, RequestLocation, ValidationIssue};
use mairie360_bffs_lib::HttpError;
use serde_json::{Map, Value};

use super::js;

/// A `regex()` check: the test and its message.
pub type Pattern = (fn(&str) -> bool, &'static str);

/// A string rule (`z.string()`, optionally trimmed, bounded in UTF-16 units, with a pattern).
pub struct StrRule {
    pub trim: bool,
    pub min: Option<usize>,
    pub max: Option<usize>,
    pub pattern: Option<Pattern>,
}

/// A number rule (`z.number()` or `z.coerce.number()`).
pub struct NumRule {
    pub coerce: bool,
    pub int: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Rules of the request schemas.
pub enum Rule {
    Str(StrRule),
    Num(NumRule),
    Bool,
    Enum(&'static [&'static str]),
    /// `z.union([z.number(), z.string()])`.
    NumOrStr,
    Obj(&'static [Field]),
    Arr {
        item: &'static Rule,
        min: Option<usize>,
        max: Option<usize>,
    },
}

/// Whether a key may be absent.
pub enum Presence {
    Required,
    Optional,
    /// `.default(value)`.
    Default(f64),
}

/// One key of an object schema.
pub struct Field {
    pub name: &'static str,
    pub rule: Rule,
    pub presence: Presence,
}

/// A plain string.
pub const STRING: Rule = Rule::Str(StrRule {
    trim: false,
    min: None,
    max: None,
    pattern: None,
});

fn received(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(_)) => "boolean".to_owned(),
        Some(Value::Number(_)) => "number".to_owned(),
        Some(Value::String(_)) => "string".to_owned(),
        Some(Value::Array(_)) => "array".to_owned(),
        Some(Value::Object(_)) => "object".to_owned(),
    }
}

/// Validation state: the path being checked and the issues found.
#[derive(Default)]
pub struct Checker {
    path: Vec<String>,
    pub issues: Vec<ValidationIssue>,
}

impl Checker {
    fn issue(&mut self, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            path: self.path.clone(),
            message: message.into(),
        });
    }

    fn type_issue(&mut self, expected: &str, value: Option<&Value>) {
        self.issue(format!(
            "Invalid input: expected {expected}, received {}",
            received(value)
        ));
    }

    /// The parsed value, or `None` when `value` breaks `rule` (its issues are recorded).
    pub fn check(&mut self, rule: &Rule, value: Option<&Value>) -> Option<Value> {
        let before = self.issues.len();
        let parsed = match rule {
            Rule::Str(rule) => self.string(rule, value),
            Rule::Num(rule) => self.number(rule, value),
            Rule::Bool => {
                if let Some(Value::Bool(flag)) = value {
                    Some(Value::Bool(*flag))
                } else {
                    self.type_issue("boolean", value);
                    None
                }
            }
            Rule::Enum(options) => match value {
                Some(Value::String(text)) if options.contains(&text.as_str()) => {
                    Some(Value::String(text.clone()))
                }
                _ => {
                    let list: Vec<String> = options.iter().map(|o| format!("\"{o}\"")).collect();
                    self.issue(format!(
                        "Invalid option: expected one of {}",
                        list.join("|")
                    ));
                    None
                }
            },
            Rule::NumOrStr => match value {
                Some(v @ (Value::Number(_) | Value::String(_))) => Some(v.clone()),
                _ => {
                    self.issue("Invalid input");
                    None
                }
            },
            Rule::Obj(fields) => self.object(fields, value),
            Rule::Arr { item, min, max } => self.array(item, *min, *max, value),
        };
        (self.issues.len() == before).then_some(parsed).flatten()
    }

    fn string(&mut self, rule: &StrRule, value: Option<&Value>) -> Option<Value> {
        let Some(Value::String(raw)) = value else {
            self.type_issue("string", value);
            return None;
        };
        let text = if rule.trim {
            js::trim(raw)
        } else {
            raw.as_str()
        };
        let length = js::utf16_len(text);
        if let Some(min) = rule.min.filter(|min| length < *min) {
            self.issue(format!(
                "Too small: expected string to have >={min} characters"
            ));
        }
        if let Some(max) = rule.max.filter(|max| length > *max) {
            self.issue(format!(
                "Too big: expected string to have <={max} characters"
            ));
        }
        if let Some((matches, message)) = rule.pattern {
            if !matches(text) {
                self.issue(message);
            }
        }
        Some(Value::String(text.to_owned()))
    }

    fn number(&mut self, rule: &NumRule, value: Option<&Value>) -> Option<Value> {
        let x = match value {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            Some(other) if rule.coerce => js::number_of(other),
            None if rule.coerce => f64::NAN,
            _ => {
                self.type_issue("number", value);
                return None;
            }
        };
        if !x.is_finite() {
            self.issue(format!(
                "Invalid input: expected number, received {}",
                js::number_text(x)
            ));
            return None;
        }
        if rule.int {
            if x.fract() != 0.0 {
                self.issue("Invalid input: expected int, received number");
                return None;
            }
            if x > js::MAX_SAFE_INTEGER {
                self.issue("Too big: expected int to be <=9007199254740991");
            } else if x < -js::MAX_SAFE_INTEGER {
                self.issue("Too small: expected int to be >=-9007199254740991");
            }
        }
        if let Some(min) = rule.min.filter(|min| x < *min) {
            self.issue(format!(
                "Too small: expected number to be >={}",
                js::number_text(min)
            ));
        }
        if let Some(max) = rule.max.filter(|max| x > *max) {
            self.issue(format!(
                "Too big: expected number to be <={}",
                js::number_text(max)
            ));
        }
        match value {
            Some(original @ Value::Number(_)) if !rule.coerce => Some(original.clone()),
            _ => Some(js::number(x)),
        }
    }

    fn object(&mut self, fields: &[Field], value: Option<&Value>) -> Option<Value> {
        let Some(Value::Object(map)) = value else {
            self.type_issue("object", value);
            return None;
        };
        let mut parsed = Map::new();
        for field in fields {
            self.path.push(field.name.to_owned());
            match (map.get(field.name), &field.presence) {
                (None, Presence::Optional) => {}
                (None, Presence::Default(default)) => {
                    parsed.insert(field.name.to_owned(), js::number(*default));
                }
                (found, _) => {
                    if let Some(value) = self.check(&field.rule, found) {
                        parsed.insert(field.name.to_owned(), value);
                    }
                }
            }
            self.path.pop();
        }
        Some(Value::Object(parsed))
    }

    fn array(
        &mut self,
        item: &Rule,
        min: Option<usize>,
        max: Option<usize>,
        value: Option<&Value>,
    ) -> Option<Value> {
        let Some(Value::Array(items)) = value else {
            self.type_issue("array", value);
            return None;
        };
        if let Some(min) = min.filter(|min| items.len() < *min) {
            self.issue(format!("Too small: expected array to have >={min} items"));
            return None;
        }
        if let Some(max) = max.filter(|max| items.len() > *max) {
            self.issue(format!("Too big: expected array to have <={max} items"));
            return None;
        }
        let mut parsed = Vec::with_capacity(items.len());
        for (index, entry) in items.iter().enumerate() {
            self.path.push(index.to_string());
            if let Some(value) = self.check(item, Some(entry)) {
                parsed.push(value);
            }
            self.path.pop();
        }
        Some(Value::Array(parsed))
    }
}

/// `parseRequest(schema, value, location)`: the parsed value, or the 400 naming every issue.
///
/// # Errors
/// 400 `Validation failed`.
pub fn parse(
    rule: &Rule,
    value: Option<&Value>,
    location: RequestLocation,
) -> Result<Value, HttpError> {
    let mut checker = Checker::default();
    match checker.check(rule, value) {
        Some(parsed) if checker.issues.is_empty() => Ok(parsed),
        _ => Err(validation_error(location, &checker.issues)),
    }
}

/// The query string as Express 5 reads it (`node:querystring`): a repeated key is an array.
#[must_use]
pub fn query_of(req: &HttpRequest) -> Value {
    let mut map = Map::new();
    for (key, value) in url::form_urlencoded::parse(req.query_string().as_bytes()) {
        let value = Value::String(value.into_owned());
        match map.get_mut(key.as_ref()) {
            Some(Value::Array(items)) => items.push(value),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, value]);
            }
            None => {
                map.insert(key.into_owned(), value);
            }
        }
    }
    Value::Object(map)
}

/// The path parameters of the route, as strings.
#[must_use]
pub fn params_of(req: &HttpRequest, names: &[&str]) -> Value {
    let mut map = Map::new();
    for name in names {
        if let Some(value) = req.match_info().get(name) {
            map.insert((*name).to_owned(), Value::String(value.to_owned()));
        }
    }
    Value::Object(map)
}

/// The string under `key` of a parsed object.
#[must_use]
pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The integral number under `key` of a parsed object.
#[must_use]
pub fn integer(value: &Value, key: &str) -> Option<i64> {
    #[allow(clippy::cast_possible_truncation)]
    value.get(key).and_then(Value::as_f64).map(|x| x as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ITEM: Rule = Rule::Str(StrRule {
        trim: false,
        min: None,
        max: None,
        pattern: Some((|text| text == "1", "One")),
    });
    const SCHEMA: Rule = Rule::Obj(&[
        Field {
            name: "a",
            rule: STRING,
            presence: Presence::Required,
        },
        Field {
            name: "b",
            rule: Rule::Num(NumRule {
                coerce: false,
                int: true,
                min: Some(0.0),
                max: None,
            }),
            presence: Presence::Optional,
        },
        Field {
            name: "c",
            rule: Rule::Arr {
                item: &ITEM,
                min: Some(1),
                max: Some(2),
            },
            presence: Presence::Optional,
        },
        Field {
            name: "d",
            rule: Rule::Enum(&["x", "y"]),
            presence: Presence::Optional,
        },
        Field {
            name: "e",
            rule: Rule::NumOrStr,
            presence: Presence::Optional,
        },
        Field {
            name: "f",
            rule: Rule::Bool,
            presence: Presence::Optional,
        },
    ]);

    fn issues(value: &Value) -> Vec<(String, String)> {
        let mut checker = Checker::default();
        checker.check(&SCHEMA, Some(value));
        checker
            .issues
            .into_iter()
            .map(|issue| (issue.path.join("."), issue.message))
            .collect()
    }

    #[test]
    fn reports_the_zod_messages_in_the_order_of_the_keys() {
        assert_eq!(
            issues(&json!({"b": -0.5, "c": ["1", "1", "1"], "d": "z", "e": true, "f": null})),
            vec![
                (
                    "a".into(),
                    "Invalid input: expected string, received undefined".into()
                ),
                (
                    "b".into(),
                    "Invalid input: expected int, received number".into()
                ),
                (
                    "c".into(),
                    "Too big: expected array to have <=2 items".into()
                ),
                (
                    "d".into(),
                    "Invalid option: expected one of \"x\"|\"y\"".into()
                ),
                ("e".into(), "Invalid input".into()),
                (
                    "f".into(),
                    "Invalid input: expected boolean, received null".into()
                ),
            ]
        );
        assert_eq!(
            issues(&json!({"a": "x", "b": -1, "c": ["2"]})),
            vec![
                ("b".into(), "Too small: expected number to be >=0".into()),
                ("c.0".into(), "One".into()),
            ]
        );
        assert_eq!(
            issues(&json!({"a": "x", "c": []})),
            vec![(
                "c".into(),
                "Too small: expected array to have >=1 items".into()
            )]
        );
        assert_eq!(
            issues(&json!([])),
            vec![(
                String::new(),
                "Invalid input: expected object, received array".into()
            )]
        );
    }

    #[test]
    fn strips_unknown_keys() {
        let mut checker = Checker::default();
        let parsed = checker.check(&SCHEMA, Some(&json!({"a": "x", "z": 1, "e": 2})));
        assert_eq!(parsed, Some(json!({"a": "x", "e": 2})));
    }
}
