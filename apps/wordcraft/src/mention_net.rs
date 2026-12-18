//! Comment @mentions on the desktop: the [`MentionHost`] the web page is in the browser, over
//! HTTPS with the udinCraft launcher's assist token. It answers the same `MentionOut` messages
//! the page's bridge (craft_office's `src/mentions.js`) does, from craft_office's token routes
//! `assist/v1/mentions/search|notify|share`, whose answers are the page routes' ones; the same
//! checks before a request, and the same answers turned into the same [`MentionIn`] (read with
//! [`wire`], as the web app reads the page's).
//!
//! Mentions are on (`MentionIn::Host { mentions: Some(true) }`) only while the window edits a
//! file live (`--live-session`) and the session file itself holds a usable assist token
//! ([`AssistNet`](crate::assist_net::AssistNet) reads and renews it; the file names the
//! `fileId` the routes check). With no token, an expired or refused one, or once the window
//! edits a copy instead, they are off: no picker. Requests run on threads of their own and the
//! answers come back through [`MentionNet::frame`]. The token never goes in a URL or a log; a
//! failure logs its code.
//!
//! One difference from the page: the token routes answer 401 for a token they refuse, which is
//! `signed_out` here (sign in through the launcher), not the page's `session_expired`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};
use wordcraft_engine::mention::{Mention, MentionKind};
use wordcraft_ui_egui::mention::{MAX_ROWS, MentionHost, MentionIn, MentionInbox, MentionOut, wire};

use crate::assist_net::{Creds, CredsHandle};

pub const SEARCH_PATH: &str = "/index.php/apps/craft_office/assist/v1/mentions/search";
pub const NOTIFY_PATH: &str = "/index.php/apps/craft_office/assist/v1/mentions/notify";
pub const SHARE_PATH: &str = "/index.php/apps/craft_office/assist/v1/mentions/share";
/// The page's request timeout (`TIMEOUT_MS`).
const TIMEOUT: Duration = Duration::from_secs(20);
/// Largest answer read: a search is at most a few rows, a notify or share answer a few lists.
const MAX_ANSWER_BYTES: u64 = 256 * 1024;
/// The routes' caps (`LIMITS` of the page and MentionController).
const MAX_Q: usize = 64;
const MAX_COMMENT_ID: usize = 128;
const MAX_ANCHOR: usize = 512;
const MAX_MENTIONS: usize = 10;
const MAX_MENTION_ID: usize = 254;
const MAX_LABEL: usize = 256;
const MAX_EXCERPT: usize = 4000;
/// The desktop's code for a missing or refused token.
pub const SIGNED_OUT: &str = "signed_out";

/// One request to a token route, before the token is added.
#[derive(Clone, Debug, PartialEq)]
pub struct Req {
    pub method: &'static str,
    /// The route's path under the server.
    pub path: &'static str,
    pub query: Vec<(&'static str, String)>,
    /// The JSON body of a POST.
    pub body: Option<Value>,
}

/// The HTTP layer: sends `req` to `server` with `token`; the status and, for a 200, the body.
/// `Err` when there is no answer at all.
pub trait Http: Send + Sync {
    fn call(&self, server: &str, token: &str, req: &Req) -> Result<(u16, String), ()>;
}

/// The real one: `ureq`, no redirects, the token in its header only.
pub struct Ureq;

impl Http for Ureq {
    fn call(&self, server: &str, token: &str, req: &Req) -> Result<(u16, String), ()> {
        let body = req.body.as_ref().map(Value::to_string);
        crate::assist_net::call(req.method, &format!("{server}{}", req.path), &req.query, token, TIMEOUT, body.as_deref(), MAX_ANSWER_BYTES)
    }
}

/// Which route a message goes to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Search,
    Send,
    Share,
}

/// The `fileId` of a live session file, if it names one.
pub fn file_id_from(json: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(json).ok()?;
    v.get("fileId")?.as_u64().filter(|id| *id > 0)
}

