//! The live session pump: one WordCraft [`Session`] kept in step with the other editors of the
//! same file through craft-collab's [`Live`] over any [`Hub`].
//!
//! The session state machine (the status, the catch-up, history and saver waits, the document
//! service's `saved`, `notice` and `ended` messages, the caret limit and the roster, the saver
//! side) is craft-live's, shared by every Craft app; see [`craft_live`] for the status rules.
//! What is WordCraft's is here: opening the file into the engine session, the paragraph mapping
//! ([`LiveMap`]) behind craft-live's [`LiveApp`], the engine's observer and live undo hook, the
//! commands live editing allows, and the reasons a refused edit gives the user.
//!
//! # For a host (the browser app, a desktop window)
//!
//! 1. Connect a hub with the ticket (the relay admits the peer from it; never pass
//!    `Session::applied()` as the hub's `applied`: reconnects use the hub's own automatic
//!    reconnect with its original auth), then [`LiveEditing::start`] (or
//!    [`LiveEditing::start_as`] with [`Access::Read`] for a read-only ticket). It opens the
//!    file into the session, gives the paragraphs their seed ids, seeds the shared document and
//!    installs the edit observer and the live undo hook.
//! 2. Every frame, call [`LiveEditing::pump`]. It sends the local edits made since the last
//!    pump, applies the other editors' edits, and returns who else is here with their carets.
//!    Show [`LiveEditing::status`] and [`LiveEditing::take_notices`].
//! 3. Run document-changing commands through [`LiveEditing::run`], or call
//!    [`LiveEditing::flush`] after each `Session::run` of one. Each edit is then shared before
//!    the next command, so new paragraph ids are written back in time. Edits that reach the
//!    pump in a batch (several commands between pumps) are shared as one edit, and an edit made
//!    after an Undo in the same batch is dropped with a notice.
//! 4. Grey out what [`LiveEditing::allows`] refuses, and take no typing while
//!    [`LiveEditing::editable`] is false. An edit that arrives anyway is put back and the user
//!    is told why: the pump is the backstop, not the gate.
//! 5. Send the caret with [`LiveEditing::send_cursor`] whenever it moves; the pump holds it to
//!    at most five a second ([`CURSOR_INTERVAL_MS`]). In a browser, give it the page's clock
//!    with [`LiveEditing::set_clock`]; without a clock it counts frames instead.
//!
//! # For the document service (the saver)
//!
//! The worker connects with its service ticket (uid [`SERVICE_UID`]) and pumps like any host.
//! To save: [`LiveEditing::checkpoint`] returns the state it snapshotted; wait for
//! [`SaveEvent::Checkpointed`] from [`LiveEditing::take_save_events`], build the document from
//! those bytes with [`LiveEditing::saved_document`], write the file, then [`LiveEditing::announce_saved`]
//! with the sequence and the file's new ETag. The rules are craft-live's.
//!
//! Recovered and forwarded text (see the crate documentation) is made outside the replica's
//! undo history, so the user's Undo never takes it back.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use craft_collab::{BlockChange, Hub, Live, LiveDoc, LiveError};
use craft_live::step as machine;
pub use craft_live::{Access, CURSOR_INTERVAL_MS, CURSOR_KIND, ENDED_KIND, LiveStatus, NOTICE_KIND, SAVED_KIND, SERVICE_UID, SaveEvent, Tap};
use craft_live::{CONNECTING, Landed, LiveApp, LiveKind, LocalError, PARTIAL};
use serde_json::{Value, json};
use wordcraft_doc::Document;
use wordcraft_engine::{CmdError, EditObserver, Registry, Session};

use crate::extras::{self, BlobStore, INLINE_MAX, NoBlobs, Opts, Write};
pub use crate::failure::STEP_FAILED;
use crate::failure::{StepFailure, StepsOff, pending_outcome};
use crate::gate::{Class, class_of, kind_of, may_upload};
use crate::step::{MAX_STEP_BYTES, StepHistory, StepRecord, apply_extras, extras_len, fit_values, read_all, set_extras, write_step};
use crate::{LiveMap, LocalEdit, MapError, Refusal, assign_seed_pids, is_shareable, seed_blocks, share_pids};

/// How many step commands wait behind the one that runs (review M-2); one more is
/// [`StepFailure::Retry`].
///
/// A safety net only (ruling P-4): the window holds step commands itself while
/// [`LiveEditing::holding`] is `Some`, in any phase, so its anchors apply. A command queued here
/// keeps the params of its `run`: positions in them are not rebased over steps the room orders
/// before its grant.
pub const STEP_QUEUE: usize = 16;

/// How long a value may wait for its blob before the host is told it is stuck (review M-11).
pub const BLOB_STUCK_MS: f64 = 60_000.0;

/// The step side of a link: the blob store and the step history. The step lock, its timers and
/// the take-back are craft-live's machine; the `extras` root is the replica's own.
pub(crate) struct StepSide {
    blobs: Arc<dyn BlobStore + Send + Sync>,
    history: Arc<Mutex<HistState>>,
    /// The step whose command is being mapped now (between its run and its send).
    run: Option<StepRun>,
    /// What the observer saw of the command being run: its first edit's `before` and its command
    /// (review R2-3), so the values are made from the input `local_step` would use.
    probe: Arc<Mutex<Probe>>,
    /// craft-live rebuilt the session from the replica since this was cleared: an Undo or Redo
    /// it took went through.
    resynced: bool,
    /// The replica was put back to the room's state since this was cleared (craft-live's
    /// take-back of a step the room did not take): its undo history went with it.
    reset: bool,
    /// `extras` keys whose blob the store has not given back yet: tried again every pump, and no
    /// checkpoint is taken while one is left (review G-3).
    unresolved: BTreeSet<String>,
}

/// The step history, shared with the engine's undo hook.
#[derive(Default)]
struct HistState {
    hist: StepHistory,
}

/// A step command that ran at a pump after its [`LiveEditing::run`], which answered
/// [`crate::failure::pending_outcome`] (review W2: the window resumes its queue with it).
#[derive(Debug)]
pub struct StepRan {
    /// The command id.
    pub command: String,
    /// Its parameters, as given to [`LiveEditing::run`].
    pub params: Value,
    /// What the command returned.
    pub result: Result<Value, CmdError>,
}

/// How a step command that [`LiveEditing::run`] answered with
/// [`crate::failure::pending_outcome`] ended. Each such command gives exactly one of `Ran` or
/// `Failed`, in the order the commands were run; a `TakenBack` can follow its `Ran`.
#[derive(Debug)]
pub enum StepOutcome {
    /// It ran ([`StepRan`]).
    Ran(StepRan),
    /// It did not run, or what it sent was not taken: nothing of it is anywhere.
    Failed { command: String, params: Value, why: StepFailure },
    /// It ran (its `Ran` came first), then the room did not take its op after all (a lease or
    /// fence lost before the order came, or no answer at all): craft-live took it back, and the
    /// window says the change was undone.
    TakenBack { command: String, params: Value, why: StepFailure },
    /// A step the room did not take put the replica back, and with it Undo history was dropped
    /// (review P-2): show the user `text_key` ([`crate::failure::STEP_UNDO_RESET`]). It follows
    /// that command's `Failed` or `TakenBack`.
    UndoReset { text_key: &'static str },
}

/// The host's view of values waiting for their blob (review M-11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobNotice {
    /// Values name blobs the store has not given back yet; tried again every pump, and the
    /// saver takes no checkpoint meanwhile.
    Waiting { keys: Vec<String> },
    /// Still waiting after [`BLOB_STUCK_MS`]: show the user [`crate::failure::STEP_BLOB_STUCK`]
    /// (a translation key); it is logged as an error too.
    Stuck { keys: Vec<String>, text_key: &'static str },
    /// Every blob came.
    Resolved,
}

/// This editor's own step while it is open ([`LiveEditing::holding`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnStep {
    /// The command id.
    pub command: String,
    /// Its step kind ([`crate::kind_of`]).
    pub kind: &'static str,
    /// Whether it asked for the long lease.
    pub slow: bool,
    pub phase: OwnPhase,
}

/// Where this editor's own step is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnPhase {
    /// Asked for the lock, no answer yet (or its own older step still ends).
    Asked,
    /// Waiting for `holder`'s step to finish (the window's "Waiting for {name}'s change").
    Waiting { holder: String },
    /// Granted; the room drains, then the command runs.
    Granted,
    /// Ran and sent; the room orders it, then the grant goes back.
    Submitted,
}

/// craft-live's failure in this crate's terms (merge plan step 7): what the window words.
pub fn failure_of(why: machine::StepFailure) -> StepFailure {
    use machine::StepFailure as M;
    match why {
        M::GaveUp => StepFailure::GaveUp,
        M::Timeout => StepFailure::Timeout,
        M::LockLost => StepFailure::LockLost,
        // `Unsettled`: no answer came for a sent step and the replica was given up for a resync
        // from the room; the link's own notice says so.
        M::LinkLost | M::Unsettled => StepFailure::LinkLost,
        M::ReplicaBroken => StepFailure::ReplicaBroken,
        M::Retry | M::Rate => StepFailure::Retry,
        M::NotShared => StepFailure::NotShared,
        M::TooLarge => StepFailure::TooLarge,
        M::Offline => StepFailure::Offline,
        M::Unavailable => StepFailure::Unavailable,
        M::NoRight => StepFailure::NoRight,
        M::ReadOnly => StepFailure::ReadOnly,
    }
}

/// One step whose command is mapped now: its kind, the room's cap, and what the mapping made.
struct StepRun {
    kind: &'static str,
    /// The largest op the room orders in one piece.
    max: usize,
    /// Why the mapping refused it, in this crate's terms (craft-live only says `NotShared`).
    failure: Option<StepFailure>,
    /// Its record for Undo, once its values were written.
    record: Option<StepRecord>,
    /// Its `extras` values and the command they were made for, made and their blobs uploaded
    /// after the command ran and before the send (review m-2), or why they cannot be carried.
    /// Used by `local_step` only for the same command (review R2-3).
    values: Option<(String, Result<Vec<Write>, StepFailure>)>,
}

/// The `extras` values of a step from `before` to `after` (`command`), each fit for an op of
/// `max` bytes: a value no op can hold goes to the blob store whole. Uploads happen here.
fn step_values(
    before: &Document,
    after: &Document,
    command: &str,
    file_media: &std::collections::HashSet<String>,
    blobs: &dyn BlobStore,
    max: usize,
) -> Result<Vec<Write>, StepFailure> {
    let (carried, _) = crate::step::carried_media(before, after, file_media, INLINE_MAX);
    let opts = Opts { blobs, inline_max: INLINE_MAX, carried: Some(&carried) };
    let mut writes = crate::step::check_step_with(before, after, command, opts).map_err(|e| {
        log::warn!("live: {e}");
        StepFailure::of_map_error(&e).unwrap_or(StepFailure::NotShared)
    })?;
    fit_values(&mut writes, max, blobs)?;
    Ok(writes)
}

/// A step the driver runs, from the request to its last answer: a state machine over several
/// pumps (review G-5), advanced by [`LiveEditing::run`] and every pump. The lock, the drain, the
/// give-up, the lease and the room's answer are craft-live's.
struct Driving {
    id: String,
    params: Value,
    class: Class,
    kind: &'static str,
    slow: bool,
    phase: Phase,
    /// The editor whose step it waits for, after a busy answer.
    holder: Option<String>,
    /// Its `run` is still on the stack: its result goes back from there, not as an event.
    sync: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Asked for the lock.
    Asked,
    /// Granted; the room drains.
    Granted,
    /// The command ran and its op was sent (or its outcome is the room's to settle).
    Submitted,
}

