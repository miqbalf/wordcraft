//! Exclusive steps in the window (lane W2): someone else's step pauses Alice's window, her input
//! waits and is replayed in order, the bar and the live region say what happens, and the host
//! report carries the step's marks. The step machine is the stub of the R3 API
//! ([`StubSteps`]); the document still travels through the in-memory relay to Bob.

use std::cell::Cell;
use std::rc::Rc;

use egui::accesskit::{Live, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use wordcraft_doc::Pos;
use wordcraft_engine::Selection;
use wordcraft_live::testing::MemRelay;
use wordcraft_ui_egui::live::Access;
use wordcraft_ui_egui::live::steps::{
    FAILED, HolderPhase, LEFT_OUT, MAKING, NO_SERVICE, OWN_WAIT_BACKSTOP_MS, OWN_WAIT_GRACE_MS, Pause, QUEUE_CAP, QUEUE_FULL, RESUMED, Release,
    Resume, StepFailure, StepsOff, StubSteps, UPDATED, is_queued,
};
use wordcraft_ui_egui::{Services, WordApp};

use crate::live::{Bob, alice_set_up_file, alice_text, file, has_label, recorded_reports, settle, type_text};

/// Alice's window with the stub machine and a clock the test moves, joined with Bob.
fn alice_paused_by(services: Services) -> (Harness<'static, WordApp>, StubSteps, Rc<Cell<f64>>, MemRelay, Bob) {
    alice_paused_in(services, &file())
}

/// [`alice_paused_by`] in a room whose file is `bytes`.
fn alice_paused_in(services: Services, bytes: &[u8]) -> (Harness<'static, WordApp>, StubSteps, Rc<Cell<f64>>, MemRelay, Bob) {
    let relay = MemRelay::new();
    let bob = Bob::join_file(&relay, bytes);
    let steps = StubSteps::new();
    let now = Rc::new(Cell::new(0.0));
    let (machine, clock) = (steps.clone(), Rc::clone(&now));
    let (h, _hub) = alice_set_up_file(&relay, Access::Edit, true, services, bytes, move |app| {
        app.live_set_clock(Box::new(move || clock.get()));
        app.live_set_steps(Box::new(machine));
    });
    (h, steps, now, relay, bob)
}

fn bobs_step(token: u64, kind: &str, lease_ms: u64) -> Pause {
    Pause { token, holder_id: "bob".into(), holder: "Bob".into(), kind: kind.into(), lease_ms }
}

fn caret(h: &mut Harness<'static, WordApp>, block: usize, off: usize) {
    h.state_mut().session.sel = Selection::caret(Pos::body(block, off));
}

fn first_para(h: &mut Harness<'static, WordApp>) -> String {
    alice_text(h).lines().next().unwrap_or_default().to_string()
}

/// "Type, move the caret, type" while paused lands in the same places, in order, for Alice and
/// for Bob, and nothing reaches the document before the pause ends.
#[test]
fn typing_during_a_pause_is_kept_and_replayed_in_order() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, "Hello world".len());
    steps.pause(0.0, bobs_step(7, "table", 10_000));
    h.step();
    assert!(h.state().live_paused(), "Bob's step pauses Alice");
    let before = (alice_text(&mut h), bob.text());
    type_text(&mut h, "a");
    let r = h.state_mut().run("text.insert", json!({"text": "b"})).unwrap();
    assert!(is_queued(&r), "a kept command says it was queued, not what it did: {r}");
    h.state_mut().run("caret.left", json!({})).unwrap();
    type_text(&mut h, "X");
    settle(&relay, &mut h, &mut bob);
    assert_eq!((alice_text(&mut h), bob.text()), before, "nothing typed reaches the document during the pause");
    assert!(h.state().live_queued() >= 3, "it waits instead");
    steps.land(400.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!h.state().live_paused());
    assert_eq!(h.state().live_queued(), 0);
    assert_eq!(first_para(&mut h), "Hello worldaXb", "typed, moved, typed: replayed in order");
    assert_eq!(bob.text(), alice_text(&mut h), "and shared");
}

/// A caret move before anything waits needs no queue; view commands and copy run at once.
#[test]
fn moving_and_viewing_work_at_once_while_paused() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 5);
    steps.pause(0.0, bobs_step(3, "layout", 10_000));
    h.step();
    h.state_mut().run("caret.right", json!({})).unwrap();
    assert_eq!(h.state().session.sel.focus, Pos::body(0, 6), "the caret moves at once: nothing waits");
    let zoom = h.state().session.view.zoom;
    let r = h.state_mut().run("view.zoomIn", json!({})).unwrap();
    assert!(!is_queued(&r));
    h.step();
    assert!(h.state().session.view.zoom > zoom, "zoom works during the pause");
    assert!(!h.state_mut().run("edit.copy", json!({})).is_ok_and(|v| is_queued(&v)), "so does copy");
    assert_eq!(h.state().live_queued(), 0, "none of them waits");
}

/// The queue holds QUEUE_CAP commands; past it, input is dropped with one notice.
#[test]
fn a_full_queue_drops_the_last_keys_and_says_so_once() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 1, 0);
    steps.pause(0.0, bobs_step(4, "styles", 10_000));
    h.step();
    let mut refused = 0;
    for _ in 0..QUEUE_CAP + 20 {
        if h.state_mut().run("text.insert", json!({"text": "k"})).is_err() {
            refused += 1;
        }
    }
    assert_eq!(h.state().live_queued(), QUEUE_CAP);
    assert_eq!(refused, 20, "the keys past the cap are refused");
    h.step();
    assert!(h.query_by_role_and_label(Role::Status, QUEUE_FULL).is_some(), "and the person is told");
    // A drag with the queue full is not kept, and the selection goes back to where the kept
    // input left it.
    let kept = h.state().session.sel.clone();
    caret(&mut h, 0, 2);
    h.step();
    assert_eq!(h.state().session.sel, kept, "the selection is put back");
    assert_eq!(h.state().live_queued(), QUEUE_CAP);
    steps.land(100.0);
    settle(&relay, &mut h, &mut bob);
    let second = alice_text(&mut h).lines().nth(1).unwrap_or_default().to_string();
    assert_eq!(second.matches('k').count(), QUEUE_CAP, "everything kept was typed");
}

/// The bar names the holder and what changes, a polite status region announces it without
/// taking focus, it says it is still waiting after a while, and says so again when it is over.
#[test]
fn the_bar_says_who_changes_what_and_is_announced() {
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    type_text(&mut h, "x");
    let focused = h.ctx.memory(|m| m.focused());
    steps.pause(0.0, bobs_step(5, "layout", 10_000));
    h.step();
    h.step();
    let text = "Bob is changing the page layout… Your typing continues in a moment.";
    assert!(has_label(&h, text), "the bar (and status line) say who and what");
    let status = h.get_by_role_and_label(Role::Status, text);
    assert_eq!(status.accesskit_node().live(), Live::Polite, "announced politely");
    assert_eq!(h.ctx.memory(|m| m.focused()), focused, "the pause takes no focus");
    now.set(3_500.0);
    h.step();
    assert!(has_label(&h, "Still waiting for Bob's change. Your typing is kept."), "a long pause says so");
    steps.land(3_600.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!has_label(&h, text), "the bar goes away");
    assert!(h.query_by_role_and_label(Role::Status, UPDATED).is_some(), "and the end is announced");
}

/// A step that ends without its op says only that typing goes on.
#[test]
fn a_step_that_did_not_happen_resumes_quietly() {
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    steps.pause(0.0, bobs_step(6, "lists", 10_000));
    h.step();
    now.set(5_000.0);
    steps.resume(500.0, Resume::Released(Release::Left));
    h.step();
    h.step();
    assert!(!h.state().live_paused());
    assert!(h.query_by_role_and_label(Role::Status, RESUMED).is_some());
}

/// The window's own watchdog ends a pause whose release never came: the kept input goes out.
#[test]
fn a_pause_past_its_lease_ends_by_itself() {
    let (services, reports) = recorded_reports();
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(services);
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(8, "picture", 1_000));
    h.step();
    type_text(&mut h, "Z");
    assert!(!first_para(&mut h).starts_with('Z'));
    now.set(2_500.0);
    h.step();
    assert!(h.state().live_paused(), "not before the lease and its grace");
    now.set(3_100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!h.state().live_paused(), "then it ends");
    assert!(first_para(&mut h).starts_with('Z'), "and the kept typing is in");
    assert!(bob.text().starts_with('Z'), "for Bob too");
    let last = reports.borrow().iter().rev().find_map(|r| r.last_step.clone()).expect("a step mark");
    assert_eq!(last.outcome, "watchdog");
    assert!(last.paused_ms.is_some_and(|ms| ms >= 1_000), "paused at least for the lease");
}

/// The holder: quiet at first, then "Making this change…"; "Waiting for…" while another step
/// runs; the failure text when it did not happen, with its marks in the report.
#[test]
fn the_holder_is_told_how_its_change_goes() {
    let (services, reports) = recorded_reports();
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(services);
    settle(&relay, &mut h, &mut bob);
    steps.ask(0.0, "table", false);
    h.step();
    assert!(!has_label(&h, MAKING), "a quick step says nothing");
    now.set(600.0);
    steps.advance(100.0, HolderPhase::Granted);
    h.step();
    h.step();
    assert!(has_label(&h, MAKING), "a slower one says it is being made");
    steps.deny(700.0, "Bob");
    h.step();
    assert!(has_label(&h, "Waiting for Bob's change…"));
    steps.fail(10_500.0, StepFailure::GaveUp);
    now.set(11_000.0);
    settle(&relay, &mut h, &mut bob);
    assert!(has_label(&h, FAILED), "the failure is told");
    assert!(!has_label(&h, MAKING));
    let last = reports.borrow().iter().rev().find_map(|r| r.last_step.clone()).expect("a step mark");
    assert_eq!(last.outcome, "gave_up");
    assert!(last.ms.is_some_and(|ms| ms > 0));
}

