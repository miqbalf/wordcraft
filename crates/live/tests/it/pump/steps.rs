//! Steps through the pump (design 7.3): real sessions joined through `LiveEditing`, the step
//! lock, `extras` root and blob store standing in as [`MemStepRoom`], [`MemExtras`] and
//! [`MemBlobs`] (lanes R1-R3), the body through the fake relay.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use craft_collab::update_from_wire;
use wordcraft_doc::{Document, Path, StoryRef};
use wordcraft_engine::CmdError;
use wordcraft_live::extras::{self, BlobRef, BlobStore, MemBlobs};
use wordcraft_live::step::{ExtrasReplica, MemExtras, MemStepRoom};
use wordcraft_live::{Class, LockAnswer, OwnPhase, SendError, StepFailure, StepLock, StepOutcome, is_pending};

use super::*;

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

struct Room {
    relay: Shared,
    steps: MemStepRoom,
    blobs: MemBlobs,
    bytes: Vec<u8>,
}

impl Room {
    fn new(paras: &[&str], max_bytes: usize) -> Room {
        Room { relay: relay(None), steps: MemStepRoom::new(max_bytes), blobs: MemBlobs::default(), bytes: file(paras) }
    }

    /// An editor with steps on.
    fn open(&self, uid: &str) -> Ed {
        self.open_with(uid, Arc::new(self.blobs.clone()))
    }

    /// An editor with steps on, reading and writing blobs through `blobs`.
    fn open_with(&self, uid: &str, blobs: Arc<dyn BlobStore + Send + Sync>) -> Ed {
        let mut e = Ed::open(&self.relay, uid, Access::Edit, &self.bytes);
        e.le.attach_steps(Box::new(self.steps.join(uid)), Box::new(MemExtras::default()), blobs);
        e.le.set_steps_available(true);
        e.le.set_verify_every(0);
        e
    }
}

/// The room's blob store as one editor reaches it: its reads can lag (not there yet) or come
/// back wrong, and its uploads can fail.
#[derive(Clone, Default)]
struct Flaky {
    inner: MemBlobs,
    hidden: Arc<AtomicBool>,
    corrupt: Arc<AtomicBool>,
    refuse_puts: Arc<AtomicBool>,
}

impl BlobStore for Flaky {
    fn put(&self, bytes: &Arc<Vec<u8>>, mime: &str) -> Result<BlobRef, String> {
        if self.refuse_puts.load(Ordering::SeqCst) {
            return Err("the store is unreachable".into());
        }
        self.inner.put(bytes, mime)
    }
    fn get(&self, blob: &BlobRef) -> Option<Arc<Vec<u8>>> {
        if self.hidden.load(Ordering::SeqCst) {
            return None;
        }
        if self.corrupt.load(Ordering::SeqCst) {
            return Some(Arc::new(vec![0; blob.len as usize]));
        }
        self.inner.get(blob)
    }
}

/// A small picture shared in paragraph 0, then selected, and a large picture's base64 to change
/// it to (a step whose bytes go through the blob store).
fn with_picture_selected(a: &mut Ed) -> (Vec<u8>, String) {
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": PIXEL})));
    a.pump();
    let at = a.s.doc.body[0].as_para().unwrap().text.find('\u{FFFC}').unwrap();
    a.s.sel = Selection { anchor: Pos::body(0, at), focus: Pos::body(0, at + '\u{FFFC}'.len_utf8()) };
    let mut big = wordcraft_engine::cmd::insert::base64_decode(PIXEL).unwrap();
    big.resize(300 * 1024, 0);
    let big64 = wordcraft_engine::cmd::insert::base64_encode(&big);
    (big, big64)
}

/// Take the lock on another handle (as another editor's step): its token, every answer read.
fn grant(lock: &mut impl StepLock) -> u64 {
    while lock.poll().is_some() {}
    lock.request("layout", false);
    let Some(LockAnswer::Granted { token }) = lock.poll() else { panic!("granted") };
    while lock.poll().is_some() {}
    token
}

/// The document outside the body and in it are what they were.
fn assert_unchanged(e: &Ed, before: &Document, what: &str) {
    assert_eq!(e.s.doc.changed_outside_body(before), None, "{what}: outside the body");
    assert_eq!(texts(&e.s.doc), texts(before), "{what}: the body");
    assert!(e.s.doc.same_content(before), "{what}: the content");
}

/// Every editor shows the same document, body and everything outside it, and so does the file
/// the saver writes, read back.
fn assert_all_same(eds: &mut [&mut Ed], saver: usize, what: &str) {
    for k in 1..eds.len() {
        assert_same(eds[0], eds[k], &format!("{what}: editor {k}"));
        assert_eq!(eds[0].s.doc.changed_outside_body(&eds[k].s.doc), None, "{what}: editor {k} outside the body");
        assert_eq!(eds[k].le.drift(&eds[k].s), None, "{what}: editor {k} shows its replica");
    }
    // The saver's file, read back, equals an editor's document saved and read back (media no
    // paragraph shows any more is not written, so the documents themselves may differ there).
    let state = eds[saver].le.checkpoint().unwrap();
    let saved = eds[saver].le.document_from_checkpoint(&state).unwrap();
    let back = |d: &Document| wordcraft_engine::io::open_bytes("plan.docx", &save_bytes("plan.docx", d).unwrap()).unwrap();
    let (x, y) = (back(&saved), back(&eds[0].s.doc));
    assert_eq!(x.changed_outside_body(&y), None, "{what}: the saved file outside the body");
    assert!(x.same_content(&y), "{what}: the saved file");
}

/// Type `text` at the end of body block `para`, or of the next paragraph when a step put a
/// table there.
fn typing(e: &mut Ed, para: usize, text: &str) {
    let para = (para..e.s.doc.body.len()).chain(0..para).find(|i| e.s.doc.body[*i].as_para().is_some()).unwrap();
    e.end_of(para);
    assert!(e.run("text.insert", json!({"text": text})), "typing {text}");
}