fn hist(h: &Mutex<HistState>) -> std::sync::MutexGuard<'_, HistState> {
    h.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl StepSide {
    fn new() -> StepSide {
        StepSide {
            blobs: Arc::new(NoBlobs),
            history: Arc::default(),
            run: None,
            probe: Arc::default(),
            resynced: false,
            reset: false,
            unresolved: BTreeSet::new(),
        }
    }

    /// `doc`'s parts outside the body rebuilt from `base` with every `extras` value of `live`
    /// over them; keys whose blob is not there yet are kept to try again.
    fn rebuild(&mut self, d: &mut Document, base: &Document, live: &LiveDoc) {
        // `base` is the file as opened, Track Changes on; the window keeps it paused (C-1).
        let paused = d.settings.track_changes_paused;
        let values = read_all(live);
        let blobs = &*self.blobs;
        // Pictures added while live (W12) stay as every other editor keeps them: their bytes are
        // never taken out by a remote edit either.
        let live_media: Vec<(String, Arc<Vec<u8>>)> =
            d.media.iter().filter(|(k, _)| !base.media.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        extras::rebuild_outside_body(d, base, values.iter().map(|(k, v)| (k.as_str(), v)), blobs);
        keep_tracking_pause(d, paused);
        for (k, v) in live_media {
            if !values.contains_key(&format!("{}{k}", extras::MEDIA)) {
                d.media.entry(k).or_insert(v);
            }
        }
        self.unresolved = extras::unresolved(values.iter().map(|(k, v)| (k.as_str(), v)), blobs).into_iter().collect();
    }

    /// `base` with every `extras` value of `live` over it, its body kept.
    fn over(&self, base: &Document, live: Option<&LiveDoc>) -> Document {
        let mut doc = base.clone();
        if let Some(live) = live {
            let values = read_all(live);
            extras::overlay_with(&mut doc, values.iter().map(|(k, v)| (k.as_str(), v)), &*self.blobs);
        }
        doc
    }
}

/// Keep Track Changes paused in `d` when the window had it paused (`paused`): a rebuild from
/// the file as opened, or a `settings` value, would turn it on in the live window, and every
/// tracked edit would then be refused (review C-1). Copies and resets keep the file's own value.
pub(crate) fn keep_tracking_pause(d: &mut Document, paused: bool) {
    if paused {
        d.settings.track_changes = false;
        d.settings.track_changes_paused = true;
    }
}

/// The replica ids of the top-level blocks a step changed or made: paragraphs of `after` with
/// another content than in `before` (or newly numbered, `new`), and tables (`tables`: the ids of
/// the body's tables in `after`) that no table of `before` equals, so a change in any cell counts.
fn touched_blocks(before: &Document, after: &Document, new: &[(usize, u64)], tables: &[u64]) -> Vec<u64> {
    let was: std::collections::HashMap<u64, &std::sync::Arc<wordcraft_doc::Block>> =
        before.body.iter().filter_map(|b| b.as_para().filter(|p| p.pid != 0).map(|p| (p.pid, b))).collect();
    let mut out: Vec<u64> = after
        .body
        .iter()
        .filter_map(|b| b.as_para().filter(|p| p.pid != 0).and_then(|p| (was.get(&p.pid).is_none_or(|w| **w != *b)).then_some(p.pid)))
        .collect();
    let after_tables = after.body.iter().filter(|b| b.as_table().is_some());
    for (b, id) in after_tables.zip(tables) {
        if !before.body.iter().any(|w| w.as_table().is_some() && **w == **b) {
            out.push(*id);
        }
    }
    out.extend(new.iter().map(|(_, id)| *id));
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether `id` with `params` only asks the window for a dialog and changes nothing: Page Setup
/// without a section, Phonetic Guide without its text.
fn only_opens_dialog(id: &str, params: &Value) -> bool {
    match id {
        "layout.pageSetup" => params.get("section").is_none(),
        "format.phonetic" => params.get("ruby").is_none(),
        _ => false,
    }
}

/// What a refused tracked feature says while live (the same text the other tracked features give).
pub const TRACKING_OFF: &str = "Comments and tracked changes are off during live editing.";

/// Whether `id` with `params` would turn Track Changes on or set tracked-only protection, which
/// live editing does not carry (revisions are not shared): refused before any step (fix round 2).
fn turns_tracking_on(id: &str, params: &Value) -> bool {
    match id {
        "review.trackChanges" => params.get("value").and_then(Value::as_bool) != Some(false),
        "review.restrict" | "file.protect" => params.get("mode").and_then(Value::as_str) == Some("trackedChanges"),
        _ => false,
    }
}

/// The engine's live undo hook, with the step history kept in step: an Undo (or Redo) that
/// would take back a step is left to the driver ([`LiveEditing::run`]), which runs it as a step.
fn undo_hook(mut inner: Box<dyn FnMut(bool) -> bool + Send>, state: Arc<Mutex<HistState>>) -> Box<dyn FnMut(bool) -> bool + Send> {
    Box::new(move |redo| {
        let mut h = hist(&state);
        if redo && !h.hist.can(true) {
            // An extras-only step cleared this redo but not craft-live's (review I-1): what it
            // would redo is a step's body outside its fence.
            log::info!("live: nothing to redo since the last step");
            return false;
        }
        if h.hist.next_is_step(redo) {
            log::info!("live: the Undo of a step runs as a step; LiveEditing::run routes it");
            return false;
        }
        let taken = inner(redo);
        if taken {
            h.hist.take(redo, Vec::new());
        }
        taken
    })
}

/// The notice after a paste that brought pictures and tables, which live editing does not
/// share: their text came in ([`crate::SHAREABLE`]). See [`paste_notice`] for every case.
pub const PASTED_AS_TEXT: &str = "Pasted as text: pictures and tables can't be shared while others are editing.";

/// The notice after a paste that lost only formatting live editing does not share (a style or
/// list the document lacks, a section break).
pub const PASTED_WITHOUT_FORMATTING: &str = "Pasted without some formatting: it can't be shared while others are editing.";

/// A line for the user ([`LiveEditing::take_live_notices`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveNotice {
    /// An English line, the key of its translation.
    Text(String),
    /// A paste's notice, to compose in the window's language.
    Paste(PasteNotice),
}

/// A paste that took nothing in, naming what live editing does not share.
pub const NOT_PASTED: &str = "Nothing was pasted: {items} can't be shared while others are editing.";

/// A paste that was kept to text, naming what was left out.
pub const PASTED_ITEMS: &str = "Pasted as text: {items} can't be shared while others are editing.";

/// How the last item joins a list of them: `{list}` is the items before it, joined by ", ".
pub const LIST_AND: &str = "{list} and {last}";

/// The translation context of a [`PasteNotice`]'s items (`pictures`, `tables`, …), so they do
/// not take the wording of a capitalised label with the same letters.
pub const PASTE_ITEM_CONTEXT: &str = "paste";

/// The notice for a paste's result, as keys the window translates: a template, and the items
/// that fill its `{items}` (none for a template without it). [`PasteNotice::english`] is the
/// untranslated line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteNotice {
    /// [`NOT_PASTED`], [`PASTED_ITEMS`], [`PASTED_WITHOUT_FORMATTING`] or [`PASTE_REFUSED`].
    pub template: &'static str,
    /// What was left out, in [`PASTE_ITEM_CONTEXT`]: `pictures`, `tables`, `fields`, `notes`,
    /// `some formatting`.
    pub items: Vec<&'static str>,
}

impl PasteNotice {
    /// The line, with `template` and `item` translating a template and an item, and `fill`
    /// putting named values into a template (`{items}`, `{list}`, `{last}`).
    pub fn compose(
        &self,
        template: impl Fn(&str) -> String,
        item: impl Fn(&str) -> String,
        fill: impl Fn(&str, &[(&str, &str)]) -> String,
    ) -> String {
        let items: Vec<String> = self.items.iter().map(|i| item(i)).collect();
        let list = match items.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            [rest @ .., last] => fill(&template(LIST_AND), &[("list", &rest.join(", ")), ("last", last)]),
        };
        fill(&template(self.template), &[("items", &list)])
    }

    /// The line in English.
    pub fn english(&self) -> String {
        self.compose(str::to_owned, str::to_owned, |t, values| values.iter().fold(t.to_owned(), |t, (k, v)| t.replace(&format!("{{{k}}}"), v)))
    }
}

/// The notice for a paste's result, from what the engine's live filter took out (its `lost`
/// and `pasted` keys, `wordcraft_engine::cmd::paste::Lost`); `None` when nothing the user
/// would miss was taken out (only bookmarks or comment anchors, or nothing).
pub fn paste_notice(result: &Value) -> Option<PasteNotice> {
    let lost = result.get("lost");
    let has = |k: &str| lost.and_then(|l| l.get(k)).and_then(Value::as_bool) == Some(true);
    let mut items: Vec<&'static str> = ["pictures", "tables", "fields", "notes"].into_iter().filter(|k| has(k)).collect();
    if result.get("pasted").and_then(Value::as_bool) == Some(false) {
        // Nothing went in. With no picture, table, field or note to name (only formatting,
        // bookmarks or comment anchors), the plain refusal says so.
        let template = if items.is_empty() { PASTE_REFUSED } else { NOT_PASTED };
        return Some(PasteNotice { template, items });
    }
    if items.is_empty() {
        return has("formatting").then_some(PasteNotice { template: PASTED_WITHOUT_FORMATTING, items });
    }
    if has("formatting") {
        items.push("some formatting");
    }
    Some(PasteNotice { template: PASTED_ITEMS, items })
}

/// The notice after a picture was made smaller to share it while live (W12: one picture is at
/// most 1.5 MB while others are editing).
pub const PICTURE_SHRUNK: &str = "The picture was made smaller so it can be shared while others are editing.";

/// The notice, once, when a file saved with Track Changes on is edited live: tracked changes
/// are not shared yet, so edits are made without tracking. The file keeps the setting
/// ([`LiveEditing::saved_document`], [`LiveEditing::stop`]).
pub const TRACKING_PAUSED: &str = "Track Changes is paused while others are editing: your edits here are not tracked.";

/// The notice, once, when a file that allows only tracked changes (Restrict Editing) is opened
/// live: tracked changes are not shared yet, so the window is read-only for the session.
pub const TRACKED_ONLY: &str = "This document only allows tracked changes, which aren't shared while others edit yet. It is open read-only here.";

/// The notice when a Replace was refused because a match holds a field, picture or other object.
pub const REPLACE_REFUSED: &str = "A match contains a field or object, so nothing was replaced.";

/// The notice when a paste still could not be shared: nothing of it was applied.
pub const PASTE_REFUSED: &str = "This paste can't be shared while others are editing, so nothing was pasted.";

/// Another editor in the document, its caret `(paragraph id, char offset)`.
pub type Peer = craft_live::Peer<(u64, usize)>;

/// Why live editing could not start.
#[derive(Debug, thiserror::Error)]
pub enum LiveFail {
    #[error("the file did not open: {0}")]
    Open(String),
    #[error("the paragraphs could not be given shared ids: {0}")]
    Ids(CmdError),
    #[error("the shared document could not be seeded: {0}")]
    Seed(LiveError),
}

/// WordCraft's live session types, for craft-live.
pub struct Word;

impl LiveKind for Word {
    type Replica = LiveDoc;
    /// `(before, after, command)`, boxed: two documents are large.
    type Edit = Box<(Document, Document, String)>;
    type Caret = Caret;
    type Pos = (u64, usize);
    fn pos(caret: &Caret) -> (u64, usize) {
        (caret.pid, caret.at)
    }
}

/// A peer's caret and the text of its paragraph when last followed.
pub struct Caret {
    pid: u64,
    at: usize,
    text: String,
}

struct Observer(craft_live::EditQueue<Box<(Document, Document, String)>>, Arc<Mutex<Probe>>);

impl EditObserver for Observer {
    fn edited(&mut self, before: &Document, after: &Document, command: &str) {
        {
            let mut p = lock_probe(&self.1);
            if p.armed {
                // The first edit's `before`, and the command `App::local` names for the batch:
                // the first that is not shareable, else the last.
                if p.before.is_none() {
                    p.before = Some(before.clone());
                }
                if p.first_step_command.is_none() && !is_shareable(command) {
                    p.first_step_command = Some(command.to_owned());
                }
                p.last_command = Some(command.to_owned());
            }
        }
        self.0.push(Box::new((before.clone(), after.clone(), command.to_owned())));
    }
}

fn lock_probe(p: &Mutex<Probe>) -> std::sync::MutexGuard<'_, Probe> {
    p.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the observer keeps of one step's command while it runs ([`StepSide::probe`]).
#[derive(Default)]
struct Probe {
    armed: bool,
    before: Option<Document>,
    first_step_command: Option<String>,
    last_command: Option<String>,
}

impl Probe {
    /// The first edit's `before` and the batch's command, once, and disarmed.
    fn take(&mut self) -> Option<(Document, String)> {
        self.armed = false;
        let command = self.first_step_command.take().or_else(|| self.last_command.take());
        self.last_command = None;
        self.before.take().zip(command)
    }
}

/// One call's view of WordCraft for craft-live: the engine session and the paragraph mapping.
struct App<'a> {
    session: &'a mut Session,
    map: &'a mut LiveMap,
    /// The last batch's mapping, for its paragraph ids once its updates are sent.
    pending: &'a mut Option<LocalEdit>,
    /// Replica states holding local edits the room does not have ([`LiveEditing::take_unmerged`]).
    unmerged: &'a mut Vec<Vec<u8>>,
    /// Set when a batch was refused (and put back).
    refused: &'a mut bool,
    /// The room's file as opened: what is outside the body until `extras` say otherwise.
    base: &'a Document,
    steps: &'a mut StepSide,
}

