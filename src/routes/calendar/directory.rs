//! The staff directory of the calendar (identity, roles, groups), read from Core API's `GET /api/v1/user/`, and the
//! access policy built on it: the caller's entry, the people they may assign, the assignees a write may name.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::try_join_all;
use mairie360_bffs_lib::cache::{caller_key, MemoryCache};
use mairie360_bffs_lib::roles::{canonical_role, canonical_roles, has_role, is_admin_role};
use mairie360_bffs_lib::upstream::{call_upstream, with_authorization, CallOptions};
use mairie360_bffs_lib::{HttpError, HttpResult, Session};
use serde::Deserialize;
use serde_json::Value;

/// Longest `ids` / `group_ids` value Core accepts (400 above it).
pub const MAX_IDS_PARAMETER_LENGTH: usize = 255;

/// How long the directory reads every page load repeats are kept, per caller.
pub const DIRECTORY_CACHE_TTL: Duration = Duration::from_secs(30);

/// Most entries of each directory cache.
const DIRECTORY_CACHE_ENTRIES: usize = 1000;

/// What every upstream call of a route needs: the caller's session (forwarded) and verified id, and the upstream 4xx
/// the route declares (relayed as is; anything else becomes a 502).
#[derive(Debug, Clone)]
pub struct CallContext {
    pub authorization: String,
    pub user_id: i64,
    pub declared: &'static [u16],
}

impl CallContext {
    #[must_use]
    pub fn new(session: &Session, declared: &'static [u16]) -> Self {
        Self {
            authorization: session.authorization(),
            user_id: session.user_id,
            declared,
        }
    }
}

/// A staff member of the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUser {
    pub id: i64,
    pub first_name: String,
    pub last_name: String,
    pub email: String,
    pub roles: Vec<String>,
    pub group_ids: Vec<i64>,
}

#[derive(Deserialize)]
struct CoreDirectoryUser {
    id: i64,
    first_name: String,
    last_name: String,
    email: String,
    /// The deprecated list of roles: the one the Express BFF read.
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    group_ids: Vec<i64>,
}

#[derive(Deserialize)]
struct CoreDirectory {
    users: Vec<CoreDirectoryUser>,
}

impl From<CoreDirectoryUser> for DirectoryUser {
    fn from(user: CoreDirectoryUser) -> Self {
        Self {
            id: user.id,
            first_name: user.first_name,
            last_name: user.last_name,
            email: user.email,
            roles: user.roles,
            group_ids: user.group_ids,
        }
    }
}

