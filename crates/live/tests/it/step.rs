//! Exclusive steps, WordCraft's side (W1): the generic before/after difference of a step, the
//! `extras` values, the rebuild with them, the command classes and Undo of a step.
//!
//! The `extras` root is the replica's own (collab-craft R1); the "relay" is the test handing one
//! peer's updates to another. The step lock is craft-live's, tested in `pump/steps.rs`.
use std::sync::Arc;

use craft_collab::BlockChange;
use craft_collab::LiveDoc;
use serde_json::{Value, json};
use wordcraft_doc::{Document, Path, Pos, StoryRef};
use wordcraft_engine::io::{open_bytes, save_bytes};
use wordcraft_engine::{Selection, Session};
use wordcraft_live::extras::{self, ExtrasError, NoBlobs, Opts};
use wordcraft_live::step::{StepRecord, apply_extras, document_with_extras, write_step};
use wordcraft_live::{Class, LiveMap, assign_seed_pids, class_of, seed_blocks, share_pids};

use super::{Edits, Watch};

/// Every WordCraft command that was off in live mode before steps (the live-mode audit of
/// 2026-12-04, Appendix A, generated from the registry at `12608e72`).
const APPENDIX_A: &[&str] = &[
    "table.altText",
    "table.autofit",
    "table.borderPainter",
    "table.borders",
    "table.cellAlign",
    "table.cellMargins",
    "table.columnWidth",
    "table.deleteCells",
    "table.deleteColumn",
    "table.deleteRow",
    "table.deleteStyle",
    "table.deleteTable",
    "table.distributeColumns",
    "table.distributeRows",
    "table.draw",
    "table.eraser",
    "table.fitColumn",
    "table.formula",
    "table.fromText",
    "table.insertAt",
    "table.insertColumnLeft",
    "table.insertColumnRight",
    "table.insertRowAbove",
    "table.insertRowBelow",
    "table.look",
    "table.merge",
    "table.modifyStyle",
    "table.moveDrag",
    "table.newStyle",
    "table.properties",
    "table.quick",
    "table.repeatHeader",
    "table.resizeDrag",
    "table.rowHeight",
    "table.rtl",
    "table.shading",
    "table.sort",
    "table.split",
    "table.splitTable",
    "table.style",
    "table.textDirection",
    "table.toText",
    "insert.autoText",
    "insert.blankPage",
    "insert.bookmark",
    "insert.canvas",
    "insert.chart",
    "insert.coverPage",
    "insert.createFooter",
    "insert.createHeader",
    "insert.crossReference",
    "insert.dateField",
    "insert.dateTime",
    "insert.deleteBookmark",
    "insert.docProperty",
    "insert.dropCap",
    "insert.equation",
    "insert.field",
    "insert.footer",
    "insert.header",
    "insert.horizontalLine",
    "insert.icon",
    "insert.link",
    "insert.object",
    "insert.pageBreak",
    "insert.pageField",
    "insert.pageNumber",
    "insert.quickParts",
    "insert.removeEmptyHeaders",
    "insert.removeFooter",
    "insert.removeHeader",
    "insert.removeLink",
    "insert.shape",
    "insert.signatureLine",
    "insert.smartArt",
    "insert.spreadsheet",
    "insert.symbol",
    "insert.table",
    "insert.textBox",
    "insert.textFromFile",
    "insert.timeField",
    "insert.wordArt",
    "para.asianTypography",
    "para.blankBetween",
    "para.bullets",
    "para.convertBreaks",
    "para.defineBullet",
    "para.defineNumber",
    "para.demote",
    "para.heading1",
    "para.heading2",
    "para.heading3",
    "para.indentToSpaces",
    "para.listLevel",
    "para.multilevel",
    "para.numbering",
    "para.promote",
    "para.removeBlank",
    "para.removeExtraSpaces",
    "para.removeLineBreaks",
    "para.restartNumbering",
    "para.separateParagraphs",
    "para.set",
    "para.setNumberingValue",
    "para.sort",
    "para.spacesToIndent",
    "para.tabs",
    "para.trimLeadingSpaces",
    "references.addText",
    "references.bibliography",
    "references.caption",
    "references.citation",
    "references.citationStyle",
    "references.convertNotes",
    "references.endnote",
    "references.footnote",
    "references.index",
    "references.markCitation",
    "references.markEntry",
    "references.noteOptions",
    "references.removeToc",
    "references.sources",
    "references.tableOfAuthorities",
    "references.tableOfFigures",
    "references.toc",
    "references.updateAuthorities",
    "references.updateFields",
    "references.updateFigures",
    "references.updateIndex",
    "references.updateToc",
    "layout.break",
    "layout.columns",
    "layout.differentFirstPage",
    "layout.differentOddEven",
    "layout.documentGrid",
    "layout.fitOnePage",
    "layout.hyphenation",
    "layout.lineNumbers",
    "layout.linkToPrevious",
    "layout.margins",
    "layout.orientation",
    "layout.pageNumberFormat",
    "layout.pageSetup",
    "layout.sectionRtl",
    "layout.size",
    "layout.textDirection",
    "layout.verticalAlign",
    "mailings.addressBlock",
    "mailings.envelopes",
    "mailings.findRecipient",
    "mailings.finish",
    "mailings.first",
    "mailings.goToRecord",
    "mailings.greetingLine",
    "mailings.insertField",
    "mailings.labels",
    "mailings.last",
    "mailings.next",
    "mailings.preview",
    "mailings.previous",
    "mailings.printDocuments",
    "mailings.rules",
    "picture.altText",
    "picture.border",
    "picture.change",
    "picture.color",
    "picture.compress",
    "picture.corrections",
    "picture.crop",
    "picture.effects",
    "picture.iconColor",
    "picture.removeBackground",
    "picture.reset",
    "picture.size",
    "picture.style",
    "picture.transparency",
    "arrange.align",
    "arrange.bounds",
    "arrange.bringForward",
    "arrange.copyTo",
    "arrange.group",
    "arrange.moveWithText",
    "arrange.nudge",
    "arrange.position",
    "arrange.rotate",
    "arrange.rotation",
    "arrange.sendBackward",
    "arrange.ungroup",
    "arrange.wrap",
    "arrange.wrapText",
    "review.accept",
    "review.acceptAll",
    "review.combine",
    "review.compare",
    "review.deleteComment",
    "review.editComment",
    "review.language",
    "review.newComment",
    "review.reject",
    "review.rejectAll",
    "review.reply",
    "review.resolveComment",
    "review.restrict",
    "review.trackChanges",
    "equation.backspace",
    "equation.convert",
    "equation.delete",
    "equation.deleteSurrounding",
    "equation.display",
    "equation.enter",
    "equation.insertStructure",
    "equation.insertSymbol",
    "equation.justify",
    "equation.number",
    "equation.set",
    "equation.structure",
    "equation.type",
    "design.effects",
    "design.pageBorders",
    "design.pageColor",
    "design.paragraphSpacing",
    "design.scaleFontSizes",
    "design.styleSet",
    "design.theme",
    "design.themeColors",
    "design.themeFonts",
    "design.watermark",
    "shape.alignText",
    "shape.breakLink",
    "shape.change",
    "shape.connect",
    "shape.effects",
    "shape.fill",
    "shape.link",
    "shape.outline",
    "shape.textDirection",
    "format.border",
    "format.charStyle",
    "format.emphasisMark",
    "format.enclose",
    "format.growFont1",
    "format.phonetic",
    "format.set",
    "format.shrinkFont1",
    "format.textEffects",
    "styles.addToGallery",
    "styles.copyFrom",
    "styles.create",
    "styles.delete",
    "styles.inspectorClear",
    "styles.modify",
    "styles.rename",
    "styles.setVisibility",
    "styles.updateToMatch",
    "smartArt.addShape",
    "smartArt.colors",
    "smartArt.demote",
    "smartArt.itemColor",
    "smartArt.items",
    "smartArt.layout",
    "smartArt.promote",
    "smartArt.reset",
    "outline.demote",
    "outline.demoteToBody",
    "outline.level",
    "outline.moveDown",
    "outline.moveUp",
    "outline.promote",
    "outline.promoteToHeading1",
    "draw.convertInk",
    "draw.erase",
    "draw.lassoColor",
    "draw.lassoDelete",
    "draw.lassoMove",
    "draw.stroke",
    "edit.insertSpike",
    "edit.pasteAllClipboard",
    "edit.pasteClipboardItem",
    "edit.replace",
    "edit.replaceAll",
    "edit.spike",
    "chart.dataLabels",
    "chart.editData",
    "chart.legend",
    "chart.title",
    "chart.type",
    "fields.lock",
    "fields.setCode",
    "fields.toggleCode",
    "fields.unlink",
    "fields.unlock",
    "canvas.expand",
    "canvas.fit",
    "canvas.member",
    "canvas.scale",
    "file.inspect",
    "file.privacyOptions",
    "file.properties",
    "file.protect",
    "text.backTab",
    "text.insertTab",
    "text.toggleUnicode",
    "text.typeCode",
    "wordArt.style",
    "wordArt.textFill",
    "wordArt.textOutline",
    "wordArt.transform",
    "list.define",
    "list.multilevelPreset",
    "document.setText",
    "object.altText",
    "hf.position",
];

