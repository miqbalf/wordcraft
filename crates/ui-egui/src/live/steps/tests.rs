use serde_json::json;
use wordcraft_doc::{Block, Document, Pos};

use super::{
    ANNOUNCE_GAP_MS, Announcer, CHANGING, FAILED, MAKING, MAKING_SLOW, NO_SERVICE, OFFLINE, OLD_CLIENT, PAUSED, QUEUE_FULL, RESUMED, STILL_WAITING,
    StepFailure, TOO_LARGE, UNDO_CONFLICT, UPDATED, WAITING_FOR, WHAT_CONTEXT, anchors_of, placed, what_key,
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
    a.always("failed".into());
    assert_eq!(a.text, "failed", "a failure always is");
}

/// Section 12 of the design: no user-visible rate limit. The guard against a looping client
/// reads like any other step that did not happen.
#[test]
fn a_refused_rate_reads_as_an_ordinary_failure() {
    set_current(Lang::EN);
    assert_eq!(StepFailure::Rate.text(), StepFailure::Timeout.text());
    assert!(!StepFailure::Rate.text().contains("quickly"));
    let undo = StepFailure::UndoConflict { kind: "styles".into() }.text();
    assert!(undo.contains("the styles"), "the Undo refusal names what changed: {undo}");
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