/// The phase-1 commands (design 6.2) with parameters that change a plain file.
const PHASE_ONE: &[(&str, &str)] = &[
    ("layout.orientation", r#"{"value": "landscape"}"#),
    ("layout.margins", r#"{"top": 36, "bottom": 36, "left": 36, "right": 36}"#),
    ("layout.pageSetup", "{}"),
    ("layout.columns", r#"{"count": 2}"#),
    ("insert.pageNumber", r#"{"position": "bottom", "align": "center"}"#),
    ("insert.header", r#"{"preset": "blank"}"#),
    ("insert.createFooter", r#"{"page": 0}"#),
    ("para.bullets", "{}"),
    ("para.numbering", "{}"),
    ("insert.table", r#"{"rows": 2, "cols": 2}"#),
    ("styles.create", r#"{"name": "Step style"}"#),
    ("styles.modify", r#"{"style": "Normal", "chr": {"bold": true}}"#),
];

/// Design 7.3: for every phase-1 command, the holder runs it while two peers type before, during
/// and after; every editor and the saver's file end up the same.
#[test]
fn phase_one_steps_converge_while_two_peers_type() {
    for (id, params) in PHASE_ONE {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta"], wordcraft_live::step::MAX_STEP_BYTES);
        let (mut a, mut b, mut c, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
        settle(&room.relay, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.class(id).is_step(), "{id} runs as a step");
        typing(&mut b, 1, " b1");
        typing(&mut c, 2, " c1");
        b.pump();
        a.caret(0, 2);
        let before = a.s.doc.clone();
        let mut params: Value = serde_json::from_str(params).unwrap();
        if *id == "layout.pageSetup" {
            let mut section = serde_json::to_value(&a.s.doc.last_section).unwrap();
            section["marginTop"] = json!(50.0);
            params = json!({ "section": section });
        }
        let r = a.le.run(&mut a.s, id, &params);
        assert!(r.is_ok(), "{id}: {r:?}");
        assert!(a.s.doc != before, "{id} changed the document");
        // During: the peers type before the step reaches them.
        typing(&mut b, 1, " b2");
        typing(&mut c, 2, " c2");
        settle(&room.relay, &mut [&mut a, &mut b, &mut c, &mut saver]);
        typing(&mut b, 1, " b3");
        typing(&mut c, 2, " c3");
        settle(&room.relay, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(!room.steps.held(), "{id}: the lock went back");
        assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
        let t = texts(&a.s.doc).join("|");
        assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, id);
    }
}

/// Design 7.3: a joiner after a step and before a save, and one after the save, both match.
#[test]
fn joiners_before_and_after_a_save_match_after_steps() {
    let room = Room::new(&["One", "Two", "Three"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 1);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    assert!(a.run("styles.modify", json!({"style": "Normal", "chr": {"italic": true}})));
    typing(&mut b, 2, " more");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let mut early = room.open("early");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut early]);
    assert!(early.s.doc.last_section.landscape, "the early joiner has the step");
    assert_all_same(&mut [&mut a, &mut b, &mut early, &mut saver], 3, "a joiner before the save");
    save(&mut [&mut a, &mut b, &mut saver, &mut early], 2, "e1");
    a.caret(1, 0);
    assert!(a.run("layout.margins", json!({"top": 20, "bottom": 20, "left": 20, "right": 20})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut early]);
    let mut late = room.open("late");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut early, &mut late]);
    assert!(late.s.doc.last_section.landscape && late.s.doc.last_section.margin_top == a.s.doc.last_section.margin_top, "the late joiner has both");
    assert_all_same(&mut [&mut a, &mut b, &mut early, &mut late, &mut saver], 4, "a joiner after the save");
}

/// Design 7.3: two holders ask in the same pump; both steps land, one after the other, the same
/// on every editor.
#[test]
fn two_holders_in_one_pump_both_land_in_one_order() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    // Bob's grant is held while Alice asks (as if both asked in one pump): Alice waits.
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 10, "bottom": 10, "left": 10, "right": 10})).unwrap();
    assert!(is_pending(&r), "Alice waits for the step that runs: {r}");
    assert_eq!(a.le.step_waiting(), Some("layout.margins"));
    let own = a.le.holding().expect("holding while it waits");
    assert_eq!((own.command.as_str(), own.kind), ("layout.margins", "layout"));
    assert_eq!(own.phase, wordcraft_live::OwnPhase::Waiting { holder: "holder".into() }, "with the holder's name (M-7)");
    held.release(token);
    b.caret(1, 0);
    assert!(b.run("layout.margins", json!({"top": 30, "bottom": 30, "left": 30, "right": 30})), "Bob's step runs");
    // Alice's runs at her next pump, after Bob's: hers is the last word.
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.step_waiting(), None, "Alice's step ran");
    assert_eq!(a.le.holding(), None, "her step is over");
    let ran = a.le.take_step_ran();
    assert!(ran.len() == 1 && ran[0].command == "layout.margins" && ran[0].result.is_ok(), "its result comes later: {ran:?}");
    assert_eq!(b.s.doc.last_section.margin_top, 10.0, "Alice's margins, set last, everywhere");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "two holders");
}

/// W1-1: a peer whose replica took a step without its window (a catch-up that carried it, as
/// R1's state does) is rebuilt with it at its next resync, and its own next step then keeps the
/// other editor's change.
#[test]
fn a_peer_that_missed_a_step_resyncs_then_holds_one() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    // Carol joins with a replica that already has every value (R1's catch-up), and a lock that
    // hands her no update: her window has not seen the step.
    let mut c = Ed::open(&room.relay, "carol", Access::Edit, &room.bytes);
    let mut replica = MemExtras::default();
    for u in room.steps.updates() {
        replica.receive(&u).unwrap();
    }
    c.le.attach_steps(Box::new(room.steps.join_at_end("carol")), Box::new(replica), Arc::new(room.blobs.clone()));
    c.le.set_steps_available(true);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut c]);
    assert!(!c.s.doc.last_section.landscape, "Carol's window missed the step");
    // A resync (her Undo of her own typing) rebuilds her window from the replica.
    typing(&mut c, 1, "!");
    assert!(c.run("edit.undo", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut c]);
    assert!(c.s.doc.last_section.landscape, "the resync brought the step");
    // Her own step writes the whole section: the page stays turned.
    c.caret(0, 0);
    assert!(c.run("layout.margins", json!({"top": 15, "bottom": 15, "left": 15, "right": 15})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver, &mut c]);
    assert!(a.s.doc.last_section.landscape && a.s.doc.last_section.margin_top == 15.0, "both changes everywhere");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 2, "after Carol's step");
}

/// Design 3, rows 15 and 17, and W1-6: a step is one undo step of its own. Typed right after
/// it (without a pump between) is undone first, then the step, then Redo brings it back; the
/// other editor follows each time.
#[test]
fn a_step_then_fast_typing_then_undo_takes_them_back_in_turn() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let file_section = a.s.doc.last_section.clone();
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    // Fast typing: straight into the session, shared at the next pump as one batch.
    a.end_of(1);
    for c in ["x", "y", "z"] {
        a.s.run("text.insert", &json!({"text": c})).unwrap();
    }
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Twoxyz"]);
    assert_ne!(a.le.class("edit.undo"), Class::Step, "the typing is undone first, as any edit");
    assert!(a.run("edit.undo", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Two"], "the typing went");
    assert!(b.s.doc.last_section.landscape, "the step stays");
    assert_eq!(a.le.class("edit.undo"), Class::Step, "Undo of the step runs as a step");
    assert!(a.run("edit.undo", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(b.s.doc.last_section, file_section, "the step is undone everywhere");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
    assert_eq!(a.le.class("edit.redo"), Class::Step, "Redo of the step runs as a step");
    assert!(a.run("edit.redo", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.last_section.landscape, "Redo brings it back");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Redo");
}

/// Design 3, rows 15 and 16: an Undo of a step whose key another editor's later step wrote is
/// refused with the step's `{what}`; the other editor's own Undo of typing still works.
#[test]
fn undo_of_a_step_overwritten_since_is_refused() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    b.caret(0, 0);
    assert!(b.run("layout.margins", json!({"top": 20, "bottom": 20, "left": 20, "right": 20})));
    typing(&mut b, 1, " typed");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_notices();
    assert!(!a.run("edit.undo", json!({})), "the Undo is refused");
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind: "layout" }]);
    // G-7: the failure is the one report; the window renders and translates it.
    assert_eq!(a.le.take_notices(), Vec::<String>::new(), "no notice of its own");
    assert!(b.run("edit.undo", json!({})), "Bob's Undo of his typing");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&a.s.doc), ["One", "Two"]);
    assert!(a.s.doc.last_section.landscape && a.s.doc.last_section.margin_top == 20.0);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refused Undo");
}

