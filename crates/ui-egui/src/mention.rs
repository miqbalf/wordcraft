//! Comment @mentions through the page that hosts WordCraft (MN1, craft_office's
//! `docs/superpowers/specs/2026-12-16-comment-mentions-design.md`).
//!
//! - The page's `wordcraft:host` says `mentions: true` when it can find and notify people; only
//!   then does `@` in a comment or reply field open the picker. It may also say `focusComment`
//!   (an anchor this module sent, `c:<durable id>`): the Comments pane opens and shows that
//!   comment once the document has it.
//! - Typing after `@` asks the page `wordcraft:mention-search {id, q}`, [`SEARCH_DEBOUNCE_MS`]
//!   after the last key; the answer lists at most [`MAX_ROWS`] people. Up and Down move in the
//!   list, Enter or a click picks: `@query` becomes `@label` and the field remembers who it names.
//!   Escape closes the list.
//! - The comment's commands record the person as a link over `@label`
//!   ([`wordcraft_engine::mention`]). Once the edit is in the document for good (solo: when the
//!   command ran; live: when no own step of this window waits or runs any more, so the room took
//!   it), each new person is sent once with `wordcraft:mention-send`. A person who cannot open
//!   the file comes back in `needShare`: the Comments pane asks "<name> can't open this file"
//!   with **Share and mention** (`wordcraft:mention-share`) and **Cancel** (the comment stays,
//!   nobody is told).
//! - Results and failures are plain sentences in the pane and on the status line.
//!
//! The desktop app answers the same messages itself (`apps/wordcraft`'s `mention_net`): in a
//! live session whose file carries the launcher's assist token it calls craft_office's token
//! routes over HTTPS, and says `mentions: true` only then. Elsewhere: no picker, comments as
//! before. Both hosts read the routes' answers with [`wire`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use egui::Context;
use wordcraft_engine::mention::{self, Mention, MentionKind};

use super::WordApp;
use crate::i18n;

pub mod wire;

/// How long the picker waits after the last key before it asks the page.
pub const SEARCH_DEBOUNCE_MS: f64 = 250.0;
/// The longest query sent, in characters (the page's limit).
pub const MAX_QUERY_CHARS: usize = 64;
/// The most rows the picker shows.
pub const MAX_ROWS: usize = 8;
/// The most mentions in one `mention-send` (the page's limit).
pub const MAX_PER_SEND: usize = 10;
/// The most result lines the Comments pane keeps.
const MAX_NOTES: usize = 4;

pub const CANT_OPEN_YET: &str = "can't open this file yet";
pub const NEXTCLOUD_USER: &str = "Nextcloud user";
pub const EMAIL_ADDRESS: &str = "Email address";
pub const NO_PEOPLE: &str = "No one found";
pub const SEARCH_FAILED: &str = "Couldn't search for people";
pub const CANT_OPEN: &str = "{name} can't open this file";
pub const SHARE_AND_MENTION: &str = "Share and mention";
pub const CANCEL: &str = "Cancel";
pub const MENTIONED: &str = "{names} will be told about your comment.";
pub const SHARED: &str = "Shared the file with {names}.";
pub const NOT_TOLD: &str = "Couldn't tell {name} about your comment.";
pub const NOT_SHARED: &str = "Couldn't share the file with {name}: {reason}.";
pub const SEND_FAILED: &str = "Couldn't send the mention: {error}.";
pub const NOT_MENTIONED: &str = "{names} won't be told about your comment.";
pub const NO_SHARE_RIGHT: &str = "you can't share this file";
pub const MAIL_SHARE_OFF: &str = "sharing by email is off on this server";
pub const SHARE_FAILED: &str = "sharing didn't work";
pub const ERR_SESSION: &str = "your session ended, reload the page to sign in again";
/// The desktop's assist token is missing, expired or refused (`signed_out`).
pub const ERR_SIGNED_OUT: &str = "you're signed out, sign in through udinCraft Launcher";
pub const OTHER_REASON: &str = "the server refused";
pub const ITS_YOU: &str = "You don't need to mention yourself.";
pub const NO_EMAIL: &str = "{name} was told in Nextcloud, but the email didn't go out.";
pub const EMAIL_NOT_SENT: &str = "The email to {name} didn't go out. Mention them again to retry.";
pub const TOLD_ENOUGH: &str = "{name} has been told about this file many times today, so not again for now.";
pub const NEEDS_PASSWORD: &str = "Couldn't share the file with {name}: shares on this server need a password, so share it from the Share panel.";
pub const ALREADY_TOLD: &str = "{name} was already told about this comment.";
pub const NOT_FOUND_PERSON: &str = "Couldn't find {name}.";
pub const ERR_DISABLED: &str = "mentions are turned off on this server";
pub const ERR_BAD_REQUEST: &str = "the server didn't accept it";
pub const ERR_FORBIDDEN: &str = "you can't do that with this file";
pub const ERR_NOT_FOUND: &str = "the file wasn't found";
pub const ERR_BUSY: &str = "too many mentions at once, try again in a few minutes";
pub const ERR_UNAVAILABLE: &str = "the server isn't reachable";
pub const MENTION_LIST: &str = "People to mention";