impl App<'_> {
    /// A step's edit, made on the replica: its body ops (tracked, so they are the step's undo
    /// steps) and its `extras` values (untracked, design 14), as the updates craft-live sends as
    /// the step's one fenced op (merge plan step 3). Nothing is sent here, and nothing is rebuilt
    /// here when the room does not take it: craft-live puts the engine back (not sent) or takes
    /// the replica back to the room's state (refused), once.
    ///
    /// Everything that can refuse the step runs before the first op is made, so a refusal
    /// leaves the replica as it was: the mapping (a change that cannot be carried exactly), and
    /// a value too large for any op, which goes to the blob store first (or fails the step).
    fn local_step(&mut self, live: &mut LiveDoc, before: &Document, after: &Document, command: &str) -> Result<Vec<Vec<u8>>, LocalError> {
        let Some((kind, max)) = self.steps.run.as_ref().map(|r| (r.kind, r.max)) else {
            return Err(LocalError::Refused("no step is open".into()));
        };
        let blobs = self.steps.blobs.clone();
        let refuse = |run: &mut Option<StepRun>, why: StepFailure| {
            if let Some(run) = run.as_mut() {
                run.failure = Some(why);
            }
            Err(LocalError::Refused(why.code().to_owned()))
        };
        // The values first, refused before any op when they cannot be carried: made (and their
        // blobs uploaded) before the send's fence check when the driver could (review m-2).
        let made = self.steps.run.as_mut().and_then(|r| r.values.take()).filter(|(made_for, _)| made_for == command).map(|(_, v)| v);
        let mut writes = match made.unwrap_or_else(|| step_values(before, after, command, &self.map.file_media, &*blobs, max)) {
            Ok(w) => w,
            Err(why) => return refuse(&mut self.steps.run, why),
        };
        let body = if crate::local::same_body(before, after) {
            LocalEdit::default()
        } else if self.map.space() == 0 {
            return refuse(&mut self.steps.run, StepFailure::NotShared);
        } else {
            self.map.step_body(live, before, after, INLINE_MAX)
        };
        let body_len: usize = body.updates.iter().map(Vec::len).sum();
        if body_len.saturating_add(extras_len(&writes)) > max && blobs.available() {
            // Over the cap: every byte value goes to the blob store, so the op holds references.
            let (carried, _) = crate::step::carried_media(before, after, &self.map.file_media, INLINE_MAX);
            let opts = Opts { blobs: &*blobs, inline_max: 0, carried: Some(&carried) };
            match crate::step::check_step_with(before, after, command, opts) {
                Ok(mut w) => match fit_values(&mut w, max, &*blobs) {
                    Ok(()) => writes = w,
                    // Kept as it was: the room measures the op and refuses it as too large.
                    Err(_) => log::warn!("live: a step's values could not go through the blob store"),
                },
                Err(e) => log::warn!("live: a step's values could not go through the blob store: {e}"),
            }
        }
        let has_body = !body.updates.is_empty();
        let mut updates = body.updates.clone();
        match write_step(live, kind, &writes, has_body) {
            Ok((update, mut record)) => {
                // W4b begin
                record.refs = crate::step::step_list_refs(&writes, after, &body.pids);
                // W4b end.
                record.touched = StepRecord::fingerprints(live, touched_blocks(before, after, &body.pids, &self.map.tables));
                // An order key not in extras before the step had the file's value.
                for (k, was, _) in
                    record.keys.iter_mut().filter(|(k, was, _)| was.is_none() && matches!(k.as_str(), extras::NUM_ORDER | extras::STYLE_DEFAULTS))
                {
                    *was = extras::value_of(self.base, k, Opts { blobs: &*blobs, inline_max: INLINE_MAX, carried: None }).ok();
                }
                record.order = StepRecord::order_deltas(&record.keys);
                if !update.is_empty() {
                    updates.push(update);
                }
                if let Some(run) = self.steps.run.as_mut() {
                    run.record = Some(record);
                }
            }
            Err(e) => {
                // After the body ops were made: craft-live gives the replica up (nothing unsent
                // stays live).
                log::warn!("live: a step's values were not written: {e}");
                if let Some(run) = self.steps.run.as_mut() {
                    run.failure = Some(StepFailure::ReplicaBroken);
                }
                return Err(LocalError::Failed(e.to_string()));
            }
        }
        *self.pending = Some(body);
        Ok(updates)
    }
}

impl LiveApp<Word> for App<'_> {
    fn local(&mut self, live: &mut LiveDoc, edits: &[Box<(Document, Document, String)>]) -> Result<Vec<Vec<u8>>, LocalError> {
        let command = edits.iter().map(|e| &e.2).find(|c| !is_shareable(c)).or_else(|| edits.last().map(|e| &e.2)).cloned();
        let (Some(command), Some(last), Some(first)) = (command, edits.last(), edits.first()) else { return Ok(Vec::new()) };
        if self.steps.run.is_some() {
            return self.local_step(live, &first.0, &last.1, &command);
        }
        match self.map.local_updates(live, &first.0, &last.1, &command) {
            Ok(edit) => {
                let updates = edit.updates.clone();
                *self.pending = Some(edit);
                if !updates.is_empty() {
                    hist(&self.steps.history).hist.pushed(None);
                }
                Ok(updates)
            }
            Err(e) if e.refused().is_some() => {
                *self.refused = true;
                Err(LocalError::Refused(refusal_text(&e).to_owned()))
            }
            Err(e) => Err(LocalError::Failed(e.to_string())),
        }
    }

    fn landed(&mut self) -> Landed {
        let Some(edit) = self.pending.take() else { return Landed::Done };
        if let Err(e) = share_pids(self.session, &edit) {
            log::warn!("live: new paragraph ids were not written back: {e}");
            Landed::Resync
        } else if !edit.failed.is_empty() {
            Landed::Partial
        } else {
            Landed::Done
        }
    }

    fn put_back(&mut self, edits: Vec<Box<(Document, Document, String)>>) -> Result<(), String> {
        let Some(edit) = edits.into_iter().next() else { return Ok(()) };
        let (before, _, _) = *edit;
        // What the refused command said it did ("We made 3 replacements") did not happen.
        self.session.status.clear();
        self.session.apply_remote(|d| *d = before).map_err(|e| e.to_string())
    }

    fn received(&mut self, live: &mut LiveDoc, changes: Vec<BlockChange>) -> (Vec<BlockChange>, Vec<Vec<u8>>) {
        let map = &mut *self.map;
        // Recovered and forwarded text is the room's, not an edit of this user's: their Undo
        // must never take it back.
        let r = live.untracked(|d| map.received(d, changes));
        (r.changes, r.updates)
    }

    /// The body's changes, then the values of another editor's step (`BlockChange::Extra`, merge
    /// plan step 4) in the canonical order, read from the replica; keys whose blob is not there
    /// yet are tried again at later pumps.
    fn apply(&mut self, live: &LiveDoc, changes: &[BlockChange]) -> Result<(), String> {
        let (keys, blocks): (Vec<&BlockChange>, Vec<&BlockChange>) = changes.iter().partition(|c| matches!(c, BlockChange::Extra { .. }));
        let keys: Vec<String> = keys.into_iter().filter_map(|c| if let BlockChange::Extra { key } = c { Some(key.clone()) } else { None }).collect();
        let blocks: Vec<BlockChange> = blocks.into_iter().cloned().collect();
        let (map, side) = (&mut *self.map, &mut *self.steps);
        let mut missing = Vec::new();
        self.session
            .apply_remote(|d| {
                map.apply_changes(d, live, &blocks);
                if !keys.is_empty() {
                    // A `settings` value is the whole struct: the pause goes on after it (C-1).
                    let paused = d.settings.track_changes_paused;
                    missing = apply_extras(d, live, &keys, &*side.blobs);
                    keep_tracking_pause(d, paused);
                }
            })
            .map_err(|e| e.to_string())?;
        // A later write of a key settles it; a blob not there yet is tried again.
        for k in &keys {
            side.unresolved.remove(k);
        }
        side.unresolved.extend(missing);
        Ok(())
    }

    /// The whole document from the replica: outside the body the file as opened with every
    /// `extras` value over it (so a peer that missed a step catches up on it), then the body.
    fn resync(&mut self, live: &LiveDoc) -> Result<(), String> {
        self.steps.resynced = true;
        let all: Vec<BlockChange> = live.order().into_iter().enumerate().map(|(at, id)| BlockChange::Inserted { at, id }).collect();
        let (map, base, side) = (&mut *self.map, self.base, &mut *self.steps);
        self.session
            .apply_remote(|d| {
                side.rebuild(d, base, live);
                map.apply_changes(d, live, &all);
            })
            .map_err(|e| e.to_string())
    }

    /// The replica was put back to the room's state (or replaced): the mapping starts again on
    /// the file as opened, and the step history goes with the replica's undo history (craft-live
    /// clears its own). The resync that follows fills the body and the `extras`.
    fn reset(&mut self, space: u32) {
        let mut base = self.base.clone();
        base.body.clear();
        self.map.renew(&base, space);
        hist(&self.steps.history).hist.clear();
        self.steps.reset = true;
    }

    fn set_space(&mut self, space: u32) {
        self.map.set_space(space);
    }

    fn unmerged(&mut self, state: &[u8], edits: usize) {
        log::warn!("wordcraft-live: {edits} local edits the room does not have are kept for a copy");
        self.unmerged.push(state.to_vec());
    }

    fn caret(&self, payload: &Value) -> Option<Caret> {
        let (pid, at) = payload.get("pid").and_then(Value::as_u64).zip(payload.get("at").and_then(Value::as_u64))?;
        let text = para_text(&self.session.doc, pid)?;
        let at = usize::try_from(at).unwrap_or(usize::MAX).min(text.chars().count());
        Some(Caret { pid, at, text })
    }

    fn follow(&self, carets: &mut HashMap<String, Caret>) {
        let paras: HashMap<u64, &str> =
            self.session.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.pid != 0).map(|p| (p.pid, p.text.as_str())).collect();
        carets.retain(|_, c| match paras.get(&c.pid) {
            Some(text) => {
                if *text != c.text {
                    c.at = follow(&c.text, text, c.at);
                    (*text).clone_into(&mut c.text);
                }
                c.at = c.at.min(text.chars().count());
                true
            }
            None => false,
        });
    }
}

/// With a clock ([`LiveEditing::set_clock`]), how long between two checks of the window's body
/// against the shared copy, in milliseconds. A browser window whose hub wakes it pumps only a
/// few times a second when idle, so a pump count would stretch the 30 s to minutes (PERF2 fix 1).
pub const VERIFY_EVERY_MS: f64 = 30_000.0;

/// With a clock, how long the session and the shared copy must stay unchanged before a due
/// check runs, in milliseconds (a pause in the typing).
pub const VERIFY_QUIET_MS: f64 = 3_000.0;

/// Without a clock, how many pumps pass between two checks of the window's body against the
/// shared copy ([`LiveEditing::verify`]); with one, only [`VERIFY_EVERY_MS`] counts. About 5 s while frames run at 60 a second, about 30 s at a host's
/// idle pump of 100 ms. A check finds nothing changed since the last clean one most of the time,
/// and then costs nothing.
pub const VERIFY_EVERY: u32 = 300;

/// Without a clock, how many pumps in a row the session and the shared copy must stay unchanged
/// before a due check runs. A full check costs about 10 ms for 2,000 paragraphs and 30 ms for 10,000
/// (native, `examples/verify_bench`), so it waits for a pause in the typing instead of taking a
/// frame in the middle of it.
pub const VERIFY_QUIET: u32 = 30;

