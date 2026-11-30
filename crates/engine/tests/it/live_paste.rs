//! A paste while editing live (CP1 W-3): lists and paragraph styles map onto the document's own
//! definitions, because live editing shares only the body and can't add a definition; a table
//! comes in as one table (owner decisions D3, D4).
use serde_json::{Value, json};
use wordcraft_doc::props::NumRef;
use wordcraft_doc::section::NumFormat;
use wordcraft_doc::{Block, Document, Paragraph, Pos};
use wordcraft_engine::{EditObserver, Selection, Session};

/// Watches the edits, as the live layer does: with it installed the session is editing live.
struct Quiet;

impl EditObserver for Quiet {
    fn edited(&mut self, _: &Document, _: &Document, _: &str) {}
}

/// A session editing `doc` live, its caret at the end of the last paragraph.
fn live(doc: Document) -> Session {
    let mut s = Session::new(doc);
    s.set_observer(Some(Box::new(Quiet)));
    assert!(s.editing_live());
    let last = s.doc.body.len() - 1;
    let end = s.doc.body[last].as_para().map_or(0, |p| p.text.len());
    s.sel = Selection::caret(Pos::body(last, end));
    s
}

/// A document with one list per `kinds` entry (`bullet`, or a numbering kind such as
/// `lowerLetter`), each a one-item list in its own paragraph, plain paragraphs between them, and
/// an empty last paragraph to paste into.
fn with_lists(kinds: &[&str]) -> Document {
    let mut lines = Vec::new();
    for (i, k) in kinds.iter().enumerate() {
        lines.push(format!("Own {k}"));
        lines.push(format!("Gap {i}"));
    }
    lines.push(String::new());
    let mut s = Session::new(Document::from_text(&lines.join("\n")));
    for (i, k) in kinds.iter().enumerate() {
        s.sel = Selection::caret(Pos::body(i * 2, 0));
        match *k {
            "bullet" => s.run("para.bullets", &json!({})),
            k => s.run("para.numbering", &json!({"kind": k})),
        }
        .unwrap();
    }
    s.doc
}

/// The list of the body paragraph `own` (the one made for that kind in [`with_lists`]).
fn own_list(doc: &Document, kind: &str) -> u32 {
    num(para(doc, &format!("Own {kind}"))).expect("a list").num
}

fn paste(s: &mut Session, text: &str, html: &str) -> Value {
    s.run("edit.paste", &json!({"text": text, "html": html, "privateClipboard": false})).unwrap()
}

/// Every paragraph of the body, tables' too, in order.
fn all_paras(doc: &Document) -> Vec<&Paragraph> {
    fn walk<'a>(b: &'a Block, out: &mut Vec<&'a Paragraph>) {
        match b {
            Block::Para(p) => out.push(p),
            Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks).for_each(|b| walk(b, out)),
        }
    }
    let mut out = Vec::new();
    doc.body.iter().for_each(|b| walk(b, &mut out));
    out
}

/// The paragraph whose text is (or ends with) `text`.
fn para<'a>(doc: &'a Document, text: &str) -> &'a Paragraph {
    let all = all_paras(doc);
    all.iter()
        .find(|p| p.text == text)
        .or_else(|| all.iter().find(|p| p.text.ends_with(text)))
        .copied()
        .unwrap_or_else(|| panic!("no paragraph {text:?}: {:?}", all.iter().map(|p| &p.text).collect::<Vec<_>>()))
}

fn num(p: &Paragraph) -> Option<NumRef> {
    p.props.numbering.filter(|n| n.num != 0)
}

/// The number format paragraph `text` shows.
fn format_of(doc: &Document, text: &str) -> NumFormat {
    let n = num(para(doc, text)).unwrap_or_else(|| panic!("{text:?} is no list item"));
    doc.numbering.level(n.num, n.level).unwrap_or_else(|| panic!("{text:?}: list {n:?} isn't the document's")).format
}