/// A row of the picker: someone the page found.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub kind: MentionKind,
    pub id: String,
    pub label: String,
    /// The address, or "Nextcloud user".
    pub detail: String,
    /// Whether they can open this file now.
    pub access: bool,
}

impl Person {
    pub fn mention(&self) -> Mention {
        Mention { kind: self.kind, id: self.id.clone(), label: self.label.clone() }
    }
}

/// Something the page skipped or failed for one person: `{id, reason}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Skip {
    pub id: String,
    pub reason: String,
}

/// A message to the page.
#[derive(Clone, Debug, PartialEq)]
pub enum MentionOut {
    Search { id: String, q: String },
    Send { id: String, comment_id: String, mentions: Vec<Mention>, excerpt: String, anchor: String },
    Share { id: String, comment_id: String, mentions: Vec<Mention>, excerpt: String, anchor: String },
}

/// A message from the page, already checked by the host's parser.
#[derive(Clone, Debug, PartialEq)]
pub enum MentionIn {
    /// `wordcraft:host`: what it says about mentions (a field left out says nothing).
    Host {
        mentions: Option<bool>,
        focus_comment: Option<String>,
    },
    SearchResult {
        id: String,
        people: Vec<Person>,
    },
    SearchFailed {
        id: String,
        error: String,
    },
    SendResult {
        id: String,
        sent: Vec<String>,
        need_share: Vec<Mention>,
        skipped: Vec<Skip>,
    },
    ShareResult {
        id: String,
        shared: Vec<String>,
        sent: Vec<String>,
        failed: Vec<Skip>,
    },
    /// `mention-send-failed` or `mention-share-failed`.
    Failed {
        id: String,
        error: String,
    },
}

/// What the page's messages leave for the next frame.
pub type MentionInbox = Rc<RefCell<Vec<MentionIn>>>;

/// The host's side: how to post a message, and where its answers wait.
pub struct MentionHost {
    pub send: Box<dyn Fn(&MentionOut) -> Result<(), String>>,
    pub inbox: MentionInbox,
}

/// The field a picker belongs to: the text of comment `id`, or a reply to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Edit(u32),
    Reply(u32),
}

/// The `@name` being typed: where its `@` is and what follows it up to the caret.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    /// Byte offset of the `@`.
    pub at: usize,
    /// Byte offset of the caret (the token's end).
    pub end: usize,
    pub query: String,
}

