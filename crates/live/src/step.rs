//! A step's change: the generic before/after difference of the whole document, as body ops and
//! `extras` writes, and what the step driver ([`crate::LiveEditing::run`]) needs around it.
//!
//! The holder runs the command once on the whole document; [`LiveMap::step_updates_with`] turns
//! the document before and after it into what one fenced op carries: the body's ops (every body
//! change is allowed under the step: objects travel in the paragraph's `"o"` attribute, tables as
//! opaque blocks) and the `extras` writes for everything outside the body ([`crate::extras`]).
//! [`check_step`] replaces the safety net [`check_shareable`](crate::local) under the step fence.
//!
//! # Interfaces from other lanes
//!
//! The `extras` root is collab-craft's (lane R1), the step lock, the drain and the fenced submit
//! are the relay's and craft-live's (R2, R3), the blob store a shared collab-craft lane's. None
//! is in the collab-craft revision this crate builds against, so what this crate needs from them
//! is three small traits, each with an in-memory stand-in for the tests:
//!
//! | Trait | Stand-in | Becomes |
//! |---|---|---|
//! | [`ExtrasReplica`] | [`MemExtras`] | `impl ExtrasReplica for LiveDoc` forwarding to R1's `set_extras`, `extra`, `extras_keys`; `receive` is R1's `BlockChange::Extra` |
//! | [`StepLock`] | [`MemStepRoom`] | R3's holder machine (`doc/step` lock, drain, one fenced submit) |
//! | [`BlobStore`](crate::extras::BlobStore) | [`MemBlobs`](crate::extras::MemBlobs) | the live blob store |
//!
//! # Undo
//!
//! A step is one undo step of its own: the driver shares what was typed before it on its own
//! and the step's change right after the command, so no typing joins it. Its body part is undone
//! by the replica's own undo (craft-live), its `extras` part by [`StepRecord::undo`]: `extras`
//! stay out of the replica's undo manager, as a missing key there would read as "the file's
//! value", not as the value before the step. [`StepHistory`] keeps which of this editor's edits
//! were steps, in step with craft-live's own undo stack (see `LiveEditing`'s undo hook).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use craft_collab::{LiveDoc, LiveError};
use serde_json::Value;
use wordcraft_doc::{Document, InlineObject};

use crate::extras::{self, BlobStore, Opts, Write};
use crate::failure::StepFailure;
use crate::local::same_body;
use crate::{LiveMap, LocalEdit, MapError};

/// The `extras` root of a replica (collab-craft R1, design 2.6): a map from a key to a JSON
/// value as text, the last writer wins. A tombstone is the value `null`.
pub trait ExtrasReplica {
    /// Write `entries` (key, JSON text) as one local transaction, outside the replica's undo
    /// manager (Undo of a step writes its values back itself, [`StepRecord::undo`]). Returns the
    /// update to send.
    fn set_extras(&mut self, entries: &[(String, Option<String>)]) -> Result<Vec<u8>, LiveError>;
    /// The JSON text of `key`, if the replica has it.
    fn extra(&self, key: &str) -> Option<String>;
    /// Every key the replica has.
    fn extras_keys(&self) -> Vec<String>;
    /// Take another editor's update; the keys it wrote. With R1 this is part of the replica's
    /// `apply` (`BlockChange::Extra { key }`).
    fn receive(&mut self, update: &[u8]) -> Result<Vec<String>, LiveError>;
}

/// The writes as the replica keeps them: JSON text, a tombstone as `null`.
pub fn as_entries(writes: &[Write]) -> Vec<(String, Option<String>)> {
    writes.iter().map(|(k, v)| (k.clone(), Some(v.to_string()))).collect()
}

