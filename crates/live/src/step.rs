//! A step's change: the generic before/after difference of the whole document, as body ops and
//! `extras` writes, and what the step driver ([`crate::LiveEditing::run`]) needs around it.
//!
//! The holder runs the command once on the whole document; [`LiveMap::step_updates_with`] turns
//! the document before and after it into what one fenced op carries: the body's ops (every body
//! change is allowed under the step: objects travel in the paragraph's `"o"` attribute, tables as
//! opaque blocks) and the `extras` writes for everything outside the body ([`crate::extras`]).
//! [`check_step`] replaces the safety net [`check_shareable`](crate::local) under the step fence.
//!
//! # Where the rest lives
//!
//! The `extras` root is collab-craft's (`LiveDoc::set_extras`, `extra`, `extras`, and
//! `BlockChange::Extra` on a remote apply); the step lock, the drain, the fenced submit, the
//! staging of a large step and the take-back of one the room did not take are craft-live's (its
//! step machine, through `LiveEditing::step_request`, `step_poll`, `step_flush`, `step_undo`).
//! The blob store stays behind [`BlobStore`](crate::extras::BlobStore), with
//! [`MemBlobs`](crate::extras::MemBlobs) in tests.
//!
//! # Undo
//!
//! A step is one undo step of its own: the driver shares what was typed before it on its own
//! and the step's change right after the command, so no typing joins it. Its body part is undone
//! by the replica's own undo (craft-live's `step_undo`, which takes exactly the history's top
//! entry), its `extras` part by [`StepRecord::undo`]: `extras` stay out of the replica's undo
//! manager (design 14), as a missing key there would read as "the file's value", not as the
//! value before the step. [`StepHistory`] keeps which of this editor's edits were steps, in step
//! with craft-live's own undo stack (see `LiveEditing`'s undo hook).

use std::collections::{BTreeMap, HashMap, HashSet};

use craft_collab::{LiveDoc, LiveError};
use serde_json::{Value, json};
use wordcraft_doc::{Document, InlineObject};

use crate::extras::{self, BlobStore, Opts, Write};
use crate::failure::StepFailure;
use crate::local::same_body;
use crate::{LiveMap, LocalEdit, MapError};

/// The writes as the `extras` root keeps them: JSON text, a tombstone as `null`.
pub fn as_entries(writes: &[Write]) -> Vec<(String, Option<String>)> {
    writes.iter().map(|(k, v)| (k.clone(), Some(v.to_string()))).collect()
}

