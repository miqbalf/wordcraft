//! W4a (exclusive steps, wave 1a): the page-setup commands and the page-number commands, as
//! steps. Design 7.3 (convergence under typing), 3 rows 15-17 (Undo and Redo of a step) and the
//! saved-file round trip: the saver's file, opened again in a fresh session, equals every
//! editor's document.
use wordcraft_doc::section::NumFormat;
use wordcraft_engine::io::open_bytes;

use super::*;

/// The page-setup commands (design 6.2, wave 1a) with parameters that change a plain file. The
/// bool says whether the command must change the plain fixture (`layout.fitOnePage` leaves a
/// one-page file as it is).
const LAYOUT: &[(&str, &str, bool)] = &[
    ("layout.margins", r#"{"top": 36, "bottom": 36, "left": 36, "right": 36}"#, true),
    ("layout.margins", r#"{"preset": "narrow", "gutter": 10, "mirror": true}"#, true),
    ("layout.orientation", r#"{"value": "landscape"}"#, true),
    ("layout.size", r#"{"name": "A4"}"#, true),
    ("layout.size", r#"{"width": 400, "height": 600}"#, true),
    ("layout.columns", r#"{"count": 2}"#, true),
    ("layout.columns", r#"{"count": 3, "space": 20, "separator": true, "apply": "document"}"#, true),
    ("layout.break", r#"{"kind": "nextPage"}"#, true),
    ("layout.break", r#"{"kind": "continuous"}"#, true),
    ("layout.break", r#"{"kind": "oddPage"}"#, true),
    ("layout.lineNumbers", r#"{"value": "restartPage", "countBy": 5}"#, true),
    ("layout.hyphenation", r#"{"value": true, "zone": 20, "caps": false}"#, true),
    ("layout.fitOnePage", "{}", false),
    ("layout.pageSetup", "{}", true),
    ("layout.verticalAlign", r#"{"value": "center"}"#, true),
    ("layout.sectionRtl", r#"{"value": true}"#, true),
    ("layout.textDirection", r#"{"value": "down"}"#, true),
    ("layout.differentFirstPage", r#"{"value": true}"#, true),
    ("layout.differentOddEven", r#"{"value": true}"#, true),
    ("layout.documentGrid", r#"{"type": "lines", "linesPerPage": 30}"#, true),
    ("layout.pageNumberFormat", r#"{"format": "upperRoman", "start": 3}"#, true),
];

/// The `layout.pageSetup` parameters change the page's top margin; the others are as listed.
fn params_for(id: &str, text: &str, doc: &Document) -> Value {
    if id == "layout.pageSetup" {
        let mut section = serde_json::to_value(&doc.last_section).unwrap();
        section["marginTop"] = json!(50.0);
        section["landscape"] = json!(true);
        return json!({ "section": section });
    }
    serde_json::from_str(text).unwrap()
}

/// Four editors, the saver last, in a room over `bytes` (or the usual three paragraphs).
fn four(bytes: Option<Vec<u8>>) -> (Room, Ed, Ed, Ed, Ed) {
    let mut room = Room::new(&["Alpha beta", "Gamma", "Delta"]);
    if let Some(b) = bytes {
        room.bytes = b;
    }
    let (mut a, mut b, mut c, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.steps_available(), "the room takes steps");
    (room, a, b, c, saver)
}

/// The saver's file for the room, opened again in a fresh session.
fn reopened(room: &Room, saver: &mut Ed) -> Document {
    // One checkpoint at a time: let an earlier one (the comparison helper takes one) finish.
    for _ in 0..5 {
        saver.pump();
        room.clock.add(10.0);
        let _ = saver.le.take_save_events();
    }
    let state = saver.le.checkpoint().unwrap();
    let doc = saver.le.document_from_checkpoint(&state).unwrap();
    open_bytes("plan.docx", &save_bytes("plan.docx", &doc).unwrap()).unwrap()
}

/// `d` written to a file and read again, as a save and a reopen do (the file keeps page sizes in
/// twips, so a size such as A4 is rounded).
fn roundtrip(d: &Document) -> Document {
    open_bytes("plan.docx", &save_bytes("plan.docx", d).unwrap()).unwrap()
}

/// How many `PAGE` fields (and `NUMPAGES` fields) the parts of `d` hold, split into headers and
/// footers.
fn counts(d: &Document) -> (usize, usize, usize) {
    let (mut header, mut footer, mut pages) = (0, 0, 0);
    for p in d.parts.values() {
        let dump = format!("{:?}", p.blocks);
        let n = dump.matches("instr: \"PAGE\"").count();
        match p.kind {
            wordcraft_doc::PartKind::Header => header += n,
            wordcraft_doc::PartKind::Footer => footer += n,
            _ => {}
        }
        pages += dump.matches("instr: \"NUMPAGES\"").count();
    }
    (header, footer, pages)
}

/// The `PAGE` fields in the body's paragraphs.
fn body_page_fields(d: &Document) -> usize {
    d.body.iter().filter_map(|b| b.as_para()).map(|p| format!("{:?}", p.objects).matches("instr: \"PAGE\"").count()).sum()
}

/// Design 7.3 for the page-setup commands: the holder runs each while two peers type before,
/// during and after; every editor and the saver's file, opened again, end up the same.
#[test]
fn layout_steps_converge_while_two_peers_type() {
    for (id, text, must_change) in LAYOUT {
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        assert!(a.le.class(id).is_step(), "{id} runs as a step");
        typing(&mut b, 1, " b1");
        typing(&mut c, 2, " c1");
        b.pump();
        a.caret(0, 2);
        let before = a.s.doc.clone();
        let params = params_for(id, text, &before);
        let r = a.le.run(&mut a.s, id, &params);
        assert!(r.is_ok(), "{id} {text}: {r:?}");
        typing(&mut b, 1, " b2");
        typing(&mut c, 2, " c2");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        if *must_change {
            assert!(!a.s.doc.same_content(&before), "{id} {text} changed the document");
        }
        typing(&mut b, 1, " b3");
        typing(&mut c, 2, " c3");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(!room.held(), "{id}: the lock went back");
        assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
        if *must_change {
            assert_eq!(room.step_ops(), 1, "{id}: one op");
        } else {
            assert!(room.step_ops() <= 1, "{id}: at most one op");
        }
        let t = texts(&a.s.doc).join("|");
        assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id} {text}"));
        // The saved file, opened again, holds the new page setup.
        let back = reopened(&room, &mut saver);
        let held = roundtrip(&a.s.doc);
        assert!(back.same_content(&held), "{id}: the saved file is the holder's document");
        assert_eq!(back.last_section, held.last_section, "{id}: the page setup is saved");
    }
}

/// A joiner after a step, before any save, has the page setup of every command.
#[test]
fn a_joiner_after_each_layout_step_matches() {
    for (id, text, _) in LAYOUT {
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        a.caret(0, 1);
        let params = params_for(id, text, &a.s.doc);
        assert!(a.le.run(&mut a.s, id, &params).is_ok(), "{id}");
        typing(&mut b, 2, " more");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let mut late = room.open("late");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
        assert_same(&a, &late, &format!("{id}: a joiner"));
        assert_eq!(a.s.doc.changed_outside_body(&late.s.doc), None, "{id}: a joiner, outside the body");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut late, &mut saver], 4, &format!("{id}: a joiner"));
    }
}

/// Design 3, rows 15-17: Undo of each page-setup step puts the file's setup back on every
/// editor; Redo, where the step history holds it, brings it back.
#[test]
fn layout_steps_undo_and_redo() {
    let mut redone = 0;
    for (id, text, must_change) in LAYOUT {
        if !must_change {
            continue;
        }
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        let file = a.s.doc.clone();
        a.caret(0, 1);
        let params = params_for(id, text, &file);
        assert!(a.le.run(&mut a.s, id, &params).is_ok(), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let after = a.s.doc.clone();
        assert!(!after.same_content(&file), "{id}: it changed the file");
        assert!(a.run("edit.undo", json!({})), "{id}: Undo");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}: the Undo happened");
        assert_unchanged(&a, &file, &format!("{id}: Undo on the holder"));
        assert_unchanged(&b, &file, &format!("{id}: Undo on the other editor"));
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id}: after the Undo"));
        redone += usize::from(a.le.step_history_can(true));
        if a.le.step_history_can(true) {
            assert!(a.run("edit.redo", json!({})), "{id}: Redo");
            settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
            assert!(a.le.take_step_failures().is_empty(), "{id}: the Redo happened");
            assert_unchanged(&b, &after, &format!("{id}: Redo"));
            assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id}: after the Redo"));
        }
    }
    eprintln!("Redo ran for {redone} of the page-setup commands");
    let expected = LAYOUT.iter().filter(|(_, _, change)| *change).count();
    assert_eq!(redone, expected, "Redo ran for every row that changes the file");
}

/// Every position and alignment of Insert Page Number: one step, the number in the right part
/// (a header, a footer, or the body for `current`), the same on every editor and in the saved
/// file opened again.
#[test]
fn page_number_converges_in_every_position() {
    let mut cases = Vec::new();
    for position in ["top", "bottom", "current"] {
        for align in ["left", "center", "right"] {
            cases.push(json!({"position": position, "align": align}));
        }
    }
    cases.push(json!({"position": "bottom", "align": "center", "format": "x of y"}));
    cases.push(json!({"position": "top", "align": "right", "format": "x of y"}));
    for params in cases {
        let what = params.to_string();
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        typing(&mut b, 1, " b1");
        typing(&mut c, 2, " c1");
        a.caret(0, 2);
        let before = a.s.doc.clone();
        assert_eq!(a.le.class("insert.pageNumber"), Class::Step);
        assert!(a.le.run(&mut a.s, "insert.pageNumber", &params).is_ok(), "{what}");
        typing(&mut b, 1, " b2");
        typing(&mut c, 2, " c2");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        typing(&mut b, 1, " b3");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{what}: the step happened");
        assert_eq!(room.step_ops(), 1, "{what}: one op");
        assert!(!room.held(), "{what}: the lock went back");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &what);
        let back = reopened(&room, &mut saver);
        let (header, footer, pages) = counts(&back);
        let current = body_page_fields(&back);
        let (want_h, want_f, want_cur) = match params["position"].as_str().unwrap() {
            "top" => (1, 0, 0),
            "bottom" => (0, 1, 0),
            _ => (0, 0, 1),
        };
        assert_eq!((header, footer, current), (want_h, want_f, want_cur), "{what}: the saved file holds the number");
        assert_eq!(pages > 0, params.get("format").is_some(), "{what}: `x of y` brings NUMPAGES");
        assert_eq!(counts(&before), (0, 0, 0));
        // Every editor shows it, not only the holder.
        for (k, e) in [&b, &c].into_iter().enumerate() {
            assert_eq!(counts(&e.s.doc).0 + counts(&e.s.doc).1 + body_page_fields(&e.s.doc), 1, "{what}: editor {k} shows the number");
        }
        assert!(back.same_content(&roundtrip(&a.s.doc)), "{what}: the saved file equals the holder's document");
    }
}

/// Insert Page Number twice (the same place, then another alignment, then the other part): the
/// second replaces the first's paragraph, never doubles it, whoever runs it; two holders asking
/// in one pump land in one order.
#[test]
fn page_number_twice_replaces_it_and_holders_queue() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "bottom", "align": "center"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    b.caret(1, 0);
    assert!(b.run("insert.pageNumber", json!({"position": "bottom", "align": "right"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        assert_eq!(counts(&e.s.doc), (0, 1, 0), "editor {k}: one footer number");
    }
    // Two holders in one pump: a top number and a bottom number with the other's alignment.
    a.caret(0, 0);
    c.caret(2, 0);
    typing(&mut b, 1, " busy");
    assert!(a.le.run(&mut a.s, "insert.pageNumber", &json!({"position": "top", "align": "left"})).is_ok());
    assert!(c.le.run(&mut c.s, "insert.pageNumber", &json!({"position": "bottom", "align": "left", "format": "x of y"})).is_ok());
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty() && c.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), 4, "four steps, one op each");
    let (h, f, n) = counts(&b.s.doc);
    assert_eq!((h, f), (1, 1), "one header number and one footer number");
    assert_eq!(n, 1, "the footer says `x of y`");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "two holders");
    let back = reopened(&room, &mut saver);
    assert_eq!(counts(&back), (1, 1, 1), "the saved file");
}

/// Page numbers, then their format by another editor, then the format by a third; a joiner
/// before the save; the saved file reads back the format and the start, and the numbers.
#[test]
fn page_number_format_round_trips_through_the_saved_file() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "bottom", "align": "center"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    typing(&mut c, 2, " c1");
    b.caret(1, 0);
    assert!(b.run("layout.pageNumberFormat", json!({"format": "upperRoman", "start": 3})));
    typing(&mut c, 2, " c2");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        assert_eq!(e.s.doc.last_section.page_num_format, NumFormat::UpperRoman, "editor {k}");
        assert_eq!(e.s.doc.last_section.page_num_start, Some(3), "editor {k}");
    }
    // A joiner before the save sees the format and the number.
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!(late.s.doc.last_section.page_num_format, NumFormat::UpperRoman);
    assert_eq!(counts(&late.s.doc), (0, 1, 0));
    // The start is kept when only the format changes, cleared with null.
    c.caret(0, 0);
    assert!(c.run("layout.pageNumberFormat", json!({"format": "lowerLetter"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!((a.s.doc.last_section.page_num_format, a.s.doc.last_section.page_num_start), (NumFormat::LowerLetter, Some(3)));
    assert!(a.run("layout.pageNumberFormat", json!({"start": null})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!(late.s.doc.last_section.page_num_start, None);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut late, &mut saver], 4, "the format steps");
    let back = reopened(&room, &mut saver);
    assert_eq!(back.last_section.page_num_format, NumFormat::LowerLetter, "the saved format");
    assert_eq!(back.last_section.page_num_start, None, "the saved start");
    assert_eq!(counts(&back), (0, 1, 0), "the saved number");
}

/// Undo and Redo of Insert Page Number, and the refusal when another editor's step wrote the
/// same part since (design 3, rows 15 and 16).
#[test]
fn page_number_undo_redo_and_conflict() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    let file = a.s.doc.clone();
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "top", "align": "right"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let numbered = a.s.doc.clone();
    typing(&mut b, 1, " bob");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert_eq!(counts(&b.s.doc), (1, 0, 0));
    // Alice's Undo takes the number back and leaves Bob's typing.
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(counts(&b.s.doc), (0, 0, 0), "the number is gone on Bob");
    assert_eq!(counts(&c.s.doc), (0, 0, 0), "the number is gone on Carol");
    assert!(texts(&b.s.doc).contains(&"Gamma bob".to_string()), "Bob's typing stays");
    assert_eq!(a.s.doc.changed_outside_body(&file), None, "outside the body as in the file");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undo");
    assert_eq!(counts(&reopened(&room, &mut saver)), (0, 0, 0), "the saved file has none");
    // Redo brings it back.
    assert!(a.le.step_history_can(true), "the number can be redone");
    {
        assert!(a.run("edit.redo", json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.take_step_failures().is_empty());
        assert_eq!(counts(&b.s.doc), (1, 0, 0), "Redo brings the number back");
        assert_eq!(b.s.doc.parts.len(), numbered.parts.len());
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Redo");
    }
    // A new number by Alice, then Bob replaces it in a step of his own: Alice's Undo is refused.
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "bottom", "align": "left"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    b.caret(0, 0);
    assert!(b.run("insert.pageNumber", json!({"position": "bottom", "align": "right"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let _ = a.le.take_notices();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let failed = a.le.take_step_failures();
    assert!(matches!(failed.as_slice(), [StepFailure::UndoConflict { .. }]), "{failed:?}");
    assert_eq!(counts(&b.s.doc).1, 1, "Bob's number stays");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the refused Undo");
}

/// A file with two sections: a page-setup step in the first section writes the first section's
/// properties (they live in the body), one in the last writes `sect`. Both go through the room
/// and the saved file keeps the two apart.
#[test]
fn page_setup_in_a_two_section_file() {
    let mut s = Session::new(plain(&["One", "Two", "Three", "Four"]));
    s.sel = Selection::caret(Pos::body(1, 1));
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    let bytes = save_bytes("plan.docx", &s.doc).unwrap();
    let (room, mut a, mut b, mut c, mut saver) = four(Some(bytes));
    let first = a.s.doc.clone();
    assert!(a.s.doc.body.len() >= 4);
    // Alice, in the first section; Bob, in the last; Carol types around them.
    a.caret(0, 1);
    b.caret(b.s.doc.body.len() - 1, 0);
    typing(&mut c, 0, " c1");
    assert!(a.le.run(&mut a.s, "layout.orientation", &json!({"value": "landscape"})).is_ok());
    assert!(b.le.run(&mut b.s, "layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 2})).is_ok());
    typing(&mut c, 0, " c2");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty() && b.le.take_step_failures().is_empty());
    assert_ne!(a.s.doc.body, first.body, "the first section's properties live in the body");
    assert!(!a.s.doc.last_section.landscape, "the last section kept its page");
    assert_eq!(a.s.doc.last_section.page_num_format, NumFormat::LowerRoman);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "two sections");
    // Page numbers, margins and columns on the first section too.
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "bottom", "align": "center"})));
    assert!(a.run("layout.margins", json!({"preset": "wide"})));
    assert!(a.run("layout.columns", json!({"count": 2, "apply": "section"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "two sections, more steps");
    let back = reopened(&room, &mut saver);
    assert!(back.same_content(&roundtrip(&a.s.doc)), "the saved file keeps both sections");
    assert_eq!(counts(&back).1, 1);
}

/// The slow page-setup command asks for the long lease and still ends in one op or none.
#[test]
fn fit_one_page_is_a_slow_step() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    assert_eq!(a.le.class("layout.fitOnePage"), Class::StepSlow);
    a.caret(0, 0);
    let _ = a.le.run(&mut a.s, "layout.fitOnePage", &json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(room.step_ops() <= 1);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "fit one page");
}

/// The two layout commands that change nothing stay views: no lock, no op.
#[test]
fn layout_readers_are_views() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    for id in ["layout.section", "layout.manualHyphenation"] {
        assert_eq!(a.le.class(id), Class::View, "{id}");
        assert!(a.run(id, json!({})), "{id}");
    }
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert_eq!(room.step_ops(), 0);
}

// Fix round 1 (review of W4a).

/// Header and footer parts that no section refers to.
fn orphans(d: &Document) -> Vec<u32> {
    let mut refs = std::collections::BTreeSet::new();
    for (_, s) in d.sections() {
        for h in [s.headers, s.footers] {
            refs.extend([h.default, h.first, h.even].into_iter().flatten());
        }
    }
    d.parts
        .iter()
        .filter(|(_, p)| matches!(p.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer))
        .map(|(id, _)| *id)
        .filter(|id| !refs.contains(id))
        .collect()
}

/// A file of four paragraphs with a section break after the second one.
fn two_section_bytes() -> Vec<u8> {
    let mut s = Session::new(plain(&["One", "Two", "Three", "Four"]));
    s.sel = Selection::caret(Pos::body(1, 1));
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    save_bytes("plan.docx", &s.doc).unwrap()
}

/// What the saver writes, as a save does it: checkpoint, wait for the room's answer, announce
/// the file, and open the bytes again.
fn save(room: &Room, saver: &mut Ed) -> Document {
    for _ in 0..5 {
        saver.pump();
        room.clock.add(10.0);
        let _ = saver.le.take_save_events();
    }
    let state = saver.le.checkpoint().unwrap();
    let mut seq = None;
    for _ in 0..40 {
        saver.pump();
        room.clock.add(10.0);
        for ev in saver.le.take_save_events() {
            if let wordcraft_live::SaveEvent::Checkpointed { seq: s } = ev {
                seq = Some(s);
            }
        }
        if seq.is_some() {
            break;
        }
    }
    saver.le.announce_saved(seq.expect("the checkpoint was acknowledged"), "etag-w4a").unwrap();
    let doc = saver.le.document_from_checkpoint(&state).unwrap();
    roundtrip(&doc)
}

/// I-1: Layout > Page Setup with a whole section runs after another editor's step that ran
/// first. It applies what its section changed and keeps what the other step wrote (the footer
/// reference), on every editor and in the saved file; no part is left without a section.
#[test]
fn page_setup_made_before_another_step_keeps_that_steps_footer() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    a.caret(0, 1);
    b.caret(1, 0);
    let mut section = serde_json::to_value(&a.s.doc.last_section).unwrap();
    section["marginTop"] = json!(50.0);
    section["landscape"] = json!(true);
    (section["pageW"], section["pageH"]) = (section["pageH"].clone(), section["pageW"].clone());
    // Bob's step is first in line. Alice's waits for it, with the section she made before.
    assert!(b.le.run(&mut b.s, "insert.pageNumber", &json!({"position": "bottom", "align": "center"})).is_ok());
    assert!(a.le.run(&mut a.s, "layout.pageSetup", &json!({ "section": section })).is_ok());
    typing(&mut c, 2, " c1");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty() && b.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), 2, "two steps");
    let check = |d: &Document, who: &str| {
        let x = &d.last_section;
        assert!(x.footers.default.is_some(), "{who}: the footer reference survives");
        assert_eq!((x.margin_top, x.landscape), (50.0, true), "{who}: the page setup is applied");
        assert_eq!(counts(d), (0, 1, 0), "{who}: the page number is there");
        assert_eq!(orphans(d), Vec::<u32>::new(), "{who}: no part without a section");
    };
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        check(&e.s.doc, &format!("editor {k}"));
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "page setup after a page number");
    check(&reopened(&room, &mut saver), "the saved file");
}

/// The other page-setup commands carry values, not a section: steps from several editors that
/// change different fields of one section in one pump all land, none puts another's field back.
#[test]
fn concurrent_field_steps_on_one_section_keep_each_other() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    for e in [&mut a, &mut b, &mut c] {
        e.caret(0, 0);
    }
    assert!(a.le.run(&mut a.s, "layout.margins", &json!({"top": 36, "bottom": 36, "left": 36, "right": 36})).is_ok());
    assert!(b.le.run(&mut b.s, "layout.orientation", &json!({"value": "landscape"})).is_ok());
    assert!(c.le.run(&mut c.s, "layout.pageNumberFormat", &json!({"format": "upperRoman", "start": 3})).is_ok());
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    for e in [&mut a, &mut b, &mut c] {
        assert!(e.le.take_step_failures().is_empty());
    }
    assert_eq!(room.step_ops(), 3);
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        let x = &e.s.doc.last_section;
        assert!(x.landscape && x.margin_top == 36.0 && x.page_num_format == NumFormat::UpperRoman && x.page_num_start == Some(3), "editor {k}");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "three field steps");
    let back = reopened(&room, &mut saver);
    assert!(back.last_section.landscape && back.last_section.page_num_start == Some(3));
}

/// I-2, design 3 rows 15-17: Undo of a step in a section that is not the last. Its values live in
/// the section break's paragraph (here the second block), so the step is body-only. A peer types
/// in the section's other paragraph, and in the break's own paragraph: the Undo goes through
/// (the section property is one paragraph property, merged beside their text) and turns the
/// section back on every editor with every typed character kept. The branch that would refuse
/// (`refused`) is kept in the loop so a change of rule shows as a test failure here.
#[test]
fn undo_of_a_first_section_step_after_a_peer_typed_in_that_section() {
    let first = |d: &Document| d.sections()[0].1.landscape;
    for (typed, refused) in [(0, false), (1, false)] {
        let (room, mut a, mut b, mut c, mut saver) = four(Some(two_section_bytes()));
        a.caret(0, 1);
        assert!(a.run("layout.orientation", json!({"value": "landscape"})));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(first(&b.s.doc) && !b.s.doc.last_section.landscape, "only the first section turned");
        typing(&mut b, typed, " bob");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let _ = a.le.take_notices();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let failed = a.le.take_step_failures();
        assert_eq!(failed.is_empty(), !refused, "typed in block {typed}: {failed:?}");
        assert!(failed.iter().all(|f| matches!(f, StepFailure::UndoConflict { .. })), "{failed:?}");
        for (k, e) in [&a, &b, &c].into_iter().enumerate() {
            assert_eq!(first(&e.s.doc), refused, "editor {k}: refused keeps the section turned, done turns it back");
            assert!(!e.s.doc.last_section.landscape, "editor {k}: the last section is untouched");
            assert!(texts(&e.s.doc)[typed].ends_with(" bob"), "editor {k}: Bob's text stays");
        }
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undo");
        let back = reopened(&room, &mut saver);
        assert_eq!(back.sections()[0].1.landscape, refused);
    }
}

/// The same Undo and Redo with nobody typing in that paragraph, and a peer typing in the last
/// section only: either the Undo is refused, or it converges with every keystroke kept; never a
/// lost line. Undo and Redo with no typing at all go through and put the section back.
#[test]
fn undo_and_redo_of_a_first_section_step() {
    let first = |d: &Document| d.sections()[0].1.landscape;
    // Nobody types: Undo and Redo work.
    let (room, mut a, mut b, mut c, mut saver) = four(Some(two_section_bytes()));
    let file = a.s.doc.clone();
    a.caret(0, 1);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let turned = a.s.doc.clone();
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &file, "Undo of the first section's step");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undo");
    assert!(a.run("edit.redo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &turned, "Redo of the first section's step");
    assert!(first(&c.s.doc));
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Redo");
    // A peer types in the last section, then Undo.
    let (room, mut a, mut b, mut c, mut saver) = four(Some(two_section_bytes()));
    a.caret(0, 1);
    assert!(a.run("layout.orientation", json!({"value": "landscape"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let last = b.s.doc.body.len() - 1;
    typing(&mut b, last, " bob");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let failed = a.le.take_step_failures();
    assert!(failed.iter().all(|f| matches!(f, StepFailure::UndoConflict { .. })), "{failed:?}");
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        assert_eq!(texts(&e.s.doc).last().map(String::as_str), Some("Four bob"), "editor {k}: Bob's text stays");
        assert_eq!(first(&e.s.doc), !failed.is_empty(), "editor {k}: refused keeps it turned, done turns it back");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "typing in the last section");
}

/// I-3, design 3 row 15 on the `sect` key: another editor's step on the last section (any field,
/// `sect` is one key) refuses the holder's Undo of each page-setup step; the page keeps both
/// changes on every editor and in the saved file.
#[test]
fn undo_is_refused_after_a_peers_step_on_the_same_section() {
    let rows = [
        ("layout.margins", r#"{"top": 36, "bottom": 36, "left": 36, "right": 36}"#),
        ("layout.orientation", r#"{"value": "landscape"}"#),
        ("layout.size", r#"{"name": "A4"}"#),
        ("layout.columns", r#"{"count": 2}"#),
        ("layout.lineNumbers", r#"{"value": "restartPage", "countBy": 5}"#),
        ("layout.pageSetup", "{}"),
        ("layout.verticalAlign", r#"{"value": "center"}"#),
        ("layout.sectionRtl", r#"{"value": true}"#),
        ("layout.textDirection", r#"{"value": "down"}"#),
        ("layout.differentFirstPage", r#"{"value": true}"#),
        ("layout.documentGrid", r#"{"type": "lines", "linesPerPage": 30}"#),
        ("layout.pageNumberFormat", r#"{"format": "upperRoman", "start": 3}"#),
    ];
    for (id, text) in rows {
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        a.caret(0, 1);
        b.caret(1, 0);
        let params = params_for(id, text, &a.s.doc);
        assert!(a.le.run(&mut a.s, id, &params).is_ok(), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(b.le.run(&mut b.s, "layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 7})).is_ok());
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let both = a.s.doc.clone();
        let _ = a.le.take_notices();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let failed = a.le.take_step_failures();
        // Design row 1c: the header options are kind headers.
        let kind = if id == "layout.differentFirstPage" { "headers" } else { "layout" };
        assert_eq!(failed, vec![StepFailure::UndoConflict { kind }], "{id}");
        assert_eq!(a.le.take_notices(), Vec::<String>::new(), "{id}: the failure is the one report");
        assert_unchanged(&a, &both, &format!("{id}: the holder"));
        assert_unchanged(&c, &both, &format!("{id}: a third editor"));
        assert_eq!(c.s.doc.last_section.page_num_start, Some(7), "{id}: Bob's change stays");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id}: after the refused Undo"));
        assert!(reopened(&room, &mut saver).same_content(&roundtrip(&both)), "{id}: the saved file keeps both");
    }
}

/// M-6: Fit One Page on a file longer than one page changes it, takes the long lease (it still
/// lands when the holder is 12 s late), converges and is undone.
#[test]
fn fit_one_page_on_a_longer_file_is_a_slow_step_that_changes_the_layout() {
    let words = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon";
    let make =
        |n: usize| plain(&(0..n).map(|i| format!("Paragraph {i}: {words}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    // The shortest file the command can still fit on one page.
    let n = (30..200)
        .find(|n| {
            let mut s = Session::new(make(*n));
            let before = s.doc.clone();
            s.run("layout.fitOnePage", &json!({})).is_ok() && !s.doc.same_content(&before)
        })
        .expect("a file that Fit One Page changes");
    let (room, mut a, mut b, mut c, mut saver) = four(Some(save_bytes("plan.docx", &make(n)).unwrap()));
    assert_eq!(a.le.class("layout.fitOnePage"), Class::StepSlow);
    let file = a.s.doc.clone();
    a.caret(0, 0);
    granted_then_late(&room, &mut a, &mut [&mut b, &mut c, &mut saver], "layout.fitOnePage", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "sent on the long lease");
    assert_eq!(room.step_ops(), 1, "one op");
    assert!(!a.s.doc.same_content(&file), "the layout changed");
    assert!(b.s.doc.same_content(&a.s.doc));
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "Fit One Page");
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_unchanged(&b, &file, "Undo of Fit One Page");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undo");
}

/// M-10, design 7.3: a joiner after the save. The saver writes the file, announces it, and an
/// editor joins afterwards: it matches the others and the saved file; a step after the joiner
/// reaches it too.
#[test]
fn a_joiner_after_the_save_matches() {
    let mut cases: Vec<(&str, Value)> =
        LAYOUT.iter().filter(|(_, _, change)| *change).map(|(id, text, _)| (*id, serde_json::from_str(text).unwrap())).collect();
    cases.push(("insert.pageNumber", json!({"position": "top", "align": "left"})));
    cases.push(("insert.pageNumber", json!({"position": "bottom", "align": "right", "format": "x of y"})));
    for (id, params) in cases {
        let (room, mut a, mut b, mut c, mut saver) = four(None);
        a.caret(0, 1);
        let params = params_for(id, &params.to_string(), &a.s.doc);
        assert!(a.le.run(&mut a.s, id, &params).is_ok(), "{id}");
        typing(&mut b, 2, " more");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let saved = save(&room, &mut saver);
        assert!(saved.same_content(&roundtrip(&a.s.doc)), "{id}: the saved file");
        let mut late = room.open("late");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
        assert_same(&a, &late, &format!("{id}: a joiner after the save"));
        assert_eq!(a.s.doc.changed_outside_body(&late.s.doc), None, "{id}: outside the body");
        assert!(roundtrip(&late.s.doc).same_content(&saved), "{id}: the joiner has what was saved");
        // A step after the joiner reaches it too.
        b.caret(0, 0);
        assert!(b.run("layout.pageNumberFormat", json!({"format": "lowerLetter"})), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
        assert_eq!(late.s.doc.sections()[0].1.page_num_format, NumFormat::LowerLetter, "{id}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut late, &mut saver], 4, &format!("{id}: after a joiner and a later step"));
    }
}

/// layout.linkToPrevious (design 6.2, kind `headers`): a step that clears a section's header
/// reference. It converges under typing, is saved, and its Undo brings the reference back.
#[test]
fn link_to_previous_converges_and_undoes() {
    let (room, mut a, mut b, mut c, mut saver) = four(None);
    assert_eq!(a.le.class("layout.linkToPrevious"), Class::Step);
    assert_eq!(wordcraft_live::gate::kind_of("layout.linkToPrevious"), "headers");
    a.caret(0, 0);
    assert!(a.run("insert.pageNumber", json!({"position": "top", "align": "right"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(b.s.doc.last_section.headers.default.is_some());
    let numbered = b.s.doc.clone();
    typing(&mut c, 2, " c1");
    b.caret(1, 0);
    assert!(b.le.run(&mut b.s, "layout.linkToPrevious", &json!({})).is_ok());
    typing(&mut c, 2, " c2");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(b.le.take_step_failures().is_empty());
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        assert_eq!(e.s.doc.last_section.headers.default, None, "editor {k}: linked to the previous header");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "link to previous");
    assert!(reopened(&room, &mut saver).same_content(&roundtrip(&a.s.doc)));
    // Bob's Undo gives the reference back; Carol's text stays.
    assert!(b.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(b.le.take_step_failures().is_empty());
    for (k, e) in [&a, &b, &c].into_iter().enumerate() {
        assert_eq!(e.s.doc.last_section.headers, numbered.last_section.headers, "editor {k}: the header is back");
        assert!(texts(&e.s.doc).join("|").contains("c2"), "editor {k}: Carol's text stays");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undo");
}
