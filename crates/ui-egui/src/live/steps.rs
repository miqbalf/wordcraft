//! Exclusive steps in the window (design `2026-12-04-exclusive-steps-design.md`, sections 2.7 and
//! 4): a command live editing cannot share yet runs as a short, automatic, room-wide lock, a
//! **step**. While someone else's step runs, this window is **paused**:
//!
//! - input that edits the document or moves the selection is kept in a queue, in order, and
//!   replayed when the pause ends: nothing typed is lost ([`QUEUE_CAP`] commands at most);
//! - view commands (scroll, zoom, view switches, Find, copy, Save As, export, print) run at once,
//!   and so does a caret move made before anything was queued;
//! - a thin bar under the ribbon says who is changing what, and the status line says the same;
//! - a polite live region announces the step once, never takes focus, and two steps within
//!   [`ANNOUNCE_GAP_MS`] are announced once.
//!
//! The holder side shows "Making this change for everyone…" after [`HOLDER_QUIET_MS`], "Waiting
//! for {name}'s change…" while another step runs, and a failure text when its step did not
//! happen. Each finished step leaves latency marks in the host report (`lastStep`) and one
//! `live: step {…}` debug log line, which the page shows in its console in debug mode.
//!
//! Why a step failed and what the holder reads come from one table, [`super::step_failure`],
//! written to move into `wordcraft-live` (lane W1).
//!
//! The step machine itself is collab-craft R3 (`crates/live/src/step.rs`), reached through
//! `wordcraft-live` (lane W1). The window reads it through [`StepLink`], so the two meet at one
//! small trait: until W1 implements it for `LiveEditing`, a linked window uses [`NoSteps`] (never
//! paused), and tests drive [`StubSteps`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use serde_json::{Value, json};
use wordcraft_doc::Pos;
use wordcraft_engine::Selection;

pub use super::step_failure::{
    STEP_FAILED as FAILED, STEP_NO_RIGHT as NO_RIGHT, STEP_NO_SERVICE as NO_SERVICE, STEP_OFF as OFF, STEP_OFFLINE as OFFLINE,
    STEP_OLD_CLIENT as OLD_CLIENT, STEP_PAUSED as STEPS_PAUSED, STEP_READ_ONLY as READ_ONLY, STEP_TOO_LARGE as TOO_LARGE,
    STEP_UNDO_CONFLICT as UNDO_CONFLICT, STEP_UNDO_RESET as UNDO_RESET, StepFailure, StepsOff, what_key,
};
use super::{LiveMode, caret_of};
use crate::{WordApp, i18n};

// ---------------------------------------------------------------------------------------------
// The step machine, as the window reads it (design 2.7).

/// Why the relay released a step's lock, why a paused window resumed, someone else's step
/// pausing this window, and this window's own step: craft-live's own types (lane R3).
pub use wordcraft_live::machine::{HolderPhase, Holding, Pause, Release, Resume};

/// What the holder is told when its step failed, in the interface language. `off` is why the
/// room takes no steps, when it said ([`StepLink::steps_off`]).
pub fn failure_text(why: StepFailure, off: Option<StepsOff>) -> String {
    let key = tl!(why.text_key(off));
    match why {
        StepFailure::UndoConflict { kind } => i18n::fmt(key, &[("what", &what(kind))]),
        _ => key.to_string(),
    }
}

/// A transition, with the machine's clock in milliseconds (`LiveEditing::set_clock`). The window
/// takes its latency marks from these times.
#[derive(Clone, Debug, PartialEq)]
pub enum StepEvent {
    Paused {
        at_ms: f64,
        pause: Pause,
    },
    Applied {
        at_ms: f64,
        token: u64,
    },
    Resumed {
        at_ms: f64,
        token: u64,
        why: Resume,
    },
    Asked {
        at_ms: f64,
        kind: String,
        slow: bool,
    },
    Denied {
        at_ms: f64,
        holder: String,
    },
    Granted {
        at_ms: f64,
        token: u64,
    },
    Ran {
        at_ms: f64,
    },
    Sent {
        at_ms: f64,
    },
    /// The own op was echoed (`changed`), or the command changed nothing and the lock went back.
    Done {
        at_ms: f64,
        changed: bool,
    },
    Failed {
        at_ms: f64,
        why: StepFailure,
    },
    /// This window's own step command, which first answered "not run yet" (`{"step":
    /// "waiting"}`), ran on a later pump: its result, for the follow-up a typed command gets.
    /// W1 emits it from `retry_waiting` (and, after the R3 merge, when the grant came).
    StepRan {
        at_ms: f64,
        id: String,
        params: Value,
        result: Result<Value, String>,
    },
    /// The own step's failure (or its take-back) also dropped the Undo history (review P-2): the
    /// holder reads that instead of the failure's own text.
    UndoReset {
        at_ms: f64,
    },
}

/// The step machine as the window needs it. Implemented by `wordcraft-live` once the R3 machine
/// is in (lane W1); [`NoSteps`] until then, [`StubSteps`] in tests.
pub trait StepLink {
    /// The pause this window is in now, if any.
    fn paused(&self) -> Option<Pause>;
    /// This window's own step, if one is open.
    fn holding(&self) -> Option<Holding>;
    /// The transitions since the last call, oldest first.
    fn take_events(&mut self) -> Vec<StepEvent>;
    /// The page was hidden (`on`) or shown again: a hidden page is not waited for (`standby`).
    fn set_standby(&mut self, on: bool);
    /// The page is closing: end any pause at once.
    fn closing(&mut self);
    /// Why the room takes no steps now, when it said: the `reason` expected next to
    /// `LiveEditing::steps_available()` (review X-1). Unknown until W1/R1 carry it.
    fn steps_off(&self) -> Option<StepsOff> {
        None
    }
    /// Whether an own step command still waits for the lock or in the machine's queue.
    fn own_pending(&self) -> bool {
        false
    }
    /// Whether this machine reports the own step's failures as [`StepEvent::Failed`]. The window
    /// then shows them from the events only, and drops `wordcraft-live`'s English notice for
    /// them; without a machine that does, the notice is all there is.
    fn reports_failures(&self) -> bool {
        true
    }
    /// Whether this machine reports that an own step command which waited for the lock ran
    /// ([`StepEvent::StepRan`]) or failed. The window then keeps the input after it until it does
    /// (or until steps are off); without one, it keeps it only [`OWN_WAIT_GRACE_MS`] after the
    /// machine last showed a step open.
    fn reports_runs(&self) -> bool {
        true
    }
    /// A command this machine runs as a step itself, answered now (`Some`); `None` runs it as
    /// usual. W1 does this inside `LiveEditing::run` (`drive_step`), so its impl keeps the default;
    /// the stub uses it to stand for a busy lock.
    fn intercept(&mut self, _id: &str, _params: &Value) -> Option<Result<Value, String>> {
        None
    }
}

/// No steps: never paused, never holding. A linked window's machine until W1 provides one.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSteps;

impl StepLink for NoSteps {
    fn paused(&self) -> Option<Pause> {
        None
    }
    fn holding(&self) -> Option<Holding> {
        None
    }
    fn take_events(&mut self) -> Vec<StepEvent> {
        Vec::new()
    }
    fn set_standby(&mut self, _: bool) {}
    fn closing(&mut self) {}
    fn reports_failures(&self) -> bool {
        false
    }
    fn reports_runs(&self) -> bool {
        false
    }
}

#[derive(Debug, Default)]
struct StubState {
    paused: Option<Pause>,
    holding: Option<Holding>,
    events: Vec<StepEvent>,
    standby: Option<bool>,
    closed: bool,
    off: Option<StepsOff>,
    /// Commands the stub runs as steps while its lock is busy: they answer "waiting".
    busy: Vec<String>,
    /// The command waiting for the lock.
    waiting: Option<(String, Value)>,
    /// It does not report runs ([`StepLink::reports_runs`]), like a machine without R3.
    silent_runs: bool,
}

/// A step machine driven by hand: the stub of the R3 API for this lane's tests, and a model of
/// what the real one reports. Clones share one state, so a test keeps one and hands the window
/// another ([`WordApp::live_set_steps`]).
#[derive(Clone, Debug, Default)]
pub struct StubSteps(Rc<RefCell<StubState>>);

impl StubSteps {
    pub fn new() -> StubSteps {
        StubSteps::default()
    }

    /// Someone else's step pauses this window (`presence_lock` for `doc/step`).
    pub fn pause(&self, at_ms: f64, pause: Pause) {
        let mut s = self.0.borrow_mut();
        s.paused = Some(pause.clone());
        s.events.push(StepEvent::Paused { at_ms, pause });
    }