/// Every value an [`ExtrasReplica`] holds, read back.
pub fn read_all(replica: &(impl ExtrasReplica + ?Sized)) -> BTreeMap<String, Value> {
    let raw: Vec<(String, String)> = replica.extras_keys().into_iter().filter_map(|k| Some((k.clone(), replica.extra(&k)?))).collect();
    extras::parse_all(raw.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// An in-memory [`ExtrasReplica`] that stands in for the R1 root in tests: an update is the
/// written entries as JSON.
#[derive(Clone, Debug, Default)]
pub struct MemExtras {
    values: BTreeMap<String, String>,
}

impl ExtrasReplica for MemExtras {
    fn set_extras(&mut self, entries: &[(String, Option<String>)]) -> Result<Vec<u8>, LiveError> {
        let update = serde_json::to_vec(entries).map_err(|_| LiveError::Decode)?;
        self.receive(&update)?;
        Ok(update)
    }
    fn extra(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }
    fn extras_keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }
    fn receive(&mut self, update: &[u8]) -> Result<Vec<String>, LiveError> {
        let entries: Vec<(String, Option<String>)> = serde_json::from_slice(update).map_err(|_| LiveError::Decode)?;
        let mut keys = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            match v {
                Some(v) => self.values.insert(k.clone(), v),
                None => self.values.remove(&k),
            };
            keys.push(k);
        }
        Ok(keys)
    }
}

/// Why the lock was not granted now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockAnswer {
    /// Another editor's step runs: ask again once it is done (design 3, row 4).
    Busy { holder: String },
    /// The step cannot run now.
    Failed(StepFailure),
}

