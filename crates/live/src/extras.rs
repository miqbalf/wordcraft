//! Everything of a [`Document`] outside the body, as `extras` values: what a step shares besides
//! body ops.
//!
//! The shared document gets a third root, `extras` (collab-craft, lane R1): a map from a key to a
//! JSON value, the last writer wins, written only under the step lock. This module is WordCraft's
//! side of it: which key holds which part of the document ([`diff`]), and how a value goes back
//! into a document ([`apply`], [`overlay`]).
//!
//! # Keys
//!
//! | Document field | Key | Value |
//! |---|---|---|
//! | `last_section` | `sect` | the section, serde JSON |
//! | `settings`, `core`, `custom_props`, `sources` | `settings`, `core`, `props`, `sources` | serde JSON |
//! | `footnote_separators`, `endnote_separators` | `fsep`, `esep` | serde JSON |
//! | `revisions`, `glossary`, `fit_state` | `rev`, `glossary`, `fit` | serde JSON |
//! | `styles` | `style/<id>` per style, `style/_defaults` | a style; the sheet's defaults and the styles' order |
//! | `numbering` | `num/a/<id>`, `num/n/<id>`, `num/_order` | a list definition; a list; both orders |
//! | `parts` | `part/<id>` | a story (header, footer, note, text box) |
//! | `comments` | `cmt/<id>` | a comment |
//! | `media` | `media/<key>` | the bytes, base64; over [`INLINE_MAX`] a [`BlobRef`] |
//! | `passthrough` | `pass/<name>` | the bytes, base64; over [`INLINE_MAX`] a [`BlobRef`] |
//!
//! A removed entry is written as `null`, a tombstone, never left out: the rule for every key is
//! that **the file is the truth for a key until the key exists in `extras`; after that the value
//! in `extras` wins** ([`overlay`]), so a removal must be a value.
//!
//! Small keys keep each step small: a step that changes one style sends that style. An entry is
//! named by its id; when a file has two entries with one id, the second is `<id>#1`, the third
//! `<id>#2` (a `#` or `%` in an id is escaped as `%23`, `%25`, and a leading `_` as `%5F`, so no
//! id can name an order key such as `style/_defaults`).
//!
//! # Order
//!
//! Every replica applies a set of values in one **canonical order** ([`canonical`]): entries and
//! whole values first, ascending by key and occurrence (`X`, `X#1`, `X#2`, … `X#10`, as numbers),
//! then removals of list entries, descending by occurrence, then the order keys. [`diff`]
//! returns its writes in that order and checks itself in it; [`overlay`] (a late joiner, a
//! resync, the saver) and [`crate::step::apply_extras`] (a remote step) sort into it, so the
//! order values arrive in never matters.
//!
//! # Bytes
//!
//! A picture or kept part over [`INLINE_MAX`] goes to the live blob store ([`BlobStore`]) and
//! only its [`BlobRef`] is written. A picture a changed body paragraph shows travels with that
//! paragraph (its `"md"` attribute, W12), so it is not written again here (`Opts::carried`).
//!
//! A value too large for any part of a step (design 12, review G-2) goes to the blob store as
//! its JSON text and is written as `{"valueBlob": <BlobRef>}` ([`blob_value`]); every reader
//! takes it back first ([`resolve`]).
//!
//! The rules for the store (review G-3): an upload that fails is an error, never bytes written
//! inline over the cap instead ([`ExtrasError::Upload`]); bytes read back must match their
//! sha256; and a reference the store cannot resolve yet is [`ExtrasError::BlobMissing`], which a
//! reader keeps and tries again ([`unresolved`]), never a value silently left out.
//!
//! # Total
//!
//! [`diff`] checks its own result: it applies the values it found to a copy of `before` and
//! compares that with `after`, field by field ([`Document::changed_outside_body`] and
//! `fit_state`). A change it cannot carry exactly is an error ([`ExtrasError`]), never a value
//! that would leave the other editors with a different document. A new `Document` field that
//! `changed_outside_body` learns but this module does not makes that check fail, and the
//! command sweep (`tests/it/step.rs`) with it.
//!
//! The document's kept file markup ([`Document::kept`]) is not touched: no reader fills it in
//! this build, and a writer that used it would use it only while the content still matches the
//! fingerprint it was kept under (`wordcraft_doc::kept`), so a value applied here can never be
//! written back as the stale markup of the file (test `kept_markup_never_outlives_a_remote_value`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wordcraft_doc::numbering::{AbstractNum, Num};
use wordcraft_doc::{Document, Style, StyleSheet};
use wordcraft_engine::cmd::insert::{base64_decode, base64_encode};

/// The shape of the `extras` values. Bump it when the JSON of any value changes shape (a field
/// renamed, a type changed): WordCraft names `wordcraft/2_x<EXTRAS_FORMAT>` as its replica schema
/// ([`schema`]), so the relay never lets two builds that read the values differently into one
/// room. The golden test `extras_shape_is_pinned` fails when the shape moves without a bump.
///
/// 2: a leading `_` in an id is escaped (`%5F`); bytes over [`INLINE_MAX`] are a [`BlobRef`].
/// 3: a value too large for a step's part is a `{"valueBlob": <BlobRef>}` ([`blob_value`]); the
/// type pin covers `wordcraft-geom` too.
pub const EXTRAS_FORMAT: u32 = 3;

/// The replica schema WordCraft names in its handshake once steps are on: `wordcraft/2_x<N>`,
/// `N` being [`EXTRAS_FORMAT`].
pub fn schema() -> String {
    format!("wordcraft/2_x{EXTRAS_FORMAT}")
}

/// One `extras` write: a key and its new value, `null` for a removed entry.
pub type Write = (String, Value);

