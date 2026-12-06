//! Steps through the pump (design 7.3): real sessions joined through `LiveEditing` over
//! craft-live's in-memory relay with the step rules ([`MemRelay::with_steps`], lanes R1-R3), the
//! `extras` root in each replica, and [`MemBlobs`] as the room's blob store. The saver connects
//! with the `step` capability, every editor with `steps`; all of them run on one test clock.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use craft_collab::{CAP_STEP, CAP_STEPS, STEP_SCOPE};
use wordcraft_doc::{Document, Path, StoryRef};
use wordcraft_engine::CmdError;
use wordcraft_live::extras::{BlobRef, BlobStore, MemBlobs};
use wordcraft_live::testing::{MemHub, MemRelay};
use wordcraft_live::{BlobNotice, Class, OwnPhase, StepFailure, StepOutcome, StepsOff, is_pending};

use super::*;

// W4d begin
#[path = "steps_w4d.rs"]
mod w4d;
// W4d end.

// W4a: page setup and page numbers.
mod layout;

// W4c begin
mod w4c;
// W4c end.

/// An editor of a room with steps.
type Ed = super::Ed<Lossy>;

/// An editor's link to the room: the relay's own, with one fault added. When `lose_answer` is
/// set, the next fenced submit (a step's op) reaches the relay and the send then reports a
/// failure, as when the bytes went out just before the network failed: the send's outcome is
/// unknown here (craft-live's `SendError::Unknown`). With `and_drop` the link drops too.
struct Lossy {
    inner: MemHub,
    relay: MemRelay,
    lose_answer: Cell<bool>,
    and_drop: Cell<bool>,
}

impl std::ops::Deref for Lossy {
    type Target = MemHub;
    fn deref(&self) -> &MemHub {
        &self.inner
    }
}

impl Hub for Lossy {
    fn send(&mut self, msg: ClientMsg) -> craft_collab::Result<()> {
        let fenced = matches!(&msg, ClientMsg::Submit { fence: Some(_), .. });
        self.inner.send(msg)?;
        if fenced && self.lose_answer.replace(false) {
            if self.and_drop.get() {
                self.relay.drop_link(&self.inner);
            }
            return Err(craft_collab::Error::Refused("the link failed after the send".into()));
        }
        Ok(())
    }
    fn poll(&mut self) -> Vec<ServerMsg> {
        self.inner.poll()
    }
    fn connected(&self) -> bool {
        self.inner.connected()
    }
    fn set_token(&mut self, token: String) {
        self.inner.set_token(token);
    }
    fn set_space(&mut self, space: u32) {
        self.inner.set_space(space);
    }
    fn close(&mut self) {
        self.inner.close();
    }
    fn set_wake(&mut self, wake: &craft_collab::Wake) {
        self.inner.set_wake(wake);
    }
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// The one clock of a test, in milliseconds: the relay's and every editor's.
#[derive(Clone)]
struct Clock(Arc<AtomicU64>);

impl Clock {
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }
    fn set(&self, ms: f64) {
        self.0.store(ms.to_bits(), Ordering::SeqCst);
    }
    fn add(&self, ms: f64) {
        self.set(self.get() + ms);
    }
}

struct Room {
    relay: MemRelay,
    blobs: MemBlobs,
    bytes: Vec<u8>,
    clock: Clock,
}

impl Room {
    fn new(paras: &[&str]) -> Room {
        let relay = MemRelay::with_steps();
        let clock = Clock(Arc::new(AtomicU64::new(1_000f64.to_bits())));
        let c = clock.clone();
        relay.set_clock(move || c.get());
        Room { relay, blobs: MemBlobs::default(), bytes: file(paras), clock }
    }

    /// A room whose relay orders ops of at most `max_bytes`.
    fn capped(paras: &[&str], max_bytes: u64) -> Room {
        let room = Room::new(paras);
        room.relay.set_step_terms(max_bytes, false);
        room
    }

    /// An editor with steps on (the saver when `uid` is [`SERVICE_UID`]).
    fn open(&self, uid: &str) -> Ed {
        self.open_with(uid, Arc::new(self.blobs.clone()))
    }

    /// An editor reading and writing blobs through `blobs`.
    fn open_with(&self, uid: &str, blobs: Arc<dyn BlobStore + Send + Sync>) -> Ed {
        let caps: &[&str] = if uid == SERVICE_UID { &[CAP_STEP] } else { &[CAP_STEPS] };
        self.open_caps(uid, caps, blobs)
    }

    fn open_caps(&self, uid: &str, caps: &[&str], blobs: Arc<dyn BlobStore + Send + Sync>) -> Ed {
        let hub = Lossy {
            inner: self.relay.connect_with_caps(uid, &display(uid), true, caps),
            relay: self.relay.clone(),
            lose_answer: Cell::new(false),
            and_drop: Cell::new(false),
        };
        let mut s = Session::new(Document::new());
        let mut le = LiveEditing::start_as(hub, ROOM, &self.bytes, "plan.docx", &mut s, Access::Edit).unwrap();
        let c = self.clock.clone();
        le.set_clock(Box::new(move || c.get()));
        le.set_blob_store(blobs);
        le.set_verify_every(0);
        Ed { s, le }
    }

    /// Whether a step grant is held now.
    fn held(&self) -> bool {
        self.relay.holder(STEP_SCOPE).is_some()
    }

    /// The step ops the relay ordered.
    fn step_ops(&self) -> usize {
        self.relay.ops().iter().filter(|m| matches!(m, ServerMsg::Op { step: Some(_), .. })).count()
    }

    /// The largest op the relay ordered, as its debug form's length.
    fn largest_op(&self) -> usize {
        self.relay.ops().iter().map(|m| format!("{m:?}").len()).max().unwrap_or(0)
    }
}

fn display(uid: &str) -> String {
    let mut c = uid.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Pump every editor until the room is quiet and no step is open, the clock moving 10 ms a
/// round.
fn settle(room: &Room, eds: &mut [&mut Ed]) {
    for _ in 0..400 {
        for e in eds.iter_mut() {
            e.pump();
        }
        room.clock.add(10.0);
        if room.relay.quiet() && eds.iter().all(|e| e.le.holding().is_none()) {
            for e in eds.iter_mut() {
                e.pump();
            }
            return;
        }
    }
    panic!("the room never went quiet");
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

/// Whether `outcomes` holds the Undo-history reset (review P-2).
fn undo_reset(outcomes: &[StepOutcome]) -> bool {
    outcomes.iter().any(|o| matches!(o, StepOutcome::UndoReset { .. }))
}

/// The failures among `outcomes`.
fn failures(outcomes: &[StepOutcome]) -> Vec<StepFailure> {
    outcomes.iter().filter_map(|o| if let StepOutcome::Failed { why, .. } = o { Some(*why) } else { None }).collect()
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
        let room = Room::new(&["Alpha beta", "Gamma", "Delta"]);
        let (mut a, mut b, mut c, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.steps_available(), "{id}: the room takes steps");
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
        // During: the peers type before the step reaches them.
        typing(&mut b, 1, " b2");
        typing(&mut c, 2, " c2");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.s.doc != before, "{id} changed the document");
        typing(&mut b, 1, " b3");
        typing(&mut c, 2, " c3");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(!room.held(), "{id}: the lock went back");
        assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
        assert_eq!(room.step_ops(), 1, "{id}: one op");
        let t = texts(&a.s.doc).join("|");
        assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, id);
    }
}