/// W1-3: a picture over 256 KiB that a step brings goes once, through the blob store, and not
/// in its paragraph; one under it rides in its paragraph only. Neither goes twice.
#[test]
fn pictures_go_once_large_ones_through_the_blob_store() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": PIXEL})), "a small picture, shared as before");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(room.steps.parts().0, 0, "a shared picture sends no extras");
    // Change Picture (a step) to a large one.
    let at = a.s.doc.body[0].as_para().unwrap().text.find('\u{FFFC}').unwrap();
    a.s.sel = Selection { anchor: Pos::body(0, at), focus: Pos::body(0, at + '\u{FFFC}'.len_utf8()) };
    let mut big = wordcraft_engine::cmd::insert::base64_decode(PIXEL).unwrap();
    big.resize(300 * 1024, 0);
    let big64 = wordcraft_engine::cmd::insert::base64_encode(&big);
    assert_eq!(a.le.class("picture.change"), Class::Generic);
    let r = a.le.run(&mut a.s, "picture.change", &json!({"data": big64}));
    assert!(r.is_ok(), "{r:?}");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()), "Bob has the large picture");
    assert_eq!(room.blobs.len(), 1, "it went through the blob store");
    let (_, largest) = room.steps.parts();
    assert!(largest < 64 * 1024, "the step's values name it, they do not carry it ({largest} bytes)");
    let ops = room.relay.borrow().log.iter().map(|m| format!("{m:?}").len()).max().unwrap_or(0);
    assert!(ops < 200 * 1024, "nor does its paragraph ({ops} bytes)");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "pictures");
}

/// Review G-2: with `steps_multipart` off (until R2 has staging), a step over the room's cap
/// is refused as too large, and nothing of it is anywhere.
#[test]
fn a_step_over_the_cap_is_too_large_while_multipart_is_off() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    // Every style at once: more than 1 KiB of values.
    assert!(!a.run("design.scaleFontSizes", json!({"percent": 10})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::TooLarge]);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&a, &before, "the holder");
    assert_unchanged(&b, &before, "the other editor");
    assert_eq!((room.steps.ops(), room.steps.held()), (0, false));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a step too large");
}

/// Review G-2: with `steps_multipart` on, a step over the cap goes as staged parts under one
/// grant and one commit; the room applies nothing before the commit, so no reader (the saver's
/// checkpoint) can see part of it.
#[test]
fn a_step_over_the_cap_goes_in_staged_parts_and_one_commit() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.le.set_steps_multipart(true);
    a.caret(0, 0);
    let ordered = room.steps.updates().len();
    assert!(a.run("design.scaleFontSizes", json!({"percent": 10})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "not refused");
    let (parts, largest) = room.steps.parts();
    assert!(parts > 1 && largest <= 1024, "in parts under the cap ({parts} parts, largest {largest})");
    assert_eq!(room.steps.ops(), 1, "one commit");
    assert!(room.steps.seen_at_parts().iter().all(|n| *n == ordered), "nothing of it is in the room before the commit");
    assert_eq!(room.steps.discarded(), 0);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a step in parts");
}

/// Review G-2: part 2 of a staged step fails: the room discards part 1, the holder puts
/// everything back, and the saver's file never has half the step.
#[test]
fn a_staged_step_whose_second_part_fails_leaves_nothing() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.le.set_steps_multipart(true);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    // The calls from now: the request, part 1, part 2.
    room.steps.fail_call(3, StepFailure::Timeout);
    assert!(!a.run("design.scaleFontSizes", json!({"percent": 10})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Timeout]);
    assert!(room.steps.discarded() >= 1, "the staged part was discarded");
    assert_eq!((room.steps.ops(), room.steps.updates().len(), room.steps.held()), (0, 0, false));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&a, &before, "the holder");
    assert_unchanged(&b, &before, "the other editor");
    let state = saver.le.checkpoint().unwrap();
    let file = saver.le.document_from_checkpoint(&state).unwrap();
    assert_eq!(file.changed_outside_body(&before), None, "the saver's file has none of the step");
    assert_eq!(texts(&file), texts(&before));
}

/// Review G-2: the holder's link drops between two parts: the grant ends, the room discards
/// what was staged, and the saver, checkpointing after, has none of it.
#[test]
fn a_holder_that_drops_between_parts_leaves_nothing() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.le.set_steps_multipart(true);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    room.steps.drop_after_parts(1);
    assert!(!a.run("design.scaleFontSizes", json!({"percent": 10})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::LinkLost]);
    assert_eq!((room.steps.discarded(), room.steps.ops(), room.steps.held()), (1, 0, false));
    // A checkpoint between the parts: the room's ordered updates did not move.
    assert_eq!(room.steps.seen_at_parts(), vec![0]);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let state = saver.le.checkpoint().unwrap();
    let file = saver.le.document_from_checkpoint(&state).unwrap();
    assert_eq!(file.changed_outside_body(&before), None, "the saver's file has none of the step");
    assert_unchanged(&a, &before, "the holder");
    assert_unchanged(&b, &before, "the other editor");
}

/// Design 12, review G-2: a single value no part can hold goes to the blob store whole, and the
/// step still goes as one op.
#[test]
fn a_value_no_part_holds_goes_to_the_blob_store() {
    let room = Room::new(&["One", "Two"], 2 * 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let long = "x".repeat(4 * 1024);
    assert!(a.run("file.properties", json!({"title": long})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "not refused");
    assert_eq!((room.steps.ops(), room.blobs.len()), (1, 1), "one op, the value in the store");
    assert!(room.steps.parts().1 <= 2 * 1024);
    assert_eq!(b.s.doc.core.title, a.s.doc.core.title);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a value in the store");
}

/// Review G-1: the room does not take the step's op (the second call fails: the request, then
/// the submit). Nothing of it goes out, the holder's document, replica and values are put back,
/// and the failure is the only report. The same step then goes through.
#[test]
fn a_step_the_room_does_not_take_is_put_back_whole() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    let before = a.s.doc.clone();
    let _ = a.le.take_notices();
    room.steps.fail_call(2, StepFailure::LockLost);
    // Bullets: body attributes and the list definitions outside the body, in one step.
    assert!(!a.run("para.bullets", json!({})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::LockLost]);
    assert_eq!(a.le.take_notices(), Vec::<String>::new(), "no notice of its own (G-7)");
    assert_eq!((room.steps.ops(), room.steps.updates().len(), room.steps.held()), (0, 0, false));
    assert_unchanged(&a, &before, "the holder");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&b, &before, "the other editor");
    assert_eq!(a.le.drift(&a.s), None, "the holder's window is its replica");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refused op");
    // Typing goes on, and the step works the second time.
    typing(&mut a, 0, " typed");
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(b.s.doc.numbering.nums.len() > before.numbering.nums.len(), "the list reached Bob");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second try");
}

