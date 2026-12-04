use serde_json::json;
use wordcraft_doc::{Block, Document, Pos};

use super::{
    ANNOUNCE_GAP_MS, ANNOUNCE_HOLD_MS, Announcer, CHANGING, FAILED, LEFT_OUT, MAKING, MAKING_SLOW, NO_SERVICE, OFFLINE, OLD_CLIENT, PAUSED,
    QUEUE_FULL, RESUMED, STILL_WAITING, StepFailure, StepsOff, TOO_LARGE, UNDO_CONFLICT, UPDATED, WAITING_FOR, WHAT_CONTEXT, anchors_of,
    failure_text, placed, what_key,
};
use crate::i18n::{Lang, set_current};

fn with_pids(text: &str) -> Document {
    let mut doc = Document::from_text(text);
    for (i, b) in doc.body.iter_mut().enumerate() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.pid = 100 + i as u64;
        }
    }
    doc
}

/// A click kept during a pause lands in the paragraph it was made in, even when the step put a
/// paragraph above it.
#[test]
fn a_kept_position_follows_its_paragraph() {
    let before = with_pids("first\nsecond");
    let params = json!({"pos": serde_json::to_value(Pos::body(1, 3)).unwrap()});
    let anchors = anchors_of(&before, &params);
    assert_eq!(anchors.len(), 1, "a body position is kept by paragraph");
    let mut after = before.clone();
    let mut top = after.body[0].clone();
    if let Block::Para(p) = std::sync::Arc::make_mut(&mut top) {
        p.pid = 99;
        p.text = "inserted by the step".into();
    }
    after.body.insert(0, top);
    let moved = placed(&after, params.clone(), &anchors).expect("the paragraph is still there");
    let pos: Pos = serde_json::from_value(moved["pos"].clone()).unwrap();
    assert_eq!(pos, Pos::body(2, 3), "one paragraph further down, same place in it");
    // The paragraph is gone: nowhere to put it.
    let mut gone = before.clone();
    gone.body.remove(1);
    assert!(placed(&gone, params, &anchors).is_none());
}

#[test]
fn two_announcements_of_one_sort_within_the_gap_are_one() {
    let mut a = Announcer::default();
    a.start("first".into(), 0.0);
    a.end("over", 500.0);
    assert_eq!(a.text, "over", "a start and an end are both announced");
    a.start("second".into(), 1500.0);
    assert_eq!(a.text, "over", "a second step within the gap is not announced again");
    a.start("third".into(), ANNOUNCE_GAP_MS + 1.0);
    assert_eq!(a.text, "third", "one after the gap is");
    a.always("failed".into(), 3000.0);
    assert_eq!(a.text, "failed", "a failure always is");
}

/// The live region is emptied once read, so the same text later is announced again.
#[test]
fn an_announcement_is_cleared_after_it_was_read() {
    let mut a = Announcer::default();
    a.always("failed".into(), 0.0);
    a.expire(ANNOUNCE_HOLD_MS - 1.0);
    assert_eq!(a.text, "failed", "it stays long enough to be read");
    a.expire(ANNOUNCE_HOLD_MS);
    assert!(a.text.is_empty(), "then the region is empty");
    a.always("failed".into(), 5000.0);
    assert_eq!(a.text, "failed", "and the same text is announced again");
}