/// Design 7.3: a joiner after steps (its replay holds the step ops and their `extras`) matches.
#[test]
fn a_joiner_after_steps_matches() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 1);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("styles.modify", json!({"style": "Normal", "chr": {"italic": true}})));
    typing(&mut b, 2, " more");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut saver, &mut late]);
    assert!(late.s.doc.last_section.landscape, "the joiner has the step");
    assert_all_same(&mut [&mut a, &mut b, &mut late, &mut saver], 3, "a joiner");
}

/// Design 7.3, review M-7: two holders ask in the same pump; the second waits naming the first,
/// and both steps land, one after the other, the same on every editor.
#[test]
fn two_holders_in_one_pump_both_land_in_one_order() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(1, 0);
    let r = b.le.run(&mut b.s, "layout.margins", &json!({"top": 30, "bottom": 30, "left": 30, "right": 30})).unwrap();
    assert!(is_pending(&r), "{r}");
    b.pump();
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 10, "bottom": 10, "left": 10, "right": 10})).unwrap();
    assert!(is_pending(&r), "Alice waits for Bob's step: {r}");
    for _ in 0..3 {
        a.pump();
    }
    assert_eq!(a.le.step_waiting(), Some("layout.margins"));
    let own = a.le.holding().expect("holding while it waits");
    assert_eq!((own.command.as_str(), own.kind), ("layout.margins", "layout"));
    assert_eq!(own.phase, OwnPhase::Waiting { holder: "Bob".into() }, "with the holder's name");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.step_waiting(), None, "Alice's step ran");
    assert_eq!(a.le.holding(), None, "her step is over");
    let ran = a.le.take_step_ran();
    assert!(ran.len() == 1 && ran[0].command == "layout.margins" && ran[0].result.is_ok(), "its result comes later: {ran:?}");
    assert_eq!(b.s.doc.last_section.margin_top, 10.0, "Alice's margins, set last, everywhere");
    assert_eq!(room.step_ops(), 2);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "two holders");
}

/// Design 3, rows 15 and 17, W1-6, merge plan step 6: a step is one undo step of its own. Typed
/// right after it is undone first, then the step (through craft-live's `step_undo`), then Redo
/// brings it back as a step; the other editor follows each time.
#[test]
fn a_step_then_fast_typing_then_undo_takes_them_back_in_turn() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let file = a.s.doc.clone();
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.end_of(1);
    for c in ["x", "y", "z"] {
        a.s.run("text.insert", &json!({"text": c})).unwrap();
    }
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Twoxyz"]);
    assert_ne!(a.le.class("edit.undo"), Class::Step, "the typing is undone first, as any edit");
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Two"], "the typing went");
    assert!(b.s.doc.numbering.nums.len() > file.numbering.nums.len(), "the step stays");
    assert_eq!(a.le.class("edit.undo"), Class::Step, "Undo of the step runs as a step");
    let ops = room.step_ops();
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), ops + 1, "the Undo is one step op");
    assert_unchanged(&b, &file, "the step is undone everywhere");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
    assert_eq!(a.le.class("edit.redo"), Class::Step, "Redo of the step runs as a step");
    assert!(a.run("edit.redo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), ops + 2, "the Redo is one step op");
    assert!(b.s.doc.numbering.nums.len() > file.numbering.nums.len(), "Redo brings it back");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Redo");
}

/// Merge plan step 13: a step that changed only `extras` has no entry in craft-live's undo
/// history (its `undo_steps` is 0). Its Undo goes back as an untracked step, and the body steps
/// around it are still undone by exactly their own entries.
#[test]
fn undo_counts_hold_with_steps_that_change_only_extras() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let file = a.s.doc.clone();
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let bulleted = a.s.doc.clone();
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    typing(&mut a, 0, " typed");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.last_section.landscape);
    // The typing, the page turn (values only), then the bullets (body and values).
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Two"]);
    assert!(b.s.doc.last_section.landscape, "the page turn stays");
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(!b.s.doc.last_section.landscape, "the page turn is undone");
    assert_unchanged(&b, &bulleted, "only the page turn went");
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &file, "the bullets went too");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after three Undos");
}

/// Design 3, rows 15 and 16: an Undo of a step whose key another editor's later step wrote is
/// refused with the step's `{what}`; the other editor's own Undo of typing still works.
#[test]
fn undo_of_a_step_overwritten_since_is_refused() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(0, 0);
    assert!(b.run("layout.margins", json!({"top": 20, "bottom": 20, "left": 20, "right": 20})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    typing(&mut b, 1, " typed");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_notices();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind: "layout" }]);
    // G-7: the failure is the one report; the window renders and translates it.
    assert_eq!(a.le.take_notices(), Vec::<String>::new(), "no notice of its own");
    assert!(b.run("edit.undo", json!({})), "Bob's Undo of his typing");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&a.s.doc), ["One", "Two"]);
    assert!(a.s.doc.last_section.landscape && a.s.doc.last_section.margin_top == 20.0);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refused Undo");
}

/// W1-3: a picture over 256 KiB that a step brings goes once, through the blob store, and not
/// in its paragraph or the step's values.
#[test]
fn pictures_go_once_large_ones_through_the_blob_store() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(room.step_ops(), 0, "a shared picture is no step");
    assert_eq!(a.le.class("picture.change"), Class::Generic);
    let r = a.le.run(&mut a.s, "picture.change", &json!({"data": big64}));
    assert!(r.is_ok(), "{r:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()), "Bob has the large picture");
    assert_eq!(room.blobs.len(), 1, "it went through the blob store");
    assert!(room.largest_op() < 200 * 1024, "no op carries it ({} bytes)", room.largest_op());
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "pictures");
}

