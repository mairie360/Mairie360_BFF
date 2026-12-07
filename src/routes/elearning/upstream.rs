//! Calls to the E-learning API and to Core API on behalf of the caller (their bearer is forwarded: the APIs resolve
//! the user from it). The upstream bodies of the errors are never relayed.

use std::future::Future;
use std::time::Duration;

use actix_web::HttpRequest;
use mairie360_bffs_lib::auth::INVALID_SESSION_MESSAGE;
use mairie360_bffs_lib::roles::{is_admin_role, profile_is_admin};
use mairie360_bffs_lib::upstream::{
    as_caller, upstream_error, with_retry, RetryOptions, Upstream, UpstreamBytes, UpstreamError,
};
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde_json::{Map, Value};

use super::js;

/// The E-learning API.
pub const SERVICE: &str = "ELEARNING_API";
const CORE: &str = "CORE_API";
/// Timeout of every upstream call of the module.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_millis(5_000);
const JSON: &str = "application/json";
const PDF: &str = "application/pdf";

/// The E-learning API called as the caller.
///
/// # Errors
/// 401 without a Bearer token, 503 when `ELEARNING_API_URL` is not configured.
pub fn elearning(req: &HttpRequest) -> HttpResult<Upstream> {
    Ok(as_caller(SERVICE, req.headers())?.timeout(UPSTREAM_TIMEOUT))
}

/// 502 for an answer without the documented shape.
#[must_use]
pub fn invalid_answer() -> HttpError {
    HttpError::with_message(502, format!("The {SERVICE} answer is invalid."))
}

/// 404 of a course that does not exist or that the caller is not enrolled in.
#[must_use]
pub fn course_not_found(course_id: &str) -> HttpError {
    HttpError::not_found("Course not found.").details(vec![mairie360_bffs_lib::ErrorDetail::at(
        "params.courseId",
        format!("No course {course_id}."),
    )])
}

/// 403 of an administration route.
#[must_use]
pub fn forbidden() -> HttpError {
    HttpError::forbidden("This action is restricted to administrators.")
}

/// The route's own error for an upstream status (its declared 4xx, the 403 / 404 of a course), `None` for the
/// default mapping.
pub type Special<'a> = &'a dyn Fn(u16, &UpstreamError) -> Option<HttpError>;

/// The error a failed E-learning call becomes: the route's own mapping, else 401 relayed, 429 with its
/// `Retry-After`, anything else 502.
#[must_use]
pub fn map_error(error: &UpstreamError, special: Special<'_>) -> HttpError {
    error
        .status()
        .and_then(|status| special(status, error))
        .unwrap_or_else(|| upstream_error(SERVICE, error, &[401]))
}

/// Runs `call`, once more on a transient failure when `retry` (idempotent calls only).
async fn run<T, F, Fut>(retry: bool, mut call: F) -> Result<T, UpstreamError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, UpstreamError>>,
{
    if retry {
        with_retry(call, RetryOptions::default()).await
    } else {
        call().await
    }
}

/// A JSON call of the E-learning API.
pub struct Call<'a> {
    pub method: reqwest::Method,
    pub path: String,
    pub query: Vec<(&'static str, String)>,
    pub body: Option<Value>,
    pub retry: bool,
    pub special: Special<'a>,
}

impl<'a> Call<'a> {
    #[must_use]
    pub fn get(path: String, special: Special<'a>) -> Self {
        Self {
            method: reqwest::Method::GET,
            path,
            query: Vec::new(),
            body: None,
            retry: true,
            special,
        }
    }

    #[must_use]
    pub fn write(method: reqwest::Method, path: String, special: Special<'a>) -> Self {
        Self {
            method,
            path,
            query: Vec::new(),
            body: None,
            retry: false,
            special,
        }
    }

    #[must_use]
    pub fn query(mut self, query: Vec<(&'static str, String)>) -> Self {
        self.query = query;
        self
    }

    #[must_use]
    pub fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    fn request(&self, upstream: &Upstream) -> mairie360_bffs_lib::upstream::UpstreamCall {
        let mut call = upstream
            .request(self.method.clone(), &self.path)
            .header("accept", JSON);
        if !self.query.is_empty() {
            call = call.query(&self.query);
        }
        if let Some(body) = &self.body {
            call = call.json(body);
        }
        call
    }

    /// The JSON answer (an unreadable one is a 502 `The ELEARNING_API answer is invalid.`).
    ///
    /// # Errors
    /// The mapped failure.
    pub async fn send(self, upstream: &Upstream) -> HttpResult<Value> {
        run(self.retry, || self.request(upstream).send_json::<Value>())
            .await
            .map_err(|error| map_error(&error, self.special))
    }

    /// Sends the call and ignores the body of the answer.
    ///
    /// # Errors
    /// The mapped failure.
    pub async fn send_empty(self, upstream: &Upstream) -> HttpResult<()> {
        run(self.retry, || self.request(upstream).send_empty())
            .await
            .map_err(|error| map_error(&error, self.special))
    }
}

/// No special mapping.
pub const fn plain(_: u16, _: &UpstreamError) -> Option<HttpError> {
    None
}

/// The array `key` of an upstream body, or a 502.
///
/// # Errors
/// 502 when the body has no such array.
pub fn array_of<'v>(body: &'v Value, key: &str) -> HttpResult<&'v Vec<Value>> {
    body.as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_array)
        .ok_or_else(invalid_answer)
}