/// One document edited live: the session's side of a [`Live`] link.
pub struct LiveEditing<H: Hub> {
    core: craft_live::LiveEditing<H, Word>,
    map: LiveMap,
    pending: Option<LocalEdit>,
    /// Whether a local batch was refused since [`LiveEditing::run`] last cleared it.
    refused: bool,
    registry: Arc<Registry>,
    /// The session's document this link edits ([`Session::document_id`]).
    document: u64,
    /// Pumps since the last [`LiveEditing::verify`].
    since_verify: u32,
    /// Pumps between two checks; 0 turns the periodic check off.
    verify_every: u32,
    /// The session revision and the replica's newest sequence at the last check that found
    /// the two the same: nothing to check again until one of them moves.
    clean_at: Option<(u64, u64)>,
    /// How many times the check found a drift and rebuilt the body.
    repairs: u64,
    /// The session revision and the replica's newest sequence at the last pump, and for how
    /// many pumps since they have not moved.
    seen: (u64, u64),
    quiet: u32,
    /// The room's file as opened, for what a copy of kept edits does not share (styles, settings).
    base: Document,
    /// Replica states with local edits the room does not have, oldest first, until the host takes
    /// them as copies ([`LiveEditing::take_unmerged`]).
    unmerged: Vec<Vec<u8>>,
    /// A copy was kept for the buffer that is full now ([`crate::FULL_TEXT`]).
    full_kept: bool,
    /// The clock the check's time cadence runs on (the caret limit's, shared), in milliseconds.
    clock: Option<SharedClock>,
    /// On that clock: when the last check ran (or the link started), and since when the
    /// session and the shared copy have not moved.
    verified_at: Option<f64>,
    quiet_since: Option<f64>,
    /// How many checks ran ([`LiveEditing::verify`]), for the host's report and the tests.
    checks: u64,
    /// Paste notices not taken yet ([`LiveEditing::take_live_notices`]).
    pastes: Vec<PasteNotice>,
    /// The file has Track Changes on, and live editing turned it off in the session
    /// ([`TRACKING_PAUSED`]).
    tracking_paused: bool,
    /// The file allows only tracked changes: the window is read-only for the session
    /// ([`TRACKED_ONLY`]).
    tracked_only: bool,
    /// How many of them compared the body with the shared copy ([`LiveEditing::compared`]).
    compared: u64,
    /// The blob store and the step history.
    side: StepSide,
    /// The step the driver runs now, from its request until its grant goes back.
    step: Option<Driving>,
    /// Step commands waiting behind the one that runs, oldest first (review M-2).
    queued: std::collections::VecDeque<(String, Value, Class)>,
    /// How this editor's step commands ended, oldest first ([`LiveEditing::take_step_outcomes`]).
    /// Each with the step clock when it happened (review m-10).
    outcomes: Vec<(f64, StepOutcome)>,
    /// Values waiting for their blob: since when, and whether the host was told it is stuck.
    blob_wait: Option<(f64, bool)>,
    blob_notices: Vec<BlobNotice>,
    /// When the link started: the step clock of a native build the host gave no clock.
    #[cfg(not(target_arch = "wasm32"))]
    started: std::time::Instant,
}

/// A clock both this link and its core read.
type SharedClock = Arc<std::sync::Mutex<Box<dyn FnMut() -> f64 + Send>>>;

impl<H: Hub> LiveEditing<H> {
    /// Start editing `file_bytes` (named `file_name`, for its format) live in room `room`,
    /// with an edit ticket. See the [module documentation](self).
    pub fn start(hub: H, room: &str, file_bytes: &[u8], file_name: &str, session: &mut Session) -> Result<Self, LiveFail> {
        Self::start_as(hub, room, file_bytes, file_name, session, Access::Edit)
    }

    /// [`LiveEditing::start`] with the ticket's access.
    pub fn start_as(hub: H, room: &str, file_bytes: &[u8], file_name: &str, session: &mut Session, access: Access) -> Result<Self, LiveFail> {
        let mut doc = wordcraft_engine::io::open_bytes(file_name, file_bytes).map_err(LiveFail::Open)?;
        // Pictures added while live are named by their bytes, the same on every editor (W12).
        doc.set_media_keyer(Some(crate::map::live_media_key));
        // Hooks left from an earlier link would keep their binding to the old document.
        session.set_observer(None);
        session.live_undo_hook(None);
        session.set_document(doc);
        session.assign_pids(assign_seed_pids).map_err(LiveFail::Ids)?;
        // A tracked edit adds a revision, which is not shared yet, so every edit would be
        // refused: Track Changes is off while live instead, and the user is told once. A file
        // that allows only tracked changes (Restrict Editing) can't be edited untracked: it is
        // read-only for the session, and the user is told once.
        let tracked_only = session.doc.settings.protection.as_deref() == Some("trackedChanges");
        let tracking_paused = session.doc.settings.track_changes && !tracked_only;
        let base = session.doc.clone();
        if tracking_paused {
            // Every save still writes the file's Track Changes ([`wordcraft_engine::io::save_bytes`]).
            session.doc.settings.track_changes = false;
            session.doc.settings.track_changes_paused = true;
        }
        let mut core = craft_live::LiveEditing::start(hub, room, seed_blocks(&session.doc).as_slice(), access).map_err(LiveFail::Seed)?;
        if tracking_paused && access == Access::Edit {
            core.push_notice(TRACKING_PAUSED.to_owned());
        }
        if tracked_only && access == Access::Edit {
            core.push_notice(TRACKED_ONLY.to_owned());
        }
        let map = LiveMap::new(&session.doc, 0);
        let side = StepSide::new();
        session.set_observer(Some(Box::new(Observer(core.queue(), side.probe.clone()))));
        session.live_undo_hook(Some(undo_hook(core.queue().history_hook(), side.history.clone())));
        Ok(LiveEditing {
            core,
            map,
            pending: None,
            refused: false,
            registry: session.registry.clone(),
            document: session.document_id(),
            since_verify: 0,
            verify_every: VERIFY_EVERY,
            clean_at: None,
            repairs: 0,
            seen: (0, 0),
            quiet: 0,
            base,
            unmerged: Vec::new(),
            full_kept: false,
            clock: None,
            verified_at: None,
            quiet_since: None,
            checks: 0,
            pastes: Vec::new(),
            tracking_paused,
            tracked_only,
            compared: 0,
            side,
            step: None,
            queued: std::collections::VecDeque::new(),
            outcomes: Vec::new(),
            blob_wait: None,
            blob_notices: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            started: std::time::Instant::now(),
        })
    }

    /// One frame: share the local edits, take in the other editors' edits, carets and saves,
    /// and say who else is here.
    pub fn pump(&mut self, session: &mut Session) -> Vec<Peer> {
        self.retry_blobs(session);
        self.side.resynced = false;
        let peers = self.core.pump(&mut App {
            session,
            map: &mut self.map,
            pending: &mut self.pending,
            unmerged: &mut self.unmerged,
            refused: &mut self.refused,
            base: &self.base,
            steps: &mut self.side,
        });
        self.settle_history();
        self.keep_when_full();
        if session.document_id() == self.document {
            let _ = self.advance(session);
        }
        self.watch_blobs();
        self.since_verify = self.since_verify.saturating_add(1);
        let at = self.now();
        let now = (session.rev(), self.core.newest_seq());
        if now == self.seen {
            self.quiet = self.quiet.saturating_add(1);
        } else {
            (self.seen, self.quiet, self.quiet_since) = (now, 0, at);
        }
        if let Some(t) = at {
            self.verified_at.get_or_insert(t);
            self.quiet_since.get_or_insert(t);
        }
        if self.verify_due(at) {
            self.verify(session);
        }
        peers
    }

    /// Where the window's body differs from the shared copy's, in words; `None` when it does
    /// not, or when it cannot be told now (not live, or another document is active).
    pub fn drift(&self, session: &Session) -> Option<String> {
        if !self.can_compare(session) {
            return None;
        }
        self.map.drift(&session.doc, self.core.live().doc()?)
    }

    /// Whether the window and the shared copy can be compared now: this link's document is the
    /// active one, the link is live, and the shared copy is there.
    fn can_compare(&self, session: &Session) -> bool {
        session.document_id() == self.document
            && matches!(self.core.status(), LiveStatus::Live { .. } | LiveStatus::ReadOnly)
            && self.core.live().doc().is_some()
    }

    /// The safety net under the mapping, run every [`VERIFY_EVERY`] pumps, at a pause of
    /// [`VERIFY_QUIET`] pumps (see
    /// [`LiveEditing::set_verify_every`]): share what is queued, then compare the window's body
    /// with the shared copy's (the document models, not the replica's bytes). When they differ,
    /// what the window shows is not what the room saves, so the body is rebuilt from the shared
    /// copy, the drift is logged and counted ([`LiveEditing::repairs`]). A rebuild is a remote
    /// edit to the session, so it clears the session's own Undo snapshots (live Undo, the
    /// replica's, is kept). Skipped when neither the session nor the replica changed since the
    /// last clean check. Returns whether it had drifted.
    pub fn verify(&mut self, session: &mut Session) -> bool {
        self.since_verify = 0;
        self.verified_at = self.now().or(self.verified_at);
        self.checks = self.checks.saturating_add(1);
        log::info!("live: drift check {}", self.checks);
        self.flush(session);
        let now = (session.rev(), self.core.newest_seq());
        if self.clean_at == Some(now) {
            return false;
        }
        // Only a check that could compare counts as clean (not while another document is
        // active, or the link is not live).
        if !self.can_compare(session) {
            return false;
        }
        self.compared = self.compared.saturating_add(1);
        log::info!("live: drift compare {} (check {})", self.compared, self.checks);
        let Some(why) = self.drift(session) else {
            self.clean_at = Some(now);
            return false;
        };
        self.clean_at = None;
        self.repairs = self.repairs.saturating_add(1);
        log::warn!("live: the window's document drifted from the shared copy ({why}); it is rebuilt from the shared copy");
        let Some(doc) = self.core.live().doc() else { return true };
        if let Err(e) = (App {
            session,
            map: &mut self.map,
            pending: &mut self.pending,
            unmerged: &mut self.unmerged,
            refused: &mut self.refused,
            base: &self.base,
            steps: &mut self.side,
        })
        .resync(doc)
        {
            log::warn!("live: the rebuild from the shared copy did not land: {e}");
        }
        true
    }

    /// Whether the periodic check is due. With a clock: [`VERIFY_EVERY_MS`] after the last one, at
    /// a pause of [`VERIFY_QUIET_MS`]; the pump count plays no part, as a window drawing 60
    /// frames a second would reach it every few seconds. Without a clock: [`VERIFY_EVERY`] pumps
    /// after the last one, at a pause of [`VERIFY_QUIET`] pumps.
    fn verify_due(&self, at: Option<f64>) -> bool {
        if self.verify_every == 0 {
            return false;
        }
        let by_pumps = self.clock.is_none() && self.since_verify >= self.verify_every && self.quiet >= VERIFY_QUIET;
        let by_time = match (at, self.verified_at, self.quiet_since) {
            (Some(now), Some(last), Some(still)) => now - last >= VERIFY_EVERY_MS && now - still >= VERIFY_QUIET_MS,
            _ => false,
        };
        by_pumps || by_time
    }

    /// The clock's time, if the link has one.
    fn now(&self) -> Option<f64> {
        self.clock.as_ref().map(|c| (c.lock().unwrap_or_else(std::sync::PoisonError::into_inner))())
    }

    /// How many periodic or explicit checks ran ([`LiveEditing::verify`]).
    pub fn checks(&self) -> u64 {
        self.checks
    }

    /// How many checks compared the window's body with the shared copy: a check returns early,
    /// comparing nothing, when nothing changed since the last clean one, or while it cannot
    /// compare (another document is active, or the link is not live).
    pub fn compared(&self) -> u64 {
        self.compared
    }

    /// Check every `pumps` pumps ([`LiveEditing::verify`]); 0 turns the periodic check off (a
    /// test that must see the mapping on its own).
    pub fn set_verify_every(&mut self, pumps: u32) {
        self.verify_every = pumps;
    }

    /// How many times the check found the window drifted and rebuilt it, for the host's status
    /// report.
    pub fn repairs(&self) -> u64 {
        self.repairs
    }