/// The `@name` the caret (a character index) is at the end of, if any: the `@` starts the text
/// or follows a space or punctuation (so an address being typed, `bob@x`, opens nothing), and
/// the query is one line of at most [`MAX_QUERY_CHARS`] characters that does not start with a
/// space. An email address typed after the `@` (`@bob@x.org`) is one query, `bob@x.org`, so
/// the page can offer the address: the query holds at most one more `@`, and then no space.
pub fn token_at(text: &str, caret_chars: usize) -> Option<Token> {
    let end = text.char_indices().nth(caret_chars).map_or(text.len(), |(i, _)| i);
    let before = &text[..end];
    let mut at = before.rfind('@')?;
    // The `@` inside an address: the mention's `@` is the one that starts the same word.
    let word = before.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
    if let Some(first) = before.get(word..at).and_then(|w| w.rfind('@')) {
        at = word + first;
    }
    if before[..at].chars().next_back().is_some_and(char::is_alphanumeric) {
        return None;
    }
    let query = &before[at + 1..];
    let inner = query.matches('@').count();
    if query.contains(['\n', '\r'])
        || inner > 1
        || (inner == 1 && (query.starts_with('@') || query.contains(char::is_whitespace)))
        || query.starts_with(char::is_whitespace)
        || query.contains("  ")
        || query.chars().count() > MAX_QUERY_CHARS
    {
        return None;
    }
    Some(Token { at, end, query: query.to_string() })
}

/// The open picker.
#[derive(Clone, Debug, Default)]
pub struct Picker {
    pub field: Option<Field>,
    pub token: Option<Token>,
    pub rows: Vec<Person>,
    pub selected: usize,
    /// The search request whose answer is wanted.
    waiting: Option<String>,
    /// When the query may be sent (ms).
    due: Option<f64>,
    /// The query the rows are for (or were asked for).
    asked: Option<String>,
    /// The last search failed.
    pub failed: bool,
    /// The list's area last frame: a click there is not the field losing focus for good.
    pub(crate) area: Option<egui::Rect>,
}

impl Picker {
    /// Whether the list shows: rows, "No one found" or the failure for the current query.
    pub fn shown(&self) -> bool {
        self.token.is_some()
            && (!self.rows.is_empty() || self.failed || (self.asked == self.token.as_ref().map(|t| t.query.clone()) && self.waiting.is_none()))
    }
}

/// The comment edit or reply whose people are sent once the document has it.
#[derive(Clone, Debug)]
enum Scope {
    Comment(u32),
    /// A reply to this comment, by this author: the newest one that names them.
    ReplyTo(u32, String),
}

#[derive(Clone, Debug)]
struct Pending {
    scope: Scope,
    wanted: Vec<Mention>,
    document: u64,
}

#[derive(Clone, Debug)]
struct Request {
    share: bool,
    comment_id: String,
    mentions: Vec<Mention>,
    excerpt: String,
    anchor: String,
}

/// The "<name> can't open this file" question for one comment.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub comment_id: String,
    pub people: Vec<Mention>,
    excerpt: String,
    anchor: String,
    /// Share was clicked; the answer is awaited.
    pub busy: bool,
}

/// What the page offers, the picker, and what was sent.
#[derive(Default)]
pub struct MentionState {
    /// The page said `mentions: true`.
    pub on: bool,
    pub picker: Picker,
    /// Who each field's draft names (picked, not yet written to the document).
    picked: BTreeMap<Field, Vec<Mention>>,
    /// The document `picked` belongs to.
    document: u64,
    pending: Vec<Pending>,
    /// `(comment id, kind, id)` of every mention sent from this window.
    sent: HashSet<(String, MentionKind, String)>,
    requests: HashMap<String, Request>,
    pub prompts: Vec<Prompt>,
    /// The latest results, oldest first.
    pub notes: Vec<String>,
    /// A comment the page asked to show (`focusComment`), until the document has it.
    pub focus: Option<String>,
    /// Every `focusComment` value the page has sent.
    focused: HashSet<String>,
    /// The comment the Comments pane scrolls to on its next frame.
    pub(crate) scroll_to: Option<u32>,
    /// The `@` (field, byte offset) whose list was closed by a pick or Escape: it does not open
    /// again until the caret leaves it.
    closed: Option<(Field, usize)>,
    next: u64,
    session: Option<String>,
}

impl MentionState {
    fn note(&mut self, text: String) {
        self.notes.push(text);
        if self.notes.len() > MAX_NOTES {
            self.notes.remove(0);
        }
    }

    fn fresh_id(&mut self) -> String {
        let session = self
            .session
            .get_or_insert_with(|| {
                let ms = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
                format!("{ms:x}")
            })
            .clone();
        self.next += 1;
        format!("mn-{session}-{}", self.next)
    }
}

