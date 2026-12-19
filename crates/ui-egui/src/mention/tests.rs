//! The mention pump against a fake page that records what it is sent. `mention_frame_at` takes
//! the time, so no test waits.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;
use wordcraft_engine::Session;
use wordcraft_engine::mention::{Mention, MentionKind, of_comment};

use super::*;
use crate::Services;
use crate::panes::{commit_comment, commit_reply, set_draft as test_set_draft, set_reply as test_set_reply};

type Sent = Rc<RefCell<Vec<MentionOut>>>;

fn app() -> (WordApp, Sent) {
    let sent: Sent = Rc::default();
    let log = sent.clone();
    let host = MentionHost {
        send: Box::new(move |out| {
            log.borrow_mut().push(out.clone());
            Ok(())
        }),
        inbox: MentionInbox::default(),
    };
    let services = Services { mentions: Some(host), ..Services::default() };
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), services);
    app.run("text.insert", json!({"text": "Some text to comment on"})).unwrap();
    tell(&mut app, MentionIn::Host { mentions: Some(true), focus_comment: None });
    frame(&mut app, 0.0);
    (app, sent)
}

fn tell(app: &mut WordApp, m: MentionIn) {
    if let Some(h) = &app.services.mentions {
        h.inbox.borrow_mut().push(m);
    }
}

fn frame(app: &mut WordApp, at: f64) {
    let ctx = egui::Context::default();
    app.mention_frame_at(&ctx, at);
}

fn ann() -> Person {
    Person { kind: MentionKind::User, id: "ann".into(), label: "Ann Lee".into(), detail: "Nextcloud user".into(), access: true }
}

fn zed() -> Person {
    Person {
        kind: MentionKind::Email,
        id: "zed@example.org".into(),
        label: "zed@example.org".into(),
        detail: "zed@example.org".into(),
        access: false,
    }
}

fn searches(sent: &Sent) -> Vec<(String, String)> {
    sent.borrow().iter().filter_map(|o| if let MentionOut::Search { id, q } = o { Some((id.clone(), q.clone())) } else { None }).collect()
}

fn sends(sent: &Sent) -> Vec<(String, Vec<Mention>)> {
    sent.borrow()
        .iter()
        .filter_map(|o| if let MentionOut::Send { id, mentions, .. } = o { Some((id.clone(), mentions.clone())) } else { None })
        .collect()
}

/// Types `text` into comment `id`'s field with the caret at its end, then chooses `person`.
fn pick(app: &mut WordApp, sent: &Sent, field: Field, text: &str, person: Person, at: f64) -> String {
    app.mention_typed(field, text, text.chars().count(), at);
    frame(app, at + SEARCH_DEBOUNCE_MS);
    let (id, _) = searches(sent).pop().expect("a search went out");
    tell(app, MentionIn::SearchResult { id, people: vec![person] });
    frame(app, at + SEARCH_DEBOUNCE_MS + 1.0);
    let (new, _) = app.mention_choose(field, text, 0).expect("chosen");
    new
}

fn new_comment(app: &mut WordApp) -> u32 {
    app.run("review.newComment", json!({"text": ""})).unwrap()["id"].as_u64().unwrap() as u32
}

#[test]
fn an_at_opens_a_token_only_after_a_space_or_at_the_start() {
    assert_eq!(token_at("@an", 3).map(|t| t.query), Some("an".into()));
    assert_eq!(token_at("hi @Ann L", 9).map(|t| t.query), Some("Ann L".into()));
    assert_eq!(token_at("hi (@", 5).map(|t| t.query), Some(String::new()));
    assert_eq!(token_at("bob@ex", 6), None, "an address being typed");
    assert_eq!(token_at("@ann\nx", 6), None, "a new line ends it");
    assert_eq!(token_at("@ ann", 5), None, "a space right after @");
    assert_eq!(token_at(&format!("@{}", "a".repeat(MAX_QUERY_CHARS + 1)), MAX_QUERY_CHARS + 2), None);
    // The caret, not the text's end, decides.
    assert_eq!(token_at("@ann and more", 4).map(|t| (t.at, t.end)), Some((0, 4)));
}

/// An address typed after `@` stays one query to its end, so the page can offer the address
/// (it does only for a whole address); a plain address in the text still opens nothing.
#[test]
fn an_address_after_an_at_is_one_query() {
    let text = "hi @sweeping.speed@gmail.com";
    let caret = text.chars().count();
    assert_eq!(token_at(text, caret).map(|t| (t.at, t.query)), Some((3, "sweeping.speed@gmail.com".into())));
    assert_eq!(token_at("@bob@", 5).map(|t| t.query), Some("bob@".into()), "the list stays open while the domain is typed");
    assert_eq!(token_at("mail bob@x.org", 14), None, "an address without a leading @");
    assert_eq!(token_at("@bob@x@y", 8), None, "two more @ is no address");
    assert_eq!(token_at("@@x", 3), None);
    assert_eq!(token_at("hi\u{a0}@bob@x", 9).map(|t| t.query), Some("bob@x".into()), "after a wide space");
}

