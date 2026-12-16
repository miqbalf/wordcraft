//! Comments in a live room are saved by the worker on its own (owner, 2026-12-16: "a comment is not
//! saved if we don't save manually"). Each comment change (new, reply, edit, resolve, delete) runs
//! as an exclusive step: what it changes beside the body lives in the room's `extras`. The real
//! worker loop ([`Room::step`]) on a relay with the step rules, a fake Nextcloud and a clock the
//! test moves: after each change nobody presses Save, and the file Nextcloud holds must still have
//! the change within the worker's quiet period plus a margin.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use craft_collab::{CAP_STEP, CAP_STEPS};
use serde_json::{Value, json};
use wordcraft_cli::live_worker::{Clock, Flow, Nextcloud, QUIET_MS, Room, RoomFiles, Secret};
use wordcraft_doc::{Document, Paragraph, Pos, para_block};
use wordcraft_engine::io::{open_bytes, save_bytes};
use wordcraft_engine::{Selection, Session};
use wordcraft_live::testing::{MemHub, MemRelay};
use wordcraft_live::{Access, LiveEditing, SERVICE_UID};

const NAME: &str = "Plan.docx";
const NC_ROOM: &str = "inst42:155:abcdef012345";
const TOKEN: &str = "grantTokenAbc123";
const PREFIX: &str = "/index.php/apps/craft_office/api/v1";

// ---- a fake Nextcloud: the file, its ETag and what the worker wrote ---------------------------

#[derive(Default)]
struct NcState {
    file: Vec<u8>,
    etag: String,
    puts: usize,
}

type Nc = Arc<Mutex<NcState>>;

fn reply(status: StatusCode, headers: &[(&'static str, String)], body: Vec<u8>) -> Response {
    let mut r = (status, body).into_response();
    for (k, v) in headers {
        if let Ok(v) = HeaderValue::from_str(v) {
            r.headers_mut().insert(*k, v);
        }
    }
    r
}

async fn get_file(State(st): State<Nc>, Path(_room): Path<String>) -> Response {
    let s = st.lock().unwrap();
    reply(StatusCode::OK, &[("ETag", format!("\"{}\"", s.etag)), ("Content-Disposition", format!("attachment; filename=\"{NAME}\""))], s.file.clone())
}

async fn put_file(State(st): State<Nc>, headers: HeaderMap, Path(_room): Path<String>, body: Bytes) -> Response {
    let if_match = headers.get("If-Match").and_then(|v| v.to_str().ok()).unwrap_or("").trim_matches('"').to_owned();
    let mut s = st.lock().unwrap();
    if if_match != s.etag {
        return reply(StatusCode::PRECONDITION_FAILED, &[], Vec::new());
    }
    s.puts += 1;
    s.file = body.to_vec();
    s.etag = format!("etag-after-{}", s.puts);
    reply(StatusCode::OK, &[("Content-Type", "application/json".into())], json!({ "etag": s.etag }).to_string().into_bytes())
}

async fn ok(Path(_room): Path<(String, String)>) -> Response {
    reply(StatusCode::OK, &[], Vec::new())
}

async fn fake_nextcloud(file: Vec<u8>) -> (String, Nc) {
    let st: Nc = Arc::new(Mutex::new(NcState { file, etag: "etag-0".into(), puts: 0 }));
    let app = Router::new()
        .route(&format!("{PREFIX}/file/{{room}}"), get(get_file).put(put_file))
        .route(&format!("{PREFIX}/room/{{room}}/{{what}}"), post(ok))
        .with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), st)
}

// ---- the clock, the editor, the room ----------------------------------------------------------

struct TestClock(AtomicU64);

impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn unix_ms(&self) -> i64 {
        1_795_269_780_000 + i64::try_from(self.now_ms()).unwrap()
    }
}

struct World {
    nc: Nc,
    clock: Arc<TestClock>,
    room: Room<MemHub>,
    s: Session,
    le: LiveEditing<MemHub>,
}

fn file(paras: &[&str]) -> Vec<u8> {
    let mut doc = Document::new();
    doc.body = paras.iter().map(|t| para_block(Paragraph::with_text(t, Default::default()))).collect();
    save_bytes(NAME, &doc).unwrap()
}

/// The comments of a document as (text, resolved, is a reply), in id order.
fn comments_of(bytes: &[u8]) -> Vec<(String, bool, bool)> {
    let mut s = Session::new(open_bytes(NAME, bytes).expect("the saved file opens"));
    let list = s.run("review.comments", &json!({})).expect("comments list");
    let arr = list.get("comments").and_then(Value::as_array).cloned().or_else(|| list.as_array().cloned()).unwrap_or_default();
    arr.iter()
        .map(|c| {
            (
                c["text"].as_str().unwrap_or_default().to_owned(),
                c["resolved"].as_bool().unwrap_or(false),
                !c["parent"].is_null() && c.get("parent").is_some(),
            )
        })
        .collect()
}