    /// The step's op was applied here; the pause ends (`Resume::Landed`).
    pub fn land(&self, at_ms: f64) {
        let mut s = self.0.borrow_mut();
        let Some(p) = s.paused.take() else { return };
        s.events.push(StepEvent::Applied { at_ms, token: p.token });
        s.events.push(StepEvent::Resumed { at_ms, token: p.token, why: Resume::Landed });
    }

    /// The pause ends without the op.
    pub fn resume(&self, at_ms: f64, why: Resume) {
        let mut s = self.0.borrow_mut();
        let Some(p) = s.paused.take() else { return };
        s.events.push(StepEvent::Resumed { at_ms, token: p.token, why });
    }

    /// This window asks for a step.
    pub fn ask(&self, at_ms: f64, kind: &str, slow: bool) {
        let mut s = self.0.borrow_mut();
        s.holding = Some(Holding { phase: HolderPhase::Asking, kind: kind.into(), slow, token: None });
        s.events.push(StepEvent::Asked { at_ms, kind: kind.into(), slow });
    }

    /// Its request was refused because `holder`'s step runs.
    pub fn deny(&self, at_ms: f64, holder: &str) {
        let mut s = self.0.borrow_mut();
        if let Some(h) = &mut s.holding {
            h.phase = HolderPhase::Denied { holder: holder.into() };
        }
        s.events.push(StepEvent::Denied { at_ms, holder: holder.into() });
    }

    /// The step moves on: granted, then draining, running and sent.
    pub fn advance(&self, at_ms: f64, phase: HolderPhase) {
        let mut s = self.0.borrow_mut();
        let event = match phase {
            HolderPhase::Granted => Some(StepEvent::Granted { at_ms, token: 1 }),
            HolderPhase::Running => Some(StepEvent::Ran { at_ms }),
            HolderPhase::Sent => Some(StepEvent::Sent { at_ms }),
            _ => None,
        };
        if let Some(h) = &mut s.holding {
            h.phase = phase;
        }
        s.events.extend(event);
    }

    /// The own step ended well.
    pub fn done(&self, at_ms: f64, changed: bool) {
        let mut s = self.0.borrow_mut();
        s.holding = None;
        s.events.push(StepEvent::Done { at_ms, changed });
    }

    /// The own step did not happen.
    pub fn fail(&self, at_ms: f64, why: StepFailure) {
        let mut s = self.0.borrow_mut();
        s.holding = None;
        s.events.push(StepEvent::Failed { at_ms, why });
    }

    /// `id` is a step command and the lock is busy: running it answers `{"step": "waiting"}`,
    /// as W1's `drive_step` does, until [`StubSteps::run_waiting`].
    pub fn busy(&self, id: &str) {
        self.0.borrow_mut().busy.push(id.to_string());
    }

    /// It shows no own step open any more, without saying the waiting command ran.
    pub fn let_go(&self) {
        self.0.borrow_mut().holding = None;
    }

    /// It does not report runs ([`StepLink::reports_runs`]).
    pub fn silent_runs(&self) {
        self.0.borrow_mut().silent_runs = true;
    }

    /// The command that waited for the lock ran, with `result` ([`StepEvent::StepRan`]).
    pub fn run_waiting(&self, at_ms: f64, result: Result<Value, String>) {
        let mut s = self.0.borrow_mut();
        let Some((id, params)) = s.waiting.take() else { return };
        s.busy.retain(|b| *b != id);
        s.holding = None;
        s.events.push(StepEvent::StepRan { at_ms, id, params, result });
    }

    /// Why the room takes no steps now.
    pub fn set_steps_off(&self, off: Option<StepsOff>) {
        self.0.borrow_mut().off = off;
    }

    /// The last standby the window sent.
    pub fn standby(&self) -> Option<bool> {
        self.0.borrow().standby
    }

    /// Whether the window said the page is closing.
    pub fn closed(&self) -> bool {
        self.0.borrow().closed
    }
}

impl StepLink for StubSteps {
    fn paused(&self) -> Option<Pause> {
        self.0.borrow().paused.clone()
    }
    fn holding(&self) -> Option<Holding> {
        self.0.borrow().holding.clone()
    }
    fn take_events(&mut self) -> Vec<StepEvent> {
        std::mem::take(&mut self.0.borrow_mut().events)
    }
    fn set_standby(&mut self, on: bool) {
        self.0.borrow_mut().standby = Some(on);
    }
    fn closing(&mut self) {
        let mut s = self.0.borrow_mut();
        s.closed = true;
        if let Some(p) = s.paused.take() {
            s.events.push(StepEvent::Resumed { at_ms: 0.0, token: p.token, why: Resume::Closing });
        }
    }
    fn steps_off(&self) -> Option<StepsOff> {
        self.0.borrow().off
    }
    fn reports_runs(&self) -> bool {
        !self.0.borrow().silent_runs
    }
    fn intercept(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        let mut s = self.0.borrow_mut();
        if !s.busy.iter().any(|b| b == id) {
            return None;
        }
        s.waiting = Some((id.to_string(), params.clone()));
        s.holding = Some(Holding { phase: HolderPhase::Denied { holder: "Bob".into() }, kind: "table".into(), slow: false, token: None });
        Some(Ok(json!({"step": "waiting", "holder": "Bob"})))
    }
}

// ---------------------------------------------------------------------------------------------
// Texts (design 4.1). English is the key; craft-i18n holds the translations.

/// Peers, while paused: `{name}` is the holder, `{what}` comes from the step's kind ([`what`]).
pub const PAUSED: &str = "{name} is changing {what}… Your typing continues in a moment.";
/// Peers, once the pause is longer than [`STILL_MS`].
pub const STILL_WAITING: &str = "Still waiting for {name}'s change. Your typing is kept.";
/// Announced when the step landed and the pause ended.
pub const UPDATED: &str = "Updated. You can keep typing.";
/// Announced when the pause ended without the step.
pub const RESUMED: &str = "You can keep typing.";
/// The holder, once its step takes longer than [`HOLDER_QUIET_MS`].
pub const MAKING: &str = "Making this change for everyone…";
/// [`MAKING`] for a command on the slow list (30 s lease, design section 3 row 14).
pub const MAKING_SLOW: &str = "Making this change for everyone… This one can take a little longer.";
/// The holder, while another step runs.
pub const WAITING_FOR: &str = "Waiting for {name}'s change…";
/// Told once per pause when the queue is full.
pub const QUEUE_FULL: &str = "Too much was typed while waiting. The last keys were not kept.";
/// Told once after a replay that had to leave kept input out: its place is gone, or the
/// command was refused when it ran.
pub const LEFT_OUT: &str = "Some of what you typed while waiting could not be applied, so it was left out.";
/// The holder's presence badge tooltip while its step runs.
pub const CHANGING: &str = "Changing {what}";
/// `{name}` when the roster has no name for the holder.
pub const ANOTHER_EDITOR: &str = "Another editor";
/// The translation context of the `{what}` phrases.
pub const WHAT_CONTEXT: &str = "step";

/// [`what_key`] in the interface language.
pub fn what(kind: &str) -> String {
    i18n::tc(WHAT_CONTEXT, what_key(kind)).to_string()
}

fn holder_name(name: &str) -> String {
    if name.trim().is_empty() { tl!(ANOTHER_EDITOR).to_string() } else { name.to_string() }
}

// ---------------------------------------------------------------------------------------------
// Limits and timings (design 4.2, 4.3).

/// Commands a pause keeps at most (about 10 s of held key repeat).
pub const QUEUE_CAP: usize = 512;
/// After this long, a pause says it is still waiting.
pub const STILL_MS: f64 = 3000.0;
/// A holder's step says it is being made only once it takes longer than this.
pub const HOLDER_QUIET_MS: f64 = 400.0;
/// Announcements of the same sort within this gap are announced once.
pub const ANNOUNCE_GAP_MS: f64 = 2000.0;
/// The window's own watchdog: a pause ends at its lease plus this, even when the release never
/// came (the machine has the same watchdog; this one also covers a machine that stalls).
pub const WATCHDOG_EXTRA_MS: f64 = 2000.0;
/// How long an announcement stays in the live region; then it is cleared, so the same text can be
/// announced again later.
pub const ANNOUNCE_HOLD_MS: f64 = 1500.0;
/// The bar's height. It is drawn over the top of the page, so the page does not move.
pub const BAR_HEIGHT: f32 = 28.0;

/// The value a kept command returns in place of its result: callers that read a command's result
/// check [`is_queued`] first.
pub const QUEUED: &str = "queued";

/// Whether `result` says the command has not run yet, so there is nothing to act on: kept here
/// for someone else's step ([`QUEUED`]), or waiting in `wordcraft-live` for the step lock.
pub fn is_queued(result: &Value) -> bool {
    not_run_yet(result)
}