/// The request for `out` about file `file_id`; `Err(code)` when the page would refuse it before
/// asking (`bad_request`).
pub fn request(file_id: u64, out: &MentionOut) -> Result<Req, &'static str> {
    match out {
        MentionOut::Search { q, .. } => {
            if q.chars().count() > MAX_Q {
                return Err("bad_request");
            }
            Ok(Req { method: "GET", path: SEARCH_PATH, query: vec![("fileId", file_id.to_string()), ("q", q.clone())], body: None })
        }
        MentionOut::Send { comment_id, mentions, excerpt, anchor, .. } => Ok(Req {
            method: "POST",
            path: NOTIFY_PATH,
            query: Vec::new(),
            body: Some(comment_body(file_id, comment_id, mentions, excerpt, anchor)?),
        }),
        MentionOut::Share { comment_id, mentions, excerpt, anchor, .. } => {
            Ok(Req { method: "POST", path: SHARE_PATH, query: Vec::new(), body: Some(comment_body(file_id, comment_id, mentions, excerpt, anchor)?) })
        }
    }
}

/// The notify or share body, checked as the page checks it (`commentBody`).
fn comment_body(file_id: u64, comment_id: &str, mentions: &[Mention], excerpt: &str, anchor: &str) -> Result<Value, &'static str> {
    let ok_mention = |m: &Mention| !m.id.is_empty() && m.id.chars().count() <= MAX_MENTION_ID && m.label.chars().count() <= MAX_LABEL;
    if mentions.is_empty()
        || mentions.len() > MAX_MENTIONS
        || !mentions.iter().all(ok_mention)
        || comment_id.is_empty()
        || comment_id.chars().count() > MAX_COMMENT_ID
        || anchor.chars().count() > MAX_ANCHOR
    {
        return Err("bad_request");
    }
    let mentions: Vec<Value> = mentions
        .iter()
        .map(|m| {
            let kind = match m.kind {
                MentionKind::User => "user",
                MentionKind::Email => "email",
            };
            json!({"kind": kind, "id": m.id, "label": m.label})
        })
        .collect();
    // The server cuts the excerpt to 300 characters; this only bounds what is sent.
    let excerpt: String = excerpt.chars().take(MAX_EXCERPT).collect();
    Ok(json!({"fileId": file_id, "commentId": comment_id, "mentions": mentions, "excerpt": excerpt, "anchor": anchor}))
}

/// An HTTP status as the message's error code, as the page maps it (`errorCode`), except 401:
/// the token was refused.
pub fn error_code(status: u16) -> &'static str {
    match status {
        401 => SIGNED_OUT,
        412 => "session_expired",
        429 => "busy",
        400 => "bad_request",
        403 => "forbidden",
        404 => "not_found",
        _ => wire::UNAVAILABLE,
    }
}

fn failed(kind: Kind, id: &str, error: &str) -> MentionIn {
    if error != SIGNED_OUT {
        log::warn!("mentions: request failed: {error}");
    }
    match kind {
        Kind::Search => MentionIn::SearchFailed { id: id.to_string(), error: error.to_string() },
        Kind::Send | Kind::Share => MentionIn::Failed { id: id.to_string(), error: error.to_string() },
    }
}

/// The route's answer to `kind` request `id` as the message the page would post.
fn answer(kind: Kind, id: &str, reply: Result<(u16, String), ()>) -> MentionIn {
    let body = match reply {
        Ok((200, body)) => body,
        Ok((status, _)) => return failed(kind, id, error_code(status)),
        Err(()) => return failed(kind, id, wire::UNAVAILABLE),
    };
    let Ok(v) = serde_json::from_str::<Value>(&body) else { return failed(kind, id, wire::UNAVAILABLE) };
    let list = |k: &str| v.get(k).is_some_and(Value::is_array);
    match kind {
        // The page passes on at most MAX_ROWS rows, and the app drops the bad ones.
        Kind::Search => match v.get("people").and_then(Value::as_array) {
            Some(rows) => MentionIn::SearchResult { id: id.to_string(), people: wire::people(rows.iter().take(MAX_ROWS)) },
            None => failed(kind, id, wire::UNAVAILABLE),
        },
        Kind::Send if list("sent") && list("needShare") && list("skipped") => wire::send_result(id.to_string(), &v),
        Kind::Share if list("shared") && list("sent") && list("failed") => wire::share_result(id.to_string(), &v),
        _ => failed(kind, id, wire::UNAVAILABLE),
    }
}

