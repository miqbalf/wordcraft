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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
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
    /// Put `entries` (key, JSON text, `None`: not there) back as they were, making no update:
    /// the take-back of a step the room did not take (review G-1). With R1 the replica's own
    /// take-back (its state from before the step) restores the root with the body.
    fn restore(&mut self, entries: &[(String, Option<String>)]);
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
        let keys = entries.iter().map(|(k, _)| k.clone()).collect();
        self.restore(&entries);
        Ok(keys)
    }
    fn restore(&mut self, entries: &[(String, Option<String>)]) {
        for (k, v) in entries {
            match v {
                Some(v) => self.values.insert(k.clone(), v.clone()),
                None => self.values.remove(k),
            };
        }
    }
}

/// What the room said to the driver's request, one answer per [`StepLock::poll`]. The driver
/// is a state machine over several pumps (review G-5): asked, granted, drained (the command runs
/// then), submitted, ordered (the grant goes back).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockAnswer {
    /// Another editor's step runs (design 3, row 4): the driver asks again at a later pump, and
    /// gives up after [`crate::session::STEP_GIVE_UP_MS`].
    Busy { holder: String },
    /// The lock is this editor's, under fencing token `token`; the room still drains.
    Granted { token: u64 },
    /// Every other editor has paused and sent what it had: the command runs now.
    Drained { token: u64 },
    /// The room ordered the step's op (or its commit).
    Ordered { token: u64 },
    /// The step cannot run, or its op was not taken (lease, fence, link).
    Failed(StepFailure),
}

/// How a fenced call ([`StepLock::submit`], [`StepLock::stage_part`], [`StepLock::commit`])
/// failed (review P-1). The driver reuses the step's clocks (it rebuilds its replica from the
/// state before the step) only when no byte of it can be ordered: `NotSent` and `Refused`. An
/// `Unknown` submit or commit keeps the step's ops in the replica and waits for the room to
/// settle it (ordered, refused as taken back, or the lease runs out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// Nothing was handed to the transport (the link was down before the write, a local check).
    NotSent(StepFailure),
    /// The room answered: it did not take the op, and never will (fence, lease, size, staging).
    Refused(StepFailure),
    /// The op was handed to the transport, then the link failed: the room may have ordered it.
    Unknown(StepFailure),
}

impl SendError {
    /// The failure to report.
    pub fn why(self) -> StepFailure {
        match self {
            SendError::NotSent(f) | SendError::Refused(f) | SendError::Unknown(f) => f,
        }
    }
}

/// One fenced op: the step's body updates and its `extras` update, which leave together or not
/// at all (review G-1). With R1 both are one yrs update and R3 sends it as the step's op.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepOp {
    pub body: Vec<Vec<u8>>,
    pub extras: Vec<u8>,
}

