//! Keeps only the fields the BFF contract declares in an upstream answer, like zod's `safeParse` of the Express BFF:
//! unknown keys are dropped, a value that does not match the schema makes the whole answer invalid (502). The schema
//! is the one of `contracts/openapi.json`, which zod generated from the same definitions.
//!
//! Supported keywords (the subset the contract's response schemas use): `$ref`, `type` (one or a list), `enum`,
//! `anyOf` (first matching branch, like a zod union), `properties`, `required`, `additionalProperties`, `items`,
//! `minimum`, `maximum`, `minLength`, `maxLength`. An empty schema (`{}`) accepts anything as is.

use mairie360_bffs_lib::errors::HttpError;
use serde_json::{Map, Value};

use crate::openapi::document;

/// Keywords that carry no constraint.
const ANNOTATIONS: [&str; 3] = ["description", "example", "title"];
/// Keywords [`conform`] applies.
pub const SUPPORTED: [&str; 12] = [
    "$ref",
    "type",
    "enum",
    "anyOf",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
];

/// The schema a `$ref` (`#/components/schemas/<name>`) points to.
fn resolve(schema: &Value) -> &Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let pointer = reference.trim_start_matches('#');
            resolve(document().pointer(pointer).unwrap_or(&Value::Null))
        }
        None => schema,
    }
}

/// The component schema `name` of the contract.
///
/// # Panics
/// When the contract has no such schema (a programming error caught by the tests).
#[must_use]
pub fn component(name: &str) -> &'static Value {
    let schema = &document()["components"]["schemas"][name];
    assert!(schema.is_object(), "no schema {name} in the contract");
    schema
}

/// The JSON schema of the `status` answer of `method path` in the contract.
///
/// # Panics
/// When the contract has no JSON schema for it (a programming error caught by the tests).
#[must_use]
pub fn response_schema(method: &str, path: &str, status: u16) -> &'static Value {
    let schema = &document()["paths"][path][method]["responses"][status.to_string()]["content"]
        ["application/json"]["schema"];
    assert!(
        schema.is_object(),
        "no schema for {method} {path} {status} in the contract"
    );
    schema
}

fn matches_type(name: &str, value: &Value) -> bool {
    match name {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "integer" => value
            .as_f64()
            .is_some_and(|number| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0),
        _ => false,
    }
}

/// `value` reduced to what `schema` declares, or `None` when it does not match.
#[must_use]
pub fn conform(schema: &Value, value: &Value) -> Option<Value> {
    let schema = resolve(schema);
    if let Some(branches) = schema.get("anyOf").and_then(Value::as_array) {
        return branches.iter().find_map(|branch| conform(branch, value));
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            return None;
        }
    }
    match schema.get("type") {
        Some(Value::String(name)) if !matches_type(name, value) => return None,
        Some(Value::Array(names))
            if !names
                .iter()
                .filter_map(Value::as_str)
                .any(|name| matches_type(name, value)) =>
        {
            return None
        }
        _ => {}
    }
    match value {
        Value::Number(number) => {
            let number = number.as_f64()?;
            let below = schema
                .get("minimum")
                .and_then(Value::as_f64)
                .is_some_and(|minimum| number < minimum);
            let above = schema
                .get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|maximum| number > maximum);
            (!below && !above).then(|| value.clone())
        }
        Value::String(text) => {
            let length = text.encode_utf16().count();
            let short = schema
                .get("minLength")
                .and_then(Value::as_u64)
                .is_some_and(|min| (length as u64) < min);
            let long = schema
                .get("maxLength")
                .and_then(Value::as_u64)
                .is_some_and(|max| (length as u64) > max);
            (!short && !long).then(|| value.clone())
        }
        Value::Array(items) => match schema.get("items") {
            Some(item_schema) => items
                .iter()
                .map(|item| conform(item_schema, item))
                .collect::<Option<Vec<_>>>()
                .map(Value::Array),
            None => Some(value.clone()),
        },
        Value::Object(fields) => conform_object(schema, fields),
        Value::Null | Value::Bool(_) => Some(value.clone()),
    }
}

fn conform_object(schema: &Value, fields: &Map<String, Value>) -> Option<Value> {
    let properties = schema.get("properties").and_then(Value::as_object);
    let Some(properties) = properties else {
        // No declared property: a record (`additionalProperties`) or an unconstrained object, kept whole.
        return match schema.get("additionalProperties") {
            Some(Value::Object(value_schema)) if !value_schema.is_empty() => fields
                .iter()
                .map(|(key, item)| {
                    conform(&Value::Object(value_schema.clone()), item)
                        .map(|item| (key.clone(), item))
                })
                .collect::<Option<Map<_, _>>>()
                .map(Value::Object),
            _ => Some(Value::Object(fields.clone())),
        };
    };
    let required = schema.get("required").and_then(Value::as_array);
    if required.is_some_and(|required| {
        required
            .iter()
            .filter_map(Value::as_str)
            .any(|name| !fields.contains_key(name))
    }) {
        return None;
    }
    let mut kept = Map::new();
    for (name, property) in properties {
        if let Some(item) = fields.get(name) {
            kept.insert(name.clone(), conform(property, item)?);
        }
    }
    Some(Value::Object(kept))
}