/// A peer's marks: the pause to the op applied, and the pause to the resume.
#[test]
fn a_landed_step_leaves_its_marks_in_the_report() {
    let (services, reports) = recorded_reports();
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(services);
    settle(&relay, &mut h, &mut bob);
    steps.pause(1_000.0, bobs_step(9, "refs", 10_000));
    h.step();
    steps.land(1_600.0);
    now.set(2_000.0);
    settle(&relay, &mut h, &mut bob);
    let last = reports.borrow().iter().rev().find_map(|r| r.last_step.clone()).expect("a step mark");
    assert_eq!(last.outcome, "landed");
    assert!(last.ms.is_some_and(|ms| ms > 0) && last.ms <= last.paused_ms, "{last:?}");
    assert_eq!(last.to_json()["outcome"], "landed");
}

/// Closing the page ends the pause and sends what was kept at once.
#[test]
fn closing_the_page_sends_what_waited() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(10, "layout", 10_000));
    h.step();
    type_text(&mut h, "Q");
    assert!(!first_para(&mut h).starts_with('Q'));
    h.state_mut().live_page_closing();
    assert!(steps.closed(), "the machine heard it");
    assert!(first_para(&mut h).starts_with('Q'), "the kept typing is in at once");
    settle(&relay, &mut h, &mut bob);
    assert!(bob.text().starts_with('Q'), "and reached Bob");
    h.state_mut().live_page_hidden(true);
    assert_eq!(steps.standby(), Some(true), "a hidden page goes on standby");
}

/// A page frozen for the back-forward cache sends what waited like a closing one, but the step
/// machine is not told it is closing (craft-live cannot take that back), so after a restore the
/// page pauses for the next step again.
#[test]
fn a_frozen_page_sends_what_waited_and_pauses_again_after_a_restore() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(12, "layout", 10_000));
    h.step();
    type_text(&mut h, "Q");
    assert!(!first_para(&mut h).starts_with('Q'));
    h.state_mut().live_page_frozen();
    assert!(!steps.closed(), "the machine was not told the page is closing");
    assert!(first_para(&mut h).starts_with('Q'), "the kept typing is in at once");
    assert_eq!(steps.standby(), Some(true), "and the frozen page stands by");
    settle(&relay, &mut h, &mut bob);
    assert!(bob.text().starts_with('Q'), "and reached Bob");
    // Restored and shown: standby ends, and the next step pauses it again.
    h.state_mut().live_page_hidden(false);
    assert_eq!(steps.standby(), Some(false));
    steps.pause(5_000.0, bobs_step(13, "layout", 10_000));
    h.step();
    type_text(&mut h, "R");
    assert!(!first_para(&mut h).starts_with("RQ") && !first_para(&mut h).contains('R'), "the typing waits again: {}", first_para(&mut h));
}

/// A click into another paragraph while typing waits is replayed between the typing, and still
/// lands in its paragraph when Bob's step put a paragraph above it.
#[test]
fn a_click_kept_during_a_pause_follows_its_paragraph() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, "Hello world".len());
    steps.pause(0.0, bobs_step(11, "table", 10_000));
    h.step();
    type_text(&mut h, "a");
    h.state_mut().run("caret.set", json!({"pos": Pos::body(1, 0)})).unwrap();
    type_text(&mut h, "b");
    // Bob's step: a new paragraph at the top.
    bob.s.sel = Selection::caret(Pos::body(0, 0));
    bob.le.run(&mut bob.s, "text.insert", &json!({"text": "Top"})).unwrap();
    bob.le.run(&mut bob.s, "text.newParagraph", &json!({})).unwrap();
    settle(&relay, &mut h, &mut bob);
    assert!(alice_text(&mut h).starts_with("Top\n"), "Bob's paragraph arrives during the pause");
    steps.land(300.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(alice_text(&mut h), "Top\nHello worlda\nbSecond", "each kept edit in its own paragraph");
    assert_eq!(bob.text(), alice_text(&mut h));
}

/// A selection made outside a command (a drag) while typing waits is kept in its order too.
#[test]
fn a_selection_made_without_a_command_waits_its_turn() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(12, "table", 10_000));
    h.step();
    type_text(&mut h, "1");
    caret(&mut h, 1, 0);
    h.step();
    assert_eq!(h.state().session.sel.focus, Pos::body(0, 0), "the caret stays until the replay");
    type_text(&mut h, "2");
    steps.land(100.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(alice_text(&mut h), "1Hello world\n2Second");
}

/// A click into a table cell while typing waits lands in that cell, even when Bob's step put a
/// paragraph above the table.
#[test]
fn a_cell_click_kept_during_a_pause_follows_its_table() {
    // The room's file has a table under its two paragraphs (a table is inserted by a step).
    let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello world\nSecond"));
    s.sel = Selection::caret(Pos::body(1, "Second".len()));
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    let bytes = wordcraft_engine::io::save_bytes("plan.docx", &s.doc).unwrap();
    let (mut h, steps, _now, relay, mut bob) = alice_paused_in(Services::default(), &bytes);
    settle(&relay, &mut h, &mut bob);
    let t = h.state().session.doc.body.iter().position(|b| matches!(**b, wordcraft_doc::Block::Table(_))).expect("a table");
    let cell = |t: usize| Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 1, 1, 0]), 0);
    caret(&mut h, 0, "Hello".len());
    steps.pause(0.0, bobs_step(13, "layout", 10_000));
    h.step();
    type_text(&mut h, "a");
    let r = h.state_mut().run("select.dragUnit", json!({"unit": "word", "start": cell(t), "end": cell(t), "pos": cell(t)})).unwrap();
    assert!(is_queued(&r));
    type_text(&mut h, "c");
    bob.s.sel = Selection::caret(Pos::body(0, 0));
    bob.le.run(&mut bob.s, "text.insert", &json!({"text": "Top"})).unwrap();
    bob.le.run(&mut bob.s, "text.newParagraph", &json!({})).unwrap();
    settle(&relay, &mut h, &mut bob);
    steps.land(300.0);
    settle(&relay, &mut h, &mut bob);
    let in_cell = h.state().session.doc.para_at(&cell(t + 1)).map(|p| p.text.to_string());
    assert_eq!(in_cell.as_deref(), Some("c"), "typed in the cell it was clicked in");
    let text = alice_text(&mut h);
    assert!(text.starts_with("Top\nHelloa world"), "{text}");
    assert_eq!(bob.text(), text);
}

/// Typing kept for a paragraph Bob's step removed is left out with one notice, never typed at
/// a stale place.
#[test]
fn typing_for_a_paragraph_that_is_gone_is_left_out_with_a_notice() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, "Hello world".len());
    steps.pause(0.0, bobs_step(14, "layout", 10_000));
    h.step();
    type_text(&mut h, "a");
    h.state_mut().run("caret.set", json!({"pos": Pos::body(1, 3)})).unwrap();
    // A relative move after it does not bring the typing back (F-2).
    h.state_mut().run("caret.right", json!({})).unwrap();
    type_text(&mut h, "zz");
    // Bob's step removes "Second".
    bob.s.sel = Selection { anchor: Pos::body(0, "Hello world".len()), focus: Pos::body(1, "Second".len()) };
    bob.le.run(&mut bob.s, "text.delete", &json!({})).unwrap();
    settle(&relay, &mut h, &mut bob);
    steps.land(300.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(alice_text(&mut h), "Hello worlda", "the typing for the gone paragraph is left out");
    assert_eq!(bob.text(), alice_text(&mut h));
    h.step();
    assert!(h.query_by_role_and_label(Role::Status, LEFT_OUT).is_some(), "and the person is told once");
}

/// Opening another document while typing waits sends the typing to the room first.
#[test]
fn a_document_switch_replays_what_waited_first() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(15, "layout", 10_000));
    h.step();
    type_text(&mut h, "Q");
    h.state_mut().run("file.new", json!({})).unwrap();
    settle(&relay, &mut h, &mut bob);
    assert!(bob.text().starts_with("QHello"), "the kept typing reached the room: {}", bob.text());
    assert!(!h.state().live_paused());
}

/// A step the room cannot take says why, from the reason the room gave.
#[test]
fn an_unavailable_step_says_why() {
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    steps.set_steps_off(Some(StepsOff::NoSaver));
    steps.ask(0.0, "styles", false);
    steps.fail(50.0, StepFailure::Unavailable);
    now.set(100.0);
    h.step();
    h.step();
    assert!(has_label(&h, NO_SERVICE), "the holder reads why");
}

/// A click kept after kept typing in the same paragraph lands where it was made: the typing
/// before it moves it, as it would have moved on the screen.
#[test]
fn a_click_after_kept_typing_in_the_same_paragraph_lands_where_it_was_made() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.pause(0.0, bobs_step(16, "layout", 10_000));
    h.step();
    type_text(&mut h, "XX");
    // Between "Hello" and " world" as the screen shows it, without the kept "XX".
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Hello".len())})).unwrap();
    type_text(&mut h, "Y");
    h.state_mut().run("text.backspace", json!({})).unwrap();
    h.state_mut().run("text.backspace", json!({})).unwrap();
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Hello wor".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(first_para(&mut h), "XXHell worZld", "each kept click where it was made");
    assert_eq!(bob.text(), alice_text(&mut h));
}