/// Review G-1: the same for Undo of a step: its op is not taken, so neither its values nor its
/// body's undo go out, and it can be undone later.
#[test]
fn an_undo_of_a_step_the_room_does_not_take_changes_nothing() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let stepped = a.s.doc.clone();
    room.steps.fail_call(2, StepFailure::Timeout);
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(!a.run("edit.undo", json!({})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Timeout]);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&a, &stepped, "the holder");
    assert_unchanged(&b, &stepped, "the other editor");
    assert_eq!(a.le.class("edit.undo"), Class::Step, "still to undo");
    assert!(a.run("edit.undo", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(texts(&b.s.doc), ["One", "Two"]);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
}

/// Review G-5: the driver is a state machine over pumps: `run` asks and returns the shared
/// "not run yet" result; the command runs at the pump the room has drained, and its result
/// comes then.
#[test]
fn a_step_runs_at_the_pump_the_room_has_drained() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    room.steps.set_drain_polls(3);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert!(is_pending(&r), "{r}");
    assert!(!a.s.doc.last_section.landscape, "not run yet");
    assert_eq!(a.le.step_waiting(), Some("layout.orientation"));
    assert!(room.steps.held(), "granted, draining");
    let mut pumps = 0;
    while a.le.step_waiting().is_some() {
        a.pump();
        pumps += 1;
        assert!(pumps < 10);
    }
    assert!(pumps >= 2, "it ran at a later pump ({pumps})");
    assert!(a.s.doc.last_section.landscape);
    let ran = a.le.take_step_ran();
    assert!(ran.len() == 1 && ran[0].command == "layout.orientation" && ran[0].result.is_ok(), "{ran:?}");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(!room.steps.held(), "the grant went back once ordered");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after a drained step");
}

/// Review G-6: a step that waits for another editor's gives up after 10 s on the link's clock,
/// whatever the pump rate; one dropped because steps went off says so.
#[test]
fn a_waiting_step_gives_up_on_the_clock_and_says_why_it_was_dropped() {
    let room = Room::new(&["One"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    a.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    for _ in 0..50 {
        a.pump();
    }
    now.store(10_500, Ordering::SeqCst);
    a.pump();
    assert_eq!(a.le.step_waiting(), Some("layout.orientation"), "9.5 s: still waiting, however many pumps");
    assert!(a.le.take_step_failures().is_empty());
    now.store(11_001, Ordering::SeqCst);
    a.pump();
    assert_eq!(a.le.step_waiting(), None);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::GaveUp]);
    assert!(a.le.take_step_ran().is_empty(), "one event only");
    // Waiting again, then the room takes no steps any more.
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    a.le.set_step_caps(false, Some(wordcraft_live::StepsOff::NoService));
    a.pump();
    assert_eq!(a.le.step_waiting(), None);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Unavailable]);
    assert!(a.le.take_step_ran().is_empty(), "one event only");
    held.release(token);
    assert!(!a.s.doc.last_section.landscape);
}

/// Review G-3: a blob another editor cannot read yet is waited for and tried again, never left
/// out; the saver takes no checkpoint while one is missing; bytes that do not match their
/// sha256 count as missing.
#[test]
fn a_blob_not_there_yet_is_tried_again_and_holds_the_checkpoint() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let lagging = Flaky { inner: room.blobs.clone(), ..Flaky::default() };
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open_with(SERVICE_UID, Arc::new(lagging.clone())));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    lagging.hidden.store(true, Ordering::SeqCst);
    assert!(a.run("picture.change", json!({"data": big64})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()), "Bob reads it");
    assert!(!saver.le.unresolved_blobs().is_empty(), "the saver waits for it");
    assert!(!saver.s.doc.media.values().any(|m| m.len() == big.len()));
    assert!(saver.le.checkpoint().is_err(), "no checkpoint while a blob is missing");
    // Other bytes under its name are no better.
    lagging.hidden.store(false, Ordering::SeqCst);
    lagging.corrupt.store(true, Ordering::SeqCst);
    saver.pump();
    assert!(!saver.le.unresolved_blobs().is_empty(), "bytes that do not match their sha256 are not taken");
    lagging.corrupt.store(false, Ordering::SeqCst);
    saver.pump();
    assert!(saver.le.unresolved_blobs().is_empty(), "tried again, and there");
    assert!(saver.s.doc.media.values().any(|m| m.len() == big.len()));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "once the blob came");
}

/// Review G-3: an upload that fails is a failure the holder can try again, never bytes written
/// inline over the cap; nothing of the step goes out.
#[test]
fn a_failed_upload_is_a_failure_never_inline_bytes() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let store = Flaky { inner: room.blobs.clone(), ..Flaky::default() };
    let (mut a, mut b, mut saver) = (room.open_with("alice", Arc::new(store.clone())), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let before = a.s.doc.clone();
    let ops = room.steps.ops();
    store.refuse_puts.store(true, Ordering::SeqCst);
    assert!(!a.run("picture.change", json!({"data": big64.clone()})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::UploadFailed]);
    assert_eq!(room.steps.ops(), ops, "nothing was sent");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&a, &before, "the holder");
    assert!(!b.s.doc.media.values().any(|m| m.len() == big.len()));
    let largest = room.relay.borrow().log.iter().map(|m| format!("{m:?}").len()).max().unwrap_or(0);
    assert!(largest < 200 * 1024, "no op carries the bytes inline ({largest} bytes)");
    store.refuse_puts.store(false, Ordering::SeqCst);
    assert!(a.run("picture.change", json!({"data": big64})), "tried again");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second try");
}