pub const SECTION: &str = "sect";
pub const SETTINGS: &str = "settings";
pub const CORE: &str = "core";
pub const PROPS: &str = "props";
pub const SOURCES: &str = "sources";
pub const FOOTNOTE_SEPARATORS: &str = "fsep";
pub const ENDNOTE_SEPARATORS: &str = "esep";
pub const REVISIONS: &str = "rev";
pub const GLOSSARY: &str = "glossary";
pub const FIT: &str = "fit";
pub const STYLE: &str = "style/";
pub const STYLE_DEFAULTS: &str = "style/_defaults";
pub const ABSTRACT_NUM: &str = "num/a/";
pub const NUM: &str = "num/n/";
pub const NUM_ORDER: &str = "num/_order";
pub const PART: &str = "part/";
pub const COMMENT: &str = "cmt/";
pub const MEDIA: &str = "media/";
pub const PASSTHROUGH: &str = "pass/";

/// The largest picture or kept part written inline (base64); a larger one goes to the live blob
/// store and only its [`BlobRef`] is written (design 2.8).
pub const INLINE_MAX: usize = 256 * 1024;

/// Bytes kept in the live blob store, as an `extras` value names them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    /// The bytes' sha256, lowercase hex.
    pub sha256: String,
    pub len: u64,
    pub mime: String,
}

impl BlobRef {
    /// The reference of `bytes`.
    pub fn of(bytes: &[u8], mime: &str) -> BlobRef {
        use sha2::{Digest, Sha256};
        let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        BlobRef { sha256: hex, len: bytes.len() as u64, mime: mime.to_owned() }
    }
}

/// The live blob store (a shared collab-craft lane): bytes put once, by content, before the step
/// sends their [`BlobRef`]; every replica reads them back by it. [`NoBlobs`] has none (bytes stay
/// inline), [`MemBlobs`] is the in-memory stand-in for tests.
pub trait BlobStore {
    /// Keep `bytes`; their reference.
    fn put(&self, bytes: &Arc<Vec<u8>>, mime: &str) -> Result<BlobRef, String>;
    /// The bytes `blob` names, when the store has them now. The caller checks them against the
    /// reference's sha256 ([`fetch`]).
    fn get(&self, blob: &BlobRef) -> Option<Arc<Vec<u8>>>;
    /// Whether there is a store at all. Without one every value is written inline; with one, an
    /// upload that fails is an error, never an inline value instead.
    fn available(&self) -> bool {
        true
    }
}

/// The bytes `blob` names, read from `blobs` and checked against its sha256 and length: `None`
/// while the store does not have them, or has other bytes under that name.
pub fn fetch(blobs: &dyn BlobStore, blob: &BlobRef) -> Option<Arc<Vec<u8>>> {
    let bytes = blobs.get(blob)?;
    let r = BlobRef::of(&bytes, &blob.mime);
    if r.sha256 == blob.sha256 && r.len == blob.len {
        Some(bytes)
    } else {
        log::warn!("live: the blob store gave other bytes for {}", blob.sha256);
        None
    }
}

/// How many times an upload is tried before the step fails ([`ExtrasError::Upload`]).
pub const UPLOAD_TRIES: usize = 2;

/// Keep `bytes` in `blobs`, tried [`UPLOAD_TRIES`] times.
fn upload(blobs: &dyn BlobStore, bytes: &Arc<Vec<u8>>, mime: &str) -> Result<BlobRef, ExtrasError> {
    let mut why = String::new();
    for _ in 0..UPLOAD_TRIES {
        match blobs.put(bytes, mime) {
            Ok(r) => return Ok(r),
            Err(e) => why = e,
        }
    }
    Err(ExtrasError::Upload(why))
}

/// The key of a value kept in the blob store as its JSON text ([`blob_value`]).
pub const VALUE_BLOB: &str = "valueBlob";

/// `value` kept in the blob store as its JSON text, written as `{"valueBlob": <BlobRef>}`: for a
/// value no part of a step can hold.
pub fn blob_value(value: &Value, blobs: &dyn BlobStore) -> Result<Value, ExtrasError> {
    if !blobs.available() {
        return Err(ExtrasError::Upload("no blob store".to_owned()));
    }
    let text = Arc::new(value.to_string().into_bytes());
    let r = upload(blobs, &text, "application/json")?;
    Ok(json!({ VALUE_BLOB: r }))
}

/// The value a `{"valueBlob": …}` names, read back from `blobs`; any other value as it is.
pub fn resolve<'v>(key: &str, value: &'v Value, blobs: &dyn BlobStore) -> Result<std::borrow::Cow<'v, Value>, ExtrasError> {
    let Some(r) = value_blob(value) else { return Ok(std::borrow::Cow::Borrowed(value)) };
    let r: BlobRef = from_json(key, r)?;
    let bytes = fetch(blobs, &r).ok_or_else(|| ExtrasError::BlobMissing { key: key.to_owned() })?;
    serde_json::from_slice(&bytes).map(std::borrow::Cow::Owned).map_err(|e| ExtrasError::Read { key: key.to_owned(), why: e.to_string() })
}

fn value_blob(value: &Value) -> Option<&Value> {
    match value {
        Value::Object(m) if m.len() == 1 => m.get(VALUE_BLOB),
        _ => None,
    }
}

/// The keys of `values` that name blobs the store cannot give back now (not there yet, or other
/// bytes): what a replica must wait for, and try again, before it shows or saves them.
pub fn unresolved<'a>(values: impl IntoIterator<Item = (&'a str, &'a Value)>, blobs: &dyn BlobStore) -> Vec<String> {
    values
        .into_iter()
        .filter(|(k, v)| {
            let blob = value_blob(v).or_else(|| (k.starts_with(MEDIA) || k.starts_with(PASSTHROUGH)).then_some(*v).filter(|v| v.is_object()));
            blob.and_then(|b| serde_json::from_value::<BlobRef>(b.clone()).ok()).is_some_and(|r| fetch(blobs, &r).is_none())
        })
        .map(|(k, _)| k.to_owned())
        .collect()
}

