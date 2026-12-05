//! W4d: styles, references and header/footer presets as steps (design 6.2 wave 1c). Each command
//! runs in a room with two typing peers and a saver (design 7.3), is undone and redone (design 3,
//! rows 15-17), is joined late, and its saved file is read back. A child of `steps`, so it uses
//! the room helpers of that module.

use wordcraft_doc::{Document, PartKind};

use super::*;

/// One command of the lane and what it needs.
struct Case {
    id: &'static str,
    /// Commands the holder runs first, each settled (the selection is block, from, to).
    setup: &'static [(&'static str, &'static str, usize)],
    /// The selection the command runs with: block, from, to (`usize::MAX` for the paragraph's end).
    sel: (usize, usize, usize),
    params: &'static str,
    /// Whether the step's effect is in the document.
    effect: fn(&Document) -> bool,
    /// The command is shared (no step), or a step.
    class: Class,
}

const END: usize = usize::MAX;
/// A setup command runs with the case's own selection.
const SEL: usize = usize::MAX;
/// A setup command runs in the last paragraph (steps may have put paragraphs before it).
const LAST: usize = usize::MAX - 1;

fn has_style(d: &Document, name: &str) -> bool {
    d.styles.find(name).is_some()
}

fn header_parts(d: &Document) -> usize {
    d.parts.values().filter(|p| p.kind == PartKind::Header).count()
}

fn footer_parts(d: &Document) -> usize {
    d.parts.values().filter(|p| p.kind == PartKind::Footer).count()
}

fn bookmarked(d: &Document, name: &str) -> bool {
    d.bookmarks().iter().any(|(n, _)| n == name)
}

fn fields(d: &Document) -> usize {
    use wordcraft_doc::InlineObject;
    d.body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .filter(|o| matches!(o, InlineObject::Field { .. } | InlineObject::FieldStart { .. }))
        .count()
}

fn results(d: &Document) -> Vec<String> {
    use wordcraft_doc::InlineObject;
    d.body
        .iter()
        .filter_map(|b| b.as_para())
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| if let InlineObject::Field { result, .. } = o { Some(result.clone()) } else { None })
        .collect()
}

fn all_text(d: &Document) -> String {
    texts(d).join("|")
}

