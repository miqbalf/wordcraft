//! `live-worker` and exclusive steps (lane W3): the worker names the `step` capability by default
//! and not when switched off, its rooms report steps through craft-live's relay with the step
//! rules ([`MemRelay::with_steps`]), and the file it writes holds what a step put in the room's
//! `extras`, Track Changes as the file had it. The worker is the real [`WordService`] document,
//! driven through [`LiveDocument`]; the editors are real `LiveEditing` sessions.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_collab::{CAP_STEP, CAP_STEPS};
use craft_live_worker::{DocumentService, LiveDocument};
use serde_json::json;
use wordcraft_cli::live_worker::{Config, StepSettings, WordDoc, WordService, announced_caps, with_exclusive_steps_flag};
use wordcraft_doc::{Document, Paragraph, Pos, para_block};
use wordcraft_engine::io::{open_bytes, save_bytes};
use wordcraft_engine::{Selection, Session};
use wordcraft_live::testing::{MemHub, MemRelay};
use wordcraft_live::{Access, LiveEditing, SERVICE_UID, StepsOff};

const ROOM: &str = "doc:inst42:155:abcdef012345";
const NAME: &str = "Plan.docx";

fn file(paras: &[&str], tracked: bool) -> Vec<u8> {
    let mut doc = Document::new();
    doc.body = paras.iter().map(|t| para_block(Paragraph::with_text(t, Default::default()))).collect();
    doc.settings.track_changes = tracked;
    save_bytes(NAME, &doc).unwrap()
}

fn texts(doc: &Document) -> Vec<String> {
    doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect()
}

/// One clock, in milliseconds, for the relay and every editor.
#[derive(Clone)]
struct Clock(Arc<AtomicU64>);

impl Clock {
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }
    fn add(&self, ms: f64) {
        self.0.store((self.get() + ms).to_bits(), Ordering::SeqCst);
    }
}

struct Ed {
    s: Session,
    le: LiveEditing<MemHub>,
}

impl Ed {
    fn pump(&mut self) {
        self.le.pump(&mut self.s);
    }
    fn caret(&mut self, block: usize, off: usize) {
        self.s.sel = Selection { anchor: Pos::body(block, off), focus: Pos::body(block, off) };
    }
    fn run(&mut self, id: &str, params: serde_json::Value) -> bool {
        self.le.run(&mut self.s, id, &params).is_ok()
    }
}

struct Room {
    relay: MemRelay,
    clock: Clock,
    bytes: Vec<u8>,
}

impl Room {
    /// A room on a relay with the step rules, or on one without (the deployed relay's).
    fn new(bytes: Vec<u8>, relay_steps: bool) -> Room {
        let relay = if relay_steps { MemRelay::with_steps() } else { MemRelay::new() };
        let clock = Clock(Arc::new(AtomicU64::new(1_000f64.to_bits())));
        let c = clock.clone();
        relay.set_clock(move || c.get());
        Room { relay, clock, bytes }
    }

    /// The worker's document, joined with the capabilities the worker names under `steps`.
    fn worker(&self, steps: &StepSettings) -> WordDoc<MemHub> {
        let caps = announced_caps(&WordService, steps);
        let caps: Vec<&str> = caps.iter().map(String::as_str).collect();
        let hub = self.relay.connect_with_caps(SERVICE_UID, "Worker", true, &caps);
        WordService.open(hub, ROOM, NAME, &self.bytes).unwrap()
    }

    fn editor(&self, uid: &str, caps: &[&str]) -> Ed {
        let hub = self.relay.connect_with_caps(uid, uid, true, caps);
        let mut s = Session::new(Document::new());
        let mut le = LiveEditing::start_as(hub, ROOM, &self.bytes, NAME, &mut s, Access::Edit).unwrap();
        let c = self.clock.clone();
        le.set_clock(Box::new(move || c.get()));
        le.set_verify_every(0);
        Ed { s, le }
    }