/// The labels as one list, comma separated.
fn names(list: &[String]) -> String {
    list.join(", ")
}

/// Why sharing with one person failed (`failed[].reason`), as words.
fn reason_text(reason: &str) -> &'static str {
    match reason {
        "no_share_permission" => tl!(NO_SHARE_RIGHT),
        "mail_share_off" => tl!(MAIL_SHARE_OFF),
        "share_failed" => tl!(SHARE_FAILED),
        _ => tl!(OTHER_REASON),
    }
}

/// Why a whole request failed (`mention-*-failed`'s `error`), as words.
fn error_text(error: &str) -> &'static str {
    match error {
        "disabled" => tl!(ERR_DISABLED),
        "bad_request" => tl!(ERR_BAD_REQUEST),
        "forbidden" => tl!(ERR_FORBIDDEN),
        "not_found" => tl!(ERR_NOT_FOUND),
        "busy" => tl!(ERR_BUSY),
        "session_expired" => tl!(ERR_SESSION),
        "signed_out" => tl!(ERR_SIGNED_OUT),
        _ => tl!(ERR_UNAVAILABLE),
    }
}

/// What the page skipped for one person (`skipped[].reason`), as a sentence; `None` when there
/// is nothing to say.
/// `told`: the page also lists them in `sent` (a user told in Nextcloud whose email failed).
fn skip_text(reason: &str, name: &str, told: bool) -> String {
    let key = match reason {
        "self" => return tl!(ITS_YOU).to_string(),
        "already_sent" => tl!(ALREADY_TOLD),
        "unknown" | "invalid" => tl!(NOT_FOUND_PERSON),
        "rate_limited" => tl!(TOLD_ENOUGH),
        "mail_failed" if told => tl!(NO_EMAIL),
        "mail_failed" => tl!(EMAIL_NOT_SENT),
        _ => tl!(NOT_TOLD),
    };
    i18n::fmt(key, &[("name", name)])
}

/// Why sharing with `name` failed or what then went wrong telling them, as a sentence.
fn share_failure_text(reason: &str, name: &str, told: bool) -> String {
    match reason {
        "password_required" => i18n::fmt(tl!(NEEDS_PASSWORD), &[("name", name)]),
        "no_share_permission" | "mail_share_off" | "share_failed" => i18n::fmt(tl!(NOT_SHARED), &[("name", name), ("reason", reason_text(reason))]),
        // Shared, then the notice or the email: as for a mention.
        _ => skip_text(reason, name, told),
    }
}

impl WordApp {
    /// The page finds and notifies people: `@` opens the picker.
    pub fn mentions_on(&self) -> bool {
        self.services.mentions.is_some() && self.mentions.on
    }

    /// Whether this window posted a mention of `person` for the comment with durable id `comment`.
    pub fn mention_was_sent(&self, comment: &str, person: &Mention) -> bool {
        self.mentions.sent.contains(&(comment.to_string(), person.kind, person.id.clone()))
    }

    /// The drafts' picked people for the open document, dropping another document's.
    fn picked(&mut self) -> &mut BTreeMap<Field, Vec<Mention>> {
        let document = self.session.document_id();
        if self.mentions.document != document {
            self.mentions.picked.clear();
            self.mentions.picker = Picker::default();
            self.mentions.document = document;
        }
        &mut self.mentions.picked
    }

    /// One frame at `now` ms: the page's answers, the debounced search, the sends that are due.
    pub(crate) fn mention_frame_at(&mut self, ctx: &Context, now: f64) {
        if let Some(host) = &self.services.mentions {
            let incoming: Vec<MentionIn> = std::mem::take(&mut *host.inbox.borrow_mut());
            for message in incoming {
                self.mention_take(message);
            }
        }
        self.mention_focus();
        if !self.mentions_on() {
            return;
        }
        // The search, once the typing paused.
        if let (Some(due), Some(token)) = (self.mentions.picker.due, self.mentions.picker.token.clone()) {
            if now >= due {
                self.mentions.picker.due = None;
                let id = self.mentions.fresh_id();
                let out = MentionOut::Search { id: id.clone(), q: token.query.clone() };
                match self.mention_post(&out) {
                    Ok(()) => {
                        self.mentions.picker.waiting = Some(id);
                        self.mentions.picker.asked = Some(token.query);
                    }
                    Err(e) => {
                        log::warn!("mention search not sent: {e}");
                        self.mentions.picker.failed = true;
                    }
                }
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(((due - now) / 1000.0).max(0.0)));
            }
        }
        self.mention_settle();
        if !self.mentions.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub(crate) fn mention_frame(&mut self, ctx: &Context) {
        self.mention_frame_at(ctx, super::clock::now_ms());
    }