/// Review G-2: a step over the room's cap (staging is the room's, and off here) is refused as
/// too large, and nothing of it is anywhere.
#[test]
fn a_step_over_the_cap_is_too_large() {
    let room = Room::capped(&["One", "Two"], 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let before = a.s.doc.clone();
    let _ = a.run("design.scaleFontSizes", json!({"percent": 10}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::TooLarge], "{outcomes:?}");
    assert_unchanged(&a, &before, "the holder");
    assert_unchanged(&b, &before, "the other editor");
    assert_eq!((room.step_ops(), room.held()), (0, false));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a step too large");
}

/// Design 12, review G-2: a single value larger than the cap goes to the blob store whole, and
/// the step still goes as one op.
#[test]
fn a_value_no_op_holds_goes_to_the_blob_store() {
    let room = Room::capped(&["One", "Two"], 2 * 1024);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let long = "x".repeat(4 * 1024);
    assert!(a.run("file.properties", json!({"title": long})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "not refused");
    assert_eq!((room.step_ops(), room.blobs.len()), (1, 1), "one op, the value in the store");
    assert_eq!(b.s.doc.core.title, a.s.doc.core.title);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a value in the store");
}

/// Review G-1, P-1 not sent: the link drops after the grant, before the step's op could go out.
/// Nothing of it is anywhere, the failure is the only report, and once the link is back the same
/// step goes through.
#[test]
fn a_step_not_sent_is_put_back_whole() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    let before = a.s.doc.clone();
    let _ = a.le.take_notices();
    // The grant comes while Bob has not drained yet, then the link drops.
    let _ = a.le.run(&mut a.s, "para.bullets", &json!({}));
    for _ in 0..20 {
        if a.le.holding().is_some_and(|h| h.phase == OwnPhase::Granted) {
            break;
        }
        a.pump();
    }
    assert_eq!(a.le.holding().map(|h| h.phase), Some(OwnPhase::Granted), "granted, draining");
    room.relay.drop_link(a.le.hub());
    for _ in 0..20 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
    }
    assert_eq!(room.step_ops(), 0, "nothing was sent while the link was down");
    // At the rejoin the grant is known gone with the old link: one `LinkLost`.
    room.relay.restore_link(a.le.hub());
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::LinkLost], "one failure: {outcomes:?}");
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    let notices = a.le.take_notices();
    assert!(!notices.iter().any(|n| n == wordcraft_live::failure::STEP_FAILED), "no notice of its own (G-7): {notices:?}");
    assert_eq!(room.step_ops(), 0);
    assert_unchanged(&a, &before, "the holder");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&b, &before, "the other editor");
    assert_eq!(a.le.drift(&a.s), None, "the holder's window is its replica");
    // Typing goes on, and the step works the second time.
    typing(&mut a, 0, " typed");
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(b.s.doc.numbering.nums.len() > before.numbering.nums.len(), "the list reached Bob");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second try");
}

/// Review M-6, P-1 refused, P-2, merge plan step 13: the room refuses a step's op after it ran
/// here. Its result comes first, then one `TakenBack` and one Undo-history reset; craft-live takes
/// the replica back to the room's state and every editor converges.
#[test]
fn a_step_the_room_refuses_after_it_ran_is_taken_back_once() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    typing(&mut a, 0, " typed");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    let before = a.s.doc.clone();
    room.relay.refuse_next_step_op(craft_collab::FENCED);
    let r = a.le.run(&mut a.s, "para.bullets", &json!({}));
    assert!(r.is_ok(), "{r:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    let taken: Vec<_> = outcomes.iter().filter(|o| matches!(o, StepOutcome::TakenBack { .. })).collect();
    assert_eq!(taken.len(), 1, "one take-back: {outcomes:?}");
    assert!(matches!(taken[0], StepOutcome::TakenBack { command, why: StepFailure::LockLost, .. } if command == "para.bullets"), "{outcomes:?}");
    assert!(undo_reset(&outcomes), "the Undo history went with the replica: {outcomes:?}");
    assert!(failures(&outcomes).is_empty(), "no second event: {outcomes:?}");
    assert_eq!(room.step_ops(), 0);
    assert_unchanged(&a, &before, "the holder, taken back");
    assert_unchanged(&b, &before, "the other editor");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the take-back");
}

/// Review Q-2, merge plan step 13: the room never answers a sent step. At its lease plus
/// craft-live's order slack the replica is given up (the link ends broken, its unconfirmed state
/// kept for a copy) and the step is taken back once, as a lost link: never a second step on a
/// replica the room may not hold.
#[test]
fn a_step_whose_order_never_comes_gives_the_replica_up() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    room.relay.swallow_next_step_op();
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"}));
    assert!(r.is_ok(), "{r:?}");
    for _ in 0..20 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
    }
    assert_eq!(a.le.holding().map(|h| h.phase), Some(OwnPhase::Submitted), "sent, waiting for the room");
    room.clock.add(10_000.0 + 2_500.0);
    a.pump();
    let outcomes = a.le.take_step_outcomes();
    assert!(
        outcomes.iter().any(|o| matches!(o, StepOutcome::TakenBack { why: StepFailure::LinkLost, .. })),
        "taken back as a lost link: {outcomes:?}"
    );
    assert_eq!(outcomes.iter().filter(|o| matches!(o, StepOutcome::TakenBack { .. })).count(), 1);
    assert_eq!(a.le.holding(), None);
    assert!(matches!(a.le.status(), LiveStatus::Broken(_)), "the replica was given up: {:?}", a.le.status());
    assert!(a.le.has_unmerged(), "its unconfirmed state was handed over for a copy (review m-9)");
    assert_eq!(room.step_ops(), 0);
}

/// Review G-5: `run` asks and returns the shared "not run yet" result; the command runs at the
/// pump the room has drained, and its result comes then.
#[test]
fn a_step_runs_at_the_pump_the_room_has_drained() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert!(is_pending(&r), "{r}");
    assert!(!a.s.doc.last_section.landscape, "not run yet");
    assert_eq!(a.le.step_waiting(), Some("layout.orientation"));
    let mut pumps = 0;
    while a.le.step_waiting().is_some() {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
        pumps += 1;
        assert!(pumps < 200);
    }
    assert!(pumps >= 2, "it ran at a later pump ({pumps})");
    assert!(a.s.doc.last_section.landscape);
    let ran = a.le.take_step_ran();
    assert!(ran.len() == 1 && ran[0].command == "layout.orientation" && ran[0].result.is_ok(), "{ran:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(!room.held(), "the grant went back once ordered");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after a drained step");
}

/// Review G-6: a step that waits for another editor's gives up after craft-live's give-up on the
/// link's clock, whatever the pump rate, with one event.
#[test]
fn a_waiting_step_gives_up_on_the_clock() {
    let room = Room::new(&["One"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    // Bob's step holds the grant: its op is kept by the bus until the lease ends.
    room.relay.swallow_next_step_op();
    b.caret(0, 0);
    let _ = b.le.run(&mut b.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9}));
    for _ in 0..20 {
        b.pump();
        saver.pump();
        a.pump();
        room.clock.add(10.0);
    }
    assert!(room.held());
    a.caret(0, 0);
    let asked = room.clock.get();
    assert!(is_pending(&a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).unwrap()));
    for _ in 0..50 {
        a.pump();
    }
    room.clock.set(asked + 9_500.0);
    a.pump();
    assert_eq!(a.le.step_waiting(), Some("layout.orientation"), "9.5 s: still waiting, however many pumps");
    assert!(a.le.take_step_failures().is_empty());
    room.clock.set(asked + 10_001.0);
    a.pump();
    assert_eq!(a.le.step_waiting(), None);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::GaveUp]);
    assert!(a.le.take_step_ran().is_empty(), "one event only");
    assert!(!a.s.doc.last_section.landscape);
}

/// Run `id` on `a` and let the room drain while `a` is not pumped for 12 s (past the usual
/// 10 s lease, within the long one), then pump `a` once.
fn granted_then_late(room: &Room, a: &mut Ed, others: &mut [&mut Ed], id: &str, params: Value) {
    let r = a.le.run(&mut a.s, id, &params).unwrap();
    assert!(is_pending(&r), "{id}: {r}");
    for _ in 0..20 {
        if a.le.holding().is_some_and(|h| h.phase == OwnPhase::Granted) {
            break;
        }
        a.pump();
    }
    assert_eq!(a.le.holding().map(|h| h.phase), Some(OwnPhase::Granted), "{id}: granted");
    for _ in 0..5 {
        for e in others.iter_mut() {
            e.pump();
        }
    }
    room.clock.add(12_000.0);
    a.pump();
}

