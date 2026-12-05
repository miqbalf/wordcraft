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
use wordcraft_cli::live_worker::{ConfigInput, StepSettings, WordDoc, WordService, announced_caps, steps_from_values, worker_config};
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

fn input<'a>(flag: Option<&'a str>, env: Option<&'a str>, audit: Option<&'a str>) -> ConfigInput<'a> {
    ConfigInput {
        listen: "127.0.0.1:0",
        relay: "https://relay.example/craft",
        nextcloud: "https://cloud.example",
        relay_secret: Some("r-secret-for-tests-only-0123456789abcdef"),
        worker_secret: Some("w-secret-for-tests-only-0123456789abcdef"),
        exclusive_flag: flag,
        env_exclusive: env,
        env_audit: audit,
        ..ConfigInput::default()
    }
}

fn steps_of(flag: Option<&str>, env: Option<&str>, audit: Option<&str>) -> StepSettings {
    worker_config(&input(flag, env, audit)).expect("the worker starts").steps
}

/// The flag wins over an environment value that is actually set, in both directions; with no
/// flag the environment's value stands.
#[test]
fn the_flag_wins_over_an_environment_value_that_is_set() {
    assert!(!steps_of(Some("off"), Some("on"), None).enabled, "flag off over env on");
    assert!(steps_of(Some("on"), Some("0"), None).enabled, "flag on over env 0");
    assert!(!steps_of(None, Some("0"), None).enabled, "no flag: the environment's off");
    assert!(steps_of(None, Some("1"), None).enabled, "no flag: the environment's on");
    assert!(steps_of(None, None, None).enabled, "neither: on");
    assert!(!steps_of(Some("OFF"), None, None).enabled);
}

/// I-1: a value that is not understood never stops the worker; it is logged and steps are off
/// (today's behaviour). A bad audit route turns only the audit off.
#[test]
fn a_bad_switch_value_turns_steps_off_and_never_stops_the_worker() {
    for bad in ["of", "maybe", "2", "ofv"] {
        assert!(!steps_of(Some(bad), None, None).enabled, "flag `{bad}`");
        assert!(!steps_of(None, Some(bad), None).enabled, "env `{bad}`");
        assert!(announced_caps(&WordService, &steps_of(None, Some(bad), None)).is_empty());
    }
    assert!(steps_of(Some("on"), Some("ofv"), None).enabled, "a good flag over a bad env value is on");
    assert!(!steps_of(Some("maybe"), Some("on"), None).enabled, "a bad flag is not rescued by the env");
    let bad_audit = steps_of(None, None, Some("not a route"));
    assert!(bad_audit.enabled && bad_audit.audit_route.is_none(), "{bad_audit:?}");
    assert_eq!(steps_from_values(Some("off"), Some("off")).audit_route, None);
    assert!(steps_from_values(None, None).audit_route.is_some(), "the audit is on by default");
    // Other mistakes are still errors.
    let mut bad = input(None, Some("ofv"), None);
    bad.relay = "http://relay.example";
    assert!(worker_config(&bad).is_err(), "a plain http relay is refused");
}