    fn mention_post(&self, out: &MentionOut) -> Result<(), String> {
        match &self.services.mentions {
            Some(host) => (host.send)(out),
            None => Err("no host".to_string()),
        }
    }

    /// One message from the page.
    fn mention_take(&mut self, message: MentionIn) {
        match message {
            MentionIn::Host { mentions, focus_comment } => {
                if let Some(on) = mentions {
                    self.mentions.on = on;
                    if !on {
                        self.mentions.picker = Picker::default();
                    }
                }
                // Once per value: the page says it again on a restore from the back-forward
                // cache and in its last `wordcraft:host` when it closes.
                if let Some(anchor) = focus_comment
                    && self.mentions.focused.insert(anchor.clone())
                {
                    self.mentions.focus = Some(anchor);
                }
            }
            MentionIn::SearchResult { id, people } => {
                let p = &mut self.mentions.picker;
                if p.waiting.as_deref() == Some(id.as_str()) {
                    p.waiting = None;
                    p.failed = false;
                    p.rows = people.into_iter().take(MAX_ROWS).collect();
                    p.selected = 0;
                }
            }
            MentionIn::SearchFailed { id, .. } => {
                let p = &mut self.mentions.picker;
                if p.waiting.as_deref() == Some(id.as_str()) {
                    p.waiting = None;
                    p.rows.clear();
                    p.failed = true;
                }
            }
            MentionIn::SendResult { id, sent, need_share, skipped } => {
                let Some(r) = self.mentions.requests.remove(&id) else { return };
                self.mention_told(&r, &sent);
                for s in &skipped {
                    let label = label_of(&r.mentions, &s.id);
                    let told = sent.contains(&s.id);
                    self.mentions.note(skip_text(&s.reason, &label, told));
                    self.mention_retry_later(&r, s, told);
                }
                if !skipped.is_empty() {
                    self.mention_status();
                }
                let need: Vec<Mention> = need_share.into_iter().filter_map(Mention::checked).collect();
                if !need.is_empty() {
                    self.mentions.prompts.retain(|p| p.comment_id != r.comment_id || p.busy);
                    self.mentions.prompts.push(Prompt { comment_id: r.comment_id, people: need, excerpt: r.excerpt, anchor: r.anchor, busy: false });
                    // The question is in the Comments pane: show it.
                    if !self.session.view.comments_pane {
                        let _ = self.run("view.commentsPane", serde_json::json!({"value": true}));
                    }
                }
            }
            MentionIn::ShareResult { id, shared, sent, failed } => {
                let Some(r) = self.mentions.requests.remove(&id) else { return };
                self.mentions.prompts.retain(|p| !(p.busy && p.comment_id == r.comment_id));
                let shared: Vec<String> = shared.iter().map(|s| label_of(&r.mentions, s)).collect();
                if !shared.is_empty() {
                    self.mentions.note(i18n::fmt(tl!(SHARED), &[("names", &names(&shared))]));
                }
                self.mention_told(&r, &sent);
                for f in &failed {
                    let label = label_of(&r.mentions, &f.id);
                    let told = sent.contains(&f.id);
                    self.mentions.note(share_failure_text(&f.reason, &label, told));
                    self.mention_retry_later(&r, f, told);
                }
                self.mention_status();
            }
            MentionIn::Failed { id, error } => {
                let Some(r) = self.mentions.requests.remove(&id) else { return };
                // Not sent after all: a later edit that names them again may try again.
                for m in &r.mentions {
                    self.mentions.sent.remove(&(r.comment_id.clone(), m.kind, m.id.clone()));
                }
                if r.share {
                    self.mentions.prompts.retain(|p| !(p.busy && p.comment_id == r.comment_id));
                }
                self.mentions.note(i18n::fmt(tl!(SEND_FAILED), &[("error", error_text(&error))]));
                self.mention_status();
            }
        }
    }

