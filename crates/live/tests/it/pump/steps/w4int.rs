//! W4 integration lane: tests for the follow-ups parked by the lane reviews.

use super::*;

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

/// Review of OF, C-1/I-2/I-3 (fix round 2): while live, a command that would turn Track Changes
/// on or set tracked-only protection is refused before any step, with the text the other tracked
/// features give. Typing is never refused, and the saved file keeps the file's own value.
#[test]
fn turning_track_changes_on_is_refused_while_live_and_typing_is_never_refused() {
    const TEXT: &str = "Comments and tracked changes are off during live editing.";
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = (a.le.take_notices(), b.le.take_notices());
    for params in [json!({"value": true}), json!({})] {
        let r = a.le.run(&mut a.s, "review.trackChanges", &params);
        assert!(matches!(&r, Err(e) if e.to_string().contains(TEXT)), "{params}: refused with the text: {r:?}");
        assert_eq!(a.le.take_notices(), [TEXT]);
    }
    for (id, params) in [("review.restrict", json!({"mode": "trackedChanges"})), ("file.protect", json!({"mode": "trackedChanges"}))] {
        let r = a.le.run(&mut a.s, id, &params);
        assert!(matches!(&r, Err(e) if e.to_string().contains(TEXT)), "{id}: refused with the text: {r:?}");
        let _ = a.le.take_notices();
    }
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(room.step_ops(), 0, "no step was taken");
    assert!(!room.held(), "no lock was taken");
    assert!(a.le.editable() && b.le.editable(), "nobody is read-only");
    // Turning it off stays allowed (and changes nothing here).
    assert!(a.le.run(&mut a.s, "review.trackChanges", &json!({"value": false})).is_ok());
    // Typing is shared untracked, never refused.
    typing(&mut b, 1, " x");
    typing(&mut a, 0, " y");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One y", "Two x"]);
    assert!(a.le.take_notices().is_empty() && b.le.take_notices().is_empty(), "nothing was refused");
    assert!(a.s.doc.revisions.is_empty() && b.s.doc.revisions.is_empty());
    let state = saver.le.checkpoint().unwrap();
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert!(!saved.settings.track_changes, "the saved file keeps the file's own value (off)");
    assert_eq!(saved.settings.track_changes, saver.le.document_from_checkpoint(&state).unwrap().settings.track_changes);
}

/// The same for a file opened with Track Changes on: tracking stays paused for the session, and the
/// saved file keeps it on (both saver paths agree).
#[test]
fn a_file_opened_with_track_changes_on_still_saves_it_on() {
    let mut doc = wordcraft_doc::Document::from_text("One\nTwo");
    doc.settings.track_changes = true;
    let bytes = wordcraft_engine::io::save_bytes("plan.docx", &doc).unwrap();
    let room = Room { bytes, ..Room::new(&["x"]) };
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(!a.s.doc.settings.track_changes, "paused in the window");
    typing(&mut a, 0, " y");
    settle(&room, &mut [&mut a, &mut saver]);
    let state = saver.le.checkpoint().unwrap();
    assert!(saver.le.saved_document(&saver.s, &state).unwrap().settings.track_changes);
    assert!(saver.le.document_from_checkpoint(&state).unwrap().settings.track_changes);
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

/// Review of OF, M-2: a second own step command waits in the machine's queue and is counted, which
/// the window's `own_pending` reads.
#[test]
fn a_second_own_step_command_is_counted_as_queued() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    a.caret(0, 0);
    assert_eq!(a.le.step_queued(), 0);
    let first = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"}));
    assert!(first.is_ok());
    let second = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "portrait"}));
    assert!(second.is_ok(), "{second:?}");
    assert_eq!(a.le.step_queued(), 1, "the second waits behind the first");
    settle(&room, &mut [&mut a, &mut saver]);
    assert_eq!(a.le.step_queued(), 0);
}

/// Design 6.3 / rows 18-19: with steps off (switch off, no document service, no step right), a step
/// command gives exactly the text it gave before steps existed (main 3ce6139c), on click and as the
/// notice; nothing is reported as a step failure. Steps available: unchanged.
#[test]
fn a_step_command_refused_while_steps_are_off_gives_todays_per_command_text() {
    let cases = |a: &Ed| -> Vec<(&'static str, Value, &'static str)> {
        vec![
            ("para.bullets", json!({}), "Bullets and numbering are locked during live editing."),
            ("styles.modify", json!({"style": "Normal", "chr": {"bold": true}}), "This command isn't available while others are editing."),
            (
                "layout.pageSetup",
                json!({"section": serde_json::to_value(&a.s.doc.last_section).unwrap()}),
                "Page setup is locked during live editing.",
            ),
        ]
    };
    for reason in ["off", "no_saver"] {
        let room = Room::new(&["One", "Two"]);
        let mut a2 = room.open("alice");
        if reason == "off" {
            let mut saver = room.open(SERVICE_UID);
            settle(&room, &mut [&mut a2, &mut saver]);
            room.relay.steps_off(true);
            settle(&room, &mut [&mut a2, &mut saver]);
        } else {
            // No document service in the room.
            settle(&room, &mut [&mut a2]);
        }
        assert!(!a2.le.steps_available(), "{reason}: steps are off");
        for (id, params, text) in cases(&a2) {
            let _ = a2.le.take_notices();
            let r = a2.le.run(&mut a2.s, id, &params);
            assert!(matches!(&r, Err(e) if e.to_string().contains(text)), "{reason} {id}: {r:?}");
            assert_eq!(a2.le.take_notices(), [text], "{reason} {id}: the notice");
            assert_eq!(a2.le.take_step_failures(), vec![], "{reason} {id}: not a step failure");
        }
    }
    // No right: the same text, decided by one function.
    for id in ["para.bullets", "layout.pageSetup"] {
        let t = wordcraft_live::steps_off_refusal(wordcraft_live::StepsOff::NoRight, id).expect("today's text");
        assert_eq!(Some(t), wordcraft_live::steps_off_refusal(wordcraft_live::StepsOff::Off, id));
    }
    assert_eq!(
        wordcraft_live::steps_off_refusal(wordcraft_live::StepsOff::NoRight, "para.bullets"),
        Some("Bullets and numbering are locked during live editing.")
    );
    assert_eq!(wordcraft_live::steps_off_refusal(wordcraft_live::StepsOff::OldPeer, "para.bullets"), None, "the old-editor text stays");
    // Steps available: unchanged (the command is queued as a step).
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "para.bullets", &json!({}));
    assert!(r.is_ok(), "{r:?}");
}
