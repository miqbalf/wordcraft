//! Pasting formatted copies from other programs (CP-W12): the HTML and RTF that ONLYOFFICE,
//! Word, Google Docs and LibreOffice put on the clipboard keep their character formatting, the
//! paste options change a paste afterwards, and each paste is one undo step.
//!
//! Fixtures: the clipboard samples below were written by hand for these tests (our own work).
//! Each follows the public shape of that program's clipboard HTML or RTF: ONLYOFFICE's inline
//! styled spans, Word's `MsoNormal` paragraphs with a class sheet and `mso-` properties, Google
//! Docs' `docs-internal-guid` wrapper with per-span CSS and numeric weights, LibreOffice's
//! `<font>` nesting under a `<style>` sheet, and Word/LibreOffice RTF with a font and colour
//! table and a HYPERLINK field. Each holds "Styled" (bold, italic, underlined, 14 pt, red,
//! Courier New), " plain " (no emphasis) and "link" (a hyperlink to https://example.org).

use serde_json::json;
use wordcraft_doc::props::Underline;
use wordcraft_doc::{CharProps, Pos, StoryRef};

use crate::Session;

fn s() -> Session {
    Session::new(wordcraft_doc::Document::new())
}

fn run(s: &mut Session, id: &str, v: serde_json::Value) -> serde_json::Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn text(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body)
}

/// The formatting of the first character of `word` in the body.
fn props_of(s: &Session, word: &str) -> CharProps {
    for (i, b) in s.doc.body.iter().enumerate() {
        if let Some(p) = b.as_para()
            && let Some(off) = p.text.find(word)
        {
            let pos = Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(i), off };
            return s.doc.para_at(&pos).map(|p| p.props_of_char(off).clone()).unwrap_or_default();
        }
    }
    panic!("{word:?} isn't in {:?}", text(s));
}

const ONLYOFFICE: &str = r##"<meta charset="utf-8"><div style="font-family:'Calibri';font-size:11pt"><p style="margin-top:0pt;margin-bottom:0pt;text-align:left"><span style="font-family:'Courier New';font-size:14pt;color:#ff0000;font-weight:bold;font-style:italic;text-decoration:underline">Styled</span><span style="font-family:'Calibri';font-size:11pt;color:#000000"> plain </span><a href="https://example.org"><span style="font-family:'Calibri';font-size:11pt;color:#0563c1;text-decoration:underline">link</span></a></p></div>"##;