/// X-1: why the room takes no steps is kept next to whether it does.
#[test]
fn steps_off_says_why() {
    let room = Room::new(&["One"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    assert!(a.le.steps_available());
    a.le.set_step_caps(false, Some(wordcraft_live::StepsOff::OldClient));
    assert_eq!(a.le.steps_off(), Some(wordcraft_live::StepsOff::OldClient));
    assert!(!a.le.allows("layout.margins"), "greyed while the room takes none");
    let _ = a.le.take_notices();
    assert!(!a.run("layout.margins", json!({"top": 9, "bottom": 9, "left": 9, "right": 9})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Unavailable], "the host is told, through the failure only");
    assert_eq!(a.le.take_notices(), Vec::<String>::new());
    a.le.set_step_caps(true, None);
    assert_eq!(a.le.steps_off(), None);
    assert!(a.le.allows("layout.margins"));
    let _ = extras::EXTRAS_FORMAT;
}

/// Step commands a plain file takes, for the sequence sweep.
const SEQUENCE: &[(&str, &str)] = &[
    ("layout.orientation", r#"{"value": "landscape"}"#),
    ("layout.margins", r#"{"top": 40, "bottom": 40, "left": 40, "right": 40}"#),
    ("layout.columns", r#"{"count": 2}"#),
    ("insert.pageNumber", r#"{"position": "bottom", "align": "center"}"#),
    ("insert.header", r#"{"preset": "blank"}"#),
    ("para.bullets", "{}"),
    ("para.numbering", "{}"),
    ("insert.table", r#"{"rows": 2, "cols": 2}"#),
    ("styles.create", r#"{"name": "Seq"}"#),
    ("styles.modify", r#"{"style": "Normal", "chr": {"bold": true}}"#),
    ("design.scaleFontSizes", r#"{"percent": 10}"#),
    ("file.properties", r#"{"title": "Sequence"}"#),
    ("references.footnote", r#"{"text": "A note"}"#),
    ("insert.bookmark", r#"{"name": "seq"}"#),
    ("layout.break", r#"{"kind": "page"}"#),
];

/// W1-7: sequences of steps by two holders, with two other editors typing between and during
/// them under a relay that delivers in random pieces, then a late joiner: every editor and the
/// saver's file end up the same. Seeds from `WORDCRAFT_STEP_SEEDS` (a count), 12 by default.
#[test]
fn step_sequences_with_typing_converge() {
    let seeds: u64 = std::env::var("WORDCRAFT_STEP_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(12);
    let from: u64 = std::env::var("WORDCRAFT_STEP_SEED_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    for seed in from..seeds {
        let mut room = Room::new(&["Alpha beta", "Gamma", "Delta epsilon", ""], wordcraft_live::step::MAX_STEP_BYTES);
        room.relay = relay(Some(seed ^ 0x57e9));
        let mut eds: Vec<Ed> = ["alice", "bob", "carol", "dan", SERVICE_UID].iter().map(|u| room.open(u)).collect();
        {
            let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
            settle(&room.relay, &mut refs);
        }
        let mut rng = Rng(seed);
        let mut steps = 0;
        for _ in 0..40 {
            let k = rng.below(4);
            let e = &mut eds[k];
            match rng.below(5) {
                0 if k < 2 => {
                    let (id, params) = SEQUENCE[rng.below(SEQUENCE.len())];
                    let paras = e.s.doc.body.len();
                    let para = rng.below(paras);
                    if e.s.doc.body[para].as_para().is_some() {
                        e.caret(para, 0);
                    }
                    let _ = e.le.run(&mut e.s, id, &serde_json::from_str(params).unwrap());
                    steps += 1;
                }
                1 | 2 => {
                    let paras: Vec<usize> = e.s.doc.body.iter().enumerate().filter(|(_, b)| b.as_para().is_some()).map(|(i, _)| i).collect();
                    let para = paras[rng.below(paras.len())];
                    e.end_of(para);
                    let _ = e.le.run(&mut e.s, "text.insert", &json!({"text": "t"}));
                }
                _ => e.pump(),
            }
        }
        if steps == 0 {
            // A seed whose draws held no step still makes one.
            let e = &mut eds[0];
            e.caret(0, 0);
            let _ = e.le.run(&mut e.s, SEQUENCE[0].0, &serde_json::from_str(SEQUENCE[0].1).unwrap());
            steps += 1;
        }
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room.relay, &mut refs);
        assert!(steps > 0, "seed {seed}: steps ran");
        let saver = 4;
        assert_all_same(&mut refs, saver, &format!("seed {seed}"));
    }
}

/// W2 addition: a table's stable id is the same on every editor and stays with the table when
/// blocks before it come and go.
#[test]
fn a_table_has_the_same_id_everywhere() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b) = (room.open("alice"), room.open("bob"));
    settle(&room.relay, &mut [&mut a, &mut b]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room.relay, &mut [&mut a, &mut b]);
    let at = |e: &Ed| e.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    let id = a.le.table_id_at(&a.s, at(&a)).expect("a table id");
    assert_eq!(b.le.table_id_at(&b.s, at(&b)), Some(id));
    assert_eq!(a.le.table_id_at(&a.s, 0), None, "a paragraph is no table");
    a.end_of(0);
    assert!(a.run("text.insert", json!({"text": "x"})));
    assert!(a.run("text.newParagraph", json!({})), "a paragraph before the table");
    settle(&room.relay, &mut [&mut a, &mut b]);
    assert_eq!(b.le.table_id_at(&b.s, at(&b)), Some(id), "the id stays with the table");
}

/// W2 review: every exit of a step that waited gives exactly one event. Its op refused when it
/// finally runs: one failure, no result. The link ended while it waits: one `LinkLost`.
#[test]
fn every_exit_of_a_waiting_step_gives_one_event() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b) = (room.open("alice"), room.open("bob"));
    settle(&room.relay, &mut [&mut a, &mut b]);
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    held.release(token);
    // Its next calls: the request again, then the submit, which fails.
    room.steps.fail_call(2, StepFailure::LockLost);
    settle(&room.relay, &mut [&mut a, &mut b]);
    assert_eq!(a.le.step_waiting(), None);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::LockLost]);
    assert!(a.le.take_step_ran().is_empty(), "a failure, not a result as well");
    assert!(!a.s.doc.last_section.landscape && !b.s.doc.last_section.landscape);
    // Waiting again when the link ends.
    let token = grant(&mut held);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    assert!(a.le.holding().is_some());
    a.le.end("test");
    assert_eq!(a.le.step_waiting(), None);
    assert_eq!(a.le.holding(), None);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::LinkLost]);
    assert!(a.le.take_step_ran().is_empty());
    held.release(token);
}

/// W2's check that a command waits for its step (`waits_for_step` in
/// `crates/ui-egui/src/live/steps.rs`, lane W2), copied as it is.
fn waits_for_step(result: &Value) -> bool {
    result.get("step").and_then(Value::as_str) == Some("waiting")
}

/// Review M-1: a step command `run` accepted, waiting for its turn, answers the shape W2's
/// window holds input on, and is still "not run yet"; one queued behind it does too. A command
/// that ran answers neither.
#[test]
fn a_waiting_step_answers_what_the_window_waits_on() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert!(is_pending(&r) && waits_for_step(&r), "{r}");
    assert_eq!(r, json!({"queued": true, "step": "waiting"}));
    let q = a.le.run(&mut a.s, "layout.margins", &json!({"top": 20, "bottom": 20, "left": 20, "right": 20})).unwrap();
    assert!(is_pending(&q) && waits_for_step(&q), "queued: {q}");
    let typed = a.le.run(&mut a.s, "text.insert", &json!({"text": "x"})).unwrap();
    assert!(!is_pending(&typed) && !waits_for_step(&typed), "{typed}");
    held.release(token);
    settle(&room.relay, &mut [&mut a]);
    let ran = a.le.take_step_ran();
    assert_eq!(ran.iter().map(|r| r.command.as_str()).collect::<Vec<_>>(), ["layout.orientation", "layout.margins"]);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "portrait"})).unwrap();
    assert!(!waits_for_step(&r), "ran at once: {r}");
}

/// Review M-2: two quick table operations while another editor's step runs: both wait, both
/// run, in order, each with one event that carries its params (M-7); a seventeenth queued
/// command is refused with `Retry`.
#[test]
fn two_quick_table_operations_both_run_in_order() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let t = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    let cell = Pos { story: StoryRef::Body, path: Path(vec![t as u32, 0, 0, 0]), off: 0 };
    a.s.sel = Selection { anchor: cell.clone(), focus: cell };
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    let row = a.le.run(&mut a.s, "table.insertRowBelow", &json!({})).unwrap();
    let col = a.le.run(&mut a.s, "table.insertColumnRight", &json!({"n": 1})).unwrap();
    assert!(is_pending(&row) && is_pending(&col), "{row} {col}");
    held.release(token);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    let ran: Vec<(&str, &Value, bool)> = outcomes
        .iter()
        .map(|o| match o {
            StepOutcome::Ran(r) => (r.command.as_str(), &r.params, r.result.is_ok()),
            other => panic!("one Ran each: {other:?}"),
        })
        .collect();
    assert_eq!(ran, [("table.insertRowBelow", &json!({}), true), ("table.insertColumnRight", &json!({"n": 1}), true)]);
    let table = b.s.doc.body.iter().find_map(|bl| bl.as_table()).unwrap();
    assert_eq!((table.rows.len(), table.grid.len()), (3, 3), "both reached Bob");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "two queued table steps");
    // The queue is bounded: one waiting, sixteen queued, the next refused.
    let token = grant(&mut held);
    a.caret(0, 0);
    for k in 0..=wordcraft_live::STEP_QUEUE {
        let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap();
        assert!(is_pending(&r), "{k}: {r}");
    }
    let over = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"}));
    assert!(matches!(&over, Err(CmdError::Disabled(code)) if code == "retry"), "{over:?}");
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Retry]);
    held.release(token);
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_ran().len(), wordcraft_live::STEP_QUEUE + 1, "every accepted one ran");
    assert!(a.le.take_step_outcomes().is_empty());
}

