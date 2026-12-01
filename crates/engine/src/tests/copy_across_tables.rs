//! Copy of a selection that starts or ends inside a table (W11): a drag from a heading into a
//! table, or from a table cell out past it. Word copies the table's rows the selection reaches,
//! as a table; WordCraft used to copy only the cells' paragraphs, so the paste (in another
//! document or the same one, alone or live) brought the heading and the cell text but no table.

use serde_json::json;
use wordcraft_doc::{Block, Path, Pos, StoryRef};

use crate::{Selection, Session};

/// "Title", "Intro", a 3x2 table, "After".
fn doc() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let html = "<h1>Title</h1><p>Intro</p><table><tr><td>a1</td><td>b1</td></tr><tr><td>a2</td><td>b2</td></tr><tr><td>a3</td><td>b3</td></tr></table><p>After</p>";
    s.run("edit.paste", &json!({"html": html, "text": "x", "privateClipboard": false})).unwrap();
    s
}

fn table_at(s: &Session) -> usize {
    s.doc.body.iter().position(|b| b.as_table().is_some()).expect("a table")
}

/// The position at `off` in the paragraph of cell (`row`, `col`) of the body table.
fn cell(s: &Session, row: u32, col: u32, off: usize) -> Pos {
    let t = table_at(s) as u32;
    Pos { story: StoryRef::Body, path: Path(vec![t, row, col, 0]), off }
}

fn body(i: usize, off: usize) -> Pos {
    Pos::body(i, off)
}

/// The copied fragment's top-level blocks: `P:<text>` or `T:<rows>x<cells of first row>:<cell texts>`.
fn copied(s: &Session) -> Vec<String> {
    let f = s.clipboard.as_ref().expect("a copy");
    f.blocks
        .iter()
        .map(|b| match b {
            Block::Para(p) => format!("P:{}", p.text),
            Block::Table(t) => {
                let cells: Vec<String> = t
                    .rows
                    .iter()
                    .flat_map(|r| &r.cells)
                    .map(|c| c.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect::<Vec<_>>().join("/"))
                    .collect();
                format!("T:{}x{}:{}", t.rows.len(), t.rows.first().map_or(0, |r| r.cells.len()), cells.join(","))
            }
        })
        .collect()
}

fn copy(s: &mut Session, a: Pos, b: Pos) -> serde_json::Value {
    s.sel = Selection { anchor: a, focus: b };
    s.run("edit.copy", &json!({})).unwrap()
}

#[test]
fn a_selection_from_a_heading_into_a_table_copies_the_rows_it_reaches_as_a_table() {
    let mut s = doc();
    let to = cell(&s, 1, 0, 1);
    let r = copy(&mut s, body(0, 0), to);
    assert_eq!(copied(&s), ["P:Title", "P:Intro", "T:2x2:a1,b1,a2,b2"]);
    assert_eq!(r["html"].as_str().unwrap_or("").matches("<table").count(), 1, "the HTML copy has the table");
}

#[test]
fn a_selection_from_inside_a_table_out_past_it_copies_the_rows_from_there() {
    let mut s = doc();
    let after = s.doc.body.len() - 1;
    let from = cell(&s, 1, 1, 0);
    copy(&mut s, from, body(after, 5));
    assert_eq!(copied(&s), ["T:2x2:a2,b2,a3,b3", "P:After"]);
}

#[test]
fn a_backwards_selection_copies_the_same() {
    let mut s = doc();
    let to = cell(&s, 2, 1, 2);
    copy(&mut s, to, body(1, 2));
    assert_eq!(copied(&s), ["P:tro", "T:3x2:a1,b1,a2,b2,a3,b3"]);
}

