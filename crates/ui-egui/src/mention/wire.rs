//! craft_office's mention answers as JSON, shared by both hosts: the web page bridge
//! (`wordcraft-web`'s `mention_msg`, whose `mention-*-result` messages carry the route's 200
//! body) and the desktop app's own HTTP client (`apps/wordcraft`'s `mention_net`), so the two
//! never read the routes' contract differently. Every field is checked and capped. Pure, so it
//! runs natively.

use serde_json::Value;
use wordcraft_engine::mention::{Mention, MentionKind};

use super::{MAX_ROWS, MentionIn, Person, Skip};

/// The longest error or reason code kept.
const MAX_CODE: usize = 64;
/// The longest row detail kept, in characters.
const MAX_DETAIL: usize = 254;
/// The most entries read from any list in an answer.
const MAX_LIST: usize = 50;

/// The code every failure the app does not know becomes.
pub const UNAVAILABLE: &str = "unavailable";

/// A request id: `[A-Za-z0-9_-]{1,64}` (the page answers no other).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The `id` field, if it is a valid id.
pub fn id(v: &Value) -> Option<String> {
    v.get("id")?.as_str().filter(|id| valid_id(id)).map(str::to_string)
}

/// An error or reason code: a short word of `[A-Za-z0-9_]`, anything else "unavailable".
pub fn code(v: Option<&Value>) -> String {
    match v.and_then(Value::as_str) {
        Some(c) if !c.is_empty() && c.len() <= MAX_CODE && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => c.to_string(),
        _ => UNAVAILABLE.to_string(),
    }
}

/// The search rows of a `people` list: malformed rows dropped, at most [`MAX_ROWS`].
pub fn people<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Vec<Person> {
    rows.into_iter().filter_map(person).take(MAX_ROWS).collect()
}

/// A notify answer's fields (`sent`, `needShare`, `skipped`) as the result for request `id`.
pub fn send_result(id: String, v: &Value) -> MentionIn {
    MentionIn::SendResult {
        id,
        sent: strings(v.get("sent")),
        need_share: v.get("needShare").and_then(Value::as_array).map(|l| l.iter().take(MAX_LIST).filter_map(mention).collect()).unwrap_or_default(),
        skipped: skips(v.get("skipped")),
    }
}

/// A share answer's fields (`shared`, `sent`, `failed`) as the result for request `id`.
pub fn share_result(id: String, v: &Value) -> MentionIn {
    MentionIn::ShareResult { id, shared: strings(v.get("shared")), sent: strings(v.get("sent")), failed: skips(v.get("failed")) }
}

fn kind(v: &Value) -> Option<MentionKind> {
    match v.get("kind")?.as_str()? {
        "user" => Some(MentionKind::User),
        "email" => Some(MentionKind::Email),
        _ => None,
    }
}

fn mention(v: &Value) -> Option<Mention> {
    Mention { kind: kind(v)?, id: v.get("id")?.as_str()?.to_string(), label: v.get("label").and_then(Value::as_str).unwrap_or("").to_string() }
        .checked()
}

fn person(v: &Value) -> Option<Person> {
    let m = mention(v)?;
    let detail: String = v.get("detail").and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control()).take(MAX_DETAIL).collect();
    // A row that does not say (or says null: the caller may not share the file, so nobody knows) is taken as one
    // the person can open, so no "can't open" hint shows: the page decides on send.
    let access = v.get("access").and_then(Value::as_bool).unwrap_or(true);
    Some(Person { kind: m.kind, id: m.id, label: m.label, detail, access })
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|l| l.iter().take(MAX_LIST).filter_map(|s| s.as_str()).filter(|s| s.len() <= 254).map(str::to_string).collect())
        .unwrap_or_default()
}

fn skips(v: Option<&Value>) -> Vec<Skip> {
    v.and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .take(MAX_LIST)
                .filter_map(|s| Some(Skip { id: s.get("id")?.as_str()?.chars().take(254).collect(), reason: code(s.get("reason")) }))
                .collect()
        })
        .unwrap_or_default()
}