/// Review M-3: the body ops the holder's replica made, and that it sends to the other editors,
/// are byte for byte the ops the room took in the step: made once, never computed again.
#[test]
fn the_replica_sends_the_exact_bytes_the_room_took() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    for (id, params, at) in [("para.bullets", json!({}), 1), ("insert.table", json!({"rows": 2, "cols": 2}), 0)] {
        a.caret(at, 0);
        let (bodies, mark) = (room.steps.bodies().len(), room.relay.borrow().log.len());
        assert!(a.run(id, params));
        let took = room.steps.bodies()[bodies..].to_vec();
        assert!(!took.is_empty(), "{id}: the step has body ops");
        let sent: Vec<Vec<u8>> = room.relay.borrow().log[mark..]
            .iter()
            .filter_map(|m| match m {
                ServerMsg::Op { params, .. } => {
                    Some(params["ops"].as_array().unwrap().iter().map(|o| update_from_wire(o.as_str().unwrap()).unwrap()).collect::<Vec<_>>())
                }
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(sent, took, "{id}: the replica's ops are the ones the room took");
        settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.drift(&a.s), None);
    }
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "exact bytes");
}

/// Review M-4: the room never orders a sent step: at the lease plus 2 s the grant goes back,
/// with a warning and no second event (its result was given).
#[test]
fn a_step_whose_order_never_comes_gives_the_grant_back_after_the_lease() {
    let room = Room::new(&["One"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    a.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    room.steps.never_order();
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert!(!is_pending(&r), "it ran: {r}");
    assert_eq!(a.le.holding().map(|o| o.phase), Some(OwnPhase::Submitted));
    now.store(1_000 + 11_999, Ordering::SeqCst);
    a.pump();
    assert!(room.steps.held(), "within the lease and the slack");
    now.store(1_000 + 12_000, Ordering::SeqCst);
    a.pump();
    assert!(!room.steps.held() && a.le.holding().is_none(), "the grant went back");
    assert!(a.le.take_step_outcomes().is_empty(), "no second event");
    room.steps.order_again();
    assert!(a.run("layout.orientation", json!({"value": "portrait"})), "the next step runs");
    assert!(!room.steps.held());
}

/// Review M-5: the give-up clock starts again at the grant, and the drain then has its whole
/// lease; past the lease it is a timeout and the grant goes back.
#[test]
fn a_granted_step_drains_within_its_own_lease() {
    let room = Room::new(&["One"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    a.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    room.steps.set_drain_polls(1_000);
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    now.store(9_000, Ordering::SeqCst);
    held.release(token);
    a.pump();
    assert_eq!(a.le.holding().map(|o| o.phase), Some(OwnPhase::Granted), "granted after 8 s of waiting");
    now.store(9_000 + 9_999, Ordering::SeqCst);
    a.pump();
    assert_eq!(a.le.holding().map(|o| o.phase), Some(OwnPhase::Granted), "the drain has its own 10 s");
    assert!(a.le.take_step_failures().is_empty());
    now.store(9_000 + 10_000, Ordering::SeqCst);
    a.pump();
    assert!(a.le.holding().is_none() && !room.steps.held(), "past the lease");
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Timeout]);
    assert!(a.le.take_step_ran().is_empty(), "one event");
}

/// Review M-6: the room refuses a step's op after it took it (the lease or fence lost before
/// the order): its `Ran` (or `run`'s result) comes first, then one `TakenBack`, and the grant
/// goes back. The window keeps the change until R3's take-back.
#[test]
fn a_step_the_room_refuses_after_it_ran_is_taken_back_once() {
    let room = Room::new(&["One"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    room.steps.refuse_after_submit(StepFailure::LockLost);
    a.caret(0, 0);
    assert!(!is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()), "it ran in the call");
    let outcomes = a.le.take_step_outcomes();
    assert!(
        matches!(outcomes.as_slice(), [StepOutcome::TakenBack { command, why: StepFailure::LockLost, .. }] if command == "layout.orientation"),
        "{outcomes:?}"
    );
    assert!(!room.steps.held());
    // Waiting first: Ran, then TakenBack, in that order.
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.margins", &json!({"top": 20, "bottom": 20, "left": 20, "right": 20})).unwrap()));
    held.release(token);
    a.pump();
    let outcomes = a.le.take_step_outcomes();
    assert!(
        matches!(outcomes.as_slice(), [StepOutcome::Ran(r), StepOutcome::TakenBack { command, .. }] if r.command == "layout.margins" && command == "layout.margins"),
        "{outcomes:?}"
    );
    assert!(a.le.take_step_taken_back().is_empty(), "taken once");
}

/// Review M-10: between a command and the flush the document holds a table the shared copy
/// does not have yet: no id rather than a wrong one; after the flush, the id.
#[test]
fn a_table_id_waits_for_the_flush() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room.relay, &mut [&mut a]);
    let first = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    let id = a.le.table_id_at(&a.s, first).unwrap();
    // A second table straight into the session, not flushed.
    a.caret(0, 0);
    a.s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    let at = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    assert_eq!(a.le.table_id_at(&a.s, at), None, "the counts disagree");
    a.le.flush(&mut a.s);
    settle(&room.relay, &mut [&mut a]);
    let later = a.s.doc.body.iter().rposition(|bl| bl.as_table().is_some()).unwrap();
    assert_eq!(a.le.table_id_at(&a.s, later), Some(id), "after the flush the first table keeps its id");
}

/// Review M-11: values waiting for their blob are told to the host at once, as stuck (with the
/// notice to show) after 60 s, and as resolved when the blob came.
#[test]
fn a_blob_that_does_not_come_is_told_to_the_host() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let lagging = Flaky { inner: room.blobs.clone(), ..Flaky::default() };
    let (mut a, mut saver) = (room.open("alice"), room.open_with(SERVICE_UID, Arc::new(lagging.clone())));
    settle(&room.relay, &mut [&mut a, &mut saver]);
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    saver.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    let (_, big64) = with_picture_selected(&mut a);
    settle(&room.relay, &mut [&mut a, &mut saver]);
    assert!(saver.le.take_blob_notices().is_empty());
    lagging.hidden.store(true, Ordering::SeqCst);
    assert!(a.run("picture.change", json!({"data": big64})));
    settle(&room.relay, &mut [&mut a, &mut saver]);
    let keys = saver.le.unresolved_blobs();
    assert_eq!(saver.le.take_blob_notices(), vec![wordcraft_live::BlobNotice::Waiting { keys: keys.clone() }]);
    now.store(1_000 + 59_999, Ordering::SeqCst);
    saver.pump();
    assert!(saver.le.take_blob_notices().is_empty());
    now.store(1_000 + 60_000 + 100, Ordering::SeqCst);
    saver.pump();
    saver.pump();
    assert_eq!(
        saver.le.take_blob_notices(),
        vec![wordcraft_live::BlobNotice::Stuck { keys, text_key: wordcraft_live::failure::STEP_BLOB_STUCK }],
        "once"
    );
    lagging.hidden.store(false, Ordering::SeqCst);
    saver.pump();
    assert_eq!(saver.le.take_blob_notices(), vec![wordcraft_live::BlobNotice::Resolved]);
    assert!(saver.le.checkpoint().is_ok());
}