/// No blob store: every value is written inline.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoBlobs;

impl BlobStore for NoBlobs {
    fn put(&self, _: &Arc<Vec<u8>>, _: &str) -> Result<BlobRef, String> {
        Err("no blob store".to_owned())
    }
    fn get(&self, _: &BlobRef) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn available(&self) -> bool {
        false
    }
}

/// An in-memory blob store, shared by the clones of one value: the room's store in tests.
#[derive(Clone, Debug, Default)]
pub struct MemBlobs(Arc<Mutex<HashMap<String, Arc<Vec<u8>>>>>);

impl MemBlobs {
    /// How many distinct blobs it holds.
    pub fn len(&self) -> usize {
        self.0.lock().map_or(0, |m| m.len())
    }
    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl BlobStore for MemBlobs {
    fn put(&self, bytes: &Arc<Vec<u8>>, mime: &str) -> Result<BlobRef, String> {
        let r = BlobRef::of(bytes, mime);
        self.0.lock().map_err(|_| "blob store poisoned".to_owned())?.insert(r.sha256.clone(), bytes.clone());
        Ok(r)
    }
    fn get(&self, blob: &BlobRef) -> Option<Arc<Vec<u8>>> {
        self.0.lock().ok()?.get(&blob.sha256).filter(|b| b.len() as u64 == blob.len).cloned()
    }
}

/// How [`diff_with`] and [`value_of`] write values.
#[derive(Clone, Copy)]
pub struct Opts<'a> {
    /// Where bytes over `inline_max` go.
    pub blobs: &'a dyn BlobStore,
    /// The largest bytes written inline.
    pub inline_max: usize,
    /// Media keys the step's body ops carry already (a changed paragraph's `"md"`): no value is
    /// written for them.
    pub carried: Option<&'a HashSet<String>>,
}

impl Opts<'static> {
    /// Inline bytes, no blob store, nothing carried.
    pub fn plain() -> Opts<'static> {
        Opts { blobs: &NoBlobs, inline_max: INLINE_MAX, carried: None }
    }
}

/// Why a change outside the body could not be turned into `extras` values, or a value could not
/// be read back. Nothing was written when it is returned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExtrasError {
    /// A part of the document did not serialise.
    #[error("{0} did not serialise")]
    Write(String),
    /// A value did not read back as the part its key names.
    #[error("extras value {key} did not read back: {why}")]
    Read { key: String, why: String },
    /// No part of the document has this key.
    #[error("unknown extras key {0}")]
    UnknownKey(String),
    /// The values found would not rebuild the document exactly: the field named still differs.
    #[error("the extras values do not carry the change to {0} exactly")]
    NotExact(&'static str),
    /// The blob store did not take bytes (review G-3): nothing is sent, and they never go
    /// inline instead.
    #[error("the blob store did not take the bytes: {0}")]
    Upload(String),
    /// The blob store does not have the bytes a value names yet (or gave other bytes): the
    /// reader waits and tries again.
    #[error("extras value {key} names a blob the store does not have yet")]
    BlobMissing { key: String },
}

fn to_json<T: Serialize>(v: &T, what: &str) -> Result<Value, ExtrasError> {
    serde_json::to_value(v).map_err(|e| ExtrasError::Write(format!("{what}: {e}")))
}

fn from_json<T: DeserializeOwned>(key: &str, v: &Value) -> Result<T, ExtrasError> {
    serde_json::from_value(v.clone()).map_err(|e| ExtrasError::Read { key: key.to_owned(), why: e.to_string() })
}

/// A whole value, or its type's default for a tombstone.
fn whole<T: DeserializeOwned + Default>(key: &str, v: &Value) -> Result<T, ExtrasError> {
    if v.is_null() { Ok(T::default()) } else { from_json(key, v) }
}

/// An id as it goes in a key: `%` and `#` escaped, so the occurrence suffix stays unambiguous,
/// and a leading `_`, so no id names an order key (`style/_defaults`).
fn escape(id: &str) -> String {
    let out = id.replace('%', "%25").replace('#', "%23");
    match out.strip_prefix('_') {
        Some(rest) => format!("%5F{rest}"),
        None => out,
    }
}

/// The name of each entry of a list, in order: its escaped id, then `#n` for the nth repeat.
fn idents<T>(items: &[T], id: impl Fn(&T) -> String) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    items
        .iter()
        .map(|t| {
            let base = escape(&id(t));
            let n = seen.entry(base.clone()).or_insert(0);
            let out = if *n == 0 { base } else { format!("{base}#{n}") };
            *n += 1;
            out
        })
        .collect()
}

/// The writes that take list `before` to `after`, entry by entry under `prefix`, and whether the
/// entries' order changed (or one came or went), which the caller writes in its order key.
fn list_diff<T: Serialize + PartialEq>(
    prefix: &str,
    before: &[T],
    after: &[T],
    id: impl Fn(&T) -> String,
    out: &mut Vec<Write>,
) -> Result<bool, ExtrasError> {
    let (bi, ai) = (idents(before, &id), idents(after, &id));
    let old: HashMap<&str, &T> = bi.iter().map(String::as_str).zip(before).collect();
    let new: HashMap<&str, &T> = ai.iter().map(String::as_str).zip(after).collect();
    for (name, item) in ai.iter().zip(after) {
        if old.get(name.as_str()).is_none_or(|was| *was != item) {
            out.push((format!("{prefix}{name}"), to_json(item, prefix)?));
        }
    }
    for name in &bi {
        if !new.contains_key(name.as_str()) {
            out.push((format!("{prefix}{name}"), Value::Null));
        }
    }
    Ok(bi != ai)
}