impl World {
    async fn new(bytes: Vec<u8>) -> World {
        let (base, nc) = fake_nextcloud(bytes.clone()).await;
        let secret = Secret::new("CRAFT_WORKER_SECRET", Some(&"w".repeat(64))).expect("secret");
        let client = Nextcloud::new(&base, Arc::new(secret)).expect("client");
        let (_tx, rx) = tokio::sync::watch::channel(TOKEN.to_owned());
        std::mem::forget(_tx);
        let files = RoomFiles::new(Arc::new(client), NC_ROOM.to_owned(), rx);
        let relay = MemRelay::with_steps();
        let clock = Arc::new(TestClock(AtomicU64::new(0)));
        let c = clock.clone();
        relay.set_clock(move || c.now_ms() as f64);
        let room = Room::open(relay.connect_with_caps(SERVICE_UID, "Worker", true, &[CAP_STEP]), files, clock.clone()).await.expect("room opens");
        let mut s = Session::new(Document::new());
        let hub = relay.connect_with_caps("alice", "Alice", true, &[CAP_STEPS]);
        let mut le = LiveEditing::start_as(hub, &format!("doc:{NC_ROOM}"), &bytes, NAME, &mut s, Access::Edit).expect("editor starts");
        let c = clock.clone();
        le.set_clock(Box::new(move || c.now_ms() as f64));
        le.set_verify_every(0);
        let mut w = World { nc, clock, room, s, le };
        for _ in 0..10 {
            w.tick(200).await;
        }
        assert!(w.le.editable(), "editor live: {:?}", w.le.status());
        assert!(w.le.steps_available(), "steps on: {:?}", w.le.steps_off());
        w
    }

    async fn tick(&mut self, ms: u64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
        self.le.pump(&mut self.s);
        assert_eq!(self.room.step().await, Flow::Continue, "the room stays open");
        self.le.pump(&mut self.s);
    }

    /// Run `id` as the editor and let the step go through (never a manual save).
    async fn run(&mut self, id: &str, params: Value) -> Value {
        let out = self.le.run(&mut self.s, id, &params).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        for _ in 0..20 {
            self.tick(50).await;
            if self.le.holding().is_none() {
                break;
            }
        }
        out
    }

    /// Wait up to the quiet period plus 20 s for a new write; the file Nextcloud holds then.
    async fn saved_after(&mut self, puts_before: usize, what: &str) -> Vec<u8> {
        let mut waited = 0;
        while waited < QUIET_MS + 20_000 {
            self.tick(1_000).await;
            waited += 1_000;
            if self.nc.lock().unwrap().puts > puts_before {
                // One more round so the write is complete.
                self.tick(1_000).await;
                return self.nc.lock().unwrap().file.clone();
            }
        }
        panic!("{what}: the worker never saved the change on its own (no write in {} s)", waited / 1000);
    }

    fn puts(&self) -> usize {
        self.nc.lock().unwrap().puts
    }
}

#[tokio::test]
async fn every_comment_change_is_saved_without_a_manual_save() {
    let mut w = World::new(file(&["One fish", "Two fish"])).await;

    // New comment on "One".
    w.s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 3) };
    let p = w.puts();
    w.run("review.newComment", json!({"text": "first note"})).await;
    let id = *w.s.doc.comments.keys().next().expect("the editor has the comment");
    let saved = w.saved_after(p, "new comment").await;
    let c = comments_of(&saved);
    assert!(c.iter().any(|(t, _, _)| t.contains("first note")), "new comment in the file: {c:?}");

    // Reply: only what lies beside the body changes.
    let p = w.puts();
    w.run("review.reply", json!({"id": id, "text": "a reply"})).await;
    let saved = w.saved_after(p, "reply").await;
    let c = comments_of(&saved);
    assert!(c.iter().any(|(t, _, _)| t.contains("a reply")), "reply in the file: {c:?}");

    // Edit the comment's text.
    let p = w.puts();
    w.run("review.editComment", json!({"id": id, "text": "first note, edited"})).await;
    let saved = w.saved_after(p, "edit").await;
    let c = comments_of(&saved);
    assert!(c.iter().any(|(t, _, _)| t.contains("first note, edited")), "edit in the file: {c:?}");

    // Resolve.
    let p = w.puts();
    w.run("review.resolveComment", json!({"id": id, "value": true})).await;
    let saved = w.saved_after(p, "resolve").await;
    let c = comments_of(&saved);
    assert!(c.iter().any(|(t, r, _)| t.contains("first note, edited") && *r), "resolved in the file: {c:?}");

    // Delete (with its reply).
    let p = w.puts();
    w.run("review.deleteComment", json!({"id": id})).await;
    let saved = w.saved_after(p, "delete").await;
    let c = comments_of(&saved);
    assert!(c.iter().all(|(t, _, _)| !t.contains("first note")), "deleted in the file: {c:?}");
    let doc = open_bytes(NAME, &saved).unwrap();
    let texts: Vec<String> = doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect();
    assert_eq!(texts, ["One fish", "Two fish"], "the body is untouched");
}