/// A kept command gets the follow-up a typed one gets: a font applied while paused joins
/// Recently Used Fonts once it runs (F-3).
#[test]
fn a_kept_command_gets_the_follow_up_of_a_typed_one() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    h.state_mut().session.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 5) };
    steps.pause(0.0, bobs_step(17, "layout", 10_000));
    h.step();
    let r = h.state_mut().run("format.font", json!({"name": "Georgia"})).unwrap();
    assert!(is_queued(&r));
    assert!(!h.state().ui.recent_fonts.iter().any(|f| f == "Georgia"), "not before it runs");
    steps.land(100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(h.state().ui.recent_fonts.iter().any(|f| f == "Georgia"), "then it joins the recent fonts");
}

/// The room's file: "Hello world", "Second", then a 2 x 2 table whose cell (1, 1) says "cell".
fn table_file() -> (Vec<u8>, usize) {
    let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello world\nSecond"));
    s.sel = Selection::caret(Pos::body(1, "Second".len()));
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    let t = s.doc.body.iter().position(|b| matches!(**b, wordcraft_doc::Block::Table(_))).expect("a table");
    s.sel = Selection::caret(in_cell(t, 0));
    s.run("text.insert", &json!({"text": "cell"})).unwrap();
    (wordcraft_engine::io::save_bytes("plan.docx", &s.doc).unwrap(), t)
}

fn in_cell(t: usize, off: usize) -> Pos {
    Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 1, 1, 0]), off)
}

/// "Type, click, type" inside one table cell during a pause: every key lands where it was typed
/// (H-1). The kept typing changes the cell; the click after it still knows its cell.
#[test]
fn type_click_type_in_one_cell_lands_every_key() {
    let (bytes, t) = table_file();
    let (mut h, steps, _now, relay, mut bob) = alice_paused_in(Services::default(), &bytes);
    settle(&relay, &mut h, &mut bob);
    h.state_mut().session.sel = Selection::caret(in_cell(t, 0));
    steps.pause(0.0, bobs_step(18, "layout", 10_000));
    h.step();
    type_text(&mut h, "X");
    // Between "ce" and "ll" as the screen shows it, without the kept "X".
    h.state_mut().run("caret.set", json!({"pos": in_cell(t, "ce".len())})).unwrap();
    type_text(&mut h, "Y");
    h.state_mut().run("caret.set", json!({"pos": in_cell(t, "cell".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    let cell = h.state().session.doc.para_at(&in_cell(t, 0)).map(|p| p.text.to_string());
    assert_eq!(cell.as_deref(), Some("XceYllZ"), "every kept key in its place");
    assert!(h.query_by_role_and_label(Role::Status, LEFT_OUT).is_none(), "nothing was left out");
    assert_eq!(bob.s.doc.para_at(&in_cell(t, 0)).map(|p| p.text.to_string()), cell);
}

/// Delete at the end of a paragraph joins the next one into it: a click kept in the next one
/// follows it there (H-2).
#[test]
fn a_click_after_a_kept_forward_join_follows_its_paragraph() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, "Hello world".len());
    steps.pause(0.0, bobs_step(19, "layout", 10_000));
    h.step();
    h.state_mut().run("text.delete", json!({})).unwrap();
    h.state_mut().run("caret.set", json!({"pos": Pos::body(1, "Sec".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(alice_text(&mut h), "Hello worldSecZond");
    assert_eq!(bob.text(), alice_text(&mut h));
}

/// After a kept paste of several paragraphs, a click kept in the pasted-into paragraph past the
/// paste has no sure place: it and the typing after it are left out with the notice (H-2).
#[test]
fn a_click_after_a_kept_multi_paragraph_paste_is_left_out() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, "Hello".len());
    steps.pause(0.0, bobs_step(20, "layout", 10_000));
    h.step();
    let r = h.state_mut().run("edit.pasteText", json!({"text": "A\nB"})).unwrap();
    assert!(is_queued(&r));
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Hello wo".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    let text = alice_text(&mut h);
    assert!(text.starts_with("HelloA\nB world"), "the paste is in: {text}");
    assert!(!text.contains('Z'), "the click past it is left out, and the typing after it: {text}");
    h.step();
    assert!(h.query_by_role_and_label(Role::Status, LEFT_OUT).is_some(), "and the person is told");
}

/// A kept step command that finds the lock busy stops the replay: the typing kept after it waits
/// until it ran, so "set the font, then type" stays in that order, and the step command gets its
/// follow-up once it ran (J-1).
#[test]
fn a_kept_step_that_waits_for_the_lock_keeps_what_came_after_it() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.busy("format.font");
    steps.pause(0.0, bobs_step(21, "layout", 10_000));
    h.step();
    assert!(is_queued(&h.state_mut().run("format.font", json!({"name": "Georgia"})).unwrap()));
    type_text(&mut h, "X");
    steps.land(100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!h.state().live_paused(), "Bob's step is over");
    assert!(!first_para(&mut h).starts_with('X'), "the typing waits for the step before it");
    assert!(h.state().live_queued() >= 1, "kept");
    assert!(!h.state().ui.recent_fonts.iter().any(|f| f == "Georgia"), "the step has not run");
    // Typed now, it waits behind them too.
    type_text(&mut h, "Y");
    steps.run_waiting(300.0, Ok(json!({})));
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with("XY"), "then the typing, in order: {}", first_para(&mut h));
    assert_eq!(h.state().live_queued(), 0);
    assert!(h.state().ui.recent_fonts.iter().any(|f| f == "Georgia"), "and the step got its follow-up");
    assert_eq!(bob.text(), alice_text(&mut h));
}

/// The same without a pause: a step command typed while the lock is busy keeps the typing after
/// it until it ran.
#[test]
fn typing_after_a_waiting_step_command_lands_after_it() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.busy("format.font");
    let r = h.state_mut().run("format.font", json!({"name": "Georgia"})).unwrap();
    assert_eq!(r["step"], "waiting");
    type_text(&mut h, "X");
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "kept behind the waiting step");
    steps.run_waiting(200.0, Ok(json!({})));
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with('X'));
    assert!(h.state().ui.recent_fonts.iter().any(|f| f == "Georgia"));
}

/// Enter inside a table cell splits its paragraph: a click kept after it, past the split, lands
/// in the new paragraph of the cell (J-3).
#[test]
fn a_click_after_a_kept_enter_in_a_cell_lands_in_the_new_paragraph() {
    let (bytes, t) = table_file();
    let (mut h, steps, _now, relay, mut bob) = alice_paused_in(Services::default(), &bytes);
    settle(&relay, &mut h, &mut bob);
    h.state_mut().session.sel = Selection::caret(in_cell(t, "ce".len()));
    steps.pause(0.0, bobs_step(22, "layout", 10_000));
    h.step();
    h.state_mut().run("text.newParagraph", json!({})).unwrap();
    h.state_mut().run("caret.set", json!({"pos": in_cell(t, "cell".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    let block = |h: &Harness<'static, WordApp>, b: u32| {
        let pos = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 1, 1, b]), 0);
        h.state().session.doc.para_at(&pos).map(|p| p.text.to_string())
    };
    // AutoCorrect may capitalise the start of the first paragraph on Enter.
    assert_eq!(block(&h, 0).map(|t| t.to_lowercase()).as_deref(), Some("ce"));
    assert_eq!(block(&h, 1).as_deref(), Some("llZ"), "the click past the split, in the new paragraph");
    assert!(h.query_by_role_and_label(Role::Status, LEFT_OUT).is_none(), "nothing left out");
}

/// An edit at its own positions (the improved text put over a range) moves a click kept after
/// it in that paragraph, measured at its range, not at the selection (J-3).
#[test]
fn a_click_after_a_kept_edit_at_its_own_range_is_measured_there() {
    let (mut h, steps, _now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 1, 0);
    steps.pause(0.0, bobs_step(23, "layout", 10_000));
    h.step();
    let r = h
        .state_mut()
        .run(
            "review.improveApply",
            json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, "Hello".len()), "original": "Hello", "proposal": "Goodbye"}),
        )
        .unwrap();
    assert!(is_queued(&r));
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Hello wor".len())})).unwrap();
    type_text(&mut h, "Z");
    steps.land(200.0);
    settle(&relay, &mut h, &mut bob);
    assert_eq!(first_para(&mut h), "Goodbye worZld");
    assert_eq!(bob.text(), alice_text(&mut h));
}

/// Alice's own step command waits for the lock, with "X" typed after it.
fn alice_waits_for_her_step() -> (Harness<'static, WordApp>, StubSteps, Rc<Cell<f64>>, MemRelay, Bob) {
    let (mut h, steps, now, relay, mut bob) = alice_paused_by(Services::default());
    settle(&relay, &mut h, &mut bob);
    caret(&mut h, 0, 0);
    steps.busy("format.font");
    let r = h.state_mut().run("format.font", json!({"name": "Georgia"})).unwrap();
    assert_eq!(r["step"], "waiting");
    type_text(&mut h, "X");
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "kept behind the waiting step");
    (h, steps, now, relay, bob)
}

/// Someone else's step pausing the window and ending does not let the typing pass the own step
/// that still waits (K-1).
#[test]
fn a_pause_ending_keeps_the_typing_behind_the_own_waiting_step() {
    let (mut h, steps, _now, relay, mut bob) = alice_waits_for_her_step();
    steps.pause(0.0, bobs_step(24, "layout", 10_000));
    h.step();
    steps.land(100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!h.state().live_paused(), "Bob's step is over");
    assert!(!first_para(&mut h).starts_with('X'), "the typing still waits for the own step");
    steps.run_waiting(200.0, Ok(json!({})));
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with('X'), "then it lands, after the step");
}