    /// Run a command on the session, refused when live editing does not allow it now, and
    /// share its edit right away. A paste that lost what live editing does not share says so
    /// ([`paste_notice`]) once it is shared, or when nothing was left to paste.
    ///
    /// Once the room takes steps, a command whose [`class`](Self::class) is a step runs as one:
    /// the room's step lock, what was typed before shared on its own, the command run once on
    /// the whole document, its change (body ops and `extras`) shared under the grant, the lock
    /// given back. While another editor's step runs it waits ([`LiveEditing::step_waiting`]) and
    /// runs once that is done. Undo and Redo of a step run as a step too.
    pub fn run(&mut self, session: &mut Session, id: &str, params: &Value) -> Result<Value, CmdError> {
        // Track Changes on and tracked-only protection are not carried while live: refused before
        // any step, with the other tracked features' text. Turning them off stays allowed.
        if self.editable() && turns_tracking_on(id, params) {
            self.core.push_notice(TRACKING_OFF.to_owned());
            return Err(CmdError::Disabled(TRACKING_OFF.to_owned()));
        }
        let mut class = self.class(id);
        // W4d: a link that needs more than the body runs as a step.
        if self.link_runs_as_step(session, id, params) {
            class = Class::Step;
        }
        // A command that only opens a dialog changes nothing: it runs at once, outside any step
        // (review I-1).
        if class.is_step() && only_opens_dialog(id, params) {
            class = Class::View;
        }
        // Steps off for a reason that keeps today's texts: refused below as before steps existed.
        let todays_text = class.is_step() && self.steps_off().is_some_and(|off| crate::failure::steps_off_refusal(off, id).is_some());
        if class.is_step() && !todays_text && self.editable() && !self.steps_available() && self.core.live().step_caps().is_some() {
            // The room said it takes no steps now: the failure is the report, worded by the
            // window with the room's reason ([`LiveEditing::steps_off`]), shown once (Q-4).
            // The call is refused, not answered as done: a script or MCP caller reads `Ok` as
            // success (review M-9). The window shows the failure once, from its outcome.
            let _ = self.report(id, params, StepFailure::Unavailable);
            return Err(CmdError::Disabled(StepFailure::Unavailable.code().to_owned()));
        }
        if !self.allows(id) {
            let why = self.refusal_for(id);
            self.core.push_notice(why.clone());
            return Err(CmdError::Disabled(why));
        }
        if class.is_step() {
            let mut params = self.anchor_gesture(session, id, params);
            // A whole section replaces what is there when the step runs, which may be after
            // another editor's step: name the section it was made from, so only what differs
            // from it is applied (W4a fix I-1).
            if id == "layout.pageSetup" && params.get("section").is_some() && params.get("base").is_none() {
                params["base"] = serde_json::to_value(wordcraft_engine::cmd::page::sect(session)).unwrap_or_default();
            }
            return self.start_step(session, id, &params, class);
        }
        self.refused = false;
        let result = session.run(id, params);
        self.flush(session);
        // A refused edit was put back, with its own notice.
        if !self.refused
            && let Ok(v) = &result
        {
            if let Some(notice) = paste_notice(v) {
                self.pastes.push(notice);
            }
            if v.get("shrunk").and_then(Value::as_bool) == Some(true) {
                self.core.push_notice(PICTURE_SHRUNK.to_owned());
            }
        }
        result
    }

    /// Whether `insert.link` runs as a step now (W4d): it is shared (a character property) unless
    /// it needs more than the body ([`wordcraft_engine::cmd::insert::link_needs_step`]: the
    /// `Hyperlink` style is missing, or a heading link adds its hidden bookmark), and only while
    /// the room takes steps. Otherwise the link stays shared (its look is direct formatting where
    /// the style is missing).
    fn link_runs_as_step(&self, session: &Session, id: &str, params: &Value) -> bool {
        id == "insert.link" && self.editable() && self.steps_available() && wordcraft_engine::cmd::insert::link_needs_step(session, params)
    }

    /// Share the edits the session made since the last flush, and run the Undo and Redo it
    /// asked for. Refused edits are put back, with a notice.
    pub fn flush(&mut self, session: &mut Session) {
        self.side.resynced = false;
        self.core.flush(&mut App {
            session,
            map: &mut self.map,
            pending: &mut self.pending,
            unmerged: &mut self.unmerged,
            refused: &mut self.refused,
            base: &self.base,
            steps: &mut self.side,
        });
        self.settle_history();
        self.keep_when_full();
    }

    /// Too much waits to be sent ([`Live::buffer_full`]): new edits are refused until it has
    /// gone out. Nothing waiting is dropped, but the person may not wait that long, so a copy of
    /// everything typed is kept once each time the buffer fills, and they are told.
    fn keep_when_full(&mut self) {
        let full = self.core.live().buffer_full();
        if full
            && !self.full_kept
            && let Some(doc) = self.core.live().doc()
        {
            log::warn!("wordcraft-live: the buffer for the other editors is full; a copy of what waits is kept");
            self.unmerged.push(doc.state());
            self.core.push_notice(crate::FULL_TEXT.to_owned());
        }
        self.full_kept = full;
    }

    /// Copies of local edits the room does not have, built for the host to offer (never to save
    /// on its own): empty when none waits. Taken once; [`UNMERGED_TEXT`](crate::UNMERGED_TEXT)
    /// is told for them unless the buffer filled ([`crate::FULL_TEXT`] said so already).
    pub fn take_unmerged(&mut self) -> Vec<crate::UnmergedCopy> {
        if self.unmerged.is_empty() {
            return Vec::new();
        }
        let states = std::mem::take(&mut self.unmerged);
        if !self.full_kept {
            self.core.push_notice(crate::UNMERGED_TEXT.to_owned());
        }
        crate::unmerged::build(&self.side.over(&self.base, self.core.live().doc()), &states)
    }

    /// Whether kept edits wait to be taken ([`LiveEditing::take_unmerged`]).
    pub fn has_unmerged(&self) -> bool {
        !self.unmerged.is_empty()
    }

    /// Tell the room where this editor's caret is: paragraph `pid`, char `char_at`, and the
    /// other end of the selection. Held to at most five a second; the newest goes out when due.
    pub fn send_cursor(&mut self, pid: u64, char_at: usize, sel_end: Option<(u64, usize)>) {
        self.core.send_presence(json!({"pid": pid, "at": char_at, "end": sel_end.map(|(p, a)| json!([p, a]))}));
    }

    pub fn status(&self) -> &LiveStatus {
        self.core.status()
    }

    /// The highest relay sequence the replica has applied in order: an op that arrived ahead
    /// of a gap is not counted until the ops before it are in. An op can take a sequence and
    /// change nothing (a merged resend): the saver uses this to mark the file saved up to there
    /// when the document still equals it.
    pub fn newest_seq(&self) -> u64 {
        self.core.newest_seq()
    }

    /// Whether the host may take edits now: live, connected, with an edit ticket.
    pub fn editable(&self) -> bool {
        self.core.editable() && !self.tracked_only
    }

    /// Whether command `command_id` may run now: a command that changes nothing always may;
    /// one that edits only while [`editable`](Self::editable) and only when its edit is
    /// shared ([`is_shareable`]).
    ///
    /// While the room takes steps ([`LiveEditing::steps_available`]), every other command that
    /// edits may run too, as a step: nothing is left out ([`crate::gate`]).
    pub fn allows(&self, command_id: &str) -> bool {
        match self.class(command_id) {
            Class::View => true,
            Class::Shared => self.editable(),
            Class::Step | Class::StepSlow | Class::Generic => self.editable() && self.steps_available(),
        }
    }

    /// How command `command_id` runs now ([`crate::gate::class_of`]). Undo and Redo are a step
    /// when the edit they take back (or make again) was one.
    pub fn class(&self, command_id: &str) -> Class {
        let h = hist(&self.side.history);
        match command_id {
            "edit.undo" if h.hist.next_is_step(false) => Class::Step,
            "edit.redo" if h.hist.next_is_step(true) => Class::Step,
            id => class_of(&self.registry, id),
        }
    }

    /// Whether the room takes steps now, as the relay said last (`Joined.step`, `room_caps`):
    /// off until it says so, and in a room whose relay knows no steps.
    pub fn steps_available(&self) -> bool {
        self.core.steps_available()
    }

    /// Why the room takes no steps now, when it said: the text a step command's refusal gives
    /// ([`StepFailure::text_key`] with it). `None` while steps run, or when no reason was given.
    pub fn steps_off(&self) -> Option<StepsOff> {
        if self.steps_available() { None } else { self.core.steps_off_reason().map(StepsOff::from_wire) }
    }

    /// The blob store large values of a step go through (a [`crate::extras::MemBlobs`] in
    /// tests); none by default, and such a step is then [`StepFailure::TooLarge`].
    pub fn set_blob_store(&mut self, blobs: Arc<dyn BlobStore + Send + Sync>) {
        self.side.blobs = blobs;
    }

    /// The step command that has not run yet (asked for the lock, waiting for another editor's
    /// step, or for the room to drain), if one is.
    pub fn step_waiting(&self) -> Option<&str> {
        self.step.as_ref().filter(|d| d.phase != Phase::Submitted).map(|d| d.id.as_str())
    }

    /// How many step commands wait in the queue behind the one that runs ([`STEP_QUEUE`]).
    pub fn step_queued(&self) -> usize {
        self.queued.len()
    }

    /// This editor's own step from its request until its last answer, including while it waits
    /// for another editor's step (the window's "waiting" text and grace start from it). The phase
    /// is craft-live's ([`machine::Holding`], merge plan step 9). Every way out of it gives one
    /// event ([`LiveEditing::take_step_outcomes`]).
    pub fn holding(&self) -> Option<OwnStep> {
        let d = self.step.as_ref()?;
        let phase = match self.core.holding().map(|h| h.phase) {
            Some(machine::HolderPhase::Asking) => OwnPhase::Asked,
            Some(machine::HolderPhase::Denied { holder }) => OwnPhase::Waiting { holder },
            Some(machine::HolderPhase::Granted | machine::HolderPhase::Draining | machine::HolderPhase::Running) => OwnPhase::Granted,
            Some(machine::HolderPhase::Sent) => OwnPhase::Submitted,
            None => match (d.phase, &d.holder) {
                (Phase::Asked, Some(holder)) => OwnPhase::Waiting { holder: holder.clone() },
                (Phase::Asked, None) => OwnPhase::Asked,
                (Phase::Granted, _) => OwnPhase::Granted,
                (Phase::Submitted, _) => OwnPhase::Submitted,
            },
        };
        Some(OwnStep { command: d.id.clone(), kind: d.kind, slow: d.slow, phase })
    }

    /// Another editor's step pausing this window, if any (craft-live's).
    pub fn step_pause(&self) -> Option<&machine::Pause> {
        self.core.paused()
    }

    /// craft-live's own step phase, for a window that shows it (lane W2).
    pub fn step_holding(&self) -> Option<machine::Holding> {
        self.core.holding()
    }

    /// The step machine's transitions since the last call, oldest first (pauses, resumes, the
    /// own step's asks, grants and ends; a window takes its marks from them).
    pub fn take_step_events(&mut self) -> Vec<machine::StepEvent> {
        self.core.take_step_events()
    }

    /// The page was hidden (`on`) or shown again: a hidden page is not waited for (`standby`).
    pub fn set_standby(&mut self, on: bool) {
        self.core.set_standby(on);
    }

    /// The page is closing: a pause ends at once and no new one starts. Replay what the window
    /// kept, then [`flush`](Self::flush).
    pub fn closing(&mut self) {
        self.core.closing();
    }

    /// Step commands that ran at a pump after their [`LiveEditing::run`] (which gave
    /// [`crate::failure::pending_outcome`]), oldest first, with their results: the window
    /// resumes its queue and finishes each as it would a command's own result. A step that did
    /// not run comes as a [`StepFailure`] instead ([`LiveEditing::take_step_failures`]).
    #[cfg(any(test, feature = "test-util"))]
    pub fn take_step_ran(&mut self) -> Vec<StepRan> {
        let mut out = Vec::new();
        self.outcomes.retain_mut(|(_, o)| match o {
            StepOutcome::Ran(r) => {
                out.push(StepRan {
                    command: std::mem::take(&mut r.command),
                    params: r.params.take(),
                    result: std::mem::replace(&mut r.result, Ok(Value::Null)),
                });
                false
            }
            _ => true,
        });
        out
    }

    /// How this editor's step commands ended since the last call, in order: one `Ran` or
    /// `Failed` per command [`LiveEditing::run`] answered with
    /// [`crate::failure::pending_outcome`] or [`crate::failure::reported_outcome`] (and for each
    /// one refused at once), a `TakenBack` after its `Ran` when the room did not take the op it
    /// had sent, and an `UndoReset` after a `Failed` or `TakenBack` that dropped Undo history
    /// (P-2). The window's one consumer of the outcomes (P-3); the filtered views below are for
    /// tests only.
    pub fn take_step_outcomes(&mut self) -> Vec<StepOutcome> {
        std::mem::take(&mut self.outcomes).into_iter().map(|(_, o)| o).collect()
    }

    /// [`LiveEditing::take_step_outcomes`] with the step clock when each happened
    /// ([`LiveEditing::step_now`]), for the window's latency marks (review m-10).
    pub fn take_step_outcomes_timed(&mut self) -> Vec<(f64, StepOutcome)> {
        std::mem::take(&mut self.outcomes)
    }

    /// Record how a step command ended, now.
    fn outcome(&mut self, o: StepOutcome) {
        let at = self.step_clock();
        self.outcomes.push((at, o));
    }

