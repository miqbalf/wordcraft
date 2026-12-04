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
//! | `media` | `media/<key>` | the bytes, base64 |
//! | `passthrough` | `pass/<name>` | the bytes, base64 |
//!
//! A removed entry is written as `null`, a tombstone, never left out: the rule for every key is
//! that **the file is the truth for a key until the key exists in `extras`; after that the value
//! in `extras` wins** ([`overlay`]), so a removal must be a value.
//!
//! Small keys keep each step small: a step that changes one style sends that style. An entry is
//! named by its id; when a file has two entries with one id, the second is `<id>#1`, the third
//! `<id>#2` (a `#` or `%` in an id is escaped as `%23`, `%25`).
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

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use wordcraft_doc::numbering::{AbstractNum, Num};
use wordcraft_doc::{Document, Style, StyleSheet};
use wordcraft_engine::cmd::insert::{base64_decode, base64_encode};

/// The shape of the `extras` values. Bump it when the JSON of any value changes shape (a field
/// renamed, a type changed): WordCraft names `wordcraft/2_x<EXTRAS_FORMAT>` as its replica schema
/// ([`schema`]), so the relay never lets two builds that read the values differently into one
/// room. The golden test `extras_shape_is_pinned` fails when the shape moves without a bump.
pub const EXTRAS_FORMAT: u32 = 1;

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

/// An id as it goes in a key: `%` and `#` escaped, so the occurrence suffix stays unambiguous.
fn escape(id: &str) -> String {
    id.replace('%', "%25").replace('#', "%23")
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

/// Put entry `name` of a list: replace it, add it at the end, or (`null`) take it out.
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

fn bytes_value(b: &[u8]) -> Value {
    Value::String(base64_encode(b))
}

fn bytes_of(key: &str, v: &Value) -> Result<Arc<Vec<u8>>, ExtrasError> {
    v.as_str().and_then(base64_decode).map(Arc::new).ok_or_else(|| ExtrasError::Read { key: key.to_owned(), why: "not base64".to_owned() })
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
    let writes = raw_diff(before, after)?;
    if writes.is_empty() {
        return Ok(writes);
    }
    let mut probe = before.clone();
    for (key, value) in &writes {
        apply(&mut probe, key, value)?;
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

fn raw_diff(before: &Document, after: &Document) -> Result<Vec<Write>, ExtrasError> {
    let mut out = Vec::new();
    whole_diff(SECTION, &before.last_section, &after.last_section, &mut out)?;
    whole_diff(SETTINGS, &before.settings, &after.settings, &mut out)?;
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
    let same_bytes = |x: &Arc<Vec<u8>>, y: &Arc<Vec<u8>>| Arc::ptr_eq(x, y) || x == y;
    map_diff(MEDIA, &before.media, &after.media, same_bytes, |b| Ok(bytes_value(b)), &mut out)?;
    map_diff(PASSTHROUGH, &before.passthrough, &after.passthrough, same_bytes, |b| Ok(bytes_value(b)), &mut out)?;
    Ok(out)
}

/// Put one `extras` value into `doc`: the part its key names becomes `value` (`null`: the entry
/// is removed, or a whole field goes back to its default). The body and the kept file markup
/// are not touched.
pub fn apply(doc: &mut Document, key: &str, value: &Value) -> Result<(), ExtrasError> {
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
                    doc.media.insert(name.to_owned(), bytes_of(key, value)?);
                }
            } else if let Some(name) = key.strip_prefix(PASSTHROUGH) {
                if value.is_null() {
                    doc.passthrough.remove(name);
                } else {
                    doc.passthrough.insert(name.to_owned(), bytes_of(key, value)?);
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

/// Put every `extras` value of a replica into `doc` (the file as opened, or a copy of it): the
/// rebuild of a late joiner, a resync, the saver's document. Entries go in before the orders
/// that name them. A value that does not read back is skipped and logged, the same on every
/// replica, so they still agree; the keys skipped are returned.
pub fn overlay<'a>(doc: &mut Document, extras: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Vec<String> {
    let mut all: Vec<(&str, &Value)> = extras.into_iter().collect();
    all.sort_by_key(|(k, _)| orders(k));
    let mut skipped = Vec::new();
    for (key, value) in all {
        if let Err(e) = apply(doc, key, value) {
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
        out.push((format!("{MEDIA}{k}"), bytes_value(b)));
    }
    for (k, b) in &doc.passthrough {
        out.push((format!("{PASSTHROUGH}{k}"), bytes_value(b)));
    }
    Ok(out)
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
