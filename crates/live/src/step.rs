//! A step's change: the generic before/after difference of the whole document, as body ops and
//! `extras` writes.
//!
//! The holder runs the command once on the whole document; [`LiveMap::step_updates`] turns the
//! document before and after it into what one fenced op carries: the body's ops (every body
//! change is allowed under the step: objects travel in the paragraph's `"o"` attribute, tables as
//! opaque blocks) and the `extras` writes for everything outside the body ([`crate::extras`]).
//! [`check_step`] replaces the safety net [`check_shareable`](crate::local) under the step fence.
//!
//! # Interfaces from other lanes
//!
//! The `extras` root is collab-craft's (lane R1), the step lock and the pause craft-live's (lane
//! R3). Neither is in the collab-craft revision this crate builds against, so what this crate
//! needs from them is the trait [`ExtrasReplica`] (R1's `LiveDoc::set_extras`, `extra`,
//! `extras_keys`), with an in-memory stand-in, [`MemExtras`], for the tests. Once R1 is merged,
//! `impl ExtrasReplica for LiveDoc` forwards to those three methods and nothing else changes.

use std::collections::{BTreeMap, HashSet};

use craft_collab::{LiveDoc, LiveError};
use serde_json::Value;
use wordcraft_doc::Document;

use crate::extras::{self, Write};
use crate::local::same_body;
use crate::{LiveMap, LocalEdit, MapError};

/// The `extras` root of a replica (collab-craft R1, design 2.6): a map from a key to a JSON
/// value as text, the last writer wins. A tombstone is the value `null`.
pub trait ExtrasReplica {
    /// Write `entries` (key, JSON text) as one tracked local transaction: one undo step with
    /// the body ops of the same command. Returns the update to send.
    fn set_extras(&mut self, entries: &[(String, Option<String>)]) -> Result<Vec<u8>, LiveError>;
    /// The JSON text of `key`, if the replica has it.
    fn extra(&self, key: &str) -> Option<String>;
    /// Every key the replica has.
    fn extras_keys(&self) -> Vec<String>;
}

/// The writes as the replica keeps them: JSON text, a tombstone as `null`.
pub fn as_entries(writes: &[Write]) -> Vec<(String, Option<String>)> {
    writes.iter().map(|(k, v)| (k.clone(), Some(v.to_string()))).collect()
}

