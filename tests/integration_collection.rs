//! The newman collection of docker-compose-integration.yml is the staging gate of this BFF. This guard runs with the
//! unit tests so that a route added without its integration request, or a request that asserts nothing, fails here
//! instead of silently shrinking the gate.

use std::collections::HashSet;

use regex::Regex;
use serde_json::Value;

/// Routes the collection calls on the BFF that are not operations of the contract (served by the app anyway, or
/// removed on purpose and checked to answer 404: an administrator never changes the password of an account, the SSE
/// stream of the messaging gave way to `GET /ws`, the e-learning profile is read-only).
const OUTSIDE_CONTRACT: &[&str] = &[
    "GET /openapi.json",
    "GET /newman/unknown-route",
    "PATCH /admin/users/{}/password",
    "GET /stream",
    "PATCH /elearning/profile",
];

/// Keys of `environment.json` that must stay empty: the run fills them.
const EMPTY_KEYS: &[&str] = &[
    "jwt",
    "jwt_admin",
    "jwt_agent",
    "jwt_forged",
    "jwt_hs256",
    "refresh_token",
    "test_user_email",
];

/// Requests that prove the HS256 and foreign tokens are refused.
const REFUSALS: &[&str] = &[
    "MAIR-680 HS256 JWT of the administrator is rejected",
    "MAIR-680 EdDSA JWT signed with another key under Core's kid is rejected",
    "MAIR-680 The administrator's HS256 JWT cannot create accounts",
];

