//! W4 integration lane: tests for the follow-ups parked by the lane reviews.

use super::*;
use wordcraft_live::TRACKED_ONLY;

/// The paragraph of cell (0, 0) of the body table, at the start.
fn in_first_cell(e: &mut Ed) {
    let t = e.s.doc.body.iter().position(|b| b.as_para().is_none() && b.as_table().is_some()).expect("a table") as u32;
    e.s.sel = Selection::caret(Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t, 0, 0, 0]), 0));
}

/// Whether any paragraph of the body's first table is in a list.
fn cell_in_list(doc: &Document) -> bool {
    doc.body
        .iter()
        .filter_map(|b| b.as_table())
        .any(|_| doc.para(wordcraft_doc::StoryRef::Body, &first_cell_path(doc)).is_some_and(|p| p.props.numbering.is_some_and(|n| n.num != 0)))
}

fn first_cell_path(doc: &Document) -> wordcraft_doc::Path {
    let t = doc.body.iter().position(|b| b.as_table().is_some()).expect("a table") as u32;
    wordcraft_doc::Path(vec![t, 0, 0, 0])
}

/// W4d N-1: the live-step flag is cleared by a guard, so a panic inside the command cannot leave
/// it set for the next command.
#[test]
fn a_panic_inside_a_step_command_leaves_the_live_step_flag_clear() {
    let room = Room::new(&["One", "Two"]);
    let mut a = room.open("alice");
    let mut saver = room.open(SERVICE_UID);
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(!a.s.in_live_step(), "clear to begin with");
    {
        let mut g = wordcraft_live::LiveStepGuard::on(&mut a.s);
        assert!(g.in_live_step(), "set while the guard lives");
        let _ = &mut *g;
    }
    assert!(!a.s.in_live_step(), "cleared when the guard is dropped");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let g = wordcraft_live::LiveStepGuard::on(&mut a.s);
        assert!(g.in_live_step());
        panic!("a command panicked");
    }));
    assert!(result.is_err());
    assert!(!a.s.in_live_step(), "a panic does not leave the flag set");
}

/// W4b nit: Undo, Redo and a second Undo of a list in a table cell: every one goes through
/// (never refused), and every editor and the saver's file agree after each.
#[test]
fn a_second_undo_after_a_redo_of_a_list_in_a_table_cell_goes_through() {
    for id in ["para.bullets", "para.numbering"] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(1, 0);
        assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        in_first_cell(&mut a);
        assert!(a.run(id, json!({})), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(cell_in_list(&b.s.doc), "{id}: the list reached Bob");
        for round in 1..=2 {
            let ops = room.step_ops();
            assert!(a.run("edit.undo", json!({})), "{id}: undo {round}");
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            assert_eq!(a.le.take_step_failures(), vec![], "{id}: undo {round} is not refused");
            assert_eq!(room.step_ops(), ops + 1, "{id}: undo {round} went out");
            assert!(!cell_in_list(&a.s.doc) && !cell_in_list(&b.s.doc), "{id}: undo {round} took the list off");
            assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after undo {round}"));
            let ops = room.step_ops();
            assert!(a.run("edit.redo", json!({})), "{id}: redo {round}");
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            assert_eq!(a.le.take_step_failures(), vec![], "{id}: redo {round} is not refused");
            assert_eq!(room.step_ops(), ops + 1, "{id}: redo {round} went out");
            assert!(cell_in_list(&a.s.doc) && cell_in_list(&b.s.doc), "{id}: redo {round} brought the list back");
            assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after redo {round}"));
        }
        // The last word: an Undo after the second Redo.
        assert!(a.run("edit.undo", json!({})), "{id}: last undo");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{id}: the last undo is not refused");
        assert!(!cell_in_list(&b.s.doc));
        assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the last undo"));
    }
}

/// Review M-2: through `run_step` itself, a command that panics or fails leaves the live-step
/// flag clear. Commands the gate does not know run as steps (Generic), so two test commands do.
#[test]
fn a_step_command_that_panics_or_fails_leaves_the_live_step_flag_clear() {
    use wordcraft_engine::{CmdError, CommandSpec, Registry};
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    static BOOM_RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let boom = CommandSpec::new("test.boom", "Boom", "Test", |s, _| {
        assert!(s.in_live_step(), "the flag is set while a step command runs");
        BOOM_RAN.store(true, std::sync::atomic::Ordering::SeqCst);
        panic!("a step command panicked");
    });
    let fail = CommandSpec::new("test.fail", "Fail", "Test", |s, _| {
        assert!(s.in_live_step(), "the flag is set while a step command runs");
        Err(CmdError::Failed("a step command failed".into()))
    });
    a.s.registry = std::sync::Arc::new(Registry::new(vec![boom, fail]));
    assert!(wordcraft_live::class_of(&a.s.registry, "test.fail").is_step());
    // The error path: the flag is clear once the step has run.
    let _ = a.le.run(&mut a.s, "test.fail", &json!({}));
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(!a.s.in_live_step(), "an erroring step command leaves the flag clear");
    // The panic path.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = a.le.run(&mut a.s, "test.boom", &json!({}));
        settle(&room, &mut [&mut a, &mut saver]);
    }));
    // The engine may catch the panic itself or let it through: either way the flag is clear.
    let _ = r;
    assert!(BOOM_RAN.load(std::sync::atomic::Ordering::SeqCst), "the command ran, as a step, and panicked");
    assert!(!a.s.in_live_step(), "a panicking step command leaves the flag clear");
}

