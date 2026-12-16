use serde_json::{Value, json};
use wordcraft_engine::mention::{Mention, MentionKind};
use wordcraft_ui_egui::mention::{MentionIn, MentionOut};

use super::{build, parse, wants};

fn p(v: Value) -> Option<MentionIn> {
    parse(&v.to_string())
}

#[test]
fn the_host_message_says_mentions_and_the_comment_to_show() {
    assert!(wants("wordcraft:host") && wants("wordcraft:mention-send-result") && !wants("wordcraft:open"));
    assert_eq!(p(json!({"type": "wordcraft:host", "mentions": true})), Some(MentionIn::Host { mentions: Some(true), focus_comment: None }));
    assert_eq!(
        p(json!({"type": "wordcraft:host", "saves": true, "focusComment": "c:2000ABCD"})),
        Some(MentionIn::Host { mentions: None, focus_comment: Some("c:2000ABCD".into()) })
    );
    assert_eq!(p(json!({"type": "wordcraft:host", "saves": true})), None, "nothing about mentions");
    assert_eq!(p(json!({"type": "wordcraft:host", "focusComment": "x".repeat(513)})), None, "an anchor over the cap");
}

#[test]
fn search_rows_are_checked_and_capped() {
    let row = |i: usize| {
        let access = i.is_multiple_of(2);
        json!({"kind": "user", "id": format!("u{i}"), "label": format!("User {i}"), "detail": "Nextcloud user", "access": access})
    };
    let mut people: Vec<Value> = (0..12).map(row).collect();
    people.insert(0, json!({"kind": "robot", "id": "x", "label": "X"}));
    people.insert(1, json!({"kind": "email", "id": "not an address", "label": "?"}));
    let Some(MentionIn::SearchResult { id, people }) = p(json!({"type": "wordcraft:mention-search-result", "id": "mn-1-2", "people": people})) else {
        panic!("parsed")
    };
    assert_eq!(id, "mn-1-2");
    assert_eq!(people.len(), wordcraft_ui_egui::mention::MAX_ROWS, "bad rows dropped, the rest capped");
    assert!(!people[1].access);
    assert_eq!(p(json!({"type": "wordcraft:mention-search-result", "id": "bad id!", "people": []})), None);
}

#[test]
fn access_unknown_to_the_caller_shows_no_hint() {
    // craft_office sends `access: null` to a caller who may not share the file: unknown, so no "can't open" hint.
    let rows = json!([
        {"kind": "user", "id": "ann", "label": "Ann", "detail": "Nextcloud user", "access": null},
        {"kind": "user", "id": "cy", "label": "Cy", "detail": "Nextcloud user"},
        {"kind": "user", "id": "bo", "label": "Bo", "detail": "Nextcloud user", "access": false}
    ]);
    let Some(MentionIn::SearchResult { people, .. }) = p(json!({"type": "wordcraft:mention-search-result", "id": "mn-9", "people": rows})) else {
        panic!("parsed")
    };
    assert!(people[0].access && people[1].access, "null and missing: no hint");
    assert!(!people[2].access, "false: the hint shows");
}

#[test]
fn send_and_share_answers_read_their_lists() {
    let r = p(json!({"type": "wordcraft:mention-send-result", "id": "a1", "sent": ["ann"],
        "needShare": [{"kind": "email", "id": "Zed@Example.org", "label": "Zed"}], "skipped": [{"id": "bob", "reason": "mail failed!"}]}));
    let Some(MentionIn::SendResult { sent, need_share, skipped, .. }) = r else { panic!("{r:?}") };
    assert_eq!(sent, vec!["ann".to_string()]);
    assert_eq!(need_share, vec![Mention::email("zed@example.org", "Zed")]);
    assert_eq!(skipped[0].reason, "unavailable", "a reason that is not a code");
    let r = p(
        json!({"type": "wordcraft:mention-share-result", "id": "a2", "shared": [], "sent": [], "failed": [{"id": "zed@example.org", "reason": "mail_share_off"}]}),
    );
    let Some(MentionIn::ShareResult { failed, .. }) = r else { panic!("{r:?}") };
    assert_eq!(failed[0].reason, "mail_share_off");
    assert_eq!(
        p(json!({"type": "wordcraft:mention-share-failed", "id": "a3", "error": "rate_limited"})),
        Some(MentionIn::Failed { id: "a3".into(), error: "rate_limited".into() })
    );
}

#[test]
fn outgoing_messages_have_the_contract_names() {
    let m = Mention { kind: MentionKind::User, id: "ann".into(), label: "Ann".into() };
    let out: Value = serde_json::from_str(&build(&MentionOut::Send {
        id: "mn-1".into(),
        comment_id: "2000ABCD".into(),
        mentions: vec![m],
        excerpt: "@Ann look".into(),
        anchor: "c:2000ABCD".into(),
    }))
    .unwrap();
    assert_eq!(
        out,
        json!({"type": "wordcraft:mention-send", "id": "mn-1", "commentId": "2000ABCD",
        "mentions": [{"kind": "user", "id": "ann", "label": "Ann"}], "excerpt": "@Ann look", "anchor": "c:2000ABCD"})
    );
    let s: Value = serde_json::from_str(&build(&MentionOut::Search { id: "mn-2".into(), q: "an".into() })).unwrap();
    assert_eq!(s, json!({"type": "wordcraft:mention-search", "id": "mn-2", "q": "an"}));
}
