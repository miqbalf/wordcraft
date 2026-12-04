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
//! `live: step {…}` log line, which the page shows in its console.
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

use super::{LiveMode, blocks_by_pid, caret_of, pos_of};
use crate::{WordApp, i18n};

// ---------------------------------------------------------------------------------------------
// The step machine, as the window reads it (design 2.7).

/// Why the relay released a step's lock (`ServerMsg::LockReleased.reason`, design 2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// The step's one op was ordered.
    Done,
    /// The holder left.
    Left,
    /// The lease ran out.
    Timeout,
    /// The holder unlocked with nothing changed.
    Unlocked,
}

/// Why a paused window resumed (the peer table of design 2.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    /// The step's op (`Op.step == token`) was applied here.
    Landed,
    /// `lock_released` came without the op.
    Released(Release),
    /// The link dropped, or a rejoin's `Joined.locks` had no step.
    LinkDropped,
    /// The machine's own watchdog: `lease_ms` + 2 s on the local clock.
    Watchdog,
    /// The page is closing (`pagehide`).
    Closing,
}

/// Why this window's own step did not happen (design 2.7 holder table and section 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepFailure {
    /// Asked for 10 s without a grant (`GIVE_UP_MS`).
    GaveUp,
    /// The lease ran out before the op was ordered.
    Timeout,
    /// `lock_lost`, or the relay fenced the op.
    LockLost,
    /// The link dropped before the op was ordered.
    LinkLost,
    /// The replica broke while the step ran.
    ReplicaBroken,
    /// The relay could not take the lock now (`retry`; Valkey unreachable).
    Retry,
    /// The change is larger than the room takes in one step (`max_bytes`, `step_too_large`).
    TooLarge,
    /// No link to the other editors.
    Offline,
    /// `step_unavailable`: someone in the room runs an older editor.
    OldClient,
    /// `step_unavailable`: no document service that can save steps is in the room.
    NoService,
    /// `step_rate`: the guard against a client looping. Section 12 of the design: no
    /// user-visible rate limit, so it reads as any other failure.
    Rate,
    /// An Undo (or Redo) of a step would change `kind`, which someone else changed since.
    UndoConflict { kind: String },
}

impl StepFailure {
    /// The outcome named in the host report and the log.
    pub fn code(&self) -> &'static str {
        match self {
            StepFailure::GaveUp => "gave_up",
            StepFailure::Timeout => "timeout",
            StepFailure::LockLost => "lock_lost",
            StepFailure::LinkLost => "link_lost",
            StepFailure::ReplicaBroken => "replica_broken",
            StepFailure::Retry => "retry",
            StepFailure::TooLarge => "too_large",
            StepFailure::Offline => "offline",
            StepFailure::OldClient => "old_client",
            StepFailure::NoService => "no_service",
            StepFailure::Rate => "rate",
            StepFailure::UndoConflict { .. } => "undo_conflict",
        }
    }

    /// What the holder is told, in the interface language.
    pub fn text(&self) -> String {
        match self {
            StepFailure::TooLarge => tl!(TOO_LARGE).to_string(),
            StepFailure::Offline => tl!(OFFLINE).to_string(),
            StepFailure::OldClient => tl!(OLD_CLIENT).to_string(),
            StepFailure::NoService => tl!(NO_SERVICE).to_string(),
            StepFailure::UndoConflict { kind } => i18n::fmt(tl!(UNDO_CONFLICT), &[("what", &what(kind))]),
            StepFailure::GaveUp
            | StepFailure::Timeout
            | StepFailure::LockLost
            | StepFailure::LinkLost
            | StepFailure::ReplicaBroken
            | StepFailure::Retry
            | StepFailure::Rate => tl!(FAILED).to_string(),
        }
    }
}

/// Someone else's step pausing this window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pause {
    /// The step's fencing token.
    pub token: u64,
    /// The holder's peer id, as in the roster.
    pub holder_id: String,
    /// The holder's display name from the roster (the relay takes it from the signed ticket).
    pub holder: String,
    /// The step's `kind` (`layout`, `table` …), never free text.
    pub kind: String,
    /// The lease the relay granted, in milliseconds.
    pub lease_ms: u64,
}