/// A PDF of the E-learning API: its bytes and its `Content-Disposition` when it is a safe one.
pub struct PdfFile {
    pub content: Vec<u8>,
    pub disposition: Option<String>,
}

/// `^(attachment|inline)(; *filename="[\w .-]{1,128}")?$`.
fn is_safe_disposition(value: &str) -> bool {
    let rest = value
        .strip_prefix("attachment")
        .or_else(|| value.strip_prefix("inline"));
    let Some(rest) = rest else { return false };
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix(';') else {
        return false;
    };
    let Some(name) = rest
        .trim_start_matches(' ')
        .strip_prefix("filename=\"")
        .and_then(|name| name.strip_suffix('"'))
    else {
        return false;
    };
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ' | b'.' | b'-'))
}

/// A PDF answer, retried once on a transient failure.
///
/// # Errors
/// The mapped failure, or 502 when the answer is not a PDF.
pub async fn pdf(
    upstream: &Upstream,
    path: &str,
    query: &[(&str, String)],
    special: Special<'_>,
) -> HttpResult<PdfFile> {
    let answer: UpstreamBytes = run(true, || {
        let mut call = upstream.get(path).header("accept", PDF);
        if !query.is_empty() {
            call = call.query(query);
        }
        call.send_bytes()
    })
    .await
    .map_err(|error| map_error(&error, special))?;
    if !answer.body.starts_with(b"%PDF-") {
        return Err(invalid_answer());
    }
    let disposition = answer
        .headers
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .filter(|value| is_safe_disposition(value))
        .map(str::to_owned);
    Ok(PdfFile {
        content: answer.body,
        disposition,
    })
}

/// The text of an upstream error body as axios reads it: a JSON string literal is parsed, other JSON is not text.
#[must_use]
pub fn error_text(error: &UpstreamError) -> Option<String> {
    let body = error.body()?;
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::String(text)) => Some(text),
        Ok(_) => None,
        Err(_) => Some(String::from_utf8_lossy(body).into_owned()),
    }
}

// --- The caller, from Core API ---

/// The caller's Core profile, `GET /api/v1/user/me/`, retried once on a transient failure. A Core 401 / 403 means the
/// session is refused: 401. Anything else, no answer or an unusable body: 502.
async fn read_core_me(req: &HttpRequest) -> HttpResult<Map<String, Value>> {
    let core = as_caller(CORE, req.headers())?.timeout(UPSTREAM_TIMEOUT);
    let body = run(true, || {
        core.get("/api/v1/user/me/")
            .header("accept", JSON)
            .send_json::<Value>()
    })
    .await
    .map_err(|error| match error.status() {
        Some(401 | 403) => HttpError::with_message(401, INVALID_SESSION_MESSAGE),
        _ => upstream_error(CORE, &error, &[]),
    })?;
    // A 2xx that is not a profile does not prove the session: it must not produce an authenticated "Guest".
    match body {
        Value::Object(me) if me.get("email").is_some_and(Value::is_string) => Ok(me),
        _ => Err(HttpError::with_message(
            502,
            format!("The {CORE} answer is invalid."),
        )),
    }
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_owned())
        .unwrap_or_default()
}

/// Core's `is_admin` flag of the profile (the lib's `profile_is_admin` on the object read).
fn is_admin_profile(me: &Map<String, Value>) -> bool {
    profile_is_admin(&Value::Object(me.clone()))
}

/// Names of the roles Core lists (`roles`, or the `role` of an older Core), blank ones dropped.
fn core_roles(me: &Map<String, Value>) -> Vec<String> {
    let roles: Vec<Option<&Value>> = match me.get("roles") {
        Some(Value::Array(roles)) => roles.iter().map(Some).collect(),
        _ => vec![me.get("role")],
    };
    roles
        .into_iter()
        .map(text)
        .filter(|role| !role.is_empty())
        .collect()
}