/// Nothing outside the body changed: no list or style definition came in.
fn definitions_kept(before: &Document, s: &Session) {
    assert!(before.numbering == s.doc.numbering, "no list definition came in");
    assert!(before.styles == s.doc.styles, "no style definition came in");
}

fn lost(r: &Value) -> bool {
    r.get("lost").is_some_and(|l| l.as_object().is_some_and(|o| o.values().any(|v| v == &json!(true))))
}

/// Word's list paragraphs (`mso-list`, the label inside `mso-list:Ignore`), as Word puts them on
/// the clipboard: a numbered list and a bulleted one.
const WORD_LISTS: &str = "<html><head><style><!--\n\
    @list l0:level1 {mso-level-tab-stop:none; mso-level-number-position:left; text-indent:-.25in;}\n\
    @list l0:level2 {mso-level-number-format:alpha-lower; mso-level-tab-stop:none; text-indent:-.25in;}\n\
    @list l1:level1 {mso-level-number-format:bullet; mso-level-text:\\F0B7; font-family:Symbol;}\n\
    --></style></head><body><!--StartFragment-->\n\
    <p class=MsoListParagraphCxSpFirst style='text-indent:-.25in;mso-list:l0 level1 lfo1'><![if !supportLists]><span style='mso-list:Ignore'>1.<span style='font:7.0pt \"Times New Roman\"'>&nbsp;&nbsp; </span></span><![endif]>Word one</p>\n\
    <p class=MsoListParagraphCxSpMiddle style='margin-left:.5in;text-indent:-.25in;mso-list:l0 level2 lfo1'><![if !supportLists]><span style='mso-list:Ignore'>a.<span>&nbsp; </span></span><![endif]>Word sub</p>\n\
    <p class=MsoListParagraphCxSpLast style='text-indent:-.25in;mso-list:l0 level1 lfo1'><![if !supportLists]><span style='mso-list:Ignore'>2.<span>&nbsp; </span></span><![endif]>Word two</p>\n\
    <p class=MsoListParagraph style='text-indent:-.25in;mso-list:l1 level1 lfo2'><![if !supportLists]><span style='font-family:Symbol;mso-list:Ignore'>·<span>&nbsp; </span></span><![endif]>Word dot</p>\n\
    <!--EndFragment--></body></html>";

/// A Word copy's lists keep their bullets and numbers live, on the document's own lists: the
/// numbered items on its numbered list (a sub item one level down), the bullet on its bulleted
/// list. No definition comes in and nothing is reported lost.
#[test]
fn word_lists_paste_onto_the_documents_lists_live() {
    let doc = with_lists(&["bullet", "numbered"]);
    let mut s = live(doc.clone());
    let r = paste(&mut s, "1.\tWord one\na.\tWord sub\n2.\tWord two\n·\tWord dot", WORD_LISTS);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    let numbered = own_list(&s.doc, "numbered");
    let bullet = own_list(&s.doc, "bullet");
    for (text, list, level) in [("Word one", numbered, 0), ("Word sub", numbered, 1), ("Word two", numbered, 0), ("Word dot", bullet, 0)] {
        assert_eq!(num(para(&s.doc, text)), Some(NumRef { num: list, level }), "{text}");
    }
    assert!(!para(&s.doc, "Word one").text.starts_with('1'), "the label is the list's, not text");
}

/// ONLYOFFICE's real lists (`ul`/`ol`, `list-style-type` on each item, the nested list inside
/// the item).
#[test]
fn onlyoffice_lists_paste_onto_the_documents_lists_live() {
    let doc = with_lists(&["bullet", "numbered"]);
    let mut s = live(doc.clone());
    let html = "<ul style=\"padding-left:35pt\"><li style=\"list-style-type: disc\"><p><span style=\"font-family:'Liberation Serif';font-size:12pt\">Office dot</span></p>\
        <ul style=\"padding-left:35pt\"><li style=\"list-style-type: circle\"><p><span>Office ring</span></p></li></ul></li></ul>\
        <ol style=\"padding-left:35pt\"><li style=\"list-style-type: decimal\"><p><span>Office first</span></p></li><li style=\"list-style-type: decimal\"><p><span>Office second</span></p></li></ol>";
    let r = paste(&mut s, "Office dot\nOffice ring\nOffice first\nOffice second", html);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    let (numbered, bullet) = (own_list(&s.doc, "numbered"), own_list(&s.doc, "bullet"));
    assert_eq!(num(para(&s.doc, "Office dot")), Some(NumRef { num: bullet, level: 0 }));
    assert_eq!(num(para(&s.doc, "Office ring")), Some(NumRef { num: bullet, level: 1 }));
    assert_eq!(num(para(&s.doc, "Office first")), Some(NumRef { num: numbered, level: 0 }));
    assert_eq!(num(para(&s.doc, "Office second")), Some(NumRef { num: numbered, level: 0 }));
}