/// Review M-13, a known exception until R3: craft-live keeps the body undo of a step whose
/// values op the room took (the link broke between the check and the undo), so the values go
/// back to what the step wrote in a second op under the same grant. Pinned here: two ops, one
/// grant, `ReplicaBroken`, and every editor still the same.
#[test]
fn a_kept_body_undo_sends_a_second_op_under_the_grant_until_r3() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let stepped = b.s.doc.clone();
    let (ops, sizes) = (room.steps.ops(), room.steps.parts().0);
    a.le.keep_next_body_undo();
    assert!(!a.run("edit.undo", json!({})));
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::ReplicaBroken]);
    assert_eq!(room.steps.ops() - ops, 2, "the Undo's op and the values put back: two ops");
    assert_eq!(room.steps.parts().0 - sizes, 2, "both under the one grant (no request between)");
    assert!(!room.steps.held());
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(b.s.doc.numbering.nums.len(), stepped.numbering.nums.len(), "the list stays");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after a kept body undo");
}

/// Whether `outcomes` holds the Undo-history reset (review P-2).
fn undo_reset(outcomes: &[StepOutcome]) -> bool {
    outcomes.iter().any(|o| matches!(o, StepOutcome::UndoReset { text_key } if *text_key == wordcraft_live::failure::STEP_UNDO_RESET))
}

/// Review P-1, not sent: the submit never reached the transport. The replica is rebuilt and its
/// clocks reused; Undo history is dropped and the host told (P-2); the same step then goes
/// through and every editor converges (no clock was reused for content the room has).
#[test]
fn a_step_not_sent_is_put_back_and_its_clocks_reused() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.class("edit.undo"), Class::Step, "a step to undo");
    let before = a.s.doc.clone();
    let ops = room.steps.ops();
    // The request, then the submit, which never left.
    room.steps.fail_call_as(2, SendError::NotSent(StepFailure::LinkLost));
    a.caret(1, 0);
    assert!(!a.run("para.bullets", json!({})));
    let outcomes = a.le.take_step_outcomes();
    assert!(matches!(outcomes.first(), Some(StepOutcome::Failed { why: StepFailure::LinkLost, .. })), "{outcomes:?}");
    assert!(undo_reset(&outcomes), "the window is told Undo history went: {outcomes:?}");
    assert_ne!(a.le.class("edit.undo"), Class::Step, "no step left to undo");
    assert_eq!((room.steps.ops(), room.steps.held()), (ops, false), "nothing sent, the grant back");
    assert_unchanged(&a, &before, "the holder");
    assert_eq!(a.le.drift(&a.s), None);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})), "the same step, with the same clocks");
    typing(&mut a, 0, " typed");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.numbering.nums.len() > before.numbering.nums.len());
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after a step not sent");
}

/// Review P-1, refused: the room's definitive refusal puts the step back the same way, with the
/// Undo-history reset (P-2).
#[test]
fn a_step_the_room_refuses_is_put_back_and_says_undo_was_reset() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let before = a.s.doc.clone();
    room.steps.fail_call_as(2, SendError::Refused(StepFailure::LockLost));
    a.caret(1, 0);
    assert!(!a.run("para.bullets", json!({})));
    let outcomes = a.le.take_step_outcomes();
    assert!(matches!(outcomes.first(), Some(StepOutcome::Failed { why: StepFailure::LockLost, .. })) && undo_reset(&outcomes), "{outcomes:?}");
    assert_unchanged(&a, &before, "the holder");
    // A step with values only touches no body op: nothing to reset.
    room.steps.fail_call_as(2, SendError::Refused(StepFailure::LockLost));
    a.caret(0, 0);
    assert!(!a.run("layout.orientation", json!({"value": "landscape"})));
    let outcomes = a.le.take_step_outcomes();
    assert!(!undo_reset(&outcomes), "{outcomes:?}");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after refusals");
}