/// The room's step lock and fenced submit, as the driver uses it (collab-craft R3 over the R2
/// relay rules). Synchronous here: R3's machine asks, waits for the grant and drains the room;
/// the driver's part from the grant on ([`crate::LiveEditing::run`]) stays as it is.
pub trait StepLock {
    /// Ask for `doc/step` with `kind` (the long lease when `slow`); the grant's fencing token.
    fn request(&mut self, kind: &'static str, slow: bool) -> Result<u64, LockAnswer>;
    /// Send a part of the step's `extras` under the grant. With R1 the `extras` update is part of
    /// the step's one yrs update; a step larger than [`StepLock::max_bytes`] goes in parts, all
    /// under the one grant, so paused editors take all of it before they resume.
    fn send_extras(&mut self, token: u64, update: &[u8]) -> Result<(), StepFailure>;
    /// Send the step as a new room state: the replica's whole state and every `extras` value,
    /// for a change no split brings under [`StepLock::max_bytes`] (design 12, decision 2).
    fn send_state(&mut self, token: u64, state: &[u8], extras: &[u8]) -> Result<(), StepFailure>;
    /// Give the grant back.
    fn release(&mut self, token: u64);
    /// The largest step op the room takes (`Joined.step.max_bytes`).
    fn max_bytes(&self) -> usize;
    /// Other editors' `extras` updates since the last call, in the room's order.
    fn take_remote(&mut self) -> Vec<Vec<u8>>;
}

/// The default step size cap (design 12: 4 MiB per step op).
pub const MAX_STEP_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
struct Room {
    holder: Option<(usize, u64)>,
    next_token: u64,
    next_peer: usize,
    /// `(from, update)`, in the room's order.
    log: Vec<(usize, Vec<u8>)>,
    /// New room states sent (`send_state`).
    states: usize,
    /// The size of each `extras` part sent.
    parts: Vec<usize>,
    max_bytes: usize,
    names: HashMap<usize, String>,
}

/// An in-memory room standing in for the relay's step lock and `extras` channel in tests: one
/// grant at a time, tokens counting up, every `extras` update kept in order for every peer (a
/// late joiner reads them all).
#[derive(Clone, Debug, Default)]
pub struct MemStepRoom(Arc<Mutex<Room>>);

impl MemStepRoom {
    /// A room whose step cap is `max_bytes`.
    pub fn new(max_bytes: usize) -> MemStepRoom {
        MemStepRoom(Arc::new(Mutex::new(Room { max_bytes, ..Room::default() })))
    }
    fn room(&self) -> std::sync::MutexGuard<'_, Room> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// A peer's lock, named `name` for the others' "Waiting for {name}'s change".
    pub fn join(&self, name: &str) -> MemStepLock {
        let mut r = self.room();
        let peer = r.next_peer;
        r.next_peer += 1;
        r.names.insert(peer, name.to_owned());
        MemStepLock { room: self.clone(), peer, cursor: 0 }
    }
    /// A peer's lock that hands it none of the updates already in the room: for a peer whose
    /// replica took them some other way (R1's catch-up carries them in the state).
    pub fn join_at_end(&self, name: &str) -> MemStepLock {
        let mut lock = self.join(name);
        lock.cursor = self.room().log.len();
        lock
    }
    /// Every `extras` update in the room, in order.
    pub fn updates(&self) -> Vec<Vec<u8>> {
        self.room().log.iter().map(|(_, u)| u.clone()).collect()
    }
    /// How many `extras` parts were sent, and the largest.
    pub fn parts(&self) -> (usize, usize) {
        let r = self.room();
        (r.parts.len(), r.parts.iter().copied().max().unwrap_or(0))
    }
    /// How many steps went as a new room state.
    pub fn states(&self) -> usize {
        self.room().states
    }
    /// Whether a step holds the lock now.
    pub fn held(&self) -> bool {
        self.room().holder.is_some()
    }
}

/// One peer's handle on a [`MemStepRoom`].
#[derive(Debug)]
pub struct MemStepLock {
    room: MemStepRoom,
    peer: usize,
    cursor: usize,
}

impl StepLock for MemStepLock {
    fn request(&mut self, _kind: &'static str, _slow: bool) -> Result<u64, LockAnswer> {
        let mut r = self.room.room();
        if let Some((holder, _)) = r.holder {
            return Err(LockAnswer::Busy { holder: r.names.get(&holder).cloned().unwrap_or_default() });
        }
        r.next_token += 1;
        let token = r.next_token;
        r.holder = Some((self.peer, token));
        Ok(token)
    }
    fn send_extras(&mut self, token: u64, update: &[u8]) -> Result<(), StepFailure> {
        let mut r = self.room.room();
        if r.holder != Some((self.peer, token)) {
            return Err(StepFailure::LockLost);
        }
        if update.len() > r.max_bytes {
            return Err(StepFailure::TooLarge);
        }
        r.parts.push(update.len());
        r.log.push((self.peer, update.to_vec()));
        Ok(())
    }
    fn send_state(&mut self, token: u64, _state: &[u8], extras: &[u8]) -> Result<(), StepFailure> {
        let mut r = self.room.room();
        if r.holder != Some((self.peer, token)) {
            return Err(StepFailure::LockLost);
        }
        // The relay replaces the room with the state (R2's snapshot path); its `extras` reach
        // every peer like any update.
        r.states += 1;
        r.log.push((self.peer, extras.to_vec()));
        Ok(())
    }
    fn release(&mut self, token: u64) {
        let mut r = self.room.room();
        if r.holder == Some((self.peer, token)) {
            r.holder = None;
        }
    }
    fn max_bytes(&self) -> usize {
        self.room.room().max_bytes
    }
    fn take_remote(&mut self) -> Vec<Vec<u8>> {
        let r = self.room.room();
        let out = r.log[self.cursor..].iter().filter(|(from, _)| *from != self.peer).map(|(_, u)| u.clone()).collect();
        self.cursor = r.log.len();
        out
    }
}

/// What one step sends: the body's ops (with the paragraph ids to write back, as for any local
/// edit) and the `extras` writes.
#[derive(Clone, Debug, Default)]
pub struct StepEdit {
    pub body: LocalEdit,
    pub extras: Vec<Write>,
}

impl StepEdit {
    /// Whether the step changes nothing: the holder unlocks and nothing is sent.
    pub fn is_empty(&self) -> bool {
        self.body.updates.is_empty() && self.extras.is_empty()
    }
}

/// The safety net under a step fence: every body change is allowed, and everything outside the
/// body must map to `extras` values exactly. Returns those values.
pub fn check_step(before: &Document, after: &Document, command: &str) -> Result<Vec<Write>, MapError> {
    check_step_with(before, after, command, Opts::plain())
}

/// [`check_step`] with the blob store and the pictures the body carries.
pub fn check_step_with(before: &Document, after: &Document, command: &str, opts: Opts<'_>) -> Result<Vec<Write>, MapError> {
    extras::diff_with(before, after, opts).map_err(|why| MapError::Step { command: command.to_owned(), why })
}

/// The pictures of `after`'s changed body paragraphs that the file did not have (`file`): their
/// bytes ride in the paragraph's `"md"` attribute (W12), so the step's `extras` leave them out.
/// Pictures over `inline_max` are kept out of `"md"` and go through the blob store instead:
/// `(carried, kept out)`.
pub fn carried_media(before: &Document, after: &Document, file: &HashSet<String>, inline_max: usize) -> (HashSet<String>, HashSet<String>) {
    let old: HashMap<u64, &wordcraft_doc::Paragraph> =
        before.body.iter().filter_map(|b| b.as_para()).filter(|p| p.pid != 0).map(|p| (p.pid, p)).collect();
    let (mut small, mut large) = (HashSet::new(), HashSet::new());
    for p in after.body.iter().filter_map(|b| b.as_para()) {
        if p.pid != 0 && old.get(&p.pid).is_some_and(|was| *was == p) {
            continue;
        }
        for o in &p.objects {
            if let InlineObject::Image { media, .. } = o
                && !file.contains(media)
                && let Some(bytes) = after.media.get(media)
            {
                if bytes.len() > inline_max {
                    large.insert(media.clone())
                } else {
                    small.insert(media.clone())
                };
            }
        }
    }
    (small, large)
}

impl LiveMap {
    /// The step's change from `before` to `after` (the whole document before and after the
    /// command `command` ran once): the body's ops on `live` and the `extras` writes. Nothing is
    /// refused for what it touches, only for what cannot be carried exactly ([`check_step`]) or
    /// for a missing client space.
    ///
    /// `live` must hold what `before` holds, as for [`LiveMap::local_updates`]. The `extras`
    /// writes are not applied to any replica here: write them with [`write_step`] and send that
    /// update with the body's.
    pub fn step_updates(&mut self, live: &mut LiveDoc, before: &Document, after: &Document, command: &str) -> Result<StepEdit, MapError> {
        self.step_updates_with(live, before, after, command, &extras::NoBlobs, extras::INLINE_MAX)
    }