/// Google Docs: each item states its level (`aria-level`) and kind (`list-style-type`).
#[test]
fn google_docs_list_levels_paste_live() {
    let doc = with_lists(&["bullet", "numbered"]);
    let mut s = live(doc.clone());
    let html = "<meta charset=\"utf-8\"><b style=\"font-weight:normal;\" id=\"docs-internal-guid-1\"><ul style=\"margin-top:0\">\
        <li dir=\"ltr\" aria-level=\"1\" style=\"list-style-type:disc;font-size:11pt\"><p dir=\"ltr\"><span>Docs top</span></p></li>\
        <ul><li dir=\"ltr\" aria-level=\"2\" style=\"list-style-type:circle;font-size:11pt\"><p dir=\"ltr\"><span>Docs nested</span></p></li></ul></ul>\
        <ol><li dir=\"ltr\" aria-level=\"1\" style=\"list-style-type:decimal\"><p dir=\"ltr\"><span>Docs step</span></p></li></ol></b>";
    let r = paste(&mut s, "Docs top\nDocs nested\nDocs step", html);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    let (numbered, bullet) = (own_list(&s.doc, "numbered"), own_list(&s.doc, "bullet"));
    assert_eq!(num(para(&s.doc, "Docs top")), Some(NumRef { num: bullet, level: 0 }));
    assert_eq!(num(para(&s.doc, "Docs nested")), Some(NumRef { num: bullet, level: 1 }));
    assert_eq!(num(para(&s.doc, "Docs step")), Some(NumRef { num: numbered, level: 0 }));
}

/// WordCraft's own copy in another window (another tab, another document) reaches this one as
/// its HTML: the copy's HTML carries its lists, and they land on this document's lists.
#[test]
fn wordcraft_lists_from_another_window_paste_live() {
    let mut other = Session::new(Document::from_text("Craft dot\nCraft step\nCraft sub\nAfter"));
    other.sel = Selection::caret(Pos::body(0, 0));
    other.run("para.bullets", &json!({})).unwrap();
    other.sel = Selection { anchor: Pos::body(1, 0), focus: Pos::body(2, 3) };
    other.run("para.numbering", &json!({})).unwrap();
    other.sel = Selection::caret(Pos::body(2, 0));
    other.run("para.listLevel", &json!({"level": 1})).unwrap();
    // Up to the next paragraph, so the last item's mark (its list) is copied too.
    other.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(3, 0) };
    assert!(num(para(&other.doc, "Craft sub")).is_some_and(|n| n.level == 1), "a second-level item");
    let copy = other.run("edit.copy", &json!({})).unwrap();
    let html = copy["html"].as_str().expect("the copy's HTML").to_string();
    assert!(html.contains("<ul>") && html.contains("<ol>"), "the copy's HTML has its lists: {html}");

    let doc = with_lists(&["bullet", "numbered"]);
    let mut s = live(doc.clone());
    let r = paste(&mut s, copy["text"].as_str().unwrap(), &html);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    let (numbered, bullet) = (own_list(&s.doc, "numbered"), own_list(&s.doc, "bullet"));
    assert_eq!(num(para(&s.doc, "Craft dot")), Some(NumRef { num: bullet, level: 0 }));
    assert_eq!(num(para(&s.doc, "Craft step")), Some(NumRef { num: numbered, level: 0 }));
    assert_eq!(num(para(&s.doc, "Craft sub")), Some(NumRef { num: numbered, level: 1 }));
}

