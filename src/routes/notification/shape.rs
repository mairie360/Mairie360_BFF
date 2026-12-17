//! The notifications of the business API turned into the bell's: a French sentence and the page of the single front
//! that opens the exact object (the same links as the e-mails of the API, `notification::model::link_path`).

use serde_json::{json, Map, Value};

/// Largest integer a JavaScript client reads exactly.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// The types of the contract. A type the API adds later is left out of the list until the BFF knows it.
pub const TYPES: [&str; 5] = [
    "mention",
    "task_assigned",
    "event_invited",
    "training_reminder",
    "login_alert",
];

/// A positive safe integer of `object`.
fn id(object: &Map<String, Value>, key: &str) -> Option<u64> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .filter(|id| (1..=MAX_SAFE_INTEGER).contains(id))
}

/// The trimmed text of `object`, `None` when absent or blank.
fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// `YYYY-MM-DD`, so that a date is never copied into a link unchecked.
fn is_civil_date(date: &str) -> bool {
    date.len() == 10
        && date.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The page of the single front that opens what `target` points to, `None` when it names nothing the front opens.
#[must_use]
pub fn href(target: &Map<String, Value>) -> Option<String> {
    match text(target, "kind")? {
        "message" => Some(format!(
            "/messagerie?conversation={}&message={}",
            id(target, "chat_id")?,
            id(target, "id")?
        )),
        "task" => Some(format!(
            "/projets?project={}&task={}",
            id(target, "project_id")?,
            id(target, "id")?
        )),
        "event" => {
            let date = text(target, "date").filter(|date| is_civil_date(date))?;
            Some(format!(
                "/calendrier?date={date}&event={}",
                id(target, "id")?
            ))
        }
        "course" => Some(format!("/e-learning?course={}", id(target, "id")?)),
        "session" => Some("/parametres?tab=sessions".to_owned()),
        _ => None,
    }
}

/// The sentence of the bell, in French like the interface.
#[must_use]
pub fn label(kind: &str, actor: Option<&str>, target: &Map<String, Value>) -> String {
    let who = actor.unwrap_or("Quelqu’un");
    let quoted = text(target, "title").map_or_else(String::new, |title| format!(" « {title} »"));
    match kind {
        "mention" if quoted.is_empty() => format!("{who} vous a mentionné dans une conversation"),
        "mention" => format!("{who} vous a mentionné dans{quoted}"),
        "task_assigned" => format!("{who} vous a assigné la tâche{quoted}"),
        "event_invited" => format!("{who} vous a invité à l’événement{quoted}"),
        "training_reminder" => format!("Rappel : la formation obligatoire{quoted} vous attend"),
        _ if text(target, "level") == Some("certain") => {
            "Une de vos sessions a été utilisée depuis un autre appareil".to_owned()
        }
        _ => "Activité inhabituelle sur votre compte".to_owned(),
    }
}

/// One notification of the API as the bell shows it, `None` when it is out of contract or of an unknown type.
#[must_use]
pub fn notification(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let id = id(object, "id")?;
    let kind = object.get("type").and_then(Value::as_str)?;
    if !TYPES.contains(&kind) {
        return None;
    }
    let target = object.get("target").and_then(Value::as_object)?;
    let created_at = object.get("created_at").and_then(Value::as_str)?;
    let actor = match object.get("actor") {
        None | Some(Value::Null) => None,
        Some(Value::Object(actor)) => {
            let actor_id = self::id(actor, "id")?;
            let name = format!(
                "{} {}",
                text(actor, "first_name").unwrap_or(""),
                text(actor, "last_name").unwrap_or("")
            )
            .trim()
            .to_owned();
            Some((actor_id, name))
        }
        Some(_) => return None,
    };
    let actor_name = actor
        .as_ref()
        .map(|(_, name)| name.as_str())
        .filter(|name| !name.is_empty());
    Some(json!({
        "id": id,
        "type": kind,
        "label": label(kind, actor_name, target),
        "href": href(target),
        "actor": actor.as_ref().map(|(actor_id, name)| json!({ "id": actor_id, "name": name })),
        "createdAt": created_at,
    }))
}

/// A page of the API: `{ items, nextBefore }`, the notifications of an unknown type left out.
#[must_use]
pub fn page(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let items = object.get("items")?.as_array()?;
    let next_before = match object.get("next_before") {
        None | Some(Value::Null) => Value::Null,
        Some(next) => json!(next
            .as_u64()
            .filter(|next| (1..=MAX_SAFE_INTEGER).contains(next))?),
    };
    let mut kept = Vec::with_capacity(items.len());
    for item in items {
        let known = item
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| TYPES.contains(&kind));
        if known {
            // A notification of a known type out of contract makes the whole answer invalid.
            kept.push(notification(item)?);
        }
    }
    Some(json!({ "items": kept, "nextBefore": next_before }))
}

/// `{ unread_count }` of the API, as `{ unreadCount }`.
#[must_use]
pub fn unread_count(value: &Value) -> Option<Value> {
    let count = value.get("unread_count")?.as_u64()?;
    Some(json!({ "unreadCount": count }))
}