/// Merge plan steps 4 and 13 (review m-1): a command that may upload asks for the long lease, so
/// it is still sent and ordered when it runs 12 s after its grant; a command on the usual lease
/// in the same spot times out, and nothing of it is anywhere.
#[test]
fn a_slow_step_keeps_its_long_lease() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.class("references.updateFields"), Class::StepSlow);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    granted_then_late(&room, &mut a, &mut [&mut b, &mut saver], "picture.change", json!({"data": big64}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "sent on the long lease");
    assert_eq!(a.le.take_step_ran().len(), 1);
    assert_eq!(room.step_ops(), 1, "ordered");
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()), "Bob has the picture");

    let before = b.s.doc.clone();
    a.caret(0, 0);
    granted_then_late(&room, &mut a, &mut [&mut b, &mut saver], "layout.orientation", json!({"value": "landscape"}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    // The usual lease ran out: with the test clock it is the relay's fence that refuses the op
    // (`LockLost`, the lease gone when it came), not craft-live's late guard (`Timeout`).
    let late = a.le.take_step_failures();
    assert_eq!(late, vec![StepFailure::LockLost], "the usual lease ran out");
    assert_eq!(room.step_ops(), 1, "not sent");
    assert_unchanged(&b, &before, "the other editor");
    assert!(!a.s.doc.last_section.landscape);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the late steps");
}

/// Review M-11, G-3: a blob another editor cannot read yet is waited for and tried again, never
/// left out; the host is told at once, as stuck after 60 s, and when it came; bytes that do not
/// match their sha256 count as missing; no checkpoint file is made meanwhile.
#[test]
fn a_blob_not_there_yet_is_tried_again_and_told_to_the_host() {
    let room = Room::new(&["One", "Two"]);
    let lagging = Flaky { inner: room.blobs.clone(), ..Flaky::default() };
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open_with(SERVICE_UID, Arc::new(lagging.clone())));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = saver.le.take_blob_notices();
    lagging.hidden.store(true, Ordering::SeqCst);
    assert!(a.run("picture.change", json!({"data": big64})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()), "Bob reads it");
    assert!(!saver.le.unresolved_blobs().is_empty(), "the saver waits for it");
    assert!(matches!(saver.le.take_blob_notices().as_slice(), [BlobNotice::Waiting { .. }]));
    assert!(saver.le.checkpoint().is_err(), "no checkpoint while a blob is missing");
    room.clock.add(61_000.0);
    saver.pump();
    assert!(matches!(saver.le.take_blob_notices().as_slice(), [BlobNotice::Stuck { .. }]));
    lagging.hidden.store(false, Ordering::SeqCst);
    lagging.corrupt.store(true, Ordering::SeqCst);
    saver.pump();
    assert!(!saver.le.unresolved_blobs().is_empty(), "bytes that do not match their sha256 are not taken");
    lagging.corrupt.store(false, Ordering::SeqCst);
    saver.pump();
    assert!(saver.le.unresolved_blobs().is_empty(), "tried again, and there");
    assert!(matches!(saver.le.take_blob_notices().as_slice(), [BlobNotice::Resolved]));
    assert!(saver.s.doc.media.values().any(|m| m.len() == big.len()));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "once the blob came");
}

/// Review G-3: an upload that fails is a failure the holder can try again, never bytes written
/// inline; nothing of the step goes out.
#[test]
fn a_failed_upload_is_a_failure_never_inline_bytes() {
    let room = Room::new(&["One", "Two"]);
    let store = Flaky { inner: room.blobs.clone(), ..Flaky::default() };
    let (mut a, mut b, mut saver) = (room.open_with("alice", Arc::new(store.clone())), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let (big, big64) = with_picture_selected(&mut a);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let before = a.s.doc.clone();
    store.refuse_puts.store(true, Ordering::SeqCst);
    let _ = a.run("picture.change", json!({"data": big64.clone()}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::UploadFailed]);
    assert_eq!(room.step_ops(), 0, "nothing was sent");
    assert_unchanged(&a, &before, "the holder");
    assert!(!b.s.doc.media.values().any(|m| m.len() == big.len()));
    assert!(room.largest_op() < 200 * 1024, "no op carries the bytes inline ({} bytes)", room.largest_op());
    store.refuse_puts.store(false, Ordering::SeqCst);
    assert!(a.run("picture.change", json!({"data": big64})), "tried again");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.s.doc.media.values().any(|m| m.len() == big.len()));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second try");
}

/// X-1, merge plan steps 8 and 13: why the room takes no steps is the relay's reason (its
/// `REASON_*` constants): `off`, `old_peer` (an editor without `steps`), `no_saver`. A step
/// command is refused with `Unavailable`, through the failure only (once, Q-4).
#[test]
fn steps_off_says_why() {
    let room = Room::new(&["One"]);
    let mut a = room.open("alice");
    settle(&room, &mut [&mut a]);
    assert!(!a.le.steps_available(), "no saver: no steps");
    assert_eq!(a.le.steps_off(), Some(StepsOff::NoSaver));
    let mut saver = room.open(SERVICE_UID);
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(a.le.steps_available());
    assert_eq!(a.le.steps_off(), None);
    room.relay.steps_off(true);
    settle(&room, &mut [&mut a, &mut saver]);
    assert_eq!(a.le.steps_off(), Some(StepsOff::Off));
    assert!(!a.le.allows("layout.margins"), "greyed while the room takes none");
    let _ = a.le.take_notices();
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9}));
    // Off: today's per-command text (design 6.3), as a refusal and its notice; no step failure.
    let today = "Page setup is locked during live editing.";
    assert!(matches!(&r, Err(CmdError::Disabled(t)) if t == today), "refused with today's text, never Ok: {r:?}");
    assert_eq!(a.le.take_step_failures(), vec![]);
    assert_eq!(a.le.take_notices(), [today]);
    room.relay.steps_off(false);
    let mut old = room.open_caps("old", &[], Arc::new(room.blobs.clone()));
    settle(&room, &mut [&mut a, &mut saver, &mut old]);
    assert_eq!(a.le.steps_off(), Some(StepsOff::OldPeer));
    // An older editor in the room keeps its own text, reported as the step's failure (row 18).
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9}));
    assert!(matches!(&r, Err(CmdError::Disabled(code)) if code == StepFailure::Unavailable.code()), "{r:?}");
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Unavailable]);
    assert_eq!(StepFailure::Unavailable.text_key(a.le.steps_off()), StepsOff::OldPeer.text_key());
    room.relay.drop_link(old.le.hub());
    settle(&room, &mut [&mut a, &mut saver]);
    assert!(a.le.allows("layout.margins"));
}

/// Review Q-4: a step command that fails inside its own `run` (refused before anything was
/// sent: here an undo conflict found under the grant) answers the "reported" result, and its
/// failure comes once, as its outcome; the window shows it from there only.
#[test]
fn a_step_that_fails_in_its_own_run_is_reported_once() {
    let room = Room::new(&["One"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    a.caret(0, 0);
    let r = a.le.run(&mut a.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9}));
    assert!(r.is_ok());
    settle(&room, &mut [&mut a, &mut saver]);
    let _ = a.le.take_step_outcomes();
    room.relay.refuse_next_step_request(craft_collab::STEP_NO_RIGHT, None, None);
    let r = a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"}));
    settle(&room, &mut [&mut a, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::NoRight], "a lasting refusal, its own text (m-3): {outcomes:?}");
    let r = r.unwrap();
    assert!(is_pending(&r), "no error of its own: {r}");
}