/// Put entry `name` of a list: replace it, add it at the end, or (`null`) take it out. In the
/// canonical order ([`canonical`]) a new `X#n` always follows `X#(n-1)`, and removals run from
/// the last occurrence down, so no removal renames an entry a later value names. A damaged set
/// (a gap) is still applied the same way on every replica.
fn list_put<T: DeserializeOwned>(key: &str, items: &mut Vec<T>, name: &str, v: &Value, id: impl Fn(&T) -> String) -> Result<(), ExtrasError> {
    let at = idents(items, &id).iter().position(|n| n == name);
    match (at, v.is_null()) {
        (Some(i), true) => {
            items.remove(i);
        }
        (None, true) => {}
        (Some(i), false) => {
            if let Some(slot) = items.get_mut(i) {
                *slot = from_json(key, v)?;
            }
        }
        (None, false) => items.push(from_json(key, v)?),
    }
    Ok(())
}

/// Order a list's entries by `order` (their names); entries it does not name keep their order
/// after those it does.
fn list_order<T>(items: &mut Vec<T>, order: &[String], id: impl Fn(&T) -> String) {
    let names = idents(items, &id);
    let rank: HashMap<&str, usize> = order.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut keyed: Vec<(usize, usize, T)> = std::mem::take(items)
        .into_iter()
        .zip(names)
        .enumerate()
        .map(|(i, (t, n))| (rank.get(n.as_str()).copied().unwrap_or(usize::MAX), i, t))
        .collect();
    keyed.sort_by_key(|(r, i, _)| (*r, *i));
    *items = keyed.into_iter().map(|(_, _, t)| t).collect();
}

fn style_id(s: &Style) -> String {
    s.id.clone()
}
fn abstract_id(a: &AbstractNum) -> String {
    a.id.to_string()
}
fn num_id(n: &Num) -> String {
    n.id.to_string()
}

/// The style sheet's own fields (all but its styles) and the styles' order.
fn sheet_defaults(sheet: &StyleSheet) -> Result<Value, ExtrasError> {
    let StyleSheet { default_chr, default_para, default_para_present, styles, latent_styles } = sheet;
    Ok(json!({
        "defaultChr": to_json(default_chr, "styles")?,
        "defaultPara": to_json(default_para, "styles")?,
        "defaultParaPresent": default_para_present,
        "latentStyles": latent_styles,
        "order": idents(styles, style_id),
    }))
}

fn put_sheet_defaults(key: &str, sheet: &mut StyleSheet, v: &Value) -> Result<(), ExtrasError> {
    let field = |name: &str| v.get(name).cloned().unwrap_or(Value::Null);
    sheet.default_chr = whole(key, &field("defaultChr"))?;
    sheet.default_para = whole(key, &field("defaultPara"))?;
    sheet.default_para_present = whole(key, &field("defaultParaPresent"))?;
    sheet.latent_styles = whole(key, &field("latentStyles"))?;
    let order: Vec<String> = whole(key, &field("order"))?;
    list_order(&mut sheet.styles, &order, style_id);
    Ok(())
}

/// The media type of a part named `name`, by its extension.
fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "emf" => "image/emf",
        "wmf" => "image/wmf",
        "xml" | "rels" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// Bytes as a value: base64 up to `opts.inline_max` (or when there is no blob store), else the
/// [`BlobRef`] of a copy in the blob store. An upload that fails is an error: the bytes never go
/// inline over the cap instead (review G-3).
fn bytes_value(name: &str, b: &Arc<Vec<u8>>, opts: Opts<'_>) -> Result<Value, ExtrasError> {
    if b.len() > opts.inline_max && opts.blobs.available() {
        let r = upload(opts.blobs, b, mime_of(name))?;
        return to_json(&r, name);
    }
    Ok(Value::String(base64_encode(b)))
}

fn bytes_of(key: &str, v: &Value, blobs: &dyn BlobStore) -> Result<Arc<Vec<u8>>, ExtrasError> {
    let bad = |why: &str| ExtrasError::Read { key: key.to_owned(), why: why.to_owned() };
    match v {
        Value::String(s) => base64_decode(s).map(Arc::new).ok_or_else(|| bad("not base64")),
        Value::Object(_) => {
            let r: BlobRef = from_json(key, v)?;
            fetch(blobs, &r).ok_or_else(|| ExtrasError::BlobMissing { key: key.to_owned() })
        }
        _ => Err(bad("not bytes")),
    }
}

/// Writes for a map field: each changed entry, `null` for each removed one.
fn map_diff<K: Ord + ToString, V>(
    prefix: &str,
    before: &BTreeMap<K, V>,
    after: &BTreeMap<K, V>,
    same: impl Fn(&V, &V) -> bool,
    value: impl Fn(&V) -> Result<Value, ExtrasError>,
    out: &mut Vec<Write>,
) -> Result<(), ExtrasError> {
    for (k, v) in after {
        if before.get(k).is_none_or(|was| !same(was, v)) {
            out.push((format!("{prefix}{}", k.to_string()), value(v)?));
        }
    }
    for k in before.keys() {
        if !after.contains_key(k) {
            out.push((format!("{prefix}{}", k.to_string()), Value::Null));
        }
    }
    Ok(())
}