/// A one-pixel PNG.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// The file every peer opens: the sample handbook (headings, lists, a table, a footer with page
/// numbers) with a table of contents, a picture, a comment, a footnote, a bookmark, a style of
/// its own, a tracked change, and a shape, chart, diagram, equation, drawing canvas, decorative
/// text and text box each in a paragraph of its own; saved as `.docx` and opened again.
fn fixture() -> Document {
    let mut s = Session::new(wordcraft_engine::sample::sample_document());
    let caret = |s: &mut Session, p: usize, at: usize| s.sel = Selection { anchor: Pos::body(p, at), focus: Pos::body(p, at) };
    let run = |s: &mut Session, id: &str, p: Value| {
        s.run(id, &p).unwrap_or_else(|e| panic!("fixture: {id}: {e}"));
    };
    caret(&mut s, 0, 0);
    run(&mut s, "references.toc", json!({}));
    let para = first_para_with(&s.doc, "obvious reason").unwrap();
    caret(&mut s, para, 0);
    run(&mut s, "insert.picture", json!({"data": PIXEL}));
    let para = first_para_with(&s.doc, "obvious reason").unwrap();
    let at = s.doc.body[para].as_para().unwrap().text.find("obvious").unwrap();
    s.sel = Selection { anchor: Pos::body(para, at), focus: Pos::body(para, at + 7) };
    run(&mut s, "review.newComment", json!({"text": "Check this"}));
    run(&mut s, "insert.bookmark", json!({"name": "mark"}));
    let para = first_para_with(&s.doc, "Every Thursday").unwrap();
    caret(&mut s, para, 5);
    run(&mut s, "references.footnote", json!({"text": "A note"}));
    run(&mut s, "styles.create", json!({"name": "Custom"}));
    let objects: [(&str, Value); 7] = [
        ("insert.shape", json!({"kind": "rectangle"})),
        ("insert.chart", json!({"type": "column"})),
        ("insert.smartArt", json!({"layout": "process"})),
        ("insert.equation", json!({"linear": "a^2+b^2=c^2", "edit": false})),
        ("insert.canvas", json!({})),
        ("insert.wordArt", json!({"text": "Art"})),
        ("insert.textBox", json!({"text": "Boxed"})),
    ];
    for (id, params) in objects {
        let last = s.doc.body.len() - 1;
        let end = s.doc.body[last].as_para().map_or(0, |p| p.text.len());
        caret(&mut s, last, end);
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, id, params);
    }
    let last = s.doc.body.len() - 1;
    let end = s.doc.body[last].as_para().map_or(0, |p| p.text.len());
    caret(&mut s, last, end);
    run(&mut s, "text.newParagraph", json!({}));
    // Text the paragraph tools find: spaces to trim and squeeze, a line break.
    run(&mut s, "text.insert", json!({"text": "  Loose  spacing"}));
    run(&mut s, "text.lineBreak", json!({}));
    run(&mut s, "text.insert", json!({"text": "and a break"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "Tracked words"}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    let bytes = save_bytes("file.docx", &s.doc).unwrap();
    open_bytes("file.docx", &bytes).unwrap()
}

fn first_para_with(doc: &Document, text: &str) -> Option<usize> {
    doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.text.contains(text)))
}

/// One editor: an engine session, its replica (body and `extras`) and the map.
struct Ed {
    s: Session,
    live: LiveDoc,
    map: LiveMap,
    edits: Edits,
}

/// What one step sends: the body's updates and the `extras` update.
struct Sent {
    body: Vec<Vec<u8>>,
    extras: Option<Vec<u8>>,
    writes: Vec<extras::Write>,
    /// Its record for Undo, made as its values were written.
    record: StepRecord,
}

impl Ed {
    fn join(file: &Document, space: u32) -> Ed {
        let mut s = Session::new(file.clone());
        s.assign_pids(assign_seed_pids).unwrap();
        let mut live = LiveDoc::seeded(&seed_blocks(&s.doc)).unwrap();
        live.set_client(space).unwrap();
        let map = LiveMap::new(&s.doc, space);
        let edits = Edits::default();
        s.set_observer(Some(Box::new(Watch(edits.clone()))));
        Ed { s, live, map, edits }
    }

    /// Run `id` as a step (the lock held, the room drained): `None` when it changed nothing.
    fn step(&mut self, id: &str, params: &Value) -> Result<Option<Sent>, String> {
        let _ = self.s.run(id, params);
        let seen: Vec<_> = std::mem::take(&mut *self.edits.lock().unwrap());
        let (Some(first), Some(last)) = (seen.first(), seen.last()) else { return Ok(None) };
        let (before, after) = (first.0.clone(), last.1.clone());
        let edit = self.map.step_updates(&mut self.live, &before, &after, id).map_err(|e| e.to_string())?;
        if edit.is_empty() {
            return Ok(None);
        }
        if !edit.body.failed.is_empty() {
            return Err(format!("the replica refused steps: {:?}", edit.body.failed));
        }
        share_pids(&mut self.s, &edit.body).map_err(|e| e.to_string())?;
        let body = !edit.body.updates.is_empty();
        let (update, record) = write_step(&mut self.live, wordcraft_live::kind_of(id), &edit.extras, body).map_err(|e| e.to_string())?;
        let extras = if edit.extras.is_empty() { None } else { Some(update) };
        Ok(Some(Sent { body: edit.body.updates, extras, writes: edit.extras, record }))
    }

    /// Take another editor's step: its updates in the order made (the body, then the `extras`
    /// update, one client's clock), then its values over the document, as `App::apply` does.
    fn receive(&mut self, sent: &Sent) {
        let mut keys = Vec::new();
        for u in sent.body.iter().chain(sent.extras.iter()) {
            let remote = self.map.receive(&mut self.live, u).unwrap();
            assert!(remote.updates.is_empty(), "nothing to recover after a step");
            keys.extend(remote.changes.iter().filter_map(|c| if let BlockChange::Extra { key } = c { Some(key.clone()) } else { None }));
            let (map, live) = (&mut self.map, &self.live);
            self.s.apply_remote(|d| map.apply_changes(d, live, &remote.changes)).unwrap();
        }
        let live = &self.live;
        self.s
            .apply_remote(|d| {
                apply_extras(d, live, &keys, &NoBlobs);
            })
            .unwrap();
    }
}

