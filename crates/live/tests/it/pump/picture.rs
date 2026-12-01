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

/// A PNG of `w` × `h` pixels of noise from `seed`, stored without compression, so its size is
/// known: about `w * h * 3` bytes.
fn noise_png(w: u32, h: u32, seed: u32) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in bytes {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for _ in 0..h {
        raw.push(0);
        raw.extend((0..w * 3).map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        }));
    }
    // zlib, stored blocks.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(*b);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for b in &raw {
        s1 = (s1 + u32::from(*b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    z.extend(((s2 << 16) | s1).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn b64(bytes: &[u8]) -> String {
    wordcraft_engine::cmd::insert::base64_encode(bytes)
}

/// A picture bigger than one picture may be while live (1.5 MB) is made smaller, every editor
/// gets the smaller one, and Alice is told.
#[test]
fn a_big_picture_is_made_smaller_shared_and_says_so() {
    let big = noise_png(900, 900, 1);
    assert!(big.len() > wordcraft_engine::cmd::insert::live_pictures::LIVE_PICTURE_BYTES, "the picture is over the cap");
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": b64(&big)})), "the insert ran");
    let width = pictures_width(&a.s.doc);
    assert_eq!(a.le.take_notices(), [wordcraft_live::PICTURE_SHRUNK], "Alice is told");
    check(&relay, &mut a, &mut b, &mut saver, "big picture");
    let pa = pictures(&a.s.doc);
    assert!(pa[0] <= wordcraft_engine::cmd::insert::live_pictures::LIVE_PICTURE_BYTES, "it was made smaller: {pa:?}");
    assert_eq!(pictures_width(&b.s.doc), width, "it shows at the size of the picture inserted");
}

/// The width each body picture shows at, points.
fn pictures_width(d: &Document) -> Vec<u32> {
    d.body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| &p.objects)
        .filter_map(|o| match o {
            InlineObject::Image { w, .. } => Some(w.round() as u32),
            _ => None,
        })
        .collect()
}

/// Pictures added while live share the room's cap (6 MB): one past it is refused, saying why,
/// and nothing of it is shared; a paste past it keeps its text and names the picture.
#[test]
fn pictures_past_the_room_cap_are_refused() {
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    // Each just under the cap of one picture, so none is shrunk.
    let mut added = 0;
    for seed in 1.. {
        let pic = noise_png(690, 690, seed);
        assert!(pic.len() <= wordcraft_engine::cmd::insert::live_pictures::LIVE_PICTURE_BYTES);
        a.end_of(0);
        if !a.run("insert.picture", json!({"data": b64(&pic)})) {
            break;
        }
        added += pic.len();
        settle(&relay, &mut [&mut a, &mut b, &mut saver]);
        assert!(seed < 10, "the room is capped");
    }
    assert!(added <= wordcraft_engine::cmd::insert::live_pictures::LIVE_ROOM_BYTES, "{added}");
    assert!(added > wordcraft_engine::cmd::insert::live_pictures::LIVE_ROOM_BYTES / 2, "{added}");
    let n = pictures(&a.s.doc).len();
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(pictures(&b.s.doc), pictures(&a.s.doc), "Bob has what Alice has");
    // A paste of another picture with text: the text comes, the picture does not.
    let html = format!("<p>Text <img src=\"data:image/png;base64,{}\"></p>", b64(&noise_png(690, 690, 99)));
    a.end_of(1);
    assert!(a.run("edit.paste", json!({"text": "Text ", "html": html, "privateClipboard": false})));
    assert_eq!(a.le.take_notices(), ["Pasted as text: pictures can't be shared while others are editing."]);
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(pictures(&a.s.doc).len(), n, "no picture past the cap");
    assert!(texts(&b.s.doc).join("\n").contains("WorldText"), "{:?}", texts(&b.s.doc));
    assert_eq!(a.le.drift(&a.s), None);
    assert_eq!(b.le.drift(&b.s), None);
}

/// Undo and Redo of an inserted picture reach the other editor.
#[test]
fn undo_and_redo_of_a_picture_are_shared() {
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": PIXEL})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(pictures(&b.s.doc).len(), 1);
    assert!(a.run("edit.undo", json!({})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    assert!(pictures(&a.s.doc).is_empty() && pictures(&b.s.doc).is_empty(), "undone on both");
    assert_eq!(texts(&b.s.doc), ["Hello", "World"]);
    assert!(a.run("edit.redo", json!({})));
    check(&relay, &mut a, &mut b, &mut saver, "redo");
}

/// Someone who joins after a picture was added gets it, with its bytes.
#[test]
fn a_joiner_gets_the_pictures_added_before() {
    let relay = relay(None);
    let bytes = file(&["Hello", "World"]);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": PIXEL})));
    settle(&relay, &mut [&mut a]);
    let mut c = Ed::open(&relay, "carol", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut c]);
    let pa = pictures(&a.s.doc);
    assert_eq!(pa.len(), 1);
    assert_eq!(pictures(&c.s.doc), pa, "Carol has the picture, with its bytes");
    assert_eq!(c.le.drift(&c.s), None);
}

/// The bytes of everything the relay carried so far.
fn carried(relay: &Shared) -> usize {
    relay.borrow().log.iter().map(|m| serde_json::to_vec(m).map_or(0, |v| v.len())).sum()
}

/// A new paragraph after a picture does not send the picture's bytes again, and splitting its
/// paragraph sends them once, not twice (a split copies a block's attributes).
#[test]
fn a_new_paragraph_by_a_picture_does_not_send_its_bytes_again() {
    let pic = noise_png(500, 500, 7);
    let (relay, mut a, mut b, mut saver) = two(&["Hello", "World"]);
    a.end_of(0);
    assert!(a.run("insert.picture", json!({"data": b64(&pic)})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let start = carried(&relay);
    // Enter after the picture, and typing there.
    a.end_of(0);
    assert!(a.run("text.newParagraph", json!({})));
    assert!(a.run("text.insert", json!({"text": "Next"})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let enter = carried(&relay) - start;
    assert!(enter < pic.len() / 4, "Enter after a picture carried {enter} bytes, the picture is {}", pic.len());
    // Enter before the picture moves it to a new paragraph: its bytes go once.
    a.caret(0, 2);
    let before = carried(&relay);
    assert!(a.run("text.newParagraph", json!({})));
    settle(&relay, &mut [&mut a, &mut b, &mut saver]);
    let split = carried(&relay) - before;
    assert!(split < pic.len() * 3 / 2 * 4 / 3, "a split carried {split} bytes, the picture is {}", pic.len());
    assert_eq!(texts(&b.s.doc), texts(&a.s.doc));
    check(&relay, &mut a, &mut b, &mut saver, "after the splits");
}
