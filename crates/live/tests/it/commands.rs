//! The body-only commands turned on for live editing (live unblock A, audit 1.3 rows 23-31):
//! each is shared and two editors converge after it, while the other types elsewhere.

use super::*;

/// The text of each run of paragraph `i` with `keep` true, in order.
fn runs_where(doc: &Document, i: usize, keep: impl Fn(&wordcraft_doc::CharProps) -> bool) -> Vec<String> {
    let p = doc.body[i].as_para().unwrap();
    let mut at = 0;
    p.runs
        .iter()
        .filter_map(|r| {
            let t = &p.text[at..at + r.len];
            at += r.len;
            keep(&r.props).then(|| t.to_string())
        })
        .collect()
}

fn para(doc: &Document, i: usize) -> &Paragraph {
    doc.body[i].as_para().unwrap()
}

/// A runs `id` with the selection `sel` sets while B types at the end of the last paragraph,
/// neither seeing the other yet; then both take in the other's updates. A's command must be
/// shared (not refused, something sent), both must end the same, and `check` holds on B.
fn shared_and_converges(file: &Document, sel: impl Fn(&mut Peer), id: &str, params: Value, check: impl Fn(&Document) -> bool) {
    let (mut a, mut b) = (Peer::join(file, 1), Peer::join(file, 2));
    assert!(is_shareable(id), "{id} is on the live allowlist");
    sel(&mut a);
    let from_a = a.run(id, params);
    assert_eq!(a.refused, 0, "{id}: shared, not put back");
    assert!(!from_a.is_empty(), "{id}: its edit goes out");
    let last = b.s.doc.body.len() - 1;
    let end = para(&b.s.doc, last).text.len();
    b.caret(last, end);
    let from_b = b.run("text.insert", json!({"text": " (b)"}));
    exchange(&mut a, &mut b, from_a, from_b);
    assert_converged(&a, &b, id);
    assert!(texts(&a.s.doc).last().unwrap().ends_with(" (b)"), "{id}: the other editor's typing is kept: {:?}", texts(&a.s.doc));
    assert!(check(&b.s.doc), "{id}: the change reached the other editor: {:?}", texts(&b.s.doc));
    let bytes = |p: &Peer| save_bytes("x.docx", &p.s.doc).unwrap();
    assert!(bytes(&a) == bytes(&b), "{id}: both save the same file");
}

/// Select from the start of paragraph `from` into paragraph `to`.
fn select_paras(p: &mut Peer, from: usize, to: usize) {
    p.s.sel = Selection { anchor: Pos::body(from, 0), focus: Pos::body(to, 1) };
}

fn fruit() -> Document {
    plain(&["Hello banana world", "cherry", "apple", "banana split", "Last"])
}

#[test]
fn replace_and_replace_all_are_shared() {
    shared_and_converges(
        &fruit(),
        |a| a.select(0, 0, 5),
        "edit.replace",
        json!({"text": "Hello", "with": "Howdy"}),
        |d| para(d, 0).text == "Howdy banana world",
    );
    shared_and_converges(
        &fruit(),
        |a| a.caret(0, 0),
        "edit.replaceAll",
        json!({"text": "banana", "with": "kiwi"}),
        |d| {
            let all = texts(d).join("|");
            !all.contains("banana") && all.matches("kiwi").count() == 2
        },
    );
    // A replacement with a paragraph mark splits paragraphs, which is shared too.
    shared_and_converges(
        &fruit(),
        |a| a.caret(0, 0),
        "edit.replaceAll",
        json!({"text": "banana ", "with": "^p"}),
        |d| texts(d).len() == fruit().body.len() + 2,
    );
}

#[test]
fn the_font_and_paragraph_dialogs_are_shared() {
    shared_and_converges(
        &fruit(),
        |a| a.select(0, 6, 12),
        "format.set",
        json!({"props": {"bold": true, "italic": true, "size": 20.0}}),
        |d| runs_where(d, 0, |c| c.bold == Some(true) && c.italic == Some(true) && c.size == Some(20.0)) == ["banana"],
    );
    shared_and_converges(
        &fruit(),
        |a| a.select(1, 0, 0),
        "para.set",
        json!({"props": {"indentLeft": 36.0, "spaceBefore": 12.0}}),
        |d| {
            let p = para(d, 1);
            p.props.indent_left == Some(36.0) && p.props.space_before == Some(12.0) && para(d, 0).props.indent_left.is_none()
        },
    );
}

#[test]
fn tab_stops_are_shared() {
    shared_and_converges(
        &fruit(),
        |a| a.caret(2, 0),
        "para.tabs",
        json!({"set": [{"pos": 72.0, "align": "right", "leader": "dot"}, {"pos": 144.0}]}),
        |d| para(d, 2).props.tabs.as_ref().is_some_and(|t| t.len() == 2),
    );
}

#[test]
fn the_heading_shortcuts_are_shared() {
    for (i, id) in ["para.heading1", "para.heading2", "para.heading3"].into_iter().enumerate() {
        let want = format!("Heading{}", i + 1);
        assert!(fruit().styles.get(&want).is_some(), "the file has {want}, so applying it changes the paragraph only");
        shared_and_converges(&fruit(), |a| a.caret(1, 2), id, json!({}), |d| para(d, 1).props.style.as_deref() == Some(want.as_str()));
    }
}

