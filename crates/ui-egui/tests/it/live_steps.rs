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
    FAILED, HolderPhase, MAKING, Pause, QUEUE_CAP, QUEUE_FULL, RESUMED, Release, Resume, StepFailure, StubSteps, UPDATED,
};
use wordcraft_ui_egui::{Services, WordApp};

use crate::live::{Bob, alice_set_up, alice_text, has_label, recorded_reports, settle, type_text};

/// Alice's window with the stub machine and a clock the test moves, joined with Bob.
fn alice_paused_by(services: Services) -> (Harness<'static, WordApp>, StubSteps, Rc<Cell<f64>>, MemRelay, Bob) {
    let relay = MemRelay::new();
    let bob = Bob::join(&relay);
    let steps = StubSteps::new();
    let now = Rc::new(Cell::new(0.0));
    let (machine, clock) = (steps.clone(), Rc::clone(&now));
    let (h, _hub) = alice_set_up(&relay, Access::Edit, true, services, move |app| {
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
    type_text(&mut h, "ab");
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
    assert_ne!(r, json!({"queued": true}));
    h.step();
    assert!(h.state().session.view.zoom > zoom, "zoom works during the pause");
    assert_ne!(h.state_mut().run("edit.copy", json!({})), Ok(json!({"queued": true})), "so does copy");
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