/// The shapes of "not run yet": `{"queued": true}` (this window's pause queue) and
/// `{"step": "waiting"}` (W1's `drive_step` while another step holds the lock). The one place
/// that knows them; the W1 merge swaps it for the shared marker in `wordcraft_live::failure`.
fn not_run_yet(result: &Value) -> bool {
    result.get(QUEUED).and_then(Value::as_bool) == Some(true) || waits_for_step(result)
}

/// The second shape alone: the command waits for the step lock and runs on a later pump.
fn waits_for_step(result: &Value) -> bool {
    result.get("step").and_then(Value::as_str) == Some("waiting")
}

/// For a machine that does not report runs ([`StepLink::reports_runs`], such as [`NoSteps`]):
/// how long after it last showed a step open (its own or someone else's) the window keeps input
/// behind its own waiting step; then the input is replayed anyway.
pub const OWN_WAIT_GRACE_MS: f64 = 2000.0;

/// For a machine that reports runs: a backstop, in case it never says the own waiting step
/// command ran or failed. That long after it last showed a step open (the slow lease, 30 s, plus
/// the watchdog's [`WATCHDOG_EXTRA_MS`]), the window replays the kept input anyway, with a warning
/// in the log.
pub const OWN_WAIT_BACKSTOP_MS: f64 = 32_000.0;

/// Whether a live notice is a step failure in English, as `wordcraft-live` may push it besides
/// its `StepEvent::Failed`. The window shows a step's failure once, from the event (translated),
/// so such a notice is not shown again.
pub fn is_step_failure_notice(line: &str) -> bool {
    use super::step_failure::{
        STEP_FAILED, STEP_NO_RIGHT, STEP_NO_SERVICE, STEP_OFF, STEP_OFFLINE, STEP_OLD_CLIENT, STEP_PAUSED, STEP_READ_ONLY, STEP_TARGET_GONE,
        STEP_TOO_LARGE, STEP_UNDO_CONFLICT, STEP_UNDO_RESET,
    };
    if [
        STEP_FAILED,
        STEP_TOO_LARGE,
        STEP_OFFLINE,
        STEP_OLD_CLIENT,
        STEP_NO_SERVICE,
        STEP_OFF,
        STEP_NO_RIGHT,
        STEP_PAUSED,
        STEP_READ_ONLY,
        STEP_TARGET_GONE,
        STEP_UNDO_RESET,
    ]
    .contains(&line)
    {
        return true;
    }
    let (head, tail) = STEP_UNDO_CONFLICT.split_once("{what}").unwrap_or((STEP_UNDO_CONFLICT, ""));
    line.starts_with(head) && line.ends_with(tail) && line.len() > head.len() + tail.len()
}

/// Commands that show another document. A pause's kept input belongs to the room's document, so
/// it is replayed first ([`WordApp::live_steps_before_switch`]).
const SWITCHES: [&str; 8] =
    ["file.new", "file.newFromTemplate", "file.open", "file.close", "file.closeDocument", "file.recover", "view.switchWindows", "view.newWindow"];

// ---------------------------------------------------------------------------------------------
// The window's side.

/// One command kept during a pause.
#[derive(Clone, Debug)]
struct Queued {
    id: String,
    params: Value,
    /// It came from an input method (run as its transaction on replay).
    ime: bool,
    /// Body positions in `params`, anchored ([`Anchor`]) so a step that adds or removes blocks
    /// above does not move them.
    anchors: Vec<(String, Anchor)>,
    /// A `select.range` [`keep_drift`] made from a selection changed outside a command: the next
    /// such change replaces it (consecutive absolute selections are redundant, review M-3).
    drift: bool,
}

/// Where a top-level body block is, in terms that survive a step adding or removing blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Top {
    /// A paragraph, by its id.
    Para(u64),
    /// A block without an id (a table): the `nth` such block after the paragraph `before` (or
    /// the start), and before the paragraph `after` (or the end).
    Between { before: Option<u64>, after: Option<u64>, nth: usize },
}

/// What a kept table position expects of its table: the number of cells in each row and the
/// target cell's text. The document model gives tables no id (the replica's table ids are
/// `wordcraft-live`'s), so this tells a step that changed the table, or put another table in its
/// place, from one that did not. The window's own replayed edits refresh it ([`refit`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct TableFp {
    shape: Vec<usize>,
    cell: String,
}

fn table_fp(table: &wordcraft_doc::Table, inner: &[u32]) -> Option<TableFp> {
    let row = table.rows.get(*inner.first()? as usize)?;
    let cell = row.cells.get(*inner.get(1)? as usize)?;
    let text = cell.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.text.as_str()).collect::<Vec<_>>().join("\n");
    Some(TableFp { shape: table.rows.iter().map(|r| r.cells.len()).collect(), cell: text })
}

/// The paragraph a position is in: its top-level block and the path inside it.
type ParaKey = (Top, Vec<u32>);

/// A body position kept for the replay: its top-level block ([`Top`]), the path inside it (a
/// table's `[row, cell, block, …]`), the offset in characters, and for a table position the
/// table it expects ([`TableFp`]) and how many tables in its gap fitted it when it was kept.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Anchor {
    top: Top,
    inner: Vec<u32>,
    off: usize,
    fp: Option<TableFp>,
    twins: usize,
    /// A kept edit before it changed its paragraph in a way no [`Shift`] can follow.
    lost: bool,
}

impl Anchor {
    fn key(&self) -> ParaKey {
        (self.top.clone(), self.inner.clone())
    }
}

/// A top-level block that anchors by id.
fn anchor_pid(block: &wordcraft_doc::Block) -> Option<u64> {
    block.as_para().map(|p| p.pid).filter(|pid| *pid != 0)
}

/// Characters in `text` before byte `off` (clamped, and floored to a character).
fn chars_before(text: &str, off: usize) -> usize {
    let mut off = off.min(text.len());
    while !text.is_char_boundary(off) {
        off -= 1;
    }
    text[..off].chars().count()
}

/// The byte offset of character `chars` in `text`, clamped to its end.
fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(o, _)| o)
}

/// The blocks without an id between the paragraphs `before` (or the start) and `after` (or the
/// end), by index; `None` when `before` is gone.
fn gap(doc: &wordcraft_doc::Document, before: Option<u64>, after: Option<u64>) -> Option<Vec<usize>> {
    let from = match before {
        Some(pid) => doc.body.iter().position(|b| anchor_pid(b) == Some(pid))? + 1,
        None => 0,
    };
    let mut gap = Vec::new();
    for (j, b) in doc.body.iter().enumerate().skip(from) {
        match anchor_pid(b) {
            Some(pid) if Some(pid) == after => break,
            Some(_) => {}
            None => gap.push(j),
        }
    }
    Some(gap)
}

/// The tables in `gap` that fit `fp` at `inner`.
fn fitting(doc: &wordcraft_doc::Document, gap: &[usize], inner: &[u32], fp: &TableFp) -> Vec<usize> {
    gap.iter().copied().filter(|j| doc.body.get(*j).and_then(|b| b.as_table()).and_then(|t| table_fp(t, inner)).as_ref() == Some(fp)).collect()
}

fn anchor_of(doc: &wordcraft_doc::Document, pos: &Pos) -> Option<Anchor> {
    if pos.story != wordcraft_doc::StoryRef::Body {
        // A part (header, footer, note) is named by its own id, which a body step does not move.
        return None;
    }
    let (&first, inner) = pos.path.0.split_first()?;
    let i = first as usize;
    let block = doc.body.get(i)?;
    if inner.is_empty()
        && let Some(pid) = anchor_pid(block)
    {
        let (_, chars) = caret_of(doc, pos)?;
        return Some(Anchor { top: Top::Para(pid), inner: Vec::new(), off: chars, fp: None, twins: 0, lost: false });
    }
    let before_at = doc.body.iter().take(i).rposition(|b| anchor_pid(b).is_some());
    let before = before_at.and_then(|b| doc.body.get(b)).and_then(|b| anchor_pid(b));
    let after = doc.body.iter().skip(i + 1).find_map(|b| anchor_pid(b));
    let from = before_at.map_or(0, |b| b + 1);
    let nth = doc.body.iter().take(i).skip(from).filter(|b| anchor_pid(b).is_none()).count();
    let off = doc.para_at(pos).map_or(pos.off, |p| chars_before(&p.text, pos.off));
    let fp = block.as_table().and_then(|t| table_fp(t, inner));
    let twins = match &fp {
        Some(fp) => fitting(doc, &gap(doc, before, after).unwrap_or_default(), inner, fp).len(),
        None => 0,
    };
    Some(Anchor { top: Top::Between { before, after, nth }, inner: inner.to_vec(), off, fp, twins, lost: false })
}