/// A position in a table cell (a block without an id) is kept by its neighbours and the path
/// inside the table, so a paragraph the step adds above the table does not move it.
#[test]
fn a_kept_cell_position_follows_its_table() {
    let mut s = wordcraft_engine::Session::new(Document::from_text(""));
    s.run("text.insert", &json!({"text": "Top"})).unwrap();
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    let mut before = s.doc.clone();
    for (i, b) in before.body.iter_mut().enumerate() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
            p.pid = 100 + i as u64;
        }
    }
    let t = before.body.iter().position(|b| matches!(**b, Block::Table(_))).expect("a table");
    let cell = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 1, 1, 0]), 0);
    let params = json!({"start": cell, "end": cell, "unit": "word", "pos": cell});
    let anchors = anchors_of(&before, &params);
    assert_eq!(anchors.len(), 3, "start, end and pos are all kept: {anchors:?}");
    let mut after = before.clone();
    let mut top = after.body[0].clone();
    if let Block::Para(p) = std::sync::Arc::make_mut(&mut top) {
        p.pid = 99;
    }
    after.body.insert(0, top);
    let moved = placed(&after, params.clone(), &anchors).expect("the table is still there");
    let want = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32 + 1, 1, 1, 0]), 0);
    for k in ["start", "end", "pos"] {
        let pos: Pos = serde_json::from_value(moved[k].clone()).unwrap();
        assert_eq!(pos, want, "{k} moved with the table");
    }
    assert_eq!(moved["unit"], "word", "other parameters are left alone");
    let mut gone = before.clone();
    gone.body.remove(t);
    assert!(placed(&gone, params, &anchors).is_none(), "the table is gone: nowhere to put it");
}

/// Section 12 of the design: no user-visible rate limit. The guard against a looping client
/// reads like any other step that did not happen.
#[test]
fn a_refused_rate_reads_as_an_ordinary_failure() {
    set_current(Lang::EN);
    assert_eq!(failure_text(StepFailure::Rate, None), failure_text(StepFailure::Timeout, None));
    assert_eq!(StepFailure::Rate.text_key(None), FAILED);
    assert_eq!(StepFailure::NotShared.text_key(None), FAILED, "a change that cannot be carried reads as any failure");
    let undo = failure_text(StepFailure::UndoConflict { kind: "styles" }, None);
    assert!(undo.contains("the styles"), "the Undo refusal names what changed: {undo}");
}

/// `step_unavailable` says why from the room's reason, and reads as any failure when the room
/// gave none.
#[test]
fn unavailable_steps_say_why_from_the_reason() {
    set_current(Lang::EN);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::OldClient)), OLD_CLIENT);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::NoService)), NO_SERVICE);
    assert_eq!(failure_text(StepFailure::Unavailable, None), FAILED);
    for off in [StepsOff::OldClient, StepsOff::NoService] {
        assert_eq!(StepsOff::from_wire(off.code()), Some(off));
    }
    assert_eq!(StepsOff::from_wire("something_new"), None);
}

/// Every text of a step and every `{what}` has an Indonesian translation, in the catalogs the
/// app embeds (the owner reviews the Indonesian wording).
#[test]
fn step_texts_are_translated_into_indonesian() {
    let texts = [
        PAUSED,
        STILL_WAITING,
        UPDATED,
        RESUMED,
        MAKING,
        MAKING_SLOW,
        WAITING_FOR,
        FAILED,
        TOO_LARGE,
        OFFLINE,
        OLD_CLIENT,
        NO_SERVICE,
        UNDO_CONFLICT,
        QUEUE_FULL,
        LEFT_OUT,
        CHANGING,
        super::ANOTHER_EDITOR,
    ];
    let kinds = ["layout", "headers", "styles", "lists", "table", "picture", "refs", "review", "sheet", "design", "anything"];
    if !crate::i18n::catalogs_embedded() {
        assert!(
            std::env::var_os("CRAFT_I18N_REQUIRED").is_none_or(|v| v != "1"),
            "CRAFT_I18N_REQUIRED=1 but the catalogs are not embedded (set CRAFT_I18N_DIR)"
        );
        return;
    }
    let id = crate::i18n::embedded_lang("id").expect("the Indonesian catalogs");
    for t in texts {
        assert_ne!(crate::i18n::tr(id, t), t, "no Indonesian for {t:?}");
    }
    for k in kinds {
        let phrase = what_key(k);
        assert_ne!(crate::i18n::trc(id, WHAT_CONTEXT, phrase), phrase, "no Indonesian for {phrase:?}");
    }
    // A whole line reads in Indonesian, placeholders filled.
    set_current(id);
    let line = crate::i18n::fmt_plain(crate::i18n::t(PAUSED), &[("name", "Bob"), ("what", &super::what("table"))]);
    assert!(line.contains("Bob") && !line.contains("is changing") && !line.contains("a table"), "{line}");
    set_current(Lang::EN);
}