/// Where the command runs: the caret or selection it finds, by name.
fn contexts(doc: &Document) -> Vec<(String, Selection)> {
    let sel = |a: Pos, f: Pos| Selection { anchor: a, focus: f };
    let mut out = Vec::new();
    if let Some(p) = first_para_with(doc, "Thursday evening") {
        let text = &doc.body[p].as_para().unwrap().text;
        let at = text.find("Thursday").unwrap_or(0);
        out.push(("word".to_owned(), sel(Pos::body(p, at), Pos::body(p, at + 8))));
        out.push(("caret".to_owned(), sel(Pos::body(p, at), Pos::body(p, at))));
    }
    if let Some(p) = first_para_with(doc, "Clean as you go") {
        out.push(("list".to_owned(), sel(Pos::body(p, 2), Pos::body(p, 2))));
    }
    let p = first_para_with(doc, "Why share").unwrap_or(2);
    out.push(("paragraphs".to_owned(), sel(Pos::body(p, 0), Pos::body(p + 3, 10))));
    if let Some(t) = doc.body.iter().position(|b| b.as_table().is_some()) {
        let cell = |r: u32, c: u32, off| Pos { story: StoryRef::Body, path: Path(vec![t as u32, r, c, 0]), off };
        out.push(("cell".to_owned(), sel(cell(0, 0, 0), cell(0, 0, 2))));
        out.push(("cells".to_owned(), sel(cell(1, 0, 0), cell(1, 1, 1))));
        out.push(("row".to_owned(), sel(cell(1, 0, 0), cell(1, 0, 0))));
    }
    // Each object in the body, selected (the picture, the comment's anchors, the shapes…).
    for (i, b) in doc.body.iter().enumerate() {
        let Some(p) = b.as_para() else { continue };
        for (at, _) in p.text.match_indices('\u{FFFC}') {
            out.push((format!("object {i}:{at}"), sel(Pos::body(i, at), Pos::body(i, at + '\u{FFFC}'.len_utf8()))));
        }
    }
    let last = doc.body.len().saturating_sub(1);
    let end = doc.body.get(last).and_then(|b| b.as_para()).map_or(0, |p| p.text.len());
    out.push(("tracked".to_owned(), sel(Pos::body(last, 0), Pos::body(last, end))));
    out.push(("all".to_owned(), sel(Pos::body(0, 0), Pos::body(last, end))));
    if let Some((id, _)) = doc.parts.iter().find(|(_, p)| matches!(p.kind, wordcraft_doc::PartKind::Footer)) {
        let at = Pos { story: StoryRef::Part(*id), path: Path::top(0), off: 0 };
        out.push(("footer".to_owned(), sel(at.clone(), at)));
    }
    out
}

/// A value for one parameter, from the type its description gives (`string`, `bool`, `n`,
/// `"a|b|c"`, `"RRGGBB"`); `None` for one this cannot make up (objects, lists, positions).
fn guess(kind: &str) -> Option<Value> {
    let kind = kind.trim();
    if let Some(rest) = kind.strip_prefix('"') {
        let body = rest.split('"').next().unwrap_or("");
        if body.contains("RRGGBB") {
            return Some(json!("C00000"));
        }
        let pick = body.split('|').map(str::trim).find(|v| !v.is_empty() && *v != "default" && *v != "…")?;
        return Some(json!(pick));
    }
    let word: String = kind.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    match word.as_str() {
        "string" => Some(json!("Sample")),
        "bool" => Some(json!(true)),
        "n" | "int" | "number" | "u32" | "usize" | "count" | "index" => Some(json!(2)),
        "pt" => Some(json!(36)),
        "percent" => Some(json!(50)),
        _ => None,
    }
}