    /// [`LiveMap::step_updates`] with bytes over `inline_max` in `blobs`: a new picture over it
    /// is kept out of the body's `"md"` and written once, as a blob reference; one under it
    /// rides in `"md"` only.
    pub fn step_updates_with(
        &mut self,
        live: &mut LiveDoc,
        before: &Document,
        after: &Document,
        command: &str,
        blobs: &dyn BlobStore,
        inline_max: usize,
    ) -> Result<StepEdit, MapError> {
        let (carried, large) = carried_media(before, after, &self.file_media, inline_max);
        let opts = Opts { blobs, inline_max, carried: Some(&carried) };
        let extras = check_step_with(before, after, command, opts)?;
        if same_body(before, after) {
            return Ok(StepEdit { body: LocalEdit::default(), extras });
        }
        if self.space == 0 {
            return Err(MapError::NoSpace { command: command.to_owned() });
        }
        let body = if large.is_empty() {
            self.body_ops(live, before, after)
        } else {
            let mut light = after.clone();
            light.media.retain(|k, _| !large.contains(k));
            self.body_ops(live, before, &light)
        };
        Ok(StepEdit { body, extras })
    }
}

/// Bring `doc` in line with `extras` keys another editor's step wrote, reading their values from
/// the replica: the remote side of a step (`BlockChange::Extra { key }` from R1). Keys go in the
/// canonical order ([`extras::canonical`]). A value that does not read back is logged and
/// skipped, the same on every replica.
pub fn apply_extras(doc: &mut Document, replica: &(impl ExtrasReplica + ?Sized), keys: &[String], blobs: &dyn BlobStore) {
    let values: Vec<(String, Value)> = keys
        .iter()
        .filter_map(|k| {
            let text = replica.extra(k)?;
            match serde_json::from_str(&text) {
                Ok(v) => Some((k.clone(), v)),
                Err(e) => {
                    log::warn!("live: extras value {k} is not JSON: {e}");
                    None
                }
            }
        })
        .collect();
    extras::overlay_with(doc, values.iter().map(|(k, v)| (k.as_str(), v)), blobs);
}

/// The document a replica holds: `base` (the file as opened) with every `extras` value of the
/// replica over it, then the body from the shared blocks. The saver's document, a late joiner's,
/// a resync's.
pub fn document_with_extras(base: &Document, live: &LiveDoc, replica: &(impl ExtrasReplica + ?Sized), blobs: &dyn BlobStore) -> Document {
    let mut doc = base.clone();
    let values = read_all(replica);
    extras::overlay_with(&mut doc, values.iter().map(|(k, v)| (k.as_str(), v)), blobs);
    crate::session::fill_body(&mut doc, live);
    doc
}

/// Write a step's `extras` into the replica, and make its record for Undo from the values the
/// keys had just before: the only way to make one, so the record is never read after the write.
/// `body` says whether the step changed the body too (its Undo then runs the replica's own
/// undo as well).
pub fn write_step(
    replica: &mut (impl ExtrasReplica + ?Sized),
    kind: &'static str,
    writes: &[Write],
    body: bool,
) -> Result<(Vec<u8>, StepRecord), LiveError> {
    let prior = |k: &str| replica.extra(k).and_then(|t| serde_json::from_str(&t).ok());
    let record = StepRecord { kind, body, keys: writes.iter().map(|(k, v)| (k.clone(), prior(k), v.clone())).collect() };
    let update = if writes.is_empty() { Vec::new() } else { replica.set_extras(&as_entries(writes))? };
    Ok((update, record))
}

/// One step this editor made, for its Undo: the keys it wrote with the value each had before
/// and the value it wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct StepRecord {
    /// The step's `kind` ([`crate::gate::kind_of`]), for the refusal text.
    pub kind: &'static str,
    /// Whether it changed the body (one entry on the replica's undo stack).
    pub body: bool,
    /// `(key, value before the step (None: not in extras), value the step wrote)`.
    pub keys: Vec<(String, Option<Value>, Value)>,
}

