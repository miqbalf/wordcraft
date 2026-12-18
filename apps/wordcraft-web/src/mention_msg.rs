//! The `wordcraft:` mention messages as JSON (MN1): what the page sends is checked field by
//! field and capped, and what the app sends is built as the page reads it. Pure, so it runs
//! natively; `mention` (wasm) does the posting.
//!
//! Also read here: `mentions` and `focusComment` of the page's `wordcraft:host`, which
//! `craft-web-host` reads for its own fields and leaves these alone.

use serde_json::{Value, json};
use wordcraft_ui_egui::mention::wire::{self, code, id};
use wordcraft_ui_egui::mention::{MentionIn, MentionOut};

/// The longest anchor taken from `focusComment` (the page's limit).
const MAX_ANCHOR: usize = 512;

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
            let people = wire::people(v.get("people")?.as_array()?);
            Some(MentionIn::SearchResult { id: id(&v)?, people })
        }
        "mention-search-failed" => Some(MentionIn::SearchFailed { id: id(&v)?, error: code(v.get("error")) }),
        "mention-send-result" => Some(wire::send_result(id(&v)?, &v)),
        "mention-share-result" => Some(wire::share_result(id(&v)?, &v)),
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

#[cfg(test)]
mod tests;
