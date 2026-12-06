use serde_json::{Value, json};
use wordcraft_doc::{Block, Document, Pos};

use super::{
    ANNOUNCE_GAP_MS, ANNOUNCE_HOLD_MS, Announcer, CHANGING, FAILED, LEFT_OUT, MAKING, MAKING_SLOW, NO_SERVICE, OFFLINE, OLD_CLIENT, PAUSED,
    QUEUE_FULL, RESUMED, STILL_WAITING, StepFailure, StepsOff, TOO_LARGE, UNDO_CONFLICT, UNDO_RESET, UPDATED, WAITING_FOR, WHAT_CONTEXT, anchors_of,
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
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::OldPeer)), OLD_CLIENT);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::NoSaver)), NO_SERVICE);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::Off)), super::OFF);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::NoRight)), super::NO_RIGHT);
    // No reason, or one this build does not know: paused for now, try again.
    assert_eq!(failure_text(StepFailure::Unavailable, None), super::STEPS_PAUSED);
    assert_eq!(failure_text(StepFailure::Unavailable, Some(StepsOff::Other)), super::STEPS_PAUSED);
    // The relay's reasons (its `REASON_*` constants, merge plan step 8).
    for (wire, off) in [
        (craft_collab::REASON_OLD_PEER, StepsOff::OldPeer),
        (craft_collab::REASON_NO_SAVER, StepsOff::NoSaver),
        (craft_collab::REASON_OFF, StepsOff::Off),
        (craft_collab::REASON_NO_RIGHT, StepsOff::NoRight),
    ] {
        assert_eq!(StepsOff::from_wire(wire), off);
    }
    assert_eq!(StepsOff::from_wire("something_new"), StepsOff::Other);
}

/// A step refused for lack of the right, or from a read ticket, is lasting: it never reads
/// "try again in a moment", even when the room said steps are available (review m-3).
#[test]
fn a_step_refused_for_lack_of_right_never_says_try_again() {
    set_current(Lang::EN);
    assert_eq!(failure_text(StepFailure::NoRight, None), super::NO_RIGHT);
    assert_eq!(failure_text(StepFailure::ReadOnly, None), super::READ_ONLY);
    for why in [StepFailure::NoRight, StepFailure::ReadOnly] {
        assert!(!failure_text(why, None).contains("Try again"), "{why:?}");
        assert!(super::is_step_failure_notice(&failure_text(why, None)));
    }
    let failure_of = wordcraft_live::failure_of;
    assert_eq!(failure_of(wordcraft_live::machine::StepFailure::NoRight), StepFailure::NoRight);
    assert_eq!(failure_of(wordcraft_live::machine::StepFailure::ReadOnly), StepFailure::ReadOnly);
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
        super::OFF,
        super::NO_RIGHT,
        super::STEPS_PAUSED,
        super::READ_ONLY,
        UNDO_RESET,
        QUEUE_FULL,
        LEFT_OUT,
        CHANGING,
        super::ANOTHER_EDITOR,
        // W4c: a gesture whose target someone else changed, and Reset Picture without the original.
        wordcraft_live::failure::STEP_TARGET_GONE,
        wordcraft_engine::cmd::objects::RESET_NO_ORIGINAL,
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

/// Paragraphs without an id get one, as a live replica's have.
fn fill_pids(doc: &mut Document, from: u64) {
    for (i, b) in doc.body.iter_mut().enumerate() {
        if let Block::Para(p) = std::sync::Arc::make_mut(b)
            && p.pid == 0
        {
            p.pid = from + i as u64;
        }
    }
}

/// "Top", then a 2 x 2 table whose cell (1, 1) says "héllo", then an empty paragraph; and the
/// table's index.
fn table_session() -> (wordcraft_engine::Session, usize) {
    let mut s = wordcraft_engine::Session::new(Document::from_text(""));
    s.run("text.insert", &json!({"text": "Top"})).unwrap();
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    fill_pids(&mut s.doc, 100);
    let t = s.doc.body.iter().position(|b| matches!(**b, Block::Table(_))).expect("a table");
    s.sel = wordcraft_engine::Selection::caret(cell_pos(t, 1, 1, 0));
    s.run("text.insert", &json!({"text": "héllo"})).unwrap();
    (s, t)
}

fn cell_pos(t: usize, row: u32, cell: u32, off: usize) -> Pos {
    Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, row, cell, 0]), off)
}