    /// Commands values waiting for their blob, for the host ([`BlobNotice`], review M-11).
    pub fn take_blob_notices(&mut self) -> Vec<BlobNotice> {
        std::mem::take(&mut self.blob_notices)
    }

    /// Tell the host when values start waiting for a blob, when they have waited
    /// [`BLOB_STUCK_MS`], and when every blob came.
    fn watch_blobs(&mut self) {
        let now = self.step_clock();
        match (self.side.unresolved.is_empty(), self.blob_wait) {
            (true, Some(_)) => {
                self.blob_wait = None;
                self.blob_notices.push(BlobNotice::Resolved);
            }
            (false, None) => {
                self.blob_wait = Some((now, false));
                self.blob_notices.push(BlobNotice::Waiting { keys: self.unresolved_blobs() });
            }
            (false, Some((since, false))) if now - since >= BLOB_STUCK_MS => {
                let keys = self.unresolved_blobs();
                log::error!("live: step values have waited {} s for their blob, the file is not saved: {keys:?}", (now - since) / 1000.0);
                self.blob_wait = Some((since, true));
                self.blob_notices.push(BlobNotice::Stuck { keys, text_key: crate::failure::STEP_BLOB_STUCK });
            }
            _ => {}
        }
    }

    /// The stable id of body block `block` of the session's document, when it is a table: the
    /// id of its block in the shared document, the same on every editor ([`crate::TableId`]).
    /// Call it after [`LiveEditing::flush`] (or a pump): `None` while the document holds tables
    /// the shared copy has not got yet (review M-10).
    pub fn table_id_at(&self, session: &Session, block: usize) -> Option<crate::TableId> {
        if session.document_id() != self.document {
            return None;
        }
        self.map.table_id_at(&session.doc, block)
    }

    /// Steps of this editor that did not happen since the last call, oldest first.
    #[cfg(any(test, feature = "test-util"))]
    pub fn take_step_failures(&mut self) -> Vec<StepFailure> {
        let mut out = Vec::new();
        self.outcomes.retain(|(_, o)| match o {
            StepOutcome::Failed { why, .. } => {
                out.push(*why);
                false
            }
            _ => true,
        });
        out
    }

    /// Step commands that ran and were then taken back (review M-6), oldest first.
    #[cfg(any(test, feature = "test-util"))]
    pub fn take_step_taken_back(&mut self) -> Vec<(String, StepFailure)> {
        let mut out = Vec::new();
        self.outcomes.retain(|(_, o)| match o {
            StepOutcome::TakenBack { command, why, .. } => {
                out.push((command.clone(), *why));
                false
            }
            _ => true,
        });
        out
    }

    /// The document checkpoint `state` holds: the file as opened with the state's own `extras`
    /// over it, the body from `state`. Refused while a blob a value names is not there yet: such
    /// a file would lack it (review G-3).
    #[cfg(feature = "test-util")]
    pub fn document_from_checkpoint(&self, state: &[u8]) -> Result<Document, CheckpointDocError> {
        let live = LiveDoc::from_state(state).map_err(CheckpointDocError::State)?;
        let values = read_all(&live);
        let missing = extras::unresolved(values.iter().map(|(k, v)| (k.as_str(), v)), &*self.side.blobs);
        if !missing.is_empty() {
            return Err(CheckpointDocError::Unresolved(missing));
        }
        let mut doc = crate::step::document_with_extras(&self.base, &live, &*self.side.blobs);
        // The file keeps its own Track Changes over a paused window's `settings` value (C-1).
        keep_tracking_pause(&mut doc, self.tracking_paused);
        Ok(doc.as_file().into_owned())
    }

    /// `extras` keys whose blob this replica has not been able to read yet.
    pub fn unresolved_blobs(&self) -> Vec<String> {
        self.side.unresolved.iter().cloned().collect()
    }

    /// Try again the values whose blob was not there: once any resolves, everything outside the
    /// body is rebuilt from the file and the values, in their order.
    fn retry_blobs(&mut self, session: &mut Session) {
        if self.side.unresolved.is_empty() || session.document_id() != self.document {
            return;
        }
        let Some(live) = self.core.live().doc() else { return };
        let values = read_all(live);
        let still: BTreeSet<String> =
            extras::unresolved(values.iter().filter(|(k, _)| self.side.unresolved.contains(*k)).map(|(k, v)| (k.as_str(), v)), &*self.side.blobs)
                .into_iter()
                .collect();
        if still.len() == self.side.unresolved.len() {
            return;
        }
        let (side, base) = (&mut self.side, &self.base);
        if let Err(e) = session.apply_remote(|d| side.rebuild(d, base, live)) {
            log::warn!("live: the values whose blob came were not applied: {e}");
        }
    }

    /// An Undo or Redo craft-live took went through (it rebuilt the session), or it kept it.
    fn settle_history(&mut self) {
        let mut h = hist(&self.side.history);
        if h.hist.in_flight() {
            let done = self.side.resynced;
            h.hist.settle(done);
        }
    }

    /// The step clock now, in milliseconds (the time of the step events and outcomes).
    pub fn step_now(&self) -> f64 {
        self.step_clock()
    }

    /// The step clock, in milliseconds: the host's ([`LiveEditing::set_clock`]); else the time
    /// since the link started (native) or the page's clock (browser, `Date.now()`; review M-8).
    fn step_clock(&self) -> f64 {
        if let Some(t) = self.now() {
            return t;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.started.elapsed().as_secs_f64() * 1000.0
        }
        #[cfg(target_arch = "wasm32")]
        {
            js_sys::Date::now()
        }
    }

    /// The largest op the room orders in one piece (its step cap, or design 12's 4 MiB when it
    /// did not say).
    fn step_max(&self) -> usize {
        match self.core.step_max_bytes() {
            0 => MAX_STEP_BYTES,
            n => n,
        }
    }

    /// `params` of a mouse gesture kept to the table, paragraph or picture it hit
    /// ([`crate::gesture`]), so a wait for the step lock cannot move what it hits. The window
    /// calls it when it keeps a gesture for later; [`LiveEditing::run`] does for the rest.
    pub fn anchor_gesture(&mut self, session: &mut Session, id: &str, params: &Value) -> Value {
        if !crate::gesture::is_gesture(id) || params.get(crate::gesture::KEY).is_some() {
            return params.clone();
        }
        // The map names tables by the shared copy: share what was typed first (nothing else is
        // running, or the step's own flush does it at its turn).
        if self.step.is_none() && self.queued.is_empty() {
            self.flush(session);
        }
        crate::gesture::attach(session, &self.map, id, params)
    }

    /// Record how a step command ended without running, for the host (the window shows and
    /// translates it, lane W2): the only report, no notice of its own (review G-7).
    fn report(&mut self, command: &str, params: &Value, why: StepFailure) -> CmdError {
        log::info!("live: {command} did not happen as a step: {}", why.code());
        self.outcome(StepOutcome::Failed { command: command.to_owned(), params: params.clone(), why });
        CmdError::Disabled(why.code().to_owned())
    }

    /// Every queued step command ends with `why`.
    fn drop_queued(&mut self, why: StepFailure) {
        while let Some((id, params, _)) = self.queued.pop_front() {
            let _ = self.report(&id, &params, why);
        }
    }

    /// Run `id` as a step (see [`LiveEditing::run`]): asked for now when no step is open, else
    /// queued behind it ([`STEP_QUEUE`]). The command's result when it ran in this call;
    /// [`crate::failure::reported_outcome`] when it ended in this call with a failure, which is
    /// its outcome and shown from there once (review Q-4); else [`pending_outcome`] and an
    /// outcome later ([`LiveEditing::take_step_outcomes`]).
    fn start_step(&mut self, session: &mut Session, id: &str, params: &Value, class: Class) -> Result<Value, CmdError> {
        if self.step.is_some() || !self.queued.is_empty() {
            if self.queued.len() >= STEP_QUEUE {
                let _ = self.report(id, params, StepFailure::Retry);
                return Ok(crate::failure::reported_outcome());
            }
            self.queued.push_back((id.to_owned(), params.clone(), class));
            return Ok(pending_outcome());
        }
        let outcomes = self.outcomes.len();
        self.begin(id, params, class, true);
        let ran = self.advance(session);
        if let Some(d) = self.step.as_mut() {
            d.sync = false;
        }
        let reported = self
            .outcomes
            .get(outcomes..)
            .is_some_and(|new| new.iter().any(|(_, o)| matches!(o, StepOutcome::Failed { command, .. } if command == id)));
        match ran {
            Some(Err(_)) if reported => Ok(crate::failure::reported_outcome()),
            Some(result) => result,
            None if reported => Ok(crate::failure::reported_outcome()),
            None => Ok(pending_outcome()),
        }
    }

    /// Ask the room for the step lock for `id` (craft-live answers at later pumps).
    fn begin(&mut self, id: &str, params: &Value, class: Class, sync: bool) {
        let undo = matches!(id, "edit.undo" | "edit.redo");
        let kind = if undo { hist(&self.side.history).hist.next(id == "edit.redo").map_or("document", |r| r.kind) } else { kind_of(id) };
        // A command that may run long, or bring new bytes to upload under the grant, asks for the
        // long lease: a step is sent only well inside its lease (craft-live's fence margin plus a
        // round trip), so a long command on the short one would end unsent.
        let slow = class == Class::StepSlow || may_upload(id);
        self.core.step_request(kind, slow);
        self.step = Some(Driving { id: id.to_owned(), params: params.clone(), class, kind, slow, phase: Phase::Asked, holder: None, sync });
    }

    /// Drive the steps as far as the room's answers go (craft-live's [`machine::LockAnswer`]):
    /// run the command once the room drained, end the step at its terminal word (ordered, failed,
    /// unchanged, or a send that failed), then ask for the next queued command. The give-up, the
    /// lease, the fence margin and the wait for the room's order are craft-live's (merge plan
    /// step 5). The result of the command whose `run` is on the stack, when it ran in this call;
    /// the others' go to the outcomes.
    fn advance(&mut self, session: &mut Session) -> Option<Result<Value, CmdError>> {
        let mut ran = None;
        loop {
            if self.step.is_none() {
                if self.next_queued(session) {
                    continue;
                }
                break;
            }
            let phase = self.step.as_ref().map_or(Phase::Asked, |d| d.phase);
            if phase != Phase::Submitted && !self.steps_available() && self.core.live().step_caps().is_some() {
                // Steps went off while it waited: the request is dropped, and the host is told.
                self.release_step();
                self.end_step(Some(StepFailure::Unavailable));
                continue;
            }
            let Some(answer) = self.core.step_poll() else { break };
            match answer {
                machine::LockAnswer::Busy { holder } => {
                    log::info!("live: a step waits for {holder}'s");
                    if let Some(d) = self.step.as_mut() {
                        d.holder = Some(holder);
                    }
                }
                machine::LockAnswer::Granted { .. } => {
                    if let Some(d) = self.step.as_mut() {
                        (d.phase, d.holder) = (Phase::Granted, None);
                    }
                }
                machine::LockAnswer::Drained { .. } => {
                    let Some(d) = self.step.as_ref() else { break };
                    let (id, params, sync) = (d.id.clone(), d.params.clone(), d.sync);
                    let before = self.outcomes.len();
                    let result = self.run_step(session);
                    if sync {
                        ran = Some(result);
                    } else if self.outcomes.len() == before {
                        self.outcome(StepOutcome::Ran(StepRan { command: id, params, result }));
                    } else if let Err(e) = result {
                        // A failure it recorded is that command's event, not a result too
                        // (review P-5: counted, not matched by command id).
                        log::debug!("live: {e}");
                    }
                }
                machine::LockAnswer::Ordered { .. } => {
                    // Its `Ran` was given when it was sent.
                    if phase == Phase::Submitted {
                        self.step = None;
                    }
                }
                machine::LockAnswer::Failed(why) if phase == Phase::Submitted => {
                    // It ran and its op went out, then the room did not take it: craft-live took
                    // the replica back to the room's state, and its undo history with it (or, with
                    // no answer at all, gave the replica up for a resync from the room).
                    if let Some(d) = self.step.take() {
                        log::warn!("live: the room did not take {} after it ran: {}", d.id, why.code());
                        self.outcome(StepOutcome::TakenBack { command: d.id, params: d.params, why: failure_of(why) });
                        if why != machine::StepFailure::Unsettled {
                            self.outcome(StepOutcome::UndoReset { text_key: crate::failure::STEP_UNDO_RESET });
                        }
                    }
                }
                machine::LockAnswer::Failed(why) => {
                    // Before the op went out: nothing was sent.
                    self.end_step(Some(failure_of(why)));
                }
            }
        }
        ran
    }