/// The top-level block an anchor names in `doc` as it is now. A table position takes its own
/// place only while as many tables fit it as when it was kept; else the one table that fits,
/// when only one did then and does now; else none (a step put a table like it next to it, or
/// changed it).
fn top_index(doc: &wordcraft_doc::Document, a: &Anchor) -> Option<usize> {
    if a.lost {
        return None;
    }
    match &a.top {
        Top::Para(pid) => doc.body.iter().position(|b| anchor_pid(b) == Some(*pid)),
        Top::Between { before, after, nth } => {
            let gap = gap(doc, *before, *after)?;
            let Some(fp) = &a.fp else { return gap.get(*nth).copied() };
            let fits = fitting(doc, &gap, &a.inner, fp);
            match gap.get(*nth) {
                Some(j) if fits.len() == a.twins && fits.contains(j) => Some(*j),
                _ if fits.len() == 1 && a.twins == 1 => Some(fits[0]),
                _ => None,
            }
        }
    }
}

/// The anchor back as a position in `doc` as it is now; `None` when its block is gone, or its
/// table is not surely the one it was made in.
fn place(doc: &wordcraft_doc::Document, a: &Anchor) -> Option<Pos> {
    let i = top_index(doc, a)?;
    let mut path = vec![u32::try_from(i).ok()?];
    path.extend_from_slice(&a.inner);
    let mut pos = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(path), 0);
    pos.off = byte_of(&doc.para_at(&pos)?.text, a.off);
    Some(pos)
}

/// The window's own replayed edit changed table `j`, which `a` names: it still is its table, so
/// it now expects the table as it is.
fn refit(doc: &wordcraft_doc::Document, a: &mut Anchor, j: usize) {
    let Top::Between { before, after, .. } = a.top else { return };
    let Some(fp) = doc.body.get(j).and_then(|b| b.as_table()).and_then(|t| table_fp(t, &a.inner)) else {
        a.lost = true;
        return;
    };
    let Some(gap) = gap(doc, before, after) else { return };
    a.twins = fitting(doc, &gap, &a.inner, &fp).len();
    if let Some(nth) = gap.iter().position(|g| *g == j)
        && let Top::Between { nth: n, .. } = &mut a.top
    {
        *n = nth;
    }
    a.fp = Some(fp);
}

/// Every parameter of a command that is a body position, anchored.
fn anchors_of(doc: &wordcraft_doc::Document, params: &Value) -> Vec<(String, Anchor)> {
    let Some(map) = params.as_object() else { return Vec::new() };
    map.iter()
        .filter_map(|(k, v)| {
            let pos: Pos = serde_json::from_value(v.clone()).ok()?;
            Some((k.clone(), anchor_of(doc, &pos)?))
        })
        .collect()
}

/// `params` with its anchored positions placed in `doc` as it is now; `None` when a block they
/// name is gone.
fn placed(doc: &wordcraft_doc::Document, mut params: Value, anchors: &[(String, Anchor)]) -> Option<Value> {
    for (key, anchor) in anchors {
        let pos = place(doc, anchor)?;
        params[key.as_str()] = serde_json::to_value(pos).ok()?;
    }
    Some(params)
}

/// How a replayed edit moved the text of a paragraph (top-level or in a table cell). A position
/// kept after it was taken on a screen without that edit, so it is moved the same way.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shift {
    /// `delta` characters were inserted (or, negative, removed) at character `at` of `key`.
    Within { key: ParaKey, at: usize, delta: isize },
    /// Top-level `pid` was split at `at`; what followed is now the start of `to`.
    Split { pid: u64, at: usize, to: u64 },
    /// Top-level `pid` was joined onto the end of `to`, which had `base` characters (Backspace at
    /// the start of `pid`, or Delete at the end of `to`).
    Join { pid: u64, to: u64, base: usize },
    /// Enter in a table cell: paragraph `key` was split at `at` into the cell's next block.
    CellSplit { key: ParaKey, at: usize },
    /// An edit at its own positions replaced characters `from..to` of `key`, changing its length
    /// by `delta`.
    Replace { key: ParaKey, from: usize, to: usize, delta: isize },
    /// `key` changed from character `from` on in a way no shift follows (a paste of several
    /// paragraphs, an edit across paragraphs): positions there are left out. In a cell, so are
    /// positions in the cell's later paragraphs.
    Lost { key: ParaKey, from: usize },
}

impl Shift {
    fn apply(&self, a: &mut Anchor) {
        let top_pid = match (&a.top, a.inner.is_empty()) {
            (Top::Para(pid), true) => Some(*pid),
            _ => None,
        };
        match self {
            Shift::Within { key, at, delta } if *key == a.key() => {
                let at = *at;
                if *delta >= 0 {
                    if a.off >= at {
                        a.off += delta.unsigned_abs();
                    }
                } else {
                    let gone = delta.unsigned_abs();
                    if a.off >= at + gone {
                        a.off -= gone;
                    } else if a.off > at {
                        a.off = at;
                    }
                }
            }
            Shift::Split { pid, at, to } if top_pid == Some(*pid) && a.off >= *at => {
                a.top = Top::Para(*to);
                a.off -= at;
            }
            Shift::Join { pid, to, base } if top_pid == Some(*pid) => {
                a.top = Top::Para(*to);
                a.off += base;
            }
            Shift::CellSplit { key, at } if a.top == key.0 && a.inner.len() >= 3 && key.1.len() >= 3 && a.inner[..2] == key.1[..2] => {
                let block = key.1[2];
                if a.inner[2] == block && a.inner.len() == key.1.len() && a.off >= *at {
                    a.inner[2] += 1;
                    a.off -= at;
                } else if a.inner[2] > block {
                    a.inner[2] += 1;
                }
            }
            Shift::Replace { key, from, to, delta } if *key == a.key() => {
                if a.off >= *to {
                    a.off = a.off.saturating_add_signed(*delta);
                } else if a.off > *from {
                    a.off = *from;
                }
            }
            Shift::Lost { key, from } => {
                let here = *key == a.key() && a.off >= *from;
                let later_in_cell = key.1.len() >= 3 && a.top == key.0 && a.inner.len() >= 3 && a.inner[..2] == key.1[..2] && a.inner[2] > key.1[2];
                a.lost |= here || later_in_cell;
            }
            _ => {}
        }
    }
}

/// Where the selection starts before a replayed edit, and what [`shift_of`] compares after it.
#[derive(Clone, Debug)]
struct Spot {
    key: ParaKey,
    at: usize,
    len: usize,
    blocks: usize,
    /// For a paragraph in a cell: the table's index and the cell's number of blocks.
    cell: Option<(usize, usize)>,
    /// For a top-level paragraph: the id of the paragraph right after it.
    next: Option<u64>,
    /// The selection ends in another paragraph: that one's key and length.
    end: Option<(ParaKey, usize)>,
}

/// The length in characters of the paragraph `key` names, if it is there.
fn key_len(doc: &wordcraft_doc::Document, key: &ParaKey) -> Option<usize> {
    let a = Anchor { top: key.0.clone(), inner: key.1.clone(), off: 0, fp: None, twins: 0, lost: false };
    let pos = place(doc, &a)?;
    Some(doc.para_at(&pos)?.text.chars().count())
}

/// The number of blocks in the cell a nested position is in.
fn cell_blocks(doc: &wordcraft_doc::Document, table: usize, inner: &[u32]) -> Option<usize> {
    let t = doc.body.get(table)?.as_table()?;
    Some(t.rows.get(*inner.first()? as usize)?.cells.get(*inner.get(1)? as usize)?.blocks.len())
}

fn spot(doc: &wordcraft_doc::Document, sel: &Selection) -> Option<Spot> {
    let (start, end) = sel.ordered();
    let a = anchor_of(doc, &start)?;
    let key = a.key();
    let len = doc.para_at(&start)?.text.chars().count();
    let first = *start.path.0.first()? as usize;
    let cell = (!a.inner.is_empty()).then(|| cell_blocks(doc, first, &a.inner).map(|n| (first, n))).flatten();
    let next = a.inner.is_empty().then(|| doc.body.get(first + 1).and_then(|b| anchor_pid(b))).flatten();
    let e = anchor_of(doc, &end)?;
    let end = (e.key() != key).then(|| Some((e.key(), doc.para_at(&end)?.text.chars().count()))).flatten();
    Some(Spot { key, at: a.off, len, blocks: doc.body.len(), cell, next, end })
}

/// An edit that acts at its own positions (improve-apply over a range, an object moved to a
/// text position): the paragraph they are in, the range they span, and its length before.
struct OwnPlace {
    keys: Vec<(ParaKey, usize)>,
    /// All in one paragraph: its key, the range, its length, and the body's block count.
    one: Option<(ParaKey, usize, usize, usize, usize)>,
}