/// `ids` as comma-separated lists of at most `max_length` characters each, in order, without duplicates.
#[must_use]
pub fn id_batches(ids: &[i64], max_length: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut batches = Vec::new();
    let mut current = String::new();
    for id in ids.iter().filter(|id| seen.insert(**id)) {
        let next = if current.is_empty() {
            id.to_string()
        } else {
            format!("{current},{id}")
        };
        if next.len() > max_length && !current.is_empty() {
            batches.push(std::mem::replace(&mut current, id.to_string()));
        } else {
            current = next;
        }
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

fn joined(ids: &[i64]) -> String {
    ids.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Non-archived staff members, optionally restricted to some groups (`group_ids`, ignored when empty) or ids (`ids`;
/// an empty list answers nothing without a call). Many ids are read in several calls run together, since Core caps
/// `ids` at [`MAX_IDS_PARAMETER_LENGTH`] characters.
///
/// # Errors
/// The mapped failure of a Core call.
pub async fn list_directory_users(
    group_ids: Option<&[i64]>,
    ids: Option<&[i64]>,
    context: &CallContext,
) -> HttpResult<Vec<DirectoryUser>> {
    if ids.is_some_and(<[i64]>::is_empty) {
        return Ok(Vec::new());
    }
    let groups = group_ids
        .filter(|groups| !groups.is_empty())
        .map(|groups| format!("group_ids={}", joined(groups)));
    let queries: Vec<String> = match ids {
        Some(ids) => id_batches(ids, MAX_IDS_PARAMETER_LENGTH)
            .into_iter()
            .map(|batch| match &groups {
                Some(groups) => format!("?{groups}&ids={batch}"),
                None => format!("?ids={batch}"),
            })
            .collect(),
        None => vec![groups
            .map(|groups| format!("?{groups}"))
            .unwrap_or_default()],
    };
    let core = with_authorization("CORE_API", context.authorization.clone());
    let answers = try_join_all(queries.iter().map(|query| {
        let path = format!("/api/v1/user/{query}");
        let core = &core;
        call_upstream(
            "CORE_API",
            CallOptions::declared(context.declared).with_retry(),
            move || core.get(&path).send_json::<CoreDirectory>(),
        )
    }))
    .await?;
    Ok(answers
        .into_iter()
        .flat_map(|answer| answer.users.into_iter().map(DirectoryUser::from))
        .collect())
}

/// True when one of the user's roles is one of `roles` (the lib's role rule: case, accents, `role_` prefix).
#[must_use]
pub fn has_calendar_role(user: &DirectoryUser, roles: &[&str]) -> bool {
    has_role(&user.roles, roles)
}

/// The highest Core role of the user (Admin to Guest), else their first role, else `Guest`.
#[must_use]
pub fn primary_calendar_role(user: &DirectoryUser) -> String {
    canonical_roles(&user.roles)
        .first()
        .map(|role| (*role).to_owned())
        .or_else(|| user.roles.first().cloned())
        .unwrap_or_else(|| "Guest".to_owned())
}

/// Who the user may assign: everybody (administrators and mayors), the members of their groups, or only themselves.
#[must_use]
pub fn calendar_assignee_scope(user: &DirectoryUser) -> &'static str {
    if user
        .roles
        .iter()
        .any(|role| is_admin_role(role) || canonical_role(role) == Some("Maire"))
    {
        "all"
    } else if user.group_ids.is_empty() {
        "self"
    } else {
        "groups"
    }
}

static CURRENT_USER_CACHE: LazyLock<MemoryCache<DirectoryUser, HttpError>> =
    LazyLock::new(|| MemoryCache::new(DIRECTORY_CACHE_TTL, DIRECTORY_CACHE_ENTRIES));
/// Keyed by scope (`all`, or the caller's role and set of groups), not by caller: every administrator shares one list,
/// and the callers of the same role and groups another. Core's directory does not depend on the caller beyond its
/// Guest restriction (`DIRECTORY_GUEST_ACCESS`), which the role in the key keeps. The list is shared too, so a hit
/// clones a pointer, not the directory.
static ASSIGNABLE_CACHE: LazyLock<MemoryCache<Arc<Vec<DirectoryUser>>, HttpError>> =
    LazyLock::new(|| MemoryCache::new(DIRECTORY_CACHE_TTL, DIRECTORY_CACHE_ENTRIES));

/// Drops every cached directory read: called after each write of the calendar (and between tests).
pub fn clear_directory_cache() {
    CURRENT_USER_CACHE.clear();
    ASSIGNABLE_CACHE.clear();
}

/// The caller's directory entry, cached per caller unless `fresh` (writes authorize with fresh data).
///
/// # Errors
/// 401 `Unknown user.` when the directory does not know the caller; a failed Core call.
pub async fn current_calendar_user(
    context: &CallContext,
    fresh: bool,
) -> HttpResult<DirectoryUser> {
    let owned = context.clone();
    let load = move || async move {
        list_directory_users(None, Some(&[owned.user_id]), &owned)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| HttpError::with_message(401, "Unknown user."))
    };
    if fresh {
        return load().await;
    }
    CURRENT_USER_CACHE
        .get_or_load(&caller_key(context.user_id, &["me"]), load)
        .await
}

/// The cache key of an assignable list: the scope, and for `groups` the caller's role and sorted set of groups (the
/// order and the repeats of the caller's groups do not change who they may assign; the role keeps a Guest, whom Core
/// may refuse the directory, from reading a list loaded for an agent).
#[must_use]
pub fn assignable_cache_key(scope: &str, role: &str, group_ids: &[i64]) -> String {
    if scope == "groups" {
        let mut groups = group_ids.to_vec();
        groups.sort_unstable();
        groups.dedup();
        format!("assignable:groups:{role}:{}", joined(&groups))
    } else {
        format!("assignable:{scope}")
    }
}

/// The people `user` may assign, cached per scope (see `ASSIGNABLE_CACHE`) unless `fresh`.
///
/// # Errors
/// A failed Core call.
pub async fn list_assignable_calendar_users(
    user: &DirectoryUser,
    context: &CallContext,
    fresh: bool,
) -> HttpResult<Arc<Vec<DirectoryUser>>> {
    let scope = calendar_assignee_scope(user);
    if scope == "self" {
        return Ok(Arc::new(vec![user.clone()]));
    }
    let groups = (scope == "groups").then(|| user.group_ids.clone());
    let load = |context: &CallContext| {
        let (owned, groups) = (context.clone(), groups.clone());
        move || async move {
            list_directory_users(groups.as_deref(), None, &owned)
                .await
                .map(Arc::new)
        }
    };
    if fresh {
        return load(context)().await;
    }
    let key = assignable_cache_key(scope, &primary_calendar_role(user), &user.group_ids);
    match ASSIGNABLE_CACHE.get_or_load(&key, load(context)).await {
        Ok(list) => Ok(list),
        // Concurrent callers share one load, made with the session of whoever started it: when it fails (that
        // session revoked, say), the others ask again with their own instead of answering its error.
        Err(_) => load(context)().await,
    }
}

/// The user id of an assignee id (`user-<n>` or `<n>`): `None` when malformed, `Some(None)` for a positive id too large
/// to be anybody's.
fn parse_user_assignee_id(value: &Value) -> Option<Option<i64>> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(id), _) => id.to_string(),
            (None, Some(float)) if float.fract() == 0.0 && float.abs() < 1e21 => {
                format!("{float:.0}")
            }
            _ => return None,
        },
        _ => return None,
    };
    let digits = text.strip_prefix("user-").unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.bytes().all(|b| b == b'0') {
        return None;
    }
    Some(digits.parse::<i64>().ok())
}