/// Word's number formats (`a)`, `i.`) pick the document's list that shows them, when it has one
/// (CP1 W-6 remainder): a lower-letter list onto its lower-letter list, a roman one onto its
/// roman list.
#[test]
fn a_word_number_format_picks_the_list_that_shows_it() {
    let doc = with_lists(&["numbered", "lowerLetter", "lowerRoman"]);
    let mut s = live(doc.clone());
    let html = "<style>@list l0:level1 {mso-level-number-format:alpha-lower; mso-level-text:\"%1\\)\";}\n\
        @list l1:level1 {mso-level-number-format:roman-lower; mso-level-text:\"%1\\.\";}</style>\
        <p style='mso-list:l0 level1 lfo1'><![if !supportLists]><span style='mso-list:Ignore'>a)</span><![endif]>Letter item</p>\
        <p>between</p>\
        <p style='mso-list:l1 level1 lfo2'><![if !supportLists]><span style='mso-list:Ignore'>i.</span><![endif]>Roman item</p>";
    let r = paste(&mut s, "a)\tLetter item\nbetween\ni.\tRoman item", html);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    assert_eq!(format_of(&s.doc, "Letter item"), NumFormat::LowerLetter);
    assert_eq!(num(para(&s.doc, "Letter item")).map(|n| n.num), Some(own_list(&s.doc, "lowerLetter")));
    assert_eq!(format_of(&s.doc, "Roman item"), NumFormat::LowerRoman);
    assert_eq!(num(para(&s.doc, "Roman item")).map(|n| n.num), Some(own_list(&s.doc, "lowerRoman")));
    // Not live, the paste brings its own list, in Word's format.
    let mut solo = Session::new(Document::from_text(""));
    solo.run("edit.paste", &json!({"text": "a)\tLetter item", "html": html, "privateClipboard": false})).unwrap();
    assert_eq!(format_of(&solo.doc, "Letter item"), NumFormat::LowerLetter);
    let n = num(para(&solo.doc, "Letter item")).unwrap();
    assert_eq!(solo.doc.numbering.level(n.num, 0).map(|l| l.text.as_str()), Some("%1)"));
}

/// A list the document has nothing like lands on the document's first list of its kind:
/// upper-roman numbers on its (decimal) numbered list.
#[test]
fn with_no_matching_list_the_first_of_its_kind_is_used() {
    let doc = with_lists(&["bullet", "numbered", "bullet"]);
    let mut s = live(doc.clone());
    let html = "<ol style=\"list-style-type:upper-roman\"><li>Big one</li><li>Big two</li></ol>";
    let r = paste(&mut s, "Big one\nBig two", html);
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    assert_eq!(num(para(&s.doc, "Big one")), Some(NumRef { num: own_list(&s.doc, "numbered"), level: 0 }));
    assert_eq!(format_of(&s.doc, "Big two"), NumFormat::Decimal);
}

/// A document with no list of that kind can't get one while live: the labels come in as text,
/// at the list's indents, and the notice says some formatting was left out.
#[test]
fn with_no_list_of_its_kind_the_labels_stay_as_text() {
    let doc = Document::from_text("Hello\n");
    let mut s = live(doc.clone());
    let html = "<ul><li>Dot one</li><li>Dot two</li></ul><ol><li>Step one</li><li>Step two</li></ol>";
    let r = paste(&mut s, "Dot one\nDot two\nStep one\nStep two", html);
    assert!(lost(&r) && r["lost"]["formatting"] == json!(true), "the notice says formatting: {r}");
    definitions_kept(&doc, &s);
    for (text, label) in [("Dot one", "•\t"), ("Dot two", "•\t"), ("Step one", "1.\t"), ("Step two", "2.\t")] {
        let p = para(&s.doc, text);
        assert_eq!(p.text, format!("{label}{text}"), "the label shows as text");
        assert_eq!(num(p), None);
        assert!(
            p.props.indent_left.is_some_and(|i| i > 0.0) && p.props.indent_first.is_some_and(|f| f < 0.0),
            "at the list's indents: {:?}",
            p.props
        );
    }
}