/// Bob's step, run on a copy of the room's document.
fn step(s: &wordcraft_engine::Session, at: Pos, id: &str, params: Value) -> Document {
    let mut bob = wordcraft_engine::Session::new(s.doc.clone());
    bob.sel = wordcraft_engine::Selection::caret(at);
    bob.run(id, &params).unwrap_or_else(|e| panic!("{id}: {e}"));
    let mut doc = bob.doc.clone();
    fill_pids(&mut doc, 500);
    doc
}

fn click_in_cell(s: &wordcraft_engine::Session, t: usize) -> (Value, Vec<(String, super::Anchor)>) {
    let params = json!({"pos": cell_pos(t, 1, 1, "hé".len())});
    let anchors = anchors_of(&s.doc, &params);
    assert_eq!(anchors.len(), 1);
    (params, anchors)
}

/// A step that deletes row 0 moves every cell up: the kept click has no cell it surely meant,
/// so it is left out, not typed into the wrong cell.
#[test]
fn a_kept_cell_click_is_left_out_when_the_step_deleted_a_row() {
    let (s, t) = table_session();
    let (params, anchors) = click_in_cell(&s, t);
    let after = step(&s, cell_pos(t, 0, 0, 0), "table.deleteRow", json!({}));
    assert!(placed(&after, params, &anchors).is_none(), "the table changed under it");
}

/// So is a kept click in a table that got a column.
#[test]
fn a_kept_cell_click_is_left_out_when_the_step_added_a_column() {
    let (s, t) = table_session();
    let (params, anchors) = click_in_cell(&s, t);
    let after = step(&s, cell_pos(t, 0, 0, 0), "table.insertColumnRight", json!({}));
    assert!(placed(&after, params, &anchors).is_none(), "the table changed under it");
}

/// A table the step put right above is not the one clicked in: the click finds its own table.
#[test]
fn a_kept_cell_click_finds_its_table_when_the_step_put_one_above() {
    let (s, t) = table_session();
    let (params, anchors) = click_in_cell(&s, t);
    let after = step(&s, Pos::body(0, "Top".len()), "insert.table", json!({"rows": 2, "cols": 2}));
    let tables: Vec<usize> = after.body.iter().enumerate().filter(|(_, b)| matches!(***b, Block::Table(_))).map(|(i, _)| i).collect();
    assert_eq!(tables.len(), 2, "a second table, above the first");
    let moved = placed(&after, params, &anchors).expect("its table is still there");
    let pos: Pos = serde_json::from_value(moved["pos"].clone()).unwrap();
    assert_eq!(pos, cell_pos(tables[1], 1, 1, "hé".len()), "in the cell it was made in");
}

/// In-cell offsets are kept in characters and clamped (F-4).
#[test]
fn a_kept_cell_offset_is_characters_and_clamped() {
    let (s, t) = table_session();
    let (_, anchors) = click_in_cell(&s, t);
    assert_eq!(anchors[0].1.off, 2, "two characters, not three bytes");
    let mut far = anchors[0].1.clone();
    far.off = 99;
    assert_eq!(super::place(&s.doc, &far), Some(cell_pos(t, 1, 1, "héllo".len())), "clamped to the end");
}