/// Parameter sets for a command, from its description: none, the required ones, all of them.
fn candidates(desc: &str) -> Vec<Value> {
    let mut required = serde_json::Map::new();
    let mut all = serde_json::Map::new();
    let mut rest = desc;
    while let Some(q) = rest.find('"') {
        let after = &rest[q + 1..];
        let Some(end) = after.find('"') else { break };
        let name = &after[..end];
        let tail = &after[end + 1..];
        let (optional, tail) = match tail.strip_prefix('?') {
            Some(t) => (true, t),
            None => (false, tail),
        };
        let Some(tail) = tail.trim_start().strip_prefix(':') else {
            rest = &after[end + 1..];
            continue;
        };
        if name.chars().all(|c| c.is_ascii_alphanumeric())
            && !name.is_empty()
            && let Some(v) = guess(tail)
        {
            all.insert(name.to_owned(), v.clone());
            if !optional {
                required.insert(name.to_owned(), v);
            }
        }
        rest = tail;
    }
    let mut out = vec![json!({})];
    for m in [required, all] {
        let v = Value::Object(m);
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// Hand-picked parameters for commands whose description alone does not make them change
/// anything on the fixture.
fn known(id: &str, file: &Document) -> Vec<Value> {
    let comment = |extra: Value| -> Vec<Value> {
        (0..3)
            .map(|i| {
                let mut v = extra.clone();
                v["id"] = json!(i);
                v
            })
            .collect()
    };
    match id {
        "insert.pageNumber" => vec![json!({"position": "bottom", "align": "center"})],
        "insert.header" | "insert.footer" => vec![json!({"preset": "blank"})],
        "insert.table" => vec![json!({"rows": 2, "cols": 2})],
        "insert.createHeader" | "insert.createFooter" => vec![json!({"page": 0}), json!({})],
        "layout.pageSetup" => {
            let mut section = serde_json::to_value(&file.last_section).unwrap_or_default();
            if let Some(m) = section.get_mut("marginTop") {
                *m = json!(50.0);
            }
            vec![json!({ "section": section })]
        }
        "table.modifyStyle" => vec![json!({"style": "Swept", "name": "Swept again"})],
        "table.deleteStyle" => vec![json!({"style": "Swept"})],
        "outline.level" => vec![json!({"level": 2}), json!({"level": "body"})],
        "chart.editData" => vec![json!({"categories": ["North", "South"]})],
        "arrange.wrapText" => vec![json!({"side": "left"})],
        "insert.icon" => vec![json!({"id": "heart"}), json!({"query": "heart"})],
        "insert.crossReference" => vec![json!({"to": "heading", "target": "Why share a studio?"}), json!({"to": "bookmark", "target": "mark"})],
        "insert.deleteBookmark" => vec![json!({"name": "mark"})],
        "insert.quickParts" | "insert.autoText" => vec![json!({"save": "Part", "in": "document"})],
        "layout.margins" => vec![json!({"top": 36, "bottom": 36, "left": 36, "right": 36})],
        "layout.size" => vec![json!({"name": "A4"}), json!({"width": 400, "height": 600})],
        "layout.verticalAlign" => vec![json!({"value": "center"})],
        "para.convertBreaks"
        | "para.indentToSpaces"
        | "para.removeBlank"
        | "para.removeExtraSpaces"
        | "para.removeLineBreaks"
        | "para.spacesToIndent"
        | "para.trimLeadingSpaces" => vec![json!({"scope": "all"})],
        "para.listLevel" => vec![json!({"level": 1})],
        "para.setNumberingValue" => vec![json!({"value": 5})],
        "para.set" => vec![json!({"props": {"keepNext": true}}), json!({"props": {"align": "center"}})],
        "format.set" => vec![json!({"props": {"bold": true}})],
        "format.charStyle" => vec![json!({"style": "Strong"})],
        "table.style" => vec![json!({"style": "TableGrid"})],
        "references.citation" => vec![json!({"source": {"tag": "Doe", "title": "A Book", "author": "Doe"}})],
        "references.sources" => vec![json!({"add": {"tag": "Roe", "title": "Another Book"}})],
        "references.convertNotes" => vec![json!({"to": "endnote"})],
        "references.updateFields" => vec![json!({"all": true})],
        "picture.change" => vec![json!({"data": "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"})],
        "arrange.bounds" => vec![json!({"width": 50, "height": 50})],
        "arrange.nudge" => vec![json!({"dx": 6, "dy": 6})],
        "arrange.moveWithText" => vec![json!({"value": false})],
        "review.editComment" => comment(json!({"text": "Edited"})),
        "review.reply" => comment(json!({"text": "A reply"})),
        "review.resolveComment" => comment(json!({})),
        "review.acceptAll" | "review.rejectAll" => vec![json!({})],
        "equation.set" => vec![json!({"linear": "x^2"})],
        "equation.type" => vec![json!({"text": "x"})],
        "design.theme" | "design.themeColors" => vec![json!({"name": "Studio"})],
        "design.scaleFontSizes" => vec![json!({"percent": 10})],
        "shape.fill" => vec![json!({"color": "FF0000"})],
        "styles.addToGallery" => vec![json!({"style": "Quote", "value": false})],
        "styles.delete" => vec![json!({"style": "Custom"})],
        "styles.modify" => vec![json!({"style": "Quote", "chr": {"bold": true}})],
        "styles.rename" => vec![json!({"style": "Custom", "name": "Renamed"})],
        "styles.setVisibility" => vec![json!({"style": "Quote", "hidden": true})],
        "edit.replace" | "edit.replaceAll" => vec![json!({"text": "studio", "with": "workshop"})],
        "chart.title" => vec![json!({"text": "Title"})],
        "chart.type" => vec![json!({"type": "bar"})],
        "draw.stroke" => vec![json!({"page": 0, "points": [[100, 100], [140, 160], [180, 120]]})],
        "table.draw" => vec![json!({"page": 0, "x0": 100, "y0": 560, "x1": 300, "y1": 660})],
        "file.properties" => vec![json!({"title": "New title"})],
        "file.inspect" => vec![json!({"remove": ["comments"]})],
        "text.typeCode" => vec![json!({"code": "0233"})],
        "wordArt.transform" => vec![json!({"preset": "textWave1"})],
        "list.define" => vec![json!({"levels": [{"format": "decimal", "text": "%1."}]})],
        "hf.position" => vec![json!({"header": 30, "footer": 30})],
        "document.setText" => vec![json!({"text": "Replaced by a step"})],
        _ => Vec::new(),
    }
}

/// What runs before a command so it has something to change (a header to create needs none
/// there yet): made on the file both editors open, not part of the step.
fn prep(id: &str) -> Option<(&'static str, Value)> {
    match id {
        "insert.createHeader" => Some(("insert.removeHeader", json!({}))),
        "insert.createFooter" => Some(("insert.removeFooter", json!({}))),
        "table.modifyStyle" | "table.deleteStyle" => Some(("table.newStyle", json!({"name": "Swept"}))),
        "fields.unlock" => Some(("fields.lock", json!({}))),
        "arrange.wrapText" => Some(("arrange.wrap", json!({"wrap": "square"}))),
        "picture.reset" => Some(("picture.color", json!({"mode": "grayscale"}))),
        _ => None,
    }
}

/// `file` with `prep` run on it at `sel` (saved and opened again, as a file is), or `file`.
fn prepared(file: &Document, id: &str, sel: &Selection) -> Document {
    let Some((cmd, params)) = prep(id) else { return file.clone() };
    let mut s = Session::new(file.clone());
    s.sel = sel.clone();
    if s.run(cmd, &params).is_err() {
        return file.clone();
    }
    open_bytes("file.docx", &save_bytes("file.docx", &s.doc).unwrap()).unwrap()
}

/// One command's outcome in the sweep.
#[derive(Debug)]
enum Outcome {
    /// Changed the document; both editors and a late joiner saved the same file.
    Converged { context: String, keys: usize },
    /// Changed nothing in any context with any parameters tried.
    Unchanged,
}

/// Run `id` on the fixture in each context with each parameter set until it changes the
/// document; apply its step on a second editor; compare both saved files and a late joiner's.
fn sweep_one(file: &Document, id: &str, desc: &str) -> Result<Outcome, String> {
    let mut params = known(id, file);
    params.extend(candidates(desc));
    for (context, sel) in contexts(file) {
        let file = &prepared(file, id, &sel);
        for p in &params {
            let mut a = Ed::join(file, 1);
            a.s.sel = sel.clone();
            let Some(sent) = a.step(id, p).map_err(|e| format!("{context} {p}: {e}"))? else { continue };
            let mut b = Ed::join(file, 2);
            b.receive(&sent);
            let what = format!("{id} ({context}, {p})");
            same_saved(&a.s.doc, &b.s.doc).map_err(|e| format!("{what}: the other editor: {e}"))?;
            // A late joiner, and the saver: the file with every `extras` value over it, the body
            // from the room.
            let mut base = file.clone();
            assign_seed_pids(&mut base);
            let joiner = document_with_extras(&base, &b.live, &NoBlobs);
            same_saved(&a.s.doc, &joiner).map_err(|e| format!("{what}: a late joiner: {e}"))?;
            return Ok(Outcome::Converged { context, keys: sent.writes.len() });
        }
    }
    Ok(Outcome::Unchanged)
}

/// Whether two documents save the same `.docx`: the same content, and the same bytes or, when
/// a writer orders something by chance, the same document read back.
fn same_saved(a: &Document, b: &Document) -> Result<(), String> {
    if let Some(part) = a.changed_outside_body(b) {
        return Err(format!("{part} differs"));
    }
    if !a.same_content(b) {
        return Err("the body differs".to_owned());
    }
    let (x, y) = (save_bytes("a.docx", a)?, save_bytes("b.docx", b)?);
    if x == y {
        return Ok(());
    }
    let (rx, ry) = (open_bytes("a.docx", &x)?, open_bytes("b.docx", &y)?);
    if rx.same_content(&ry) { Ok(()) } else { Err(format!("the saved files differ ({:?})", rx.changed_outside_body(&ry))) }
}

/// Every command the live-mode audit found off in live mode (Appendix A) runs as a step, and
/// its step brings a second editor and a late joiner to the same saved file as the editor who
/// ran it. The generic difference is total: no command's change is refused or lost.
#[test]
fn every_command_that_was_off_converges_as_a_step() {
    let file = fixture();
    let registry = wordcraft_engine::cmd::registry();
    let mut failures = Vec::new();
    let mut converged = Vec::new();
    let mut unchanged = Vec::new();
    for id in APPENDIX_A {
        let Some(spec) = registry.get(id) else {
            failures.push(format!("{id}: not registered"));
            continue;
        };
        match sweep_one(&file, id, spec.params) {
            Ok(Outcome::Converged { context, keys }) => converged.push(format!("{id} ({context}, {keys} extras)")),
            Ok(Outcome::Unchanged) => unchanged.push(*id),
            Err(e) => failures.push(e),
        }
    }
    eprintln!(
        "steps: {} of {} commands changed the fixture and converged; {} changed nothing as tried",
        converged.len(),
        APPENDIX_A.len(),
        unchanged.len()
    );
    eprintln!("converged: {converged:#?}");
    eprintln!("unchanged: {unchanged:?}");
    assert!(failures.is_empty(), "{} commands did not converge as steps:\n{}", failures.len(), failures.join("\n"));
    // The commands the sweep does not reach are pinned, one a line: a command that joins the
    // list (it stopped changing the fixture) or leaves it fails here until the list is blessed
    // with `WORDCRAFT_BLESS_SWEEP=1` and the change reviewed. Why each is not reached is in
    // REPORT-W1.md (a pointer drag, the clipboard ring, a mail merge source, a second call).
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/step-unchanged.txt");
    let now = unchanged.join("\n") + "\n";
    if std::env::var_os("WORDCRAFT_BLESS_SWEEP").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let pinned = std::fs::read_to_string(&path).unwrap_or_default();
    let (was, is): (Vec<&str>, Vec<&str>) = (pinned.lines().collect(), now.lines().collect());
    let joined: Vec<&&str> = is.iter().filter(|c| !was.contains(c)).collect();
    let left: Vec<&&str> = was.iter().filter(|c| !is.contains(c)).collect();
    assert!(
        joined.is_empty() && left.is_empty(),
        "the commands the sweep does not reach changed: now unchanged {joined:?}, now reached {left:?} ({})",
        path.display()
    );
}

/// No command that edits is left out: every one is shared, or runs as a step.
#[test]
fn every_editing_command_is_shared_or_a_step() {
    let registry = wordcraft_engine::cmd::registry();
    for spec in registry.all() {
        let class = class_of(&registry, spec.id);
        assert_eq!(class == Class::View, !spec.mutates, "{}: {class:?}", spec.id);
    }
    for id in APPENDIX_A {
        let class = class_of(&registry, id);
        assert!(class.is_step() || class == Class::Shared, "{id}: {class:?}");
    }
    for id in wordcraft_live::gate::STEP.iter().chain(wordcraft_live::gate::STEP_SLOW) {
        assert!(registry.get(id).is_some_and(|s| s.mutates), "{id} is a registered editing command");
    }
}

/// Each part of the document outside the body, changed alone, goes out as `extras` values that
/// bring a copy of the old document to the new one exactly, and only under that part's keys.
#[test]
fn each_part_outside_the_body_round_trips_through_extras() {
    let file = fixture();
    type Change = fn(&mut Document);
    let cases: Vec<(&str, &str, Change)> = vec![
        ("last_section", "sect", |d| d.last_section.page_w += 72.0),
        ("settings", "settings", |d| d.settings.even_odd_headers = !d.settings.even_odd_headers),
        ("core", "core", |d| d.core.title = "Changed".into()),
        ("custom_props", "props", |d| d.custom_props.push(wordcraft_doc::CustomProp::default())),
        ("sources", "sources", |d| d.sources.push(wordcraft_doc::Source::default())),
        ("revisions", "rev", |d| d.revisions.push(wordcraft_doc::Revision::default())),
        ("glossary", "glossary", |d| d.glossary.push(wordcraft_doc::BuildingBlock { name: "Block".into(), ..Default::default() })),
        ("fit_state", "fit", |d| d.fit_state = Some(wordcraft_doc::FitState::default())),
        ("footnote_separators", "fsep", |d| d.footnote_separators.separator = Some(Vec::new())),
        ("styles", "style/", |d| Arc::make_mut(&mut d.styles).styles.retain(|s| s.id != "Quote")),
        ("styles", "style/", |d| Arc::make_mut(&mut d.styles).styles.reverse()),
        ("styles", "style/", |d| Arc::make_mut(&mut d.styles).default_para_present ^= true),
        ("numbering", "num/", |d| {
            Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Outline);
        }),
        ("parts", "part/", |d| {
            d.parts.insert(9999, wordcraft_doc::Part::default());
        }),
        ("parts", "part/", |d| {
            let first = d.parts.keys().next().copied().unwrap();
            d.parts.remove(&first);
        }),
        ("comments", "cmt/", |d| d.comments.clear()),
        ("media", "media/", |d| {
            d.media.insert("extra.png".into(), Arc::new(vec![1, 2, 3]));
        }),
        ("passthrough", "pass/", |d| {
            d.passthrough.insert("customXml/item9.xml".into(), Arc::new(b"<x/>".to_vec()));
        }),
    ];
    for (field, prefix, change) in cases {
        let mut after = file.clone();
        change(&mut after);
        assert!(extras::changed(&file, &after), "{field}: the case changes it");
        let writes = extras::diff(&file, &after).unwrap_or_else(|e| panic!("{field}: {e}"));
        assert!(
            !writes.is_empty() && writes.iter().all(|(k, _)| k.starts_with(prefix)),
            "{field}: {:?}",
            writes.iter().map(|w| &w.0).collect::<Vec<_>>()
        );
        let mut copy = file.clone();
        for (k, v) in &writes {
            extras::apply(&mut copy, k, v).unwrap();
        }
        assert_eq!(copy.changed_outside_body(&after), None, "{field}");
        assert_eq!(copy.fit_state, after.fit_state, "{field}");
    }
}

/// Every value over a bare document rebuilds the document's parts outside the body: the late
/// joiner's and the saver's path, keys in any order.
#[test]
fn all_values_over_another_document_rebuild_it() {
    let file = fixture();
    let all = extras::all(&file).unwrap();
    let mut rebuilt = Document::default();
    // Keys in reverse order: the orders still go after the entries they name.
    let skipped = extras::overlay(&mut rebuilt, all.iter().rev().map(|(k, v)| (k.as_str(), v)));
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(rebuilt.changed_outside_body(&file), None);
}

/// A value that does not read as its part is refused, not half applied, and an unknown key is
/// named.
#[test]
fn a_value_that_does_not_read_is_refused() {
    let mut doc = fixture();
    let was = doc.clone();
    assert!(matches!(extras::apply(&mut doc, "sect", &json!("not a section")), Err(ExtrasError::Read { .. })));
    assert!(matches!(extras::apply(&mut doc, "media/x.png", &json!("not base64!")), Err(ExtrasError::Read { .. })));
    assert!(matches!(extras::apply(&mut doc, "nothing", &json!(1)), Err(ExtrasError::UnknownKey(_))));
    assert_eq!(doc.changed_outside_body(&was), None);
}

/// Two style entries with one id (a damaged file can have them) each keep their own key.
#[test]
fn twin_style_ids_keep_apart() {
    let mut file = fixture();
    let twin = file.styles.styles.iter().find(|s| s.id == "Quote").cloned().unwrap();
    Arc::make_mut(&mut file.styles).styles.push(twin);
    let mut after = file.clone();
    let sheet = Arc::make_mut(&mut after.styles);
    let last = sheet.styles.iter().rposition(|s| s.id == "Quote").unwrap();
    sheet.styles[last].name = "Second quote".into();
    let writes = extras::diff(&file, &after).unwrap();
    assert_eq!(writes.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), vec!["style/Quote#1"]);
}

