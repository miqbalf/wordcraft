//! Files and edits live editing can't share, refused up front with one clear notice
//! (live unblock A, fix round).

use std::sync::Arc;

use wordcraft_doc::{Block, InlineObject, Paragraph};
use wordcraft_live::{REPLACE_REFUSED, TRACKED_ONLY};

use super::*;

/// A file that allows only tracked changes (Restrict Editing) can't be edited untracked: it
/// opens read-only for the session, with one notice, and never refuses keystroke by keystroke.
#[test]
fn a_file_that_allows_only_tracked_changes_opens_read_only_with_one_notice() {
    let mut doc = plain(&["Hello", "World"]);
    doc.settings.track_changes = true;
    doc.settings.protection = Some("trackedChanges".into());
    let bytes = save_bytes("plan.docx", &doc).unwrap();
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    for (who, e) in [("alice", &mut a), ("bob", &mut b)] {
        assert_eq!(e.le.take_notices(), [TRACKED_ONLY], "{who} is told once");
        assert!(!e.le.editable(), "{who}: read-only for the session");
        assert!(!e.le.allows("text.insert") && !e.le.allows("edit.paste"), "{who}: editing is greyed out");
        assert!(e.le.allows("edit.copy") || e.s.registry.get("edit.copy").is_none(), "{who}: what changes nothing still runs");
    }
    assert!(matches!(a.le.status(), LiveStatus::Live { .. }), "still in the room, seeing the others");
    a.end_of(0);
    assert!(!a.run("text.insert", json!({"text": "x"})), "an edit that arrives anyway is refused");
    assert_eq!(a.le.take_notices(), [TRACKED_ONLY], "with the same reason");
    settle(&relay, &mut [&mut a, &mut b]);
    assert_eq!(texts(&b.s.doc), ["Hello", "World"], "nothing was sent");
    assert!(b.le.take_notices().is_empty(), "Bob hears nothing more");
}

/// A Replace whose match holds a picture from the file is refused with its own reason, and the
/// status line does not claim replacements that were put back.
#[test]
fn a_refused_replace_says_why_and_clears_the_status_line() {
    let mut doc = plain(&["Before", "After"]);
    doc.media.insert("pixel.png".into(), Arc::new(wordcraft_engine::cmd::insert::base64_decode(super::paste::PIXEL).unwrap()));
    let mut p = Paragraph::with_text("A", Default::default());
    p.insert_object(
        1,
        InlineObject::Image {
            media: "pixel.png".into(),
            w: 12.0,
            h: 12.0,
            alt: "dot".into(),
            float: Default::default(),
            crop: Default::default(),
            fx: Default::default(),
            ole: None,
        },
        &Default::default(),
    )
    .unwrap();
    doc.body.insert(1, Arc::new(Block::Para(p)));
    let bytes = save_bytes("plan.docx", &doc).unwrap();
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    let before = a.s.doc.clone();
    a.caret(0, 0);
    let _ = a.run("edit.replaceAll", json!({"text": "^g", "with": ""}));
    assert_eq!(a.le.take_notices(), [REPLACE_REFUSED]);
    assert!(a.s.status.is_empty(), "no \"We made 1 replacements\" left: {:?}", a.s.status);
    assert!(before.same_content(&a.s.doc), "put back");
    settle(&relay, &mut [&mut a, &mut b]);
    assert_same(&a, &b, "nothing was shared");
}
