//! `wordcraft-cli live-worker`: the document service of live co-editing.
//!
//! The worker loop (the notify endpoint, room tasks, service tickets, checkpoint-then-write
//! saves with `If-Match`, conflict copies, heartbeats, closing empty rooms) is craft-live-worker's,
//! shared by every Craft app; see [`craft_live_worker`]. What is WordCraft's is here: only `.docx`
//! files are served, a file is opened into an engine [`Session`] and a [`LiveEditing`], the
//! shared content is the body, and a checkpoint's state is written back as the file through the
//! engine's own writer, with everything that is not shared taken from the file as opened.
//!
//! Tickets, tokens and secrets are never logged.

use std::future::Future;
use std::sync::Arc;

use craft_collab::Hub;
pub use craft_live_worker::{
    ALONE_MS, CONFLICT_TEXT, Clock, Config, DEFAULT_MAX_ROOMS, DocumentService, EMPTY_GRACE_MS, ENDED_KIND, FileError, FileGot, Flow, Grant,
    HEARTBEAT_MS, HubTicket, LiveDocument, MAX_UNSAVED_MS, NOTICE_KIND, Nextcloud, Notified, OpenError, QUIET_MS, RoomFiles, Rooms, SAVE_GIVE_UP_MS,
    Secret, Spawn, StepSettings, SystemClock, TICKET_REFRESH_SECS, TICKET_SECS, announced_caps, listen, router, service_ticket, worker_signature,
};
use wordcraft_doc::{Blocks, Document};
use wordcraft_engine::Session;
use wordcraft_engine::io::save_bytes;
use wordcraft_live::{LiveEditing, Word};

/// One live room served by the worker, over any hub. Drive it with [`Room::step`].
pub type Room<H> = craft_live_worker::Room<H, WordService>;

/// WordCraft's document service: Word documents (`.docx`) only. Phase 1 shares the body, and the
/// file is written back in its own format, which for anything else could lose what it holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct WordService;

/// A Word document open in a live session in the worker.
pub struct WordDoc<H: Hub> {
    le: LiveEditing<H>,
    session: Session,
}

impl DocumentService for WordService {
    type Doc<H: Hub> = WordDoc<H>;

    fn accepts(&self, file_name: &str) -> bool {
        is_docx(file_name)
    }

    fn refusal(&self, file_name: &str) -> String {
        format!("only .docx files are edited live, not {file_name}")
    }

    /// The replica schema WordCraft's editors edit with (`wordcraft_live::extras::schema`), so
    /// the relay never lets an older worker save a room of a newer model.
    fn schema(&self) -> &str {
        static SCHEMA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(wordcraft_live::extras::schema)
    }

    /// The worker saves exclusive steps: its file is written by [`WordDoc::save`], which takes
    /// the room's `extras` (styles, settings, page setup...) over the file as opened and keeps
    /// Track Changes as the file has it. Whether the `step` capability is then announced is the
    /// kill switch's (`--exclusive-steps`, `CRAFT_EXCLUSIVE_STEPS`; craft-live-worker's
    /// [`StepSettings`]): off, the worker names no `step` and behaves as before steps.
    fn saves_steps(&self) -> bool {
        true
    }

    fn open<H: Hub>(&self, hub: H, room: &str, file_name: &str, bytes: &[u8]) -> Result<WordDoc<H>, String> {
        let mut session = Session::new(Document::new());
        let le = LiveEditing::start(hub, room, bytes, file_name, &mut session).map_err(|e| e.to_string())?;
        Ok(WordDoc { le, session })
    }
}

impl<H: Hub> LiveDocument<H> for WordDoc<H> {
    type Kind = Word;
    /// Only the body is shared, so only the body is compared.
    type Snapshot = Blocks;

    fn live(&self) -> &craft_live::LiveEditing<H, Word> {
        self.le.core()
    }

    fn live_mut(&mut self) -> &mut craft_live::LiveEditing<H, Word> {
        self.le.core_mut()
    }

    fn pump(&mut self) -> usize {
        self.le.pump(&mut self.session).len()
    }

    fn snapshot(&self) -> Blocks {
        self.session.doc.body.clone()
    }

    /// The very same blocks (by address: copy-on-write blocks that were not changed keep theirs).
    fn unchanged(&self, a: &Blocks, b: &Blocks) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Arc::ptr_eq(x, y))
    }

    /// Equal blocks: by address first, by value where that differs.
    fn same(&self, a: &Blocks, b: &Blocks) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Arc::ptr_eq(x, y) || x == y)
    }

    /// The file for a checkpoint: the file as opened with the checkpoint's own `extras` over it
    /// (every step the checkpoint holds, none later) and its body (`document_from_state`'s
    /// overlay, with the blob store). Track Changes stays as the file had it (a settings step
    /// written by a paused editor carries it off) and `save_bytes` writes `as_file`.
    fn save(&self, state: &[u8], name: &str) -> Result<Vec<u8>, String> {
        self.le.saved_document(&self.session, state).map_err(|e| e.to_string()).and_then(|doc| save_bytes(name, &doc))
    }

    /// Step values naming a blob this worker has not fetched: no checkpoint is written while
    /// any is unresolved (the file would lack it). `pump` retries them.
    fn unresolved_blobs(&self) -> usize {
        self.le.unresolved_blobs().len()
    }
}

/// Whether `name` is a Word document (`.docx`), the only format edited live in phase 1.
fn is_docx(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("docx"))
}