/// Design 11, asked first: the file markup a document keeps from the file it was opened from
/// (`Document::kept`) is never written back over a part another editor's step replaced.
///
/// Answer: no invalidation is needed in `extras::apply`. No reader in this build keeps markup
/// (`kept` stays empty for `.docx` and `.odt`), and the kept markup is used only while the
/// content still has the fingerprint it was kept under, so a replaced part is written from the
/// model. Both halves are checked here, the second on markup kept by hand.
#[test]
fn kept_markup_never_outlives_a_remote_value() {
    use wordcraft_doc::kept::{Kept, KeptXml, pages_fingerprint, styles_fingerprint};
    for ext in ["docx", "odt"] {
        let name = format!("file.{ext}");
        let file = open_bytes(&name, &save_bytes(&name, &fixture()).unwrap()).unwrap();
        assert!(file.kept.get().is_none(), "{ext}: the reader keeps no markup");
        // Another editor's step: the page turned, the footer replaced, a style changed.
        let mut theirs = file.clone();
        theirs.last_section.page_w = file.last_section.page_h;
        theirs.last_section.page_h = file.last_section.page_w;
        theirs.last_section.landscape = !file.last_section.landscape;
        let footer = *theirs.parts.iter().find(|(_, p)| matches!(p.kind, wordcraft_doc::PartKind::Footer)).unwrap().0;
        let mut part = theirs.parts[&footer].clone();
        part.blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("Remote footer", Default::default()))];
        theirs.parts.insert(footer, part);
        let sheet = Arc::make_mut(&mut theirs.styles);
        let quote = sheet.styles.iter_mut().find(|s| s.id == "Quote").unwrap();
        quote.chr.size = Some(31.0);
        let writes = extras::diff(&file, &theirs).unwrap();
        // Ours, with markup kept as if the reader had kept it (styles and page setup as read).
        let mut ours = file.clone();
        ours.kept = Kept::new(KeptXml {
            format: ext.into(),
            styles_fp: Some(styles_fingerprint(&file)),
            pages_fp: Some(pages_fingerprint(&file)),
            ..Default::default()
        });
        assert!(ours.kept.get().unwrap().styles_as_read(&ours) && ours.kept.get().unwrap().pages_as_read(&ours));
        for (k, v) in &writes {
            extras::apply(&mut ours, k, v).unwrap();
        }
        let k = ours.kept.get().unwrap();
        assert!(!k.styles_as_read(&ours), "{ext}: the kept style markup no longer counts");
        assert!(!k.pages_as_read(&ours), "{ext}: the kept page markup no longer counts");
        let back = open_bytes(&name, &save_bytes(&name, &ours).unwrap()).unwrap();
        assert!(back.last_section.page_w > back.last_section.page_h, "{ext}: the page turned in the saved file");
        let footers: Vec<String> = back
            .parts
            .values()
            .filter(|p| matches!(p.kind, wordcraft_doc::PartKind::Footer))
            .flat_map(|p| p.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()))
            .collect();
        assert!(footers.iter().any(|t| t.contains("Remote footer")), "{ext}: the new footer is saved: {footers:?}");
        let size = back.styles.styles.iter().find(|s| s.id == "Quote").and_then(|s| s.chr.size);
        assert_eq!(size, Some(31.0), "{ext}: the changed style is saved");
    }
}