/// One text frame of the API's stream turned into the BFF's, or `None` to drop it.
#[must_use]
pub fn translate_frame(frame: &str) -> Option<String> {
    let signal: Value = serde_json::from_str(frame).ok()?;
    let kind = signal.get("type")?.as_str()?;
    let unread_count = signal.get("unread_count")?.as_u64()?;
    let event = match kind {
        "NOTIFICATION" => json!({
            "type": kind,
            "notification": notification(signal.get("notification")?)?,
            "unreadCount": unread_count,
        }),
        "UNREAD_COUNT" => json!({ "type": kind, "unreadCount": unread_count }),
        _ => return None,
    };
    Some(event.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn every_kind_links_to_its_exact_object() {
        let cases = [
            (
                json!({ "kind": "message", "id": 118, "chat_id": 5 }),
                Some("/messagerie?conversation=5&message=118"),
            ),
            (
                json!({ "kind": "task", "id": 9, "project_id": 3 }),
                Some("/projets?project=3&task=9"),
            ),
            (
                json!({ "kind": "event", "id": 7, "date": "2026-12-18" }),
                Some("/calendrier?date=2026-12-18&event=7"),
            ),
            (
                json!({ "kind": "course", "id": 11 }),
                Some("/e-learning?course=11"),
            ),
            (
                json!({ "kind": "session", "alert_id": 4, "level": "certain" }),
                Some("/parametres?tab=sessions"),
            ),
            (
                json!({ "kind": "event", "id": 7, "date": "18/12/2026" }),
                None,
            ),
            (json!({ "kind": "task", "id": 9 }), None),
            (json!({ "kind": "message", "id": -1, "chat_id": 5 }), None),
            (json!({ "kind": "poll", "id": 1 }), None),
        ];
        for (value, expected) in cases {
            assert_eq!(href(&target(value.clone())).as_deref(), expected, "{value}");
        }
    }

    #[test]
    fn every_type_has_its_sentence() {
        let titled = target(json!({ "title": " Réunion " }));
        let untitled = target(json!({}));
        assert_eq!(
            label("mention", Some("Omar Agent"), &titled),
            "Omar Agent vous a mentionné dans « Réunion »"
        );
        assert_eq!(
            label("mention", None, &untitled),
            "Quelqu’un vous a mentionné dans une conversation"
        );
        assert_eq!(
            label("task_assigned", Some("Omar"), &titled),
            "Omar vous a assigné la tâche « Réunion »"
        );
        assert_eq!(
            label("event_invited", Some("Omar"), &titled),
            "Omar vous a invité à l’événement « Réunion »"
        );
        assert_eq!(
            label("training_reminder", Some("Omar"), &titled),
            "Rappel : la formation obligatoire « Réunion » vous attend"
        );
        assert_eq!(
            label("login_alert", None, &target(json!({ "level": "possible" }))),
            "Activité inhabituelle sur votre compte"
        );
        assert_eq!(
            label("login_alert", None, &target(json!({ "level": "certain" }))),
            "Une de vos sessions a été utilisée depuis un autre appareil"
        );
    }

    #[test]
    fn a_notification_of_the_api_becomes_the_bells() {
        let api = json!({
            "id": 128, "type": "task_assigned",
            "actor": { "id": 7, "first_name": "Marie", "last_name": "Dupont" },
            "target": { "kind": "task", "id": 9, "project_id": 3, "title": "Préparer le conseil" },
            "created_at": "2026-12-17T09:30:00.123456+00:00"
        });
        assert_eq!(
            notification(&api),
            Some(json!({
                "id": 128, "type": "task_assigned",
                "label": "Marie Dupont vous a assigné la tâche « Préparer le conseil »",
                "href": "/projets?project=3&task=9",
                "actor": { "id": 7, "name": "Marie Dupont" },
                "createdAt": "2026-12-17T09:30:00.123456+00:00"
            }))
        );
        let mut unknown = api.clone();
        unknown["type"] = json!("poll_opened");
        assert_eq!(notification(&unknown), None);
        let mut broken = api;
        broken["actor"] = json!("Marie");
        assert_eq!(notification(&broken), None);
    }

    #[test]
    fn a_page_leaves_the_unknown_types_out_and_refuses_a_broken_one() {
        let known = json!({ "id": 2, "type": "login_alert", "actor": null, "target": { "kind": "session", "level": "possible" }, "created_at": "t" });
        let unknown = json!({ "id": 3, "type": "poll_opened", "actor": null, "target": {}, "created_at": "t" });
        let read = page(&json!({ "items": [known, unknown], "next_before": 2 })).unwrap();
        assert_eq!(read["items"].as_array().unwrap().len(), 1);
        assert_eq!(read["items"][0]["actor"], Value::Null);
        assert_eq!(read["nextBefore"], json!(2));
        assert_eq!(
            page(&json!({ "items": [{ "id": 4, "type": "mention" }], "next_before": null })),
            None
        );
        assert_eq!(page(&json!({ "items": [], "next_before": 0 })), None);
    }

    #[test]
    fn translates_the_frames_of_the_stream_and_drops_the_rest() {
        let frame = json!({
            "type": "NOTIFICATION", "unread_count": 4,
            "notification": { "id": 5, "type": "mention", "actor": null, "target": { "kind": "message", "id": 118, "chat_id": 5 }, "created_at": "t" }
        });
        let translated: Value =
            serde_json::from_str(&translate_frame(&frame.to_string()).unwrap()).unwrap();
        assert_eq!(translated["type"], json!("NOTIFICATION"));
        assert_eq!(translated["unreadCount"], json!(4));
        assert_eq!(
            translated["notification"]["href"],
            json!("/messagerie?conversation=5&message=118")
        );
        assert_eq!(
            translate_frame(r#"{"type":"UNREAD_COUNT","unread_count":0}"#).as_deref(),
            Some(r#"{"type":"UNREAD_COUNT","unreadCount":0}"#)
        );
        assert_eq!(
            translate_frame(r#"{"type":"TYPING","unread_count":0}"#),
            None
        );
        assert_eq!(translate_frame(r#"{"type":"UNREAD_COUNT"}"#), None);
        assert_eq!(translate_frame("not json"), None);
    }
}