impl StepOp {
    /// Its size against [`StepLock::max_bytes`].
    pub fn len(&self) -> usize {
        self.body.iter().map(Vec::len).sum::<usize>() + self.extras.len()
    }
    /// Whether it carries nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The room's step lock and fenced submit, as the driver uses it (collab-craft R3 over the R2
/// relay rules). Nothing here blocks: [`StepLock::request`] asks, and the answers come through
/// [`StepLock::poll`] on later pumps.
pub trait StepLock {
    /// Ask for `doc/step` with `kind` (the long lease when `slow`). The answer comes by
    /// [`StepLock::poll`].
    fn request(&mut self, kind: &'static str, slow: bool);
    /// The room's next answer, if one came.
    fn poll(&mut self) -> Option<LockAnswer>;
    /// Send the step as one fenced op under grant `token`: its body and its `extras` together.
    /// `NotSent` and `Refused` mean nothing of it reaches anyone; `Unknown` that it may have
    /// ([`SendError`]): then [`StepLock::poll`] answers `Ordered` or `Failed` for it later, or
    /// nothing (the driver gives the grant back after the lease).
    fn submit(&mut self, token: u64, op: &StepOp) -> Result<(), SendError>;
    /// Stage part `n` (from 1) of `of` of a step larger than [`StepLock::max_bytes`] under grant
    /// `token` (review G-2, `StagePart{grant, n, of}`): the room keeps it and applies nothing until
    /// [`StepLock::commit`]; staged parts are discarded when the grant ends without one. Used
    /// only with `steps_multipart` on, until R2 has it.
    /// A staged part is never ordered without its commit, so any failure here leaves nothing in
    /// the room once the grant is given back.
    fn stage_part(&mut self, token: u64, n: u32, of: u32, op: &StepOp) -> Result<(), SendError>;
    /// Apply every staged part of grant `token` as one step (`Commit{grant}`); its failures as
    /// [`StepLock::submit`]'s.
    fn commit(&mut self, token: u64) -> Result<(), SendError>;
    /// Give the grant back (staged parts not committed are discarded).
    fn release(&mut self, token: u64);
    /// The largest step op the room takes (`Joined.step.max_bytes`).
    fn max_bytes(&self) -> usize;
    /// Other editors' `extras` updates the room ordered since the last call, in its order.
    fn take_remote(&mut self) -> Vec<Vec<u8>>;
}

/// The default step size cap (design 12: 4 MiB per step op).
pub const MAX_STEP_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
struct Room {
    holder: Option<(usize, u64)>,
    next_token: u64,
    next_peer: usize,
    /// `(from, extras update)` of the ops the room ordered, in order.
    log: Vec<(usize, Vec<u8>)>,
    /// Ops ordered: a submit, or a commit of staged parts.
    ops: usize,
    /// The size of each op submitted or part staged.
    sizes: Vec<usize>,
    /// Parts staged under the grant now, not committed.
    staged: Vec<StepOp>,
    /// Staged parts discarded (the grant ended without a commit, or a part failed).
    discarded: usize,
    /// At each part staged: how many ordered updates a reader of the room (the saver's
    /// checkpoint) could see then.
    seen_at_parts: Vec<usize>,
    max_bytes: usize,
    names: HashMap<usize, String>,
    /// Polls between the grant and the drain.
    drain_polls: u32,
    /// Calls of request, submit, stage_part and commit so far, and the call that fails.
    calls: u32,
    fail_call: Option<(u32, SendError)>,
    /// The holder drops after this many parts (its link went).
    drop_after_parts: Option<usize>,
    /// The body updates of the ops the room ordered, in order.
    bodies: Vec<Vec<u8>>,
    /// What the room answers after a submit or commit: `None` orders it; `Some(None)` never
    /// answers (an order lost); `Some(Some(why))` refuses it after all (a lease or fence lost
    /// before the order).
    after_submit: Option<Option<StepFailure>>,
}

impl Room {
    /// Count a call; the failure set for it, if this is the one.
    fn call(&mut self) -> Option<SendError> {
        self.calls += 1;
        match self.fail_call {
            Some((n, f)) if n == self.calls => Some(f),
            _ => None,
        }
    }
    /// The grant ends: staged parts are discarded.
    fn end_grant(&mut self) {
        self.holder = None;
        self.discarded += self.staged.len();
        self.staged.clear();
    }
}

/// An in-memory room standing in for the relay's step lock, fenced submit and `extras` channel
/// in tests: one grant at a time, tokens counting up, every ordered `extras` update kept in
/// order for every peer (a late joiner reads them all). Faults can be set: a call that fails,
/// a holder that drops between parts, a drain that takes some pumps.
///
/// The body of an op is counted here but reaches the other editors through the relay the test
/// runs (craft-live's link), after the room took the op: the room has no body channel. With R3
/// the op itself carries it.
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
        MemStepLock { room: self.clone(), peer, cursor: 0, answers: VecDeque::new(), draining: None }
    }
    /// A peer's lock that hands it none of the updates already in the room: for a peer whose
    /// replica took them some other way (R1's catch-up carries them in the state).
    pub fn join_at_end(&self, name: &str) -> MemStepLock {
        let mut lock = self.join(name);
        lock.cursor = self.room().log.len();
        lock
    }
    /// Every ordered `extras` update in the room, in order.
    pub fn updates(&self) -> Vec<Vec<u8>> {
        self.room().log.iter().map(|(_, u)| u.clone()).collect()
    }
    /// How many ops were submitted or parts staged, and the largest.
    pub fn parts(&self) -> (usize, usize) {
        let r = self.room();
        (r.sizes.len(), r.sizes.iter().copied().max().unwrap_or(0))
    }
    /// The body updates of every op the room ordered, in order (what the holders sent).
    pub fn bodies(&self) -> Vec<Vec<u8>> {
        self.room().bodies.clone()
    }
    /// From now, the room never answers a submit or commit: the order is lost (review M-4).
    pub fn never_order(&self) {
        self.room().after_submit = Some(None);
    }
    /// From now, the room refuses each submitted op after it took it (review M-6).
    pub fn refuse_after_submit(&self, why: StepFailure) {
        self.room().after_submit = Some(Some(why));
    }
    /// The room orders submitted ops again.
    pub fn order_again(&self) {
        self.room().after_submit = None;
    }
    /// How many ops the room ordered (a submit, or a commit of parts).
    pub fn ops(&self) -> usize {
        self.room().ops
    }
    /// How many staged parts were discarded without a commit.
    pub fn discarded(&self) -> usize {
        self.room().discarded
    }
    /// At each part staged, how many ordered updates a reader of the room could see.
    pub fn seen_at_parts(&self) -> Vec<usize> {
        self.room().seen_at_parts.clone()
    }
    /// Whether a step holds the lock now.
    pub fn held(&self) -> bool {
        self.room().holder.is_some()
    }
    /// The drain takes `polls` polls after the grant (0: drained at once).
    pub fn set_drain_polls(&self, polls: u32) {
        self.room().drain_polls = polls;
    }
    /// The `n`th call from now of request, submit, stage_part or commit (counting every peer's)
    /// fails with `why`, a definitive refusal; a refused submit, part or commit also ends the
    /// grant.
    pub fn fail_call(&self, n: u32, why: StepFailure) {
        self.fail_call_as(n, SendError::Refused(why));
    }
    /// The same with each outcome of [`SendError`] (review P-1). `NotSent`: the room never sees
    /// the call and keeps the grant. `Unknown`: the room takes the op (it orders it, as it would
    /// any other, see [`MemStepRoom::refuse_after_submit`]) but the caller hears the failure.
    pub fn fail_call_as(&self, n: u32, how: SendError) {
        let mut r = self.room();
        let at = r.calls + n;
        r.fail_call = Some((at, how));
    }
    /// The holder's link drops after `parts` staged parts: its grant ends and its next call
    /// fails with [`StepFailure::LinkLost`].
    pub fn drop_after_parts(&self, parts: usize) {
        self.room().drop_after_parts = Some(parts);
    }
}