struct Request {
    folder: String,
    name: String,
    method: String,
    raw: String,
    /// newman builds the URL of an object from its `host` and `path`, never from `raw`: without a `host` it sends the
    /// request to an empty URL ("request url is empty").
    has_host: bool,
    tests: Vec<String>,
}

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn scripts(item: &Value, listen: &str) -> Vec<String> {
    item["event"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|event| event["listen"] == listen)
        .flat_map(|event| {
            event["script"]["exec"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|line| line.as_str().map(str::to_owned))
        .collect()
}

fn flatten(items: &Value, folder: &str, out: &mut Vec<Request>) {
    for item in items.as_array().into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or_default().to_owned();
        if item["item"].is_array() {
            flatten(&item["item"], &name, out);
        } else {
            out.push(Request {
                folder: folder.to_owned(),
                method: item["request"]["method"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                raw: item["request"]["url"]["raw"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                has_host: item["request"]["url"].is_string()
                    || item["request"]["url"]["host"]
                        .as_array()
                        .is_some_and(|host| !host.is_empty()),
                tests: scripts(item, "test"),
                name,
            });
        }
    }
}

fn requests() -> (Value, Vec<Request>) {
    let collection = load("tests/postman/collection.json");
    let mut out = Vec::new();
    flatten(&collection["item"], "", &mut out);
    (collection, out)
}

/// `{{baseUrl}}/admin/users/{{id}}/roles?x=1` -> `/admin/users/{}/roles`.
fn normalize(raw: &str) -> String {
    let path = raw.split('?').next().unwrap_or_default();
    let path = path.strip_prefix("{{baseUrl}}").unwrap_or(path);
    Regex::new(r"\{\{[^}]+\}\}")
        .unwrap()
        .replace_all(path, "{}")
        .into_owned()
}

/// Every operation of the contract, as `METHOD /path/{param}`, with the regex its requests match.
fn operations() -> Vec<(String, Regex)> {
    let contract = load("contracts/openapi.json");
    let param = Regex::new(r"\{[^}]+\}").unwrap();
    let mut out = Vec::new();
    for (path, methods) in contract["paths"].as_object().unwrap() {
        for method in methods.as_object().unwrap().keys() {
            let operation = format!("{} {path}", method.to_ascii_uppercase());
            let generic = param.replace_all(&operation, "{}").into_owned();
            let pattern = regex::escape(&generic).replace(r"\{\}", "[^/]+");
            out.push((operation, Regex::new(&format!("^{pattern}$")).unwrap()));
        }
    }
    out
}

fn operation_of(request: &Request, operations: &[(String, Regex)]) -> Option<String> {
    let key = format!("{} {}", request.method, normalize(&request.raw));
    if OUTSIDE_CONTRACT.contains(&key.as_str()) {
        return Some(key);
    }
    let concrete = key.replace("{}", "x");
    operations
        .iter()
        .find(|(_, regex)| regex.is_match(&concrete))
        .map(|(operation, _)| operation.clone())
}

#[test]
fn holds_requests_grouped_in_folders() {
    let (collection, requests) = requests();
    assert!(collection["info"]["name"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("integration"));
    assert!(!requests.is_empty());
    for request in &requests {
        assert!(
            !request.folder.is_empty(),
            "{} is outside a folder",
            request.name
        );
    }
}

#[test]
fn takes_the_eddsa_tokens_from_the_run_and_only_forges_an_hs256_token_to_refuse() {
    let (collection, requests) = requests();
    let prerequest = scripts(&collection, "prerequest").join("\n");
    assert!(!collection.to_string().contains("jwt_secret"));
    assert!(!prerequest.contains("pm.environment.set('jwt_admin'"));
    assert!(prerequest.contains("pm.environment.set('jwt_hs256'"));
    let names: HashSet<&str> = requests
        .iter()
        .map(|request| request.name.as_str())
        .collect();
    for name in REFUSALS {
        assert!(names.contains(name), "missing request {name}");
    }
}

#[test]
fn commits_no_secret() {
    let environment = load("tests/postman/environment.json");
    let values = environment["values"].as_array().unwrap();
    let value_of = |key: &str| {
        values
            .iter()
            .find(|entry| entry["key"] == key)
            .map(|entry| entry["value"].clone())
    };
    let base_url = value_of("baseUrl").unwrap();
    assert!(Regex::new(r"^http://localhost:\d+$")
        .unwrap()
        .is_match(base_url.as_str().unwrap()));
    assert!(value_of("jwt_secret").is_none());
    for key in EMPTY_KEYS {
        assert_eq!(value_of(key), Some(Value::String(String::new())), "{key}");
    }
}

#[test]
fn gives_every_request_a_url_newman_can_send() {
    let (_, requests) = requests();
    let empty: Vec<String> = requests
        .iter()
        .filter(|request| !request.has_host)
        .map(|request| format!("{} / {}", request.folder, request.name))
        .collect();
    assert!(empty.is_empty(), "requests without a host: {empty:#?}");
}

#[test]
fn asserts_something_in_every_request() {
    let (_, requests) = requests();
    let silent: Vec<String> = requests
        .iter()
        .filter(|request| !request.tests.iter().any(|line| line.contains("pm.test(")))
        .map(|request| format!("{} / {}", request.folder, request.name))
        .collect();
    assert!(silent.is_empty(), "{silent:#?}");
}

#[test]
fn only_calls_routes_the_bff_declares_and_covers_every_operation() {
    let (_, requests) = requests();
    let operations = operations();
    let on_bff: Vec<&Request> = requests
        .iter()
        .filter(|request| request.raw.starts_with("{{baseUrl}}"))
        .collect();
    let unknown: Vec<String> = on_bff
        .iter()
        .filter(|request| operation_of(request, &operations).is_none())
        .map(|request| format!("{} {}", request.method, request.raw))
        .collect();
    assert!(
        unknown.is_empty(),
        "requests to undeclared routes: {unknown:#?}"
    );
    let covered: HashSet<String> = on_bff
        .iter()
        .filter_map(|request| operation_of(request, &operations))
        .collect();
    let uncovered: Vec<&String> = operations
        .iter()
        .map(|(operation, _)| operation)
        .filter(|operation| !covered.contains(*operation))
        .collect();
    assert!(
        uncovered.is_empty(),
        "operations without a request: {uncovered:#?}"
    );
}