const CASES: &[Case] = &[
    Case {
        id: "styles.create",
        setup: &[],
        sel: (1, 0, 0),
        params: r#"{"name": "W4d Create"}"#,
        effect: |d| has_style(d, "W4d Create"),
        class: Class::Step,
    },
    Case {
        id: "styles.modify",
        setup: &[("styles.create", r#"{"name": "W4d Mod"}"#, SEL)],
        sel: (1, 0, 0),
        params: r#"{"style": "W4d Mod", "chr": {"bold": true}}"#,
        effect: |d| d.styles.find("W4d Mod").is_some_and(|s| s.chr.bold == Some(true)),
        class: Class::Step,
    },
    Case {
        id: "styles.rename",
        setup: &[("styles.create", r#"{"name": "W4d Old"}"#, SEL)],
        sel: (1, 0, 0),
        params: r#"{"style": "W4d Old", "name": "W4d New"}"#,
        effect: |d| has_style(d, "W4d New") && !has_style(d, "W4d Old"),
        class: Class::Step,
    },
    Case {
        id: "styles.delete",
        setup: &[("styles.create", r#"{"name": "W4d Gone"}"#, SEL)],
        sel: (1, 0, 0),
        params: r#"{"style": "W4d Gone"}"#,
        effect: |d| !has_style(d, "W4d Gone"),
        class: Class::Step,
    },
    Case {
        id: "styles.updateToMatch",
        setup: &[("styles.create", r#"{"name": "W4d Match"}"#, SEL), ("para.style", r#"{"style": "W4d Match"}"#, SEL), ("format.italic", "{}", SEL)],
        sel: (1, 0, END),
        params: r#"{"style": "W4d Match"}"#,
        effect: |d| d.styles.find("W4d Match").is_some_and(|s| s.chr.italic == Some(true)),
        class: Class::Step,
    },
    Case {
        id: "format.charStyle",
        setup: &[],
        sel: (1, 0, 3),
        params: r#"{"style": "Strong"}"#,
        effect: |d| d.body[1].as_para().is_some_and(|p| p.runs.iter().any(|r| r.props.style.as_deref() == Some("Strong"))),
        class: Class::Shared,
    },
    Case {
        id: "insert.link",
        setup: &[],
        sel: (1, 0, 3),
        params: r#"{"url": "https://example.org/w4d"}"#,
        effect: |d| d.body[1].as_para().is_some_and(|p| p.runs.iter().any(|r| r.props.link.is_some())),
        class: Class::Shared,
    },
    Case {
        id: "insert.bookmark",
        setup: &[],
        sel: (1, 0, 3),
        params: r#"{"name": "w4d_mark"}"#,
        effect: |d| bookmarked(d, "w4d_mark"),
        class: Class::Step,
    },
    Case {
        id: "insert.field",
        setup: &[],
        sel: (1, END, END),
        params: r#"{"instr": "NUMWORDS", "result": "0"}"#,
        effect: |d| fields(d) == 1,
        class: Class::Step,
    },
    Case { id: "insert.dateField", setup: &[], sel: (1, END, END), params: "{}", effect: |d| fields(d) == 1, class: Class::Step },
    Case { id: "insert.pageField", setup: &[], sel: (1, END, END), params: "{}", effect: |d| fields(d) == 1, class: Class::Step },
    Case {
        id: "references.toc",
        setup: &[("para.heading1", "{}", 0)],
        sel: (0, 0, 0),
        params: "{}",
        effect: |d| fields(d) >= 1,
        class: Class::StepSlow,
    },
    Case {
        id: "references.updateToc",
        setup: &[("para.heading1", "{}", 0), ("references.toc", "{}", 0), ("para.heading2", "{}", LAST)],
        sel: (0, 0, 0),
        params: "{}",
        effect: |d| all_text(d).matches("Delta").count() >= 2,
        class: Class::StepSlow,
    },
    Case {
        id: "references.updateFields",
        setup: &[("insert.field", r#"{"instr": "NUMWORDS"}"#, SEL), ("text.insert", r#"{"text": " one two three"}"#, SEL)],
        sel: (1, 0, 0),
        params: "{}",
        effect: |d| results(d).first().and_then(|r| r.parse::<u32>().ok()).is_some_and(|n| n > 6),
        class: Class::StepSlow,
    },
    Case {
        id: "insert.header",
        setup: &[],
        sel: (1, 0, 0),
        params: r#"{"preset": "blankThree"}"#,
        effect: |d| header_parts(d) >= 1,
        class: Class::Step,
    },
    Case {
        id: "insert.footer",
        setup: &[],
        sel: (1, 0, 0),
        params: r#"{"preset": "pageNumber"}"#,
        effect: |d| footer_parts(d) >= 1,
        class: Class::Step,
    },
    Case {
        id: "insert.removeHeader",
        setup: &[("insert.header", r#"{"preset": "blank"}"#, SEL)],
        sel: (1, 0, 0),
        params: "{}",
        effect: |d| d.last_section.headers == Default::default(),
        class: Class::Step,
    },
    Case {
        id: "insert.removeFooter",
        setup: &[("insert.footer", r#"{"preset": "blank"}"#, SEL)],
        sel: (1, 0, 0),
        params: "{}",
        effect: |d| d.last_section.footers == Default::default(),
        class: Class::Step,
    },
    Case {
        id: "layout.differentFirstPage",
        setup: &[],
        sel: (1, 0, 0),
        params: r#"{"value": true}"#,
        effect: |d| d.last_section.title_page,
        class: Class::Step,
    },
    Case {
        id: "layout.differentOddEven",
        setup: &[],
        sel: (1, 0, 0),
        params: r#"{"value": true}"#,
        effect: |d| d.settings.even_odd_headers,
        class: Class::Step,
    },
    Case {
        id: "layout.linkToPrevious",
        setup: &[("insert.header", r#"{"preset": "blank"}"#, SEL)],
        sel: (1, 0, 0),
        params: "{}",
        effect: |d| d.last_section.headers == Default::default(),
        class: Class::Step,
    },
];

fn select(e: &mut Ed, (block, from, to): (usize, usize, usize)) {
    let len = e.s.doc.body[block].as_para().map_or(0, |p| p.text.len());
    let (from, to) = (from.min(len), to.min(len));
    e.s.sel = Selection { anchor: Pos::body(block, from), focus: Pos::body(block, to) };
}

/// Type `text` at the end of the paragraph holding `needle` (steps may put paragraphs before it).
fn type_in(e: &mut Ed, needle: &str, text: &str) {
    let at =
        e.s.doc
            .body
            .iter()
            .rposition(|b| b.as_para().is_some_and(|p| p.text.contains(needle)))
            .unwrap_or_else(|| panic!("no {needle} in {:?}", texts(&e.s.doc)));
    e.end_of(at);
    assert!(e.run("text.insert", json!({"text": text})), "typing {text}");
}

fn open_all(room: &Room) -> (Ed, Ed, Ed, Ed) {
    let mut e = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
    settle(room, &mut [&mut e.0, &mut e.1, &mut e.2, &mut e.3]);
    e
}

/// Design 7.3 for one command, then 3 rows 15-17 and the joiner.
fn converge_case(c: &Case) {
    let id = c.id;
    let room = Room::new(&["Alpha beta", "Gamma delta", "Delta epsilon"]);
    let (mut a, mut b, mut cc, mut saver) = open_all(&room);
    assert_eq!(a.le.class(id), c.class, "{id}: its class");
    for (sid, sp, at) in c.setup {
        match *at {
            SEL => select(&mut a, c.sel),
            LAST => {
                let last = a.s.doc.body.len() - 1;
                select(&mut a, (last, 0, 0));
            }
            block => select(&mut a, (block, 0, 0)),
        }
        let r = a.le.run(&mut a.s, sid, &serde_json::from_str(sp).unwrap());
        assert!(r.is_ok(), "{id}: setup {sid}: {r:?}");
        settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}: setup {sid} failed");
    }
    assert!(!(c.effect)(&a.s.doc) || !c.setup.is_empty(), "{id}: no effect before it ran");
    type_in(&mut b, "delta", " b1");
    type_in(&mut cc, "epsilon", " c1");
    b.pump();
    let steps = room.step_ops();
    let before = a.s.doc.clone();
    select(&mut a, c.sel);
    let r = a.le.run(&mut a.s, id, &serde_json::from_str(c.params).unwrap());
    assert!(r.is_ok(), "{id}: {r:?}");
    type_in(&mut b, "delta", " b2");
    type_in(&mut cc, "epsilon", " c2");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
    assert!(a.s.doc != before, "{id} changed the document");
    assert!((c.effect)(&a.s.doc), "{id}: its effect is there");
    type_in(&mut b, "delta", " b3");
    type_in(&mut cc, "epsilon", " c3");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
    assert!(!room.held(), "{id}: the lock went back");
    assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
    let ops = room.step_ops() - steps;
    if c.class == Class::Shared {
        assert_eq!(ops, 0, "{id}: shared, not a step");
    } else {
        assert_eq!(ops, 1, "{id}: one op");
    }
    let t = texts(&a.s.doc).join("|");
    assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
    assert!((c.effect)(&b.s.doc) && (c.effect)(&cc.s.doc) && (c.effect)(&saver.s.doc), "{id}: every editor has it");
    assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver], 3, id);
    // A joiner after the step, before any save.
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    assert!((c.effect)(&late.s.doc), "{id}: the joiner has it");
    assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver, &mut late], 3, &format!("{id}: a joiner"));
    // Undo and Redo (rows 15-17): the typing of the others is not in Alice's history, so her Undo
    // takes back her command (a step for a step) and Redo brings it back.
    let ops = room.step_ops();
    let expect_step = c.class != Class::Shared;
    assert_eq!(a.le.class("edit.undo") == Class::Step, expect_step, "{id}: Undo's class");
    assert!(a.run("edit.undo", json!({})), "{id}: undo");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    assert!(a.le.take_step_failures().is_empty(), "{id}: the Undo happened");
    assert!(!(c.effect)(&a.s.doc), "{id}: undone on Alice's window: {}", all_text(&a.s.doc));
    assert_eq!(room.step_ops() - ops, usize::from(expect_step), "{id}: the Undo is one step op");
    assert_eq!(a.s.doc.changed_outside_body(&before), None, "{id}: outside the body as it was");
    assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver, &mut late], 3, &format!("{id}: after the Undo"));
    assert!(a.run("edit.redo", json!({})), "{id}: redo");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    assert!(a.le.take_step_failures().is_empty(), "{id}: the Redo happened");
    for (who, e) in [("Alice", &a), ("Bob", &b), ("Carol", &cc), ("the saver", &saver), ("the joiner", &late)] {
        assert!((c.effect)(&e.s.doc), "{id}: Redo brings it back for {who}");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver, &mut late], 3, &format!("{id}: after the Redo"));
}

#[test]
fn w4d_commands_converge_while_two_peers_type() {
    for c in CASES {
        converge_case(c);
    }
}

/// A document with its paragraph styles but without the built-in `Hyperlink` character style, as a
/// file from another editor may be.
fn without_hyperlink(paras: &[&str]) -> Vec<u8> {
    let mut doc = plain(paras);
    std::sync::Arc::make_mut(&mut doc.styles).styles.retain(|s| s.id != "Hyperlink");
    let bytes = save_bytes("plan.docx", &doc).unwrap();
    let back = wordcraft_engine::io::open_bytes("plan.docx", &bytes).unwrap();
    assert!(back.styles.get("Hyperlink").is_none(), "the fixture has no Hyperlink style");
    bytes
}

fn hyperlinked(d: &Document) -> usize {
    d.body.iter().filter_map(|b| b.as_para()).flat_map(|p| p.runs.iter()).filter(|r| r.props.link.is_some()).count()
}

/// Insert Link brings the `Hyperlink` style in when the file lacks it: that is a step (the style
/// is an `extras` value); with the style there it is shared, as before.
#[test]
fn a_link_in_a_file_without_the_hyperlink_style_is_a_step() {
    let mut room = Room::new(&["Alpha beta", "Gamma delta"]);
    room.bytes = without_hyperlink(&["Alpha beta", "Gamma delta"]);
    let (mut a, mut b, mut c, mut saver) = open_all(&room);
    assert!(a.s.doc.styles.get("Hyperlink").is_none());
    typing(&mut b, 1, " b1");
    let file = a.s.doc.clone();
    select(&mut a, (0, 0, 5));
    let ops = room.step_ops();
    assert!(a.run("insert.link", json!({"url": "https://example.org/one"})));
    typing(&mut c, 1, " c1");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops() - ops, 1, "a step, since the style is new");
    for e in [&a, &b, &c, &saver] {
        let st = e.s.doc.styles.get("Hyperlink").expect("the style came with the link");
        assert_eq!(st.kind, wordcraft_doc::styles::StyleKind::Character);
        assert!(e.s.doc.body[0].as_para().unwrap().runs.iter().any(|r| r.props.style.as_deref() == Some("Hyperlink") && r.props.link.is_some()));
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "the first link");
    // The style is there now: the next link is shared, no step.
    select(&mut a, (1, 0, 5));
    let ops = room.step_ops();
    assert!(a.run("insert.link", json!({"url": "https://example.org/two"})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert_eq!(room.step_ops() - ops, 0, "shared once the style is there");
    assert_eq!(hyperlinked(&b.s.doc), 2);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "the second link");
    // Undo twice: the second (shared, Alice's own typing history), then the step that brought the
    // style.
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert_eq!(hyperlinked(&b.s.doc), 1);
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(hyperlinked(&b.s.doc), 0);
    assert!(b.s.doc.styles.get("Hyperlink").is_none(), "the style went with it");
    assert_eq!(a.s.doc.changed_outside_body(&file), None);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Undos");
    assert!(a.run("edit.redo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert!(b.s.doc.styles.get("Hyperlink").is_some() && hyperlinked(&b.s.doc) == 1, "Redo brings the step back");
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "after the Redo");
}

/// A link to a heading adds a hidden bookmark, which the body mapping does not share: a step. With
/// peers typing before and after, Undo and Redo, a joiner, the saved file after Undo; a second
/// link to the same heading (it has its `_Toc` bookmark now) and a bad heading take no lock.
#[test]
fn a_link_to_a_heading_is_a_step() {
    let room = Room::new(&["Alpha beta", "Gamma delta", "Delta epsilon"]);
    let (mut a, mut b, mut c, mut saver) = open_all(&room);
    select(&mut a, (0, 0, 0));
    assert!(a.run("para.heading1", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    let file = a.s.doc.clone();
    let marks = |d: &Document| d.bookmarks().len();
    let before = marks(&b.s.doc);
    type_in(&mut b, "delta", " b1");
    type_in(&mut c, "epsilon", " c1");
    select(&mut a, (1, 0, 5));
    let ops = room.step_ops();
    assert!(a.run("insert.link", json!({"heading": 0})));
    type_in(&mut b, "delta", " b2");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    type_in(&mut c, "epsilon", " c2");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops() - ops, 1, "a step");
    assert_eq!(marks(&b.s.doc), before + 1, "the bookmark is everywhere");
    assert_eq!(hyperlinked(&c.s.doc), 1);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "a link to a heading");
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!((marks(&late.s.doc), hyperlinked(&late.s.doc)), (before + 1, 1), "the joiner has both");
    // The heading has its bookmark now: a second link is shared, no lock; a bad heading too.
    select(&mut a, (2, 0, 5));
    let ops = room.step_ops();
    assert!(a.run("insert.link", json!({"heading": 0})));
    assert!(!room.held(), "no lock for a pure body change");
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!(room.step_ops() - ops, 0, "shared: the heading had its bookmark");
    assert_eq!((hyperlinked(&b.s.doc), marks(&b.s.doc)), (2, before + 1));
    let ops = room.step_ops();
    let _ = a.le.run(&mut a.s, "insert.link", &json!({"heading": 99}));
    assert!(!room.held());
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!(room.step_ops() - ops, 0, "a bad heading takes no lock");
    // Undo: the shared link first, then the step (its bookmark and link go), then Redo twice.
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert_eq!(a.le.class("edit.undo"), Class::Step);
    let ops = room.step_ops();
    assert!(a.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops() - ops, 1, "the Undo is a step");
    for e in [&a, &b, &c, &saver, &late] {
        assert_eq!((hyperlinked(&e.s.doc), marks(&e.s.doc)), (0, before), "link and bookmark gone");
    }
    assert_eq!(a.s.doc.changed_outside_body(&file), None);
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver, &mut late], 3, "after the Undo");
    for _ in 0..2 {
        assert!(a.run("edit.redo", json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver, &mut late]);
        assert!(a.le.take_step_failures().is_empty());
    }
    for e in [&a, &b, &c, &saver, &late] {
        assert_eq!((hyperlinked(&e.s.doc), marks(&e.s.doc)), (2, before + 1), "Redo brings both back");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver, &mut late], 3, "after the Redo");
}

/// The link's step-only power (adding the style) is not a parameter: with steps off (an old peer
/// in the room) and the style missing, a link adds no style and the safety net does not trip; a
/// caller that passes `addStyle` gets nothing from it.
#[test]
fn with_steps_off_a_link_adds_no_style_and_the_net_does_not_trip() {
    let mut room = Room::new(&["Alpha beta", "Gamma delta"]);
    room.bytes = without_hyperlink(&["Alpha beta", "Gamma delta"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    let mut old = room.open_caps("old", &[], std::sync::Arc::new(room.blobs.clone()));
    settle(&room, &mut [&mut a, &mut b, &mut saver, &mut old]);
    assert!(!a.le.steps_available(), "an old peer turns steps off");
    let _ = a.le.take_notices();
    for params in [json!({"url": "https://example.org/x"}), json!({"url": "https://example.org/y", "addStyle": true})] {
        select(&mut a, (0, 0, 5));
        assert!(a.run("insert.link", params));
        settle(&room, &mut [&mut a, &mut b, &mut saver, &mut old]);
        assert!(a.s.doc.styles.get("Hyperlink").is_none(), "no style added outside a step");
        assert_eq!(a.le.repairs(), 0, "the safety net did not trip");
        assert!(a.le.take_notices().is_empty());
        assert!(hyperlinked(&b.s.doc) >= 1, "the link is shared");
        assert_all_same(&mut [&mut a, &mut b, &mut saver, &mut old], 2, "steps off");
        assert!(a.run("edit.undo", json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut saver, &mut old]);
    }
}

/// A character style applied (shared) while another editor deletes or renames that style as a
/// step: everyone converges and the saved file reopens (a run may name a deleted style, as
/// `para.style` racing the same step can).
#[test]
fn a_shared_char_style_racing_a_style_step_converges() {
    for (id, params) in [("styles.delete", json!({"style": "W4d Race"})), ("styles.rename", json!({"style": "W4d Race", "name": "W4d Race2"}))] {
        let room = Room::new(&["Alpha beta", "Gamma delta"]);
        let (mut a, mut b, mut c, mut saver) = open_all(&room);
        select(&mut a, (0, 0, 0));
        assert!(a.run("styles.create", json!({"name": "W4d Race"})));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        select(&mut a, (0, 0, 0));
        assert!(a.run(id, params), "{id}");
        select(&mut b, (1, 0, 5));
        assert!(b.run("format.charStyle", json!({"style": "W4d Race"})), "{id}: the shared apply");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id} racing format.charStyle"));
    }
}

/// A step sequence of this lane's commands by two holders while two others type (design 7.3),
/// then a late joiner: everyone and the saver's file agree. `WORDCRAFT_W4D_SEEDS` seeds, 60 by
/// default.
const W4D_SEQUENCE: &[(&str, &str)] = &[
    ("styles.create", r#"{"name": "W4d Seq"}"#),
    ("styles.modify", r#"{"style": "W4d Seq", "chr": {"italic": true}}"#),
    ("styles.rename", r#"{"style": "W4d Seq", "name": "W4d Seq2"}"#),
    ("styles.updateToMatch", r#"{"style": "W4d Seq2"}"#),
    ("styles.delete", r#"{"style": "W4d Seq2"}"#),
    ("format.charStyle", r#"{"style": "Strong"}"#),
    ("insert.link", r#"{"url": "https://example.org/seq"}"#),
    ("insert.bookmark", r#"{"name": "w4dseq"}"#),
    ("insert.field", r#"{"instr": "NUMWORDS", "result": "0"}"#),
    ("insert.dateField", "{}"),
    ("insert.pageField", "{}"),
    ("para.heading1", "{}"),
    ("references.toc", "{}"),
    ("references.updateToc", "{}"),
    ("references.updateFields", "{}"),
    ("insert.header", r#"{"preset": "blank"}"#),
    ("insert.footer", r#"{"preset": "pageNumber"}"#),
    ("insert.removeHeader", "{}"),
    ("insert.removeFooter", "{}"),
    ("layout.differentFirstPage", "{}"),
    ("layout.differentOddEven", "{}"),
    ("layout.linkToPrevious", "{}"),
    ("edit.undo", "{}"),
    ("edit.redo", "{}"),
];

#[test]
fn w4d_sequences_with_typing_converge() {
    let seeds: u64 = std::env::var("WORDCRAFT_W4D_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let from: u64 = std::env::var("WORDCRAFT_W4D_SEED_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut ran = std::collections::BTreeMap::<&str, usize>::new();
    for seed in from..seeds {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta epsilon", ""]);
        let mut eds: Vec<Ed> = ["alice", "bob", "carol", "dan", SERVICE_UID].iter().map(|u| room.open(u)).collect();
        {
            let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
            settle(&room, &mut refs);
        }
        let mut rng = Rng(seed);
        let mut steps = 0;
        for _ in 0..40 {
            let k = rng.below(4);
            let e = &mut eds[k];
            match rng.below(5) {
                0 if k < 2 => {
                    let (id, params) = W4D_SEQUENCE[rng.below(W4D_SEQUENCE.len())];
                    let para = rng.below(e.s.doc.body.len());
                    if e.s.doc.body[para].as_para().is_some() {
                        let len = e.s.doc.body[para].as_para().map_or(0, |p| p.text.len());
                        let (a, b) = (rng.below(len + 1), rng.below(len + 1));
                        let (a, b) = (a.min(b), a.max(b));
                        let text = e.s.doc.body[para].as_para().map_or(String::new(), |p| p.text.clone());
                        let (a, b) = (text.floor_char_boundary(a), text.floor_char_boundary(b));
                        e.s.sel = Selection { anchor: Pos::body(para, a), focus: Pos::body(para, b) };
                    }
                    if e.le.run(&mut e.s, id, &serde_json::from_str(params).unwrap()).is_ok() {
                        *ran.entry(id).or_default() += 1;
                    }
                    steps += 1;
                }
                1 | 2 => {
                    let paras: Vec<usize> = e.s.doc.body.iter().enumerate().filter(|(_, b)| b.as_para().is_some()).map(|(i, _)| i).collect();
                    let para = paras[rng.below(paras.len())];
                    e.end_of(para);
                    let _ = e.le.run(&mut e.s, "text.insert", &json!({"text": "t"}));
                }
                _ => {
                    e.pump();
                    room.clock.add(15.0);
                }
            }
        }
        if steps == 0 {
            let e = &mut eds[0];
            e.caret(0, 0);
            let _ = e.le.run(&mut e.s, "insert.header", &json!({"preset": "blank"}));
        }
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room, &mut refs);
        assert_all_same(&mut refs, 4, &format!("seed {seed}"));
        // A step may only fail as an Undo or Redo of something another editor changed since.
        for (k, e) in refs.iter_mut().enumerate() {
            let bad: Vec<_> = e.le.take_step_failures().into_iter().filter(|f| !matches!(f, StepFailure::UndoConflict { .. })).collect();
            assert!(bad.is_empty(), "seed {seed}, editor {k}: {bad:?}");
        }
    }
    eprintln!("w4d sequence sweep, {seeds} seeds: commands that ran {ran:?}");
    let missing: Vec<_> = W4D_SEQUENCE.iter().map(|(id, _)| *id).filter(|id| !ran.contains_key(id)).collect();
    assert!(missing.is_empty(), "the sweep ran every command of the lane; missing {missing:?}");
}

/// Link to Previous in a second section clears that section's own header and footer, so it shows
/// the first section's again: each editor ends with the same sections, headers and footers, and
/// the saved file too. Different First Page and Different Odd & Even change the section and the
/// document settings the same way.
#[test]
fn header_options_across_two_sections_converge() {
    let room = Room::new(&["Alpha beta", "Gamma delta", "Delta epsilon"]);
    let (mut a, mut b, mut c, mut saver) = open_all(&room);
    let all = |a: &mut Ed, b: &mut Ed, c: &mut Ed, s: &mut Ed| settle(&room, &mut [a, b, c, s]);
    select(&mut a, (0, 0, 0));
    assert!(a.run("insert.header", json!({"preset": "blank"})));
    all(&mut a, &mut b, &mut c, &mut saver);
    select(&mut a, (1, 0, 0));
    assert!(a.run("layout.break", json!({"kind": "nextPage"})));
    all(&mut a, &mut b, &mut c, &mut saver);
    let last = a.s.doc.body.len() - 1;
    select(&mut a, (last, 0, 0));
    assert!(a.run("insert.footer", json!({"preset": "blankThree"})));
    all(&mut a, &mut b, &mut c, &mut saver);
    let sections = a.s.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.section.is_some()).count();
    assert_eq!(sections, 1, "one section ended before the last");
    assert_ne!(a.s.doc.last_section.footers, Default::default(), "the second section has its footer");
    let ops = room.step_ops();
    let last = a.s.doc.body.len() - 1;
    select(&mut a, (last, 0, 0));
    assert!(a.run("layout.linkToPrevious", json!({"footer": true})));
    type_in(&mut b, "delta", " b1");
    all(&mut a, &mut b, &mut c, &mut saver);
    assert_eq!(room.step_ops() - ops, 1);
    assert!(a.le.take_step_failures().is_empty());
    for e in [&a, &b, &c, &saver] {
        assert_eq!(e.s.doc.last_section.footers, Default::default(), "linked to the previous section's footer");
    }
    assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, "Link to Previous");
    for (id, params) in [("layout.differentFirstPage", json!({})), ("layout.differentOddEven", json!({}))] {
        select(&mut a, (0, 0, 0));
        assert!(a.run(id, params.clone()), "{id}");
        type_in(&mut c, "epsilon", " c1");
        all(&mut a, &mut b, &mut c, &mut saver);
        assert!(a.le.take_step_failures().is_empty(), "{id}");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, id);
        // Toggled again (no value): it goes back, the same on every editor.
        assert!(a.run(id, params), "{id} again");
        all(&mut a, &mut b, &mut c, &mut saver);
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{id} again"));
    }
    assert!(!b.s.doc.settings.even_odd_headers && !b.s.doc.last_section.title_page);
}

/// Design 3, rows 15 and 16: Alice's Undo of a style or header step that Bob's later step wrote
/// the same key of is refused with the step's kind, and nothing of Bob's goes; Bob's own Undo
/// still works.
#[test]
fn an_undo_of_a_style_or_header_step_someone_changed_since_is_refused() {
    for (first, then, kind, after) in [
        (
            ("styles.create", json!({"name": "W4d Shared"})),
            ("styles.modify", json!({"style": "W4d Shared", "chr": {"bold": true}})),
            "styles",
            "bold",
        ),
        (("insert.header", json!({"preset": "blank"})), ("insert.removeHeader", json!({})), "headers", "no header"),
    ] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut c, mut saver) = open_all(&room);
        select(&mut a, (0, 0, 0));
        assert!(a.run(first.0, first.1.clone()), "{kind}");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        select(&mut b, (1, 0, 0));
        assert!(b.run(then.0, then.1.clone()), "{kind}");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        let now = b.s.doc.clone();
        let _ = a.le.take_notices();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind }], "{kind}: refused");
        assert!(b.s.doc.same_content(&now) && a.s.doc.same_content(&now), "{kind}: Bob's change ({after}) stays");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{kind}: after the refused Undo"));
        assert!(b.run("edit.undo", json!({})), "{kind}: Bob's own Undo");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(b.le.take_step_failures().is_empty(), "{kind}: Bob's Undo happened");
        assert_all_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &format!("{kind}: after Bob's Undo"));
    }
}
