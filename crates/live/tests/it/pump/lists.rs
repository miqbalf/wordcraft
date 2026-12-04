//! Typing a list trigger (`1. `, `* `) at a paragraph's start while live (live unblock A, trap
//! 2): a new list definition is not shared, so the keystroke is never refused for it.

use wordcraft_engine::io::open_bytes;

use super::*;

/// Type `text` one character at a time at the start of paragraph `block`, as a keyboard does.
fn type_at_start(e: &mut Ed, block: usize, text: &str) {
    e.caret(block, 0);
    for c in text.chars() {
        assert!(e.run("text.insert", json!({"text": c.to_string()})), "{c:?} was typed");
    }
}

#[test]
fn a_list_trigger_without_a_list_to_join_stays_as_typed() {
    let relay = relay(None);
    let bytes = file(&["First", "Second"]);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    type_at_start(&mut a, 0, "1. ");
    type_at_start(&mut a, 1, "* ");
    assert!(a.le.take_notices().is_empty(), "nothing was refused");
    settle(&relay, &mut [&mut a, &mut b]);
    assert_same(&a, &b, "after the triggers");
    assert_eq!(texts(&b.s.doc), ["1. First", "* Second"], "the typed text stays");
    assert!(b.s.doc.body.iter().filter_map(|x| x.as_para()).all(|p| p.props.numbering.is_none()));
}

#[test]
fn bullets_join_a_list_the_document_has() {
    let doc = open_bytes("seed.md", b"- one\n- two\n\nAfter\n").unwrap();
    let bytes = save_bytes("plan.docx", &doc).unwrap();
    let relay = relay(None);
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    let at = texts(&a.s.doc).iter().position(|t| t == "After").unwrap();
    let list = a.s.doc.body[0].as_para().unwrap().props.numbering.map(|n| n.num);
    assert!(list.is_some(), "the file has a bullet list");
    type_at_start(&mut a, at, "* ");
    assert!(a.le.take_notices().is_empty(), "nothing was refused");
    settle(&relay, &mut [&mut a, &mut b]);
    assert_same(&a, &b, "after the bullet");
    let p = b.s.doc.body[at].as_para().unwrap();
    assert_eq!(p.text, "After", "the trigger became the bullet");
    assert_eq!(p.props.numbering.map(|n| n.num), list, "in the document's own list");
}