/// A click kept after kept typing in the same paragraph is moved by that typing: typed at the
/// start, it moves right; deleted before it, it moves left; Enter before it moves it to the new
/// paragraph; in a cell it moves the same way; a paragraph changed past following is lost.
#[test]
fn a_kept_position_is_moved_by_the_kept_edits_before_it() {
    use super::{Shift, Top};
    let at = |pid, off| super::Anchor { top: Top::Para(pid), inner: Vec::new(), off, fp: None, twins: 0, lost: false };
    let key = |pid| (Top::Para(pid), Vec::new());
    let mut a = at(7, 5);
    Shift::Within { key: key(7), at: 0, delta: 1 }.apply(&mut a);
    assert_eq!(a.off, 6, "typed before it");
    Shift::Within { key: key(7), at: 6, delta: 3 }.apply(&mut a);
    assert_eq!(a.off, 9, "typed right at it: it follows the typing");
    Shift::Within { key: key(8), at: 0, delta: 4 }.apply(&mut a);
    assert_eq!(a.off, 9, "another paragraph: unmoved");
    Shift::Within { key: key(7), at: 2, delta: -2 }.apply(&mut a);
    assert_eq!(a.off, 7, "deleted before it");
    Shift::Within { key: key(7), at: 5, delta: -4 }.apply(&mut a);
    assert_eq!(a.off, 5, "inside the deleted text: at its start");
    Shift::Split { pid: 7, at: 3, to: 9 }.apply(&mut a);
    assert_eq!((a.top.clone(), a.off), (Top::Para(9), 2), "after an Enter before it");
    Shift::Join { pid: 9, to: 7, base: 3 }.apply(&mut a);
    assert_eq!((a.top.clone(), a.off), (Top::Para(7), 5), "joined back");
    Shift::Lost { key: key(7), from: 6 }.apply(&mut a);
    assert!(!a.lost, "before the part that changed: kept");
    Shift::Lost { key: key(7), from: 2 }.apply(&mut a);
    assert!(a.lost, "in it: left out");
    // In a cell, keyed by its table and path.
    let cell = Top::Between { before: Some(1), after: None, nth: 0 };
    let mut c = super::Anchor { top: cell.clone(), inner: vec![1, 1, 0], off: 2, fp: None, twins: 0, lost: false };
    Shift::Within { key: (cell.clone(), vec![1, 1, 0]), at: 0, delta: 1 }.apply(&mut c);
    assert_eq!(c.off, 3, "typing before it in its cell");
    Shift::Within { key: (cell.clone(), vec![0, 1, 0]), at: 0, delta: 1 }.apply(&mut c);
    assert_eq!(c.off, 3, "another cell: unmoved");
    let mut later = super::Anchor { top: cell.clone(), inner: vec![1, 1, 2], off: 0, fp: None, twins: 0, lost: false };
    Shift::Lost { key: (cell, vec![1, 1, 0]), from: 1 }.apply(&mut later);
    assert!(later.lost, "a later paragraph of a cell whose blocks changed");
}

/// Two tables that fit a kept position are one too many: a step that put a table just like it
/// next to it leaves the click out, rather than trust its place (H-3).
#[test]
fn a_kept_cell_click_is_left_out_when_a_twin_table_appears() {
    let (s, t) = table_session();
    let (params, anchors) = click_in_cell(&s, t);
    let mut after = s.doc.clone();
    let twin = after.body[t].clone();
    after.body.insert(t, twin);
    assert!(placed(&after, params.clone(), &anchors).is_none(), "two tables fit: no sure place");
    assert!(placed(&s.doc, params, &anchors).is_some(), "with one it is placed");
}

/// "Not run yet" has two shapes: kept here, and waiting for the step lock in wordcraft-live
/// (X-5); a command's own result is neither.
#[test]
fn not_run_yet_has_both_shapes() {
    assert!(super::is_queued(&json!({"queued": true})));
    assert!(super::is_queued(&json!({"step": "waiting", "holder": "Bob"})));
    assert!(!super::is_queued(&json!({"step": "done"})));
    assert!(!super::is_queued(&json!({"media": "x"})));
}

/// A command waiting for the step lock gets no follow-up: no font joins Recently Used Fonts.
#[test]
fn a_waiting_step_gets_no_follow_up() {
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(Document::from_text("x")), crate::Services::default());
    let r = app.after_run("format.font", Some("Georgia".into()), Ok(json!({"step": "waiting", "holder": "Bob"})));
    assert!(r.is_ok());
    assert!(!app.ui.recent_fonts.iter().any(|f| f == "Georgia"), "not run yet: nothing to follow up");
    let _ = app.after_run("format.font", Some("Georgia".into()), Ok(json!({})));
    assert!(app.ui.recent_fonts.iter().any(|f| f == "Georgia"), "run: it does");
}

/// A step's failure is shown once (X-6): reported twice by the machine, or also pushed as an
/// English notice by wordcraft-live, it is one notice.
#[test]
fn a_step_failure_is_shown_once() {
    let mut ui = super::StepUi::default();
    let mut out = super::Outcome::default();
    let failed = |at_ms| super::StepEvent::Failed { at_ms, why: StepFailure::LockLost };
    super::take_event(&mut ui, failed(10.0), 10.0, None, &mut out);
    super::take_event(&mut ui, failed(20.0), 20.0, None, &mut out);
    assert_eq!(out.notices, vec![FAILED.to_string()], "one notice for one failure");
    super::take_event(&mut ui, super::StepEvent::Asked { at_ms: 30.0, kind: "table".into(), slow: false }, 30.0, None, &mut out);
    super::take_event(&mut ui, failed(40.0), 40.0, None, &mut out);
    assert_eq!(out.notices.len(), 2, "a new step's failure is shown");
    assert!(super::is_step_failure_notice(FAILED));
    assert!(super::is_step_failure_notice("This Undo would change the styles, which someone else has changed since. It wasn't undone."));
    assert!(!super::is_step_failure_notice("Reconnecting…"));
}