    /// No step is open: start the oldest queued command, if any (false when none is left).
    fn next_queued(&mut self, session: &mut Session) -> bool {
        if !self.steps_available() {
            self.drop_queued(StepFailure::Unavailable);
            return false;
        }
        let Some((id, params, class)) = self.queued.pop_front() else { return false };
        // Undo and Redo are a step only while the edit they take back is one.
        let class = if matches!(id.as_str(), "edit.undo" | "edit.redo") { self.class(&id) } else { class };
        if !class.is_step() {
            // Not a step any more: it runs as `run` runs it, and its result is its one event.
            let result = self.run(session, &id, &params);
            self.outcome(StepOutcome::Ran(StepRan { command: id, params, result }));
        } else if self.allows(&id) {
            self.begin(&id, &params, class, false);
        } else {
            // Refused at its turn (read-only, the link down): its failure is its one event,
            // with no notice of W1's own (review P-6, G-7).
            let why = if self.editable() {
                StepFailure::Unavailable
            } else if !self.core.live().connected() {
                // Design 4.1's offline text, as craft-live's own `Offline` (review m-4).
                StepFailure::Offline
            } else {
                StepFailure::LinkLost
            };
            let _ = self.report(&id, &params, why);
        }
        true
    }

    /// The step is over; the failure, if any, is its outcome. craft-live has given the lock back
    /// already (or is told to by the caller).
    fn end_step(&mut self, why: Option<StepFailure>) {
        if let Some(d) = self.step.take()
            && let Some(why) = why
        {
            let _ = self.report(&d.id, &d.params, why);
        }
    }

    /// The room drained: what was typed before is shared on its own (the step is an undo step
    /// alone), the command runs once, and its change goes to craft-live as the step's one op
    /// (`step_flush`, merge plan step 3). Undo and Redo of a step go through `step_undo`.
    fn run_step(&mut self, session: &mut Session) -> Result<Value, CmdError> {
        let Some(d) = self.step.as_ref() else { return Ok(Value::Null) };
        let (id, params, class, kind) = (d.id.clone(), d.params.clone(), d.class, d.kind);
        self.flush(session);
        let max = self.step_max();
        let undo = matches!(id.as_str(), "edit.undo" | "edit.redo") && class == Class::Step;
        let (result, outcome) = if undo {
            self.step_history(session, id == "edit.redo", max)
        } else {
            self.side.resynced = false;
            self.refused = false;
            // A gesture runs where its target is now; one whose target is gone does nothing.
            let Some(params) = crate::gesture::resolve(session, &self.map, &params) else {
                self.release_step();
                self.end_step(Some(StepFailure::TargetGone));
                return Err(CmdError::Disabled(StepFailure::TargetGone.code().to_owned()));
            };
            lock_probe(&self.side.probe).armed = true;
            // The guard clears the flag when the command ends, even by a panic (W4d N-1).
            let r = LiveStepGuard::on(session).run(&id, &params);
            // The values (and their uploads) before the send, so craft-live's fence check sees
            // the time they took (review m-2). From the first edit's `before` and the batch's
            // command, as `local` has them; none when the command made no edit (review R2-3).
            let seen = lock_probe(&self.side.probe).take();
            let values = seen.map(|(before, command)| {
                let v = step_values(&before, &session.doc, &command, &self.map.file_media, &*self.side.blobs, max);
                (command, v)
            });
            self.side.run = Some(StepRun { kind, max, failure: None, record: None, values });
            let sent = self.core.step_flush(
                &mut App {
                    session,
                    map: &mut self.map,
                    pending: &mut self.pending,
                    unmerged: &mut self.unmerged,
                    refused: &mut self.refused,
                    base: &self.base,
                    steps: &mut self.side,
                },
                machine::StepUndo::Edit,
            );
            let run = self.side.run.take();
            self.settle_history();
            self.keep_when_full();
            let (record, failure) = run.map_or((None, None), |r| (r.record, r.failure));
            (r, self.settle_send(sent, record, failure, None))
        };
        match outcome {
            Ok(true) => {
                if let Some(d) = self.step.as_mut() {
                    d.phase = Phase::Submitted;
                }
                result
            }
            // Nothing changed: craft-live gave the lock back at once.
            Ok(false) => {
                self.step = None;
                result
            }
            Err((why, reset)) => {
                self.end_step(Some(why));
                if reset {
                    self.outcome(StepOutcome::UndoReset { text_key: crate::failure::STEP_UNDO_RESET });
                }
                Err(CmdError::Disabled(why.code().to_owned()))
            }
        }
    }

    /// What a step's send means for the step history and the driver (merge plan steps 3 and 6):
    /// `Ok(true)` sent, or its outcome is the room's to settle (an unknown send is already in the
    /// undo history with `undo_steps`, as a sent one is: review n-1); `Ok(false)` unchanged;
    /// `Err((why, reset))` not taken, `reset` when the replica was taken back to the room's state
    /// and its undo history went with it. `record` is a new step's, `undone` an Undo's or Redo's
    /// direction and the values it wrote.
    fn settle_send(
        &mut self,
        sent: Result<machine::StepSent, machine::SendError>,
        record: Option<StepRecord>,
        failure: Option<StepFailure>,
        undone: Option<(bool, Vec<Write>)>,
    ) -> Result<bool, (StepFailure, bool)> {
        let undo_steps = match sent {
            Ok(machine::StepSent::Unchanged) => return Ok(false),
            Ok(machine::StepSent::Sent { undo_steps }) => undo_steps,
            Err(machine::SendError::Unknown { why, undo_steps }) => {
                log::warn!("live: a step went out as the link failed ({}); the room settles it", why.code());
                undo_steps
            }
            Err(machine::SendError::NotSent(why)) => return Err((failure.unwrap_or_else(|| failure_of(why)), false)),
            Err(machine::SendError::Refused(why)) => return Err((failure.unwrap_or_else(|| failure_of(why)), true)),
        };
        let mut h = hist(&self.side.history);
        match (record, undone) {
            (Some(mut record), _) => {
                record.steps = undo_steps;
                h.hist.pushed(Some(record));
            }
            (None, Some((redo, writes))) => h.hist.moved(redo, &writes),
            (None, None) => {}
        }
        Ok(true)
    }

    /// Undo (or Redo) the newest step, under the grant: its `extras` back to the values before
    /// it and its body through the replica's own undo of exactly the history's top entry
    /// (craft-live's `step_undo`, merge plan step 6), as the step's one op. Checked first, so
    /// neither half goes alone: refused when someone else wrote one of its keys since, or when
    /// the body's undo would take their text. A step that changed only `extras` has no entry in
    /// craft-live's history: its values go back as an untracked step.
    #[allow(clippy::type_complexity)]
    fn step_history(&mut self, session: &mut Session, redo: bool, max: usize) -> (Result<Value, CmdError>, Result<bool, (StepFailure, bool)>) {
        let refused = |why: StepFailure| (Err(CmdError::Disabled(why.code().to_owned())), Err((why, false)));
        let Some(record) = hist(&self.side.history).hist.next(redo).cloned() else {
            // Nothing to undo any more: the lock goes back.
            self.release_step();
            return (Ok(Value::Null), Ok(false));
        };
        let checked = match self.core.live().doc() {
            None => Err(StepFailure::ReplicaBroken),
            Some(live) => {
                let opts = Opts { blobs: &*self.side.blobs, inline_max: INLINE_MAX, carried: None };
                record.undo(live, &self.base, opts).map_err(|kind| StepFailure::UndoConflict { kind }).and_then(|writes| {
                    // W4b begin
                    let (base, blobs) = (&self.base, &*self.side.blobs);
                    let now = || crate::step::document_with_extras(base, live, blobs);
                    if record.leaves_dangling_list(&writes, &now) { Err(StepFailure::UndoConflict { kind: record.kind }) } else { Ok(writes) }
                    // W4b end.
                })
            }
        };
        let checked = checked.and_then(|mut writes| {
            let n = record.steps.max(1);
            let live = self.core.live();
            if record.body && if redo { live.redo_takes_others_text(n) } else { live.undo_takes_others_text(n) } {
                return Err(StepFailure::UndoConflict { kind: record.kind });
            }
            fit_values(&mut writes, max, &*self.side.blobs).map(|()| writes)
        });
        let writes = match checked {
            Ok(w) => w,
            Err(why) => {
                // Nothing was made: the lock goes back.
                self.release_step();
                return refused(why);
            }
        };
        let values = writes.clone();
        let extra = move |live: &mut LiveDoc| -> Result<Vec<Vec<u8>>, LiveError> {
            if values.is_empty() { Ok(Vec::new()) } else { set_extras(live, &values).map(|u| vec![u]) }
        };
        self.side.resynced = false;
        let mut app = App {
            session,
            map: &mut self.map,
            pending: &mut self.pending,
            unmerged: &mut self.unmerged,
            refused: &mut self.refused,
            base: &self.base,
            steps: &mut self.side,
        };
        let sent = if record.body && record.steps > 0 {
            self.core.step_undo(&mut app, redo, extra)
        } else {
            self.core.step_with(&mut app, machine::StepUndo::Untracked, extra)
        };
        self.settle_history();
        let outcome = self.settle_send(sent, None, None, Some((redo, writes)));
        if matches!(outcome, Ok(true)) && !record.touched.is_empty() {
            // The record is on the other stack now: its paragraphs as they are after this Undo.
            if let Some(live) = self.core.live().doc() {
                let now = StepRecord::fingerprints(live, record.touched.iter().map(|(id, _, _)| *id));
                hist(&self.side.history).hist.retouch(!redo, now);
            }
        }
        match outcome {
            Ok(true) => (Ok(json!({"step": "undone"})), outcome),
            Ok(false) => (Ok(Value::Null), outcome),
            Err((why, _)) => (Err(CmdError::Disabled(why.code().to_owned())), outcome),
        }
    }

    /// Whether this editor's step history has anything to Undo (or Redo, `redo`), for tests.
    #[cfg(any(test, feature = "test-util"))]
    pub fn step_history_can(&self, redo: bool) -> bool {
        hist(&self.side.history).hist.can(redo)
    }

    /// The step the next Undo (or Redo, `redo`) would take back, if it is one, for tests.
    #[cfg(any(test, feature = "test-util"))]
    pub fn step_history_next(&self, redo: bool) -> Option<StepRecord> {
        hist(&self.side.history).hist.next(redo).cloned()
    }

    /// Give the step lock back and drop any answer craft-live still holds for it, so the next
    /// step never reads a stale `Granted` or `Drained` (review m-5).
    fn release_step(&mut self) {
        self.core.step_release(None);
        while self.core.step_poll().is_some() {}
    }

    /// Whether the newest save announced holds every local edit this replica made: each one
    /// the relay ordered is at or before the save's sequence, none is waiting to be ordered or
    /// sent again, and none was kept back from the room. False means the document has edits
    /// only this window holds, which reopening the file would lose.
    pub fn edits_saved(&self) -> bool {
        self.core.edits_saved()
    }

    /// Lines for the user since the last call, in plain English (untranslated). A window that
    /// translates takes [`LiveEditing::take_live_notices`] instead.
    pub fn take_notices(&mut self) -> Vec<String> {
        let mut lines = self.core.take_notices();
        lines.extend(self.pastes.drain(..).map(|p| p.english()));
        lines
    }

    /// Lines for the user since the last call, for a window that translates them: each is a
    /// key, except a paste's, which comes as its parts ([`PasteNotice`]).
    pub fn take_live_notices(&mut self) -> Vec<LiveNotice> {
        let mut lines: Vec<LiveNotice> = self.core.take_notices().into_iter().map(LiveNotice::Text).collect();
        lines.extend(self.pastes.drain(..).map(LiveNotice::Paste));
        lines
    }

    /// Whether the link is live but no document service has been in the room for 15 s (it never
    /// joined, or it left): nothing saves this window's edits, so the window keeps them itself.
    /// Clears as soon as the service is in the room again.
    pub fn saver_missing(&self) -> bool {
        self.core.saver_missing()
    }

    /// Whether a join since the last call found the room had lost its history (the relay
    /// restarted with nothing to replay). The saver, holding a settled document, checkpoints
    /// it at once, so the room and every editor that waits for it have a snapshot again.
    pub fn take_history_lost(&mut self) -> bool {
        self.core.take_history_lost()
    }

    /// Checkpoint outcomes since the last call, for the saver.
    pub fn take_save_events(&mut self) -> Vec<SaveEvent> {
        self.core.take_save_events()
    }