/// The members a write may set: the caller first, then the requested people, each inside the caller's assignment scope
/// (read fresh, before any write), without duplicates.
///
/// # Errors
/// 400 `An assignee has an invalid id.`, 403 `This person is outside your assignment scope.`, a failed Core call.
pub async fn resolve_authorized_assignee_ids(
    user: &DirectoryUser,
    requested: &[Value],
    context: &CallContext,
) -> HttpResult<Vec<i64>> {
    let assignable: HashSet<i64> = list_assignable_calendar_users(user, context, true)
        .await?
        .iter()
        .map(|user| user.id)
        .collect();
    let parsed: Option<Vec<Option<i64>>> = requested.iter().map(parse_user_assignee_id).collect();
    let Some(parsed) = parsed else {
        return Err(HttpError::bad_request("An assignee has an invalid id."));
    };
    if parsed
        .iter()
        .any(|id| !id.is_some_and(|id| assignable.contains(&id)))
    {
        return Err(HttpError::forbidden(
            "This person is outside your assignment scope.",
        ));
    }
    let mut seen = HashSet::new();
    Ok(std::iter::once(user.id)
        .chain(parsed.into_iter().flatten())
        .filter(|id| seen.insert(*id))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(roles: &[&str], group_ids: &[i64]) -> DirectoryUser {
        DirectoryUser {
            id: 1,
            first_name: String::new(),
            last_name: String::new(),
            email: String::new(),
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            group_ids: group_ids.to_vec(),
        }
    }

    #[test]
    fn mair_1334_the_assignable_list_is_keyed_by_scope_never_by_caller() {
        assert_eq!(
            assignable_cache_key("all", "Admin", &[3, 1]),
            "assignable:all"
        );
        assert_eq!(assignable_cache_key("all", "Maire", &[]), "assignable:all");
        assert_eq!(
            assignable_cache_key("groups", "User", &[3, 1, 3]),
            assignable_cache_key("groups", "User", &[1, 3])
        );
        assert_eq!(
            assignable_cache_key("groups", "User", &[1, 3]),
            "assignable:groups:User:1,3"
        );
        assert_ne!(
            assignable_cache_key("groups", "User", &[1]),
            assignable_cache_key("groups", "User", &[1, 3])
        );
        assert_ne!(
            assignable_cache_key("groups", "Guest", &[1]),
            assignable_cache_key("groups", "User", &[1])
        );
    }

    #[test]
    fn mair_1203_keeps_every_batch_within_the_length_core_accepts() {
        let ids: Vec<i64> = (0..200).map(|index| 300_001 + index).collect();
        let mut repeated = ids.clone();
        repeated.push(ids[0]);
        let batches = id_batches(&repeated, MAX_IDS_PARAMETER_LENGTH);
        assert!(batches.len() > 1);
        assert!(batches
            .iter()
            .all(|batch| batch.len() <= MAX_IDS_PARAMETER_LENGTH));
        let back: Vec<i64> = batches
            .join(",")
            .split(',')
            .map(|id| id.parse().unwrap())
            .collect();
        assert_eq!(back, ids);
        assert_eq!(id_batches(&[3, 1, 2], MAX_IDS_PARAMETER_LENGTH), ["3,1,2"]);
        assert!(id_batches(&[], MAX_IDS_PARAMETER_LENGTH).is_empty());
    }

    #[test]
    fn mair_689_recognises_roles_like_every_other_module() {
        for (role, scope) in [
            ("Admin", "all"),
            ("Administrateur", "groups"),
            ("ROLE_ADMIN", "groups"),
            (" role-admin ", "groups"),
            ("Maire", "all"),
            ("Mayor", "all"),
            ("ROLE_MAIRE", "all"),
            ("Responsable", "groups"),
            ("ROLE_RESPONSABLE", "groups"),
            ("Stagiaire", "groups"),
            ("Super Admin", "groups"),
        ] {
            assert_eq!(
                calendar_assignee_scope(&user(&[role], &[3])),
                scope,
                "{role}"
            );
        }
        for (roles, primary) in [
            (vec!["Admin", "User"], "Admin"),
            (vec!["ROLE_ADMIN", "User"], "User"),
            (vec!["Utilisateur", "ROLE_RESPONSABLE"], "Responsable"),
            (vec!["Mayor", "Guest"], "Maire"),
            (vec!["Stagiaire"], "Stagiaire"),
            (vec![], "Guest"),
        ] {
            assert_eq!(primary_calendar_role(&user(&roles, &[])), primary);
        }
    }

    #[test]
    fn mair_537_roles_and_assignee_scope() {
        assert!(has_calendar_role(
            &user(&["  RESPONSABLE "], &[]),
            &["Responsable"]
        ));
        assert!(has_calendar_role(&user(&["Élève"], &[]), &["eleve"]));
        assert!(!has_calendar_role(
            &user(&["User"], &[]),
            &["Admin", "Maire"]
        ));
        assert_eq!(
            primary_calendar_role(&user(&["User", "Maire", "Guest"], &[])),
            "Maire"
        );
        for (role, groups, scope) in [
            ("Admin", vec![], "all"),
            ("Maire", vec![], "all"),
            ("Maire", vec![3], "all"),
            ("Responsable", vec![3], "groups"),
            ("User", vec![3, 4], "groups"),
            ("User", vec![], "self"),
            ("Guest", vec![], "self"),
        ] {
            assert_eq!(calendar_assignee_scope(&user(&[role], &groups)), scope);
        }
    }

    #[test]
    fn parses_assignee_ids() {
        for (value, expected) in [
            (json!("user-3"), Some(Some(3))),
            (json!("3"), Some(Some(3))),
            (json!("user-03"), Some(Some(3))),
            (json!(4), Some(Some(4))),
            (json!(4.0), Some(Some(4))),
            (json!("99999999999999999999"), Some(None)),
            (json!("user-0"), None),
            (json!("group-1"), None),
            (json!("1 AND 1=2"), None),
            (json!("x-1"), None),
            (json!("user-1 "), None),
            (json!("01x1"), None),
            (json!(-3), None),
            (json!(1.5), None),
            (json!(""), None),
        ] {
            assert_eq!(parse_user_assignee_id(&value), expected, "{value}");
        }
    }
}