/// An `UndoReset` words its own failure instead: that failure's notice goes and the reset is
/// announced in its place. A failure shown once for an earlier command keeps its notice
/// (review m-7).
#[test]
fn an_undo_reset_replaces_its_own_failure_notice_only() {
    let reset = || super::StepEvent::UndoReset { at_ms: 10.0 };
    let mut ui = super::StepUi::default();
    let mut out = super::Outcome::default();
    super::take_event(&mut ui, super::StepEvent::Failed { at_ms: 10.0, why: StepFailure::TooLarge }, 10.0, None, &mut out);
    super::take_event(&mut ui, super::StepEvent::Failed { at_ms: 10.0, why: StepFailure::LockLost }, 10.0, None, &mut out);
    super::take_event(&mut ui, reset(), 10.0, None, &mut out);
    assert_eq!(out.notices, vec![TOO_LARGE.to_string(), UNDO_RESET.to_string()], "the taken-back step's text is replaced");
    assert_eq!(ui.announcer.text, UNDO_RESET, "announced once, in its place");

    // A second LockLost inside the gap is not shown again: the reset after it leaves the first
    // command's notice alone.
    let mut ui = super::StepUi::default();
    let mut out = super::Outcome::default();
    let failed = || super::StepEvent::Failed { at_ms: 10.0, why: StepFailure::LockLost };
    super::take_event(&mut ui, failed(), 10.0, None, &mut out);
    super::take_event(&mut ui, failed(), 10.0, None, &mut out);
    super::take_event(&mut ui, reset(), 10.0, None, &mut out);
    assert_eq!(out.notices, vec![FAILED.to_string(), UNDO_RESET.to_string()]);
}

/// Enter in a cell moves positions past it to the cell's next paragraph, and the cell's later
/// paragraphs one down; an edit at its own range moves positions after the range (J-3).
#[test]
fn cell_splits_and_own_range_edits_move_kept_positions() {
    use super::{Anchor, Shift, Top};
    let cell = Top::Between { before: Some(1), after: None, nth: 0 };
    let at = |inner: Vec<u32>, off| Anchor { top: cell.clone(), inner, off, fp: None, twins: 0, lost: false };
    let split = Shift::CellSplit { key: (cell.clone(), vec![1, 1, 0]), at: 2 };
    let mut past = at(vec![1, 1, 0], 4);
    split.apply(&mut past);
    assert_eq!((past.inner.clone(), past.off), (vec![1, 1, 1], 2), "past the split: the new paragraph");
    let mut before = at(vec![1, 1, 0], 1);
    split.apply(&mut before);
    assert_eq!((before.inner.clone(), before.off), (vec![1, 1, 0], 1), "before it: unmoved");
    let mut later = at(vec![1, 1, 1], 3);
    split.apply(&mut later);
    assert_eq!(later.inner, vec![1, 1, 2], "a later paragraph of the cell: one down");
    let mut other = at(vec![0, 1, 0], 4);
    split.apply(&mut other);
    assert_eq!((other.inner.clone(), other.off), (vec![0, 1, 0], 4), "another cell: unmoved");
    let top = (Top::Para(7), Vec::new());
    let replace = Shift::Replace { key: top.clone(), from: 0, to: 5, delta: 2 };
    let mut a = Anchor { top: Top::Para(7), inner: Vec::new(), off: 9, fp: None, twins: 0, lost: false };
    replace.apply(&mut a);
    assert_eq!(a.off, 11, "after the range: by its change");
    let mut inside = Anchor { off: 3, ..a.clone() };
    replace.apply(&mut inside);
    assert_eq!(inside.off, 0, "inside it: its start");
}

/// Without a machine that reports failures as events, wordcraft-live's notice is all there is,
/// so it is not filtered (J-2).
#[test]
fn only_a_machine_that_reports_failures_takes_over_the_notice() {
    use super::StepLink;
    assert!(!super::NoSteps.reports_failures());
    assert!(super::StubSteps::new().reports_failures());
}