/// [`conform`], or 502 `The CORE_API answer is invalid.` like the Express `whitelist`.
///
/// # Errors
/// 502 when `value` does not match `schema`.
pub fn whitelist(schema: &Value, value: &Value) -> Result<Value, HttpError> {
    conform(schema, value)
        .ok_or_else(|| HttpError::with_message(502, "The CORE_API answer is invalid."))
}

/// Every keyword of `schema` (and the schemas it references) that [`conform`] does not handle.
#[must_use]
pub fn unsupported_keywords(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = Vec::new();
    collect(schema, &mut found, &mut seen);
    found
}

fn collect(schema: &Value, found: &mut Vec<String>, seen: &mut Vec<String>) {
    let Some(object) = schema.as_object() else {
        return;
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        if seen.iter().any(|known| known == reference) {
            return;
        }
        seen.push(reference.to_owned());
        collect(resolve(schema), found, seen);
        return;
    }
    for (keyword, value) in object {
        if ANNOTATIONS.contains(&keyword.as_str()) {
            continue;
        }
        if !SUPPORTED.contains(&keyword.as_str()) {
            found.push(keyword.clone());
            continue;
        }
        match keyword.as_str() {
            "properties" => {
                for property in value.as_object().into_iter().flat_map(Map::values) {
                    collect(property, found, seen);
                }
            }
            "anyOf" => {
                for branch in value.as_array().into_iter().flatten() {
                    collect(branch, found, seen);
                }
            }
            "items" | "additionalProperties" => collect(value, found, seen),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn drops_unknown_fields_and_keeps_optional_ones_absent() {
        let schema = component("PasskeyResponse");
        let stored = json!({"id": 7, "label": "Key", "provider": null, "created_at": "2026", "last_used_at": null});
        let mut extra = stored.clone();
        extra["secret"] = json!("never relayed");
        assert_eq!(conform(schema, &extra), Some(stored));
        assert_eq!(conform(schema, &json!({"id": 7})), None);
        assert_eq!(
            conform(
                schema,
                &json!({"id": 7.5, "label": "Key", "provider": null, "created_at": "2026", "last_used_at": null})
            ),
            None
        );
    }

    #[test]
    fn unions_records_enums_and_minimums() {
        let session = component("SessionResponse");
        let answer = json!({
            "user": {"first_name": "A", "last_name": "B", "email": "a@b.c", "status": "active", "secret": 1},
            "groups": [],
            "roles": ["Admin", {"id": 1, "name": "User", "x": 2}],
        });
        assert_eq!(
            conform(session, &answer).unwrap(),
            json!({
                "user": {"first_name": "A", "last_name": "B", "email": "a@b.c", "status": "active"},
                "groups": [],
                "roles": ["Admin", {"id": 1, "name": "User"}],
            })
        );
        let options = component("PasskeyRegisterOptionsResponse");
        let creation = json!({"options": {"publicKey": {"challenge": "x"}}});
        assert_eq!(conform(options, &creation), Some(creation));
        let group = component("AdministrationGroup");
        let base = json!({"id": 1, "name": "G", "description": null, "owner_id": 1});
        let mut red = base.clone();
        red["color"] = json!("red");
        assert_eq!(conform(group, &red), None);
        let mut negative = base.clone();
        negative["project_count"] = json!(-1);
        assert_eq!(conform(group, &negative), None);
        let mut none = base;
        none["color"] = Value::Null;
        assert!(conform(group, &none).is_some());
        assert_eq!(conform(&json!({}), &json!("text")), Some(json!("text")));
        assert_eq!(
            whitelist(component("TwoFactorPolicy"), &json!({"required": "yes"}))
                .unwrap_err()
                .status,
            502
        );
    }

    #[test]
    fn every_reduced_schema_uses_supported_keywords_only() {
        let mut schemas: Vec<&Value> = [
            "SessionResponse",
            "PasskeyRegisterOptionsResponse",
            "PasskeyResponse",
            "ReportSessionResponse",
            "SecurityAlert",
            "AdministrationUsersPage",
            "AdministrationUserSessions",
            "AdministrationConnectionLogs",
            "AdministrationServices",
            "AdministrationService",
            "TwoFactorPolicy",
            "AdministrationSecurityAlerts",
        ]
        .into_iter()
        .map(component)
        .collect();
        for path in [
            "/admin/roles",
            "/admin/groups",
            "/admin/groups/{groupId}",
            "/admin/groups/{groupId}/users",
            "/admin/sessions",
            "/admin/sessions/history",
        ] {
            schemas.push(response_schema("get", path, 200));
        }
        for schema in schemas {
            assert_eq!(
                unsupported_keywords(schema),
                Vec::<String>::new(),
                "{schema}"
            );
        }
    }
}
