//! Pictures while editing live (W12): a picture pasted or inserted by one editor reaches every
//! editor in the room, with its bytes, and the saved file holds it. Before W12 live editing left
//! pictures out (pasted as text with a notice, Insert picture not shared).

use wordcraft_doc::{Document, InlineObject};

use super::*;

/// A one-pixel PNG.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn two(paras: &[&str]) -> (Shared, Ed, Ed, Ed) {
    let relay = relay(None);
    let bytes = file(paras);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    let mut saver = Ed::open(&relay, SERVICE_UID, Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    (relay, a, b, saver)
}

/// The pictures in the body and the bytes each one shows (empty when its data is missing).
fn pictures(d: &Document) -> Vec<usize> {
    d.body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| &p.objects)
        .filter_map(|o| match o {
            InlineObject::Image { media, .. } => Some(d.media.get(media).map_or(0, |m| m.len())),
            _ => None,
        })
        .collect()
}

/// The pictures the saving service writes to the file, read back from it.
fn saved_pictures(saver: &mut Ed) -> Vec<usize> {
    let state = saver.le.checkpoint().unwrap();
    let doc = document_from_state(&saver.s.doc, &state).unwrap();
    let bytes = save_bytes("plan.docx", &doc).unwrap();
    pictures(&wordcraft_engine::io::open_bytes("plan.docx", &bytes).unwrap())
}

fn check(relay: &Shared, a: &mut Ed, b: &mut Ed, saver: &mut Ed, what: &str) {
    let notices = a.le.take_notices();
    settle(relay, &mut [&mut *a, &mut *b, &mut *saver]);
    let pa = pictures(&a.s.doc);
    assert_eq!(pa.len(), 1, "{what}: Alice has the picture (notices {notices:?})");
    assert!(pa[0] > 0, "{what}: with its bytes");
    assert_eq!(pictures(&b.s.doc), pa, "{what}: Bob has the same picture, with its bytes");
    assert_eq!(saved_pictures(saver), pa, "{what}: the saved file holds it");
    assert_eq!(a.le.drift(&a.s), None, "{what}: no drift on Alice");
    assert_eq!(b.le.drift(&b.s), None, "{what}: no drift on Bob");
}

/// A screenshot pasted (the web and desktop paste an image as `insert.picture` with its bytes).
#[test]
fn a_pasted_screenshot_reaches_the_other_editor_and_the_file() {
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": PIXEL})), "the insert ran");
    check(&relay, &mut a, &mut b, &mut saver, "screenshot");
}

/// A picture in pasted HTML (`<img src="data:image/png;base64,...">`, as Word, Google Docs and
/// WordCraft's own copy write it).
#[test]
fn a_picture_in_pasted_html_reaches_the_other_editor_and_the_file() {
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(1);
    let html = format!("<p>Look <img src=\"data:image/png;base64,{PIXEL}\" width=\"20\" height=\"20\" alt=\"dot\"> here</p>");
    assert!(a.run("edit.paste", json!({"text": "Look  here", "html": html, "privateClipboard": false})), "the paste ran");
    check(&relay, &mut a, &mut b, &mut saver, "html picture");
}

/// A picture copied in another WordCraft document (not live) and pasted here.
#[test]
fn a_picture_copied_in_another_wordcraft_document_reaches_the_other_editor() {
    let mut src = Session::new(Document::from_text("Pic: "));
    src.sel = Selection::caret(Pos::body(0, 5));
    src.run("insert.picture", &json!({"data": PIXEL})).unwrap();
    src.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, src.doc.body[0].as_para().unwrap().text.len()) };
    let copied = src.run("edit.copy", &json!({})).unwrap();
    let html = copied["html"].as_str().unwrap_or("").to_string();
    assert!(html.contains("<img"), "the copy's HTML holds the picture");
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(1);
    assert!(a.run("edit.paste", json!({"text": src.clipboard_text.clone(), "html": html, "privateClipboard": false})));
    check(&relay, &mut a, &mut b, &mut saver, "craft to craft");
}

/// A picture copied in the same live document and pasted again (its own copy).
#[test]
fn a_picture_copied_and_pasted_in_the_same_live_document_reaches_the_other_editor() {
    let mut src = Session::new(Document::from_text("Pic: "));
    src.sel = Selection::caret(Pos::body(0, 5));
    src.run("insert.picture", &json!({"data": PIXEL})).unwrap();
    src.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, src.doc.body[0].as_para().unwrap().text.len()) };
    src.run("edit.copy", &json!({})).unwrap();
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.s.clipboard = src.clipboard.clone();
    a.s.clipboard_text = src.clipboard_text.clone();
    a.end_of(1);
    assert!(a.run("edit.paste", json!({"text": a.s.clipboard_text.clone(), "privateClipboard": true})));
    check(&relay, &mut a, &mut b, &mut saver, "own copy");
}

/// A picture already in the file when the room opens reaches a joiner (no change needed).
#[test]
fn a_picture_in_the_file_is_there_for_every_editor() {
    let mut s = Session::new(Document::from_text("Pic: "));
    s.sel = Selection::caret(Pos::body(0, 5));
    s.run("insert.picture", &json!({"data": PIXEL})).unwrap();
    let bytes = save_bytes("plan.docx", &s.doc).unwrap();
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    assert_eq!(pictures(&a.s.doc).len(), 1);
    assert_eq!(pictures(&b.s.doc), pictures(&a.s.doc), "a picture in the file is there for every editor");
}