fn initials(first_name: &str, last_name: &str, name: &str) -> String {
    let source: Vec<&str> = if first_name.is_empty() && last_name.is_empty() {
        name.split(|c: char| c.is_whitespace()).collect()
    } else {
        vec![first_name, last_name]
    };
    let initials: String = source
        .into_iter()
        .filter(|part| !part.is_empty())
        .take(2)
        .filter_map(|part| part.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if initials.is_empty() {
        "U".to_owned()
    } else {
        initials
    }
}

/// The Core profile mapped to the screens' user; `id` is the verified caller, never an id read from the answer.
fn current_user(me: &Map<String, Value>, id: i64) -> Value {
    let first_name = text(me.get("first_name"));
    let last_name = text(me.get("last_name"));
    let full = js::trim(&format!("{first_name} {last_name}")).to_owned();
    let name = if full.is_empty() {
        "Utilisateur".to_owned()
    } else {
        full
    };
    let roles = core_roles(me);
    let email = text(me.get("email"));
    let phone = text(me.get("phone"));
    let groups: Vec<String> = match me.get("groups") {
        Some(Value::Array(groups)) => groups
            .iter()
            .map(|group| match group {
                Value::Object(group) => text(group.get("name")),
                _ => String::new(),
            })
            .filter(|name| !name.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let mut user = Map::new();
    user.insert("id".into(), Value::String(id.to_string()));
    user.insert(
        "initials".into(),
        Value::String(initials(&first_name, &last_name, &name)),
    );
    user.insert("name".into(), Value::String(name));
    if !email.is_empty() {
        user.insert("email".into(), Value::String(email));
    }
    if !phone.is_empty() {
        user.insert("phone".into(), Value::String(phone));
    }
    if !groups.is_empty() {
        user.insert("service".into(), Value::String(groups.join(", ")));
    }
    user.insert(
        "role".into(),
        Value::String(roles.first().cloned().unwrap_or_else(|| "Guest".to_owned())),
    );
    // Core's own decision (`is_admin()`), never the name of a role.
    user.insert("isAdmin".into(), Value::Bool(is_admin_profile(me)));
    Value::Object(user)
}

/// The caller as the E-learning screens show them, from their Core profile.
///
/// # Errors
/// 401 when Core refuses the session, 502 / 503 / 429 on an upstream failure.
pub async fn authenticated_user(req: &HttpRequest, session: &Session) -> HttpResult<Value> {
    Ok(current_user(&read_core_me(req).await?, session.user_id))
}

/// Whether the caller is an administrator: the verified `role` claim when there is one (the system role `Admin`, by
/// its exact name), else Core's `is_admin` flag.
///
/// # Errors
/// Those of the Core read.
pub async fn is_caller_admin(req: &HttpRequest, session: &Session) -> HttpResult<bool> {
    if let Some(role) = &session.role {
        return Ok(is_admin_role(role));
    }
    Ok(is_admin_profile(&read_core_me(req).await?))
}

/// 403 unless the caller holds an `admin` role.
///
/// # Errors
/// 403, or those of the Core read.
pub async fn ensure_admin(req: &HttpRequest, session: &Session) -> HttpResult<()> {
    if is_caller_admin(req, session).await? {
        Ok(())
    } else {
        Err(forbidden())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_only_safe_dispositions() {
        for value in [
            "attachment",
            "inline",
            "attachment; filename=\"attestation-4.pdf\"",
            "inline;filename=\"a b_c.pdf\"",
        ] {
            assert!(is_safe_disposition(value), "{value}");
        }
        for value in [
            "attachment; filename=\"../../etc/passwd\"",
            "attachment; filename=\"\"",
            "form-data",
            "attachment;",
            "attachment; filename=\"été.pdf\"",
            "attachment; filename=x.pdf",
        ] {
            assert!(!is_safe_disposition(value), "{value}");
        }
        assert!(!is_safe_disposition(&format!(
            "attachment; filename=\"{}\"",
            "a".repeat(129)
        )));
    }

    #[test]
    fn maps_the_core_profile() {
        let me = json!({"first_name": " ", "last_name": "", "email": "a@b", "roles": ["", "Administrateur"], "is_admin": false, "groups": [null, {"name": " G "}]});
        let user = current_user(me.as_object().unwrap(), 3);
        assert_eq!(
            user,
            json!({"id": "3", "name": "Utilisateur", "initials": "U", "email": "a@b", "service": "G", "role": "Administrateur", "isAdmin": false})
        );
        let me = json!({"email": "a@b", "roles": ["Admin"], "is_admin": true});
        assert_eq!(current_user(me.as_object().unwrap(), 3)["isAdmin"], true);
        let me = json!({"first_name": "élise", "email": "a@b", "role": "User", "roles": "x"});
        assert_eq!(current_user(me.as_object().unwrap(), 3)["role"], "User");
        assert_eq!(current_user(me.as_object().unwrap(), 3)["initials"], "É");
    }
}