/// Every value the replica's `extras` root holds, read back.
pub fn read_all(live: &LiveDoc) -> BTreeMap<String, Value> {
    let raw = live.extras();
    extras::parse_all(raw.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// The default step size cap (design 12: 4 MiB per step op), for a room that did not say.
pub const MAX_STEP_BYTES: usize = 4 * 1024 * 1024;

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
pub fn apply_extras(doc: &mut Document, live: &LiveDoc, keys: &[String], blobs: &dyn BlobStore) -> Vec<String> {
    let values: Vec<(String, Value)> = keys
        .iter()
        .filter_map(|k| {
            let text = live.extra(k)?;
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
pub fn document_with_extras(base: &Document, live: &LiveDoc, blobs: &dyn BlobStore) -> Document {
    let mut doc = base.clone();
    let values = read_all(live);
    extras::overlay_with(&mut doc, values.iter().map(|(k, v)| (k.as_str(), v)), blobs);
    crate::session::fill_body(&mut doc, live);
    doc
}

/// Write a step's `extras` into the replica, and make its record for Undo from the values the
/// keys had just before: the only way to make one, so the record is never read after the write.
/// `body` says whether the step changed the body too (its Undo then runs the replica's own
/// undo as well).
pub fn write_step(live: &mut LiveDoc, kind: &'static str, writes: &[Write], body: bool) -> Result<(Vec<u8>, StepRecord), LiveError> {
    let prior = |k: &str| live.extra(k).and_then(|t| serde_json::from_str(&t).ok());
    let record = StepRecord {
        kind,
        body,
        steps: 0,
        keys: writes.iter().map(|(k, v)| (k.clone(), prior(k), v.clone())).collect(),
        refs: Vec::new(),
        touched: Vec::new(),
        order: Vec::new(),
        undone: false,
    };
    let update = if writes.is_empty() { Vec::new() } else { set_extras(live, writes)? };
    Ok((update, record))
}

/// Write `writes` into the replica's `extras` root as one untracked local edit (design 14): its
/// update, to send with the step.
pub fn set_extras(live: &mut LiveDoc, writes: &[Write]) -> Result<Vec<u8>, LiveError> {
    let entries = as_entries(writes);
    let refs: Vec<(&str, Option<&str>)> = entries.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
    live.set_extras(&refs)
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
    // W4b begin
    /// For each list (`num` id) the step defined: the paragraphs (by shared id) that showed it
    /// right after the step (the ones it created or set), and how many more showed it without
    /// an id (table cells, headers, notes, text boxes have none). An Undo that would remove a
    /// list is refused when a paragraph with an id not among them shows it now, or more
    /// paragraphs without an id show it than did.
    pub refs: Vec<(u32, Vec<u64>, usize)>,
    // W4b end.
    /// The top-level paragraphs (shared id) the step's body ops changed, each as the replica held
    /// it right after the step (after an Undo: right after it). A relaxed Undo (another editor's
    /// entries in an order key) is refused when any of them changed since, so the replica's own
    /// undo never finds its edit overwritten (review M-5, fix round 1).
    pub touched: Vec<Touched>,
    /// What the step added to and took out of each order key's lists (`num/_order`, the style
    /// order), so Undo and Redo remove and put back only its own entries and keep every other
    /// editor's (review M-5, fix round 2).
    pub order: Vec<OrderDelta>,
    /// The step is undone now: the record is the way back (Redo).
    pub undone: bool,
}

/// A top-level block (a paragraph or a table, by the replica's block id) a step's body ops
/// changed, as the replica held it right after the step: `(id, in the body order, the block's
/// attributes)`. Attributes (paragraph properties; a table's whole content) and not the text:
/// another editor typing in the paragraph does not stop an Undo (design row 15), but one that
/// changed its properties, or any cell of the table, does.
pub type Touched = (u64, bool, serde_json::Map<String, Value>);

/// What a step added to and took out of the lists of one order key: per field, the list before
/// and after the step (the added and removed entries are their difference).
#[derive(Clone, Debug, PartialEq)]
pub struct OrderDelta {
    pub key: String,
    pub fields: Vec<(String, Vec<String>, Vec<String>)>,
}

impl StepRecord {
    /// The writes that take the step's keys back, when nobody wrote one of them since:
    /// `Err(kind)` when someone else did, and the Undo must be refused ("This Undo would change
    /// {what}, which someone else has changed since.").
    ///
    /// A key that was not in `extras` before the step goes back to what the file has, read from
    /// `file` (the document as opened) for that key alone: a removal cannot be "no key", the
    /// file would win over it only until the next step wrote the key.
    pub fn undo(&self, now: &LiveDoc, file: &Document, opts: Opts<'_>) -> Result<Vec<Write>, &'static str> {
        // The body half of the step is only taken back over blocks as the step left them: when
        // another editor changed one since (a paragraph, or any cell of a table), the replica's
        // own undo would find its edit overwritten (it undoes nothing, or removes a block the
        // other editor changed). Refused, as design row 15 says (fix round 2).
        if self.body && !self.body_unchanged(now) {
            return Err(self.kind);
        }
        let current = |k: &str| now.extra(k).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let mut out = Vec::with_capacity(self.keys.len());
        for (k, was, wrote) in &self.keys {
            let was = match was {
                Some(v) => v.clone(),
                None => extras::value_of(file, k, opts).unwrap_or_else(|e| {
                    log::warn!("live: the file's value of {k} for an undo did not serialise: {e}");
                    Value::Null
                }),
            };
            let cur = current(k);
            if let Some(delta) = self.order.iter().find(|d| d.key == *k) {
                // An order key: only the step's own entries go (or come back), the others stay.
                match cur.as_ref().and_then(|c| delta.apply(&was, wrote, c, self.undone)) {
                    Some(v) => out.push((k.clone(), v)),
                    None => return Err(self.conflict_kind(k)),
                }
            } else if cur.as_ref() == Some(wrote) {
                out.push((k.clone(), was));
            } else {
                return Err(self.conflict_kind(k));
            }
        }
        extras::canonical(&mut out);
        Ok(out)
    }

    /// The order-key deltas of `keys` (`(key, value before, value written)`), for [`StepRecord::order`].
    pub fn order_deltas(keys: &[(String, Option<Value>, Value)]) -> Vec<OrderDelta> {
        keys.iter()
            .filter_map(|(k, was, wrote)| {
                let (was, fields) = (was.as_ref()?, order_fields(k));
                let list = |v: &Value, f: &str| names(v, f);
                let fields: Option<Vec<_>> = fields.iter().map(|f| Some(((*f).to_owned(), list(was, f)?, list(wrote, f)?))).collect();
                let fields = fields?;
                (!fields.is_empty()).then(|| OrderDelta { key: k.clone(), fields })
            })
            .collect()
    }
}

impl OrderDelta {
    /// The key's value for an Undo (`undone` false) or Redo of the step: `cur` (what the room
    /// holds) with the step's own entries taken out (put back), everything else kept. Fields other
    /// than the lists come from `was`. `None` when `cur` differs from `wrote` outside the lists,
    /// or an entry to take out is not there: a real conflict.
    fn apply(&self, was: &Value, wrote: &Value, cur: &Value, undone: bool) -> Option<Value> {
        if !(was.is_object() && wrote.is_object() && cur.is_object()) {
            return None;
        }
        let fields = order_fields(&self.key);
        let rest = |v: &Value| {
            let mut v = v.clone();
            for f in fields {
                v.as_object_mut()?.remove(*f);
            }
            Some(v)
        };
        if rest(cur)? != rest(wrote)? {
            return None;
        }
        let mut out = was.clone();
        for (f, before, after) in &self.fields {
            // Undo takes out what the step added and puts back what it removed; Redo the reverse.
            let (from, to) = if undone { (before, after) } else { (after, before) };
            let take: Vec<&String> = from.iter().filter(|n| !to.contains(n)).collect();
            let give: Vec<&String> = to.iter().filter(|n| !from.contains(n)).collect();
            let cur_l = names(cur, f)?;
            if take.iter().any(|n| !cur_l.contains(n)) {
                return None;
            }
            let mut merged: Vec<String> = cur_l.into_iter().filter(|n| !take.contains(&n)).collect();
            for n in give {
                if merged.contains(n) {
                    continue;
                }
                // Back after the entry that stood before it in the step's own list, when that is
                // still there; first otherwise.
                let at = to
                    .iter()
                    .position(|x| x == n)
                    .and_then(|i| to[..i].iter().rev().find_map(|p| merged.iter().position(|m| m == p)))
                    .map_or(0, |i| i + 1);
                merged.insert(at, n.clone());
            }
            out.as_object_mut()?.insert(f.clone(), json!(merged));
        }
        Some(out)
    }
}

/// The lists of an order key (`num/_order`, the style sheet's `order`) that steps add their own
/// entries to.
fn order_fields(key: &str) -> &'static [&'static str] {
    match key {
        extras::NUM_ORDER => &["abstracts", "nums"],
        extras::STYLE_DEFAULTS => &["order"],
        _ => &[],
    }
}

fn names(v: &Value, field: &str) -> Option<Vec<String>> {
    match v.get(field) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(str::to_owned)).collect(),
        Some(_) => None,
    }
}

impl StepRecord {
    /// Whether every block the step's body ops changed is still as the step left it, and still
    /// where it was in the body order.
    fn body_unchanged(&self, now: &LiveDoc) -> bool {
        if self.touched.is_empty() {
            return true;
        }
        let order = now.order();
        self.touched.iter().all(|(id, present, was)| order.contains(id) == *present && now.block(*id).as_ref().map(|b| &b.attrs) == Some(was))
    }

    /// Fingerprint the blocks `ids` of `live` as they are now (see [`StepRecord::touched`]).
    pub fn fingerprints(live: &LiveDoc, ids: impl IntoIterator<Item = u64>) -> Vec<Touched> {
        let order = live.order();
        ids.into_iter().filter_map(|id| live.block(id).map(|b| (id, order.contains(&id), b.attrs))).collect()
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

    /// Whether there is anything to Undo (or Redo, `redo`) in this history: the authority on what
    /// may be redone, since an untracked step clears the redo here and not in craft-live's
    /// stacks (review I-1).
    pub fn can(&self, redo: bool) -> bool {
        !if redo { &self.redo } else { &self.undo }.is_empty()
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
    /// After an Undo (Redo) went through: the record now on top of the Redo (Undo) stack gets the
    /// paragraphs as they are now, for its way back.
    pub fn retouch(&mut self, on_redo: bool, touched: Vec<Touched>) {
        let stack = if on_redo { &mut self.redo } else { &mut self.undo };
        if let Some(Some(r)) = stack.last_mut() {
            r.touched = touched;
        }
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
            refs: self.refs,
            touched: self.touched,
            order: self.order,
            undone: !self.undone,
            keys: self
                .keys
                .into_iter()
                .map(|(k, _, wrote)| (k.clone(), Some(wrote), now.get(k.as_str()).map_or(Value::Null, |v| (*v).clone())))
                .collect(),
        }
    }
}

// W4b begin
impl StepRecord {
    /// What a refused Undo says it would change, given the `key` someone else wrote: a list step
    /// also writes styles (the heading levels), so a key outside `num/` is named by its own kind.
    fn conflict_kind(&self, key: &str) -> &'static str {
        match (self.kind, key) {
            ("lists", k) if k.starts_with("num/") => self.kind,
            ("lists", k) if k.starts_with("style/") => "styles",
            ("lists", _) => "document",
            _ => self.kind,
        }
    }

    /// Whether taking the step back with `writes` would leave a paragraph of `now` (the room's
    /// document) showing a list the Undo removes: someone joined the list, or pressed Enter in
    /// it, without writing a `num` key. Paragraphs are compared by their shared id against the
    /// ones the step itself created or set; paragraphs without an id can only be counted.
    pub fn leaves_dangling_list(&self, writes: &[Write], now: &dyn Fn() -> Document) -> bool {
        let removed: Vec<u32> = writes
            .iter()
            .filter(|(k, v)| v.is_null() && k.starts_with(extras::NUM))
            .filter_map(|(k, _)| k[extras::NUM.len()..].parse().ok())
            .collect();
        if removed.is_empty() {
            return false;
        }
        let shown = list_refs(&now(), &[]);
        removed.iter().any(|id| {
            let (own, own_plain) = self.refs.iter().find(|(i, _, _)| i == id).map_or((&[][..], 0), |(_, p, n)| (p.as_slice(), *n));
            shown.get(id).is_some_and(|pids| {
                let plain = pids.iter().filter(|pid| **pid == 0).count();
                plain > own_plain || pids.iter().any(|pid| *pid != 0 && !own.contains(pid))
            })
        })
    }
}

/// The shared ids of the paragraphs (every story, tables included) that show each list of `doc`.
/// `new_ids` are `(body index, id)` pairs not written into `doc` yet ([`crate::LocalEdit::pids`]).
pub fn list_refs(doc: &Document, new_ids: &[(usize, u64)]) -> HashMap<u32, Vec<u64>> {
    fn walk(blocks: &[std::sync::Arc<wordcraft_doc::Block>], new_ids: &[(usize, u64)], top: bool, out: &mut HashMap<u32, Vec<u64>>) {
        for (i, b) in blocks.iter().enumerate() {
            match &**b {
                wordcraft_doc::Block::Para(p) => {
                    if let Some(n) = p.props.numbering.filter(|n| n.num != 0) {
                        let pid = if p.pid != 0 || !top { p.pid } else { new_ids.iter().find(|(at, _)| *at == i).map_or(0, |(_, id)| *id) };
                        out.entry(n.num).or_default().push(pid);
                    }
                }
                wordcraft_doc::Block::Table(t) => {
                    for cell in t.rows.iter().flat_map(|r| &r.cells) {
                        walk(&cell.blocks, new_ids, false, out);
                    }
                }
            }
        }
    }
    let mut out = HashMap::new();
    walk(&doc.body, new_ids, true, &mut out);
    for part in doc.parts.values() {
        walk(&part.blocks, new_ids, false, &mut out);
    }
    out
}

/// The step's own lists with the paragraphs of `after` that show each: for [`StepRecord::refs`].
/// `new_ids` are the ids the step's body edit gives new paragraphs.
pub fn step_list_refs(writes: &[Write], after: &Document, new_ids: &[(usize, u64)]) -> Vec<(u32, Vec<u64>, usize)> {
    let mut shown = list_refs(after, new_ids);
    writes
        .iter()
        .filter(|(k, v)| !v.is_null() && k.starts_with(extras::NUM))
        .filter_map(|(k, _)| k[extras::NUM.len()..].parse::<u32>().ok())
        .map(|id| {
            let mut pids = shown.remove(&id).unwrap_or_default();
            let plain = pids.iter().filter(|pid| **pid == 0).count();
            pids.retain(|pid| *pid != 0);
            (id, pids, plain)
        })
        .collect()
}
// W4b end.

/// The keys of `writes`, for a log line or a check.
pub fn keys_of(writes: &[Write]) -> HashSet<&str> {
    writes.iter().map(|(k, _)| k.as_str()).collect()
}

/// The size of `writes` as one `extras` update ([`as_entries`], JSON).
pub fn extras_len(writes: &[Write]) -> usize {
    serde_json::to_vec(&as_entries(writes)).map_or(usize::MAX, |v| v.len())
}

/// What one value of a step may plan for under the room's cap `max`: 90 % of it. The `extras`
/// update a value encodes to is larger than its JSON (review M-9); craft-live measures the op
/// itself against the room's cap and stages it in parts where the room takes parts.
pub fn part_budget(max: usize) -> usize {
    max - max / 10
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