/// Writes for a map of bytes: each changed entry not `carried`, `null` for each removed one.
fn bytes_diff(
    prefix: &str,
    before: &BTreeMap<String, Arc<Vec<u8>>>,
    after: &BTreeMap<String, Arc<Vec<u8>>>,
    carried: impl Fn(&str) -> bool,
    opts: Opts<'_>,
    out: &mut Vec<Write>,
) -> Result<(), ExtrasError> {
    for (k, b) in after {
        let same = before.get(k).is_some_and(|was| Arc::ptr_eq(was, b) || was == b);
        if !same && !carried(k) {
            out.push((format!("{prefix}{k}"), bytes_value(k, b, opts)?));
        }
    }
    for k in before.keys() {
        if !after.contains_key(k) {
            out.push((format!("{prefix}{k}"), Value::Null));
        }
    }
    Ok(())
}

/// A whole field's write when it changed.
fn whole_diff<T: Serialize + PartialEq>(key: &str, before: &T, after: &T, out: &mut Vec<Write>) -> Result<(), ExtrasError> {
    if before != after {
        out.push((key.to_owned(), to_json(after, key)?));
    }
    Ok(())
}

/// The `extras` writes that take everything of `before` outside the body to what `after` has,
/// in an order [`apply`] can take them one by one. Empty when nothing outside the body changed.
///
/// Checked: the writes applied to `before` give `after`'s fields exactly, or this is an error
/// and nothing must be sent (see the [module documentation](self)).
pub fn diff(before: &Document, after: &Document) -> Result<Vec<Write>, ExtrasError> {
    diff_with(before, after, Opts::plain())
}

/// [`diff`] with bytes over `opts.inline_max` in the blob store, and without the pictures the
/// body's ops carry. The writes come in the canonical order ([`canonical`]).
pub fn diff_with(before: &Document, after: &Document, opts: Opts<'_>) -> Result<Vec<Write>, ExtrasError> {
    let mut writes = raw_diff(before, after, opts)?;
    if writes.is_empty() {
        return Ok(writes);
    }
    canonical(&mut writes);
    // The check runs on a copy of everything but the body, which `extras` never touches.
    let mut probe = outside_body(before);
    for (key, value) in &writes {
        apply_with(&mut probe, key, value, opts.blobs)?;
    }
    // Whether Track Changes is paused is this window's own (never in a value, review C-1, R2-2):
    // a `settings` value carries the file's, and the probe is put back to the window's.
    crate::session::keep_tracking_pause(&mut probe, before.settings.track_changes_paused);
    // What the body carries reaches every replica with the body (`take_media`).
    for key in opts.carried.into_iter().flatten() {
        if let Some(b) = after.media.get(key) {
            probe.media.entry(key.clone()).or_insert_with(|| b.clone());
        }
    }
    if let Some(field) = probe.changed_outside_body(after) {
        return Err(ExtrasError::NotExact(field));
    }
    if probe.fit_state != after.fit_state {
        return Err(ExtrasError::NotExact("fit_state"));
    }
    Ok(writes)
}

/// Whether anything [`diff`] carries differs between the two documents.
pub fn changed(before: &Document, after: &Document) -> bool {
    before.changed_outside_body(after).is_some() || before.fit_state != after.fit_state
}

/// A copy of `doc` without its body: what [`apply`] reads and writes.
fn outside_body(doc: &Document) -> Document {
    let mut out = Document::default();
    out.body.clear();
    copy_outside_body(doc, &mut out);
    out
}

/// Every part of `from` that `extras` carries, into `to`; the body and the media naming are kept.
fn copy_outside_body(from: &Document, to: &mut Document) {
    to.last_section = from.last_section.clone();
    to.parts = from.parts.clone();
    to.styles = from.styles.clone();
    to.numbering = from.numbering.clone();
    to.comments = from.comments.clone();
    to.revisions = from.revisions.clone();
    to.settings = from.settings.clone();
    to.core = from.core.clone();
    to.sources = from.sources.clone();
    to.custom_props = from.custom_props.clone();
    to.footnote_separators = from.footnote_separators.clone();
    to.endnote_separators = from.endnote_separators.clone();
    to.media = from.media.clone();
    to.passthrough = from.passthrough.clone();
    to.glossary = from.glossary.clone();
    to.kept = from.kept.clone();
    to.fit_state = from.fit_state.clone();
}

/// `doc`'s parts outside the body put back to `base`'s (the file as opened), then every value
/// of `values` over them ([`overlay_with`]): what a replica holds outside the body. The body is
/// kept. For a resync, a reset and the saver. Returns the keys skipped.
pub fn rebuild_outside_body<'a>(
    doc: &mut Document,
    base: &Document,
    values: impl IntoIterator<Item = (&'a str, &'a Value)>,
    blobs: &dyn BlobStore,
) -> Vec<String> {
    copy_outside_body(base, doc);
    overlay_with(doc, values, blobs)
}