/// Merge plan step 9: craft-live's own step denied while its grant lingers (the bus kept it)
/// names this editor; the window never shows "waiting for" its own name.
#[test]
fn a_denial_naming_this_editor_is_no_wait_for_itself() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    room.relay.keep_next_done();
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.run("layout.margins", json!({"top": 9, "bottom": 9, "left": 9, "right": 9}));
    for _ in 0..10 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
        if let Some(own) = a.le.holding() {
            assert_ne!(own.phase, OwnPhase::Waiting { holder: "Alice".into() }, "never waiting for herself");
        }
    }
    room.relay.expire_step();
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the lingering grant");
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
    // W4a: page setup and page numbers.
    ("layout.pageNumberFormat", r#"{"format": "upperRoman", "start": 3}"#),
    ("layout.size", r#"{"name": "A4"}"#),
    ("layout.lineNumbers", r#"{"value": "continuous"}"#),
    ("layout.hyphenation", r#"{"value": true}"#),
    ("layout.verticalAlign", r#"{"value": "center"}"#),
    ("layout.sectionRtl", r#"{"value": true}"#),
    ("layout.textDirection", r#"{"value": "down"}"#),
    ("layout.differentFirstPage", r#"{"value": true}"#),
    ("layout.differentOddEven", r#"{"value": true}"#),
    ("layout.documentGrid", r#"{"type": "lines", "linesPerPage": 30}"#),
    ("insert.pageNumber", r#"{"position": "top", "align": "right", "format": "x of y"}"#),
    ("insert.pageNumber", r#"{"position": "current"}"#),
    // W4b begin
    ("para.multilevel", "{}"),
    ("para.restartNumbering", "{}"),
    ("para.setNumberingValue", r#"{"value": 7}"#),
    ("list.multilevelPreset", r#"{"preset": "headings"}"#),
    // W4b end.
    // W4c begin
    ("table.quick", r#"{"kind": "tabular"}"#),
    ("table.fromText", r#"{"separator": "comma"}"#),
    ("table.insertRowBelow", "{}"),
    ("table.shading", r#"{"color": "FFCC00"}"#),
    ("table.borders", r#"{"kind": "all", "width": 2.0}"#),
    ("table.newStyle", r#"{"name": "Seq table"}"#),
    // W4c end.
];

/// Where the W4a rows start in [`SEQUENCE`]: the sweep fails on an error from one of these and
/// needs each of them to have run at least once (W4a fix round 1, M-4).
const W4A_FROM: usize = 15;

/// How many W4a rows there are; the W4b rows follow them in [`SEQUENCE`].
const W4A_LEN: usize = 12;

/// Count one W4a row's step that ran; an error is a failure of the sweep.
fn tally(ran: &mut [usize], seed: u64, command: &str, params: &Value, result: &Result<Value, CmdError>) {
    let Some(i) = SEQUENCE
        .iter()
        .skip(W4A_FROM)
        .take(W4A_LEN)
        .position(|(id, p)| *id == command && serde_json::from_str::<Value>(p).ok().as_ref() == Some(params))
    else {
        return;
    };
    match result {
        Ok(v) if is_pending(v) => {}
        Ok(_) => ran[i] += 1,
        Err(e) => panic!("seed {seed}: {command} {params} failed: {e:?}"),
    }
}

// W4b begin
/// The list rows of [`SEQUENCE`]: each must run at least once over the seeds of the sweep.
const W4B_ROWS: &[&str] = &["para.multilevel", "para.restartNumbering", "para.setNumberingValue", "list.multilevelPreset"];

/// The first body paragraph this editor shows in a list.
fn first_listed(e: &Ed) -> Option<usize> {
    e.s.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.props.numbering.is_some_and(|n| n.num != 0)))
}
// W4b end.

/// After a seed's last settle: count the steps that ran at a later pump (the W4a rows of the first
/// two editors, the W4b rows of any), failing the sweep on an error from one, and check that every
/// list a paragraph names is defined.
fn count_later_steps(refs: &mut [&mut Ed], seed: u64, ran: &mut [usize], w4b_run: &mut Vec<&'static str>) {
    for (i, e) in refs.iter_mut().enumerate() {
        for r in e.le.take_step_ran() {
            if i < 2 {
                tally(ran, seed, &r.command, &r.params, &r.result);
            }
            if let Some(id) = W4B_ROWS.iter().find(|row| **row == r.command) {
                assert!(r.result.is_ok(), "seed {seed}: {id} failed when it ran: {:?}", r.result);
                w4b_run.push(id);
            }
        }
        let n = &e.s.doc.numbering;
        for p in e.s.doc.body.iter().filter_map(|b| b.as_para()) {
            if let Some(r) = p.props.numbering.filter(|r| r.num != 0) {
                assert!(n.num(r.num).is_some(), "seed {seed}: a paragraph names list {} that nobody defined", r.num);
            }
        }
    }
}

/// W1-7, merge plan step 13 (the sweep under craft-live's relay): sequences of steps by two
/// holders, with two other editors typing between and during them, then a late joiner: every
/// editor and the saver's file end up the same. Seeds from `WORDCRAFT_STEP_SEEDS` (a count), 12
/// by default.
#[test]
fn step_sequences_with_typing_converge() {
    let seeds: u64 = std::env::var("WORDCRAFT_STEP_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(12);
    let from: u64 = std::env::var("WORDCRAFT_STEP_SEED_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut ran = vec![0usize; W4A_LEN];
    // W4b begin
    let mut w4b_count: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    // W4b end.
    for seed in from..seeds {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta epsilon", ""]);
        let mut eds: Vec<Ed> = ["alice", "bob", "carol", "dan", SERVICE_UID].iter().map(|u| room.open(u)).collect();
        {
            let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
            settle(&room, &mut refs);
        }
        let mut rng = Rng(seed);
        let mut steps = 0;
        // W4b begin
        let mut w4b_run: Vec<&'static str> = Vec::new();
        let mut w4b_after: Option<(usize, &str, &str)> = None;
        // W4b end.
        for _ in 0..40 {
            // W4b begin
            if let Some((k, id, params)) = w4b_after.take() {
                let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
                settle(&room, &mut refs);
                let e = &mut eds[k];
                if let Some(i) = first_listed(e) {
                    e.caret(i, 0);
                    let r = e.le.run(&mut e.s, id, &serde_json::from_str(params).unwrap());
                    let v = r.as_ref().unwrap_or_else(|err| panic!("seed {seed}: {id} failed to run: {err:?}"));
                    if !is_pending(v) {
                        w4b_run.push(id);
                    }
                    steps += 1;
                }
                let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
                settle(&room, &mut refs);
            }
            // W4b end.
            let k = rng.below(4);
            let e = &mut eds[k];
            match rng.below(5) {
                0 if k < 2 => {
                    let (id, params) = SEQUENCE[rng.below(SEQUENCE.len())];
                    let para = rng.below(e.s.doc.body.len());
                    if e.s.doc.body[para].as_para().is_some() {
                        e.caret(para, 0);
                    }
                    // W4b begin
                    if matches!(id, "para.restartNumbering" | "para.setNumberingValue") {
                        // These need the caret in a list paragraph. Number this one first when
                        // the editor has no list; either way the row runs after every editor
                        // has settled, so no later typing moves its caret off the list.
                        if first_listed(e).is_none() {
                            let _ = e.le.run(&mut e.s, "para.numbering", &json!({}));
                        }
                        w4b_after = Some((k, id, params));
                        continue;
                    }
                    // W4b end.
                    let params: Value = serde_json::from_str(params).unwrap();
                    let r = e.le.run(&mut e.s, id, &params);
                    tally(&mut ran, seed, id, &params, &r);
                    // W4b begin
                    if W4B_ROWS.contains(&id) {
                        let v = r.as_ref().unwrap_or_else(|err| panic!("seed {seed}: {id} failed to run: {err:?}"));
                        if !is_pending(v) {
                            w4b_run.push(id);
                        }
                    }
                    // W4b end.
                    steps += 1;
                }
                1 | 2 => {
                    let paras: Vec<usize> = e.s.doc.body.iter().enumerate().filter(|(_, b)| b.as_para().is_some()).map(|(i, _)| i).collect();
                    let para = paras[rng.below(paras.len())];
                    e.end_of(para);
                    let _ = e.le.run(&mut e.s, "text.insert", &json!({"text": "t"}));
                }
                _ => {
                    e.pump();
                    room.clock.add(15.0);
                }
            }
        }
        if steps == 0 {
            let e = &mut eds[0];
            e.caret(0, 0);
            let _ = e.le.run(&mut e.s, SEQUENCE[0].0, &serde_json::from_str(SEQUENCE[0].1).unwrap());
        }
        // One W4a row for every seed, in turn, so a sweep over as many seeds as there are rows
        // runs each of them.
        {
            let (id, params) = SEQUENCE[W4A_FROM + seed as usize % W4A_LEN];
            let params: Value = serde_json::from_str(params).unwrap();
            let e = &mut eds[0];
            e.caret(0, 0);
            let r = e.le.run(&mut e.s, id, &params);
            tally(&mut ran, seed, id, &params, &r);
        }
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room, &mut refs);
        assert!(room.step_ops() > 0, "seed {seed}: steps ran");
        // Steps that ran at a later pump: counted, and an error in one of them fails the sweep.
        assert_all_same(&mut refs, 4, &format!("seed {seed}"));
        // W4b begin
        count_later_steps(&mut refs, seed, &mut ran, &mut w4b_run);
        for id in w4b_run {
            *w4b_count.entry(id).or_insert(0usize) += 1;
        }
        // W4b end.
    }
    if seeds.saturating_sub(from) as usize >= W4A_LEN {
        for (i, n) in ran.iter().enumerate() {
            assert!(*n > 0, "the sweep never ran {:?}", SEQUENCE[W4A_FROM + i]);
        }
    }
    // W4b begin
    if seeds.saturating_sub(from) >= 40 {
        for id in W4B_ROWS {
            assert!(w4b_count.get(id).copied().unwrap_or(0) > 0, "no seed ran {id}: {w4b_count:?}");
        }
    }
    // W4b end.
}

/// W2 addition: a table's stable id is the same on every editor and stays with the table when
/// blocks before it come and go.
#[test]
fn a_table_has_the_same_id_everywhere() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let at = |e: &Ed| e.s.doc.body.iter().position(|b| b.as_table().is_some()).unwrap();
    let (ta, tb) = (at(&a), at(&b));
    let id = a.le.table_id_at(&a.s, ta).expect("an id");
    assert_eq!(b.le.table_id_at(&b.s, tb), Some(id), "the same on Bob");
    assert_eq!(a.le.table_id_at(&a.s, 0), None, "a paragraph is no table");
    a.end_of(0);
    assert!(a.run("text.insert", json!({"text": "x"})));
    assert!(a.run("text.newParagraph", json!({})), "a paragraph before the table");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(b.le.table_id_at(&b.s, at(&b)), Some(id), "it stays with the table");
}

/// Review M-10: between a command and the flush the document holds a table the shared copy
/// does not have yet: no id rather than a wrong one; after the flush, the id.
#[test]
fn a_table_id_waits_for_the_flush() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut saver) = (room.open("alice"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room, &mut [&mut a, &mut saver]);
    let first = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    let id = a.le.table_id_at(&a.s, first).unwrap();
    // A second table straight into the session, not flushed.
    a.caret(0, 0);
    a.s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    let at = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    assert_eq!(a.le.table_id_at(&a.s, at), None, "the counts disagree");
    a.le.flush(&mut a.s);
    settle(&room, &mut [&mut a, &mut saver]);
    let later = a.s.doc.body.iter().rposition(|bl| bl.as_table().is_some()).unwrap();
    assert_eq!(a.le.table_id_at(&a.s, later), Some(id), "after the flush the first table keeps its id");
}

/// W2 review, P-6: every exit of a step that waited gives exactly one event; a queued command
/// refused at its turn (the link ended while it waited) gives one `Failed` and no notice.
#[test]
fn every_exit_of_a_waiting_step_gives_one_event() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    room.relay.keep_next_done();
    b.caret(0, 0);
    assert!(b.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(is_pending(&a.le.run(&mut a.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9})).unwrap()));
    assert!(is_pending(&a.le.run(&mut a.s, "para.bullets", &json!({})).unwrap()), "queued behind it");
    let _ = a.le.take_notices();
    a.le.end("left the room");
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::LinkLost, StepFailure::LinkLost], "{outcomes:?}");
    assert_eq!(outcomes.len(), 2, "one event each: {outcomes:?}");
    assert_eq!(a.le.take_notices(), Vec::<String>::new(), "no notice of its own");
}

/// W2's check that a command waits for its step (`waits_for_step` in
/// `crates/ui-egui/src/live/steps.rs`, lane W2), copied as it is.
fn waits_for_step(result: &Value) -> bool {
    is_pending(result) && result.get("step").and_then(Value::as_str) == Some(wordcraft_live::STEP_WAITING)
}

/// Review M-1, M-2: a step command `run` accepted, waiting for its turn, answers the shape W2's
/// window holds input on; one queued behind it does too, and both run in order with one event
/// each that carries its params; a command over the queue is refused with `Retry`.
#[test]
fn queued_steps_run_in_order_and_answer_what_the_window_waits_on() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_step_outcomes();
    let t = a.s.doc.body.iter().position(|bl| bl.as_table().is_some()).unwrap();
    let cell = Pos { story: StoryRef::Body, path: Path(vec![t as u32, 0, 0, 0]), off: 0 };
    a.s.sel = Selection { anchor: cell.clone(), focus: cell };
    // Bob's step runs, so both wait.
    b.caret(0, 0);
    assert!(b.run("layout.orientation", json!({"value": "landscape"})));
    b.pump();
    let first = a.le.run(&mut a.s, "table.insertRowBelow", &json!({})).unwrap();
    let second = a.le.run(&mut a.s, "table.insertColumnRight", &json!({"n": 1})).unwrap();
    assert!(waits_for_step(&first) && waits_for_step(&second), "{first} {second}");
    let mut refused = 0;
    for _ in 0..wordcraft_live::STEP_QUEUE {
        if let Ok(v) = a.le.run(&mut a.s, "table.insertRowBelow", &json!({}))
            && !waits_for_step(&v)
        {
            refused += 1;
        }
    }
    assert_eq!(refused, 1, "one over the queue: refused");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::Retry], "{outcomes:?}");
    let ran: Vec<(&str, &Value, bool)> = outcomes
        .iter()
        .filter_map(|o| if let StepOutcome::Ran(r) = o { Some((r.command.as_str(), &r.params, r.result.is_ok())) } else { None })
        .take(2)
        .collect();
    assert_eq!(
        ran,
        [("table.insertRowBelow", &json!({}), true), ("table.insertColumnRight", &json!({"n": 1}), true)],
        "in order, each with its params"
    );
    let _ = CmdError::Disabled(String::new());
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "queued table steps");
}

/// Review I-1: an extras-only step clears this editor's step history's Redo but not craft-live's.
/// A plain Redo after it would replay an undone step's body outside its fence, without its
/// values; it is refused, and nothing is sent.
#[test]
fn redo_after_an_extras_only_step_redoes_nothing() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(a.le.step_history_can(true), "the bullets can be redone");
    a.caret(0, 0);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(!a.le.step_history_can(true), "a new step ends the Redo");
    let (ops, sent, before) = (room.step_ops(), room.relay.ops().len(), b.s.doc.clone());
    assert_ne!(a.le.class("edit.redo"), Class::Step);
    let _ = a.run("edit.redo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!((room.step_ops(), room.relay.ops().len()), (ops, sent), "nothing was sent");
    assert_unchanged(&a, &before, "the holder");
    assert_unchanged(&b, &before, "the other editor");
    assert!(a.s.doc.body.iter().all(|bl| bl.as_para().is_none_or(|p| p.props.numbering.is_none())), "no list paragraph without its list");
    assert!(!a.le.step_history_can(true));
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refused Redo");
}

/// Review R2-6 (m-4): a queued step command that comes to its turn with the link down reports
/// `Offline` (design 4.1's offline text), not `LinkLost`.
#[test]
fn a_queued_command_at_its_turn_with_the_link_down_is_offline() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    // Bob's step runs, so Alice's command waits in her queue.
    b.caret(0, 0);
    assert!(b.run("layout.orientation", json!({"value": "landscape"})));
    b.pump();
    a.caret(1, 0);
    let first = a.le.run(&mut a.s, "para.bullets", &json!({})).unwrap();
    let second = a.le.run(&mut a.s, "layout.margins", &json!({"top": 9, "bottom": 9, "left": 9, "right": 9})).unwrap();
    assert!(waits_for_step(&first) && waits_for_step(&second), "{first} {second}");
    let _ = a.le.take_step_outcomes();
    room.relay.drop_link(a.le.hub());
    for _ in 0..20 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(5_000.0);
    }
    let outcomes = a.le.take_step_outcomes();
    let fails = failures(&outcomes);
    assert_eq!(fails, vec![StepFailure::GaveUp, StepFailure::Offline], "the open step gave up, the queued one is offline: {outcomes:?}");
    assert_eq!(room.step_ops(), 1, "only Bob's step was ordered");
}

/// Review R2-6 (m-5): a `Granted` that waits in craft-live when the room turns steps off is
/// dropped with the step, so the next step does not start from it. (Holds with or without the
/// drain in `release_step` on this path: craft-live clears its answers itself when steps go off;
/// the test guards the behaviour, not the drain.)
#[test]
fn no_stale_grant_is_seen_after_a_steps_off_release() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    let r = a.le.run(&mut a.s, "para.bullets", &json!({})).unwrap();
    assert!(is_pending(&r), "{r}");
    // The grant and the steps-off notice reach Alice in the same pump.
    room.relay.steps_off(true);
    a.pump();
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::Unavailable], "the request was dropped");
    assert_eq!(a.le.holding(), None);
    room.relay.steps_off(false);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_step_outcomes();
    a.caret(1, 0);
    let r = a.le.run(&mut a.s, "para.bullets", &json!({})).unwrap();
    assert!(is_pending(&r), "{r}");
    assert_ne!(a.le.holding().map(|h| h.phase), Some(OwnPhase::Granted), "no grant before the room gave one");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), 1, "the second step went once");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second step");
}