/// The config built without the environment's step values (used when `Config::new` fails on a bad
/// one) is the same as `Config::new`'s, and refuses what it refuses.
#[test]
fn the_config_built_without_the_environments_steps_is_the_same() {
    let i = input(None, None, None);
    let new = craft_live_worker::Config::new(i.listen, i.relay, i.nextcloud, false, i.relay_secret, i.worker_secret).unwrap();
    let built = wordcraft_cli::live_worker::config_without_env_steps(&i).unwrap();
    assert_eq!((built.listen, &built.relay, &built.nextcloud, built.max_rooms), (new.listen, &new.relay, &new.nextcloud, new.max_rooms));
    let tweaks: [fn(&mut ConfigInput<'_>); 3] = [|i| i.relay = "http://r.example", |i| i.listen = "nope", |i| i.worker_secret = Some("short")];
    for tweak in tweaks {
        let mut bad = input(None, None, None);
        tweak(&mut bad);
        let new = craft_live_worker::Config::new(bad.listen, bad.relay, bad.nextcloud, false, bad.relay_secret, bad.worker_secret);
        assert_eq!(wordcraft_cli::live_worker::config_without_env_steps(&bad).err(), new.err());
    }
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

/// Off is not the production worker and not the same as on: it still names the schema (the room
/// pins to it), names no `step`, and its room reports `no_saver` where the on worker's reports
/// steps.
#[test]
fn off_differs_from_on_and_from_a_worker_that_names_nothing() {
    let on = announced_caps(&WordService, &StepSettings::default());
    let off = announced_caps(&WordService, &off());
    assert_ne!(on, off);
    assert_eq!(on, ["step"]);
    assert!(off.is_empty());
    assert_eq!(WordService.schema(), wordcraft_live::extras::schema(), "the schema stays when off");
    for (settings, available) in [(StepSettings::default(), true), (off_settings(), false)] {
        let room = Room::new(file(&["One"], false), true);
        let mut worker = room.worker(&settings);
        let mut a = room.editor("alice", &[CAP_STEPS]);
        room.settle(&mut worker, &mut [&mut a]);
        assert_eq!(a.le.steps_available(), available);
        assert_eq!(a.le.steps_off(), if available { None } else { Some(StepsOff::NoSaver) });
    }
}

fn off_settings() -> StepSettings {
    off()
}

/// A worker restart with step content in the room: the new worker joins, the relay replays the
/// step ops, and the file it writes has the step values.
#[test]
fn a_restarted_worker_saves_the_steps_made_before() {
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    room.settle(&mut worker, &mut [&mut a]);
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    room.settle(&mut worker, &mut [&mut a]);
    assert!(saved(&mut worker).settings.page_color.is_some());
    room.relay.drop_link(worker.live().hub());
    let mut again = room.worker(&StepSettings::default());
    room.settle(&mut again, &mut [&mut a]);
    assert!(a.le.steps_available(), "the room has a saver again");
    let file = saved(&mut again);
    assert_eq!(file.settings.page_color, a.s.doc.settings.page_color);
    assert!(file.settings.page_color.is_some(), "the restarted worker saves the step made before");
}

/// Cap on, then off, then on: a worker with the switch off replaces the first one (steps stop,
/// typing is saved, the step values already in the room stay in the file), and a worker with it on
/// again brings steps back.
#[test]
fn the_cap_off_then_on_keeps_the_steps_in_the_file_and_brings_them_back() {
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    room.settle(&mut worker, &mut [&mut a]);
    a.caret(0, 0);
    assert!(a.run("design.pageColor", json!({"color": "FFEECC"})));
    room.settle(&mut worker, &mut [&mut a]);
    room.relay.drop_link(worker.live().hub());

    let mut quiet = room.worker(&off());
    room.settle(&mut quiet, &mut [&mut a]);
    assert_eq!(a.le.steps_off(), Some(StepsOff::NoSaver));
    a.caret(1, 3);
    assert!(a.run("text.insert", json!({"text": "!"})));
    room.settle(&mut quiet, &mut [&mut a]);
    let file = saved(&mut quiet);
    assert_eq!(texts(&file), ["One", "Two!"], "typing is saved");
    assert!(file.settings.page_color.is_some(), "so are the step values that are in the room");
    room.relay.drop_link(quiet.live().hub());

    let mut back = room.worker(&StepSettings::default());
    room.settle(&mut back, &mut [&mut a]);
    assert!(a.le.steps_available());
    a.caret(0, 0);
    assert!(a.run("layout.margins", json!({"top": 9, "bottom": 9, "left": 9, "right": 9})));
    room.settle(&mut back, &mut [&mut a]);
    assert!(a.le.take_step_failures().is_empty());
    let file = saved(&mut back);
    assert!(file.settings.page_color.is_some());
    assert!(file.last_section == a.s.doc.last_section && file.last_section != open_bytes(NAME, &room.bytes).unwrap().last_section);
}

/// `unresolved_blobs` reports the replica's unresolved references, so the worker's room holds
/// the checkpoint back (the default is zero): a picture the editor put in a blob store this
/// worker does not have is waited for.
#[test]
fn the_worker_reports_blob_references_it_cannot_read() {
    use wordcraft_live::extras::MemBlobs;
    let room = Room::new(file(&["One", "Two"], false), true);
    let mut worker = room.worker(&StepSettings::default());
    let mut a = room.editor("alice", &[CAP_STEPS]);
    a.le.set_blob_store(Arc::new(MemBlobs::default()));
    room.settle(&mut worker, &mut [&mut a]);
    assert_eq!(LiveDocument::unresolved_blobs(&worker), 0);
    a.caret(0, 3);
    assert!(a.run("insert.picture", json!({"data": PIXEL})));
    a.pump();
    let at = a.s.doc.body[0].as_para().unwrap().text.find('\u{FFFC}').unwrap();
    a.s.sel = Selection { anchor: Pos::body(0, at), focus: Pos::body(0, at + '\u{FFFC}'.len_utf8()) };
    let mut big = wordcraft_engine::cmd::insert::base64_decode(PIXEL).unwrap();
    big.resize(300 * 1024, 0);
    assert!(a.run("picture.change", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&big)})));
    room.settle(&mut worker, &mut [&mut a]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(LiveDocument::unresolved_blobs(&worker) > 0, "the worker has no way to read that blob yet");
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