fn raw_diff(before: &Document, after: &Document, opts: Opts<'_>) -> Result<Vec<Write>, ExtrasError> {
    let mut out = Vec::new();
    whole_diff(SECTION, &before.last_section, &after.last_section, &mut out)?;
    // The settings go as the file has them (review R2-2): Track Changes paused is this window's
    // own, and a value that carried it off would turn Track Changes off in every copy built
    // from the room (the unmerged copy, the saved file).
    whole_diff(SETTINGS, &before.as_file().settings, &after.as_file().settings, &mut out)?;
    whole_diff(CORE, &before.core, &after.core, &mut out)?;
    whole_diff(PROPS, &before.custom_props, &after.custom_props, &mut out)?;
    whole_diff(SOURCES, &before.sources, &after.sources, &mut out)?;
    whole_diff(FOOTNOTE_SEPARATORS, &before.footnote_separators, &after.footnote_separators, &mut out)?;
    whole_diff(ENDNOTE_SEPARATORS, &before.endnote_separators, &after.endnote_separators, &mut out)?;
    whole_diff(REVISIONS, &before.revisions, &after.revisions, &mut out)?;
    whole_diff(FIT, &before.fit_state, &after.fit_state, &mut out)?;
    if before.glossary != after.glossary {
        out.push((GLOSSARY.to_owned(), to_json(&after.glossary, GLOSSARY)?));
    }
    if !Arc::ptr_eq(&before.styles, &after.styles) && before.styles != after.styles {
        let (b, a) = (&*before.styles, &*after.styles);
        let reordered = list_diff(STYLE, &b.styles, &a.styles, style_id, &mut out)?;
        let defaults = |s: &StyleSheet| (s.default_chr.clone(), s.default_para.clone(), s.default_para_present, s.latent_styles.clone());
        if reordered || defaults(b) != defaults(a) {
            out.push((STYLE_DEFAULTS.to_owned(), sheet_defaults(a)?));
        }
    }
    if !Arc::ptr_eq(&before.numbering, &after.numbering) && before.numbering != after.numbering {
        let (b, a) = (&*before.numbering, &*after.numbering);
        let r1 = list_diff(ABSTRACT_NUM, &b.abstracts, &a.abstracts, abstract_id, &mut out)?;
        let r2 = list_diff(NUM, &b.nums, &a.nums, num_id, &mut out)?;
        if r1 || r2 {
            out.push((NUM_ORDER.to_owned(), json!({"abstracts": idents(&a.abstracts, abstract_id), "nums": idents(&a.nums, num_id)})));
        }
    }
    map_diff(PART, &before.parts, &after.parts, |x, y| x == y, |p| to_json(p, PART), &mut out)?;
    map_diff(COMMENT, &before.comments, &after.comments, |x, y| x == y, |c| to_json(c, COMMENT), &mut out)?;
    let carried = |name: &str| opts.carried.is_some_and(|c| c.contains(name));
    bytes_diff(MEDIA, &before.media, &after.media, carried, opts, &mut out)?;
    bytes_diff(PASSTHROUGH, &before.passthrough, &after.passthrough, |_| false, opts, &mut out)?;
    Ok(out)
}

/// Put one `extras` value into `doc`: the part its key names becomes `value` (`null`: the entry
/// is removed, or a whole field goes back to its default). The body and the kept file markup
/// are not touched.
pub fn apply(doc: &mut Document, key: &str, value: &Value) -> Result<(), ExtrasError> {
    apply_with(doc, key, value, &NoBlobs)
}

/// [`apply`], reading a [`BlobRef`] (and a value kept as a blob, [`resolve`]) from `blobs`.
pub fn apply_with(doc: &mut Document, key: &str, value: &Value, blobs: &dyn BlobStore) -> Result<(), ExtrasError> {
    let value = &*resolve(key, value, blobs)?;
    match key {
        SECTION => doc.last_section = whole(key, value)?,
        SETTINGS => doc.settings = whole(key, value)?,
        CORE => doc.core = whole(key, value)?,
        PROPS => doc.custom_props = whole(key, value)?,
        SOURCES => doc.sources = whole(key, value)?,
        FOOTNOTE_SEPARATORS => doc.footnote_separators = whole(key, value)?,
        ENDNOTE_SEPARATORS => doc.endnote_separators = whole(key, value)?,
        REVISIONS => doc.revisions = whole(key, value)?,
        GLOSSARY => doc.glossary = whole(key, value)?,
        FIT => doc.fit_state = whole(key, value)?,
        STYLE_DEFAULTS => put_sheet_defaults(key, Arc::make_mut(&mut doc.styles), value)?,
        NUM_ORDER => {
            let order = |name: &str| -> Result<Vec<String>, ExtrasError> { whole(key, &value.get(name).cloned().unwrap_or(Value::Null)) };
            let (abstracts, nums) = (order("abstracts")?, order("nums")?);
            let n = Arc::make_mut(&mut doc.numbering);
            list_order(&mut n.abstracts, &abstracts, abstract_id);
            list_order(&mut n.nums, &nums, num_id);
        }
        _ => {
            if let Some(name) = key.strip_prefix(STYLE) {
                list_put(key, &mut Arc::make_mut(&mut doc.styles).styles, name, value, style_id)?;
            } else if let Some(name) = key.strip_prefix(ABSTRACT_NUM) {
                list_put(key, &mut Arc::make_mut(&mut doc.numbering).abstracts, name, value, abstract_id)?;
            } else if let Some(name) = key.strip_prefix(NUM) {
                list_put(key, &mut Arc::make_mut(&mut doc.numbering).nums, name, value, num_id)?;
            } else if let Some(id) = key.strip_prefix(PART) {
                let id: u32 = id.parse().map_err(|_| ExtrasError::UnknownKey(key.to_owned()))?;
                if value.is_null() {
                    doc.parts.remove(&id);
                } else {
                    doc.parts.insert(id, from_json(key, value)?);
                }
            } else if let Some(id) = key.strip_prefix(COMMENT) {
                let id: u32 = id.parse().map_err(|_| ExtrasError::UnknownKey(key.to_owned()))?;
                if value.is_null() {
                    doc.comments.remove(&id);
                } else {
                    doc.comments.insert(id, from_json(key, value)?);
                }
            } else if let Some(name) = key.strip_prefix(MEDIA) {
                if value.is_null() {
                    doc.media.remove(name);
                } else {
                    doc.media.insert(name.to_owned(), bytes_of(key, value, blobs)?);
                }
            } else if let Some(name) = key.strip_prefix(PASSTHROUGH) {
                if value.is_null() {
                    doc.passthrough.remove(name);
                } else {
                    doc.passthrough.insert(name.to_owned(), bytes_of(key, value, blobs)?);
                }
            } else {
                return Err(ExtrasError::UnknownKey(key.to_owned()));
            }
        }
    }
    Ok(())
}