#[test]
fn insert_symbol_is_shared() {
    shared_and_converges(&fruit(), |a| a.caret(1, 6), "insert.symbol", json!({"char": "\u{03A9}"}), |d| para(d, 1).text == "cherry\u{03A9}");
    // In a symbol font: the character keeps that font as its own.
    shared_and_converges(
        &fruit(),
        |a| a.caret(1, 0),
        "insert.symbol",
        json!({"char": "\u{F04A}", "font": "Wingdings"}),
        |d| runs_where(d, 1, |c| c.sym_font.as_deref() == Some("Wingdings")) == ["\u{F04A}"],
    );
}

#[test]
fn the_page_break_and_blank_page_buttons_are_shared() {
    shared_and_converges(&fruit(), |a| a.caret(1, 3), "insert.pageBreak", json!({}), |d| para(d, 1).text == "che\u{000C}rry");
    shared_and_converges(
        &fruit(),
        |a| a.caret(1, 6),
        "insert.blankPage",
        json!({}),
        |d| texts(d).iter().filter(|t| t.contains('\u{000C}')).count() == 2 && texts(d).len() == fruit().body.len() + 1,
    );
}

#[test]
fn links_are_inserted_edited_and_removed_live() {
    let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
    let linked = |d: &Document, url: &str| runs_where(d, 0, |c| c.link.as_deref() == Some(url));
    // Insert: the selection becomes a link.
    a.select(0, 6, 12);
    let out = a.run("insert.link", json!({"url": "https://example.com/a"}));
    assert_eq!(a.refused, 0);
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "insert link");
    assert_eq!(linked(&b.s.doc, "https://example.com/a"), ["banana"]);
    // Edit, from the other side: the link's address and its text.
    b.select(0, 6, 12);
    let out = b.run("insert.link", json!({"url": "https://example.com/b", "text": "mango"}));
    assert_eq!(b.refused, 0);
    exchange(&mut a, &mut b, Vec::new(), out);
    assert_converged(&a, &b, "edit link");
    assert_eq!(linked(&a.s.doc, "https://example.com/b"), ["mango"]);
    // At a caret: the address goes in as its own text.
    a.caret(1, 6);
    let out = a.run("insert.link", json!({"url": "https://example.com/c"}));
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "insert link at the caret");
    assert_eq!(para(&b.s.doc, 1).text, "cherryhttps://example.com/c");
    // Remove.
    let n = para(&a.s.doc, 0).text.len();
    a.select(0, 0, n);
    let out = a.run("insert.removeLink", json!({}));
    assert_eq!(a.refused, 0);
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "remove link");
    assert!(runs_where(&b.s.doc, 0, |c| c.link.is_some()).is_empty(), "the link is gone on the other side too");
}

#[test]
fn list_level_is_shared() {
    let file = seed_docx("Intro\n\n- one\n- two\n- three\n");
    let listed = |d: &Document| d.body.iter().filter_map(|b| b.as_para()).position(|p| p.text == "two").unwrap();
    let i = listed(&file);
    assert!(para(&file, i).props.numbering.is_some(), "the file has a list");
    shared_and_converges(
        &file,
        |a| a.caret(i, 1),
        "para.listLevel",
        json!({"level": 1}),
        |d| para(d, listed(d)).props.numbering.is_some_and(|n| n.level == 1),
    );
}

#[test]
fn sort_is_shared() {
    shared_and_converges(&fruit(), |a| select_paras(a, 1, 3), "para.sort", json!({}), |d| texts(d)[1..4] == ["apple", "banana split", "cherry"]);
}

#[test]
fn sort_keeps_typing_that_races_it() {
    let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
    select_paras(&mut a, 1, 3);
    let from_a = a.run("para.sort", json!({"descending": true}));
    b.caret(2, 5);
    let from_b = b.run("text.insert", json!({"text": "XY"}));
    exchange(&mut a, &mut b, from_a, from_b);
    assert_converged(&a, &b, "sort against typing");
    assert_eq!(texts(&a.s.doc)[1..4], ["cherry", "banana split", "appleXY"], "the typing moved with its paragraph");
}

#[test]
fn language_of_the_selection_is_shared() {
    shared_and_converges(
        &fruit(),
        |a| a.select(0, 6, 12),
        "review.language",
        json!({"lang": "pl-PL"}),
        |d| runs_where(d, 0, |c| c.lang.as_deref() == Some("pl-PL")) == ["banana"],
    );
}

/// What these commands can also reach outside the body is still refused, put back and not sent.
#[test]
fn their_document_wide_options_are_still_refused() {
    for (id, params, part) in
        [("para.tabs", json!({"default": 50.0}), "settings"), ("review.language", json!({"lang": "pl-PL", "default": true}), "styles")]
    {
        let mut a = Peer::join(&fruit(), 1);
        a.caret(0, 0);
        let kept = a.s.doc.clone();
        a.s.run(id, &params).unwrap();
        let (before, after, command) = a.edits.lock().unwrap().pop().unwrap();
        let r = a.map.local_updates(&mut a.live, &before, &after, &command);
        assert!(matches!(&r, Err(MapError::NotShareable { reason: Refusal::OutsideBody(p), .. }) if *p == part), "{id}: {r:?}");
        a.s.apply_remote(|d| *d = before.clone()).unwrap();
        assert!(a.s.doc.same_content(&kept), "{id}: put back");
    }
}
