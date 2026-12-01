//! The caller of a project route: their id and role, resolved once per request before any route of the module.
//!
//! The role comes from the verified token (`role` claim) without any call; for a token without that claim, from
//! Core API `GET /api/v1/user/me/`, which is then kept for the profile. The profile (name, groups) is read from Core at
//! most once per request, and only by the routes that need it.

use std::future::{ready, Ready};
use std::rc::Rc;
use std::time::Duration;

use actix_web::body::{EitherBody, MessageBody};
use actix_web::dev::{Payload, ServiceRequest, ServiceResponse};
use actix_web::middleware::Next;
use actix_web::{FromRequest, HttpMessage, HttpRequest};
use futures_util::future::{FutureExt, LocalBoxFuture, Shared};
use mairie360_bffs_lib::errors::{HttpError, HttpResult};
use mairie360_bffs_lib::roles::canonical_roles;
use mairie360_bffs_lib::session::VerifiedSession;
use mairie360_bffs_lib::upstream::{upstream_error, with_authorization, with_retry, RetryOptions};
use serde_json::{Map, Value};

use super::input::js_number_of;

/// Timeout of the Project API and Core API calls.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);

/// Core API `GET /api/v1/user/me/`, every field checked before use.
type CoreMe = Rc<Map<String, Value>>;
type SharedMe = Shared<LocalBoxFuture<'static, Result<CoreMe, HttpError>>>;

/// Identity of the caller in Core: read only by the routes that show or filter by it.
#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    /// Ids of the caller's groups (the groups without a positive integer id are left out).
    pub group_ids: Vec<i64>,
}

/// The caller of a project route.
#[derive(Clone)]
pub struct ProjectUser {
    pub id: i64,
    /// The widest of their Core roles, `Guest` without any.
    pub role: &'static str,
    /// The `Authorization` header forwarded upstream.
    pub authorization: String,
    me: SharedMe,
}

impl std::fmt::Debug for ProjectUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectUser")
            .field("id", &self.id)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

impl ProjectUser {
    /// Name and groups from Core API, read at most once per request (the failure too).
    ///
    /// # Errors
    /// Core's 401 relayed, 503 without `CORE_API_URL`, any other failure 502.
    pub async fn profile(&self) -> HttpResult<Profile> {
        let me = self.me.clone().await?;
        Ok(to_profile(&me, self.id))
    }

    /// Admin or Maire: every project and every agent.
    #[must_use]
    pub fn is_global(&self) -> bool {
        is_global_role(self.role)
    }

    /// Admin, Maire or Responsable.
    #[must_use]
    pub fn can_manage_projects(&self) -> bool {
        can_manage_projects(self.role)
    }
}

#[must_use]
pub fn is_global_role(role: &str) -> bool {
    matches!(role, "Admin" | "Maire")
}

#[must_use]
pub fn can_manage_projects(role: &str) -> bool {
    is_global_role(role) || role == "Responsable"
}

/// The caller's Core profile: Core's 401 relayed, any other failure a 502; retried once on a transient failure.
async fn read_core_me(authorization: String) -> Result<CoreMe, HttpError> {
    let api = with_authorization("CORE_API", authorization).timeout(UPSTREAM_TIMEOUT);
    let body = with_retry(
        || api.get("/api/v1/user/me/").send_json::<Value>(),
        RetryOptions::default(),
    )
    .await
    .map_err(|error| upstream_error("CORE_API", &error, &[401]))?;
    match body {
        Value::Object(map) => Ok(Rc::new(map)),
        _ => Err(HttpError::with_message(
            502,
            "The CORE_API answer is invalid.",
        )),
    }
}

