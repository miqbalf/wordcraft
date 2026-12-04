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
    let (id, params) = ("para.tabs", json!({"default": 50.0}));
    let mut a = Peer::join(&fruit(), 1);
    a.caret(0, 0);
    let kept = a.s.doc.clone();
    a.s.run(id, &params).unwrap();
    let (before, after, command) = a.edits.lock().unwrap().pop().unwrap();
    let r = a.map.local_updates(&mut a.live, &before, &after, &command);
    assert!(matches!(&r, Err(MapError::NotShareable { reason: Refusal::OutsideBody(p), .. }) if *p == "settings"), "{id}: {r:?}");
    a.s.apply_remote(|d| *d = before.clone()).unwrap();
    assert!(a.s.doc.same_content(&kept), "{id}: put back");
}

/// Language's "Set As Default" while live sets the selection's language only: the document's
/// default (its styles) and the saved preference stay, and the result says so.
#[test]
fn language_set_as_default_applies_to_the_selection_only_while_live() {
    let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
    let (styles, preferred) = (a.s.doc.styles.clone(), a.s.prefs.default_language.clone());
    a.select(0, 6, 12);
    let r = a.s.run("review.language", &json!({"lang": "pl-PL", "default": true})).unwrap();
    assert_eq!(r["defaultSkipped"], true, "{r}");
    let edits: Vec<_> = std::mem::take(&mut *a.edits.lock().unwrap());
    let mut out = Vec::new();
    for (before, after, command) in edits {
        let edit = a.map.local_updates(&mut a.live, &before, &after, &command).expect("shared, not refused");
        out.extend(a.sent(edit));
    }
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "language default while live");
    assert_eq!(runs_where(&b.s.doc, 0, |c| c.lang.as_deref() == Some("pl-PL")), ["banana"]);
    assert!(a.s.doc.styles == styles, "the document's default language is unchanged");
    assert_eq!(a.s.prefs.default_language, preferred, "the saved preference is unchanged");
}

/// `format.set` does not write tracked-change marks while live: they would name revisions
/// live editing does not share.
#[test]
fn format_set_takes_no_revision_marks_while_live() {
    let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
    a.select(0, 0, 5);
    let out = a.run("format.set", json!({"props": {"bold": true, "ins": 0, "del": 0}}));
    assert_eq!(a.refused, 0);
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "format.set with marks");
    let p = para(&b.s.doc, 0);
    assert!(p.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()), "{:?}", p.runs);
    assert_eq!(runs_where(&b.s.doc, 0, |c| c.bold == Some(true)), ["Hello"], "the rest of it applies");
}

#[test]
fn date_and_time_as_text_and_a_horizontal_line_are_shared() {
    shared_and_converges(
        &fruit(),
        |a| a.caret(1, 6),
        "insert.dateTime",
        json!({"format": "yyyy"}),
        |d| {
            let t = &para(d, 1).text;
            t.len() == "cherry".len() + 4 && t[6..].chars().all(|c| c.is_ascii_digit())
        },
    );
    shared_and_converges(
        &fruit(),
        |a| a.caret(2, 0),
        "insert.horizontalLine",
        json!({}),
        |d| para(d, 2).props.borders.as_ref().is_some_and(|b| b.bottom.is_some()),
    );
}

/// A document for the paragraph tools: extra, leading and line-break spaces, blank paragraphs,
/// an indented paragraph and headings.
fn messy() -> Document {
    let lb = wordcraft_doc::para::LINE_BREAK;
    let mut doc = plain(&["  Leading  and  extra", "", &format!("one{lb}two"), "Indented", "Second heading", "Body", "Last"]);
    if let Block::Para(p) = std::sync::Arc::make_mut(&mut doc.body[3]) {
        p.props.indent_first = Some(36.0);
    }
    if let Block::Para(p) = std::sync::Arc::make_mut(&mut doc.body[4]) {
        p.props.style = Some("Heading2".into());
    }
    doc
}

#[test]
fn the_paragraph_tools_are_shared() {
    let lb = wordcraft_doc::para::LINE_BREAK;
    let all = |a: &mut Peer| select_paras(a, 0, 5);
    shared_and_converges(&messy(), all, "para.removeExtraSpaces", json!({}), |d| !para(d, 0).text.trim().contains("  "));
    shared_and_converges(&messy(), all, "para.trimLeadingSpaces", json!({}), |d| !para(d, 0).text.starts_with(' '));
    shared_and_converges(&messy(), all, "para.removeBlank", json!({}), |d| texts(d).len() == messy().body.len() - 1);
    shared_and_converges(&messy(), all, "para.convertBreaks", json!({}), |d| {
        texts(d).iter().all(|t| !t.contains(lb)) && texts(d).len() == messy().body.len() + 1
    });
    shared_and_converges(&messy(), all, "para.removeLineBreaks", json!({}), |d| {
        texts(d).iter().all(|t| !t.contains(lb)) && texts(d).len() == messy().body.len()
    });
    shared_and_converges(&messy(), |a| select_paras(a, 4, 6), "para.blankBetween", json!({}), |d| texts(d).len() > messy().body.len());
    shared_and_converges(&messy(), all, "para.separateParagraphs", json!({}), |d| texts(d).len() > messy().body.len());
    shared_and_converges(&messy(), |a| a.caret(0, 3), "para.spacesToIndent", json!({}), |d| !para(d, 0).text.starts_with(' '));
    shared_and_converges(&messy(), |a| a.caret(3, 1), "para.indentToSpaces", json!({}), |d| para(d, 3).text.starts_with(' '));
}