/// Opus review M-3: a drag held through a pause keeps one selection entry (the newest), not one
/// per frame, so the queue never fills with selections and typing after it is not dropped.
#[test]
fn a_drag_during_a_pause_keeps_one_selection_entry() {
    use super::{QUEUE_CAP, Queued, StepUi, keep_drift};
    let doc = with_pids("first\nsecond");
    let mut ui = StepUi { waiting_own: Some(0.0), ..Default::default() };
    let mut sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));
    ui.sel = Some(sel.clone());
    ui.queue.push_back(Queued { id: "text.insert".into(), params: json!({"text": "a"}), ime: false, anchors: Vec::new(), drift: false });
    for i in 0..(QUEUE_CAP * 4) {
        sel = wordcraft_engine::Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, i % 6) };
        assert!(keep_drift(&mut ui, &doc, &mut sel), "the selection is put back");
        assert_eq!(sel, ui.sel.clone().unwrap(), "to the one the queue left");
    }
    assert_eq!(ui.queue.len(), 2, "the typed text and one selection");
    let last = ui.queue.back().unwrap();
    assert_eq!(last.id, "select.range");
    let focus: Pos = serde_json::from_value(last.params["focus"].clone()).unwrap();
    assert_eq!(focus, Pos::body(1, (QUEUE_CAP * 4 - 1) % 6), "the newest position");
    // A selection the user made with a command of their own is not replaced.
    ui.queue.push_back(Queued { id: "select.range".into(), params: json!({}), ime: false, anchors: Vec::new(), drift: false });
    let mut sel = wordcraft_engine::Selection::caret(Pos::body(1, 1));
    assert!(keep_drift(&mut ui, &doc, &mut sel));
    assert_eq!(ui.queue.len(), 4, "appended after the user's own command");
}

/// Opus review M-4 (a): a repeated identical failure (shown once) still ends the wait of the own
/// step it belongs to, so the kept input does not wait for the backstop.
#[test]
fn a_repeated_failure_still_ends_the_own_wait() {
    let mut ui = super::StepUi::default();
    let mut out = super::Outcome::default();
    let failed = |at_ms| super::StepEvent::Failed { at_ms, why: StepFailure::LockLost };
    ui.waiting_own = Some(0.0);
    super::take_event(&mut ui, failed(10.0), 10.0, None, &mut out);
    assert!(ui.waiting_own.is_none(), "the first failure ends it");
    ui.waiting_own = Some(15.0);
    super::take_event(&mut ui, failed(20.0), 20.0, None, &mut out);
    assert_eq!(out.notices.len(), 1, "still shown once");
    assert!(ui.waiting_own.is_none(), "the same failure again ends the next wait too");
}

/// Opus review M-4 (b): a failure does not end the wait while another own step command still
/// waits (for the lock or in the queue behind it): the kept input goes after that one.
#[test]
fn a_failure_keeps_the_wait_while_another_own_step_is_pending() {
    for repeated in [false, true] {
        let mut ui = super::StepUi::default();
        let mut out = super::Outcome::default();
        let failed = |at_ms| super::StepEvent::Failed { at_ms, why: StepFailure::LockLost };
        if repeated {
            super::take_event(&mut ui, failed(5.0), 5.0, None, &mut out);
        }
        ui.waiting_own = Some(0.0);
        ui.own_pending = true;
        super::take_event(&mut ui, failed(10.0), 10.0, None, &mut out);
        assert!(ui.waiting_own.is_some(), "repeated {repeated}: another own step waits, the input stays kept");
        ui.own_pending = false;
        super::take_event(&mut ui, failed(11.0), 11.0, None, &mut out);
        assert!(ui.waiting_own.is_none(), "repeated {repeated}: nothing waits any more");
    }
}

/// Opus review I-1 (belt and braces): a dialog request left by a step command that ran at a pump
/// opens when the steps are finished, not at the next command.
#[test]
fn a_dialog_request_left_by_a_step_opens_when_the_step_finishes() {
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(Document::new()), crate::Services::default());
    app.session.ui_requests.push(json!({"open": "pageSetup"}));
    app.finish_steps(super::Outcome::default());
    assert!(matches!(app.dialog, Some(crate::dialogs::Dialog::PageSetup { .. })));
    assert!(app.session.ui_requests.is_empty());
}

/// Review of OF, M-1: a step that ran does not end the wait while another own step command waits.
#[test]
fn a_ran_step_keeps_the_wait_while_another_own_step_is_pending() {
    for pending in [true, false] {
        let mut ui = super::StepUi { waiting_own: Some(0.0), own_pending: pending, ..Default::default() };
        let mut out = super::Outcome::default();
        let ran = super::StepEvent::StepRan { at_ms: 5.0, id: "format.font".into(), params: json!({}), result: Ok(json!({})) };
        super::take_event(&mut ui, ran, 5.0, None, &mut out);
        assert_eq!(ui.waiting_own.is_some(), pending);
    }
}