/// Review R2-2: the copy of unsent edits is built from the room's `settings` value over the file
/// as opened. A paused holder wrote that value with Track Changes off; the copy must reopen with
/// it on, as the file has it.
#[test]
fn the_unmerged_copy_of_a_tracked_file_keeps_track_changes_after_a_settings_step() {
    let mut room = Room::new(&["One", "Two"]);
    let mut doc = wordcraft_engine::io::open_bytes("plan.docx", &room.bytes).unwrap();
    doc.settings.track_changes = true;
    room.bytes = save_bytes("plan.docx", &doc).unwrap();
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    room.relay.drop_link(a.le.hub());
    a.pump();
    typing(&mut a, 1, " unsent");
    a.pump();
    let copies = a.le.stop(&mut a.s);
    assert!(!copies.is_empty() && copies.iter().all(|c| !c.recovery), "a copy was kept");
    for c in &copies {
        let reopened = wordcraft_engine::io::open_bytes("copy.docx", &c.bytes).unwrap();
        assert!(texts(&reopened)[1].ends_with(" unsent"), "the copy holds the typing");
        assert!(reopened.settings.page_color.is_some(), "and the step");
        assert!(reopened.settings.track_changes, "Track Changes is on in the copy");
    }
}

/// Review R2-1: WordCraft's side of an Unknown send, which does not depend on the collab fix
/// (see the two ignored tests below). The record kept for the step has the undo count
/// craft-live gave it, the same as a sent step of the same command gets.
#[test]
fn an_unknown_send_keeps_the_undo_count_in_the_step_record() {
    let steps_of = |lose: bool| {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(1, 0);
        a.le.hub().lose_answer.set(lose);
        let r = a.le.run(&mut a.s, "para.bullets", &json!({}));
        assert!(r.is_ok(), "{r:?}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(!a.le.hub().lose_answer.get(), "the step went out");
        let record = a.le.step_history_next(false).expect("its record is on top");
        assert!(record.body, "{record:?}");
        record.steps
    };
    let (sent, unknown) = (steps_of(false), steps_of(true));
    assert!(sent > 0, "a body step has an undo count");
    assert_eq!(unknown, sent, "StepRecord.steps == undo_steps after an Unknown send");
}

/// Review I-2 (1), R3 n-1: a step whose send failed after the bytes went out (outcome unknown)
/// is recorded with the undo count craft-live gave it; the room orders it, and a later Undo
/// takes back exactly that step and not the typing before it.
#[test]
fn a_step_whose_send_is_unknown_is_ordered_and_undone_exactly() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    typing(&mut a, 0, " typed");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let typed = a.s.doc.clone();
    a.caret(1, 0);
    a.le.hub().lose_answer.set(true);
    let r = a.le.run(&mut a.s, "para.bullets", &json!({}));
    assert!(r.is_ok(), "{r:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(!a.le.hub().lose_answer.get(), "the step went out");
    assert_eq!(room.step_ops(), 1, "the room ordered it");
    let outcomes = a.le.take_step_outcomes();
    assert!(failures(&outcomes).is_empty(), "{outcomes:?}");
    assert!(!outcomes.iter().any(|o| matches!(o, StepOutcome::TakenBack { .. } | StepOutcome::UndoReset { .. })), "{outcomes:?}");
    assert!(b.s.doc.numbering.nums.len() > typed.numbering.nums.len(), "Bob has the list");
    let record = a.le.step_history_next(false).expect("its record is on top");
    assert!(record.body && record.steps > 0, "with craft-live's undo count: {record:?}");
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &typed, "exactly the step went");
    assert_unchanged(&a, &typed, "the holder");
    assert_ne!(a.le.class("edit.undo"), Class::Step, "the typing is next, as any edit");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
}