impl StepRecord {
    /// The writes that take the step's keys back, when nobody wrote one of them since:
    /// `Err(kind)` when someone else did, and the Undo must be refused ("This Undo would change
    /// {what}, which someone else has changed since.").
    ///
    /// A key that was not in `extras` before the step goes back to what the file has, read from
    /// `file` (the document as opened) for that key alone: a removal cannot be "no key", the
    /// file would win over it only until the next step wrote the key.
    pub fn undo(&self, now: &(impl ExtrasReplica + ?Sized), file: &Document, opts: Opts<'_>) -> Result<Vec<Write>, &'static str> {
        let current = |k: &str| now.extra(k).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if self.keys.iter().any(|(k, _, wrote)| current(k).as_ref() != Some(wrote)) {
            return Err(self.kind);
        }
        let mut out = Vec::with_capacity(self.keys.len());
        for (k, was, _) in &self.keys {
            let v = match was {
                Some(v) => v.clone(),
                None => extras::value_of(file, k, opts).unwrap_or_else(|e| {
                    log::warn!("live: the file's value of {k} for an undo did not serialise: {e}");
                    Value::Null
                }),
            };
            out.push((k.clone(), v));
        }
        extras::canonical(&mut out);
        Ok(out)
    }
}

/// This editor's shared edits, newest last, as the live Undo sees them: which were steps (so
/// Undo and Redo of them run as steps too). An entry for every edit on craft-live's undo stack,
/// and one for each step that changed only `extras` (craft-live has no entry for those: the
/// driver undoes them alone).
#[derive(Clone, Debug, Default)]
pub struct StepHistory {
    undo: Vec<Option<StepRecord>>,
    redo: Vec<Option<StepRecord>>,
    /// An Undo (`false`) or Redo craft-live took off its stack and has not run yet.
    flight: Option<(bool, Option<StepRecord>)>,
    /// The `extras` writes of the step Undo in flight, for its record's way back.
    flight_writes: Vec<Write>,
}

impl StepHistory {
    /// A local edit was shared: `Some` for a step.
    pub fn pushed(&mut self, step: Option<StepRecord>) {
        self.undo.push(step);
        self.redo.clear();
    }
    /// Whether Undo (`redo` false) or Redo now takes back a step.
    pub fn next_is_step(&self, redo: bool) -> bool {
        self.next(redo).is_some()
    }
    /// The step Undo (or Redo) takes back now, if it is one.
    pub fn next(&self, redo: bool) -> Option<&StepRecord> {
        let stack = if redo { &self.redo } else { &self.undo };
        stack.last().and_then(Option::as_ref)
    }
    /// Undo (or Redo) of a step that changed only `extras` went through: it moves to the other
    /// stack, its record turned round for the way back (`writes` the undo wrote).
    pub fn moved(&mut self, redo: bool, writes: &[Write]) {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some(edit) = from.pop() {
            to.push(edit.map(|r| r.turned(writes)));
        }
    }
    /// craft-live took the newest edit off its Undo (or Redo) stack: it is in flight until
    /// [`StepHistory::settle`]. `writes` are the `extras` an Undo of a step writes.
    pub fn take(&mut self, redo: bool, writes: Vec<Write>) {
        let from = if redo { &mut self.redo } else { &mut self.undo };
        let edit = from.pop().unwrap_or(None);
        self.flight = Some((redo, edit));
        self.flight_writes = writes;
    }
    /// The edit in flight was undone (or redone), `done`, or craft-live kept it (another
    /// editor's text would have gone): it lands on the other stack, or back where it was.
    /// Returns whether an edit was in flight and went through.
    pub fn settle(&mut self, done: bool) -> bool {
        let Some((redo, edit)) = self.flight.take() else { return false };
        let writes = std::mem::take(&mut self.flight_writes);
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if done {
            to.push(edit.map(|r| r.turned(&writes)));
        } else {
            from.push(edit);
        }
        done
    }
    /// Whether an Undo or Redo is in flight.
    pub fn in_flight(&self) -> bool {
        self.flight.is_some()
    }
    /// Forget everything: the link was set up again.
    pub fn clear(&mut self) {
        *self = StepHistory::default();
    }
}

impl StepRecord {
    /// The record for the way back after `writes` took the keys back.
    fn turned(self, writes: &[Write]) -> StepRecord {
        let now: HashMap<&str, &Value> = writes.iter().map(|(k, v)| (k.as_str(), v)).collect();
        StepRecord {
            kind: self.kind,
            body: self.body,
            keys: self
                .keys
                .into_iter()
                .map(|(k, _, wrote)| (k.clone(), Some(wrote), now.get(k.as_str()).map_or(Value::Null, |v| (*v).clone())))
                .collect(),
        }
    }
}

/// The keys of `writes`, for a log line or a check.
pub fn keys_of(writes: &[Write]) -> HashSet<&str> {
    writes.iter().map(|(k, _)| k.as_str()).collect()
}

/// `writes` in parts whose `extras` update is at most `max` bytes each (an entry larger than
/// `max` alone is a part of its own): a step over the cap goes in parts under one grant.
pub fn split_writes(writes: &[Write], max: usize) -> Vec<Vec<Write>> {
    let mut parts: Vec<Vec<Write>> = Vec::new();
    let mut size = 0;
    for w in writes {
        // Each entry's JSON: the key, the value as text, the brackets and quotes around them.
        let n = w.0.len() + w.1.to_string().len() + 16;
        if parts.is_empty() || size + n > max {
            parts.push(Vec::new());
            size = 2;
        }
        size += n;
        if let Some(last) = parts.last_mut() {
            last.push(w.clone());
        }
    }
    parts
}
