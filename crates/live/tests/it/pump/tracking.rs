//! Live editing a file saved with Track Changes on (live unblock A, trap 1): tracked changes
//! are not shared yet, so edits are made without tracking, the user is told once, and the file
//! keeps the setting.

use wordcraft_engine::io::open_bytes;
use wordcraft_live::TRACKING_PAUSED;

use super::*;

fn tracked_file(paras: &[&str]) -> Vec<u8> {
    let mut doc = plain(paras);
    doc.settings.track_changes = true;
    save_bytes("plan.docx", &doc).unwrap()
}

#[test]
fn a_file_saved_with_track_changes_on_is_edited_live_untracked() {
    let bytes = tracked_file(&["Hello", "World"]);
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    let mut saver = Ed::open(&relay, SERVICE_UID, Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    for (who, e) in [("alice", &mut a), ("bob", &mut b)] {
        assert_eq!(e.le.take_notices(), [TRACKING_PAUSED], "{who} is told once");
    }

    // Typing, a paste, a deletion and formatting are all shared.
    a.end_of(0);
    assert!(a.run("text.insert", json!({"text": " there"})));
    assert!(a.run("edit.paste", json!({"text": " one\ntwo", "privateClipboard": false})));
    b.caret(1, 0);
    assert!(b.run("text.delete", json!({})));
    b.s.sel = Selection { anchor: Pos::body(1, 0), focus: Pos::body(1, 3) };
    assert!(b.run("format.bold", json!({})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_same(&a, &b, "after untracked edits");
    assert_eq!(texts(&b.s.doc), ["Hello there one", "two", "orld"]);
    for (who, e) in [("alice", &a), ("bob", &b)] {
        assert!(e.s.doc.revisions.is_empty(), "{who}: nothing was tracked");
        assert!(!e.s.doc.settings.track_changes, "{who}: Track Changes is off while live");
    }
    assert!(a.le.take_notices().is_empty() && b.le.take_notices().is_empty(), "told only once, and nothing was refused");

    // The saved file has the edits and keeps Track Changes on.
    let state = saver.le.checkpoint().unwrap();
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert_eq!(texts(&saved), texts(&a.s.doc));
    let reopened = open_bytes("plan.docx", &save_bytes("plan.docx", &saved).unwrap()).unwrap();
    assert!(reopened.settings.track_changes, "the file still tracks changes");
    assert!(reopened.revisions.is_empty(), "and holds no tracked change from the live edits");

    // Every other save the window makes writes Track Changes on too: a copy's bytes (a browser
    // download, the control channel) and Save As to a path (the desktop).
    for name in ["copy.docx", "copy.odt"] {
        let back = open_bytes(name, &save_bytes(name, &a.s.doc).unwrap()).unwrap();
        assert!(back.settings.track_changes, "{name}: Track Changes on");
    }
    let dir = std::env::temp_dir().join(format!("wordcraft-live-tracking-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, copy) in [("as.docx", false), ("copy.docx", true)] {
        let path = dir.join(name);
        a.s.run("file.saveAs", &json!({"path": path.to_string_lossy(), "copy": copy})).unwrap();
        assert!(wordcraft_engine::io::open_path(&path).unwrap().settings.track_changes, "Save As {name}: Track Changes on");
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!a.s.doc.settings.track_changes, "the window stays paused while live");

    // Leaving live editing turns it on again in the window.
    let copies = a.le.stop(&mut a.s);
    assert!(copies.is_empty());
    assert!(a.s.doc.settings.track_changes, "Track Changes is on again after live editing");
    assert!(!a.s.doc.settings.track_changes_paused);
}

/// Review C-1: a plain Undo resyncs the window from the replica, which rebuilds the parts
/// outside the body from the file as opened. Track Changes stays paused there, so the edit after
/// the Undo is shared untracked and nothing is refused.
#[test]
fn track_changes_stays_paused_after_an_undo() {
    let bytes = tracked_file(&["Hello", "World"]);
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    let mut saver = Ed::open(&relay, SERVICE_UID, Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let _ = (a.le.take_notices(), b.le.take_notices());
    a.end_of(0);
    assert!(a.run("text.insert", json!({"text": " there"})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("edit.undo", json!({})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["Hello", "World"], "the Undo was shared");
    for (who, e) in [("alice", &a), ("bob", &b)] {
        assert!(!e.s.doc.settings.track_changes && e.s.doc.settings.track_changes_paused, "{who}: still paused after the Undo");
    }
    a.end_of(0);
    assert!(a.run("text.insert", json!({"text": " again"})), "the edit after the Undo is taken");
    b.end_of(1);
    assert!(b.run("text.insert", json!({"text": "!"})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_same(&a, &b, "after the Undo");
    assert_eq!(texts(&b.s.doc), ["Hello again", "World!"]);
    for (who, e) in [("alice", &a), ("bob", &b)] {
        assert!(e.s.doc.revisions.is_empty(), "{who}: nothing was tracked");
        assert!(!e.s.doc.settings.track_changes && e.s.doc.settings.track_changes_paused, "{who}: still paused");
    }
    assert!(a.le.take_notices().is_empty() && b.le.take_notices().is_empty(), "nothing was refused");
    let state = saver.le.checkpoint().unwrap();
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let saved = saver.le.saved_document(&saver.s, &state).unwrap();
    assert!(saved.settings.track_changes, "the file still tracks changes");
}

/// A file without Track Changes says nothing about it.
#[test]
fn a_file_without_track_changes_says_nothing() {
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &file(&["Hello"]));
    settle(&relay, &mut [&mut a]);
    assert!(!a.le.take_notices().contains(&TRACKING_PAUSED.to_string()));
}