    /// Someone the page did not reach and may reach on a retry (an address whose email failed,
    /// a failed notice, a failed share) is no longer counted as sent: naming them again in a
    /// later edit of the comment sends again.
    fn mention_retry_later(&mut self, r: &Request, s: &Skip, told: bool) {
        let retry = !told && matches!(s.reason.as_str(), "mail_failed" | "notify_failed" | "share_failed" | "password_required" | "mail_share_off");
        if retry && let Some(m) = r.mentions.iter().find(|m| m.id == s.id) {
            self.mentions.sent.remove(&(r.comment_id.clone(), m.kind, m.id.clone()));
        }
    }

    fn mention_told(&mut self, r: &Request, sent: &[String]) {
        let told: Vec<String> = sent.iter().map(|s| label_of(&r.mentions, s)).collect();
        if !told.is_empty() {
            self.mentions.note(i18n::fmt(tl!(MENTIONED), &[("names", &names(&told))]));
            self.mention_status();
        }
    }

    /// The newest result line on the status line too, which screen readers hear.
    fn mention_status(&mut self) {
        if let Some(last) = self.mentions.notes.last().cloned() {
            self.status_long(last);
        }
    }

    /// The comment the page asked to show, once the document has it: the Comments pane opens,
    /// scrolls to it, and the caret goes to its text.
    fn mention_focus(&mut self) {
        let Some(anchor) = self.mentions.focus.clone() else { return };
        let Some(durable) = mention::anchor_comment(&anchor) else {
            self.mentions.focus = None;
            return;
        };
        let Some(id) = mention::comment_by_durable_id(&self.session.doc, durable) else { return };
        self.mentions.focus = None;
        if !self.session.view.comments_pane {
            let _ = self.run("view.commentsPane", serde_json::json!({"value": true}));
        }
        self.mentions.scroll_to = Some(id);
        // The caret goes to the comment's text, as its Go to button does.
        let list = self.session.run("review.comments", &serde_json::json!({})).unwrap_or_default();
        let anchor = list.as_array().and_then(|l| l.iter().find(|c| c.get("id").and_then(serde_json::Value::as_u64) == Some(u64::from(id))));
        if let Some(pos) = anchor.and_then(|c| c.get("anchor")).filter(|a| !a.is_null()).cloned() {
            let _ = self.run("caret.set", serde_json::json!({"pos": pos}));
        }
    }

    /// The field's text changed or its caret moved (a character index): opens, follows or closes
    /// the picker, and schedules the search.
    pub(crate) fn mention_typed(&mut self, field: Field, text: &str, caret_chars: usize, now: f64) {
        if !self.mentions_on() {
            return;
        }
        self.picked();
        let mut token = token_at(text, caret_chars);
        match (&token, self.mentions.closed) {
            (Some(t), Some((f, at))) if f == field && t.at == at => token = None,
            (_, Some((f, _))) if f == field => self.mentions.closed = None,
            _ => {}
        }
        let p = &mut self.mentions.picker;
        let same_field = p.field == Some(field);
        match token {
            None => {
                if same_field {
                    *p = Picker::default();
                }
            }
            Some(t) => {
                let changed = !same_field || p.token.as_ref().map(|o| &o.query) != Some(&t.query);
                if !same_field {
                    *p = Picker { field: Some(field), ..Picker::default() };
                }
                if changed {
                    p.due = Some(now + SEARCH_DEBOUNCE_MS);
                    p.waiting = None;
                    p.failed = false;
                }
                p.token = Some(t);
            }
        }
    }

    /// Whether `field`'s picker list is showing.
    pub(crate) fn mention_picking(&self, field: Field) -> bool {
        self.mentions_on() && self.mentions.picker.field == Some(field) && self.mentions.picker.shown()
    }