/// A paragraph style is matched by name, whatever its id: a document whose Heading 1 is called
/// `Kop1` (a Dutch Word file) gets `Kop1` for a pasted `<h1>`.
#[test]
fn pasted_paragraph_styles_map_by_name_live() {
    let mut doc = Document::from_text("Hello\n");
    let styles = std::sync::Arc::make_mut(&mut doc.styles);
    let mut h1 = styles.get("Heading1").expect("Heading 1").clone();
    styles.remove("Heading1");
    h1.id = "Kop1".into();
    h1.name = "heading 1".into();
    styles.upsert(h1);
    let mut s = live(doc.clone());
    let r = paste(&mut s, "Title", "<h1>Title</h1><p>Body</p>");
    assert!(!lost(&r), "nothing lost: {r}");
    definitions_kept(&doc, &s);
    assert_eq!(para(&s.doc, "Title").props.style.as_deref(), Some("Kop1"));
}

/// A style the document has nothing by that name for comes in as Normal with the style's
/// formatting applied directly, so it looks the same.
#[test]
fn a_style_the_document_lacks_pastes_as_its_formatting() {
    let mut doc = Document::from_text("Hello\n");
    std::sync::Arc::make_mut(&mut doc.styles).remove("Heading1");
    let source = wordcraft_doc::styles::StyleSheet::builtin();
    let (heading, heading_chr) = source.para_style_props("Heading1");
    let mut s = live(doc.clone());
    let r = paste(&mut s, "Title", "<h1>Title</h1><p>Body</p>");
    definitions_kept(&doc, &s);
    let p = para(&s.doc, "Title");
    assert!(p.props.style.is_none(), "Normal: {:?}", p.props.style);
    assert_eq!(p.props.space_before, heading.space_before, "the style's spacing");
    assert_eq!(p.props.outline_level, heading.outline_level, "and outline level");
    let run = &p.runs[0].props;
    assert_eq!(run.size, heading_chr.size, "the style's size");
    assert_eq!(run.color, heading_chr.color, "and colour");
    assert!(!lost(&r), "it looks the same, so nothing is reported lost: {r}");
}

/// A table pastes as one table (owner D3: last writer wins on the whole table), not as text; a
/// picture in a cell comes in as its text, so nothing outside the body changes.
#[test]
fn a_table_pastes_as_one_table_live() {
    let doc = Document::from_text("Hello\n");
    let mut s = live(doc.clone());
    let pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let html = format!(
        "<table><tr><td><b>a</b></td><td>b<img src=\"data:image/png;base64,{pixel}\"></td></tr><tr><td><ul><li>c</li></ul></td><td>d</td></tr></table>"
    );
    let r = paste(&mut s, "a\tb\nc\td", &html);
    definitions_kept(&doc, &s);
    assert_eq!(s.doc.media.len(), doc.media.len(), "no picture data came in");
    let tables: Vec<_> = s.doc.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(tables.len(), 1, "one table");
    assert_eq!(tables[0].rows.len(), 2);
    assert!(all_paras(&s.doc).iter().all(|p| p.objects.is_empty()), "no picture in a cell");
    assert_eq!(r["lost"]["pictures"], json!(true), "the notice names the picture: {r}");
    assert_ne!(r["lost"]["tables"], json!(true), "but not the table: {r}");
    assert!(para(&s.doc, "a").runs.iter().any(|r| r.props.bold == Some(true)), "cells keep their formatting");
    assert!(texts_of(&s.doc).iter().all(|t| !t.contains('\t')), "no tab-separated rows: {:?}", texts_of(&s.doc));
    // One Undo takes it all back.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc.same_content(&doc), "{:?}", texts_of(&s.doc));
}

fn texts_of(doc: &Document) -> Vec<String> {
    doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect()
}