/// The JSON shape of the `extras` values of the fixture is pinned for
/// [`extras::EXTRAS_FORMAT`] (the encoding: keys, entries, bytes); the types themselves are
/// pinned from their declarations by `extras_types_are_pinned`. Bless a deliberate change
/// (after the bump) with `WORDCRAFT_BLESS_EXTRAS=1`.
#[test]
fn extras_shape_is_pinned() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/it/extras-shape-x{}.txt", extras::EXTRAS_FORMAT));
    let shape = extras::shape(&fixture()).unwrap().join("\n") + "\n";
    if std::env::var_os("WORDCRAFT_BLESS_EXTRAS").is_some() {
        std::fs::write(&path, &shape).unwrap();
    }
    let pinned = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(pinned == shape, "the extras JSON shape changed: bump EXTRAS_FORMAT, then bless with WORDCRAFT_BLESS_EXTRAS=1 ({})", path.display());
    assert_eq!(extras::schema(), format!("wordcraft/2_x{}", extras::EXTRAS_FORMAT));
}

/// Undo of a step is a step: it puts back the values the step replaced, and is refused when
/// someone else wrote one of them since.
#[test]
fn undo_of_a_step_puts_back_or_is_refused() {
    let file = fixture();
    let mut a = Ed::join(&file, 1);
    let mut b = Ed::join(&file, 2);
    let before = a.s.doc.clone();
    let sent = a.step("layout.orientation", &json!({"value": "landscape"})).unwrap().expect("a page turn");
    // The record is made over the values before the step: none were in `extras` yet.
    let record = sent.record.clone();
    assert!(record.keys.iter().all(|(_, was, _)| was.is_none()), "{record:?}");
    b.receive(&sent);
    // Nobody wrote since: the undo puts the file's page back.
    let undo = record.undo(&a.live, &file, Opts::plain()).unwrap();
    let mut probe = a.s.doc.clone();
    for (k, v) in &undo {
        extras::apply(&mut probe, k, v).unwrap();
    }
    assert_eq!(probe.last_section, before.last_section, "the undo puts the page back");
    // Bob changes the margins (the same key) in a step of his own: Alice's undo is refused.
    let theirs = b.step("layout.margins", &json!({"top": 20, "bottom": 20, "left": 20, "right": 20})).unwrap().expect("new margins");
    a.receive(&theirs);
    assert_eq!(record.undo(&a.live, &file, Opts::plain()), Err("layout"));
}

/// W1-2: twelve style entries with one id, changed, removed and added, keep apart whatever order
/// their values arrive in: a step's writes shuffled, and every value over the file (a late
/// joiner's BTreeMap order puts `#10` before `#2`).
#[test]
fn twelve_twins_in_any_order_land_the_same() {
    let mut file = fixture();
    let twin = file.styles.styles.iter().find(|s| s.id == "Quote").cloned().unwrap();
    for i in 0..11 {
        let mut t = twin.clone();
        t.name = format!("Quote {i}");
        Arc::make_mut(&mut file.styles).styles.push(t);
    }
    let cases: Vec<(&str, Box<dyn Fn(&mut Document)>)> = vec![
        (
            "rename the last three",
            Box::new(|d: &mut Document| {
                let sheet = Arc::make_mut(&mut d.styles);
                let at: Vec<usize> = sheet.styles.iter().enumerate().filter(|(_, s)| s.id == "Quote").map(|(i, _)| i).collect();
                for i in &at[at.len() - 3..] {
                    sheet.styles[*i].name = format!("Renamed {i}");
                }
            }),
        ),
        (
            "drop the last five",
            Box::new(|d: &mut Document| {
                let sheet = Arc::make_mut(&mut d.styles);
                for _ in 0..5 {
                    let i = sheet.styles.iter().rposition(|s| s.id == "Quote").unwrap();
                    sheet.styles.remove(i);
                }
            }),
        ),
        (
            "add four more",
            Box::new(move |d: &mut Document| {
                let sheet = Arc::make_mut(&mut d.styles);
                for i in 0..4 {
                    let mut t = sheet.styles.iter().find(|s| s.id == "Quote").cloned().unwrap();
                    t.name = format!("Added {i}");
                    sheet.styles.push(t);
                }
            }),
        ),
    ];
    for (what, change) in cases {
        let mut after = file.clone();
        change(&mut after);
        let writes = extras::diff(&file, &after).unwrap_or_else(|e| panic!("{what}: {e}"));
        let mut rng = super::Rng(7);
        for round in 0..8 {
            let mut shuffled = writes.clone();
            for i in (1..shuffled.len()).rev() {
                shuffled.swap(i, rng.below(i + 1));
            }
            let mut copy = file.clone();
            let skipped = extras::overlay(&mut copy, shuffled.iter().map(|(k, v)| (k.as_str(), v)));
            assert!(skipped.is_empty(), "{what}: {skipped:?}");
            assert_eq!(copy.changed_outside_body(&after), None, "{what}, order {round}");
        }
        // A late joiner: every value of the room over the file, in key order.
        let mut all: std::collections::BTreeMap<String, Value> = extras::all(&file).unwrap().into_iter().collect();
        all.extend(writes.iter().cloned());
        let mut joiner = file.clone();
        extras::overlay(&mut joiner, all.iter().map(|(k, v)| (k.as_str(), v)));
        assert_eq!(joiner.changed_outside_body(&after), None, "{what}: a late joiner");
    }
}