#[test]
fn promote_demote_and_outline_commands_are_shared() {
    let style = |d: &Document, i: usize| para(d, i).props.style.clone();
    let on_heading = |a: &mut Peer| a.caret(4, 2);
    shared_and_converges(&messy(), on_heading, "para.promote", json!({}), |d| style(d, 4).as_deref() == Some("Heading1"));
    shared_and_converges(&messy(), on_heading, "para.demote", json!({}), |d| style(d, 4).as_deref() == Some("Heading3"));
    shared_and_converges(&messy(), on_heading, "outline.promote", json!({}), |d| style(d, 4).as_deref() == Some("Heading1"));
    shared_and_converges(&messy(), on_heading, "outline.demote", json!({}), |d| style(d, 4).as_deref() == Some("Heading3"));
    shared_and_converges(&messy(), |a| a.caret(5, 0), "outline.promoteToHeading1", json!({}), |d| style(d, 5).as_deref() == Some("Heading1"));
    shared_and_converges(&messy(), on_heading, "outline.demoteToBody", json!({}), |d| style(d, 4).is_none_or(|s| !s.starts_with("Heading")));
    shared_and_converges(&messy(), |a| a.caret(5, 0), "outline.level", json!({"level": 2}), |d| style(d, 5).as_deref() == Some("Heading2"));
    shared_and_converges(&messy(), |a| a.caret(5, 0), "outline.moveUp", json!({}), |d| texts(d)[4] == "Body");
    shared_and_converges(&messy(), |a| a.caret(3, 0), "outline.moveDown", json!({}), |d| texts(d)[4] == "Indented");
}

#[test]
fn shift_tab_and_the_tab_character_are_shared() {
    shared_and_converges(&fruit(), |a| a.caret(1, 3), "text.insertTab", json!({}), |d| para(d, 1).text == "che\trry");
    let file = seed_docx("Intro\n\n- one\n    - two\n- three\n");
    let at = |d: &Document| d.body.iter().filter_map(|b| b.as_para()).position(|p| p.text == "two").unwrap();
    let level = |d: &Document| para(d, at(d)).props.numbering.map(|n| n.level);
    assert_eq!(level(&file), Some(1), "the file has a second-level item");
    shared_and_converges(&file, |a| a.caret(at(&a.s.doc), 0), "text.backTab", json!({}), |d| level(d) == Some(0));
}

/// Typing inside text another editor replaces, formats or links at the same time: both
/// converge, and the typing is kept.
#[test]
fn typing_inside_text_being_replaced_or_formatted_is_kept() {
    for (id, params) in [
        ("edit.replaceAll", json!({"text": "banana", "with": "kiwi"})),
        ("edit.replaceAll", json!({"text": "banana ", "with": "^p"})),
        ("format.set", json!({"props": {"bold": true}})),
        ("insert.link", json!({"url": "https://example.com/x"})),
        ("review.language", json!({"lang": "pl-PL"})),
    ] {
        let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
        a.select(0, 6, 12);
        let from_a = a.run(id, params);
        assert_eq!(a.refused, 0, "{id}");
        b.caret(0, 9);
        let from_b = b.run("text.insert", json!({"text": "QQ"}));
        exchange(&mut a, &mut b, from_a, from_b);
        assert_converged(&a, &b, id);
        assert!(texts(&a.s.doc).join("|").contains("QQ"), "{id}: the typing is kept: {:?}", texts(&a.s.doc));
    }
}

/// Two editors sort the same paragraphs at once, in opposite orders: they converge, and no
/// paragraph is lost or doubled.
#[test]
fn two_editors_sorting_the_same_range_converge() {
    let (mut a, mut b) = (Peer::join(&fruit(), 1), Peer::join(&fruit(), 2));
    select_paras(&mut a, 1, 3);
    select_paras(&mut b, 1, 3);
    let from_a = a.run("para.sort", json!({}));
    let from_b = b.run("para.sort", json!({"descending": true}));
    exchange(&mut a, &mut b, from_a, from_b);
    assert_converged(&a, &b, "two sorts");
    let mut got = texts(&a.s.doc);
    got.sort();
    let mut want = texts(&fruit());
    want.sort();
    assert_eq!(got, want, "every paragraph once");
}