/// Review I-2 (1), the rejoin: the link drops right after the unknown send. The room ordered the
/// step; at the rejoin craft-live rebuilds the replica as the room has it (with the step), so
/// the step stays, once, everywhere, and no failure is reported for it.
#[test]
fn a_step_whose_send_is_unknown_is_settled_on_the_rejoin() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let file = a.s.doc.clone();
    a.caret(1, 0);
    a.le.hub().lose_answer.set(true);
    a.le.hub().and_drop.set(true);
    assert!(a.le.run(&mut a.s, "para.bullets", &json!({})).is_ok());
    for _ in 0..30 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
    }
    assert!(!a.le.hub().lose_answer.get(), "the step went out");
    assert_eq!(room.step_ops(), 1, "the room ordered it");
    room.relay.restore_link(a.le.hub());
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert!(failures(&outcomes).is_empty(), "{outcomes:?}");
    assert!(!outcomes.iter().any(|o| matches!(o, StepOutcome::TakenBack { .. })), "{outcomes:?}");
    assert_eq!(room.step_ops(), 1, "once");
    assert!(a.s.doc.numbering.nums.len() > file.numbering.nums.len(), "the holder keeps it");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the rejoin");
}

/// Review I-2 (2): an Undo run as a step that the room refuses is taken back once, the Undo
/// history goes with the replica (one reset), and nothing older is undone after it.
#[test]
fn an_undo_step_the_room_refuses_resets_the_history() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    typing(&mut a, 0, " typed");
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let bulleted = a.s.doc.clone();
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    room.relay.refuse_next_step_op(craft_collab::FENCED);
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    let taken: Vec<_> = outcomes.iter().filter(|o| matches!(o, StepOutcome::TakenBack { .. })).collect();
    assert!(taken.len() == 1 && matches!(taken[0], StepOutcome::TakenBack { command, .. } if command == "edit.undo"), "{outcomes:?}");
    assert!(undo_reset(&outcomes), "{outcomes:?}");
    assert_unchanged(&a, &bulleted, "the Undo was taken back");
    assert_unchanged(&b, &bulleted, "the other editor");
    assert!(!a.le.step_history_can(false) && !a.le.step_history_can(true), "the step history was cleared");
    assert_ne!(a.le.class("edit.undo"), Class::Step);
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_unchanged(&b, &bulleted, "nothing from before the reset is undone");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refused Undo");
}

