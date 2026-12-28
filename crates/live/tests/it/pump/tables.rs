//! Two editors in one table, through the pump: at once, with the link down, and with Undo.

use super::*;
use crate::{cells, with_table};

/// Type `text` at the end of cell (`row`, `col`), without a pump.
fn type_in(e: &mut Ed, row: usize, col: usize, text: &str) {
    let off = cells(&e.s.doc)[row][col].len();
    let at = Pos::new(wordcraft_doc::StoryRef::Body, wordcraft_doc::Path(vec![1, row as u32, col as u32, 0]), off);
    e.s.sel = Selection { anchor: at.clone(), focus: at };
    assert!(e.run("text.insert", json!({"text": text})));
}

fn room() -> (Shared, Ed, Ed) {
    let relay = relay(None);
    let bytes = save_bytes("plan.docx", &with_table()).unwrap();
    let mut a = Ed::open(&relay, "alice", Access::Edit, &bytes);
    let mut b = Ed::open(&relay, "bob", Access::Edit, &bytes);
    settle(&relay, &mut [&mut a, &mut b]);
    (relay, a, b)
}

fn assert_shown(a: &Ed, b: &Ed, want: [[&str; 2]; 2]) {
    assert_same(a, b, "one table");
    assert_eq!(cells(&a.s.doc), want);
    for e in [a, b] {
        assert_eq!(e.le.drift(&e.s), None, "the window shows what its replica holds");
        assert_eq!(e.le.repairs(), 0, "the safety net never ran");
    }
}

#[test]
fn both_typing_at_once_and_with_a_link_down() {
    let (relay, mut a, mut b) = room();
    for _ in 0..8 {
        type_in(&mut a, 0, 0, "x");
        type_in(&mut b, 1, 0, "y");
        a.pump();
        b.pump();
    }
    settle(&relay, &mut [&mut a, &mut b]);
    assert_shown(&a, &b, [["axxxxxxxx", "b"], ["cyyyyyyyy", "d"]]);
    for down in [0, 1] {
        relay.borrow_mut().drop_link(down);
        for _ in 0..4 {
            type_in(&mut a, 0, 1, "x");
            type_in(&mut b, 1, 1, "y");
            a.pump();
            b.pump();
        }
        relay.borrow_mut().restore_link(down);
        settle(&relay, &mut [&mut a, &mut b]);
    }
    assert_shown(&a, &b, [["axxxxxxxx", "bxxxxxxxx"], ["cyyyyyyyy", "dyyyyyyyy"]]);
}

/// What one editor undid stays undone when the other types on, and only its own typing goes.
#[test]
fn undo_in_a_table_the_other_types_in() {
    let (relay, mut a, mut b) = room();
    type_in(&mut b, 1, 1, "y");
    settle(&relay, &mut [&mut a, &mut b]);
    for undoes_first in [true, false] {
        let (one, two) = if undoes_first { (&mut a, &mut b) } else { (&mut b, &mut a) };
        type_in(one, 0, 0, " gone");
        settle(&relay, &mut [one, two]);
        assert!(one.run("edit.undo", json!({})));
        settle(&relay, &mut [one, two]);
        type_in(two, 1, 0, "z");
        settle(&relay, &mut [one, two]);
        type_in(one, 0, 1, "w");
        settle(&relay, &mut [one, two]);
    }
    assert_shown(&a, &b, [["a", "bww"], ["czz", "dy"]]);
}