    /// Moves the picker's choice by `by` rows, wrapping.
    pub(crate) fn mention_move(&mut self, by: i32) {
        let p = &mut self.mentions.picker;
        let n = p.rows.len() as i32;
        if n > 0 {
            p.selected = (p.selected as i32 + by).rem_euclid(n) as usize;
        }
    }

    /// Closes the picker (Escape): it stays closed for this `@`.
    pub(crate) fn mention_close(&mut self) {
        let p = std::mem::take(&mut self.mentions.picker);
        if let (Some(f), Some(t)) = (p.field, p.token) {
            self.mentions.closed = Some((f, t.at));
        }
    }

    /// Picks row `row` for `field`, whose text is `text`: returns the new text and the caret
    /// (a character index) after the inserted `@label `, and remembers who it names.
    pub(crate) fn mention_choose(&mut self, field: Field, text: &str, row: usize) -> Option<(String, usize)> {
        let p = &self.mentions.picker;
        if p.field != Some(field) {
            return None;
        }
        let person = p.rows.get(row)?.clone();
        let token = p.token.clone()?;
        let m = person.mention().checked()?;
        let (before, after) = (text.get(..token.at)?, text.get(token.end..)?);
        let insert = format!("{} ", m.text());
        let after = after.strip_prefix(' ').unwrap_or(after);
        let new = format!("{before}{insert}{after}");
        let caret = before.chars().count() + insert.chars().count();
        let list = self.picked().entry(field).or_default();
        if !list.iter().any(|x| x.same(&m)) {
            list.push(m);
        }
        self.mentions.picker = Picker::default();
        self.mentions.closed = Some((field, token.at));
        Some((new, caret))
    }

    /// The `mentions` a commit of `field` with `text` passes: the people the comment names now
    /// and the ones picked in the draft whose `@label` is still in the text. `None` when nothing
    /// was picked (the command keeps the comment's own).
    pub(crate) fn mention_list_for(&mut self, field: Field, text: &str) -> Option<Vec<Mention>> {
        let picked = self.picked().get(&field).cloned().unwrap_or_default();
        if picked.is_empty() {
            return None;
        }
        let mut list = match field {
            Field::Edit(id) => mention::of_comment(&self.session.doc, id),
            Field::Reply(_) => Vec::new(),
        };
        for m in picked {
            if text.contains(&m.text()) && !list.iter().any(|x| x.same(&m)) {
                list.push(m);
            }
        }
        Some(list)
    }

    /// The draft of `field` was written (or thrown away): its picks are done. When it was
    /// written, the people it newly names are sent once the document has them. A reply was
    /// posted to comment `thread` (the thread's first comment).
    pub(crate) fn mention_committed(&mut self, field: Field, written: bool, thread: u32) {
        let picked = self.picked().remove(&field).unwrap_or_default();
        if self.mentions.picker.field == Some(field) {
            self.mentions.picker = Picker::default();
        }
        if !written || picked.is_empty() {
            return;
        }
        let scope = match field {
            Field::Edit(id) => Scope::Comment(id),
            Field::Reply(_) => Scope::ReplyTo(thread, self.session.author.clone()),
        };
        let document = self.session.document_id();
        self.mentions.pending.push(Pending { scope, wanted: picked, document });
    }

    /// Sends the people of each pending edit the document now holds for good. Live, that is once
    /// no own step of this window waits or runs: the room took the edit, or took it back (then
    /// the document does not name them and nothing is sent).
    fn mention_settle(&mut self) {
        if self.mentions.pending.is_empty() || !self.live_own_steps_settled() {
            return;
        }
        let document = self.session.document_id();
        for p in std::mem::take(&mut self.mentions.pending) {
            if p.document != document {
                continue;
            }
            let Some(id) = self.mention_target(&p) else { continue };
            let Some(durable) = self.session.doc.comments.get(&id).and_then(|c| c.durable_id.clone()) else { continue };
            let now: Vec<Mention> = mention::of_comment(&self.session.doc, id)
                .into_iter()
                .filter(|m| p.wanted.iter().any(|w| w.same(m)))
                .filter(|m| !self.mentions.sent.contains(&(durable.clone(), m.kind, m.id.clone())))
                .collect();
            if now.is_empty() {
                continue;
            }
            let part = self.session.doc.comments.get(&id).map(|c| c.part).unwrap_or_default();
            let excerpt = mention::excerpt(&self.session.doc.plain_text(wordcraft_doc::StoryRef::Part(part)));
            let anchor = mention::anchor(&durable);
            for chunk in now.chunks(MAX_PER_SEND) {
                self.mention_send(false, &durable, chunk.to_vec(), excerpt.clone(), anchor.clone());
            }
        }
    }