/// Whether `key` orders entries [`apply`] puts under other keys, so it goes after them.
fn orders(key: &str) -> bool {
    key == STYLE_DEFAULTS || key == NUM_ORDER
}

/// Whether `key` names an entry of a list (styles, list definitions, lists), whose occurrence
/// suffix depends on the entries before it.
fn list_entry(key: &str) -> bool {
    !orders(key) && [STYLE, ABSTRACT_NUM, NUM].iter().any(|p| key.starts_with(p))
}

/// Where a value goes in the canonical order: entries and whole values first (by base key, then
/// occurrence as a number), then removals of list entries (by base key, last occurrence first),
/// then the order keys.
fn canonical_rank<'a>(key: &'a str, value: &Value) -> (u8, &'a str, i64) {
    if orders(key) {
        return (3, key, 0);
    }
    let (base, n) = match key.rsplit_once('#') {
        Some((base, n)) if list_entry(key) => (base, n.parse::<i64>().unwrap_or(i64::MAX)),
        _ => (key, 0),
    };
    if value.is_null() && list_entry(key) { (2, base, -n) } else { (1, base, n) }
}

/// Sort values into the canonical order every replica applies them in (see the
/// [module documentation](self)).
pub fn canonical<K: AsRef<str>, V: std::borrow::Borrow<Value>>(values: &mut [(K, V)]) {
    values.sort_by(|(a, x), (b, y)| canonical_rank(a.as_ref(), x.borrow()).cmp(&canonical_rank(b.as_ref(), y.borrow())));
}

/// Put every `extras` value of a replica into `doc` (the file as opened, or a copy of it): the
/// rebuild of a late joiner, a resync, the saver's document. Entries go in before the orders
/// that name them. A value that does not read back is skipped and logged, the same on every
/// replica, so they still agree; the keys skipped are returned.
pub fn overlay<'a>(doc: &mut Document, extras: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Vec<String> {
    overlay_with(doc, extras, &NoBlobs)
}

/// [`overlay`], reading a [`BlobRef`] from `blobs`. Values go in the canonical order
/// ([`canonical`]), whatever order they come in.
pub fn overlay_with<'a>(doc: &mut Document, extras: impl IntoIterator<Item = (&'a str, &'a Value)>, blobs: &dyn BlobStore) -> Vec<String> {
    let mut all: Vec<(&str, &Value)> = extras.into_iter().collect();
    canonical(&mut all);
    let mut skipped = Vec::new();
    for (key, value) in all {
        if let Err(e) = apply_with(doc, key, value, blobs) {
            log::warn!("live: {e}");
            skipped.push(key.to_owned());
        }
    }
    skipped
}

/// A map of `extras` values as JSON text, the form the replica keeps them in, read into values.
/// Text that is not JSON is skipped and logged.
pub fn parse_all<'a>(raw: impl IntoIterator<Item = (&'a str, &'a str)>) -> BTreeMap<String, Value> {
    raw.into_iter()
        .filter_map(|(k, v)| match serde_json::from_str(v) {
            Ok(v) => Some((k.to_owned(), v)),
            Err(e) => {
                log::warn!("live: extras value {k} is not JSON: {e}");
                None
            }
        })
        .collect()
}

/// Every `extras` value `doc` would have if each part of it had been written by a step: the
/// whole document outside the body as `extras`. [`overlay`] of these onto any document gives
/// `doc`'s parts outside the body.
pub fn all(doc: &Document) -> Result<Vec<Write>, ExtrasError> {
    all_with(doc, Opts::plain())
}

/// [`all`] with bytes over `opts.inline_max` in the blob store.
pub fn all_with(doc: &Document, opts: Opts<'_>) -> Result<Vec<Write>, ExtrasError> {
    let mut out = vec![
        (SECTION.to_owned(), to_json(&doc.last_section, SECTION)?),
        (SETTINGS.to_owned(), to_json(&doc.settings, SETTINGS)?),
        (CORE.to_owned(), to_json(&doc.core, CORE)?),
        (PROPS.to_owned(), to_json(&doc.custom_props, PROPS)?),
        (SOURCES.to_owned(), to_json(&doc.sources, SOURCES)?),
        (FOOTNOTE_SEPARATORS.to_owned(), to_json(&doc.footnote_separators, FOOTNOTE_SEPARATORS)?),
        (ENDNOTE_SEPARATORS.to_owned(), to_json(&doc.endnote_separators, ENDNOTE_SEPARATORS)?),
        (REVISIONS.to_owned(), to_json(&doc.revisions, REVISIONS)?),
        (GLOSSARY.to_owned(), to_json(&doc.glossary, GLOSSARY)?),
        (FIT.to_owned(), to_json(&doc.fit_state, FIT)?),
        (STYLE_DEFAULTS.to_owned(), sheet_defaults(&doc.styles)?),
        (NUM_ORDER.to_owned(), json!({"abstracts": idents(&doc.numbering.abstracts, abstract_id), "nums": idents(&doc.numbering.nums, num_id)})),
    ];
    for (name, s) in idents(&doc.styles.styles, style_id).into_iter().zip(&doc.styles.styles) {
        out.push((format!("{STYLE}{name}"), to_json(s, STYLE)?));
    }
    for (name, a) in idents(&doc.numbering.abstracts, abstract_id).into_iter().zip(&doc.numbering.abstracts) {
        out.push((format!("{ABSTRACT_NUM}{name}"), to_json(a, ABSTRACT_NUM)?));
    }
    for (name, n) in idents(&doc.numbering.nums, num_id).into_iter().zip(&doc.numbering.nums) {
        out.push((format!("{NUM}{name}"), to_json(n, NUM)?));
    }
    for (id, p) in &doc.parts {
        out.push((format!("{PART}{id}"), to_json(p, PART)?));
    }
    for (id, c) in &doc.comments {
        out.push((format!("{COMMENT}{id}"), to_json(c, COMMENT)?));
    }
    for (k, b) in &doc.media {
        out.push((format!("{MEDIA}{k}"), bytes_value(k, b, opts)?));
    }
    for (k, b) in &doc.passthrough {
        out.push((format!("{PASSTHROUGH}{k}"), bytes_value(k, b, opts)?));
    }
    Ok(out)
}