/// Review I-2 (3): an Undo run as a step that is never sent (the link drops while the room
/// drains) leaves the history as it was: the step is still on top, and the same Undo works
/// once the link is back.
#[test]
fn an_undo_step_not_sent_leaves_the_history_as_it_was() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let file = a.s.doc.clone();
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let bulleted = a.s.doc.clone();
    let _ = a.run("edit.undo", json!({}));
    for _ in 0..20 {
        if a.le.holding().is_some_and(|h| h.phase == OwnPhase::Granted) {
            break;
        }
        a.pump();
    }
    assert_eq!(a.le.holding().map(|h| h.phase), Some(OwnPhase::Granted), "granted, draining");
    let ops = room.step_ops();
    room.relay.drop_link(a.le.hub());
    for _ in 0..20 {
        a.pump();
        b.pump();
        saver.pump();
        room.clock.add(10.0);
    }
    room.relay.restore_link(a.le.hub());
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::LinkLost], "{outcomes:?}");
    assert!(!undo_reset(&outcomes), "{outcomes:?}");
    assert_eq!(room.step_ops(), ops, "nothing was sent");
    assert_unchanged(&a, &bulleted, "the step stays");
    assert!(a.le.step_history_next(false).is_some_and(|r| r.kind == "lists"), "the step is still on top");
    assert!(!a.le.step_history_can(true), "nothing to redo");
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &file, "the second Undo took it back");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the second Undo");
}

/// Review I-2 (4), P-2: after a refused step reset the Undo history, the older step before it
/// is not undone: its record went with the reset (this fails if the reset keeps the records).
#[test]
fn after_an_undo_reset_an_older_step_is_not_undone() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let bulleted = a.s.doc.clone();
    assert!(a.le.step_history_next(false).is_some(), "the older step can be undone");
    a.caret(0, 0);
    room.relay.refuse_next_step_op(craft_collab::FENCED);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(undo_reset(&a.le.take_step_outcomes()));
    assert_unchanged(&a, &bulleted, "the refused step was taken back");
    assert_ne!(a.le.class("edit.undo"), Class::Step, "the older step is not Undo's any more");
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&a, &bulleted, "the older step stays");
    assert_unchanged(&b, &bulleted, "everywhere");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo past the reset");
}

/// Review C-1: a step that changes a setting writes the holder's settings, Track Changes paused
/// off, as one value. Every window keeps Track Changes paused, typing after it is shared
/// untracked, and the saver's file still reopens with Track Changes on.
#[test]
fn a_settings_step_keeps_track_changes_in_a_tracked_file() {
    let mut room = Room::new(&["One", "Two"]);
    let mut doc = wordcraft_engine::io::open_bytes("plan.docx", &room.bytes).unwrap();
    doc.settings.track_changes = true;
    room.bytes = save_bytes("plan.docx", &doc).unwrap();
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.s.doc.settings.track_changes_paused, "a tracked file");
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let failed = a.le.take_step_failures();
    assert!(failed.is_empty(), "{failed:?}");
    assert!(b.s.doc.settings.page_color.is_some(), "the setting reached Bob");
    for (who, e) in [("alice", &a), ("bob", &b), ("saver", &saver)] {
        assert!(!e.s.doc.settings.track_changes && e.s.doc.settings.track_changes_paused, "{who}: still paused");
    }
    typing(&mut b, 1, " more");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(texts(&a.s.doc)[1].ends_with(" more"), "typing after the step is shared");
    assert!(a.s.doc.revisions.is_empty() && b.s.doc.revisions.is_empty(), "nothing was tracked");
    let state = saver.le.checkpoint().unwrap();
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert!(saved.settings.page_color.is_some(), "the file has the step");
    let reopened = wordcraft_engine::io::open_bytes("plan.docx", &save_bytes("plan.docx", &saved).unwrap()).unwrap();
    assert!(reopened.settings.track_changes, "the file still tracks changes");
    assert!(saver.le.document_from_checkpoint(&state).unwrap().settings.track_changes, "so does the checkpoint's");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "after a settings step");
}

// W4b begin
mod w4b_lists;
// W4b end.

// W4 integration begin
mod w4int;
// W4 integration end.
