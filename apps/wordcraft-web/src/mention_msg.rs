//! The `wordcraft:` mention messages as JSON (MN1): what the page sends is checked field by
//! field and capped, and what the app sends is built as the page reads it. Pure, so it runs
//! natively; `mention` (wasm) does the posting.
//!
//! Also read here: `mentions` and `focusComment` of the page's `wordcraft:host`, which
//! `craft-web-host` reads for its own fields and leaves these alone.

use serde_json::{Value, json};
use wordcraft_engine::mention::{Mention, MentionKind};
use wordcraft_ui_egui::mention::{MAX_ROWS, MentionIn, MentionOut, Person, Skip};

/// The longest anchor taken from `focusComment` (the page's limit).
const MAX_ANCHOR: usize = 512;
/// The longest error or reason code kept.
const MAX_CODE: usize = 64;
/// The longest row detail kept, in characters.
const MAX_DETAIL: usize = 254;
/// The most entries read from any list in an answer.
const MAX_LIST: usize = 50;

/// Whether `kind` (a message's `type`) is one this module reads; the listener checks it before
/// it serialises anything.
pub fn wants(kind: &str) -> bool {
    matches!(
        kind.strip_prefix("wordcraft:"),
        Some(
            "host"
                | "mention-search-result"
                | "mention-search-failed"
                | "mention-send-result"
                | "mention-send-failed"
                | "mention-share-result"
                | "mention-share-failed"
        )
    )
}

/// One message from the page, or `None` when it is not a usable mention message.
pub fn parse(json: &str) -> Option<MentionIn> {
    let v: Value = serde_json::from_str(json).ok()?;
    let kind = v.get("type")?.as_str()?.strip_prefix("wordcraft:")?;
    match kind {
        "host" => {
            let mentions = v.get("mentions").and_then(Value::as_bool);
            let focus_comment = v
                .get("focusComment")
                .and_then(Value::as_str)
                .filter(|a| !a.is_empty() && a.len() <= MAX_ANCHOR && !a.contains(char::is_control))
                .map(str::to_string);
            (mentions.is_some() || focus_comment.is_some()).then_some(MentionIn::Host { mentions, focus_comment })
        }
        "mention-search-result" => {
            let people = v.get("people")?.as_array()?.iter().filter_map(person).take(MAX_ROWS).collect();
            Some(MentionIn::SearchResult { id: id(&v)?, people })
        }
        "mention-search-failed" => Some(MentionIn::SearchFailed { id: id(&v)?, error: code(v.get("error")) }),
        "mention-send-result" => Some(MentionIn::SendResult {
            id: id(&v)?,
            sent: strings(v.get("sent")),
            need_share: v
                .get("needShare")
                .and_then(Value::as_array)
                .map(|l| l.iter().take(MAX_LIST).filter_map(mention).collect())
                .unwrap_or_default(),
            skipped: skips(v.get("skipped")),
        }),
        "mention-share-result" => Some(MentionIn::ShareResult {
            id: id(&v)?,
            shared: strings(v.get("shared")),
            sent: strings(v.get("sent")),
            failed: skips(v.get("failed")),
        }),
        "mention-send-failed" | "mention-share-failed" => Some(MentionIn::Failed { id: id(&v)?, error: code(v.get("error")) }),
        _ => None,
    }
}

/// A message to the page as JSON.
pub fn build(out: &MentionOut) -> String {
    match out {
        MentionOut::Search { id, q } => json!({"type": "wordcraft:mention-search", "id": id, "q": q}),
        MentionOut::Send { id, comment_id, mentions, excerpt, anchor } => {
            json!({"type": "wordcraft:mention-send", "id": id, "commentId": comment_id, "mentions": mentions, "excerpt": excerpt, "anchor": anchor})
        }
        MentionOut::Share { id, comment_id, mentions, excerpt, anchor } => {
            json!({"type": "wordcraft:mention-share", "id": id, "commentId": comment_id, "mentions": mentions, "excerpt": excerpt, "anchor": anchor})
        }
    }
    .to_string()
}

fn id(v: &Value) -> Option<String> {
    let id = v.get("id")?.as_str()?;
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).then(|| id.to_string())
}

/// An error or reason code: a short word of `[a-z0-9_]`, anything else "unavailable".
fn code(v: Option<&Value>) -> String {
    match v.and_then(Value::as_str) {
        Some(c) if !c.is_empty() && c.len() <= MAX_CODE && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => c.to_string(),
        _ => "unavailable".to_string(),
    }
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

#[cfg(test)]
mod tests;