/// `Number(value)` of JavaScript for the values a group id may hold.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_number_of(text),
        Some(Value::Array(items)) => match items.as_slice() {
            [] => 0.0,
            [one] => js_number(Some(one)),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

fn to_profile(me: &Map<String, Value>, id: i64) -> Profile {
    let text = |key: &str| me.get(key).and_then(Value::as_str).map_or("", str::trim);
    let full = format!("{} {}", text("first_name"), text("last_name"));
    let full = full.trim();
    let groups = me.get("groups").and_then(Value::as_array);
    let group_ids = groups
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|group| {
            group
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty())
        })
        .filter_map(|group| {
            let id = js_number(group.get("id"));
            #[allow(clippy::cast_possible_truncation)]
            (id.fract() == 0.0 && id > 0.0 && id <= 9_007_199_254_740_991.0).then_some(id as i64)
        })
        .collect();
    Profile {
        name: if full.is_empty() {
            format!("Utilisateur {id}")
        } else {
            full.to_owned()
        },
        group_ids,
    }
}

/// Names of the roles Core lists (`roles`, or the `role` of an older Core).
fn core_role_names(me: &Map<String, Value>) -> Vec<String> {
    let names: Vec<&Value> = match me.get("roles") {
        Some(Value::Array(roles)) => roles.iter().collect(),
        _ => me.get("role").into_iter().collect(),
    };
    names
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// The caller's context for a verified session.
///
/// # Errors
/// The failure of the Core read of a token without `role` claim.
pub async fn load_project_user(session: &VerifiedSession) -> HttpResult<ProjectUser> {
    let authorization = format!("Bearer {}", session.token);
    let me: SharedMe = read_core_me(authorization.clone()).boxed_local().shared();
    let names = match &session.role {
        Some(role) => vec![role.clone()],
        None => core_role_names(me.clone().await?.as_ref()),
    };
    let roles = canonical_roles(&names);
    Ok(ProjectUser {
        id: session.user_id,
        role: roles.first().copied().unwrap_or("Guest"),
        authorization,
        me,
    })
}

/// Middleware resolving the caller once per request, after `require_session`; a failure is answered here.
///
/// # Errors
/// The inner service's errors.
pub async fn project_user_context(
    req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<EitherBody<impl MessageBody>>, actix_web::Error> {
    let session = req.extensions().get::<VerifiedSession>().cloned();
    let loaded = match session {
        Some(session) => load_project_user(&session).await,
        None => Err(HttpError::with_message(401, "Missing user context.")),
    };
    match loaded {
        Ok(user) => {
            req.extensions_mut().insert(user);
            Ok(next.call(req).await?.map_into_left_body())
        }
        Err(error) => Ok(req.error_response(error).map_into_right_body()),
    }
}

impl FromRequest for ProjectUser {
    type Error = HttpError;
    type Future = Ready<Result<Self, HttpError>>;

    fn from_request(req: &HttpRequest, _payload: &mut Payload) -> Self::Future {
        ready(
            req.extensions()
                .get::<Self>()
                .cloned()
                .ok_or_else(|| HttpError::with_message(401, "Missing user context.")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_profile_fields_defensively() {
        let me = json!({
            "first_name": " Marie ", "last_name": "Durand",
            "groups": [{"id": 1, "name": " Urbanisme "}, {"id": "2", "name": "B"}, {"id": 0, "name": "C"},
                       {"id": 1.5, "name": "D"}, {"name": "E"}, {"id": 3, "name": "  "}, "x", {"id": true, "name": "F"}],
        });
        let profile = to_profile(me.as_object().unwrap(), 7);
        assert_eq!(profile.name, "Marie Durand");
        assert_eq!(profile.group_ids, [1, 2, 1]);
        let anonymous = to_profile(&Map::new(), 7);
        assert_eq!(anonymous.name, "Utilisateur 7");
        assert!(anonymous.group_ids.is_empty());
        assert_eq!(
            core_role_names(json!({"role": "Admin"}).as_object().unwrap()),
            ["Admin"]
        );
        assert_eq!(
            core_role_names(
                json!({"role": "Admin", "roles": ["User", 3]})
                    .as_object()
                    .unwrap()
            ),
            ["User"]
        );
    }
}