    /// The file to write from a checkpoint's `state` (the saver): the file as opened with the
    /// checkpoint's `extras` over it and its body (so a key a later step wrote first is not in
    /// it, review M-1), with Track Changes as the file had it, which live editing pauses.
    pub fn saved_document(&self, session: &Session, state: &[u8]) -> Result<Document, LiveError> {
        let live = LiveDoc::from_state(state)?;
        let mut doc = crate::step::document_with_extras(&self.base, &live, &*self.side.blobs);
        // A step's `settings` value carries the paused window's Track Changes off: the file
        // keeps its own (C-1); `as_file` writes it on again.
        keep_tracking_pause(&mut doc, session.doc.settings.track_changes_paused);
        Ok(doc.as_file().into_owned())
    }

    /// Checkpoint the shared document (the saver only): returns the state snapshotted. See
    /// the [module documentation](self) and `Live::checkpoint`.
    ///
    /// Refused while a value names a blob this replica could not read yet (review G-3): a file
    /// written then would lack it. Try again once [`LiveEditing::unresolved_blobs`] is empty.
    pub fn checkpoint(&mut self) -> craft_collab::Result<Vec<u8>> {
        if !self.side.unresolved.is_empty() {
            return Err(craft_collab::Error::Hub(format!("{} step values wait for their blob", self.side.unresolved.len())));
        }
        self.core.checkpoint()
    }

    /// Announce a saved file (the saver only): `seq` the checkpoint's sequence, `etag` the
    /// file's new ETag. Every editor's status shows it.
    pub fn announce_saved(&mut self, seq: u64, etag: &str) -> craft_collab::Result<()> {
        self.core.announce_saved(seq, etag)
    }

    /// The newest save announced: its sequence and the file's ETag.
    pub fn saved(&self) -> Option<(u64, &str)> {
        self.core.saved()
    }

    /// Announce that the service leaves the room (the saver only): the newest save again, marked
    /// `closed`. The relay keeps it after the service has left, so an editor that rejoins the
    /// room later learns that nothing saves it any more.
    pub fn announce_closed(&mut self, seq: u64, etag: &str) -> craft_collab::Result<()> {
        self.core.announce_closed(seq, etag)
    }

    /// End the link from outside (the host learned the session is over: another room, less
    /// access): [`LiveStatus::Broken`] with `reason`, at once and for good. Every edit the room
    /// has not confirmed is kept for a copy first ([`LiveEditing::take_unmerged`]): the room is
    /// being left, so what was sent to it may never be ordered.
    pub fn end(&mut self, reason: &str) {
        if self.step.as_ref().is_some_and(|d| d.phase != Phase::Submitted) {
            // A step that has not run is dropped with the link: the host is told.
            self.release_step();
            self.end_step(Some(StepFailure::LinkLost));
        }
        self.drop_queued(StepFailure::LinkLost);
        self.keep_unconfirmed();
        self.core.end(reason);
    }

    /// Keep a copy of the replica when it holds edits the room has not confirmed, unless the
    /// link already broke (craft-live handed those over at the break) or only reads.
    fn keep_unconfirmed(&mut self) {
        if matches!(self.core.status(), LiveStatus::Broken(_) | LiveStatus::ReadOnly) || self.core.live().unconfirmed_edits() == 0 {
            return;
        }
        if let Some(doc) = self.core.live().doc() {
            self.unmerged.push(doc.state());
        }
    }

    /// The uid whose `saved` markers count, [`SERVICE_UID`] unless the relay names another.
    pub fn set_service_uid(&mut self, uid: impl Into<String>) {
        self.core.set_service_uid(uid);
    }

    /// The clock the caret limit runs on, in milliseconds. Native builds have one; a browser
    /// host passes the page's.
    /// The drift check's time cadence runs on it too ([`VERIFY_EVERY_MS`]).
    pub fn set_clock(&mut self, clock: Box<dyn FnMut() -> f64 + Send>) {
        let shared: SharedClock = Arc::new(std::sync::Mutex::new(clock));
        let core = Arc::clone(&shared);
        self.core.set_clock(Box::new(move || (core.lock().unwrap_or_else(std::sync::PoisonError::into_inner))()));
        self.clock = Some(shared);
        (self.verified_at, self.quiet_since) = (None, None);
    }

    /// The link, for reading its state.
    pub fn live(&self) -> &Live<Tap<H>> {
        self.core.live()
    }

    /// The host's hub.
    pub fn hub(&self) -> &H {
        self.core.hub()
    }

    /// The host's hub, to steer its transport (a fresh ticket, for one).
    pub fn hub_mut(&mut self) -> &mut H {
        self.core.hub_mut()
    }

    /// The shared session underneath, for code that drives any Craft app's session (the
    /// document service's worker loop).
    pub fn core(&self) -> &craft_live::LiveEditing<H, Word> {
        &self.core
    }

    /// The shared session underneath, to act on it (checkpoint, announce, steer the hub).
    pub fn core_mut(&mut self) -> &mut craft_live::LiveEditing<H, Word> {
        &mut self.core
    }

    /// Stop editing live: the session keeps the document and takes back its own undo. Returns
    /// the copies of local edits the room does not have ([`LiveEditing::take_unmerged`]),
    /// including every edit it has not confirmed yet: the room is being left, so what was sent
    /// to it may never be ordered. A link that already broke handed its edits over at the break.
    #[must_use = "the copies hold edits the other editors never got"]
    pub fn stop(mut self, session: &mut Session) -> Vec<crate::UnmergedCopy> {
        if session.document_id() == self.document {
            self.flush(session);
        }
        self.keep_unconfirmed();
        session.set_observer(None);
        session.live_undo_hook(None);
        if session.document_id() == self.document {
            session.doc.set_media_keyer(None);
            // The file's Track Changes, paused while live, is on again.
            if self.tracking_paused {
                session.doc.settings.track_changes = true;
                session.doc.settings.track_changes_paused = false;
            }
        }
        self.take_unmerged()
    }

    fn refusal_for(&self, id: &str) -> String {
        if self.tracked_only {
            TRACKED_ONLY.to_owned()
        } else if self.editable() {
            command_text(id).to_owned()
        } else {
            self.core.not_editable()
        }
    }
}

/// The plain-English reason a refused edit gives the user.
fn refusal_text(e: &MapError) -> &'static str {
    match e {
        MapError::NoSpace { .. } => CONNECTING,
        // A paste is kept to what is shared before it runs; one still refused is refused whole,
        // and says what stopped it: the selection it replaces, or where the caret is.
        MapError::NotShareable { command, reason } if command.starts_with("edit.paste") => match reason {
            Refusal::InlineObject => {
                "The selection has a picture or other object, which can't be removed while others are editing, so nothing was pasted."
            }
            Refusal::OutsideBody("parts") => {
                "Headers, footers, notes and text boxes can't be changed while others are editing, so nothing was pasted."
            }
            Refusal::OutsideBody("comments") => "Comments are off during live editing, so nothing was pasted.",
            Refusal::OutsideBody("revisions") => "Tracked changes are off during live editing, so nothing was pasted.",
            Refusal::OutsideBody(_) => PASTE_REFUSED,
        },
        MapError::NotShareable { command, reason: Refusal::InlineObject } if command.starts_with("edit.replace") => REPLACE_REFUSED,
        MapError::NotShareable { command, reason: Refusal::InlineObject } if command == "edit.cut" => {
            "Pictures and other objects can't be cut while others are editing."
        }
        MapError::NotShareable { command, reason: Refusal::InlineObject } => {
            if is_image(command) {
                "Images can't be added while others are editing."
            } else {
                "This edit touches a link or bookmark and can't be shared."
            }
        }
        MapError::NotShareable { reason: Refusal::OutsideBody(part), .. } => match *part {
            "last_section" => "Page setup is locked during live editing.",
            "styles" => "Styles can't be changed while others are editing.",
            "numbering" => "Bullets and numbering are locked during live editing.",
            "comments" | "revisions" => "Comments and tracked changes are off during live editing.",
            "media" => "Images can't be added while others are editing.",
            "settings" => "Document settings are locked during live editing.",
            "parts" => "Headers and footers are locked during live editing.",
            _ => "This change can't be shared while others are editing.",
        },
        MapError::Step { .. } => STEP_FAILED,
        MapError::Live(_) => PARTIAL,
    }
}

/// The plain-English reason a command is not offered while live.
pub(crate) fn command_text(id: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| id.contains(w));
    if is_image(id) {
        "Images can't be added while others are editing."
    } else if id.starts_with("layout.") || has(&["section", "margin", "orientation", "pageSetup"]) {
        "Page setup is locked during live editing."
    } else if has(&["bookmark", "link", "field", "crossRef"]) {
        "This edit touches a link or bookmark and can't be shared."
    } else if id.starts_with("table.") {
        "Tables can't be changed while others are editing."
    } else if id.starts_with("list.") || has(&["bullet", "numbering"]) {
        "Bullets and numbering are locked during live editing."
    } else if id.starts_with("review.") || has(&["comment"]) {
        "Comments and tracked changes are off during live editing."
    } else if id.starts_with("edit.paste") {
        // Paste and Keep Text Only are shared; the Clipboard pane and Paste Formatting are not.
        "This paste option is off during live editing. Use Paste or Keep Text Only."
    } else {
        "This command isn't available while others are editing."
    }
}

fn is_image(id: &str) -> bool {
    ["picture", "image", "shape", "chart", "media"].iter().any(|w| id.contains(w))
}

/// The text of body paragraph `pid`.
fn para_text(doc: &Document, pid: u64) -> Option<String> {
    doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.pid == pid).map(|p| p.text.clone())
}

/// Where char `at` of `old` is in `new`, taking the edit as what lies outside their common
/// prefix and suffix: before it stays, after it shifts, inside it goes to its start.
fn follow(old: &str, new: &str, at: usize) -> usize {
    let prefix = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).count();
    let (old_len, new_len) = (old.chars().count(), new.chars().count());
    let room = old_len.min(new_len).saturating_sub(prefix);
    let suffix = old.chars().rev().zip(new.chars().rev()).take(room).take_while(|(a, b)| a == b).count();
    if at <= prefix {
        at
    } else if at >= old_len.saturating_sub(suffix) {
        (at + new_len).saturating_sub(old_len)
    } else {
        prefix
    }
}

/// The document a checkpoint's state holds, with everything that is not shared (styles,
/// settings…) taken from `base` (the session's document). For the saver, which writes the file
/// from this once the checkpoint is acknowledged.
///
/// It is [`crate::step::document_with_extras`] over the state's own `extras` root (the steps
/// the checkpoint holds, never a later one). A value that names a blob is left as `base` has it
/// here: a link's saver uses [`LiveEditing::saved_document`], which reads blobs.
pub fn document_from_state(base: &Document, state: &[u8]) -> Result<Document, LiveError> {
    let live = LiveDoc::from_state(state)?;
    Ok(crate::step::document_with_extras(base, &live, &NoBlobs))
}

/// Why [`LiveEditing::document_from_checkpoint`] gave no document.
#[cfg(feature = "test-util")]
#[derive(Debug, thiserror::Error)]
pub enum CheckpointDocError {
    #[error("the checkpoint did not read: {0}")]
    State(LiveError),
    /// Values name blobs the store has not given back yet: no file may be written now.
    #[error("step values wait for their blob: {0:?}")]
    Unresolved(Vec<String>),
}

/// Replace `doc`'s body with the one `live` holds.
pub(crate) fn fill_body(doc: &mut Document, live: &LiveDoc) {
    doc.body.clear();
    let mut map = LiveMap::new(doc, 0);
    let all: Vec<BlockChange> = live.order().into_iter().enumerate().map(|(at, id)| BlockChange::Inserted { at, id }).collect();
    map.apply_changes(doc, live, &all);
    doc.ensure_nonempty();
}

/// Tells a session that a live step runs its command now ([`Session::set_live_step`]) for as
/// long as it lives, and clears that when it is dropped, so a panic inside the command cannot
/// leave the flag set. It dereferences to the session.
pub struct LiveStepGuard<'a>(&'a mut Session);

impl<'a> LiveStepGuard<'a> {
    /// Set the flag on `session` until the guard is dropped.
    pub fn on(session: &'a mut Session) -> Self {
        session.set_live_step(true);
        Self(session)
    }
}

impl std::ops::Deref for LiveStepGuard<'_> {
    type Target = Session;
    fn deref(&self) -> &Session {
        self.0
    }
}

impl std::ops::DerefMut for LiveStepGuard<'_> {
    fn deref_mut(&mut self) -> &mut Session {
        self.0
    }
}

impl Drop for LiveStepGuard<'_> {
    fn drop(&mut self) {
        self.0.set_live_step(false);
    }
}