/// W1-8: a style whose id is `_defaults` (a file can name one so) is a style like any other,
/// never the sheet's defaults key.
#[test]
fn a_style_named_like_an_order_key_is_its_own_entry() {
    let file = fixture();
    let mut after = file.clone();
    let mut odd = file.styles.styles.iter().find(|s| s.id == "Quote").cloned().unwrap();
    odd.id = "_defaults".into();
    Arc::make_mut(&mut after.styles).styles.push(odd);
    let writes = extras::diff(&file, &after).unwrap();
    let keys: Vec<&str> = writes.iter().map(|w| w.0.as_str()).collect();
    assert!(keys.contains(&"style/%5Fdefaults"), "{keys:?}");
    // The undo's way back for that key is the file's: no such style.
    assert_eq!(extras::value_of(&file, "style/%5Fdefaults", Opts::plain()).unwrap(), Value::Null);
    assert!(extras::value_of(&file, "style/_defaults", Opts::plain()).unwrap().get("order").is_some());
}

/// W1-3: bytes over 256 KiB go to the blob store and only their reference is written; every
/// replica reads them back from it.
#[test]
fn large_bytes_go_to_the_blob_store() {
    let file = fixture();
    let blobs = extras::MemBlobs::default();
    let mut after = file.clone();
    after.media.insert("big.png".into(), Arc::new(vec![7; extras::INLINE_MAX + 1]));
    after.media.insert("small.png".into(), Arc::new(vec![8; 100]));
    let opts = Opts { blobs: &blobs, inline_max: extras::INLINE_MAX, carried: None };
    let writes = extras::diff_with(&file, &after, opts).unwrap();
    let big = &writes.iter().find(|w| w.0 == "media/big.png").unwrap().1;
    assert_eq!(big["len"], json!(extras::INLINE_MAX + 1), "{big}");
    assert!(writes.iter().find(|w| w.0 == "media/small.png").unwrap().1.is_string());
    assert_eq!(blobs.len(), 1);
    let mut copy = file.clone();
    for (k, v) in &writes {
        extras::apply_with(&mut copy, k, v, &blobs).unwrap();
    }
    assert_eq!(copy.changed_outside_body(&after), None);
    assert!(matches!(extras::apply(&mut file.clone(), "media/big.png", big), Err(ExtrasError::BlobMissing { .. })), "no store, no bytes");
}

/// A blob store that takes nothing and gives back other bytes than it was given.
struct Broken;

impl extras::BlobStore for Broken {
    fn put(&self, _: &Arc<Vec<u8>>, _: &str) -> Result<extras::BlobRef, String> {
        Err("unreachable".into())
    }
    fn get(&self, blob: &extras::BlobRef) -> Option<Arc<Vec<u8>>> {
        Some(Arc::new(vec![1; blob.len as usize]))
    }
}

/// G-3: an upload that fails is an error, never bytes inline over the cap; bytes read back are
/// checked against their sha256, and a reference not resolved is reported, not skipped.
#[test]
fn blob_rules_hold() {
    let file = fixture();
    let mut after = file.clone();
    after.media.insert("big.png".into(), Arc::new(vec![7; extras::INLINE_MAX + 1]));
    let opts = Opts { blobs: &Broken, inline_max: extras::INLINE_MAX, carried: None };
    assert!(matches!(extras::diff_with(&file, &after, opts), Err(ExtrasError::Upload(_))), "never inline instead");
    // Without any store the bytes stay inline, as before steps had one.
    assert!(extras::diff_with(&file, &after, Opts::plain()).unwrap().iter().any(|(k, v)| k == "media/big.png" && v.is_string()));
    let store = extras::MemBlobs::default();
    let opts = Opts { blobs: &store, inline_max: extras::INLINE_MAX, carried: None };
    let writes = extras::diff_with(&file, &after, opts).unwrap();
    let values: Vec<(&str, &Value)> = writes.iter().map(|(k, v)| (k.as_str(), v)).collect();
    assert!(extras::unresolved(values.iter().copied(), &store).is_empty());
    assert_eq!(extras::unresolved(values.iter().copied(), &Broken), vec!["media/big.png".to_owned()], "other bytes are not the blob");
    assert_eq!(extras::unresolved(values.iter().copied(), &NoBlobs), vec!["media/big.png".to_owned()]);
}

/// G-2: a value too large for any part goes to the blob store whole and reads back the same;
/// without a store such a step is too large, and with a store that fails it is an upload failure.
#[test]
fn a_value_no_part_holds_goes_whole_to_the_blob_store() {
    use wordcraft_live::step::fit_values;
    let file = fixture();
    let mut after = file.clone();
    after.core.title = "t".repeat(5000);
    let mut writes = extras::diff(&file, &after).unwrap();
    let store = extras::MemBlobs::default();
    assert_eq!(fit_values(&mut writes.clone(), 1024, &NoBlobs), Err(wordcraft_live::StepFailure::TooLarge));
    assert_eq!(fit_values(&mut writes.clone(), 1024, &Broken), Err(wordcraft_live::StepFailure::UploadFailed));
    fit_values(&mut writes, 1024, &store).unwrap();
    let core = &writes.iter().find(|(k, _)| k == extras::CORE).unwrap().1;
    assert!(core.get(extras::VALUE_BLOB).is_some(), "{core}");
    assert!(wordcraft_live::step::extras_len(&writes) < 1024);
    let mut copy = file.clone();
    for (k, v) in &writes {
        extras::apply_with(&mut copy, k, v, &store).unwrap();
    }
    assert_eq!(copy.core.title, after.core.title);
    assert!(matches!(extras::apply_with(&mut file.clone(), extras::CORE, core, &NoBlobs), Err(ExtrasError::BlobMissing { .. })));
}

/// X-5: one "not run yet" result for a step that runs later and a command the window kept.
#[test]
fn not_run_yet_is_one_marker() {
    assert!(wordcraft_live::is_pending(&wordcraft_live::pending_outcome()));
    assert!(wordcraft_live::is_pending(&json!({"queued": true})), "W2's queue reads the same");
    assert!(!wordcraft_live::is_pending(&json!({"step": "undone"})));
}

/// W1-9: every registered command has a step kind from the table (design 4.1).
#[test]
fn every_command_has_a_step_kind() {
    let registry = wordcraft_engine::cmd::registry();
    for spec in registry.all() {
        assert!(wordcraft_live::gate::kind_rule(spec.id).is_some(), "{} has no row in gate::KINDS", spec.id);
    }
    let expect = [
        ("insert.table", "table"),
        ("insert.picture", "picture"),
        ("insert.shape", "picture"),
        ("insert.chart", "picture"),
        ("insert.textBox", "picture"),
        ("insert.equation", "picture"),
        ("table.style", "table"),
        ("table.newStyle", "table"),
        ("insert.header", "headers"),
        ("insert.pageNumber", "layout"),
        ("layout.margins", "layout"),
        ("layout.differentFirstPage", "headers"),
        ("layout.differentOddEven", "headers"),
        ("layout.linkToPrevious", "headers"),
        ("para.bullets", "lists"),
        ("styles.modify", "styles"),
        ("design.theme", "styles"),
        ("references.toc", "refs"),
        ("review.newComment", "review"),
        ("document.setText", "document"),
    ];
    for (id, kind) in expect {
        assert_eq!(wordcraft_live::kind_of(id), kind, "{id}");
    }
    let kinds = ["layout", "headers", "styles", "lists", "table", "picture", "refs", "review", "document"];
    for id in APPENDIX_A {
        assert!(kinds.contains(&wordcraft_live::kind_of(id)), "{id}");
    }
}