/// Review P-1, unknown: the op was handed over, then the link failed. The ops stay in the
/// replica and the step is submitted: here the room did order it, so it lands everywhere and
/// the step simply ran. No rebuild, no reset, no failure.
#[test]
fn a_step_whose_send_is_unknown_keeps_its_ops_and_the_room_settles_it() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    let before = a.s.doc.clone();
    let ops = room.steps.ops();
    room.steps.fail_call_as(2, SendError::Unknown(StepFailure::LinkLost));
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})), "it ran");
    assert!(a.le.take_step_outcomes().is_empty(), "no failure, no reset");
    assert_eq!(room.steps.ops(), ops + 1, "the room ordered it");
    assert!(!room.steps.held(), "settled by the order");
    assert_eq!(a.le.class("edit.undo"), Class::Step, "its Undo is kept");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.numbering.nums.len() > before.numbering.nums.len(), "the list reached Bob");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after an unknown send the room ordered");
    // Unknown, then the room refuses it after all: taken back, once; the replica keeps its ops
    // (R3's take-back returns it to the room's state).
    room.steps.fail_call_as(2, SendError::Unknown(StepFailure::LinkLost));
    room.steps.refuse_after_submit(StepFailure::LockLost);
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    let outcomes = a.le.take_step_outcomes();
    assert!(matches!(outcomes.as_slice(), [StepOutcome::TakenBack { why: StepFailure::LockLost, .. }]), "{outcomes:?}");
    assert_eq!(a.le.drift(&a.s), None, "the replica was not rebuilt");
    // Unknown, and no answer ever: the lease settles it with no second event (M-4).
    room.steps.order_again();
    room.steps.never_order();
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    a.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    room.steps.fail_call_as(2, SendError::Unknown(StepFailure::LinkLost));
    assert!(a.run("layout.orientation", json!({"value": "portrait"})));
    assert_eq!(a.le.holding().map(|o| o.phase), Some(OwnPhase::Submitted));
    now.store(1_000 + 12_000, Ordering::SeqCst);
    a.pump();
    assert!(a.le.holding().is_none() && !room.steps.held());
    assert!(a.le.take_step_outcomes().is_empty());
}

/// Review P-2: after the reset an older step's Undo is not attempted against an empty undo
/// manager (no second op, no `ReplicaBroken`).
#[test]
fn after_an_undo_reset_an_older_step_is_not_undone() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let (mut a, mut b) = (room.open("alice"), room.open("bob"));
    settle(&room.relay, &mut [&mut a, &mut b]);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room.relay, &mut [&mut a, &mut b]);
    room.steps.fail_call_as(2, SendError::NotSent(StepFailure::LinkLost));
    a.caret(0, 0);
    assert!(!a.run("insert.table", json!({"rows": 1, "cols": 1})));
    assert!(undo_reset(&a.le.take_step_outcomes()));
    let ops = room.steps.ops();
    let _ = a.run("edit.undo", json!({}));
    assert_eq!(room.steps.ops(), ops, "no step op for an Undo with no history");
    assert!(a.le.take_step_outcomes().iter().all(|o| !matches!(o, StepOutcome::Failed { why: StepFailure::ReplicaBroken, .. })));
    settle(&room.relay, &mut [&mut a, &mut b]);
    assert_same(&a, &b, "after the reset");
}

/// Review P-6: a queued step command refused at its turn (editing stopped while it waited)
/// gives one `Failed`, with no notice of W1's own and no `Ran`.
#[test]
fn a_queued_step_refused_at_its_turn_fails_without_a_notice() {
    let room = Room::new(&["One", "Two"], wordcraft_live::step::MAX_STEP_BYTES);
    let mut a = room.open("alice");
    settle(&room.relay, &mut [&mut a]);
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    a.le.set_clock(Box::new(move || clock.load(Ordering::SeqCst) as f64));
    let mut held = room.steps.join("holder");
    let token = grant(&mut held);
    a.caret(0, 0);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    assert!(is_pending(&a.le.run(&mut a.s, "layout.margins", &json!({"top": 20, "bottom": 20, "left": 20, "right": 20})).unwrap()));
    // The link breaks while both wait.
    room.relay.borrow_mut().conns[0].fail_sends = true;
    a.end_of(1);
    let _ = a.run("text.insert", json!({"text": " lost"}));
    a.pump();
    assert!(!a.le.editable());
    let _ = a.le.take_notices();
    now.store(1_000 + 10_001, Ordering::SeqCst);
    a.pump();
    let outcomes = a.le.take_step_outcomes();
    assert!(
        matches!(outcomes.as_slice(), [
            StepOutcome::Failed { command: c1, why: StepFailure::GaveUp, .. },
            StepOutcome::Failed { command: c2, why: StepFailure::LinkLost, .. },
        ] if c1 == "layout.orientation" && c2 == "layout.margins"),
        "{outcomes:?}"
    );
    assert_eq!(a.le.take_notices(), Vec::<String>::new(), "no notice of its own");
    held.release(token);
}

/// Review Q-1: with multipart on, an unknown outcome of a staged part counts as not sent (a
/// part is never ordered without its commit): the replica is rebuilt, and after the release the
/// room holds nothing of the step.
#[test]
fn an_unknown_staged_part_is_put_back_and_the_room_holds_nothing() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.le.set_steps_multipart(true);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    // The request, then part 1, whose outcome is unknown.
    room.steps.fail_call_as(2, SendError::Unknown(StepFailure::LinkLost));
    assert!(!a.run("design.scaleFontSizes", json!({"percent": 10})));
    let outcomes = a.le.take_step_outcomes();
    assert!(matches!(outcomes.first(), Some(StepOutcome::Failed { why: StepFailure::LinkLost, .. })), "{outcomes:?}");
    assert!(room.steps.discarded() >= 1, "the staged part was discarded at the release");
    assert_eq!((room.steps.ops(), room.steps.updates().len(), room.steps.held()), (0, 0, false));
    assert_unchanged(&a, &before, "the holder");
    assert_eq!(a.le.drift(&a.s), None, "the rebuilt replica is the window");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&b, &before, "the other editor");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after an unknown part");
}

/// Review Q-1: with multipart on, an unknown outcome of the commit keeps the step's ops and
/// values (the room may have applied it) and the step is submitted, waiting for the room.
#[test]
fn an_unknown_commit_keeps_the_ops_and_waits_submitted() {
    // The same step in a room of its own: how many parts it stages.
    let parts = {
        let room = Room::new(&["One", "Two"], 1024);
        let mut a = room.open("alice");
        settle(&room.relay, &mut [&mut a]);
        a.le.set_steps_multipart(true);
        a.caret(0, 0);
        assert!(a.run("design.scaleFontSizes", json!({"percent": 10})));
        room.steps.parts().0 as u32
    };
    assert!(parts > 1, "staged in parts");
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.le.set_steps_multipart(true);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    room.steps.never_order();
    // The request, every part, then the commit, whose outcome is unknown.
    room.steps.fail_call_as(parts + 2, SendError::Unknown(StepFailure::LinkLost));
    assert!(a.run("design.scaleFontSizes", json!({"percent": 10})), "it ran");
    assert_eq!(a.le.holding().map(|o| o.phase), Some(OwnPhase::Submitted), "waiting for the room");
    assert!(a.le.take_step_outcomes().is_empty(), "no failure, no reset");
    assert_eq!(room.steps.ops(), 1, "the room applied the commit");
    assert!(a.s.doc.changed_outside_body(&before).is_some(), "the holder keeps the change");
    assert_eq!(a.le.drift(&a.s), None, "the replica keeps its ops");
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after an unknown commit");
}