/// Where this window's own step stands (the holder states of design 2.7 but `Idle`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HolderPhase {
    Asking,
    /// Another step runs: `holder` is its holder's display name.
    Denied {
        holder: String,
    },
    Granted,
    Draining,
    Running,
    Sent,
}

/// This window's own step, while one is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holding {
    pub phase: HolderPhase,
    pub kind: String,
    /// A command on the slow list (30 s lease).
    pub slow: bool,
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
}

#[derive(Debug, Default)]
struct StubState {
    paused: Option<Pause>,
    holding: Option<Holding>,
    events: Vec<StepEvent>,
    standby: Option<bool>,
    closed: bool,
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
        s.holding = Some(Holding { phase: HolderPhase::Asking, kind: kind.into(), slow });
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
/// The holder: timeout, lost lock, lost link, relay error.
pub const FAILED: &str = "That change could not be made, try again.";
/// The holder: the change is larger than one step takes.
pub const TOO_LARGE: &str = "That change is too large to make while others are editing.";
/// The holder, offline (the same English as craft-live's `ORDERED_OFFLINE`).
pub const OFFLINE: &str = "This change needs the connection to the other editors. Try again once you are reconnected.";
/// The holder: someone in the room runs an older editor.
pub const OLD_CLIENT: &str =
    "This feature is paused because someone in the file uses an older version of the editor. It works again when they reload.";
/// The holder: no document service that can save steps is in the room.
pub const NO_SERVICE: &str = "This feature needs the document service, which is not running right now. Try again in a moment.";
/// The holder: an Undo of a step that someone else's later step overlaps.
pub const UNDO_CONFLICT: &str = "This Undo would change {what}, which someone else has changed since. It wasn't undone.";
/// Told once per pause when the queue is full.
pub const QUEUE_FULL: &str = "Too much was typed while waiting. The last keys were not kept.";
/// The holder's presence badge tooltip while its step runs.
pub const CHANGING: &str = "Changing {what}";
/// `{name}` when the roster has no name for the holder.
pub const ANOTHER_EDITOR: &str = "Another editor";
/// The translation context of the `{what}` phrases.
pub const WHAT_CONTEXT: &str = "step";

/// The `{what}` phrase for a step's `kind` (design 4.1), English.
pub fn what_key(kind: &str) -> &'static str {
    match kind {
        "layout" => "the page layout",
        "headers" => "headers and footers",
        "styles" => "the styles",
        "lists" => "the list formatting",
        "table" => "a table",
        "picture" => "a picture",
        "refs" => "references and fields",
        "review" => "comments and changes",
        "sheet" => "the sheets",
        "design" => "the slide design",
        _ => "the document",
    }
}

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

// ---------------------------------------------------------------------------------------------
// The window's side.