impl OwnPlace {
    fn of(doc: &wordcraft_doc::Document, anchors: &[(String, Anchor)]) -> OwnPlace {
        let keys: Vec<(ParaKey, usize)> = anchors.iter().map(|(_, a)| (a.key(), a.off)).collect();
        let one = match keys.split_first() {
            Some(((key, _), rest)) if rest.iter().all(|(k, _)| k == key) => {
                let from = keys.iter().map(|(_, o)| *o).min().unwrap_or(0);
                let to = keys.iter().map(|(_, o)| *o).max().unwrap_or(0);
                key_len(doc, key).map(|len| (key.clone(), from, to, len, doc.body.len()))
            }
            _ => None,
        };
        OwnPlace { keys, one }
    }

    /// The shifts the edit made, measured at its own positions: a replacement in one paragraph
    /// when the body kept its blocks; otherwise its paragraphs are lost from its positions on.
    /// The selection's paragraph, when it is another one and changed (a move's source), is lost
    /// from the selection on.
    fn shifts(self, doc: &wordcraft_doc::Document, sel: Option<&Spot>) -> Vec<Shift> {
        let mut out = Vec::new();
        match &self.one {
            Some((key, from, to, len, blocks)) if doc.body.len() == *blocks && key_len(doc, key).is_some() => {
                let delta = key_len(doc, key).unwrap_or(*len) as isize - *len as isize;
                out.push(Shift::Replace { key: key.clone(), from: *from, to: *to, delta });
            }
            _ => out.extend(self.keys.iter().map(|(key, off)| Shift::Lost { key: key.clone(), from: *off })),
        }
        if let Some(b) = sel
            && !self.keys.iter().any(|(k, _)| *k == b.key)
            && key_len(doc, &b.key) != Some(b.len)
        {
            out.push(Shift::Lost { key: b.key.clone(), from: b.at });
        }
        out
    }
}

/// The [`Shift`]s a replayed edit made, from the selection before it and after it.
fn shift_of(doc: &wordcraft_doc::Document, b: &Spot, sel: &Selection) -> Vec<Shift> {
    let blocks = doc.body.len();
    let cell_now = b.cell.and_then(|(t, _)| cell_blocks(doc, t, &b.key.1));
    let same_shape = blocks == b.blocks && cell_now == b.cell.map(|(_, n)| n);
    let len_now = key_len(doc, &b.key);
    let lost = || vec![Shift::Lost { key: b.key.clone(), from: b.at }];
    if let Some((end, end_len)) = &b.end {
        // An edit across paragraphs: what it did to them is not one shift.
        if !same_shape || len_now != Some(b.len) || key_len(doc, end) != Some(*end_len) {
            return vec![Shift::Lost { key: b.key.clone(), from: b.at }, Shift::Lost { key: end.clone(), from: 0 }];
        }
        return Vec::new();
    }
    let Some(a) = anchor_of(doc, &sel.focus) else { return if same_shape && len_now == Some(b.len) { Vec::new() } else { lost() } };
    // Enter in a table cell: the caret is at the start of the cell's next block.
    if let Some((_, n)) = b.cell
        && blocks == b.blocks
        && cell_now == Some(n + 1)
        && a.top == b.key.0
        && a.inner.len() == b.key.1.len()
        && a.inner.len() >= 3
        && a.inner[..2] == b.key.1[..2]
        && a.inner[2] == b.key.1[2] + 1
        && a.off == 0
    {
        return vec![Shift::CellSplit { key: b.key.clone(), at: b.at }];
    }
    if same_shape && a.key() == b.key {
        let Some(len) = len_now else { return lost() };
        let delta = len as isize - b.len as isize;
        return if delta == 0 { Vec::new() } else { vec![Shift::Within { key: b.key.clone(), at: b.at.min(a.off), delta }] };
    }
    if let ((Top::Para(pid), true), Top::Para(to)) = ((&b.key.0, b.key.1.is_empty()), &a.top) {
        let (pid, to) = (*pid, *to);
        let top = a.inner.is_empty();
        if top && blocks == b.blocks + 1 && a.off == 0 && to != pid && len_now.is_some() {
            return vec![Shift::Split { pid, at: b.at, to }];
        }
        if top && blocks + 1 == b.blocks && b.at == 0 && len_now.is_none() {
            return vec![Shift::Join { pid, to, base: a.off }];
        }
        if top
            && blocks + 1 == b.blocks
            && to == pid
            && b.at == b.len
            && let Some(next) = b.next
            && key_len(doc, &(Top::Para(next), Vec::new())).is_none()
        {
            return vec![Shift::Join { pid: next, to: pid, base: b.len }];
        }
    }
    if same_shape && len_now == Some(b.len) {
        // Nothing in its paragraph changed: the edit only moved the selection.
        return Vec::new();
    }
    lost()
}

/// A command that moves the selection without editing.
fn moves_selection(id: &str) -> bool {
    id.starts_with("caret.") || id.starts_with("select.") || matches!(id, "edit.findNext" | "edit.findPrevious")
}

/// Latency marks of the last step this window took part in, for the host report (`lastStep`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepMark {
    /// Holder: the click to its own op echoed. Peer: the pause to the step's op applied.
    pub ms: Option<u64>,
    /// Peer: the pause to the resume.
    pub paused_ms: Option<u64>,
    /// `done`, `unchanged`, a failure's [`StepFailure::code`]; for a peer `landed`, `released`,
    /// `link_dropped`, `watchdog` or `closing`.
    pub outcome: &'static str,
}

impl StepMark {
    /// `{ms, pausedMs, outcome}`, as the host report carries it.
    pub fn to_json(&self) -> Value {
        json!({"ms": self.ms, "pausedMs": self.paused_ms, "outcome": self.outcome})
    }
}

fn span(from: Option<f64>, to: f64) -> Option<u64> {
    // Rounded milliseconds; a clock that went back reads as zero.
    from.map(|f| (to - f).max(0.0).round() as u64)
}

/// Announcements through the polite live region, at most one of each sort per
/// [`ANNOUNCE_GAP_MS`]. Each stays [`ANNOUNCE_HOLD_MS`], then the region is cleared, so the
/// same text later is announced again.
#[derive(Debug, Default)]
struct Announcer {
    text: String,
    /// When the text was set.
    at: f64,
    started: Option<f64>,
    ended: Option<f64>,
}

impl Announcer {
    fn start(&mut self, text: String, now: f64) {
        if self.started.is_none_or(|at| now - at >= ANNOUNCE_GAP_MS) {
            self.started = Some(now);
            self.set(text, now);
        }
    }

    fn end(&mut self, text: &str, now: f64) {
        if self.ended.is_none_or(|at| now - at >= ANNOUNCE_GAP_MS) {
            self.ended = Some(now);
            self.set(text.to_string(), now);
        }
    }

    /// A failure or lost input is always announced.
    fn always(&mut self, text: String, now: f64) {
        self.set(text, now);
    }

    fn set(&mut self, text: String, now: f64) {
        self.text = text;
        self.at = now;
    }

    /// Clear the region once the text was there long enough to be read.
    fn expire(&mut self, now: f64) {
        if !self.text.is_empty() && now - self.at >= ANNOUNCE_HOLD_MS {
            self.text.clear();
        }
    }
}

/// The pause the window shows.
#[derive(Debug)]
struct Shown {
    pause: Pause,
    /// When the window saw it, on its clock.
    since: f64,
}

/// The machine's times of the current or last pause, for the marks.
#[derive(Debug, Default)]
struct PeerTimes {
    token: u64,
    paused: Option<f64>,
    applied: Option<f64>,
}

/// The window's step state: one per link.
#[derive(Debug, Default)]
pub(crate) struct StepUi {
    queue: VecDeque<Queued>,
    /// The full queue was told this pause.
    told_full: bool,
    shown: Option<Shown>,
    /// A pause the window's watchdog ended; the machine may still report it.
    watched_out: Option<u64>,
    /// When this window's own step was first seen open, on the window's clock.
    holding_since: Option<f64>,
    /// The machine's time of the own step's request.
    asked_at: Option<f64>,
    /// The own step's waiting text was announced.
    holder_told: bool,
    peer: PeerTimes,
    announcer: Announcer,
    last: Option<StepMark>,
    /// The selection the queue left: a change made outside a command while input waits is
    /// queued too.
    sel: Option<Selection>,
    /// The own step's failure last shown, and when: one failure is shown once, even when the
    /// machine reports it again.
    told_failure: Option<(StepFailure, f64)>,
    /// Since when this window's own step command waits for the step lock: input after it is
    /// kept until it ran, so it lands after it.
    waiting_own: Option<f64>,
    /// Another own step command still waits (for the lock, or in the machine's queue) as this
    /// batch of events is taken in: a failure then does not end `waiting_own` (review M-4).
    own_pending: bool,
    /// The last editor the own step was seen waiting for, for the bar while it still waits.
    waited_for: Option<String>,
}

impl StepUi {
    /// Whether input is held now.
    pub(crate) fn paused(&self) -> bool {
        self.shown.is_some()
    }