/// While live, a file without the Hyperlink style can't take it (styles aren't shared): the link
/// gets that style's colour and underline as direct formatting, and is shared, not refused.
#[test]
fn a_link_in_a_file_without_the_hyperlink_style_is_shared_with_its_look() {
    let mut file = fruit();
    std::sync::Arc::make_mut(&mut file.styles).remove("Hyperlink");
    let look = wordcraft_doc::styles::StyleSheet::builtin().get("Hyperlink").unwrap().chr.clone();
    shared_and_converges(
        &file,
        |p| p.select(0, 6, 12),
        "insert.link",
        json!({"url": "https://example.com"}),
        |d| {
            let c = para(d, 0).props_of_char(7).clone();
            c.link.as_deref() == Some("https://example.com")
                && c.style.is_none()
                && c.color == look.color
                && c.underline == look.underline
                && d.styles.get("Hyperlink").is_none()
        },
    );
}

/// A link that took the Hyperlink look as direct formatting (the file lacks the style) loses
/// that look with the link: after Remove Hyperlink the text is plain on both editors.
#[test]
fn removing_a_link_without_the_hyperlink_style_leaves_plain_text() {
    let mut file = fruit();
    std::sync::Arc::make_mut(&mut file.styles).remove("Hyperlink");
    let (mut a, mut b) = (Peer::join(&file, 1), Peer::join(&file, 2));
    a.select(0, 6, 12);
    let out = a.run("insert.link", json!({"url": "https://example.com"}));
    exchange(&mut a, &mut b, out, Vec::new());
    assert!(para(&b.s.doc, 0).props_of_char(7).color.is_some(), "the link has the look");
    a.select(0, 6, 12);
    let out = a.run("insert.removeLink", json!({}));
    assert_eq!(a.refused, 0);
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "link removed");
    for d in [&a.s.doc, &b.s.doc] {
        let c = para(d, 0).props_of_char(7);
        assert!(c.link.is_none() && c.color.is_none() && c.underline.is_none() && c.style.is_none(), "{c:?}");
    }
}

/// A file with a section break on the second of three paragraphs.
fn sectioned() -> Document {
    sectioned_from(&["cherry", "apple", "banana", "Last"])
}

/// `paras` with a section break on the second.
fn sectioned_from(paras: &[&str]) -> Document {
    let mut doc = plain(paras);
    if let Block::Para(p) = std::sync::Arc::make_mut(&mut doc.body[1]) {
        p.section = Some(Box::default());
    }
    doc
}

fn sections(doc: &Document) -> usize {
    doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.section.is_some()).count()
}

/// Sorting a range that holds a section break keeps exactly one break in it, on both editors.
#[test]
fn a_sort_over_a_section_break_keeps_one_break() {
    let (mut a, mut b) = (Peer::join(&sectioned(), 1), Peer::join(&sectioned(), 2));
    select_paras(&mut a, 0, 2);
    let out = a.run("para.sort", json!({}));
    assert_eq!(a.refused, 0, "shared");
    exchange(&mut a, &mut b, out, Vec::new());
    assert_converged(&a, &b, "sort over a section break");
    assert_eq!(texts(&b.s.doc), ["apple", "banana", "cherry", "Last"]);
    assert_eq!(sections(&b.s.doc), 1);
    assert!(para(&b.s.doc, 1).section.is_some(), "the break stays in its place");
}

/// Two editors sorting the same range with a section break at once, in opposite orders: they
/// converge, and the range still holds exactly one break. Four paragraphs with the break on the
/// second, so the two orders put different paragraphs in its place.
#[test]
fn two_sorts_over_a_section_break_keep_one_break() {
    let file = sectioned_from(&["delta", "cherry", "apple", "banana", "Last"]);
    let (mut a, mut b) = (Peer::join(&file, 1), Peer::join(&file, 2));
    select_paras(&mut a, 0, 3);
    select_paras(&mut b, 0, 3);
    let from_a = a.run("para.sort", json!({}));
    let from_b = b.run("para.sort", json!({"descending": true}));
    assert_eq!(a.refused + b.refused, 0, "both shared");
    let carriers =
        |d: &Document| d.body.iter().filter_map(|b| b.as_para()).filter(|p| p.section.is_some()).map(|p| p.text.clone()).collect::<Vec<_>>();
    // Each sort alone gives the break to a different paragraph.
    assert_eq!((carriers(&a.s.doc), carriers(&b.s.doc)), (vec!["banana".to_string()], vec!["cherry".to_string()]));
    exchange(&mut a, &mut b, from_a, from_b);
    assert_converged(&a, &b, "two sorts over a section break");
    assert_eq!(carriers(&a.s.doc).len(), 1, "one break: {:?} in {:?}", carriers(&a.s.doc), texts(&a.s.doc));
    let mut got = texts(&a.s.doc);
    got.sort();
    assert_eq!(got, ["Last", "apple", "banana", "cherry", "delta"], "every paragraph once");
}