    /// Pump the worker and every editor until the room is quiet and no step is open.
    fn settle(&self, worker: &mut WordDoc<MemHub>, eds: &mut [&mut Ed]) {
        for _ in 0..400 {
            worker.pump();
            for e in eds.iter_mut() {
                e.pump();
            }
            self.clock.add(10.0);
            if self.relay.quiet() && eds.iter().all(|e| e.le.holding().is_none()) {
                worker.pump();
                for e in eds.iter_mut() {
                    e.pump();
                }
                return;
            }
        }
        panic!("the room never went quiet");
    }
}

/// The file the worker writes for the room as it is now.
fn saved(worker: &mut WordDoc<MemHub>) -> Document {
    let state = worker.live_mut().checkpoint().expect("the worker checkpoints");
    let bytes = worker.save(&state, NAME).expect("the worker writes the file");
    open_bytes(NAME, &bytes).unwrap()
}

fn off() -> StepSettings {
    StepSettings::from_values(Some("0"), None).unwrap()
}

#[test]
fn the_worker_saves_steps_and_names_the_cap_by_default() {
    assert!(WordService.saves_steps());
    let on = announced_caps(&WordService, &StepSettings::default());
    assert!(on.iter().any(|c| c == CAP_STEP), "{on:?}");
    assert!(!on.iter().any(|c| c == CAP_STEPS), "the worker is a saver, not a step editor: {on:?}");
}

#[test]
fn a_room_with_the_worker_reports_steps_available() {
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut a = room.editor("alice", &[CAP_STEPS]);
    room.settle(&mut room.worker(&StepSettings::default()), &mut [&mut a]);
    assert!(a.le.steps_available(), "{:?}", a.le.steps_off());
    assert_eq!(a.le.steps_off(), None);
}

#[test]
fn the_off_switch_names_no_cap_and_the_room_reports_no_saver() {
    for (flag, label) in [(Some("0"), "0"), (Some("off"), "off"), (Some("false"), "false")] {
        let settings = StepSettings::from_values(flag, None).unwrap();
        assert!(announced_caps(&WordService, &settings).is_empty(), "CRAFT_EXCLUSIVE_STEPS={label}");
    }
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&off());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    room.settle(&mut worker, &mut [&mut a]);
    assert!(!a.le.steps_available());
    assert_eq!(a.le.steps_off(), Some(StepsOff::NoSaver), "the worker is no step saver");
    assert!(!a.le.allows("design.pageColor"), "greyed out, as before steps");
    // Typing is shared and saved as ever.
    a.caret(0, 3);
    assert!(a.run("text.insert", json!({"text": "!"})));
    room.settle(&mut worker, &mut [&mut a]);
    assert_eq!(texts(&saved(&mut worker)), ["One!", "Two"]);
}

#[test]
fn the_flag_wins_over_the_environments_setting() {
    let cfg = || {
        Config::new("127.0.0.1:0", "https://relay.example/craft", "https://cloud.example", false, Some(&"r".repeat(40)), Some(&"w".repeat(40)))
            .unwrap()
    };
    assert!(with_exclusive_steps_flag(cfg(), None, None).unwrap().steps.enabled, "no flag: the environment's, on by default");
    assert!(!with_exclusive_steps_flag(cfg(), Some("off"), None).unwrap().steps.enabled);
    assert!(!with_exclusive_steps_flag(cfg(), Some("OFF"), None).unwrap().steps.enabled);
    assert!(with_exclusive_steps_flag(cfg(), Some("on"), None).unwrap().steps.enabled);
    assert!(with_exclusive_steps_flag(cfg(), Some("of"), None).is_err(), "a typo is no switch");
    assert!(with_exclusive_steps_flag(cfg(), Some("1"), None).is_err(), "only on or off");
    let audit = with_exclusive_steps_flag(cfg(), Some("off"), Some("off")).unwrap();
    assert_eq!(audit.steps.audit_route, None, "the audit route of the environment is kept");
}