    /// Whether input is kept now: during someone else's step, or behind this window's own step
    /// command that has not run yet.
    fn keeps_input(&self) -> bool {
        self.shown.is_some() || self.waiting_own.is_some()
    }

    pub(crate) fn last(&self) -> Option<&StepMark> {
        self.last.as_ref()
    }

    /// How many commands wait.
    pub(crate) fn queued(&self) -> usize {
        self.queue.len()
    }

    fn mark(&mut self, mark: StepMark) {
        // Design 4.4: the page shows it in its console in debug mode only.
        log::debug!("live: step {}", mark.to_json());
        self.last = Some(mark);
    }

    /// The bar's text now (peer pause first, then the own step), if there is one.
    fn bar_text(&self, holding: Option<&Holding>, now: f64) -> Option<String> {
        if let Some(shown) = &self.shown {
            let name = holder_name(&shown.pause.holder);
            return Some(if now - shown.since >= STILL_MS {
                i18n::fmt(tl!(STILL_WAITING), &[("name", &name)])
            } else {
                i18n::fmt(tl!(PAUSED), &[("name", &name), ("what", &what(&shown.pause.kind))])
            });
        }
        if let Some(h) = holding {
            match &h.phase {
                HolderPhase::Denied { holder } => return Some(i18n::fmt(tl!(WAITING_FOR), &[("name", &holder_name(holder))])),
                _ if self.holding_since.is_some_and(|at| now - at > HOLDER_QUIET_MS) => {
                    return Some(tl!(if h.slow { MAKING_SLOW } else { MAKING }).to_string());
                }
                _ => {}
            }
        }
        // The own step command still waits, though the machine shows nothing open now (L-1).
        self.waiting_own.map(|_| match &self.waited_for {
            Some(holder) => i18n::fmt(tl!(WAITING_FOR), &[("name", &holder_name(holder))]),
            None => tl!(MAKING).to_string(),
        })
    }
}

/// What a tick of the step state asks the window to do once the link is let go.
#[derive(Default)]
struct Outcome {
    replay: Vec<Queued>,
    notices: Vec<String>,
    /// Own step commands that ran after waiting: their follow-up comes before the replay.
    ran: Vec<(String, Value, Result<Value, String>)>,
    /// Where in `notices` the last failure's text is, for an `UndoReset` that words it instead.
    failure_notice: Option<usize>,
}

/// Put the selection back to the one the queue left when it changed outside a command since:
/// the change is kept as a `select.range` when there is room, and dropped when the queue is full
/// (the full queue was told). Returns whether the selection was put back.
fn keep_drift(ui: &mut StepUi, doc: &wordcraft_doc::Document, sel: &mut Selection) -> bool {
    let Some(kept) = ui.sel.clone() else { return false };
    if ui.queue.is_empty() || !ui.keeps_input() || kept == *sel {
        return false;
    }
    let moved = std::mem::replace(sel, kept);
    let params = json!({"anchor": moved.anchor, "focus": moved.focus});
    let anchors = anchors_of(doc, &params);
    // A drag held through a pause moves every frame: the newest selection replaces the one this
    // function queued last, so the queue does not fill with them (review M-3).
    if let Some(tail) = ui.queue.back_mut().filter(|q| q.drift) {
        tail.params = params;
        tail.anchors = anchors;
    } else if ui.queue.len() < QUEUE_CAP {
        ui.queue.push_back(Queued { id: "select.range".into(), params, ime: false, anchors, drift: true });
    }
    true
}