/// X-2: the refusals of a step's mapping read as the shared failure codes.
#[test]
fn step_refusals_have_failure_codes() {
    use wordcraft_live::{MapError, StepFailure};
    let not_exact = MapError::Step { command: "x".into(), why: ExtrasError::NotExact("styles") };
    assert_eq!(StepFailure::of_map_error(&not_exact), Some(StepFailure::NotShared));
    assert_eq!(StepFailure::of_map_error(&MapError::NoSpace { command: "x".into() }), Some(StepFailure::NotShared));
    assert_eq!(StepFailure::NotShared.code(), "not_shared");
    assert_eq!(StepFailure::TooLarge.text_key(None), "That change is too large to make while others are editing.");
    assert_eq!(StepFailure::NotShared.text_key(None), wordcraft_live::STEP_FAILED);
}

/// W1-4: the types of every `extras` value are pinned for [`extras::EXTRAS_FORMAT`], read from
/// their declarations (every serde type of `wordcraft-doc`, each field and variant with its
/// serde attributes), not from a fixture: a field or variant added, renamed or retyped fails
/// here until the format is bumped. Bless the new format's list (never an old one) with
/// `WORDCRAFT_BLESS_EXTRAS=1`.
#[test]
fn extras_types_are_pinned() {
    // wordcraft-doc and every crate of this workspace it depends on whose types it uses
    // (wordcraft-geom), read from its manifest so a new one is pinned too (review G-8).
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let manifest = std::fs::read_to_string(crates.join("doc/Cargo.toml")).unwrap();
    let deps = manifest.split("[dependencies]").nth(1).unwrap().split("\n[").next().unwrap();
    let mut dirs = vec![("doc".to_owned(), crates.join("doc/src"))];
    for line in deps.lines() {
        if let Some(name) = line.split('=').next().map(str::trim).and_then(|n| n.strip_prefix("wordcraft-")) {
            dirs.push((name.to_owned(), crates.join(name).join("src")));
        }
    }
    assert!(dirs.iter().any(|(n, _)| n == "geom"), "{dirs:?}");
    let mut lines = Vec::new();
    for (name, dir) in &dirs {
        lines.extend(serde_types(dir).into_iter().map(|l| format!("{name}/{l}")));
    }
    let now = lines.join("\n") + "\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/it/extras-types-x{}.txt", extras::EXTRAS_FORMAT));
    if std::env::var_os("WORDCRAFT_BLESS_EXTRAS").is_some() && !path.exists() {
        std::fs::write(&path, &now).unwrap();
    }
    let pinned = std::fs::read_to_string(&path).unwrap_or_default();
    if pinned != now {
        let (was, is): (Vec<&str>, Vec<&str>) = (pinned.lines().collect(), now.lines().collect());
        let gone: Vec<&&str> = was.iter().filter(|l| !is.contains(l)).take(5).collect();
        let new: Vec<&&str> = is.iter().filter(|l| !was.contains(l)).take(5).collect();
        panic!(
            "the types of the extras values changed: bump EXTRAS_FORMAT, then bless the new list with WORDCRAFT_BLESS_EXTRAS=1 ({})\ngone: {gone:#?}\nnew: {new:#?}",
            path.display()
        );
    }
}

/// Every serde type declared under `dir`, one a line: `file: item` with its serde attributes,
/// fields and variants, comments and spacing left out; and each hand-written `Serialize` or
/// `Deserialize` impl.
fn serde_types(dir: &std::path::Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                files.push(p);
            }
        }
    }
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let name = f.strip_prefix(dir).unwrap().display().to_string();
        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .map(|l| match l.find(" //") {
                Some(i) if l[..i].matches('"').count() % 2 == 0 => l[..i].trim_end().to_owned(),
                _ => l.to_owned(),
            })
            .collect();
        let mut i = 0;
        while i < lines.len() {
            let l = &lines[i];
            let derive = l.starts_with("#[derive(") && (l.contains("Serialize") || l.contains("Deserialize"));
            let by_hand = l.starts_with("impl") && (l.contains("Deserialize<'de> for") || l.contains("Serialize for"));
            if !derive && !by_hand {
                i += 1;
                continue;
            }
            let mut item = Vec::new();
            if derive {
                item.push(format!("derive({}{})", if l.contains("Serialize") { "S" } else { "" }, if l.contains("Deserialize") { "D" } else { "" }));
                i += 1;
            }
            let (mut depth, mut opened) = (0i32, false);
            while i < lines.len() {
                let l = &lines[i];
                i += 1;
                if !l.starts_with("#[derive(") {
                    item.push(l.clone());
                }
                depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
                opened |= l.contains('{');
                let header = l.contains("struct ") || l.contains("enum ") || by_hand;
                if (opened && depth <= 0) || (!opened && header && l.ends_with(';')) {
                    break;
                }
            }
            if by_hand {
                out.push(format!("{name}: {}", item.first().cloned().unwrap_or_default()));
                out.push(format!("{name}:   body {:016x}", fnv(&item.join(" "))));
            } else {
                out.push(format!("{name}: {}", item.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
    }
    out
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// MN1: a comment edit that names people is a step whose values carry them (the comment's
/// text with its mention links, and the comment's durable id): the other editor sees who is
/// named, and the saver's file (the file with the room's values over it) keeps them, as does a
/// reload of that file. No new value shape: the replica schema stays.
#[test]
fn a_mention_comment_step_carries_its_people_to_the_room_and_the_saved_file() {
    use wordcraft_engine::mention::{Mention, of_comment};
    let file = fixture();
    let id = *file.comments.keys().next().expect("the fixture has a comment");
    let mut a = Ed::join(&file, 1);
    let mut b = Ed::join(&file, 2);
    let people = [Mention::user("ann", "Ann Lee"), Mention::email("zed@example.org", "zed@example.org")];
    let sent = a
        .step("review.editComment", &json!({"id": id, "text": "@Ann Lee and @zed@example.org check this", "mentions": people}))
        .unwrap()
        .expect("a comment edit is a step");
    assert!(sent.writes.iter().any(|(k, _)| k.starts_with(extras::PART)), "the comment's text travels: {:?}", sent.writes);
    b.receive(&sent);
    let seen = of_comment(&b.s.doc, id);
    assert_eq!(seen.len(), 2, "the other editor sees both people: {seen:?}");
    assert_eq!(b.s.doc.comments[&id].durable_id, a.s.doc.comments[&id].durable_id, "and the same comment id");
    // The saver: the file with the room's values over it, written and read back.
    let mut base = file.clone();
    assign_seed_pids(&mut base);
    let saved = document_with_extras(&base, &b.live, &NoBlobs);
    let back = open_bytes("file.docx", &save_bytes("file.docx", &saved).unwrap()).unwrap();
    let durable = a.s.doc.comments[&id].durable_id.clone().unwrap();
    let cid = wordcraft_engine::mention::comment_by_durable_id(&back, &durable).expect("the comment keeps its durable id in the file");
    assert_eq!(of_comment(&back, cid).len(), 2, "the saved file names both");
}