const WORD: &str = r##"<html xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w="urn:schemas-microsoft-com:office:word" xmlns="http://www.w3.org/TR/REC-html40"><head><meta http-equiv=Content-Type content="text/html; charset=utf-8"><style><!--
p.MsoNormal, li.MsoNormal {margin:0cm; font-size:11.0pt; font-family:"Calibri",sans-serif;}
a:link {color:#0563C1; text-decoration:underline;}
--></style></head><body lang=EN-US link="#0563C1"><!--StartFragment--><p class=MsoNormal><b><i><u><span style='font-size:14.0pt;font-family:"Courier New";mso-bidi-font-family:"Courier New";color:red'>Styled</span></u></i></b><span lang=EN-US style='mso-ansi-language:EN-US'> plain </span><a href="https://example.org"><span style='mso-bidi-font-family:Calibri'>link</span></a><o:p></o:p></p><!--EndFragment--></body></html>"##;

const GOOGLE_DOCS: &str = r##"<meta charset="utf-8"><b style="font-weight:normal;" id="docs-internal-guid-1a2b3c4d-7fff-1234-5678-9abcdef01234"><p dir="ltr" style="line-height:1.38;margin-top:0pt;margin-bottom:0pt;"><span style="font-size:14pt;font-family:'Courier New',monospace;color:#ff0000;background-color:transparent;font-weight:700;font-style:italic;font-variant:normal;text-decoration:underline;-webkit-text-decoration-skip:none;text-decoration-skip-ink:none;vertical-align:baseline;white-space:pre;white-space:pre-wrap;">Styled</span><span style="font-size:11pt;font-family:Arial,sans-serif;color:#000000;background-color:transparent;font-weight:400;font-style:normal;font-variant:normal;text-decoration:none;vertical-align:baseline;white-space:pre;white-space:pre-wrap;"> plain </span><a href="https://example.org" style="text-decoration:none;"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#1155cc;background-color:transparent;font-weight:400;font-style:normal;font-variant:normal;text-decoration:underline;-webkit-text-decoration-skip:none;text-decoration-skip-ink:none;vertical-align:baseline;white-space:pre;white-space:pre-wrap;">link</span></a></p></b>"##;

const LIBREOFFICE: &str = r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.0 Transitional//EN"><html><head><meta http-equiv="content-type" content="text/html; charset=utf-8"/><title></title><style type="text/css">p { line-height: 115%; margin-bottom: 0.25cm; background: transparent }a:link { color: #000080; so-language: zxx; text-decoration: underline }</style></head><body lang="en-US" link="#000080" vlink="#800000" dir="ltr"><p style="line-height: 100%; margin-bottom: 0cm"><font color="#ff0000"><font face="Courier New, monospace"><font size="4" style="font-size: 14pt"><i><u><b>Styled</b></u></i></font></font></font><font face="Liberation Serif, serif"> plain </font><a href="https://example.org/">link</a></p></body></html>"##;

const RTF: &str = r##"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\froman Times New Roman;}{\f1\fmodern Courier New;}}{\colortbl;\red255\green0\blue0;\red5\green99\blue193;}\pard\plain{\f1\fs28\cf1\b\i\ul Styled}{\f0\fs22  plain }{\field{\*\fldinst{ HYPERLINK "https://example.org" }}{\fldrslt{\cf2\ul link}}}\par}"##;

/// Bold, italic and underline set, as a paste must keep them.
fn emphasised(c: &CharProps) -> bool {
    c.bold == Some(true) && c.italic == Some(true) && c.underline.is_some_and(|u| u != Underline::None)
}

/// Each program's HTML (and RTF) keeps the run formatting: bold, italic, underline, font, size,
/// colour and the link; the plain words stay plain.
#[test]
fn pasting_other_programs_copies_keeps_their_character_formatting() {
    let sources = [
        ("ONLYOFFICE", json!({"html": ONLYOFFICE})),
        ("Word", json!({"html": WORD})),
        ("Google Docs", json!({"html": GOOGLE_DOCS})),
        ("LibreOffice", json!({"html": LIBREOFFICE})),
        ("RTF", json!({"rtf": RTF})),
    ];
    for (name, clip) in sources {
        let mut s = s();
        let mut params = clip;
        params["text"] = json!("Styled plain link");
        run(&mut s, "edit.paste", params);
        assert!(text(&s).contains("Styled plain link"), "{name}: {:?}", text(&s));
        let styled = props_of(&s, "Styled");
        assert!(emphasised(&styled), "{name}: Styled is bold, italic and underlined: {styled:?}");
        assert!(styled.font.as_deref().is_some_and(|f| f.contains("Courier")), "{name}: its font: {styled:?}");
        assert!(styled.size.is_some_and(|z| (z - 14.0).abs() < 0.6), "{name}: its size: {styled:?}");
        assert!(styled.color.is_some(), "{name}: its colour: {styled:?}");
        let plain = props_of(&s, "plain");
        assert!(plain.bold != Some(true) && plain.italic != Some(true), "{name}: plain stays plain: {plain:?}");
        let link = props_of(&s, "link");
        assert!(link.link.as_deref().is_some_and(|l| l.contains("example.org")), "{name}: the link: {link:?}");
    }
}

/// The paste options paste the same copy again over what it pasted: as text only, merged into
/// the destination, and back with its own formatting. Each choice is one undo step.
#[test]
fn paste_options_change_how_the_last_paste_was_made() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Before: "}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "edit.paste", json!({"text": "Styled plain link", "html": ONLYOFFICE}));
    let last = crate::cmd::paste::last_paste(&s).map(|l| l.how);
    assert_eq!(last, Some(crate::cmd::paste::PasteHow::Keep), "a paste with formatting offers its options");
    run(&mut s, "edit.pasteOptions", json!({"as": "text"}));
    assert_eq!(text(&s), "Before: Styled plain link", "the same text, once");
    assert!(!emphasised(&props_of(&s, "Styled")) && props_of(&s, "Styled").color.is_none(), "text only: no formatting");
    run(&mut s, "edit.pasteOptions", json!({"as": "merge"}));
    let merged = props_of(&s, "Styled");
    assert!(emphasised(&merged), "merge keeps the emphasis: {merged:?}");
    assert!(merged.color.is_none() && merged.font.is_none(), "but takes the destination's font and colour: {merged:?}");
    run(&mut s, "edit.pasteOptions", json!({"as": "keep"}));
    assert_eq!(text(&s), "Before: Styled plain link");
    assert!(props_of(&s, "Styled").color.is_some(), "its own formatting again");
    // One undo step each: back to merged, then the paste itself goes in one more.
    run(&mut s, "edit.undo", json!({}));
    assert!(props_of(&s, "Styled").color.is_none(), "undo takes back the last choice only");
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "Before: ", "and each paste is one step");
}