/// One peer's handle on a [`MemStepRoom`].
#[derive(Debug)]
pub struct MemStepLock {
    room: MemStepRoom,
    peer: usize,
    cursor: usize,
    answers: VecDeque<LockAnswer>,
    /// A grant whose drain is not done: its token and the polls left.
    draining: Option<(u64, u32)>,
}

impl MemStepLock {
    /// The room's answer to an op it took under `token`, if any.
    fn after_submit(&self, r: &Room, token: u64) -> Option<LockAnswer> {
        match r.after_submit {
            None => Some(LockAnswer::Ordered { token }),
            Some(None) => None,
            Some(Some(why)) => Some(LockAnswer::Failed(why)),
        }
    }

    /// The room's check before a fenced call under `token`: `Err` when the call fails before
    /// the room takes anything; an `Unknown` fault to give back after the room took the call.
    fn fenced(&self, r: &mut Room, token: u64) -> Result<Option<SendError>, SendError> {
        if r.holder != Some((self.peer, token)) {
            return Err(SendError::Refused(if r.drop_after_parts.is_some() { StepFailure::LinkLost } else { StepFailure::LockLost }));
        }
        match r.call() {
            Some(e @ SendError::Refused(_)) => {
                r.end_grant();
                Err(e)
            }
            Some(e @ SendError::NotSent(_)) => Err(e),
            Some(e @ SendError::Unknown(_)) => Ok(Some(e)),
            None => Ok(None),
        }
    }
}

