//! Steps through the pump (design 7.3): real sessions joined through `LiveEditing`, the step
//! lock, `extras` root and blob store standing in as [`MemStepRoom`], [`MemExtras`] and
//! [`MemBlobs`] (lanes R1-R3), the body through the fake relay.

use std::sync::Arc;

use wordcraft_doc::Document;
use wordcraft_live::extras::{self, MemBlobs};
use wordcraft_live::step::{ExtrasReplica, MemExtras, MemStepRoom};
use wordcraft_live::{Class, StepFailure};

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
        let mut e = Ed::open(&self.relay, uid, Access::Edit, &self.bytes);
        e.le.attach_steps(Box::new(self.steps.join(uid)), Box::new(MemExtras::default()), Arc::new(self.blobs.clone()));
        e.le.set_steps_available(true);
        e.le.set_verify_every(0);
        e
    }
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
    let token = wordcraft_live::StepLock::request(&mut held, "layout", false).unwrap();
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 10, "bottom": 10, "left": 10, "right": 10})).unwrap();
    assert_eq!(r["step"], "waiting", "Alice waits for the step that runs");
    assert_eq!(a.le.step_waiting(), Some("layout.margins"));
    wordcraft_live::StepLock::release(&mut held, token);
    b.caret(1, 0);
    assert!(b.run("layout.margins", json!({"top": 30, "bottom": 30, "left": 30, "right": 30})), "Bob's step runs");
    // Alice's runs at her next pump, after Bob's: hers is the last word.
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.step_waiting(), None, "Alice's step ran");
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
    let notices = a.le.take_notices();
    assert!(
        notices.iter().any(|n| n == "This Undo would change the page layout, which someone else has changed since. It wasn't undone."),
        "{notices:?}"
    );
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

/// W1-3, design 12: a step over the room's cap is never refused for its size: its `extras` go
/// in parts under one grant, and every editor still ends up the same.
#[test]
fn a_step_over_the_cap_goes_in_parts() {
    let room = Room::new(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    // Every style at once: more than 1 KiB of values.
    assert!(a.run("design.scaleFontSizes", json!({"percent": 10})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "not refused");
    let (parts, largest) = room.steps.parts();
    assert!(
        parts + room.steps.states() > 1 && largest <= 1024,
        "in parts under the cap ({parts} parts, largest {largest}, {} states)",
        room.steps.states()
    );
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a step in parts");
}

/// Design 12: a single value larger than the cap makes the step a new room state, not a refusal.
#[test]
fn a_value_no_part_holds_makes_a_new_room_state() {
    let room = Room::new(&["One", "Two"], 2 * 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let long = "x".repeat(4 * 1024);
    assert!(a.run("file.properties", json!({"title": long})));
    settle(&room.relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "not refused");
    assert_eq!(room.steps.states(), 1, "sent as a new room state");
    assert_eq!(b.s.doc.core.title, a.s.doc.core.title);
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
    for seed in 0..seeds {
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
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room.relay, &mut refs);
        assert!(steps > 0, "seed {seed}: steps ran");
        let saver = 4;
        assert_all_same(&mut refs, saver, &format!("seed {seed}"));
    }
}