/// The options go with the next edit (or an undo): they no longer describe the document.
#[test]
fn paste_options_end_with_the_next_edit() {
    let mut s = s();
    run(&mut s, "edit.paste", json!({"text": "Styled plain link", "html": GOOGLE_DOCS}));
    assert!(crate::cmd::paste::last_paste(&s).is_some());
    run(&mut s, "text.insert", json!({"text": "!"}));
    assert!(crate::cmd::paste::last_paste(&s).is_none());
    assert!(s.run("edit.pasteOptions", &json!({"as": "text"})).is_err(), "refused once the document changed");
    let mut s = self::s();
    run(&mut s, "edit.paste", json!({"text": "Styled plain link", "html": WORD}));
    run(&mut s, "edit.undo", json!({}));
    assert!(crate::cmd::paste::last_paste(&s).is_none(), "nor after an undo");
    // Plain text has no formatting to choose about.
    run(&mut s, "edit.paste", json!({"text": "just text"}));
    assert!(crate::cmd::paste::last_paste(&s).is_none());
}

/// Every paste, whatever it brought, is one undo step.
#[test]
fn each_paste_is_one_undo_step() {
    for (id, clip) in [
        ("edit.paste", json!({"text": "Styled plain link", "html": LIBREOFFICE})),
        ("edit.paste", json!({"text": "a\nb\nc"})),
        ("edit.pasteMerge", json!({"text": "Styled plain link", "rtf": RTF})),
        ("edit.pasteText", json!({"text": "x\ny"})),
    ] {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": "Start"}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, id, clip.clone());
        assert_ne!(text(&s), "Start", "{id} {clip}");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(text(&s), "Start", "{id} {clip}: one undo takes the whole paste back");
    }
}

/// A copy's HTML carries pictures other programs can't show (a BMP here) as PNG.
#[test]
fn copied_html_carries_pictures_as_png() {
    let mut bmp = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 10, 10, 255])))
        .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
        .unwrap();
    let html = format!("<p>x<img src=\"data:image/bmp;base64,{}\" width=\"3\"></p>", crate::cmd::insert::base64_encode(&bmp));
    let out = crate::cmd::edit::html_pictures_as_png(html);
    assert!(out.contains("src=\"data:image/png;base64,") && !out.contains("image/bmp"), "{}", &out[..out.len().min(120)]);
    // PNG and JPEG stay as they are; a broken picture is left alone.
    let kept = "<img src=\"data:image/png;base64,iVBORw0KGgo=\"><img src=\"data:image/x-emf;base64,!!!\">".to_string();
    assert_eq!(crate::cmd::edit::html_pictures_as_png(kept.clone()), kept);
}

/// Windows' HTML clipboard format marks the copied part (`StartFragment`); Word's class rules
/// are in the head before it, and still apply to what is pasted.
#[test]
fn a_windows_clipboard_fragment_keeps_the_class_rules_of_its_head() {
    let html = r#"<html><head><style><!-- p.MsoNormal {font-size:11pt;} span.Loud {font-size:20.0pt; color:#C00000;} --></style></head><body><!--StartFragment--><p class=MsoNormal><span class=Loud>Loud</span> quiet</p><!--EndFragment--></body></html>"#;
    let header_len = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n".len();
    let start = header_len + html.find("<p ").unwrap_or(0);
    let end = header_len + html.find("<!--EndFragment").unwrap_or(html.len());
    let payload = format!(
        "Version:0.9\r\nStartHTML:{header_len:010}\r\nEndHTML:{:010}\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\n{html}",
        header_len + html.len()
    );
    let mut s = s();
    run(&mut s, "edit.paste", json!({"text": "Loud quiet", "html": payload}));
    assert_eq!(text(&s).trim(), "Loud quiet", "only the fragment");
    let loud = props_of(&s, "Loud");
    let quiet = props_of(&s, "quiet");
    assert!(loud.size > quiet.size && loud.color.is_some(), "the head's rule applies: {loud:?} {quiet:?}");
}

/// In an empty document there is no text before the paste to take formatting from: Keep Text
/// Only still drops the pasted formatting (deleting the paste leaves its own at the caret).
#[test]
fn keep_text_only_in_an_empty_document_drops_the_formatting() {
    let mut s = s();
    run(&mut s, "edit.paste", json!({"text": "Styled plain link", "html": GOOGLE_DOCS}));
    run(&mut s, "edit.pasteOptions", json!({"as": "text"}));
    assert_eq!(text(&s).trim(), "Styled plain link");
    let styled = props_of(&s, "Styled");
    assert!(!emphasised(&styled) && styled.color.is_none() && styled.font.is_none(), "{styled:?}");
    run(&mut s, "edit.pasteOptions", json!({"as": "merge"}));
    let merged = props_of(&s, "Styled");
    assert!(emphasised(&merged) && merged.color.is_none(), "{merged:?}");
}