/// A styles/settings/page-setup change made in a step reaches the file the worker writes.
#[test]
fn the_worker_saves_a_steps_extras() {
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    let mut b = room.editor("bob", &[CAP_STEPS]);
    room.settle(&mut worker, &mut [&mut a, &mut b]);
    assert!(saved(&mut worker).settings.page_color.is_none());
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    room.settle(&mut worker, &mut [&mut a, &mut b]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(b.s.doc.settings.page_color.is_some(), "the peer has the step");
    a.caret(1, 0);
    assert!(a.run("layout.margins", json!({"top": 9, "bottom": 9, "left": 9, "right": 9})));
    room.settle(&mut worker, &mut [&mut a, &mut b]);
    assert!(a.le.take_step_failures().is_empty());
    let file = saved(&mut worker);
    assert_eq!(file.settings.page_color, a.s.doc.settings.page_color, "a settings step is in the file");
    assert!(file.settings.page_color.is_some());
    assert!(file.last_section == a.s.doc.last_section, "so is the page setup");
    assert!(file.last_section != open_bytes(NAME, &room.bytes).unwrap().last_section, "which the step changed");
    assert_eq!(texts(&file), ["One", "Two"]);
}

/// Review C-1 / R2-2 on the worker's side: an editor pauses Track Changes while live, so its
/// `settings` step value carries it off; the file the worker writes keeps it on.
#[test]
fn a_tracked_file_stays_tracked_after_a_settings_step_is_saved() {
    let room = Room::new(file(&["One", "Two"], true), true);
    assert!(open_bytes(NAME, &room.bytes).unwrap().settings.track_changes, "the fixture is tracked");
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    room.settle(&mut worker, &mut [&mut a]);
    assert!(!a.s.doc.settings.track_changes, "the editor paused it");
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    room.settle(&mut worker, &mut [&mut a]);
    assert!(a.le.take_step_failures().is_empty());
    let file = saved(&mut worker);
    assert!(file.settings.page_color.is_some(), "the step is in the file");
    assert!(file.settings.track_changes, "and Track Changes is still on");
    assert!(!file.settings.track_changes_paused);
}

/// Backward compatibility: an editor from before steps (no capability; the relay sees no schema
/// from it either) keeps editing in a room with the new worker, and steps are off for the others
/// for that reason until it leaves.
#[test]
fn an_old_editor_keeps_working_and_steps_say_old_peer() {
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    let mut old = room.editor("old", &[]);
    room.settle(&mut worker, &mut [&mut a, &mut old]);
    assert_eq!(a.le.steps_off(), Some(StepsOff::OldPeer));
    assert!(!a.le.allows("design.pageColor"));
    old.caret(1, 3);
    assert!(old.run("text.insert", json!({"text": " old"})));
    a.caret(0, 3);
    assert!(a.run("text.insert", json!({"text": " new"})));
    room.settle(&mut worker, &mut [&mut a, &mut old]);
    assert_eq!(texts(&saved(&mut worker)), ["One new", "Two old"], "both editors' typing is saved");
    room.relay.drop_link(old.le.hub());
    room.settle(&mut worker, &mut [&mut a]);
    assert!(a.le.steps_available(), "back once the old editor is gone");
}

/// The deployed relay (6d67a26) has no step rules: it ignores the capability and never says
/// steps are available. The new worker there is today's worker: editors type, it saves.
#[test]
fn on_a_relay_without_step_rules_the_worker_behaves_as_before() {
    let room = Room::new(file(&["One", "Two"], false), false);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    let mut b = room.editor("bob", &[]);
    room.settle(&mut worker, &mut [&mut a, &mut b]);
    assert!(!a.le.steps_available(), "the relay names no steps");
    assert!(!a.le.allows("design.pageColor"), "greyed out as today");
    a.caret(0, 3);
    assert!(a.run("text.insert", json!({"text": "!"})));
    b.caret(1, 3);
    assert!(b.run("text.insert", json!({"text": "?"})));
    room.settle(&mut worker, &mut [&mut a, &mut b]);
    let file = saved(&mut worker);
    assert_eq!(texts(&file), ["One!", "Two?"]);
    assert_eq!(texts(&a.s.doc), texts(&file));
}