/// Typing after `@` asks the page once the keys pause; a stale answer is not shown; Up and
/// Down wrap; choosing replaces `@query` with `@label `.
#[test]
fn the_picker_waits_for_a_pause_and_shows_only_the_latest_answer() {
    let (mut app, sent) = app();
    let f = Field::Edit(1);
    app.mention_typed(f, "@a", 2, 0.0);
    frame(&mut app, 100.0);
    app.mention_typed(f, "@an", 3, 100.0);
    frame(&mut app, 200.0);
    assert!(searches(&sent).is_empty(), "no search while typing");
    frame(&mut app, 100.0 + SEARCH_DEBOUNCE_MS);
    let asked = searches(&sent);
    assert_eq!(asked.iter().map(|(_, q)| q.as_str()).collect::<Vec<_>>(), vec!["an"], "one search, for the last query");
    // The user typed on; the answer to "an" is stale once "ann" is asked.
    app.mention_typed(f, "@ann", 4, 400.0);
    frame(&mut app, 400.0 + SEARCH_DEBOUNCE_MS);
    let newest = searches(&sent).pop().unwrap().0;
    tell(&mut app, MentionIn::SearchResult { id: asked[0].0.clone(), people: vec![zed()] });
    frame(&mut app, 700.0);
    assert!(app.mentions.picker.rows.is_empty(), "the old answer is dropped");
    tell(&mut app, MentionIn::SearchResult { id: newest, people: vec![ann(), zed()] });
    frame(&mut app, 710.0);
    assert!(app.mention_picking(f));
    app.mention_move(-1);
    assert_eq!(app.mentions.picker.selected, 1, "Up from the first row wraps to the last");
    app.mention_move(1);
    let (text, caret) = app.mention_choose(f, "@ann", 0).unwrap();
    assert_eq!(text, "@Ann Lee ");
    assert_eq!(caret, text.chars().count());
    assert!(!app.mention_picking(f), "the list closes");
    app.mention_typed(f, &text, caret, 800.0);
    assert!(app.mentions.picker.token.is_none(), "and does not open again on the name it put in");
}

/// Without `mentions: true` from the page there is no picker and nothing is asked.
#[test]
fn no_picker_unless_the_page_offers_mentions() {
    let (mut app, sent) = app();
    tell(&mut app, MentionIn::Host { mentions: Some(false), focus_comment: None });
    frame(&mut app, 0.0);
    app.mention_typed(Field::Edit(1), "@an", 3, 0.0);
    frame(&mut app, 10_000.0);
    assert!(searches(&sent).is_empty());
    assert!(!app.mention_picking(Field::Edit(1)));
}

/// Solo: the mention goes out once when the comment is written; an edit that adds a second name
/// sends only that name; writing the same text again sends nothing.
#[test]
fn each_person_is_sent_once_per_comment() {
    let (mut app, sent) = app();
    let id = new_comment(&mut app);
    let f = Field::Edit(id);
    let text = pick(&mut app, &sent, f, "@an", ann(), 0.0);
    test_set_draft(&mut app, id, &format!("{text}please look"));
    commit_comment(&mut app, id).unwrap();
    assert_eq!(of_comment(&app.session.doc, id).len(), 1, "the comment records Ann");
    frame(&mut app, 1000.0);
    let first = sends(&sent);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["ann"]);
    let Some(MentionOut::Send { comment_id, anchor, excerpt, .. }) = sent.borrow().iter().find(|o| matches!(o, MentionOut::Send { .. })).cloned()
    else {
        panic!("a send was posted")
    };
    assert_eq!(anchor, wordcraft_engine::mention::anchor(&comment_id), "the anchor names the comment");
    assert!(excerpt.contains("please look"));
    // Another name added in a later edit: only that one.
    let now = app.session.doc.plain_text(wordcraft_doc::StoryRef::Part(app.session.doc.comments[&id].part));
    let text = pick(&mut app, &sent, f, &format!("{now} @zed"), zed(), 2000.0);
    test_set_draft(&mut app, id, &text);
    commit_comment(&mut app, id).unwrap();
    frame(&mut app, 3000.0);
    let all = sends(&sent);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].1.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["zed@example.org"], "Ann is not sent again");
    // A plain edit that keeps both names sends nothing.
    test_set_draft(&mut app, id, &format!("{text} thanks"));
    commit_comment(&mut app, id).unwrap();
    frame(&mut app, 4000.0);
    assert_eq!(sends(&sent).len(), 2);
}

