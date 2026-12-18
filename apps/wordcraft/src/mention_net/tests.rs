use std::sync::Mutex;
use std::time::Instant;

use wordcraft_ui_egui::mention::{Person, Skip};

use super::*;
use crate::assist_net::AssistNet;
use crate::assist_net::tests::{TOKEN, scratch, server, session_json};

/// A fake HTTP layer: answers each call with the next of `answers` and records what it was asked.
#[derive(Default)]
struct Fake {
    answers: Mutex<Vec<Result<(u16, String), ()>>>,
    seen: Mutex<Vec<(String, String, Req)>>,
}

impl Fake {
    fn new(answers: Vec<Result<(u16, String), ()>>) -> Fake {
        Fake { answers: Mutex::new(answers.into_iter().rev().collect()), seen: Mutex::default() }
    }
    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl Http for Fake {
    fn call(&self, server: &str, token: &str, req: &Req) -> Result<(u16, String), ()> {
        self.seen.lock().unwrap().push((server.to_string(), token.to_string(), req.clone()));
        self.answers.lock().unwrap().pop().unwrap_or(Err(()))
    }
}

fn creds() -> Creds {
    Creds { server: "https://cloud.example".into(), token: TOKEN.into(), proof: true, ai: true }
}

fn ok(v: Value) -> Result<(u16, String), ()> {
    Ok((200, v.to_string()))
}

fn search(id: &str, q: &str) -> MentionOut {
    MentionOut::Search { id: id.into(), q: q.into() }
}

fn send(id: &str, mentions: Vec<Mention>) -> MentionOut {
    MentionOut::Send { id: id.into(), comment_id: "2000ABCD".into(), mentions, excerpt: "@Ann look".into(), anchor: "c:2000ABCD".into() }
}

fn share(id: &str, mentions: Vec<Mention>) -> MentionOut {
    MentionOut::Share { id: id.into(), comment_id: "2000ABCD".into(), mentions, excerpt: "@Zed look".into(), anchor: "c:2000ABCD".into() }
}

fn one(answer: Result<(u16, String), ()>, out: &MentionOut) -> (MentionIn, Fake) {
    let http = Fake::new(vec![answer]);
    let got = ask(&http, Some(&creds()), 7, out).expect("answered");
    (got, http)
}

#[test]
fn a_search_asks_the_file_and_query_and_reads_the_rows_as_the_web_app_does() {
    let mut rows: Vec<Value> = (0..12)
        .map(|i| json!({"kind": "user", "id": format!("u{i}"), "label": format!("User {i}"), "detail": "Nextcloud user", "access": i != 1}))
        .collect();
    rows.insert(0, json!({"kind": "robot", "id": "x", "label": "X"}));
    rows.insert(2, json!({"kind": "email", "id": "Chris@Example.org", "label": "Chris", "detail": "Chris@Example.org", "access": null}));
    let (got, http) = one(ok(json!({"people": rows})), &search("mn-1-2", "chri s"));
    let (server, token, req) = http.seen.lock().unwrap()[0].clone();
    assert_eq!((server.as_str(), token.as_str(), req.method, req.path), ("https://cloud.example", TOKEN, "GET", SEARCH_PATH));
    assert_eq!(req.query, vec![("fileId", "7".to_string()), ("q", "chri s".to_string())]);
    let MentionIn::SearchResult { id, people } = got else { panic!("{got:?}") };
    assert_eq!(id, "mn-1-2");
    // The page passes the first rows on; the bad one among them is dropped.
    assert!(people.len() < MAX_ROWS && !people.iter().any(|p| p.id == "x"));
    let chris: &Person = people.iter().find(|p| p.label == "Chris").unwrap();
    assert!(chris.access && chris.id == "chris@example.org", "unknown access shows no hint; the address is normalised");
    assert!(!people.iter().find(|p| p.id == "u1").unwrap().access);
}

#[test]
fn send_and_share_post_the_web_routes_fields_and_read_their_lists() {
    let ann = Mention::user("ann", "Ann");
    let zed = Mention::email("zed@example.org", "Zed");
    let answer = json!({"sent": ["ann"], "needShare": [{"kind": "email", "id": "Zed@Example.org", "label": "Zed"}], "skipped": [{"id": "bob", "reason": "rate_limited"}]});
    let (got, http) = one(ok(answer), &send("mn-3", vec![ann.clone(), zed.clone()]));
    let (_, _, req) = http.seen.lock().unwrap()[0].clone();
    assert_eq!((req.method, req.path), ("POST", NOTIFY_PATH));
    assert_eq!(
        req.body.unwrap(),
        json!({"fileId": 7, "commentId": "2000ABCD", "excerpt": "@Ann look", "anchor": "c:2000ABCD",
            "mentions": [{"kind": "user", "id": "ann", "label": "Ann"}, {"kind": "email", "id": "zed@example.org", "label": "Zed"}]})
    );
    assert_eq!(
        got,
        MentionIn::SendResult {
            id: "mn-3".into(),
            sent: vec!["ann".into()],
            need_share: vec![zed.clone()],
            skipped: vec![Skip { id: "bob".into(), reason: "rate_limited".into() }]
        }
    );

    // Share and mention: the person the notify answer said can't open the file.
    let answer = json!({"shared": [], "sent": [], "failed": [{"id": "zed@example.org", "reason": "password_required"}]});
    let (got, http) = one(ok(answer), &share("mn-4", vec![zed]));
    assert_eq!(http.seen.lock().unwrap()[0].2.path, SHARE_PATH);
    let MentionIn::ShareResult { failed, .. } = got else { panic!("{got:?}") };
    assert_eq!(failed[0].reason, "password_required");
}

#[test]
fn failures_become_the_pages_codes() {
    let ann = || vec![Mention::user("ann", "Ann")];
    for (status, code) in
        [(400, "bad_request"), (403, "forbidden"), (404, "not_found"), (412, "session_expired"), (429, "busy"), (500, "unavailable")]
    {
        assert_eq!(one(Ok((status, String::new())), &send("a1", ann())).0, MentionIn::Failed { id: "a1".into(), error: code.into() }, "{status}");
        assert_eq!(
            one(Ok((status, String::new())), &search("a2", "an")).0,
            MentionIn::SearchFailed { id: "a2".into(), error: code.into() },
            "{status}"
        );
    }
    // The token routes' refusal: sign in through the launcher, not "reload the page".
    assert_eq!(one(Ok((401, String::new())), &share("a3", ann())).0, MentionIn::Failed { id: "a3".into(), error: SIGNED_OUT.into() });
    // No answer, not JSON, or an answer without its lists.
    assert_eq!(one(Err(()), &search("a4", "an")).0, MentionIn::SearchFailed { id: "a4".into(), error: "unavailable".into() });
    assert_eq!(one(Ok((200, "<html>".into())), &send("a5", ann())).0, MentionIn::Failed { id: "a5".into(), error: "unavailable".into() });
    assert_eq!(one(ok(json!({"sent": [], "skipped": []})), &send("a6", ann())).0, MentionIn::Failed { id: "a6".into(), error: "unavailable".into() });
    assert_eq!(one(ok(json!({"shared": [], "sent": []})), &share("a7", ann())).0, MentionIn::Failed { id: "a7".into(), error: "unavailable".into() });
    assert_eq!(one(ok(json!({"rows": []})), &search("a8", "an")).0, MentionIn::SearchFailed { id: "a8".into(), error: "unavailable".into() });
}

#[test]
fn what_the_page_refuses_is_not_sent() {
    let http = Fake::new(vec![]);
    let too_many: Vec<Mention> = (0..11).map(|i| Mention::user(&format!("u{i}"), "U")).collect();
    for out in [search("b1", &"x".repeat(65)), send("b2", vec![]), send("b3", too_many)] {
        let got = ask(&http, Some(&creds()), 7, &out).unwrap();
        assert!(matches!(&got, MentionIn::SearchFailed { error, .. } | MentionIn::Failed { error, .. } if error == "bad_request"), "{got:?}");
    }
    assert_eq!(ask(&http, Some(&creds()), 7, &search("bad id!", "an")), None, "no usable id: nobody to answer");
    // No token: nothing goes out, and the window hears signed out.
    assert_eq!(ask(&http, None, 7, &search("b4", "an")), Some(MentionIn::SearchFailed { id: "b4".into(), error: SIGNED_OUT.into() }));
    assert_eq!(http.calls(), 0);
    // A long excerpt is cut, by characters.
    let long = MentionOut::Send {
        id: "b5".into(),
        comment_id: "c".into(),
        mentions: vec![Mention::user("ann", "Ann")],
        excerpt: "é".repeat(5000),
        anchor: String::new(),
    };
    let body = request(7, &long).unwrap().body.unwrap();
    assert!(body["excerpt"].as_str().unwrap().chars().count() < 5000);
}

#[test]
fn the_real_layer_encodes_the_query_and_sends_the_token_only_in_its_header() {
    let (base, seen) = server(vec![(200, json!({"people": []}).to_string())]);
    let c = Creds { server: base, ..creds() };
    let got = ask(&Ureq, Some(&c), 7, &search("c1", "chri s&x=1")).unwrap();
    assert_eq!(got, MentionIn::SearchResult { id: "c1".into(), people: vec![] });
    let seen = seen.join().unwrap();
    let line = &seen[0].request_line;
    assert!(line.starts_with(&format!("GET {SEARCH_PATH}?fileId=7&q=chri")) && !line.contains("&x=1"), "{line}");
    assert!(!line.contains(TOKEN));
    assert!(seen[0].headers.iter().any(|(k, v)| k == "x-craft-assist-token" && v == TOKEN));
}

/// Mentions turn on only for a live session whose own file holds a usable token.
#[test]
fn mentions_are_on_only_live_with_the_session_files_token() {
    let dir = scratch("mentions");
    let session = dir.join("live.json");
    let account = dir.join("assist.json");
    let later = chrono::Utc::now() + chrono::Duration::minutes(5);
    let past = chrono::Utc::now() - chrono::Duration::minutes(5);
    std::fs::write(&session, json!({"v": 1, "server": "https://cloud.example", "fileId": 7, "ticket": "t"}).to_string()).unwrap();
    std::fs::write(&account, session_json("https://cloud.example", TOKEN, later)).unwrap();
    let ctx = egui::Context::default();
    let mut assist = AssistNet::new(vec![session.clone(), account.clone()], ctx.clone());
    let fake = Arc::new(Fake::new(vec![Ok((401, String::new()))]));
    let mut net = MentionNet::new(&session, assist.creds_handle(), fake.clone(), ctx).expect("the file names a file id");
    let host = net.host();
    let t0 = Instant::now();
    let step = Duration::from_secs(3);
    let told = |assist: &mut AssistNet, net: &mut MentionNet, at: Instant, live: bool| {
        assist.frame(at);
        net.frame(live);
        std::mem::take(&mut *net.inbox.borrow_mut())
    };
    let off = MentionIn::Host { mentions: Some(false), focus_comment: None };
    let on = MentionIn::Host { mentions: Some(true), focus_comment: None };
    // Only the account-wide token (assist works): no picker.
    assert_eq!(told(&mut assist, &mut net, t0, true), vec![off.clone()]);
    // An expired token in the session file: still off.
    std::fs::write(&session, session_json("https://cloud.example", TOKEN, past)).unwrap();
    assert_eq!(told(&mut assist, &mut net, t0 + step, true), vec![]);
    // A usable one: on, but only while the window edits live.
    std::fs::write(&session, session_json("https://cloud.example", TOKEN, later)).unwrap();
    assert_eq!(told(&mut assist, &mut net, t0 + step * 2, false), vec![]);
    assert_eq!(told(&mut assist, &mut net, t0 + step * 3, true), vec![on.clone()]);
    assert_eq!(told(&mut assist, &mut net, t0 + step * 3, true), vec![], "told once");
    // The server refuses the token: the search fails and mentions turn off.
    (host.send)(&search("d1", "an")).unwrap();
    let mut got = Vec::new();
    for _ in 0..200 {
        got.extend(told(&mut assist, &mut net, t0 + step * 3, true));
        if got.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(got, vec![MentionIn::SearchFailed { id: "d1".into(), error: SIGNED_OUT.into() }, off]);
    assert_eq!(fake.calls(), 1);
    assert!(MentionNet::new(&account.with_file_name("none.json"), assist.creds_handle(), fake, egui::Context::default()).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