/// A machine that reports runs is waited for, however long it shows nothing open; steps going
/// off lets the typing go (K-2).
#[test]
fn a_machine_that_reports_runs_is_waited_for_until_it_does_or_steps_are_off() {
    let (mut h, steps, now, relay, mut bob) = alice_waits_for_her_step();
    steps.let_go();
    now.set(10_000.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "no grace release for a machine that reports runs");
    steps.set_steps_off(Some(StepsOff::NoSaver));
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with('X'), "steps are off: the typing goes");
}

/// While the own step command waits and the machine shows nothing open, the bar still says
/// what the typing waits for; a machine that never reports the run lets it go at the backstop,
/// counted from when it last showed a step open (L-1).
#[test]
fn the_own_wait_shows_in_the_bar_and_ends_at_the_backstop() {
    let (mut h, steps, now, relay, mut bob) = alice_waits_for_her_step();
    steps.let_go();
    settle(&relay, &mut h, &mut bob);
    assert!(has_label(&h, "Waiting for Bob's change…"), "the bar shows the wait, with the last holder");
    now.set(5_000.0);
    steps.ask(5_000.0, "format", false);
    steps.deny(5_000.0, "Carol");
    settle(&relay, &mut h, &mut bob);
    steps.let_go();
    now.set(5_000.0 + OWN_WAIT_BACKSTOP_MS - 100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "within the backstop after it last showed open");
    assert!(has_label(&h, "Waiting for Carol's change…"), "still shown, with the last holder seen");
    now.set(5_000.0 + OWN_WAIT_BACKSTOP_MS + 100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with('X'), "after it: released");
    assert!(!has_label(&h, "Waiting for Carol's change…"), "and the bar is gone");
}

/// A machine that does not report runs keeps the typing only for the grace after it last showed
/// a step open, counted from then, not from the start of the wait (K-2).
#[test]
fn without_reported_runs_the_grace_counts_from_the_last_busy_pump() {
    let (mut h, steps, now, relay, mut bob) = alice_waits_for_her_step();
    steps.silent_runs();
    now.set(5_000.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "the own step still shows open");
    steps.let_go();
    now.set(5_000.0 + OWN_WAIT_GRACE_MS - 100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(!first_para(&mut h).starts_with('X'), "within the grace after it last showed open");
    now.set(5_000.0 + OWN_WAIT_GRACE_MS + 100.0);
    settle(&relay, &mut h, &mut bob);
    assert!(first_para(&mut h).starts_with('X'), "after it: released");
}

// ---------------------------------------------------------------------------------------------
// The window on its own link's step machine (the WM merge: W2 over W1 over craft-live), in a
// room that keeps the step rules. No stub.

/// Another editor (`steps`), the document service (`step`) or an old editor (no capability).
struct Peer {
    s: wordcraft_engine::Session,
    le: wordcraft_live::LiveEditing<wordcraft_live::testing::MemHub>,
}

impl Peer {
    fn join(relay: &MemRelay, uid: &str, caps: &[&str]) -> Peer {
        let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        let hub = relay.connect_with_caps(uid, uid, true, caps);
        let le = wordcraft_live::LiveEditing::start(hub, wordcraft_live::testing::ROOM, &crate::live::file(), "plan.docx", &mut s).unwrap();
        Peer { s, le }
    }
}

/// Alice's window on its own link, in a room with the step rules and a clock the relay shares.
fn alice_on_steps() -> (Harness<'static, WordApp>, MemRelay, Rc<Cell<f64>>) {
    let relay = MemRelay::with_steps();
    let now = Rc::new(Cell::new(1_000.0));
    let clock = Rc::clone(&now);
    relay.set_clock(move || clock.get());
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
    app.ui.language = "en".into();
    let hub = relay.connect_with_caps("alice", "Alice", true, &[craft_collab::CAP_STEPS]);
    app.start_live(Box::new(hub), wordcraft_live::testing::ROOM, &crate::live::file(), "plan.docx", Access::Edit).unwrap();
    let window = Rc::clone(&now);
    app.live_set_clock(Box::new(move || window.get()));
    let h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    (h, relay, now)
}

fn settle_steps(relay: &MemRelay, now: &Cell<f64>, h: &mut Harness<'static, WordApp>, peers: &mut [&mut Peer]) {
    for _ in 0..80 {
        h.step();
        for p in peers.iter_mut() {
            p.le.pump(&mut p.s);
        }
        now.set(now.get() + 10.0);
        if relay.quiet() && !h.state().live_paused() {
            break;
        }
    }
    for _ in 0..3 {
        h.step();
    }
}

/// Merge plan step 13: the room's own reasons reach the window's texts. No document service:
/// `no_saver`; an editor without steps: `old_peer`; switched off: `off`. Each refusal is shown
/// once, from its outcome (Q-4), and the command's own answer is a refusal, never `Ok` (review M-9).
#[test]
fn a_real_link_says_why_the_room_takes_no_steps() {
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob]);
    let r = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    settle_steps(&relay, &now, &mut h, &mut [&mut bob]);
    // No document service: today's per-command text, as before steps existed (design rows 18-19).
    let today = "Page setup is locked during live editing.";
    assert_eq!(r, Err(format!("not available: {today}")), "refused with today's text, never a raw code");
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    let mut old = Peer::join(&relay, "old", &[]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver, &mut old]);
    // A while later: the same failure again is shown again (W2 shows a repeat within its
    // announce gap once).
    now.set(now.get() + 10_000.0);
    let r = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    assert_eq!(r, Err(wordcraft_ui_egui::live::steps::OLD_CLIENT.to_string()), "the old editor's reason, in words");
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver, &mut old]);
    assert!(has_label(&h, wordcraft_ui_egui::live::steps::OLD_CLIENT), "an old editor: the holder reads why");
    relay.drop_link(old.le.hub());
    relay.steps_off(true);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    now.set(now.get() + 10_000.0);
    let r = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(r, Err(format!("not available: {today}")), "switched off: today's per-command text");
    assert!(!bob.s.doc.last_section.landscape, "no step ran");
}

/// Merge plan step 13: a step from the window runs on the link's own machine and reaches the
/// other editor, with no failure text; Undo of it runs as a step too.
#[test]
fn a_real_link_runs_a_step_and_its_undo() {
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let r = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    assert!(r.is_ok(), "{r:?}");
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(h.state().session.doc.last_section.landscape, "Alice's page turned");
    assert!(bob.s.doc.last_section.landscape, "and Bob's");
    assert!(!has_label(&h, FAILED));
    let r = h.state_mut().run("edit.undo", json!({}));
    assert!(r.is_ok(), "{r:?}");
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(!bob.s.doc.last_section.landscape, "the Undo reached Bob");
    assert!(!has_label(&h, FAILED));
}

/// Review R2-1: the frozen path on the real machine. Bob's step pauses Alice; her page is frozen
/// for the back-forward cache (the typing kept is sent, the machine is not told it is closing),
/// Bob's step lands, the page is restored, and Bob's next step pauses her again. Her typing is in
/// the room once (no double replay), the stale pause of the first step leaks no event into the
/// second, and nothing is reported as failed.
#[test]
fn a_frozen_page_on_the_real_machine_pauses_again_with_no_double_replay_or_stale_resume() {
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let text_of = |p: &Peer| p.s.doc.body.iter().filter_map(|b| b.as_para()).map(|q| q.text.clone()).collect::<Vec<_>>().join("\n");
    let paused_by_bob = |h: &mut Harness<'static, WordApp>, bob: &mut Peer, now: &Cell<f64>, value: &str| {
        assert!(bob.le.run(&mut bob.s, "layout.orientation", &json!({"value": value})).is_ok());
        for _ in 0..200 {
            // Only Alice runs: Bob has asked, and has not heard the grant yet, so his step
            // waits while hers shows the pause.
            h.step();
            now.set(now.get() + 10.0);
            if h.state().live_paused() {
                return;
            }
        }
        panic!("Alice never paused for Bob's step");
    };
    caret(&mut h, 0, 0);
    paused_by_bob(&mut h, &mut bob, &now, "landscape");
    type_text(&mut h, "Q");
    assert!(!first_para(&mut h).starts_with('Q'), "kept while paused");
    h.state_mut().live_page_frozen();
    assert!(first_para(&mut h).starts_with('Q'), "the kept typing went in at once");
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(bob.s.doc.last_section.landscape, "Bob's step landed");
    assert_eq!(text_of(&bob).matches('Q').count(), 1, "Q reached the room once: {}", text_of(&bob));
    assert!(!h.state().live_paused(), "the first pause is over");
    // Restored and shown.
    h.state_mut().live_page_hidden(false);
    paused_by_bob(&mut h, &mut bob, &now, "portrait");
    type_text(&mut h, "R");
    assert!(!first_para(&mut h).contains('R'), "the page pauses again for the next step");
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(!bob.s.doc.last_section.landscape, "Bob's second step landed");
    for (who, t) in [("Alice", alice_text(&mut h)), ("Bob", text_of(&bob))] {
        assert_eq!((t.matches('Q').count(), t.matches('R').count()), (1, 1), "{who}: each typed once: {t}");
    }
    assert!(!has_label(&h, FAILED));
    assert!(!h.state().live_paused());
}

// ---------------------------------------------------------------------------------------------
// Review R-1: a gesture kept in the window's pause queue keeps to what it was aimed at.