/// A reply's people are sent for the reply, not for the comment it answers.
#[test]
fn a_reply_sends_its_own_mentions() {
    let (mut app, sent) = app();
    let root = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Reply(root), "@an", ann(), 0.0);
    test_set_reply(&mut app, root, &text);
    commit_reply(&mut app, root).unwrap();
    frame(&mut app, 1000.0);
    let reply = *app.session.doc.comments.iter().find(|(_, c)| c.parent == Some(root)).unwrap().0;
    let durable = app.session.doc.comments[&reply].durable_id.clone().unwrap();
    assert!(app.mention_was_sent(&durable, &ann().mention()));
    assert_eq!(sends(&sent).len(), 1);
}

/// `needShare`: the pane asks; Share and mention posts `mention-share` for those people; the
/// answer becomes plain sentences. Cancel drops the question and tells nobody.
#[test]
fn someone_who_cannot_open_the_file_is_asked_about_first() {
    let (mut app, sent) = app();
    let id = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Edit(id), "@ze", zed(), 0.0);
    test_set_draft(&mut app, id, &text);
    commit_comment(&mut app, id).unwrap();
    frame(&mut app, 1000.0);
    let (send_id, mentions) = sends(&sent).pop().unwrap();
    tell(&mut app, MentionIn::SendResult { id: send_id, sent: vec![], need_share: mentions.clone(), skipped: vec![] });
    frame(&mut app, 1100.0);
    assert_eq!(app.mentions.prompts.len(), 1);
    assert!(app.session.view.comments_pane, "the question shows in the Comments pane");
    app.mention_share(0);
    let shares: Vec<_> = sent
        .borrow()
        .iter()
        .filter_map(|o| if let MentionOut::Share { id, mentions, .. } = o { Some((id.clone(), mentions.clone())) } else { None })
        .collect();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].1, mentions);
    app.mention_share(0);
    assert_eq!(sent.borrow().iter().filter(|o| matches!(o, MentionOut::Share { .. })).count(), 1, "a second click while it runs does nothing");
    tell(
        &mut app,
        MentionIn::ShareResult {
            id: shares[0].0.clone(),
            shared: vec!["zed@example.org".into()],
            sent: vec!["zed@example.org".into()],
            failed: vec![],
        },
    );
    frame(&mut app, 1200.0);
    assert!(app.mentions.prompts.is_empty());
    assert!(app.mentions.notes.iter().any(|n| n.contains("zed@example.org")), "{:?}", app.mentions.notes);
    // Cancel on a second comment's question.
    let other = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Edit(other), "@ze", zed(), 2000.0);
    test_set_draft(&mut app, other, &text);
    commit_comment(&mut app, other).unwrap();
    frame(&mut app, 3000.0);
    let (send_id, mentions) = sends(&sent).pop().unwrap();
    tell(&mut app, MentionIn::SendResult { id: send_id, sent: vec![], need_share: mentions, skipped: vec![] });
    frame(&mut app, 3100.0);
    let before = sent.borrow().len();
    app.mention_cancel(0);
    assert!(app.mentions.prompts.is_empty());
    assert_eq!(sent.borrow().len(), before, "Cancel shares nothing");
    assert_eq!(of_comment(&app.session.doc, other).len(), 1, "the comment keeps its text and link");
}

/// `focusComment` opens the Comments pane on that comment once the document has it.
#[test]
fn focus_comment_opens_the_pane_on_it() {
    let (mut app, sent) = app();
    let id = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Edit(id), "@an", ann(), 0.0);
    test_set_draft(&mut app, id, &text);
    commit_comment(&mut app, id).unwrap();
    let durable = app.session.doc.comments[&id].durable_id.clone().unwrap();
    app.run("view.commentsPane", json!({"value": false})).unwrap();
    tell(&mut app, MentionIn::Host { mentions: None, focus_comment: Some(wordcraft_engine::mention::anchor(&durable)) });
    frame(&mut app, 1000.0);
    assert!(app.session.view.comments_pane);
    assert_eq!(app.mentions.scroll_to, Some(id));
    assert!(app.mentions.focus.is_none());
    // The page says the same value again (a restore, its closing message): nothing moves.
    app.mentions.scroll_to = None;
    tell(&mut app, MentionIn::Host { mentions: None, focus_comment: Some(wordcraft_engine::mention::anchor(&durable)) });
    frame(&mut app, 1050.0);
    assert_eq!(app.mentions.scroll_to, None, "focus once per value");
    // An anchor whose comment is not (yet) there waits.
    tell(&mut app, MentionIn::Host { mentions: None, focus_comment: Some("c:1234ABCD".into()) });
    frame(&mut app, 1100.0);
    assert!(app.mentions.focus.is_some());
}