/// Every value an [`ExtrasReplica`] holds, read back.
pub fn read_all(replica: &impl ExtrasReplica) -> BTreeMap<String, Value> {
    let raw: Vec<(String, String)> = replica.extras_keys().into_iter().filter_map(|k| Some((k.clone(), replica.extra(&k)?))).collect();
    extras::parse_all(raw.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// An in-memory [`ExtrasReplica`] that stands in for the R1 root in tests: an update is the
/// written entries as JSON, and [`MemExtras::receive`] takes one from another peer.
#[derive(Clone, Debug, Default)]
pub struct MemExtras {
    values: BTreeMap<String, String>,
}

impl MemExtras {
    /// Take another peer's update: the keys it wrote, in order.
    pub fn receive(&mut self, update: &[u8]) -> Result<Vec<String>, LiveError> {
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
    extras::diff(before, after).map_err(|why| MapError::Step { command: command.to_owned(), why })
}

impl LiveMap {
    /// The step's change from `before` to `after` (the whole document before and after the
    /// command `command` ran once): the body's ops on `live` and the `extras` writes. Nothing is
    /// refused for what it touches, only for what cannot be carried exactly ([`check_step`]) or
    /// for a missing client space.
    ///
    /// `live` must hold what `before` holds, as for [`LiveMap::local_updates`]. The `extras`
    /// writes are not applied to any replica here: write them with [`ExtrasReplica::set_extras`]
    /// ([`as_entries`]) and send that update with the body's.
    pub fn step_updates(&mut self, live: &mut LiveDoc, before: &Document, after: &Document, command: &str) -> Result<StepEdit, MapError> {
        let extras = check_step(before, after, command)?;
        if same_body(before, after) {
            return Ok(StepEdit { body: LocalEdit::default(), extras });
        }
        if self.space == 0 {
            return Err(MapError::NoSpace { command: command.to_owned() });
        }
        let body = self.body_ops(live, before, after);
        Ok(StepEdit { body, extras })
    }
}

/// Bring `doc` in line with `extras` keys another editor's step wrote, reading their values from
/// the replica: the remote side of a step (`BlockChange::Extra { key }` from R1). Keys go in
/// before the orders that name them. A value that does not read back is logged and skipped, the
/// same on every replica.
pub fn apply_extras(doc: &mut Document, replica: &impl ExtrasReplica, keys: &[String]) {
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
    extras::overlay(doc, values.iter().map(|(k, v)| (k.as_str(), v)));
}

/// The document a replica holds: `base` (the file as opened) with every `extras` value of the
/// replica over it, then the body from the shared blocks. The saver's document, a late joiner's,
/// a resync's.
pub fn document_with_extras(base: &Document, live: &LiveDoc, replica: &impl ExtrasReplica) -> Document {
    let mut doc = base.clone();
    let values = read_all(replica);
    extras::overlay(&mut doc, values.iter().map(|(k, v)| (k.as_str(), v)));
    crate::session::fill_body(&mut doc, live);
    doc
}

/// One step this editor made, for its Undo: the keys it wrote with the value each had before
/// and the value it wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct StepRecord {
    /// The step's `kind` ([`crate::gate::kind_of`]), for the refusal text.
    pub kind: &'static str,
    /// `(key, value before the step (None: not in extras), value the step wrote)`.
    pub keys: Vec<(String, Option<Value>, Value)>,
}

impl StepRecord {
    /// The record of `writes` made over `replica`'s values (read before the writes went in).
    pub fn new(kind: &'static str, writes: &[Write], before: &impl ExtrasReplica) -> StepRecord {
        let prior = |k: &str| before.extra(k).and_then(|t| serde_json::from_str(&t).ok());
        StepRecord { kind, keys: writes.iter().map(|(k, v)| (k.clone(), prior(k), v.clone())).collect() }
    }

    /// The writes that take the step's keys back, when nobody wrote one of them since:
    /// `Err(kind)` when someone else did, and the Undo must be refused ("This Undo would change
    /// {what}, which someone else has changed since.").
    ///
    /// A key that was not in `extras` before the step goes back to what the file has, read from
    /// `file` (the document as opened): a removal cannot be "no key", the file would win over it
    /// only until the next step wrote the key.
    pub fn undo(&self, now: &impl ExtrasReplica, file: &Document) -> Result<Vec<Write>, &'static str> {
        let current = |k: &str| now.extra(k).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if self.keys.iter().any(|(k, _, wrote)| current(k).as_ref() != Some(wrote)) {
            return Err(self.kind);
        }
        let from_file: BTreeMap<String, Value> = match extras::all(file) {
            Ok(all) => all.into_iter().collect(),
            Err(e) => {
                log::warn!("live: the file's values for an undo did not serialise: {e}");
                BTreeMap::new()
            }
        };
        Ok(self.keys.iter().map(|(k, was, _)| (k.clone(), was.clone().or_else(|| from_file.get(k).cloned()).unwrap_or(Value::Null))).collect())
    }
}

/// This editor's local edits, newest last, as the live Undo sees them: which were steps (so
/// Undo and Redo of them run as steps too). Kept beside craft-live's own undo count, edit for
/// edit.
#[derive(Clone, Debug, Default)]
pub struct StepHistory {
    undo: Vec<Option<StepRecord>>,
    redo: Vec<Option<StepRecord>>,
}

impl StepHistory {
    /// A local edit was shared: `Some` for a step.
    pub fn pushed(&mut self, step: Option<StepRecord>) {
        self.undo.push(step);
        self.redo.clear();
    }
    /// Whether Undo (`redo` false) or Redo now takes back a step.
    pub fn next_is_step(&self, redo: bool) -> bool {
        let stack = if redo { &self.redo } else { &self.undo };
        stack.last().is_some_and(Option::is_some)
    }
    /// The step Undo (or Redo) takes back now, if it is one.
    pub fn next(&self, redo: bool) -> Option<&StepRecord> {
        let stack = if redo { &self.redo } else { &self.undo };
        stack.last().and_then(Option::as_ref)
    }
    /// Undo (or Redo) went through: the edit moves to the other stack, its record inverted for
    /// the way back (`writes` the undo wrote).
    pub fn moved(&mut self, redo: bool, writes: &[Write]) {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some(edit) = from.pop() {
            let flipped = edit.map(|r| StepRecord {
                kind: r.kind,
                keys: r.keys.into_iter().zip(writes).map(|((k, _, wrote), (_, now))| (k, Some(wrote), now.clone())).collect(),
            });
            to.push(flipped);
        }
    }
    /// Forget everything: the link was set up again.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

/// The keys of `writes`, for a log line or a check.
pub fn keys_of(writes: &[Write]) -> HashSet<&str> {
    writes.iter().map(|(k, _)| k.as_str()).collect()
}