impl StepLock for MemStepLock {
    fn request(&mut self, _kind: &'static str, _slow: bool) {
        let mut r = self.room.room();
        if let Some(e) = r.call() {
            self.answers.push_back(LockAnswer::Failed(e.why()));
            return;
        }
        if let Some((holder, _)) = r.holder {
            self.answers.push_back(LockAnswer::Busy { holder: r.names.get(&holder).cloned().unwrap_or_default() });
            return;
        }
        r.next_token += 1;
        let token = r.next_token;
        r.holder = Some((self.peer, token));
        self.answers.push_back(LockAnswer::Granted { token });
        if r.drain_polls == 0 {
            self.answers.push_back(LockAnswer::Drained { token });
        } else {
            self.draining = Some((token, r.drain_polls));
        }
    }
    fn poll(&mut self) -> Option<LockAnswer> {
        if let Some(a) = self.answers.pop_front() {
            return Some(a);
        }
        let (token, left) = self.draining?;
        if left <= 1 {
            self.draining = None;
            Some(LockAnswer::Drained { token })
        } else {
            self.draining = Some((token, left - 1));
            None
        }
    }
    fn submit(&mut self, token: u64, op: &StepOp) -> Result<(), SendError> {
        let mut r = self.room.room();
        let fault = self.fenced(&mut r, token)?;
        if op.len() > r.max_bytes {
            return Err(SendError::Refused(StepFailure::TooLarge));
        }
        r.sizes.push(op.len());
        r.ops += 1;
        r.bodies.extend(op.body.iter().cloned());
        if !op.extras.is_empty() {
            r.log.push((self.peer, op.extras.clone()));
        }
        if let Some(a) = self.after_submit(&r, token) {
            self.answers.push_back(a);
        }
        fault.map_or(Ok(()), Err)
    }
    fn stage_part(&mut self, token: u64, n: u32, of: u32, op: &StepOp) -> Result<(), SendError> {
        let mut r = self.room.room();
        let fault = self.fenced(&mut r, token)?;
        if op.len() > r.max_bytes || n as usize != r.staged.len() + 1 || n > of {
            r.end_grant();
            return Err(SendError::Refused(StepFailure::TooLarge));
        }
        r.sizes.push(op.len());
        let seen = r.log.len();
        r.seen_at_parts.push(seen);
        r.staged.push(op.clone());
        if r.drop_after_parts == Some(r.staged.len()) {
            r.end_grant();
        }
        fault.map_or(Ok(()), Err)
    }
    fn commit(&mut self, token: u64) -> Result<(), SendError> {
        let mut r = self.room.room();
        let fault = self.fenced(&mut r, token)?;
        let staged = std::mem::take(&mut r.staged);
        for op in staged {
            r.bodies.extend(op.body);
            if !op.extras.is_empty() {
                r.log.push((self.peer, op.extras));
            }
        }
        r.ops += 1;
        if let Some(a) = self.after_submit(&r, token) {
            self.answers.push_back(a);
        }
        fault.map_or(Ok(()), Err)
    }
    fn release(&mut self, token: u64) {
        let mut r = self.room.room();
        if r.holder == Some((self.peer, token)) {
            r.end_grant();
        }
        self.draining = self.draining.filter(|(t, _)| *t != token);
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
        let (carried, _) = carried_media(before, after, &self.file_media, inline_max);
        let opts = Opts { blobs, inline_max, carried: Some(&carried) };
        let extras = check_step_with(before, after, command, opts)?;
        if same_body(before, after) {
            return Ok(StepEdit { body: LocalEdit::default(), extras });
        }
        if self.space == 0 {
            return Err(MapError::NoSpace { command: command.to_owned() });
        }
        Ok(StepEdit { body: self.step_body(live, before, after, inline_max), extras })
    }

    /// The body ops of a step from `before` to `after` on `live`, pictures over `inline_max` kept
    /// out of the paragraphs' `"md"` (they go through the blob store).
    pub(crate) fn step_body(&mut self, live: &mut LiveDoc, before: &Document, after: &Document, inline_max: usize) -> LocalEdit {
        let (_, large) = carried_media(before, after, &self.file_media, inline_max);
        if large.is_empty() {
            self.body_ops(live, before, after)
        } else {
            let mut light = after.clone();
            light.media.retain(|k, _| !large.contains(k));
            self.body_ops(live, before, &light)
        }
    }

    /// The client space this mapping mints in (the replica's client id).
    pub(crate) fn space(&self) -> u32 {
        self.space
    }
}

/// Bring `doc` in line with `extras` keys another editor's step wrote, reading their values from
/// the replica: the remote side of a step (`BlockChange::Extra { key }` from R1). Keys go in the
/// canonical order ([`extras::canonical`]). A value that does not read back is logged and
/// skipped, the same on every replica. Returns the keys that name a blob the store cannot give
/// back yet: the caller keeps them and tries again ([`extras::unresolved`], review G-3).
pub fn apply_extras(doc: &mut Document, replica: &(impl ExtrasReplica + ?Sized), keys: &[String], blobs: &dyn BlobStore) -> Vec<String> {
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
    extras::unresolved(values.iter().map(|(k, v)| (k.as_str(), v)), blobs)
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
    let record = StepRecord { kind, body, steps: 0, keys: writes.iter().map(|(k, v)| (k.clone(), prior(k), v.clone())).collect() };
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
    /// How many replica undo steps its body is (craft-live's entry: the step's body updates).
    pub steps: usize,
    /// `(key, value before the step (None: not in extras), value the step wrote)`.
    pub keys: Vec<(String, Option<Value>, Value)>,
}