fn tables_of(d: &wordcraft_doc::Document) -> Vec<wordcraft_doc::Table> {
    d.body.iter().filter_map(|b| b.as_table()).cloned().collect()
}

/// The page points of a drag on the first column border of the first table, from Alice's layout.
fn column_drag(h: &mut Harness<'static, WordApp>) -> serde_json::Value {
    use wordcraft_engine::layout::Placed;
    let layout = h.state_mut().session.layout();
    let c = layout.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Cell { rect, row: 0, cell: 0, covered: false, .. } => Some(*rect),
            _ => None,
        })
        .expect("the first cell is on page 0");
    let y = c.y + c.h / 2.0;
    json!({"page": 0, "x": c.right() + 1.0, "y": y, "toX": c.right() + 31.0, "toY": y})
}

/// Alice's drag on a column border is made while Bob's step holds the lock (her window is
/// paused and keeps it); Bob's step moves the page; when her drag is replayed it must still
/// change the column she aimed at: the table ends up as when the drag is made after his step.
#[test]
fn a_drag_kept_in_the_pause_hits_the_table_it_was_aimed_at() {
    let margins = json!({"top": 136, "bottom": 72, "left": 120, "right": 72});
    let go = |kept: bool| {
        let (mut h, relay, now) = alice_on_steps();
        let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
        let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
        settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        caret(&mut h, 0, 0);
        assert!(h.state_mut().run("insert.table", json!({"rows": 3, "cols": 3})).is_ok());
        settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        let t = h.state().session.doc.body.iter().position(|b| b.as_table().is_some()).expect("the table");
        let cell = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 0, 0, 0]), 0);
        h.state_mut().session.sel = Selection { anchor: cell.clone(), focus: cell };
        let first_x = column_drag(&mut h)["x"].as_f64().unwrap();
        assert!(bob.le.run(&mut bob.s, "layout.margins", &margins).is_ok());
        if kept {
            // Only Alice runs until she pauses for Bob's step; her drag is kept.
            for _ in 0..200 {
                h.step();
                now.set(now.get() + 10.0);
                if h.state().live_paused() {
                    break;
                }
            }
            assert!(h.state().live_paused(), "Alice paused for Bob's step");
            let params = column_drag(&mut h);
            let r = h.state_mut().run("table.resizeDrag", params).unwrap();
            assert!(is_queued(&r), "the drag is kept: {r}");
            settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        } else {
            settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
            h.state_mut().session.sel = Selection {
                anchor: Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 0, 0, 0]), 0),
                focus: Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 0, 0, 0]), 0),
            };
            let params = column_drag(&mut h);
            assert!(h.state_mut().run("table.resizeDrag", params).is_ok());
            settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        }
        assert!(!has_label(&h, FAILED), "no failure shown");
        assert!((column_drag(&mut h)["x"].as_f64().unwrap() - first_x).abs() > 1.0, "the page moved");
        (tables_of(&h.state().session.doc), tables_of(&bob.s.doc), tables_of(&saver.s.doc))
    };
    let (kept, kept_bob, kept_saver) = go(true);
    let (direct, _, _) = go(false);
    assert_eq!(kept, direct, "the kept drag changed the column it was aimed at");
    assert_eq!(kept_bob, kept, "Bob shows the same table");
    assert_eq!(kept_saver, kept, "so does the saver, which writes the file");
}

// ---------------------------------------------------------------------------------------------
// Review R-2: a held arrow key nudges a floating picture once, not once per key repeat.

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn arrow(h: &mut Harness<'static, WordApp>, pressed: bool, repeat: bool) {
    h.input_mut().events.push(egui::Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE });
}

fn objects_of(d: &wordcraft_doc::Document) -> Vec<wordcraft_doc::InlineObject> {
    d.body.iter().filter_map(|b| b.as_para()).flat_map(|p| p.objects.clone()).collect()
}

fn step_ops(relay: &MemRelay) -> usize {
    relay.ops().iter().filter(|m| matches!(m, craft_collab::ServerMsg::Op { step: Some(_), .. })).count()
}

/// Alice with a floating picture selected, Bob and the saver in the room.
fn alice_with_floating_picture() -> (Harness<'static, WordApp>, MemRelay, Rc<Cell<f64>>, Peer, Peer) {
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let len = h.state().session.doc.body[0].as_para().unwrap().text.len();
    caret(&mut h, 0, len);
    assert!(h.state_mut().run("insert.picture", json!({"data": PIXEL})).is_ok());
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let at = h.state().session.doc.body[0].as_para().unwrap().text.find('\u{FFFC}').expect("the picture");
    h.state_mut().session.sel = Selection { anchor: Pos::body(0, at), focus: Pos::body(0, at + '\u{FFFC}'.len_utf8()) };
    assert!(h.state_mut().run("arrange.wrap", json!({"wrap": "square"})).is_ok());
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    h.state_mut().session.sel = Selection { anchor: Pos::body(0, at), focus: Pos::body(0, at + '\u{FFFC}'.len_utf8()) };
    h.step();
    (h, relay, now, bob, saver)
}

/// Twenty key repeats and the release: at most two steps, and the picture is where twenty
/// single nudges put it, for Alice, Bob and the saver.
#[test]
fn twenty_rapid_nudges_are_at_most_two_steps_and_land_where_twenty_single_ones_do() {
    let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
    let mut single = wordcraft_engine::Session::new(h.state().session.doc.clone());
    single.sel = h.state().session.sel.clone();
    for _ in 0..20 {
        // The step of one arrow key (objects.rs NUDGE).
        single.run("arrange.nudge", &json!({"dx": 6.0, "dy": 0.0})).unwrap();
    }
    let before = objects_of(&h.state().session.doc);
    assert_ne!(objects_of(&single.doc), before, "twenty nudges move the picture");
    let ops = step_ops(&relay);
    for i in 0..20 {
        arrow(&mut h, true, i > 0);
        h.step();
    }
    assert_eq!(objects_of(&h.state().session.doc), before, "nothing is sent while the key is held");
    arrow(&mut h, false, false);
    h.step();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let sent = step_ops(&relay) - ops;
    assert!((1..=2).contains(&sent), "{sent} step ops for twenty nudges");
    let want = objects_of(&single.doc);
    assert_eq!(objects_of(&h.state().session.doc), want, "Alice");
    assert_eq!(objects_of(&bob.s.doc), want, "Bob");
    assert_eq!(objects_of(&saver.s.doc), want, "the saver, which writes the file");
    assert!(!has_label(&h, FAILED));
}

/// A key still held is sent about 150 ms after its last repeat.
#[test]
fn a_held_arrow_key_sends_its_nudge_after_the_pause_in_the_repeats() {
    let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
    let before = objects_of(&h.state().session.doc);
    for i in 0..5 {
        arrow(&mut h, true, i > 0);
        h.step();
    }
    assert_eq!(objects_of(&h.state().session.doc), before, "kept while the repeats come");
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.step();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_ne!(objects_of(&h.state().session.doc), before, "sent after the pause");
    assert_eq!(objects_of(&bob.s.doc), objects_of(&h.state().session.doc));
}

// ---------------------------------------------------------------------------------------------
// W4 integration begin

/// W4a R1-4: the Page Setup dialog's OK with margins, orientation and size changed is ONE step
/// under live editing (it was one per command), and one Undo puts all three back, on Alice, Bob
/// and in the file the saver writes.
#[test]
fn page_setup_ok_is_one_step_and_one_undo_under_live_editing() {
    use wordcraft_engine::cmd::page::sect;
    use wordcraft_ui_egui::dialogs::Dialog;
    let ppu = wordcraft_ui_egui::options::unit().pt_per_unit();
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let shape = |s: &wordcraft_engine::Session| {
        let x = sect(s);
        (x.page_w.round(), x.page_h.round(), x.landscape, x.margin_top.round(), x.margin_left.round())
    };
    let saved = |saver: &mut Peer| {
        let state = saver.le.checkpoint().unwrap();
        let doc = saver.le.saved_document(&saver.s, &state).unwrap();
        let x = &doc.last_section;
        (x.page_w.round(), x.page_h.round(), x.landscape, x.margin_top.round(), x.margin_left.round())
    };
    let original = shape(&h.state().session);
    assert!(!original.2, "a portrait page to begin with");

    h.state_mut().run("ui.dialog", json!({"name": "pageSetup"})).unwrap();
    h.run_steps(3);
    let Some(Dialog::PageSetup { paper, landscape, top, left, .. }) = h.state_mut().dialog.as_mut() else { panic!("no page setup dialog") };
    // A new size (700 x 500 pt, so wide: landscape), new margins.
    *paper = (700.0 / ppu, 500.0 / ppu);
    *landscape = true;
    *top = 60.0 / ppu;
    *left = 80.0 / ppu;
    h.run_steps(2);
    let ops = step_ops(&relay);
    h.get_by_label("OK").click();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(h.state().dialog.is_none(), "the dialog closed");
    assert!(!has_label(&h, FAILED));
    let changed = (700.0, 500.0, true, 60.0, 80.0);
    assert_eq!(step_ops(&relay) - ops, 1, "OK is one step op");
    assert_eq!(shape(&h.state().session), changed, "Alice");
    assert_eq!(shape(&bob.s), changed, "Bob");
    assert_eq!(saved(&mut saver), changed, "the saver's file");

    let ops = step_ops(&relay);
    assert!(h.state_mut().run("edit.undo", json!({})).is_ok());
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(!has_label(&h, FAILED));
    assert_eq!(step_ops(&relay) - ops, 1, "one Undo is one step op");
    assert_eq!(shape(&h.state().session), original, "one Undo put size, orientation and margins back: Alice");
    assert_eq!(shape(&bob.s), original, "Bob");
    assert_eq!(saved(&mut saver), original, "the saver's file");
}