impl WordApp {
    /// Hand the window a step machine (W1: the link's own; tests: a [`StubSteps`]).
    pub fn live_set_steps(&mut self, steps: Box<dyn StepLink>) {
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.steps = Some(steps);
        }
    }

    /// Whether this window's input is held for someone else's step.
    pub fn live_paused(&self) -> bool {
        self.live_link().is_some_and(|l| l.step_ui.paused())
    }

    /// How many commands wait for the pause to end.
    pub fn live_queued(&self) -> usize {
        self.live_link().map_or(0, |l| l.step_ui.queued())
    }

    /// The host: the page was hidden (`true`) or shown again. A hidden page is not waited for.
    pub fn live_page_hidden(&mut self, hidden: bool) {
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.step_link_mut().set_standby(hidden);
        }
    }

    /// The host: the page is closing (`pagehide`). Any pause ends now and the kept input is
    /// replayed and sent at once, so it reaches the room if the browser lets the send out.
    pub fn live_page_closing(&mut self) {
        self.end_pause_for_page(true);
    }

    /// The host: the page is frozen for the browser's back-forward cache (`pagehide` with
    /// `persisted`) and may come back. The same as [`live_page_closing`](Self::live_page_closing)
    /// (the pause ends, the kept input is replayed and sent), but the step machine is not told it
    /// is closing: it would never pause again after a restore, and craft-live has no way to
    /// undo that. The page goes on standby meanwhile.
    pub fn live_page_frozen(&mut self) {
        self.end_pause_for_page(false);
        self.live_page_hidden(true);
    }

    fn end_pause_for_page(&mut self, closing: bool) {
        // Arrow-key nudges still summed up go first: the page may not get another frame.
        crate::objects::flush_nudge(self);
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        if closing {
            link.step_link_mut().closing();
        }
        let now = (link.clock)();
        // Everything goes now, also what waited behind the own step.
        link.step_ui.waiting_own = None;
        let replay = end_pause(&mut link.step_ui, now, "closing");
        // For a closing page the machine's own resume is already counted (dropped here). The
        // frozen path leaves the machine's pause to end by its own events (release, rejoin, the
        // watchdog): the window ignores a `Resumed` it is not paused for (checked on the real
        // machine by `a_frozen_page_on_the_real_machine_pauses_again_...`).
        if closing {
            let _ = link.step_link_mut().take_events();
        }
        self.finish_steps(Outcome { replay, ..Outcome::default() });
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.editing.flush(&mut self.session);
        }
    }

    /// Whether input is kept now: a peer's step pauses the window, or its own step waits for the
    /// lock.
    pub(crate) fn live_keeps_input(&self) -> bool {
        matches!(&self.live, Some(LiveMode::Linked(link)) if link.step_ui.keeps_input())
    }

    /// Whether nothing of this window's own waits for the room: no step open or waiting, and no
    /// input kept. True when not live. An edit in the document then is the room's for good (or
    /// was taken back), so what follows from it, such as a mention's notice, may go out.
    pub(crate) fn live_own_steps_settled(&self) -> bool {
        match &self.live {
            Some(LiveMode::Linked(link)) => {
                let steps = link.step_link();
                !link.step_ui.keeps_input() && steps.holding().is_none() && !steps.own_pending() && link.step_ui.queue.is_empty()
            }
            _ => true,
        }
    }

    /// The pause gate in [`WordApp::execute`], right before the engine runs: while paused, a
    /// command that edits, or that moves the selection once something waits, is kept for the
    /// replay. `None` runs it now.
    pub(crate) fn live_step_hold(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        let ime = self.ime_origin;
        let mutates = self.session.registry.get(id)?.mutates;
        let Some(LiveMode::Linked(link)) = &mut self.live else { return None };
        let now = (link.clock)();
        // A page gesture is anchored to the table, paragraph or picture it hit now, on the page
        // the user aimed at, not when the queue is replayed after the step that moved it (R-1).
        let anchored = (wordcraft_live::gesture::is_gesture(id) && link.step_ui.keeps_input())
            .then(|| link.editing.anchor_gesture(&mut self.session, id, params));
        let params = anchored.as_ref().unwrap_or(params);
        let ui = &mut link.step_ui;
        if !ui.keeps_input() {
            return None;
        }
        // A selection changed outside a command since the last kept one (a drag in the same
        // frame) goes first, or is put back when there is no room.
        keep_drift(ui, &self.session.doc, &mut self.session.sel);
        // A selection move waits behind what waits, and behind the window's own step that waits
        // for the lock: that step runs on the selection it was made with (W4c N-2).
        if !(mutates || (moves_selection(id) && (!ui.queue.is_empty() || ui.waiting_own.is_some()))) {
            return None;
        }
        if ui.queue.len() >= QUEUE_CAP {
            let text = tl!(QUEUE_FULL).to_string();
            if !std::mem::replace(&mut ui.told_full, true) {
                // Keys were lost: announced too, not only on the status bar.
                ui.announcer.always(text.clone(), now);
                log::info!("live: notice shown: {text}");
                self.status_long(text.clone());
            }
            return Some(Err(text));
        }
        let anchors = anchors_of(&self.session.doc, params);
        ui.queue.push_back(Queued { id: id.to_string(), params: params.clone(), ime, anchors, drift: false });
        ui.sel = Some(self.session.sel.clone());
        Some(Ok(json!({QUEUED: true})))
    }

    /// Right after the pause gate: a command the step machine runs itself
    /// ([`StepLink::intercept`]).
    pub(crate) fn live_step_intercept(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        let Some(LiveMode::Linked(link)) = &mut self.live else { return None };
        link.step_link_mut().intercept(id, params)
    }

    /// A command's result says it waits for the step lock: input after it is kept until it ran.
    pub(crate) fn live_not_run_yet(&mut self, result: &Value) {
        if !waits_for_step(result) {
            return;
        }
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        let now = (link.clock)();
        link.step_ui.waiting_own.get_or_insert(now);
    }

    /// Before the link is pumped: a selection changed outside a command (a drag, a click on a
    /// field) while input waits is queued as a selection, and put back until the replay; with
    /// the queue full it is only put back.
    pub(crate) fn live_steps_before_pump(&mut self) {
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        keep_drift(&mut link.step_ui, &self.session.doc, &mut self.session.sel);
    }

    /// Before a command that shows another document ([`SWITCHES`]): what waits belongs to the
    /// room's document, so the pause ends here and it is replayed now. The relay takes edits
    /// during a step (design 2.5); they merge like a slow peer's.
    pub(crate) fn live_steps_before_switch(&mut self, id: &str) {
        if !SWITCHES.contains(&id) {
            return;
        }
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        let ui = &mut link.step_ui;
        if !ui.keeps_input() || ui.queue.is_empty() {
            return;
        }
        let now = (link.clock)();
        ui.waiting_own = None;
        // The machine may still report this pause: the window is done with it.
        ui.watched_out = ui.shown.as_ref().map(|s| s.pause.token);
        let replay = end_pause(ui, now, "switched");
        self.finish_steps(Outcome { replay, ..Outcome::default() });
        // Sent now: the link stops once the other document shows.
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.editing.flush(&mut self.session);
        }
    }

    /// After the link was pumped: take in the machine's transitions, start or end the pause,
    /// and replay what waited once it ended.
    pub(crate) fn live_steps_after_pump(&mut self) {
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        let link: &mut super::LiveLink = link;
        let now = (link.clock)();
        let mut out = Outcome::default();
        let events = link.step_link_mut().take_events();
        let (paused, holding) = (link.step_link().paused(), link.step_link().holding());
        let off = link.step_link().steps_off();
        let reports_runs = link.step_link().reports_runs();
        let own_pending = link.step_link().own_pending();
        let busy = holding.is_some() || paused.is_some();
        let ui = &mut link.step_ui;
        ui.announcer.expire(now);
        ui.own_pending = own_pending;
        for event in events {
            take_event(ui, event, now, off, &mut out);
        }
        // The machine is the truth for the pause, but for one the window's watchdog ended.
        let paused = paused.filter(|p| ui.watched_out != Some(p.token));
        let shown = ui.shown.as_ref().map(|s| (s.pause.token, s.since));
        match (paused, shown) {
            (Some(p), Some((token, since))) if token == p.token => {
                if now - since >= p.lease_ms as f64 + WATCHDOG_EXTRA_MS {
                    log::warn!("live: step {token} outlived its lease; resuming");
                    ui.watched_out = Some(token);
                    out.replay.extend(end_pause(ui, now, "watchdog"));
                }
            }
            (Some(p), _) => {
                // A new pause, maybe right after the last one: what waits stays queued for it.
                close_marks(ui, now, "released");
                let text = i18n::fmt(tl!(PAUSED), &[("name", &holder_name(&p.holder)), ("what", &what(&p.kind))]);
                ui.announcer.start(text, now);
                if ui.peer.token != p.token {
                    ui.peer = PeerTimes { token: p.token, paused: None, applied: None };
                }
                ui.shown = Some(Shown { pause: p, since: now });
                ui.told_full = false;
            }
            (None, Some(_)) => out.replay.extend(end_pause(ui, now, "released")),
            (None, None) => {}
        }
        // The own step command that waits. A machine that reports runs is waited for until it
        // says the command ran or failed, or steps are off, with OWN_WAIT_BACKSTOP_MS as a
        // backstop. One that does not keeps the input only OWN_WAIT_GRACE_MS. Both count from
        // when it last showed a step open (its own or someone else's).
        if ui.waiting_own.is_some() {
            if let Some(Holding { phase: HolderPhase::Denied { holder }, .. }) = &holding {
                ui.waited_for = Some(holder.clone());
            }
            if off.is_some() {
                log::info!("live: steps are off; replaying what waited for the own step");
                ui.waiting_own = None;
            } else if busy {
                ui.waiting_own = Some(now);
            } else if reports_runs {
                if ui.waiting_own.is_some_and(|since| now - since >= OWN_WAIT_BACKSTOP_MS) {
                    log::warn!("live: the own step was not reported as run or failed in time; replaying what waited for it");
                    ui.waiting_own = None;
                }
            } else if ui.waiting_own.is_some_and(|since| now - since >= OWN_WAIT_GRACE_MS) {
                log::warn!("live: the own step was not reported as run; replaying what waited for it");
                ui.waiting_own = None;
            }
        }
        if ui.waiting_own.is_none() {
            ui.waited_for = None;
        }
        // Left over from a pause that ended while a command was being kept, or kept behind the
        // own step until it ran.
        if !ui.keeps_input() {
            out.replay.extend(ui.queue.drain(..));
        }
        // The own step: when it was first seen open, for its quiet first moments, and its
        // waiting text announced once.
        if holding.is_none() {
            ui.holding_since = None;
            if ui.waiting_own.is_none() {
                ui.holder_told = false;
            }
        } else {
            ui.holding_since.get_or_insert(now);
        }
        if !ui.paused()
            && !ui.holder_told
            && let Some(text) = ui.bar_text(holding.as_ref(), now)
        {
            ui.holder_told = true;
            ui.announcer.start(text, now);
        }
        ui.sel = ui.keeps_input().then(|| self.session.sel.clone());
        self.finish_steps(out);
    }

    /// Tell the notices and replay the kept commands, in order, as if typed now, each with the
    /// follow-up a typed command gets ([`WordApp::run_kept`]).
    ///
    /// - A kept position was taken on a screen that did not show the kept edits before it: after
    ///   each replayed edit, the positions still to come are moved by what it did to their
    ///   paragraph ([`Shift`]), in a table cell too, and a table it changed is still their table
    ///   ([`refit`]).
    /// - A kept command whose place is gone, or no longer sure, is left out, never run at a stale
    ///   position.
    /// - After a kept move that could not be placed, everything that names no place of its own
    ///   (typing, relative moves such as Right) is left out too, until a move whose own position
    ///   was placed.
    /// - What was left out, or refused when it ran, is told once.
    fn finish_steps(&mut self, out: Outcome) {
        // A dialog an own step command asked for (it ran at a pump, not in an `execute` call that
        // would have shown it) opens now, not at the next key or click (review I-1).
        for req in std::mem::take(&mut self.session.ui_requests) {
            self.handle_request(&req);
        }
        for n in out.notices {
            log::info!("live: notice shown: {n}");
            self.status_long(n);
        }
        // Own step commands that ran after waiting get their follow-up first: they came first.
        for (id, params, result) in out.ran {
            let applied = crate::applied_font(&id, &params);
            if let Err(e) = self.after_run(&id, applied, result) {
                log::info!("live: the own step {id} was refused when it ran ({e})");
            }
        }
        let ime = self.ime_origin;
        let (mut left_out, mut lost_place) = (0usize, false);
        let mut replay = out.replay;
        let mut k = 0;
        while k < replay.len() {
            let q = replay[k].clone();
            k += 1;
            let mv = moves_selection(&q.id);
            let anchored = !q.anchors.is_empty();
            let params = match placed(&self.session.doc, q.params.clone(), &q.anchors) {
                Some(params) if anchored || !lost_place => params,
                placed => {
                    lost_place |= mv && placed.is_none();
                    left_out += 1;
                    continue;
                }
            };
            if mv && anchored {
                lost_place = false;
            }
            let before = if mv { None } else { spot(&self.session.doc, &self.session.sel) };
            // An edit at its own positions: measured there ([`OwnPlace`]).
            let own = (!mv && anchored).then(|| OwnPlace::of(&self.session.doc, &q.anchors));
            // An edit in a table cell: the kept positions in that table, to refit after it.
            let table = before.as_ref().and_then(|b| b.cell).map(|(t, _)| t);
            let in_table: Vec<(usize, usize)> = match table {
                Some(t) => (k..replay.len())
                    .flat_map(|i| (0..replay[i].anchors.len()).map(move |j| (i, j)))
                    .filter(|(i, j)| top_index(&self.session.doc, &replay[*i].anchors[*j].1) == Some(t))
                    .collect(),
                None => Vec::new(),
            };
            self.ime_origin = q.ime;
            match self.run_kept(&q.id, params) {
                // A step command that waits for the lock: what came after it waits for it too, in
                // order, positions and all (review J-1).
                Ok(v) if waits_for_step(&v) => {
                    let rest: Vec<Queued> = replay.drain(k..).collect();
                    log::info!("live: replay waits for the own step {} ({} kept commands after it)", q.id, rest.len());
                    if let Some(LiveMode::Linked(link)) = &mut self.live {
                        for r in rest.into_iter().rev() {
                            link.step_ui.queue.push_front(r);
                        }
                    }
                    self.live_not_run_yet(&v);
                    break;
                }
                Ok(_) => {
                    let shifts = match own {
                        Some(own) => own.shifts(&self.session.doc, before.as_ref()),
                        None => before.map(|b| shift_of(&self.session.doc, &b, &self.session.sel)).unwrap_or_default(),
                    };
                    for later in &mut replay[k..] {
                        for (_, a) in &mut later.anchors {
                            for s in &shifts {
                                s.apply(a);
                            }
                        }
                    }
                    if let Some(t) = table {
                        for (i, j) in in_table {
                            refit(&self.session.doc, &mut replay[i].anchors[j].1, t);
                        }
                    }
                }
                Err(e) => {
                    log::info!("live: a command kept during a step was refused on replay: {} ({e})", q.id);
                    left_out += 1;
                }
            }
        }
        self.ime_origin = ime;
        if left_out > 0 {
            log::info!("live: {left_out} kept commands left out of the replay");
            self.live_left_out();
        }
    }

    /// Tell, once, that kept input was left out (status bar and live region).
    pub(crate) fn live_left_out(&mut self) {
        let text = tl!(LEFT_OUT).to_string();
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            let now = (link.clock)();
            link.step_ui.announcer.always(text.clone(), now);
        }
        log::info!("live: notice shown: {text}");
        self.status_long(text);
    }

    /// The step bar's text, when one is shown (the status line shows it too).
    pub(crate) fn live_step_text(&self) -> Option<String> {
        let link = self.live_link()?;
        link.step_ui.bar_text(link.step_link().holding().as_ref(), (link.clock)())
    }

    /// The holder's tooltip on its presence badge while its step pauses this window.
    pub(crate) fn live_changing(&self) -> Option<(String, String)> {
        let link = self.live_link()?;
        let shown = link.step_ui.shown.as_ref()?;
        Some((shown.pause.holder_id.clone(), i18n::fmt(tl!(CHANGING), &[("what", &what(&shown.pause.kind))])))
    }

    /// The thin bar under the ribbon while a step pauses this window, or this window's own step
    /// takes a moment. Drawn over the top edge of the page area (`top`: the area's top and width),
    /// so nothing below moves; text and an icon, never focus, nothing greyed, clicks pass through.
    pub(crate) fn live_step_bar(&mut self, ctx: &egui::Context, area: egui::Rect) {
        let Some(text) = self.live_step_text() else { return };
        let t = crate::theme::Tokens::get(ctx);
        let rect = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), BAR_HEIGHT));
        egui::Area::new(egui::Id::unique("live_step_bar")).interactable(false).order(egui::Order::Middle).fixed_pos(rect.min).show(ctx, |ui| {
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            ui.painter().rect_filled(rect, 0.0, t.panel);
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, t.border));
            let inner = rect.shrink2(egui::vec2(12.0, 0.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                let (icon, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                crate::icons::paint(ui.painter(), icon, "pencil", t.icon, t.accent);
                ui.add(egui::Label::new(egui::RichText::new(&text).color(t.text)).truncate().selectable(false));
            });
        });
    }

    /// The polite live region that announces steps: drawn while linked, empty until a step.
    pub(crate) fn live_step_announcer(&self, ctx: &egui::Context) {
        let Some(link) = self.live_link() else { return };
        let text = link.step_ui.announcer.text.clone();
        if text.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::unique("live_step_announcer")).interactable(false).fixed_pos(egui::Pos2::ZERO).show(ctx, |ui| {
            let resp = ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, &text));
            ui.ctx().accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Polite));
        });
    }
}