/// The page's codes come out as sentences, never as the code itself.
#[test]
fn skips_and_failures_read_as_sentences() {
    let (mut app, sent) = app();
    let id = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Edit(id), "@an", ann(), 0.0);
    test_set_draft(&mut app, id, &text);
    commit_comment(&mut app, id).unwrap();
    frame(&mut app, 1000.0);
    let (send_id, _) = sends(&sent).pop().unwrap();
    tell(
        &mut app,
        MentionIn::SendResult { id: send_id, sent: vec![], need_share: vec![], skipped: vec![Skip { id: "ann".into(), reason: "self".into() }] },
    );
    frame(&mut app, 1100.0);
    assert_eq!(app.mentions.notes.last().map(String::as_str), Some(ITS_YOU));
    let other = new_comment(&mut app);
    let text = pick(&mut app, &sent, Field::Edit(other), "@an", ann(), 2000.0);
    test_set_draft(&mut app, other, &text);
    commit_comment(&mut app, other).unwrap();
    frame(&mut app, 3000.0);
    let (send_id, _) = sends(&sent).pop().unwrap();
    tell(&mut app, MentionIn::Failed { id: send_id, error: "busy".into() });
    frame(&mut app, 3100.0);
    let last = app.mentions.notes.last().cloned().unwrap_or_default();
    assert!(last.contains(ERR_BUSY) && !last.contains("busy:"), "{last}");
}

/// Posts a mention of `who` on a new comment and returns the send's request id.
fn posted_for(app: &mut WordApp, sent: &Sent, who: Person, at: f64) -> String {
    let id = new_comment(app);
    let query = who.label.chars().take(2).collect::<String>();
    let text = pick(app, sent, Field::Edit(id), &format!("@{query}"), who, at);
    test_set_draft(app, id, &text);
    commit_comment(app, id).unwrap();
    frame(app, at + 1000.0);
    sends(sent).pop().unwrap().0
}

/// Review fixes: a user told in Nextcloud whose email failed is told, and only the email is
/// reported; an address whose email failed was not told.
#[test]
fn a_failed_email_for_someone_who_was_told_is_not_a_failed_mention() {
    let (mut app, sent) = app();
    let id = posted_for(&mut app, &sent, ann(), 0.0);
    tell(
        &mut app,
        MentionIn::SendResult {
            id,
            sent: vec!["ann".into()],
            need_share: vec![],
            skipped: vec![Skip { id: "ann".into(), reason: "mail_failed".into() }],
        },
    );
    frame(&mut app, 1500.0);
    let notes = app.mentions.notes.join("\n");
    assert!(notes.contains(&i18n::fmt(MENTIONED, &[("names", "Ann Lee")])), "{notes}");
    assert!(notes.contains(&i18n::fmt(NO_EMAIL, &[("name", "Ann Lee")])), "{notes}");
    assert!(!notes.contains(&i18n::fmt(NOT_TOLD, &[("name", "Ann Lee")])), "not a failed mention: {notes}");
    let id = posted_for(&mut app, &sent, zed(), 3000.0);
    tell(
        &mut app,
        MentionIn::SendResult {
            id,
            sent: vec![],
            need_share: vec![],
            skipped: vec![Skip { id: "zed@example.org".into(), reason: "mail_failed".into() }],
        },
    );
    frame(&mut app, 4500.0);
    assert_eq!(app.mentions.notes.last(), Some(&i18n::fmt(EMAIL_NOT_SENT, &[("name", "zed@example.org")])));
}

/// Review fixes: rate_limited and password_required read as sentences with the person's name.
#[test]
fn rate_limits_and_share_passwords_name_the_person() {
    let (mut app, sent) = app();
    let id = posted_for(&mut app, &sent, ann(), 0.0);
    tell(
        &mut app,
        MentionIn::SendResult { id, sent: vec![], need_share: vec![], skipped: vec![Skip { id: "ann".into(), reason: "rate_limited".into() }] },
    );
    frame(&mut app, 1500.0);
    assert_eq!(app.mentions.notes.last(), Some(&i18n::fmt(TOLD_ENOUGH, &[("name", "Ann Lee")])));
    let id = posted_for(&mut app, &sent, zed(), 3000.0);
    let need = vec![zed().mention()];
    tell(&mut app, MentionIn::SendResult { id, sent: vec![], need_share: need, skipped: vec![] });
    frame(&mut app, 4100.0);
    app.mention_share(0);
    let share = sent.borrow().iter().rev().find_map(|o| if let MentionOut::Share { id, .. } = o { Some(id.clone()) } else { None }).unwrap();
    tell(
        &mut app,
        MentionIn::ShareResult {
            id: share,
            shared: vec![],
            sent: vec![],
            failed: vec![Skip { id: "zed@example.org".into(), reason: "password_required".into() }],
        },
    );
    frame(&mut app, 4200.0);
    assert_eq!(app.mentions.notes.last(), Some(&i18n::fmt(NEEDS_PASSWORD, &[("name", "zed@example.org")])));
}