/// A pointer press and release at `at`, through the window's input.
fn click(h: &mut Harness<'static, WordApp>, at: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.step();
    h.input_mut().events.push(button(true));
    h.step();
    h.input_mut().events.push(button(false));
    h.step();
}

/// The text of the first paragraph, where the picture is anchored.
fn picture_at(h: &Harness<'static, WordApp>) -> usize {
    h.state().session.doc.body[0].as_para().unwrap().text.find('\u{FFFC}').expect("the picture")
}

/// W4c N-2: a click made while an arrow key is still held (or within the debounce) must not take
/// the summed nudge away from the picture it was made for: it goes to that picture first.
/// Clicks on text (which set the selection directly, never through a command) and on another
/// picture are both covered.
#[test]
fn a_click_while_an_arrow_is_held_sends_the_nudge_to_the_first_picture() {
    for on_picture in [false, true] {
        let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
        if on_picture {
            // A second floating picture, put well to the right of the first.
            let first = picture_at(&h);
            let len = h.state().session.doc.body[0].as_para().unwrap().text.len();
            caret(&mut h, 0, len);
            assert!(h.state_mut().run("insert.picture", json!({"data": PIXEL})).is_ok());
            settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
            let second = h.state().session.doc.body[0].as_para().unwrap().text.rfind('\u{FFFC}').expect("the second picture");
            assert_ne!(first, second);
            h.state_mut().session.sel = Selection { anchor: Pos::body(0, second), focus: Pos::body(0, second + '\u{FFFC}'.len_utf8()) };
            assert!(h.state_mut().run("arrange.wrap", json!({"wrap": "square"})).is_ok());
            assert!(h.state_mut().run("arrange.nudge", json!({"dx": 250.0, "dy": 0.0})).is_ok());
            settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
            h.state_mut().session.sel = Selection { anchor: Pos::body(0, first), focus: Pos::body(0, first + '\u{FFFC}'.len_utf8()) };
            h.step();
        }
        let first = picture_at(&h);
        // What three nudges of the first picture make.
        let mut single = wordcraft_engine::Session::new(h.state().session.doc.clone());
        single.sel = Selection { anchor: Pos::body(0, first), focus: Pos::body(0, first + '\u{FFFC}'.len_utf8()) };
        for _ in 0..3 {
            single.run("arrange.nudge", &json!({"dx": 6.0, "dy": 0.0})).unwrap();
        }
        let want = objects_of(&single.doc);
        let before = objects_of(&h.state().session.doc);
        assert_ne!(want, before);
        for i in 0..3 {
            arrow(&mut h, true, i > 0);
            h.step();
        }
        assert_eq!(objects_of(&h.state().session.doc), before, "the nudge is still waiting");
        // The click: on the other picture, or on text far from the pictures.
        let target = if on_picture {
            let layout = h.state_mut().session.layout();
            let second = h.state().session.doc.body[0].as_para().unwrap().text.rfind('\u{FFFC}').unwrap();
            let rect = layout.pages[0]
                .items
                .iter()
                .find_map(|it| match it {
                    wordcraft_engine::layout::Placed::Image { rect, off, .. } if *off == second => Some(*rect),
                    _ => None,
                })
                .expect("the second picture is on page 0");
            wordcraft_ui_egui::canvas::page_to_screen(h.state_mut(), 0, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0).unwrap()
        } else {
            wordcraft_ui_egui::canvas::page_to_screen(h.state_mut(), 0, 300.0, 600.0).unwrap()
        };
        click(&mut h, target);
        settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        assert!(!has_label(&h, FAILED));
        let moved = objects_of(&h.state().session.doc);
        // The second picture is where the test put it; the first has moved by the three nudges.
        assert_eq!(moved, want, "on_picture={on_picture}: the nudge landed on the first picture");
        assert_eq!(objects_of(&bob.s.doc), want, "Bob");
        assert_eq!(objects_of(&saver.s.doc), want, "the saver");
    }
}

/// W4c N-1: while an arrow key is held under live editing the nudge is sent at most every 300 ms,
/// so the picture visibly moves during a long hold; a one second hold is no more than five step
/// ops and the final position is where the same number of single nudges put it.
#[test]
fn a_one_second_hold_moves_the_picture_during_the_hold_in_at_most_five_steps() {
    let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
    let mut single = wordcraft_engine::Session::new(h.state().session.doc.clone());
    single.sel = h.state().session.sel.clone();
    let before = objects_of(&h.state().session.doc);
    let ops = step_ops(&relay);
    let start = std::time::Instant::now();
    let mut repeats = 0;
    let mut moved_before_release = false;
    while start.elapsed() < std::time::Duration::from_millis(1000) {
        arrow(&mut h, true, repeats > 0);
        repeats += 1;
        h.step();
        for p in [&mut bob, &mut saver] {
            p.le.pump(&mut p.s);
        }
        now.set(now.get() + 33.0);
        moved_before_release |= objects_of(&h.state().session.doc) != before;
        std::thread::sleep(std::time::Duration::from_millis(33));
    }
    assert!(moved_before_release, "the picture moved while the key was still held ({repeats} repeats)");
    arrow(&mut h, false, false);
    h.step();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let sent = step_ops(&relay) - ops;
    // The window's clock is the real one (`clock::now_ms`), so a slow host can only stretch the
    // frames and make fewer flushes, never more: the upper bound is exact, and the lower one only
    // needs the release flush (that the picture moved during the hold is asserted above).
    assert!((1..=5).contains(&sent), "{sent} step ops for a one second hold");
    for _ in 0..repeats {
        single.run("arrange.nudge", &json!({"dx": 6.0, "dy": 0.0})).unwrap();
    }
    let want = objects_of(&single.doc);
    assert_eq!(objects_of(&h.state().session.doc), want, "Alice: every repeat counted");
    assert_eq!(objects_of(&bob.s.doc), want, "Bob");
    assert_eq!(objects_of(&saver.s.doc), want, "the saver");
    assert!(!has_label(&h, FAILED));
}

/// W4c M-5: a column resize made with the real mouse (press on the border, moves, release)
/// through the window's input path, under live editing: one step op, the same table on every
/// editor and in the saver's file, and one Undo puts it back.
#[test]
fn a_column_border_drag_with_the_mouse_is_one_step_under_live_editing() {
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    caret(&mut h, 0, 0);
    assert!(h.state_mut().run("insert.table", json!({"rows": 2, "cols": 3})).is_ok());
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let t = h.state().session.doc.body.iter().position(|b| b.as_table().is_some()).expect("the table");
    let cell = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t as u32, 0, 0, 0]), 0);
    h.state_mut().session.sel = Selection { anchor: cell.clone(), focus: cell };
    h.step();
    let original = tables_of(&h.state().session.doc);
    let rect = {
        use wordcraft_engine::layout::Placed;
        let layout = h.state_mut().session.layout();
        layout.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Cell { rect, row: 0, cell: 0, covered: false, .. } => Some(*rect),
                _ => None,
            })
            .expect("the first cell is on page 0")
    };
    let y = rect.y + rect.h / 2.0;
    let start = wordcraft_ui_egui::canvas::page_to_screen(h.state_mut(), 0, rect.right(), y).unwrap();
    let end = wordcraft_ui_egui::canvas::page_to_screen(h.state_mut(), 0, rect.right() + 30.0, y).unwrap();
    let button = |at: egui::Pos2, pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let ops = step_ops(&relay);
    h.input_mut().events.push(egui::Event::PointerMoved(start));
    h.step();
    h.step();
    h.input_mut().events.push(button(start, true));
    h.step();
    for k in 1..=5 {
        h.input_mut().events.push(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 5.0)));
        h.step();
    }
    assert_eq!(tables_of(&h.state().session.doc), original, "the table waits for the release");
    assert_eq!(step_ops(&relay), ops, "nothing is sent while dragging");
    h.input_mut().events.push(button(end, false));
    h.step();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(!has_label(&h, FAILED), "no failure shown");
    assert_eq!(step_ops(&relay) - ops, 1, "the drag is one step op");
    let resized = tables_of(&h.state().session.doc);
    assert_ne!(resized, original, "the column changed");
    assert_eq!(tables_of(&bob.s.doc), resized, "Bob shows the same table");
    assert_eq!(tables_of(&saver.s.doc), resized, "so does the saver, which writes the file");
    let state = saver.le.checkpoint().unwrap();
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert_eq!(tables_of(&saved), resized, "and the file it saved");
    let ops = step_ops(&relay);
    assert!(h.state_mut().run("edit.undo", json!({})).is_ok());
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(step_ops(&relay) - ops, 1, "one Undo");
    assert_eq!(tables_of(&h.state().session.doc), original, "the Undo put the table back");
    assert_eq!(tables_of(&bob.s.doc), original, "on Bob too");
}

