//! W4b: the list commands as steps (design 6.2, wave 1a): `para.bullets`, `para.numbering`,
//! `para.multilevel`, `para.restartNumbering`, `para.setNumberingValue`, `list.multilevelPreset`.
//! Their numbering definitions travel as `num/a/ID`, `num/n/ID` and `num/_order` extras values.
//! Every document here is built in code.

use wordcraft_doc::numbering::Counters;

use super::*;

/// The number each body paragraph shows (`-` for none, a bullet as its character), as the
/// window counts it.
fn labels(doc: &Document) -> Vec<String> {
    let mut counters = Counters::default();
    doc.body
        .iter()
        .filter_map(|b| b.as_para())
        .map(|p| {
            let n = p.props.numbering.or_else(|| doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0);
            match n.and_then(|n| counters.next_label(&doc.numbering, n.num, n.level)) {
                Some((label, _)) => label,
                None => "-".to_owned(),
            }
        })
        .collect()
}

/// All editors and the saver's file show the same list numbers, and every list a paragraph names
/// is defined (once: no two definitions share an id).
fn assert_numbering_same(eds: &mut [&mut Ed], saver: usize, what: &str) {
    for k in 1..eds.len() {
        assert_same(eds[0], eds[k], &format!("{what}: editor {k}"));
        assert_eq!(eds[0].s.doc.changed_outside_body(&eds[k].s.doc), None, "{what}: editor {k} outside the body");
        assert_eq!(eds[k].le.drift(&eds[k].s), None, "{what}: editor {k} shows its replica");
    }
    let want = labels(&eds[0].s.doc);
    for (k, e) in eds.iter().enumerate() {
        assert_eq!(labels(&e.s.doc), want, "{what}: editor {k} shows other numbers");
        let n = &e.s.doc.numbering;
        let mut ids: Vec<u32> = n.nums.iter().map(|x| x.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n.nums.len(), "{what}: editor {k}: list ids are unique");
        let mut abs: Vec<u32> = n.abstracts.iter().map(|x| x.id).collect();
        abs.sort_unstable();
        abs.dedup();
        assert_eq!(abs.len(), n.abstracts.len(), "{what}: editor {k}: list definition ids are unique");
        for p in e.s.doc.body.iter().filter_map(|b| b.as_para()) {
            if let Some(r) = p.props.numbering.filter(|r| r.num != 0) {
                assert!(n.num(r.num).is_some(), "{what}: editor {k}: paragraph names list {} that nobody defined", r.num);
            }
        }
    }
    // The saver's file, read back, equals the holder's document and shows the same numbers.
    let state = eds[saver].le.checkpoint().unwrap();
    let saved = eds[saver].le.document_from_checkpoint(&state).unwrap();
    let back = |d: &Document| wordcraft_engine::io::open_bytes("plan.docx", &save_bytes("plan.docx", d).unwrap()).unwrap();
    let (x, y) = (back(&saved), back(&eds[0].s.doc));
    assert_eq!(x.changed_outside_body(&y), None, "{what}: the saved file outside the body");
    assert!(x.same_content(&y), "{what}: the saved file");
    assert_eq!(labels(&x), want, "{what}: the saved file, reopened, shows other numbers");
}

/// Select paragraphs `from` to `to`, whole.
fn select(e: &mut Ed, from: usize, to: usize) {
    let end = e.s.doc.body[to].as_para().unwrap().text.len();
    e.s.sel = Selection { anchor: Pos::body(from, 0), focus: Pos::body(to, end) };
}