/// The copy pasted into another document (its HTML) and into the same one (its fragment)
/// brings the table.
#[test]
fn a_copy_into_a_table_pastes_as_a_table_elsewhere_and_here() {
    let mut s = doc();
    let to = cell(&s, 2, 1, 2);
    let r = copy(&mut s, body(0, 0), to);
    let html = r["html"].as_str().unwrap_or("").to_owned();
    let mut other = Session::new(wordcraft_doc::Document::new());
    other.run("edit.paste", &json!({"html": html, "text": "x", "privateClipboard": false})).unwrap();
    assert_eq!(other.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 1, "another document gets the table");
    let end = s.doc.body.len() - 1;
    let len = s.doc.body[end].as_para().map_or(0, |p| p.text.len());
    s.sel = Selection::caret(body(end, len));
    let text = s.clipboard_text.clone();
    s.run("edit.paste", &json!({"text": text, "privateClipboard": true})).unwrap();
    assert_eq!(s.doc.body.iter().filter(|b| b.as_table().is_some()).count(), 2, "the same document gets a second table");
}

/// A table shaped like the owner's bilingual contract and terms-of-reference tables (synthetic
/// text): a repeated header row, a cell merged across two columns, a cell merged down three rows.
/// A copy from the heading into the merge, or from inside the merge out past the table, keeps a
/// table, and the cut table starts its merges in its first row.
fn merged_doc() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let html = "<h2>Scope / Lingkup</h2><p>Intro</p><table>\
        <thead><tr><th>No</th><th colspan=\"2\">Item / Butir</th><th>Note</th></tr></thead>\
        <tbody><tr><td rowspan=\"3\">1</td><td>en a</td><td>id a</td><td>n1</td></tr>\
        <tr><td>en b</td><td>id b</td><td>n2</td></tr>\
        <tr><td>en c</td><td>id c</td><td>n3</td></tr>\
        <tr><td>2</td><td colspan=\"2\">both</td><td>n4</td></tr></tbody></table><p>After</p>";
    s.run("edit.paste", &json!({"html": html, "text": "x", "privateClipboard": false})).unwrap();
    s
}

fn copied_tables(s: &Session) -> Vec<wordcraft_doc::Table> {
    s.clipboard.as_ref().expect("a copy").blocks.iter().filter_map(|b| b.as_table().cloned()).collect()
}

fn has_merges(t: &wordcraft_doc::Table) -> (bool, bool) {
    use wordcraft_doc::props::VMerge;
    let cells = || t.rows.iter().flat_map(|r| &r.cells);
    (cells().any(|c| c.span() > 1), cells().any(|c| c.props.vmerge == VMerge::Restart))
}

#[test]
fn a_copy_from_a_heading_into_a_merged_table_keeps_the_table_and_its_merges() {
    use wordcraft_doc::props::VMerge;
    let mut s = merged_doc();
    let t = table_at(&s);
    assert!(s.doc.body[t].as_table().is_some_and(|t| has_merges(t) == (true, true)), "the source has both merges");
    // into the second body row: a row the vertical merge continues into
    let to = cell(&s, 2, 1, 2);
    let r = copy(&mut s, body(0, 0), to);
    let tables = copied_tables(&s);
    assert_eq!(tables.len(), 1, "the copy keeps the table: {:?}", copied(&s));
    assert_eq!(tables[0].rows.len(), 3, "the header row and the two rows reached");
    assert_eq!(has_merges(&tables[0]), (true, true), "both merges are kept");
    assert_eq!(r["html"].as_str().unwrap_or("").matches("<table").count(), 1);
    let html = r["html"].as_str().unwrap_or("").to_owned();
    let mut other = Session::new(wordcraft_doc::Document::new());
    other.run("edit.paste", &json!({"html": html, "text": "x", "privateClipboard": false})).unwrap();
    let pasted: Vec<_> = other.doc.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(pasted.len(), 1, "another document gets the table");
    assert_eq!(has_merges(pasted[0]), (true, true), "with its merges");
    // from a row inside the vertical merge out past the table: the cut starts the merge again
    let after = s.doc.body.len() - 1;
    let from = cell(&s, 3, 1, 0);
    copy(&mut s, from, body(after, 5));
    let tables = copied_tables(&s);
    assert_eq!(tables.len(), 1, "the copy keeps the table: {:?}", copied(&s));
    assert_eq!(tables[0].rows.len(), 2);
    assert!(tables[0].rows[0].cells.iter().all(|c| c.props.vmerge != VMerge::Continue), "no merge continues from a row that was not copied");
}