/// Review I-1: while a peer's step pauses the window, the 300 ms max-hold flush does not queue a
/// nudge every 300 ms: the nudge keeps summing and goes once when input resumes. A peer step is
/// open for two seconds of a three second hold.
#[test]
fn a_held_arrow_during_a_peers_step_queues_at_most_one_nudge_and_lands_right() {
    let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
    let mut single = wordcraft_engine::Session::new(h.state().session.doc.clone());
    single.sel = h.state().session.sel.clone();
    let ops = step_ops(&relay);
    let start = std::time::Instant::now();
    let (mut repeats, mut paused_seen, mut max_queued, mut bob_started, mut bob_done) = (0, false, 0, false, false);
    while start.elapsed() < std::time::Duration::from_millis(3000) {
        let ms = start.elapsed().as_millis();
        if !bob_started && ms >= 200 {
            // Bob asks for a step; granted at the relay, but he does not pump again, so it stays open.
            assert!(bob.le.run(&mut bob.s, "layout.margins", &json!({"top": 80})).is_ok());
            bob.le.pump(&mut bob.s);
            bob_started = true;
        }
        if bob_started && !bob_done && ms >= 2200 {
            bob_done = true;
        }
        arrow(&mut h, true, repeats > 0);
        repeats += 1;
        h.step();
        saver.le.pump(&mut saver.s);
        if !bob_started || bob_done {
            bob.le.pump(&mut bob.s);
        }
        now.set(now.get() + 33.0);
        paused_seen |= h.state().live_paused();
        if h.state().live_paused() {
            max_queued = max_queued.max(h.state().live_queued());
        }
        std::thread::sleep(std::time::Duration::from_millis(33));
    }
    assert!(paused_seen, "Bob's step paused Alice");
    assert!(max_queued <= 1, "{max_queued} nudges queued during the pause");
    arrow(&mut h, false, false);
    h.step();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert!(!has_label(&h, FAILED));
    for _ in 0..repeats {
        single.run("arrange.nudge", &json!({"dx": 6.0, "dy": 0.0})).unwrap();
    }
    let want = objects_of(&single.doc);
    assert_eq!(objects_of(&h.state().session.doc), want, "Alice: every repeat counted");
    assert_eq!(objects_of(&bob.s.doc), want, "Bob");
    assert_eq!(objects_of(&saver.s.doc), want, "the saver");
    let sent = step_ops(&relay) - ops;
    assert!(sent <= 7, "{sent} step ops (Bob's one, the nudges before and after the pause, at most one for it)");
}

/// Review I-3: every field the Page Setup dialog sets travels in the one live step, none is
/// dropped (mirror margins, odd/even pages, first page, grid, right to left, vertical
/// alignment); an OK with no change sends nothing; a refused command applies nothing.
#[test]
fn page_setup_ok_carries_every_dialog_field_under_live_editing() {
    use wordcraft_ui_egui::dialogs::Dialog;
    let ppu = wordcraft_ui_egui::options::unit().pt_per_unit();
    let (mut h, relay, now) = alice_on_steps();
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    type Change = Box<dyn Fn(&mut Dialog)>;
    let cases: Vec<(&str, Change)> = vec![
        (
            "mirror",
            Box::new(|d| {
                if let Dialog::PageSetup { mirror, .. } = d {
                    *mirror = true
                }
            }),
        ),
        (
            "odd/even",
            Box::new(|d| {
                if let Dialog::PageSetup { odd_even, .. } = d {
                    *odd_even = true
                }
            }),
        ),
        (
            "first page",
            Box::new(|d| {
                if let Dialog::PageSetup { first_page, .. } = d {
                    *first_page = true
                }
            }),
        ),
        (
            "grid",
            Box::new(|d| {
                if let Dialog::PageSetup { grid, .. } = d {
                    *grid = (1, 30, grid.2)
                }
            }),
        ),
        (
            "right to left",
            Box::new(|d| {
                if let Dialog::PageSetup { rtl, .. } = d {
                    *rtl = true
                }
            }),
        ),
        (
            "vertical align",
            Box::new(|d| {
                if let Dialog::PageSetup { valign, .. } = d {
                    *valign = wordcraft_doc::section::PageVAlign::Center
                }
            }),
        ),
    ];
    let state =
        |s: &wordcraft_engine::Session| (wordcraft_engine::cmd::page::sect(s), s.doc.settings.mirror_margins, s.doc.settings.even_odd_headers);
    let ok = |h: &mut Harness<'static, WordApp>, change: &dyn Fn(&mut Dialog)| {
        h.state_mut().run("ui.dialog", json!({"name": "pageSetup"})).unwrap();
        h.run_steps(3);
        change(h.state_mut().dialog.as_mut().expect("the dialog"));
        h.run_steps(2);
        h.get_by_label("OK").click();
    };
    for (what, change) in &cases {
        let ops = step_ops(&relay);
        ok(&mut h, change.as_ref());
        settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        assert!(h.state().dialog.is_none(), "{what}: the dialog closed");
        assert!(!has_label(&h, FAILED), "{what}");
        assert_eq!(step_ops(&relay) - ops, 1, "{what}: OK is one step op");
        assert_eq!(state(&bob.s), state(&h.state().session), "{what}: Bob has what Alice has");
        assert_eq!(state(&saver.s), state(&h.state().session), "{what}: so has the saver");
    }
    let (sect, mirror, odd_even) = state(&h.state().session);
    assert!(mirror && odd_even && sect.title_page && sect.rtl, "{sect:?}");
    assert!(sect.doc_grid.is_some());
    assert_eq!(sect.valign, wordcraft_doc::section::PageVAlign::Center);

    // OK with nothing changed sends no step.
    let ops = step_ops(&relay);
    ok(&mut h, &|_| {});
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(step_ops(&relay) - ops, 0, "no change, no step");

    // Margins that do not fit the page: nothing applied, the dialog says why and stays open.
    let before = state(&h.state().session);
    ok(&mut h, &|d| {
        if let Dialog::PageSetup { top, bottom, .. } = d {
            (*top, *bottom) = (500.0 / ppu, 500.0 / ppu);
        }
    });
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(step_ops(&relay) - ops, 0, "a refused OK sends nothing");
    assert_eq!(state(&h.state().session), before, "and applies nothing");
    assert_eq!(state(&bob.s), before);
    assert!(matches!(&h.state().dialog, Some(Dialog::PageSetup { message, .. }) if !message.is_empty()), "the dialog says why");
}

/// Review M-4: a pending arrow-key nudge is sent before a `file.*` command and when the page
/// closes or freezes, not lost.
#[test]
fn a_pending_nudge_is_sent_before_a_file_command_and_when_the_page_closes() {
    for what in ["file.save", "closing", "frozen"] {
        let (mut h, relay, now, mut bob, mut saver) = alice_with_floating_picture();
        let mut single = wordcraft_engine::Session::new(h.state().session.doc.clone());
        single.sel = h.state().session.sel.clone();
        let before = objects_of(&h.state().session.doc);
        for i in 0..3 {
            arrow(&mut h, true, i > 0);
            h.step();
        }
        assert_eq!(objects_of(&h.state().session.doc), before, "{what}: the nudge is still waiting");
        match what {
            "file.save" => {
                let _ = h.state_mut().run("file.save", json!({}));
            }
            "closing" => h.state_mut().live_page_closing(),
            _ => h.state_mut().live_page_frozen(),
        }
        settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
        for _ in 0..3 {
            single.run("arrange.nudge", &json!({"dx": 6.0, "dy": 0.0})).unwrap();
        }
        let want = objects_of(&single.doc);
        assert_eq!(objects_of(&h.state().session.doc), want, "{what}: Alice");
        assert_eq!(objects_of(&bob.s.doc), want, "{what}: Bob got the nudge");
        assert_eq!(objects_of(&saver.s.doc), want, "{what}: the saver");
    }
}

/// Review M-1: the relay drops while the window's own step waits for the lock, with a selection
/// move and a key queued behind it. Nothing deadlocks, the queue drains or clears, no keystroke
/// is lost (it is in Alice's text), and caret commands run again.
#[test]
fn the_relay_dropping_while_the_own_step_waits_loses_no_key_and_frees_the_queue() {
    let relay = MemRelay::with_steps();
    let now = Rc::new(Cell::new(1_000.0));
    let clock = Rc::clone(&now);
    relay.set_clock(move || clock.get());
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
    app.ui.language = "en".into();
    let hub = relay.connect_with_caps("alice", "Alice", true, &[craft_collab::CAP_STEPS]);
    app.start_live(Box::new(hub.clone()), wordcraft_live::testing::ROOM, &crate::live::file(), "plan.docx", Access::Edit).unwrap();
    let window = Rc::clone(&now);
    app.live_set_clock(Box::new(move || window.get()));
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    let mut bob = Peer::join(&relay, "bob", &[craft_collab::CAP_STEPS]);
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    // Bob holds the lock (asked, granted, not pumped again), so Alice's own step has to wait.
    assert!(bob.le.run(&mut bob.s, "layout.margins", &json!({"top": 80})).is_ok());
    bob.le.pump(&mut bob.s);
    for _ in 0..3 {
        h.step();
        saver.le.pump(&mut saver.s);
        now.set(now.get() + 10.0);
    }
    caret(&mut h, 0, 0);
    let r = h.state_mut().run("layout.orientation", json!({"value": "landscape"}));
    assert!(r.is_ok(), "{r:?}");
    // Behind it: a selection move and a key.
    h.state_mut().run("caret.right", json!({})).unwrap();
    let r = h.state_mut().run("text.insert", json!({"text": "k"}));
    assert!(r.is_ok(), "{r:?}");
    assert!(h.state().live_queued() >= 1, "input waits behind the own step");
    relay.drop_link(&hub);
    for _ in 0..400 {
        h.step();
        saver.le.pump(&mut saver.s);
        now.set(now.get() + 100.0);
        if !h.state().live_paused() && h.state().live_queued() == 0 {
            break;
        }
    }
    assert_eq!(h.state().live_queued(), 0, "the queue drained or was cleared");
    assert!(alice_text_of(&h).contains('k'), "the key is not lost: {:?}", alice_text_of(&h));
    h.state_mut().run("caret.right", json!({})).unwrap();
    h.step();
    assert!(h.state().live_queued() == 0, "caret commands run at once again");
}