    /// The comment a pending edit wrote: the comment itself, or the newest reply by its author
    /// that names one of the people.
    fn mention_target(&self, p: &Pending) -> Option<u32> {
        match &p.scope {
            Scope::Comment(id) => self.session.doc.comments.contains_key(id).then_some(*id),
            Scope::ReplyTo(root, author) => self
                .session
                .doc
                .comments
                .iter()
                .rev()
                .filter(|(_, c)| c.parent == Some(*root) && &c.author == author)
                .map(|(id, _)| *id)
                .find(|id| mention::of_comment(&self.session.doc, *id).iter().any(|m| p.wanted.iter().any(|w| w.same(m)))),
        }
    }

    fn mention_send(&mut self, share: bool, comment_id: &str, mentions: Vec<Mention>, excerpt: String, anchor: String) {
        let id = self.mentions.fresh_id();
        let (c, m, e, a) = (comment_id.to_string(), mentions.clone(), excerpt.clone(), anchor.clone());
        let out = if share {
            MentionOut::Share { id: id.clone(), comment_id: c, mentions: m, excerpt: e, anchor: a }
        } else {
            MentionOut::Send { id: id.clone(), comment_id: c, mentions: m, excerpt: e, anchor: a }
        };
        match self.mention_post(&out) {
            Ok(()) => {
                for m in &mentions {
                    self.mentions.sent.insert((comment_id.to_string(), m.kind, m.id.clone()));
                }
                self.mentions.requests.insert(id, Request { share, comment_id: comment_id.to_string(), mentions, excerpt, anchor });
            }
            Err(e) => {
                log::warn!("mention not sent: {e}");
                self.mentions.note(i18n::fmt(tl!(SEND_FAILED), &[("error", &e)]));
                self.mention_status();
            }
        }
    }

    /// Writes `text` as comment `id`'s text naming `people`, as the comment field does with
    /// people picked in it: the people whose `@label` is in the text are recorded, and each new
    /// one is sent to the page once, after the document has the edit for good. For automation
    /// and tests; the field goes the same way.
    pub fn mention_edit_comment(&mut self, id: u32, text: &str, people: Vec<Mention>) -> Result<(), String> {
        self.picked().insert(Field::Edit(id), people);
        crate::panes::set_draft(self, id, text);
        crate::panes::commit_comment(self, id)
    }

    /// **Share and mention** on prompt `index`: shares the file with its people, then they are told.
    pub fn mention_share(&mut self, index: usize) {
        let Some(p) = self.mentions.prompts.get_mut(index).filter(|p| !p.busy) else { return };
        p.busy = true;
        let p = p.clone();
        self.mention_send(true, &p.comment_id, p.people, p.excerpt, p.anchor);
        // Not posted: the question stays, answerable again.
        if !self.mentions.requests.values().any(|r| r.share && r.comment_id == p.comment_id)
            && let Some(q) = self.mentions.prompts.get_mut(index)
        {
            q.busy = false;
        }
    }

    /// Cancel on prompt `index`: the comment stays, nobody on it is told.
    pub fn mention_cancel(&mut self, index: usize) {
        if index < self.mentions.prompts.len() && !self.mentions.prompts[index].busy {
            let p = self.mentions.prompts.remove(index);
            let labels: Vec<String> = p.people.iter().map(|m| m.label.clone()).collect();
            self.mentions.note(i18n::fmt(tl!(NOT_MENTIONED), &[("names", &names(&labels))]));
        }
    }
}

fn label_of(list: &[Mention], id: &str) -> String {
    list.iter().find(|m| m.id == id).map_or_else(|| id.to_string(), |m| m.label.clone())
}

#[cfg(test)]
mod tests;