/// Serve one granted room until it closes or its grant ends (craft-live-worker's
/// [`serve_grant`](craft_live_worker::serve_grant) with WordCraft's service).
pub async fn serve_grant<H, C, F>(relay_secret: &Secret, files: RoomFiles, clock: Arc<dyn Clock>, connect: C)
where
    H: Hub,
    C: FnMut(craft_live_worker::Join) -> F,
    F: Future<Output = Result<H, String>>,
{
    craft_live_worker::serve_grant(Arc::new(WordService), relay_secret, files, clock, connect).await;
}

/// [`serve_grant`] under `steps` (the kill switch and the audit route): the capabilities the
/// worker names are [`announced_caps`] for it.
pub async fn serve_grant_with<H, C, F>(relay_secret: &Secret, files: RoomFiles, clock: Arc<dyn Clock>, steps: StepSettings, connect: C)
where
    H: Hub,
    C: FnMut(craft_live_worker::Join) -> F,
    F: Future<Output = Result<H, String>>,
{
    craft_live_worker::serve_grant_with(Arc::new(WordService), relay_secret, files, clock, steps, connect).await;
}

/// The step settings from the values of `CRAFT_EXCLUSIVE_STEPS` (or the `--exclusive-steps`
/// flag) and `CRAFT_STEP_AUDIT_ROUTE`, for a worker that must never stop over them: a value
/// that is not understood is logged and turns steps OFF (an invalid audit route turns the audit
/// off). Off is today's behaviour, so a typo in a kill switch is never read as on, and never
/// stops the worker saving documents.
pub fn steps_from_values(exclusive: Option<&str>, audit: Option<&str>) -> StepSettings {
    let mut steps = StepSettings::from_values(exclusive, None).unwrap_or_else(|e| {
        eprintln!("live-worker: {e}; exclusive steps are OFF");
        StepSettings { enabled: false, ..StepSettings::default() }
    });
    match StepSettings::from_values(None, audit) {
        Ok(a) => steps.audit_route = a.audit_route,
        Err(e) => {
            eprintln!("live-worker: {e}; the step audit is OFF");
            steps.audit_route = None;
        }
    }
    steps
}

/// What `live-worker` starts from: the command line and the environment's values, passed in.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConfigInput<'a> {
    pub listen: &'a str,
    pub relay: &'a str,
    pub nextcloud: &'a str,
    pub insecure_dev: bool,
    pub relay_secret: Option<&'a str>,
    pub worker_secret: Option<&'a str>,
    /// `CRAFT_WORKER_MAX_ROOMS`.
    pub max_rooms: Option<&'a str>,
    /// `--exclusive-steps`; wins over the environment's.
    pub exclusive_flag: Option<&'a str>,
    /// `CRAFT_EXCLUSIVE_STEPS`.
    pub env_exclusive: Option<&'a str>,
    /// `CRAFT_STEP_AUDIT_ROUTE`.
    pub env_audit: Option<&'a str>,
}

/// The worker's [`Config`]. A bad step setting (flag or environment) never stops the worker: it
/// is logged and steps are off ([`steps_from_values`]). craft-live-worker's `Config::new` reads
/// the environment's step values itself and fails on a bad one, so then the rest of the config is
/// built here without it. Everything else that is wrong (URLs, secrets, listen address) still is
/// an error.
pub fn worker_config(i: &ConfigInput<'_>) -> Result<Config, String> {
    let exclusive = match (i.exclusive_flag, i.env_exclusive) {
        (Some(flag), Some(env)) => {
            eprintln!("live-worker: --exclusive-steps {flag} is used over CRAFT_EXCLUSIVE_STEPS={env}");
            Some(flag)
        }
        (flag, env) => flag.or(env),
    };
    let steps = steps_from_values(exclusive, i.env_audit);
    let mut cfg = match Config::new(i.listen, i.relay, i.nextcloud, i.insecure_dev, i.relay_secret, i.worker_secret) {
        Ok(cfg) => cfg,
        Err(_) if StepSettings::from_values(i.env_exclusive, i.env_audit).is_err() => config_without_env_steps(i)?,
        Err(e) => return Err(e),
    };
    cfg.steps = steps;
    cfg.with_max_rooms(i.max_rooms)
}

/// [`Config::new`] without reading the step settings from the environment: the same checks.
pub fn config_without_env_steps(i: &ConfigInput<'_>) -> Result<Config, String> {
    let url = |what: &str, url: &str| -> Result<String, String> {
        let url = url.trim().trim_end_matches('/');
        match url.strip_prefix("https://").or_else(|| url.strip_prefix("http://").filter(|_| i.insecure_dev)) {
            Some(h) if !h.is_empty() => Ok(url.to_owned()),
            _ if url.starts_with("http://") => Err(format!("{what} must be https:// (http:// only with --insecure-dev, for a dev stack)")),
            _ => Err(format!("{what} needs an https:// URL, got `{url}`")),
        }
    };
    Ok(Config {
        listen: i.listen.parse().map_err(|_| format!("--listen needs HOST:PORT, got `{}`", i.listen))?,
        relay: url("--relay", i.relay)?,
        nextcloud: url("--nextcloud", i.nextcloud)?,
        relay_secret: Arc::new(Secret::new("CRAFT_RELAY_SECRET", i.relay_secret)?),
        worker_secret: Arc::new(Secret::new("CRAFT_WORKER_SECRET", i.worker_secret)?),
        max_rooms: DEFAULT_MAX_ROOMS,
        steps: StepSettings { enabled: false, ..StepSettings::default() },
    })
}

/// Run the worker until it fails to listen.
pub fn serve(cfg: Config) -> Result<(), String> {
    craft_live_worker::serve(cfg, WordService)
}