impl super::LiveLink {
    /// The step machine. W1: the link's own (`LiveEditing`) unless a test handed one in.
    pub(crate) fn step_link(&self) -> &dyn StepLink {
        match &self.steps {
            Some(steps) => steps.as_ref(),
            None => &self.editing,
        }
    }

    pub(crate) fn step_link_mut(&mut self) -> &mut dyn StepLink {
        match &mut self.steps {
            Some(steps) => steps.as_mut(),
            None => &mut self.editing,
        }
    }
}

/// One transition: marks, notices and announcements. The pause itself follows the machine's
/// [`StepLink::paused`].
fn take_event(ui: &mut StepUi, event: StepEvent, now: f64, off: Option<StepsOff>, out: &mut Outcome) {
    match event {
        StepEvent::Paused { at_ms, pause } => ui.peer = PeerTimes { token: pause.token, paused: Some(at_ms), applied: None },
        StepEvent::Applied { at_ms, token } if token == ui.peer.token => ui.peer.applied = Some(at_ms),
        StepEvent::Resumed { at_ms, token, why } if token == ui.peer.token && ui.watched_out != Some(token) && ui.peer.paused.is_some() => {
            let outcome = match why {
                Resume::Landed => "landed",
                Resume::Released(_) => "released",
                Resume::LinkDropped => "link_dropped",
                Resume::Watchdog => "watchdog",
                Resume::Closing => "closing",
            };
            let (paused, applied) = (ui.peer.paused.take(), ui.peer.applied);
            ui.mark(StepMark { ms: applied.and_then(|a| span(paused, a)), paused_ms: span(paused, at_ms), outcome });
            ui.announcer.end(tl!(if applied.is_some() { UPDATED } else { RESUMED }), now);
        }
        StepEvent::Asked { at_ms, .. } => {
            ui.asked_at = Some(at_ms);
            ui.told_failure = None;
        }
        StepEvent::StepRan { id, params, result, .. } => {
            // Not while another own step command still waits behind it (review of OF, M-1).
            if !ui.own_pending {
                ui.waiting_own = None;
            }
            out.ran.push((id, params, result));
        }
        StepEvent::Done { at_ms, changed } => {
            let asked = ui.asked_at.take();
            ui.mark(StepMark { ms: span(asked, at_ms), paused_ms: None, outcome: if changed { "done" } else { "unchanged" } });
        }
        StepEvent::Failed { why, .. } if ui.told_failure.is_some_and(|(told, at)| told == why && now - at < ANNOUNCE_GAP_MS) => {
            log::debug!("live: step failure {} reported again; shown once", why.code());
            if !ui.own_pending {
                ui.waiting_own = None;
            }
            // Its notice is another command's: an `UndoReset` after this one keeps it.
            out.failure_notice = None;
        }
        StepEvent::UndoReset { .. } => {
            // In place of the failure's own text, shown in this same batch (review m-7): that
            // notice goes, whatever came after it, and the announcement is replaced, not added to.
            if let Some(i) = out.failure_notice.take() {
                out.notices.remove(i);
            }
            let text = tl!(UNDO_RESET).to_string();
            ui.announcer.always(text.clone(), now);
            out.notices.push(text);
        }
        StepEvent::Failed { at_ms, why } => {
            if !ui.own_pending {
                ui.waiting_own = None;
            }
            ui.told_failure = Some((why, now));
            let asked = ui.asked_at.take();
            ui.mark(StepMark { ms: span(asked, at_ms), paused_ms: None, outcome: why.code() });
            let text = failure_text(why, off);
            ui.announcer.always(text.clone(), now);
            out.failure_notice = Some(out.notices.len());
            out.notices.push(text);
        }
        _ => {}
    }
}

/// Close the marks of the pause shown when the machine gave no resume for it: the window's own
/// clock ends them, and `outcome` names how. Announces the end.
fn close_marks(ui: &mut StepUi, now: f64, outcome: &'static str) {
    let Some(shown) = ui.shown.take() else { return };
    if ui.peer.token == shown.pause.token && ui.peer.paused.is_some() {
        let (paused, applied) = (ui.peer.paused.take(), ui.peer.applied);
        ui.mark(StepMark { ms: applied.and_then(|a| span(paused, a)), paused_ms: span(Some(shown.since), now), outcome });
        ui.announcer.end(tl!(if applied.is_some() { UPDATED } else { RESUMED }), now);
    }
}

/// End the pause shown ([`close_marks`]) and hand back what waited, in order, for the replay.
///
/// Input kept behind this window's own waiting step stays kept: the pause ending does not let it
/// pass that step (review K-1); it goes once the step ran.
fn end_pause(ui: &mut StepUi, now: f64, outcome: &'static str) -> Vec<Queued> {
    close_marks(ui, now, outcome);
    ui.told_full = false;
    if ui.waiting_own.is_some() {
        return Vec::new();
    }
    ui.queue.drain(..).collect()
}

mod editing;
#[cfg(test)]
mod tests;