impl StepRecord {
    /// The values its keys had before it, as the replica keeps them: what
    /// [`ExtrasReplica::restore`] puts back when the room did not take the step.
    pub fn prior_entries(&self) -> Vec<(String, Option<String>)> {
        self.keys.iter().map(|(k, was, _)| (k.clone(), was.as_ref().map(Value::to_string))).collect()
    }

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
            steps: self.steps,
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

/// The size of `writes` as one `extras` update ([`as_entries`], JSON).
pub fn extras_len(writes: &[Write]) -> usize {
    serde_json::to_vec(&as_entries(writes)).map_or(usize::MAX, |v| v.len())
}

/// `writes` in parts whose `extras` update is at most `max` bytes each (an entry larger than
/// `max` alone is a part of its own).
pub fn split_writes(writes: &[Write], max: usize) -> Vec<Vec<Write>> {
    let mut parts: Vec<Vec<Write>> = Vec::new();
    let mut size = 0;
    for w in writes {
        // One entry's update size bounds what it adds to a part's.
        let n = extras_len(std::slice::from_ref(w));
        if parts.is_empty() || size + n > max {
            parts.push(Vec::new());
            size = 0;
        }
        size += n;
        if let Some(last) = parts.last_mut() {
            last.push(w.clone());
        }
    }
    parts
}

/// One part of a staged step: some of its body updates and some of its `extras` writes.
pub type Part = (Vec<Vec<u8>>, Vec<Write>);

/// What a part of a step may plan for under the room's cap `max`: 90 % of it. The `extras`
/// update a part's writes encode to is larger than their JSON (review M-9); the sender also
/// measures each encoded part against `max` and fails the step as [`StepFailure::TooLarge`]
/// rather than send one the relay would refuse.
pub fn part_budget(max: usize) -> usize {
    max - max / 10
}

/// A step's body updates and `extras` writes in parts of at most [`part_budget`]`(max)` bytes
/// each, body first, in order (review G-2: staged, then one commit). `None` when one update or
/// value alone is larger than that: no part holds it. A value goes to the blob store before this
/// ([`extras::blob_value`]); a single body update that large has no such path until R2 stages
/// body updates through the blob store, a known limit (review M-9): the step is
/// [`StepFailure::TooLarge`].
pub fn split_op(body: &[Vec<u8>], writes: &[Write], max: usize) -> Option<Vec<Part>> {
    let max = part_budget(max);
    let mut parts: Vec<(Part, usize)> = Vec::new();
    let room_for = |n: usize, parts: &mut Vec<(Part, usize)>| -> Option<()> {
        if n > max {
            return None;
        }
        if parts.last().is_none_or(|(_, size)| size + n > max) {
            parts.push(((Vec::new(), Vec::new()), 0));
        }
        if let Some((_, size)) = parts.last_mut() {
            *size += n;
        }
        Some(())
    };
    for b in body {
        room_for(b.len(), &mut parts)?;
        parts.last_mut()?.0.0.push(b.clone());
    }
    for w in writes {
        room_for(extras_len(std::slice::from_ref(w)), &mut parts)?;
        parts.last_mut()?.0.1.push(w.clone());
    }
    Some(parts.into_iter().map(|(p, _)| p).collect())
}

/// Put every value of `writes` that no part of `max` bytes can hold into the blob store, as a
/// `{"valueBlob": …}` (design 12, review G-2). Without a store such a step is
/// [`StepFailure::TooLarge`]; an upload that fails is [`StepFailure::UploadFailed`].
pub fn fit_values(writes: &mut [Write], max: usize, blobs: &dyn BlobStore) -> Result<(), StepFailure> {
    let max = part_budget(max);
    for w in writes.iter_mut() {
        if extras_len(std::slice::from_ref(w)) <= max {
            continue;
        }
        if !blobs.available() {
            return Err(StepFailure::TooLarge);
        }
        w.1 = extras::blob_value(&w.1, blobs).map_err(|_| StepFailure::UploadFailed)?;
    }
    Ok(())
}