/// One message answered: `None` when its id is not one the page answers. `creds` is `None`
/// when there is no usable token.
pub fn ask(http: &dyn Http, creds: Option<&Creds>, file_id: u64, out: &MentionOut) -> Option<MentionIn> {
    let (kind, id) = match out {
        MentionOut::Search { id, .. } => (Kind::Search, id),
        MentionOut::Send { id, .. } => (Kind::Send, id),
        MentionOut::Share { id, .. } => (Kind::Share, id),
    };
    if !wire::valid_id(id) {
        return None;
    }
    let Some(creds) = creds else { return Some(failed(kind, id, SIGNED_OUT)) };
    let req = match request(file_id, out) {
        Ok(req) => req,
        Err(code) => return Some(failed(kind, id, code)),
    };
    Some(answer(kind, id, http.call(&creds.server, &creds.token, &req)))
}

/// The desktop mention host: give [`MentionNet::host`] to the app's services, and call
/// [`MentionNet::frame`] once a frame.
pub struct MentionNet {
    session: PathBuf,
    file_id: u64,
    creds: CredsHandle,
    http: Arc<dyn Http>,
    inbox: MentionInbox,
    rx: Receiver<MentionIn>,
    tx: Sender<MentionIn>,
    ctx: egui::Context,
    told: Option<bool>,
}

impl MentionNet {
    /// The host for the live session file at `session`, if it names a file; its token is the
    /// one `creds` reads from that same file.
    pub fn new(session: &Path, creds: CredsHandle, http: Arc<dyn Http>, ctx: egui::Context) -> Option<MentionNet> {
        let meta = std::fs::metadata(session).ok()?;
        if meta.len() > 64 * 1024 {
            return None;
        }
        let file_id = file_id_from(&std::fs::read_to_string(session).ok()?)?;
        let (tx, rx) = channel();
        Some(MentionNet { session: session.to_owned(), file_id, creds, http, inbox: MentionInbox::default(), rx, tx, ctx, told: None })
    }

    /// The [`MentionHost`] for the app's services: its `send` asks the server on a thread of its
    /// own and the answer comes back through [`MentionNet::frame`].
    pub fn host(&self) -> MentionHost {
        let (creds, session, file_id, http, tx, ctx) =
            (self.creds.clone(), self.session.clone(), self.file_id, self.http.clone(), self.tx.clone(), self.ctx.clone());
        MentionHost {
            send: Box::new(move |out: &MentionOut| {
                let (creds, session, http, tx, ctx, out) = (creds.clone(), session.clone(), http.clone(), tx.clone(), ctx.clone(), out.clone());
                std::thread::Builder::new()
                    .name("mentions".into())
                    .spawn(move || {
                        let current = creds.from_file(&session);
                        let Some(answer) = ask(&*http, current.as_ref(), file_id, &out) else { return };
                        if let (Some(c), MentionIn::SearchFailed { error, .. } | MentionIn::Failed { error, .. }) = (&current, &answer)
                            && error == SIGNED_OUT
                        {
                            creds.refuse(&c.token);
                        }
                        // The window may have closed: nothing waits then.
                        let _ = tx.send(answer);
                        ctx.request_repaint();
                    })
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }),
            inbox: self.inbox.clone(),
        }
    }

    /// Once a frame: hands the window the answers that came, and tells it when mentions turn on
    /// or off. `live`: the window still edits the file live (not a copy).
    pub fn frame(&mut self, live: bool) {
        let mut inbox = self.inbox.borrow_mut();
        inbox.extend(self.rx.try_iter());
        let on = live && self.creds.from_file(&self.session).is_some();
        if self.told != Some(on) {
            self.told = Some(on);
            inbox.push(MentionIn::Host { mentions: Some(on), focus_comment: None });
        }
    }
}

#[cfg(test)]
mod tests;