fn alice_text_of(h: &Harness<'static, WordApp>) -> String {
    h.state().session.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect::<Vec<_>>().join("\n")
}
// W4 integration end.

/// Review of OF, R2-1: while live, the Track Changes ON toggle and the tracked-only protection
/// choice are greyed out with the refusal's text; turning tracking off stays enabled.
#[test]
fn track_changes_on_and_tracked_only_are_greyed_out_while_live() {
    let (mut h, relay, now) = alice_on_steps();
    // A document service in the room: steps are available, so only the tracking rule greys it.
    let mut saver = Peer::join(&relay, wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut saver]);
    assert!(wordcraft_ui_egui::widgets::enabled(h.state(), "layout.orientation"), "other step commands are enabled");
    let text = "Comments and tracked changes are off during live editing.";
    {
        let app = h.state();
        assert!(!wordcraft_ui_egui::widgets::enabled(app, "review.trackChanges"), "the ON toggle is greyed out");
        assert_eq!(app.live_refuses_track_changes_on(), Some(text));
        assert_eq!(app.live_refuses_tracked_only(), Some(text));
    }
    h.state_mut().session.doc.settings.track_changes = true;
    assert!(wordcraft_ui_egui::widgets::enabled(h.state(), "review.trackChanges"), "turning it off stays enabled");
    assert_eq!(h.state().live_refuses_track_changes_on(), None);
    // Not live: nothing is greyed out.
    let plain = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
    assert!(wordcraft_ui_egui::widgets::enabled(&plain, "review.trackChanges"));
    assert_eq!((plain.live_refuses_track_changes_on(), plain.live_refuses_tracked_only()), (None, None));
}

// ---------------------------------------------------------------------------------------------
// Comment @mentions (MN1): the page hears of a mention once the room took the comment.

type Posted = Rc<std::cell::RefCell<Vec<wordcraft_ui_egui::mention::MentionOut>>>;

/// Services with a page that offers mentions and records what it is sent.
fn mention_page() -> (Services, Posted) {
    use wordcraft_ui_egui::mention::{MentionHost, MentionIn, MentionInbox};
    let posted: Posted = Rc::default();
    let log = Rc::clone(&posted);
    let inbox = MentionInbox::default();
    inbox.borrow_mut().push(MentionIn::Host { mentions: Some(true), focus_comment: None });
    let host = MentionHost {
        send: Box::new(move |out| {
            log.borrow_mut().push(out.clone());
            Ok(())
        }),
        inbox,
    };
    (Services { mentions: Some(host), ..Services::default() }, posted)
}

fn mention_sends(posted: &Posted) -> usize {
    posted.borrow().iter().filter(|o| matches!(o, wordcraft_ui_egui::mention::MentionOut::Send { .. })).count()
}

/// The room's file with one comment on "Hello".
fn commented_file() -> (Vec<u8>, u32) {
    let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello world\nSecond"));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 5) };
    let id = s.run("review.newComment", &json!({"text": "Look"})).unwrap()["id"].as_u64().unwrap() as u32;
    (wordcraft_engine::io::save_bytes("plan.docx", &s.doc).unwrap(), id)
}

/// Alice's window in a room that takes steps (a document service that saves, Bob), on the
/// stub machine so the test says when her step runs; the room's file has one comment.
fn alice_mentioning_on_stub(services: Services) -> (Harness<'static, WordApp>, StubSteps, Rc<Cell<f64>>, MemRelay, Vec<Peer>, u32) {
    let (bytes, _) = commented_file();
    let relay = MemRelay::with_steps();
    let now = Rc::new(Cell::new(1_000.0));
    let clock = Rc::clone(&now);
    relay.set_clock(move || clock.get());
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    app.ui.language = "en".into();
    let hub = relay.connect_with_caps("alice", "Alice", true, &[craft_collab::CAP_STEPS]);
    app.start_live(Box::new(hub), wordcraft_live::testing::ROOM, &bytes, "plan.docx", Access::Edit).unwrap();
    let window = Rc::clone(&now);
    app.live_set_clock(Box::new(move || window.get()));
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    let join = |uid: &str, caps: &[&str]| {
        let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        let le = wordcraft_live::LiveEditing::start(relay.connect_with_caps(uid, uid, true, caps), wordcraft_live::testing::ROOM, &bytes, "plan.docx", &mut s)
            .unwrap();
        Peer { s, le }
    };
    let mut peers = vec![join("bob", &[craft_collab::CAP_STEPS]), join(wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP])];
    {
        let mut refs: Vec<&mut Peer> = peers.iter_mut().collect();
        settle_steps(&relay, &now, &mut h, &mut refs);
    }
    let steps = StubSteps::new();
    h.state_mut().live_set_steps(Box::new(steps.clone()));
    let id = *h.state().session.doc.comments.keys().next().expect("the file's comment");
    (h, steps, now, relay, peers, id)
}

fn settle_peers(relay: &MemRelay, now: &Cell<f64>, h: &mut Harness<'static, WordApp>, peers: &mut [Peer]) {
    let mut refs: Vec<&mut Peer> = peers.iter_mut().collect();
    settle_steps(relay, now, h, &mut refs);
}

/// While the comment's step waits for the lock, nothing is posted; once it ran and nothing of
/// Alice's waits any more, the mention is posted once, and later frames post nothing more.
#[test]
fn a_mention_is_posted_once_after_its_step_ran_not_before() {
    use wordcraft_engine::mention::{Mention, of_comment};
    let (services, posted) = mention_page();
    let (mut h, steps, now, relay, mut peers, id) = alice_mentioning_on_stub(services);
    let ann = Mention::user("ann", "Ann Lee");
    let text = "@Ann Lee look";
    steps.busy("review.editComment");
    h.state_mut().mention_edit_comment(id, text, vec![ann.clone()]).unwrap();
    settle_peers(&relay, &now, &mut h, &mut peers);
    assert_eq!(mention_sends(&posted), 0, "the step waits for the lock: nothing is posted");
    // The machine runs it (the stub stands for the lock; the edit is what the step makes).
    h.state_mut().session.run("review.editComment", &json!({"id": id, "text": text, "mentions": [ann]})).unwrap();
    h.step();
    assert_eq!(mention_sends(&posted), 0, "ran, but the machine has not said so yet");
    steps.run_waiting(now.get(), Ok(json!({"id": id})));
    settle_peers(&relay, &now, &mut h, &mut peers);
    assert_eq!(of_comment(&h.state().session.doc, id).len(), 1);
    assert_eq!(mention_sends(&posted), 1, "posted once the step ran");
    settle_peers(&relay, &now, &mut h, &mut peers);
    assert_eq!(mention_sends(&posted), 1, "and only once");
}

/// A step that did not happen (refused) posts nothing.
#[test]
fn a_mention_whose_step_failed_is_not_posted() {
    use wordcraft_engine::mention::Mention;
    let (services, posted) = mention_page();
    let (mut h, steps, now, relay, mut peers, id) = alice_mentioning_on_stub(services);
    steps.busy("review.editComment");
    h.state_mut().mention_edit_comment(id, "@Ann Lee look", vec![Mention::user("ann", "Ann Lee")]).unwrap();
    steps.run_waiting(now.get(), Err("the step was refused".into()));
    settle_peers(&relay, &now, &mut h, &mut peers);
    settle_peers(&relay, &now, &mut h, &mut peers);
    assert_eq!(mention_sends(&posted), 0);
}

/// On the real step machine, with a document service that saves: the comment edit is a step,
/// Bob sees who is named, and the page hears of the mention once.
#[test]
fn a_mention_comment_is_a_room_step_and_is_posted_once() {
    use wordcraft_engine::mention::{Mention, of_comment};
    let relay = MemRelay::with_steps();
    let now = Rc::new(Cell::new(1_000.0));
    let clock = Rc::clone(&now);
    relay.set_clock(move || clock.get());
    let (services, posted) = mention_page();
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    app.ui.language = "en".into();
    let hub = relay.connect_with_caps("alice", "Alice", true, &[craft_collab::CAP_STEPS]);
    let (bytes, _) = commented_file();
    app.start_live(Box::new(hub), wordcraft_live::testing::ROOM, &bytes, "plan.docx", Access::Edit).unwrap();
    let window = Rc::clone(&now);
    app.live_set_clock(Box::new(move || window.get()));
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    let join = |uid: &str, caps: &[&str]| {
        let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        let le = wordcraft_live::LiveEditing::start(relay.connect_with_caps(uid, uid, true, caps), wordcraft_live::testing::ROOM, &bytes, "plan.docx", &mut s)
            .unwrap();
        Peer { s, le }
    };
    let mut bob = join("bob", &[craft_collab::CAP_STEPS]);
    let mut saver = join(wordcraft_live::SERVICE_UID, &[craft_collab::CAP_STEP]);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    let id = *h.state().session.doc.comments.keys().next().expect("the file's comment");
    h.state_mut().mention_edit_comment(id, "@Ann Lee look", vec![Mention::user("ann", "Ann Lee")]).unwrap();
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(of_comment(&bob.s.doc, id).len(), 1, "Bob sees who is named");
    assert_eq!(mention_sends(&posted), 1);
    settle_steps(&relay, &now, &mut h, &mut [&mut bob, &mut saver]);
    assert_eq!(mention_sends(&posted), 1, "once");
}