/// One command kept during a pause.
#[derive(Clone, Debug)]
struct Queued {
    id: String,
    params: Value,
    /// It came from an input method (run as its transaction on replay).
    ime: bool,
    /// Body positions in `params` (`pos`, `anchor`, `focus`) as paragraph id and character, so a
    /// step that adds or removes paragraphs above does not move them.
    anchors: Vec<(&'static str, (u64, usize))>,
}

/// The keys of a command's parameters that hold a position.
const POS_KEYS: [&str; 3] = ["pos", "anchor", "focus"];

fn anchors_of(doc: &wordcraft_doc::Document, params: &Value) -> Vec<(&'static str, (u64, usize))> {
    POS_KEYS
        .iter()
        .filter_map(|k| {
            let pos: Pos = serde_json::from_value(params.get(*k)?.clone()).ok()?;
            Some((*k, caret_of(doc, &pos)?))
        })
        .collect()
}

/// `params` with its anchored positions placed in `doc` as it is now; `None` when a paragraph
/// they name is gone.
fn placed(doc: &wordcraft_doc::Document, mut params: Value, anchors: &[(&'static str, (u64, usize))]) -> Option<Value> {
    if anchors.is_empty() {
        return Some(params);
    }
    let blocks = blocks_by_pid(doc);
    for (key, (pid, chars)) in anchors {
        let pos = pos_of(doc, &blocks, *pid, *chars)?;
        params[*key] = serde_json::to_value(pos).ok()?;
    }
    Some(params)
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
/// [`ANNOUNCE_GAP_MS`].
#[derive(Debug, Default)]
struct Announcer {
    text: String,
    started: Option<f64>,
    ended: Option<f64>,
}

impl Announcer {
    fn start(&mut self, text: String, now: f64) {
        if self.started.is_none_or(|at| now - at >= ANNOUNCE_GAP_MS) {
            self.started = Some(now);
            self.text = text;
        }
    }

    fn end(&mut self, text: &str, now: f64) {
        if self.ended.is_none_or(|at| now - at >= ANNOUNCE_GAP_MS) {
            self.ended = Some(now);
            self.text = text.to_string();
        }
    }

    /// A failure is always announced.
    fn always(&mut self, text: String) {
        self.text = text;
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
}

impl StepUi {
    /// Whether input is held now.
    pub(crate) fn paused(&self) -> bool {
        self.shown.is_some()
    }

    pub(crate) fn last(&self) -> Option<&StepMark> {
        self.last.as_ref()
    }

    /// How many commands wait.
    pub(crate) fn queued(&self) -> usize {
        self.queue.len()
    }

    fn mark(&mut self, mark: StepMark) {
        log::info!("live: step {}", mark.to_json());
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
        let h = holding?;
        match &h.phase {
            HolderPhase::Denied { holder } => Some(i18n::fmt(tl!(WAITING_FOR), &[("name", &holder_name(holder))])),
            _ if self.holding_since.is_some_and(|at| now - at > HOLDER_QUIET_MS) => Some(tl!(if h.slow { MAKING_SLOW } else { MAKING }).to_string()),
            _ => None,
        }
    }
}

/// What a tick of the step state asks the window to do once the link is let go.
#[derive(Default)]
struct Outcome {
    replay: Vec<Queued>,
    notices: Vec<String>,
}

impl WordApp {
    /// Hand the window a step machine (W1: the link's own; tests: a [`StubSteps`]).
    pub fn live_set_steps(&mut self, steps: Box<dyn StepLink>) {
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.steps = steps;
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
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        link.step_link_mut().closing();
        let now = (link.clock)();
        let replay = end_pause(&mut link.step_ui, now, "closing");
        // The machine's own resume for it is already counted.
        let _ = link.step_link_mut().take_events();
        self.finish_steps(Outcome { replay, notices: Vec::new() });
        if let Some(LiveMode::Linked(link)) = &mut self.live {
            link.editing.flush(&mut self.session);
        }
    }

    /// The pause gate in [`WordApp::execute`], right before the engine runs: while paused, a
    /// command that edits, or that moves the selection once something waits, is kept for the
    /// replay. `None` runs it now.
    pub(crate) fn live_step_hold(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        let ime = self.ime_origin;
        let mutates = self.session.registry.get(id)?.mutates;
        let Some(LiveMode::Linked(link)) = &mut self.live else { return None };
        let ui = &mut link.step_ui;
        if !ui.paused() || !(mutates || (moves_selection(id) && !ui.queue.is_empty())) {
            return None;
        }
        if ui.queue.len() >= QUEUE_CAP {
            let text = tl!(QUEUE_FULL).to_string();
            if !std::mem::replace(&mut ui.told_full, true) {
                // Keys were lost: announced too, not only on the status bar.
                ui.announcer.always(text.clone());
                log::info!("live: notice shown: {text}");
                self.status_long(text.clone());
            }
            return Some(Err(text));
        }
        let anchors = anchors_of(&self.session.doc, params);
        ui.queue.push_back(Queued { id: id.to_string(), params: params.clone(), ime, anchors });
        ui.sel = Some(self.session.sel.clone());
        Some(Ok(json!({"queued": true})))
    }

    /// Before the link is pumped: a selection changed outside a command (a drag, a click on a
    /// field) while input waits is queued as a selection, and put back until the replay.
    pub(crate) fn live_steps_before_pump(&mut self) {
        let Some(LiveMode::Linked(link)) = &mut self.live else { return };
        let ui = &mut link.step_ui;
        let Some(kept) = ui.sel.clone() else { return };
        if ui.queue.is_empty() || !ui.paused() || kept == self.session.sel || ui.queue.len() >= QUEUE_CAP {
            return;
        }
        let sel = std::mem::replace(&mut self.session.sel, kept);
        let params = json!({"anchor": sel.anchor, "focus": sel.focus});
        let anchors = anchors_of(&self.session.doc, &params);
        ui.queue.push_back(Queued { id: "select.range".into(), params, ime: false, anchors });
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
        let ui = &mut link.step_ui;
        for event in events {
            take_event(ui, event, now, &mut out);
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
        // Left over from a pause that ended while a command was being kept.
        if !ui.paused() {
            out.replay.extend(ui.queue.drain(..));
        }
        // The own step: when it was first seen open, for its quiet first moments, and its
        // waiting text announced once.
        if holding.is_none() {
            ui.holding_since = None;
            ui.holder_told = false;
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
        ui.sel = ui.paused().then(|| self.session.sel.clone());
        self.finish_steps(out);
    }

    /// Tell the notices and replay the kept commands, in order, as if typed now.
    fn finish_steps(&mut self, out: Outcome) {
        for n in out.notices {
            log::info!("live: notice shown: {n}");
            self.status_long(n);
        }
        let ime = self.ime_origin;
        for q in out.replay {
            let params = match placed(&self.session.doc, q.params.clone(), &q.anchors) {
                Some(params) => params,
                // The paragraph it pointed into is gone: a selection move has nowhere to go; an
                // edit runs as it was asked.
                None if moves_selection(&q.id) => continue,
                None => q.params,
            };
            self.ime_origin = q.ime;
            if let Err(e) = self.execute(&q.id, params) {
                log::info!("live: a command kept during a step was refused on replay: {} ({e})", q.id);
            }
        }
        self.ime_origin = ime;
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
    /// takes a moment. Text and an icon, never focus, nothing greyed.
    pub(crate) fn live_step_bar(&mut self, ui: &mut egui::Ui) {
        let Some(text) = self.live_step_text() else { return };
        let t = crate::theme::Tokens::get(ui.ctx());
        egui::Panel::top("live_step_bar")
            .exact_size(28.0)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(t.panel).inner_margin(egui::Margin::symmetric(12, 0)))
            .show(ui, |ui| {
                let full = ui.max_rect();
                ui.painter().hline(full.x_range(), full.bottom() - 0.5, egui::Stroke::new(1.0, t.border));
                ui.horizontal_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    crate::icons::paint(ui.painter(), rect, "pencil", t.icon, t.accent);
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
        self.steps.as_ref()
    }

    pub(crate) fn step_link_mut(&mut self) -> &mut dyn StepLink {
        self.steps.as_mut()
    }
}

/// One transition: marks, notices and announcements. The pause itself follows the machine's
/// [`StepLink::paused`].
fn take_event(ui: &mut StepUi, event: StepEvent, now: f64, out: &mut Outcome) {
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
        StepEvent::Asked { at_ms, .. } => ui.asked_at = Some(at_ms),
        StepEvent::Done { at_ms, changed } => {
            let asked = ui.asked_at.take();
            ui.mark(StepMark { ms: span(asked, at_ms), paused_ms: None, outcome: if changed { "done" } else { "unchanged" } });
        }
        StepEvent::Failed { at_ms, why } => {
            let asked = ui.asked_at.take();
            ui.mark(StepMark { ms: span(asked, at_ms), paused_ms: None, outcome: why.code() });
            let text = why.text();
            ui.announcer.always(text.clone());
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
fn end_pause(ui: &mut StepUi, now: f64, outcome: &'static str) -> Vec<Queued> {
    close_marks(ui, now, outcome);
    ui.told_full = false;
    ui.queue.drain(..).collect()
}

#[cfg(test)]
mod tests;