/// The commands, with the parameters that change a file whose three paragraphs are numbered
/// (the `setup` step the holder runs first when one is named) and the numbers they give.
const WAVE: &[(&str, &str, Option<&str>, &[&str])] = &[
    ("para.bullets", "{}", None, &["\u{2022}", "\u{2022}", "\u{2022}"]),
    ("para.numbering", r#"{"kind": "lowerRoman"}"#, None, &["i.", "ii.", "iii."]),
    ("para.multilevel", "{}", None, &["1.", "2.", "3."]),
    ("para.restartNumbering", "{}", Some("para.numbering"), &["1.", "1.", "2."]),
    ("para.setNumberingValue", r#"{"value": 7}"#, Some("para.numbering"), &["1.", "7.", "8."]),
    ("list.multilevelPreset", r#"{"preset": "headings"}"#, None, &["1", "2", "3"]),
];

/// Design 7.3: for every list command, the holder runs it while two peers type before, during and
/// after; every editor, the saver's file reopened and the numbers they show are the same.
#[test]
fn list_steps_converge_while_two_peers_type() {
    for (id, params, setup, want) in WAVE {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta"]);
        let (mut a, mut b, mut c, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.le.class(id).is_step(), "{id} runs as a step");
        assert_eq!(wordcraft_live::kind_of(id), "lists", "{id}: its kind");
        select(&mut a, 0, 2);
        if let Some(first) = setup {
            assert!(a.run(first, json!({})), "{id}: setup {first}");
            settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        }
        let ops = room.step_ops();
        typing(&mut b, 1, " b1");
        typing(&mut c, 2, " c1");
        b.pump();
        if setup.is_some() {
            a.caret(1, 0);
        } else {
            select(&mut a, 0, 2);
        }
        let before = a.s.doc.clone();
        let r = a.le.run(&mut a.s, id, &serde_json::from_str(params).unwrap());
        assert!(r.is_ok(), "{id}: {r:?}");
        typing(&mut b, 1, " b2");
        typing(&mut c, 2, " c2");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(a.s.doc != before, "{id} changed the document");
        typing(&mut b, 1, " b3");
        typing(&mut c, 2, " c3");
        settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
        assert!(!room.held(), "{id}: the lock went back");
        assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
        assert_eq!(room.step_ops(), ops + 1, "{id}: one op");
        let t = texts(&a.s.doc).join("|");
        assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
        assert_numbering_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, id);
        assert_eq!(labels(&b.s.doc), *want, "{id}: the numbers");
    }
}

/// The ids of the lists a document defines.
fn list_ids(d: &Document) -> Vec<u32> {
    d.numbering.nums.iter().map(|n| n.id).collect()
}

/// Two peers make a list in the same pump (every pair of the list-making commands, both orders):
/// the second waits for the first and runs on the room's state, so its list never takes the first
/// one's id; both lists land, the same on every peer, with the same numbers, and in the saved file.
#[test]
fn two_peers_creating_lists_at_once_never_share_a_numbering_id() {
    let makers: [(&str, &str); 4] = [
        ("para.bullets", "{}"),
        ("para.numbering", r#"{"kind": "upperLetter"}"#),
        ("para.multilevel", "{}"),
        ("list.multilevelPreset", r#"{"preset": "article"}"#),
    ];
    for (i, (first, p1)) in makers.iter().enumerate() {
        for (j, (second, p2)) in makers.iter().enumerate() {
            // Bob asks first, so his command runs first and Alice's second.
            let what = format!("Bob {second}, then Alice {first}");
            let room = Room::new(&["One", "Two", "Three", "Four"]);
            let (mut a, mut b, mut c, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
            settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
            let file_lists = list_ids(&a.s.doc).len();
            select(&mut b, 2, 3);
            let r = b.le.run(&mut b.s, second, &serde_json::from_str(p2).unwrap()).unwrap();
            assert!(is_pending(&r), "{what}: Bob asks first: {r}");
            b.pump();
            select(&mut a, 0, 1);
            let r = a.le.run(&mut a.s, first, &serde_json::from_str(p1).unwrap()).unwrap();
            assert!(is_pending(&r), "{what}: Alice waits for Bob's step: {r}");
            // Carol types the whole time.
            typing(&mut c, 1, " c");
            settle(&room, &mut [&mut a, &mut b, &mut c, &mut saver]);
            assert!(a.le.take_step_failures().is_empty() && b.le.take_step_failures().is_empty(), "{what}: both steps ran");
            assert_eq!(room.step_ops(), 2, "{what}: both landed");
            assert_numbering_same(&mut [&mut a, &mut b, &mut c, &mut saver], 3, &what);
            let ids = list_ids(&a.s.doc);
            // The list a paragraph is in, its own or through its style (the presets link Heading 1-9).
            let list = |at: usize| {
                let p = a.s.doc.body[at].as_para().unwrap();
                p.props.numbering.or_else(|| a.s.doc.styles.resolve_para(&p.props).numbering)
            };
            let (pa, pb) = (list(0), list(2));
            let (la, lb) = (labels(&a.s.doc)[0].clone(), labels(&a.s.doc)[2].clone());
            assert_ne!(la, "-", "{what}: Alice's paragraph is numbered");
            assert_ne!(lb, "-", "{what}: Bob's paragraph is numbered");
            if i == 0 && j == 0 {
                // Plain bullets asked twice may join one list: no new id is needed.
                assert!(pa.is_some() && pb.is_some(), "{what}: both bulleted");
            } else if i == 3 && j == 3 {
                // A preset always makes a new list and relinks Heading 1-9 to it, so the later
                // preset (Alice's) owns both paragraphs and the earlier list is left unused.
                assert!(ids.len() >= file_lists + 2, "{what}: two lists were made: {ids:?}");
                assert_eq!(pa.map(|n| n.num), pb.map(|n| n.num), "{what}: both headings show one list");
                let heading =
                    a.s.doc.styles.resolve_para(&wordcraft_doc::props::ParaProps { style: Some("Heading1".into()), ..Default::default() }).numbering;
                assert_eq!(heading.map(|n| n.num), pa.map(|n| n.num), "{what}: Heading 1 links to the list the paragraphs show");
                assert_eq!(pa.map(|n| n.num), ids.iter().max().copied(), "{what}: the later preset's list, the newest id");
            } else {
                assert_ne!(pa.map(|n| n.num), pb.map(|n| n.num), "{what}: two lists, two ids");
                assert!(ids.len() >= file_lists + 2, "{what}: both definitions are in the document: {ids:?}");
            }
        }
    }
}

/// A set value and a restart by two peers in one pump land one after the other, the same on every
/// peer and in the saved file.
#[test]
fn a_restart_and_a_set_value_in_one_pump_land_in_one_order() {
    let room = Room::new(&["One", "Two", "Three", "Four"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    select(&mut a, 0, 3);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(labels(&b.s.doc), ["1.", "2.", "3.", "4."]);
    b.caret(3, 0);
    let r = b.le.run(&mut b.s, "para.setNumberingValue", &json!({"value": 9})).unwrap();
    assert!(is_pending(&r));
    b.pump();
    a.caret(1, 0);
    let r = a.le.run(&mut a.s, "para.restartNumbering", &json!({})).unwrap();
    assert!(is_pending(&r), "Alice waits: {r}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty() && b.le.take_step_failures().is_empty());
    assert_eq!(room.step_ops(), 3);
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "a restart and a set value");
    let got = labels(&a.s.doc);
    assert_eq!(got[0], "1.");
    assert_eq!(got[1], "1.", "Alice's restart: {got:?}");
}

/// Design 7.3: a joiner after the steps and before a save matches, and so does one after the save.
#[test]
fn a_joiner_after_list_steps_matches() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    select(&mut a, 0, 2);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(2, 0);
    assert!(b.run("para.restartNumbering", json!({})));
    typing(&mut a, 0, " more");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut saver, &mut late]);
    assert_eq!(labels(&late.s.doc), ["1.", "2.", "1."], "the joiner has the lists");
    assert_numbering_same(&mut [&mut a, &mut b, &mut late, &mut saver], 3, "a joiner before the save");
    // The save has now been taken (assert_all_same checkpoints); one more joiner.
    let mut later = room.open("later");
    settle(&room, &mut [&mut a, &mut b, &mut late, &mut later, &mut saver]);
    assert_numbering_same(&mut [&mut a, &mut b, &mut late, &mut later, &mut saver], 4, "a joiner after the save");
}

/// Design 3, rows 15 and 17: the holder's Undo takes a list step back as one step, and Redo
/// brings it back; every editor and the saver's file follow, with the same numbers.
#[test]
fn undo_and_redo_of_each_list_step() {
    for (id, params, setup, _) in WAVE {
        let room = Room::new(&["One", "Two", "Three"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        select(&mut a, 0, 2);
        if let Some(first) = setup {
            assert!(a.run(first, json!({})));
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            a.caret(1, 0);
        }
        let before = a.s.doc.clone();
        assert!(a.run(id, serde_json::from_str(params).unwrap()), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}");
        let after = a.s.doc.clone();
        assert!(after != before, "{id} changed the document");
        assert_eq!(a.le.class("edit.undo"), Class::Step, "{id}: Undo of the step runs as a step");
        let ops = room.step_ops();
        assert!(a.run("edit.undo", json!({})), "{id}: undo");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Undo happened");
        assert_eq!(room.step_ops(), ops + 1, "{id}: the Undo is one step op");
        assert_unchanged(&b, &before, &format!("{id}: undone on Bob"));
        assert_unchanged(&a, &before, &format!("{id}: undone for the holder"));
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Undo"));
        assert!(a.run("edit.redo", json!({})), "{id}: redo");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Redo happened");
        assert_eq!(room.step_ops(), ops + 2, "{id}: the Redo is one step op");
        assert_eq!(labels(&b.s.doc), labels(&after), "{id}: Redo brings the numbers back");
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Redo"));
    }
}

/// Design 3, row 16: a peer's Undo never undoes another's list step, and the holder's Undo of
/// its list is refused once another peer's later step wrote one of the same keys.
#[test]
fn a_peer_cannot_undo_my_list_and_my_undo_is_refused_after_theirs() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let listed = a.s.doc.clone();
    // Bob's undo history holds none of Alice's step.
    typing(&mut b, 2, " b");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(b.run("edit.undo", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(labels(&b.s.doc)[0], "1.", "Bob cannot undo Alice's list");
    assert_eq!(texts(&b.s.doc), ["One", "Two", "Three"]);
    // Bob makes a list of his own: it writes the order key Alice's step wrote. Her Undo is still
    // allowed (review M-5): it takes only her own entries out of the order.
    b.caret(2, 0);
    assert!(b.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_notices();
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "allowed");
    assert_eq!(room.step_ops(), ops + 1);
    assert_eq!(labels(&b.s.doc)[0], "-", "Alice's list is gone");
    assert_ne!(labels(&b.s.doc)[2], "-", "Bob's list stays");
    assert_eq!(b.s.doc.numbering.nums.len(), listed.numbering.nums.len(), "only Bob's list is left beside the file's");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
    // Redo brings hers back, and Bob's stays.
    let _ = a.run("edit.redo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "the Redo is allowed too");
    assert_eq!(labels(&b.s.doc)[0], "1.");
    assert_ne!(labels(&b.s.doc)[2], "-");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Redo");
}

/// Review M-5 (b): the same for styles: another editor's new style, in the style order key, does
/// not refuse the Undo of my earlier one.
#[test]
fn undo_of_my_style_is_allowed_after_a_peer_added_another() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let names = |d: &Document| d.styles.styles.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert!(a.run("styles.create", json!({"name": "Alice style"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    // On another paragraph: the new style also applies to the selection.
    b.caret(1, 0);
    assert!(b.run("styles.create", json!({"name": "Bob style"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.le.take_notices();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "allowed");
    for (who, e) in [("alice", &a), ("bob", &b), ("saver", &saver)] {
        assert!(!names(&e.s.doc).contains(&"Alice style".to_owned()), "{who}: Alice's style is gone");
        assert!(names(&e.s.doc).contains(&"Bob style".to_owned()), "{who}: Bob's stays");
    }
    assert_eq!(a.s.doc.styles.styles.len(), b.s.doc.styles.styles.len());
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
}

/// Review M-5 edge (fix round 1): when the other editor's step also changed the paragraph mine
/// changed, the relaxed Undo is refused (as a conflict), so the replica's own undo never finds its
/// edit overwritten. Everyone converges and nothing is sent.
#[test]
fn undo_is_refused_when_a_peers_step_changed_the_same_paragraph() {
    for (first, second, kind) in [("styles.create", json!({"name": "Alice style"}), "styles"), ("para.bullets", json!({}), "lists")] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(0, 0);
        assert!(a.run(first, if first == "styles.create" { second.clone() } else { json!({}) }));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        // Bob's step is on the same paragraph and adds its own entry to the order key.
        b.caret(0, 0);
        if first == "styles.create" {
            assert!(b.run("styles.create", json!({"name": "Bob style"})));
        } else {
            assert!(b.run("para.numbering", json!({})));
        }
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let _ = a.le.take_notices();
        let ops = room.step_ops();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(room.step_ops(), ops, "{first}: nothing was sent");
        assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind }], "{first}: refused");
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, first);
    }
}

/// A document that already has lists (made in code, saved, opened by every peer): new lists
/// join or follow the file's, and the file's own lists keep their ids, on every peer.
#[test]
fn a_file_with_lists_takes_new_ones_without_taking_its_ids() {
    let doc = wordcraft_engine::io::open_bytes("seed.md", b"- one\n- two\n\n1. first\n2. second\n\nPlain\n\nLast\n").unwrap();
    let mut room = Room::new(&["x"]);
    room.bytes = save_bytes("plan.docx", &doc).unwrap();
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let file_ids = list_ids(&a.s.doc);
    assert!(file_ids.len() >= 2, "the file has two lists");
    let plain = texts(&a.s.doc).iter().position(|t| t == "Plain").unwrap();
    let last = texts(&a.s.doc).iter().position(|t| t == "Last").unwrap();
    a.caret(plain, 0);
    let r = a.le.run(&mut a.s, "para.multilevel", &json!({})).unwrap();
    assert!(is_pending(&r));
    a.pump();
    b.caret(last, 0);
    let r = b.le.run(&mut b.s, "para.bullets", &json!({})).unwrap();
    assert!(is_pending(&r));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty() && b.le.take_step_failures().is_empty());
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "a file with lists");
    let now = list_ids(&b.s.doc);
    assert!(file_ids.iter().all(|i| now.contains(i)), "the file's own lists keep their ids");
    let num = |e: &Ed, at: usize| e.s.doc.body[at].as_para().unwrap().props.numbering.map(|n| n.num);
    // A list kind the file has is joined, as the editor does outside live; any other is new.
    assert!(num(&b, plain).is_some(), "the multilevel list is numbered");
    assert!(num(&b, last).is_some(), "the bullet is numbered");
}

/// After a refused Undo (`eds[0]` is the holder): nothing was sent or changed, the refusal says
/// it is the list that conflicts, and every editor and the saver's file agree.
fn assert_refused(room: &Room, ops: usize, eds: &mut [&mut Ed], saver: usize, what: &str) {
    assert_eq!(room.step_ops(), ops, "{what}: nothing was sent");
    assert_eq!(eds[0].le.take_step_failures(), vec![StepFailure::UndoConflict { kind: "lists" }], "{what}: refused, as a list conflict");
    assert_numbering_same(eds, saver, what);
}

/// Review I-1, scenario A: Bob's bullets join Alice's new list (a body edit that writes no
/// numbering key). Alice's Undo would remove the list Bob's paragraph shows, so it is refused.
#[test]
fn undo_of_a_list_another_peer_joined_is_refused() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let lists = list_ids(&a.s.doc).len();
    b.caret(1, 0);
    assert!(b.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(list_ids(&b.s.doc).len(), lists, "Bob joined Alice's list: no new definition");
    assert_eq!(labels(&b.s.doc), ["\u{2022}", "\u{2022}", "-"]);
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_refused(&room, ops, &mut [&mut a, &mut b, &mut saver], 2, "scenario A");
    assert_eq!(labels(&b.s.doc), ["\u{2022}", "\u{2022}", "-"], "both bullets stay");
}

/// Review I-1, scenario B: Bob presses Enter at the end of Alice's list item; the new empty
/// paragraph carries her list and no text of his is typed. Her Undo is refused.
#[test]
fn undo_of_a_list_with_a_new_paragraph_in_it_is_refused() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.end_of(0);
    assert!(b.run("text.newParagraph", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "", "Two"]);
    assert_ne!(labels(&b.s.doc)[1], "-", "the new paragraph is in the list");
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_refused(&room, ops, &mut [&mut a, &mut b, &mut saver], 2, "scenario B");
}

/// Undo and Redo of one list command run after `setup` (selection: all paragraphs, or the caret
/// in paragraph 1 when `caret`): one step op each, the same on every editor and in the saved file.
fn undo_redo_roundtrip(id: &str, params: Value, setup: Option<(&str, Value)>, caret: bool) {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    select(&mut a, 0, 2);
    if let Some((first, p)) = setup {
        assert!(a.run(first, p), "{id}: setup {first}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        if caret {
            a.caret(1, 0);
        }
    }
    let before = a.s.doc.clone();
    let r = a.le.run(&mut a.s, id, &params);
    assert!(r.is_ok(), "{id}: {r:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "{id}");
    let after = a.s.doc.clone();
    assert!(after != before, "{id} changed the document");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the step"));
    let ops = room.step_ops();
    assert!(a.run("edit.undo", json!({})), "{id}: undo");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Undo happened");
    assert_eq!(room.step_ops(), ops + 1, "{id}: the Undo is one step op");
    assert_unchanged(&b, &before, &format!("{id}: undone on Bob"));
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Undo"));
    assert!(a.run("edit.redo", json!({})), "{id}: redo");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Redo happened");
    assert_eq!(room.step_ops(), ops + 2, "{id}: the Redo is one step op");
    assert_eq!(labels(&b.s.doc), labels(&after), "{id}: Redo brings the numbers back");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Redo"));
}

/// Review M-1: toggling a list off, and the list dialogs' commands, as steps with Undo and Redo.
#[test]
fn toggle_off_and_the_list_dialogs_undo_and_redo() {
    undo_redo_roundtrip("para.bullets", json!({"off": true}), Some(("para.bullets", json!({}))), false);
    undo_redo_roundtrip("para.numbering", json!({"off": true}), Some(("para.numbering", json!({}))), false);
    undo_redo_roundtrip("list.define", json!({"levels": [{"format": "upperLetter", "text": "%1)"}]}), None, false);
    undo_redo_roundtrip("para.defineBullet", json!({"char": "*"}), None, false);
    undo_redo_roundtrip("para.defineNumber", json!({"format": "upperRoman", "text": "%1:", "start": 3}), None, false);
}

/// The toggled-off paragraphs show no list, and the others still see the same.
#[test]
fn toggling_a_list_off_shows_no_number_everywhere() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    select(&mut a, 0, 2);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("para.numbering", json!({"off": true})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(labels(&b.s.doc), ["-", "-", "-"]);
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "toggled off");
}

/// Review M-3: when the key someone else wrote since is a style (the preset links Heading 1-9),
/// the refusal names the styles, not "the list formatting".
#[test]
fn a_refused_undo_names_the_style_another_peer_changed() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(0, 0);
    assert!(a.run("list.multilevelPreset", json!({"preset": "headings"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(1, 0);
    assert!(b.run("styles.modify", json!({"style": "Heading1", "chr": {"italic": true}})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(room.step_ops(), ops, "nothing was sent");
    assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind: "styles" }]);
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the refusal");
}

/// Round 1, by identity: a count of paragraphs on the list is not enough. Alice's list covers two
/// paragraphs; Bob deletes one of them and adds a new one of his own in the list, so the count
/// is the same as when Alice's step ran. Her Undo is still refused: a paragraph that is not hers
/// shows the list.
#[test]
fn undo_is_refused_when_the_count_is_the_same_but_a_paragraph_is_a_peers() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    select(&mut a, 0, 1);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(labels(&b.s.doc), ["1.", "2.", "-"]);
    // Bob deletes Alice's second item (from the end of the first to the end of the second).
    let end0 = b.s.doc.body[0].as_para().unwrap().text.len();
    let end1 = b.s.doc.body[1].as_para().unwrap().text.len();
    b.s.sel = Selection { anchor: Pos::body(0, end0), focus: Pos::body(1, end1) };
    assert!(b.run("text.delete", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(texts(&b.s.doc), ["One", "Three"], "Alice's second item is gone");
    // And adds an item of his own to the list: the list again shows in two paragraphs.
    b.end_of(0);
    assert!(b.run("text.newParagraph", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(labels(&b.s.doc), ["1.", "2.", "-"], "two paragraphs show the list, one is Bob's");
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_refused(&room, ops, &mut [&mut a, &mut b, &mut saver], 2, "same count, other paragraph");
    assert_eq!(labels(&b.s.doc), ["1.", "2.", "-"], "both list items stay");
}

/// The paragraph of cell (0, 0) of the body table, at the start.
fn in_first_cell(e: &mut Ed) -> Pos {
    let t = e.s.doc.body.iter().position(|b| b.as_table().is_some()).expect("a table") as u32;
    let pos = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t, 0, 0, 0]), 0);
    e.s.sel = Selection::caret(pos.clone());
    pos
}

/// Every paragraph's list, as `(story, path, list id)`, tables and parts included.
fn lists_everywhere(doc: &Document) -> Vec<(wordcraft_doc::StoryRef, String, u32)> {
    let mut stories = vec![wordcraft_doc::StoryRef::Body];
    stories.extend(doc.parts.keys().map(|id| wordcraft_doc::StoryRef::Part(*id)));
    let mut out = Vec::new();
    for st in stories {
        for path in doc.para_paths(st) {
            if let Some(n) = doc.para(st, &path).and_then(|p| p.props.numbering).filter(|n| n.num != 0) {
                out.push((st, format!("{path:?}"), n.num));
            }
        }
    }
    out
}

/// Round 2 (N-1): paragraphs with no shared id (a table cell's) are the holder's own when her
/// step put them on the list. Bullets in a cell: her Undo and Redo both go through, and every
/// editor and the saver's file agree.
#[test]
fn undo_and_redo_of_bullets_in_a_table_cell_succeed() {
    for id in ["para.bullets", "para.numbering"] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(1, 0);
        assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        in_first_cell(&mut a);
        let before = a.s.doc.clone();
        assert!(a.run(id, json!({})), "{id}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}");
        assert_eq!(lists_everywhere(&b.s.doc).len(), 1, "{id}: the cell paragraph is in a list on Bob too");
        let after = a.s.doc.clone();
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id} in a cell"));
        let ops = room.step_ops();
        assert!(a.run("edit.undo", json!({})), "{id}: undo");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Undo is not refused");
        assert_eq!(room.step_ops(), ops + 1, "{id}: the Undo went out");
        assert_unchanged(&b, &before, &format!("{id}: undone on Bob"));
        assert!(lists_everywhere(&b.s.doc).is_empty());
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Undo"));
        assert!(a.run("edit.redo", json!({})), "{id}: redo");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{id}: the Redo is not refused");
        assert_eq!(lists_everywhere(&b.s.doc), lists_everywhere(&after), "{id}: Redo brings the cell's list back");
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &format!("{id}: after the Redo"));
    }
}

/// The same in a header: its paragraphs are in a part, with no shared id either. If the room
/// refuses a list command there, that is not this check's doing, and the test says so.
#[test]
fn undo_and_redo_of_bullets_in_a_header_succeed() {
    let mut s = Session::new(Document::from_text("Body text"));
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("insert.header", &json!({"text": "Head alpha"})).unwrap();
    let mut room = Room::new(&["x"]);
    room.bytes = save_bytes("plan.docx", &s.doc).unwrap();
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let id = *a.s.doc.parts.keys().next().expect("a header");
    let path = a.s.doc.para_paths(wordcraft_doc::StoryRef::Part(id)).into_iter().next().unwrap();
    a.s.sel = Selection::caret(Pos::new(wordcraft_doc::StoryRef::Part(id), path, 0));
    let before = a.s.doc.clone();
    assert!(a.run("para.bullets", json!({})), "the list command runs in a header");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    assert_eq!(lists_everywhere(&b.s.doc).len(), 1, "the header paragraph is in a list on Bob too");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "bullets in a header");
    assert!(a.run("edit.undo", json!({})), "undo");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![], "the Undo is not refused");
    assert_unchanged(&b, &before, "undone on Bob");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Undo");
    assert!(a.run("edit.redo", json!({})), "redo");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(a.le.take_step_failures(), vec![], "the Redo is not refused");
    assert_eq!(lists_everywhere(&b.s.doc).len(), 1);
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Redo");
}

/// Round 2 (N-1): a peer adds a paragraph (no shared id) to the holder's list in a cell, with
/// Enter. The holder's Undo is refused, and everything converges.
#[test]
fn undo_is_refused_when_a_peer_adds_a_paragraph_to_the_list_in_a_cell() {
    let room = Room::new(&["One", "Two"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    a.caret(1, 0);
    assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    in_first_cell(&mut a);
    // Text first: Enter on an empty item ends a list instead of adding to it.
    assert!(a.run("text.insert", json!({"text": "item"})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let cell = in_first_cell(&mut b);
    b.s.sel = Selection::caret(Pos::new(cell.story, cell.path.clone(), 4));
    assert!(b.run("text.newParagraph", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(lists_everywhere(&b.s.doc).len(), 2, "Bob's Enter made a second paragraph on the list");
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_refused(&room, ops, &mut [&mut a, &mut b, &mut saver], 2, "a peer's paragraph in the cell");
    assert_eq!(lists_everywhere(&b.s.doc).len(), 2, "both paragraphs keep the list");
}

// ---------------------------------------------------------------------------------------------
// Review of lane OF (fix round 2): the reviewer's proofs as asserting tests.

fn order_key(saver: &mut Ed, key: &str) -> serde_json::Value {
    let state = saver.le.checkpoint().unwrap();
    let live = craft_collab::LiveDoc::from_state(&state).unwrap();
    serde_json::from_str(&live.extra(key).unwrap_or_default()).unwrap_or(serde_json::Value::Null)
}

fn order_nums(saver: &mut Ed) -> Vec<String> {
    order_key(saver, "num/_order")["nums"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// I-1: Redo puts back only Alice's own ids and keeps Bob's, so Bob can still Undo his own list.
#[test]
fn redo_keeps_bobs_order_entry_and_bob_can_still_undo() {
    let room = Room::new(&["One", "Two", "Three"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(2, 0);
    assert!(b.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let both = order_nums(&mut saver);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(both.len(), 2, "two lists in the order: {both:?}");
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "undo allowed");
    assert_eq!(order_nums(&mut saver).len(), 1, "only Bob's is left");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.run("edit.redo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty(), "redo allowed");
    let mut now = order_nums(&mut saver);
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    now.sort();
    let mut want = both.clone();
    want.sort();
    assert_eq!(now, want, "Bob's entry and Alice's are both in the order after the Redo");
    let _ = b.le.take_notices();
    let _ = b.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let f = b.le.take_step_failures();
    assert!(f.is_empty(), "Bob's Undo of his own list is allowed after Alice's Redo: {f:?}");
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after Bob's Undo");
}

#[test]
fn redo_is_allowed_after_bob_only_added_another_entry() {
    let room = Room::new(&["One", "Two", "Three", "Four"]);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    b.caret(2, 0);
    assert!(b.run("para.bullets", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.run("edit.undo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.le.take_step_failures().is_empty());
    b.caret(3, 0);
    assert!(b.run("para.numbering", json!({})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let _ = a.run("edit.redo", json!({}));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let f = a.le.take_step_failures();
    assert!(f.is_empty(), "Redo refused although Bob only added entries: {f:?}");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(order_nums(&mut saver).len(), 3, "all three lists are in the order");
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "after the Redo");
}

fn rv_cell(e: &mut Ed, col: u32) {
    let t = e.s.doc.body.iter().position(|b| b.as_table().is_some()).expect("a table") as u32;
    e.s.sel = Selection::caret(Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![t, 0, col, 0]), 0));
}

fn has_table(e: &Ed) -> bool {
    e.s.doc.body.iter().any(|b| b.as_table().is_some())
}

/// C-1 (table): a peer's step in the same table (the same cell or another) refuses Alice's Undo of
/// her list or style in a cell: nothing is sent, the table and every peer stay.
#[test]
fn undo_in_a_table_is_refused_when_a_peer_changed_the_same_table() {
    for (alice_cmd, alice_params, bob_cmd, bob_params, kind) in [
        ("para.numbering", json!({}), "para.bullets", json!({}), "lists"),
        ("para.bullets", json!({}), "para.numbering", json!({}), "lists"),
        ("styles.create", json!({"name": "Alice cell"}), "styles.create", json!({"name": "Bob cell"}), "styles"),
        ("para.numbering", json!({}), "para.alignCenter", json!({}), "lists"),
    ] {
        for bob_col in [0u32, 1] {
            let what = format!("{alice_cmd} / {bob_cmd} / col {bob_col}");
            let room = Room::new(&["One", "Two"]);
            let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            a.caret(1, 0);
            assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            rv_cell(&mut a, 0);
            assert!(a.run(alice_cmd, alice_params.clone()), "{what}");
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            rv_cell(&mut b, bob_col);
            assert!(b.run(bob_cmd, bob_params.clone()), "{what}");
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            let _ = a.le.take_step_failures();
            let ops = room.step_ops();
            let _ = a.run("edit.undo", json!({}));
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
            assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind }], "{what}: refused");
            assert_eq!(room.step_ops(), ops, "{what}: nothing was sent");
            for (who, e) in [("alice", &a), ("bob", &b), ("saver", &saver)] {
                assert!(has_table(e), "{what}: {who} still has the table");
            }
            assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, &what);
        }
    }
}

/// C-1 controls: Bob's list on a top-level paragraph does not touch the table: Alice's Undo is
/// allowed and the table stays. Without Bob it is allowed too.
#[test]
fn undo_in_a_table_is_allowed_when_the_peer_stayed_out_of_it() {
    for bob in [false, true] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(1, 0);
        assert!(a.run("insert.table", json!({"rows": 2, "cols": 2})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        rv_cell(&mut a, 0);
        assert!(a.run("para.numbering", json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        if bob {
            b.caret(0, 0);
            assert!(b.run("para.bullets", json!({})));
            settle(&room, &mut [&mut a, &mut b, &mut saver]);
        }
        let _ = a.le.take_step_failures();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "bob {bob}: allowed");
        for (who, e) in [("alice", &a), ("bob", &b), ("saver", &saver)] {
            assert!(has_table(e), "bob {bob}: {who} keeps the table");
        }
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, "controls");
    }
}

/// C-2: a peer's plain (shared) edit to Alice's list paragraph refuses her Undo: no craft-live
/// assert, no dangling list, nothing sent.
#[test]
fn strict_undo_is_refused_after_a_peers_edit_on_the_same_paragraph() {
    for cmd in ["para.alignCenter", "para.indent"] {
        let room = Room::new(&["One", "Two"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(0, 0);
        assert!(a.run("para.numbering", json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        b.caret(0, 0);
        assert!(b.run(cmd, json!({})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let ops = room.step_ops();
        let _ = a.run("edit.undo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![StepFailure::UndoConflict { kind: "lists" }], "{cmd}: refused");
        assert_eq!(room.step_ops(), ops, "{cmd}: nothing was sent");
        assert_ne!(labels(&b.s.doc)[0], "-", "{cmd}: the list stays");
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, cmd);
    }
}

fn bold_runs(e: &Ed, block: usize) -> Vec<(usize, Option<bool>)> {
    e.s.doc.body[block].as_para().unwrap().runs.iter().map(|r| (r.len, r.props.bold)).collect()
}

/// Undo by Alice: no craft-live assert, nothing refused, every editor and the saver agree.
fn undo_converges(case: &str, room: &Room, a: &mut Ed, b: &mut Ed, saver: &mut Ed) {
    let ops = room.step_ops();
    let _ = a.run("edit.undo", json!({}));
    settle(room, &mut [&mut *a, &mut *b, &mut *saver]);
    assert_eq!(a.le.take_step_failures(), vec![], "{case}: allowed");
    assert_eq!(room.step_ops(), ops + 1, "{case}: one step op");
    assert_numbering_same(&mut [&mut *a, &mut *b, &mut *saver], 2, case);
}

/// A peer typing, formatting or deleting text in the paragraph a step touched does not stop the
/// Undo (design row 15), keeps the peer's change, never trips craft-live's undo count, and the
/// Redo after it works.
#[test]
fn peer_text_edits_in_a_touched_paragraph_keep_undo_and_redo_working() {
    for case in ["list+typing", "list+bold", "list+delete_text", "style+typing", "style+bold"] {
        let room = Room::new(&["One two", "Three"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        a.caret(0, 0);
        if case.starts_with("list") {
            assert!(a.run("para.numbering", json!({})));
        } else {
            assert!(a.run("styles.create", json!({"name": "Alice style"})));
        }
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let edit = case.split('+').nth(1).unwrap();
        match edit {
            "typing" => typing(&mut b, 0, " b"),
            "bold" => {
                b.s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 3) };
                assert!(b.run("format.bold", json!({})));
            }
            _ => {
                b.s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 4) };
                assert!(b.run("text.delete", json!({})));
            }
        }
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let peer_text = texts(&b.s.doc);
        undo_converges(case, &room, &mut a, &mut b, &mut saver);
        assert_eq!(texts(&a.s.doc), peer_text, "{case}: the peer's text edit stays");
        if edit == "bold" {
            assert_eq!(bold_runs(&a, 0), [(3, Some(true)), (4, None)], "{case}: the peer's bold stays");
        }
        let _ = a.run("edit.redo", json!({}));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert_eq!(a.le.take_step_failures(), vec![], "{case}: redo allowed");
        assert_eq!(texts(&b.s.doc), peer_text, "{case}: text after the Redo");
        assert_numbering_same(&mut [&mut a, &mut b, &mut saver], 2, case);
    }
}

/// A peer deleting at, or typing after, the mark a footnote step inserted: the Undo does not
/// assert, the peer's text stays, and everyone agrees.
#[test]
fn peer_edits_next_to_a_footnote_mark_keep_undo_working() {
    for case in ["delete_mark", "type_after", "delete_all_text"] {
        let room = Room::new(&["One two", "Three"]);
        let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.class("references.footnote").is_step());
        a.end_of(0);
        assert!(a.run("references.footnote", json!({"text": "A note"})));
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let len = b.s.doc.body[0].as_para().unwrap().text.len();
        match case {
            "delete_mark" => {
                b.s.sel = Selection { anchor: Pos::body(0, "One two".len()), focus: Pos::body(0, len) };
                assert!(b.run("text.delete", json!({})));
            }
            "type_after" => typing(&mut b, 0, " b"),
            _ => {
                b.s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len) };
                assert!(b.run("text.delete", json!({})));
            }
        }
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        undo_converges(case, &room, &mut a, &mut b, &mut saver);
        assert_eq!(texts(&a.s.doc), texts(&b.s.doc), "{case}");
        if case == "type_after" {
            assert_eq!(texts(&a.s.doc)[0], "One two b", "{case}: Bob's typing stays");
        }
    }
}