/// The value `doc` has for one key (what [`all`] would give it), `null` for an entry it does not
/// have: an Undo's way back to the file for a key no step had written before, without writing
/// out the whole file.
pub fn value_of(doc: &Document, key: &str, opts: Opts<'_>) -> Result<Value, ExtrasError> {
    fn entry<T: Serialize>(items: &[T], id: impl Fn(&T) -> String, name: &str, what: &str) -> Result<Value, ExtrasError> {
        match idents(items, id).iter().position(|n| n == name) {
            Some(i) => to_json(&items[i], what),
            None => Ok(Value::Null),
        }
    }
    let numbered = |id: &str| -> Result<u32, ExtrasError> { id.parse().map_err(|_| ExtrasError::UnknownKey(key.to_owned())) };
    Ok(match key {
        SECTION => to_json(&doc.last_section, key)?,
        SETTINGS => to_json(&doc.settings, key)?,
        CORE => to_json(&doc.core, key)?,
        PROPS => to_json(&doc.custom_props, key)?,
        SOURCES => to_json(&doc.sources, key)?,
        FOOTNOTE_SEPARATORS => to_json(&doc.footnote_separators, key)?,
        ENDNOTE_SEPARATORS => to_json(&doc.endnote_separators, key)?,
        REVISIONS => to_json(&doc.revisions, key)?,
        GLOSSARY => to_json(&doc.glossary, key)?,
        FIT => to_json(&doc.fit_state, key)?,
        STYLE_DEFAULTS => sheet_defaults(&doc.styles)?,
        NUM_ORDER => json!({"abstracts": idents(&doc.numbering.abstracts, abstract_id), "nums": idents(&doc.numbering.nums, num_id)}),
        _ => {
            if let Some(name) = key.strip_prefix(STYLE) {
                entry(&doc.styles.styles, style_id, name, STYLE)?
            } else if let Some(name) = key.strip_prefix(ABSTRACT_NUM) {
                entry(&doc.numbering.abstracts, abstract_id, name, ABSTRACT_NUM)?
            } else if let Some(name) = key.strip_prefix(NUM) {
                entry(&doc.numbering.nums, num_id, name, NUM)?
            } else if let Some(id) = key.strip_prefix(PART) {
                doc.parts.get(&numbered(id)?).map(|p| to_json(p, PART)).transpose()?.unwrap_or(Value::Null)
            } else if let Some(id) = key.strip_prefix(COMMENT) {
                doc.comments.get(&numbered(id)?).map(|c| to_json(c, COMMENT)).transpose()?.unwrap_or(Value::Null)
            } else if let Some(name) = key.strip_prefix(MEDIA) {
                doc.media.get(name).map(|b| bytes_value(name, b, opts)).transpose()?.unwrap_or(Value::Null)
            } else if let Some(name) = key.strip_prefix(PASSTHROUGH) {
                doc.passthrough.get(name).map(|b| bytes_value(name, b, opts)).transpose()?.unwrap_or(Value::Null)
            } else {
                return Err(ExtrasError::UnknownKey(key.to_owned()));
            }
        }
    })
}

/// The JSON shape of `doc`'s `extras` values ([`all`]): every path to a value with the value's
/// type, one a line, sorted. Arrays and entries fold into one (`[]`, `style/*`). The golden test
/// keeps this for [`EXTRAS_FORMAT`].
pub fn shape(doc: &Document) -> Result<Vec<String>, ExtrasError> {
    let mut lines = std::collections::BTreeSet::new();
    for (key, value) in all(doc)? {
        walk_shape(&key_class(&key), &value, &mut lines);
    }
    Ok(lines.into_iter().collect())
}

/// A key with its entry name folded (`style/*`).
fn key_class(key: &str) -> String {
    for prefix in [STYLE_DEFAULTS, NUM_ORDER] {
        if key == prefix {
            return key.to_owned();
        }
    }
    for prefix in [ABSTRACT_NUM, NUM, STYLE, PART, COMMENT, MEDIA, PASSTHROUGH] {
        if key.starts_with(prefix) {
            return format!("{prefix}*");
        }
    }
    key.to_owned()
}

fn walk_shape(path: &str, v: &Value, out: &mut std::collections::BTreeSet<String>) {
    match v {
        Value::Null => {
            out.insert(format!("{path}: null"));
        }
        Value::Bool(_) => {
            out.insert(format!("{path}: bool"));
        }
        Value::Number(_) => {
            out.insert(format!("{path}: number"));
        }
        Value::String(_) => {
            out.insert(format!("{path}: string"));
        }
        Value::Array(items) => {
            out.insert(format!("{path}: array"));
            for i in items {
                walk_shape(&format!("{path}[]"), i, out);
            }
        }
        Value::Object(m) => {
            out.insert(format!("{path}: object"));
            walk_object(path, m, out);
        }
    }
}

fn walk_object(path: &str, m: &Map<String, Value>, out: &mut std::collections::BTreeSet<String>) {
    for (k, v) in m {
        // Map keys that are data (numbers, ids), not field names, fold into one.
        let k = if k.chars().next().is_some_and(|c| c.is_ascii_digit()) { "*" } else { k.as_str() };
        walk_shape(&format!("{path}.{k}"), v, out);
    }
}