/// Opus review C-1: a step that turns Track Changes on keeps it paused in every window, so typing
/// after it is shared untracked and never refused; the saved file has it on.
#[test]
fn track_changes_turned_on_by_a_step_stays_paused_while_live() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.class("review.trackChanges").is_step());
    a.le.take_notices();
    b.le.take_notices();
    assert!(a.le.run(&mut a.s, "review.trackChanges", &json!({"value": true})).is_ok());
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "the toggle happened");
    for (who, e) in [("alice", &a), ("bob", &b), ("saver", &saver)] {
        assert!(!e.s.doc.settings.track_changes, "{who}: tracking stays paused in the window");
    }
    // Everyone's typing, the holder's included, is shared untracked.
    typing(&mut b, 1, " x");
    typing(&mut a, 0, " y");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&a.s.doc), ["One y", "Two x"]);
    assert_eq!(texts(&b.s.doc), ["One y", "Two x"]);
    assert!(a.le.take_notices().is_empty() && b.le.take_notices().is_empty(), "nothing was refused");
    assert!(a.s.doc.revisions.is_empty() && b.s.doc.revisions.is_empty());
    // The saved file has the room's value.
    let state = saver.le.checkpoint().unwrap();
    let saved = saver.le.document_from_checkpoint(&state).unwrap();
    assert!(saved.settings.track_changes, "the file tracks changes");
    assert_eq!(texts(&saved), ["One y", "Two x"]);
}

/// Opus review C-1: the same for protection that allows only tracked changes, set by a step: the
/// window becomes read-only with the notice, and never refuses keystroke by keystroke.
#[test]
fn tracked_only_protection_set_by_a_step_makes_the_windows_read_only() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.le.take_notices();
    b.le.take_notices();
    assert!(a.le.run(&mut a.s, "review.restrict", &json!({"mode": "trackedChanges"})).is_ok());
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    for (who, e) in [("alice", &mut a), ("bob", &mut b)] {
        assert!(!e.s.doc.settings.track_changes, "{who}: tracking stays paused");
        assert!(!e.le.editable(), "{who}: read-only");
        assert!(e.le.take_notices().contains(&TRACKED_ONLY.to_owned()), "{who} is told");
    }
    assert!(!b.run("text.insert", json!({"text": "x"})));
    assert_eq!(b.le.take_notices(), [TRACKED_ONLY.to_owned()]);
}

/// Opus review I-1: a command that only opens a dialog (the Page Setup launcher, Phonetic Guide
/// with no text) takes no step lock: no grant, nobody paused, and the dialog request is there at
/// once, not at a later pump.
#[test]
fn a_command_that_only_opens_a_dialog_takes_no_step() {
    for (id, open) in [("layout.pageSetup", "pageSetup"), ("format.phonetic", "phonetic")] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.class(id).is_step(), "{id} is a step command");
        a.s.ui_requests.clear();
        a.caret(0, 1);
        let r = a.le.run(&mut a.s, id, &json!({}));
        assert!(r.is_ok(), "{id}: {r:?}");
        assert!(a.s.ui_requests.iter().any(|q| q["open"] == open), "{id}: the dialog opens in the same call: {:?}", a.s.ui_requests);
        assert!(!room.held(), "{id}: no step lock");
        assert!(a.le.holding().is_none(), "{id}: no step in progress");
        b.pump();
        assert!(b.le.take_notices().is_empty());
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(room.step_ops(), 0, "{id}: no step op");
        assert_eq!(a.le.take_step_failures(), vec![], "{id}");
    }
}

/// Opus review M-1: the file written from a checkpoint is the file as opened with the
/// checkpoint's `extras`, not the saver's current document: a key first written by a step ordered
/// after the checkpoint is not in it.
#[test]
fn a_saved_file_leaves_out_a_key_first_written_after_the_checkpoint() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    let state = saver.le.checkpoint().unwrap();
    let styles = |d: &Document| d.styles.styles.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert!(a.run("styles.create", json!({"name": "Late style"})));
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(styles(&saver.s.doc).contains(&"Late style".to_owned()), "the saver's window has it");
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert!(!styles(&saved).contains(&"Late style".to_owned()), "the file at the checkpoint does not: {:?}", styles(&saved));
}
