//! Lane W4c (design 6.2, wave 1b): table and picture commands as steps, through the pump.
//!
//! A table is an opaque block of the shared body and a picture lives in its paragraph's `"o"`
//! attribute, so these commands need no `extras` key of their own (the table style commands
//! write the style sheet's `style/<id>` keys). For each command the holder runs it while two
//! peers type before, during and after; every editor and the saver's file end up the same; a
//! joiner after the step matches; Undo and Redo of the step go through the step history; the
//! saved file, reopened, equals the holder's document.

use wordcraft_doc::{InlineObject, Table};
use wordcraft_engine::layout::Placed;

use super::*;

/// What the room holds before the command runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Setup {
    /// Three plain paragraphs.
    Plain,
    /// A 3x3 table after "Gamma", every cell holding text.
    Table,
    /// The table, and a table style named "Base style" the document has.
    TableStyle,
    /// The table with its first column 150 pt wide, so the columns differ.
    TableUneven,
    /// A one-pixel picture at the end of "Alpha beta".
    Picture,
    /// The picture, floating in front of the text at a place of its own.
    PictureFloating,
    /// The picture, cropped and sized, so Reset has something to undo.
    PictureEdited,
}

/// What the holder has selected when it runs the command.
#[derive(Clone, Copy, Debug)]
enum Sel {
    /// The caret at the end of paragraph `n`.
    End(usize),
    /// Paragraph `n`, whole.
    Para(usize),
    /// The caret in cell (row, column) of the table.
    Cell(usize, usize),
    /// Cells from (row, column) to (row, column).
    Range((usize, usize), (usize, usize)),
    /// The picture.
    Picture,
}

/// Parameters: fixed, or made from the holder's layout (a mouse gesture's page coordinates).
#[derive(Clone, Copy, Debug)]
enum Params {
    Json(&'static str),
    ResizeDrag,
    MoveDrag,
    Draw,
    Eraser,
    InsertAt,
    FitColumn,
}

struct Case {
    id: &'static str,
    params: Params,
    setup: Setup,
    sel: Sel,
    /// The body, for the cases that need text of their own.
    paras: &'static [&'static str],
    /// The command draws the picture again (a new bitmap, the old one kept for Reset in the
    /// holder's document only): a joiner has the new bitmap and not the old one.
    redraws: bool,
}

const PARAS: &[&str] = &["Alpha beta", "Gamma", "Delta"];

const fn case(id: &'static str, params: &'static str, setup: Setup, sel: Sel) -> Case {
    Case { id, params: Params::Json(params), setup, sel, paras: PARAS, redraws: false }
}

const fn drag(id: &'static str, params: Params) -> Case {
    Case { id, params, setup: Setup::Table, sel: Sel::Cell(0, 0), paras: PARAS, redraws: false }
}

/// The table commands (design 6.2: about 36 of the 42, the drag commands after their test).
const TABLE_CASES: &[Case] = &[
    case("insert.table", r#"{"rows": 3, "cols": 2}"#, Setup::Plain, Sel::End(1)),
    Case { paras: &["Alpha beta", "a,b,c", "Delta"], ..case("table.fromText", r#"{"separator": "comma"}"#, Setup::Plain, Sel::Para(1)) },
    case("table.quick", r#"{"kind": "tabular"}"#, Setup::Plain, Sel::End(1)),
    case("table.insertRowAbove", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.insertRowBelow", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.insertColumnLeft", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.insertColumnRight", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.deleteRow", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.deleteColumn", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.deleteCells", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.deleteTable", "{}", Setup::Table, Sel::Cell(1, 1)),
    case("table.merge", "{}", Setup::Table, Sel::Range((0, 0), (0, 1))),
    case("table.split", r#"{"columns": 2}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.splitTable", "{}", Setup::Table, Sel::Cell(1, 0)),
    case("table.style", r#"{"style": "Base style"}"#, Setup::TableStyle, Sel::Cell(0, 0)),
    case("table.modifyStyle", r#"{"style": "Base style", "wholeTable": {"fill": "EEEEEE"}}"#, Setup::TableStyle, Sel::Cell(0, 0)),
    case("table.deleteStyle", r#"{"style": "Base style"}"#, Setup::TableStyle, Sel::Cell(0, 0)),
    case("table.look", r#"{"headerRow": false, "bandedRows": false, "firstColumn": true}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.shading", r#"{"color": "FFCC00"}"#, Setup::Table, Sel::Range((0, 0), (1, 1))),
    case("table.borders", r#"{"kind": "all", "width": 2.0, "color": "FF0000"}"#, Setup::Table, Sel::Range((0, 0), (2, 2))),
    case("table.cellAlign", r#"{"value": "bottomRight"}"#, Setup::Table, Sel::Range((0, 0), (1, 1))),
    case("table.textDirection", r#"{"value": "up"}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.autofit", r#"{"mode": "fixed"}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.distributeColumns", "{}", Setup::TableUneven, Sel::Range((0, 0), (0, 2))),
    case("table.distributeRows", "{}", Setup::Table, Sel::Range((0, 0), (2, 0))),
    case("table.columnWidth", r#"{"width": 120.0}"#, Setup::Table, Sel::Cell(0, 1)),
    case("table.rowHeight", r#"{"height": 40.0, "rule": "exact"}"#, Setup::Table, Sel::Cell(1, 0)),
    case("table.repeatHeader", r#"{"value": true}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.altText", r#"{"title": "Plan", "text": "A plan table"}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.sort", r#"{"column": 0}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.toText", r#"{"separator": "tab"}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.borderPainter", r#"{"kind": "outside", "width": 1.5, "color": "00AA00"}"#, Setup::Table, Sel::Range((0, 0), (2, 2))),
    case("table.cellMargins", r#"{"top": 4.0, "left": 8.0}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.rtl", r#"{"value": true}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.properties", r#"{"align": "center", "widthPct": 80}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.newStyle", r#"{"name": "Plan style", "headerRow": {"fill": "DDEEFF", "bold": true}}"#, Setup::Table, Sel::Cell(0, 0)),
    case("table.formula", r#"{"formula": "=SUM(ABOVE)"}"#, Setup::Table, Sel::Cell(2, 2)),
    drag("table.resizeDrag", Params::ResizeDrag),
    drag("table.moveDrag", Params::MoveDrag),
    drag("table.draw", Params::Draw),
    drag("table.eraser", Params::Eraser),
    drag("table.insertAt", Params::InsertAt),
    drag("table.fitColumn", Params::FitColumn),
];

/// The picture commands.
const PICTURE_CASES: &[Case] = &[
    case("picture.size", r#"{"width": 80.0, "height": 40.0, "lockAspect": false}"#, Setup::Picture, Sel::Picture),
    case("picture.crop", r#"{"left": 0.1, "top": 0.2}"#, Setup::Picture, Sel::Picture),
    case("arrange.wrap", r#"{"wrap": "square"}"#, Setup::Picture, Sel::Picture),
    case("arrange.position", r#"{"preset": "topRight"}"#, Setup::Picture, Sel::Picture),
    case("arrange.bounds", r#"{"width": 90.0, "height": 45.0}"#, Setup::Picture, Sel::Picture),
    case("arrange.rotate", r#"{"direction": "right"}"#, Setup::Picture, Sel::Picture),
    case("arrange.rotation", r#"{"degrees": 30.0}"#, Setup::Picture, Sel::Picture),
    case("picture.altText", r#"{"text": "A pixel", "title": "Pixel"}"#, Setup::Picture, Sel::Picture),
    Case { redraws: true, ..case("picture.border", r#"{"color": "FF0000", "width": 6}"#, Setup::Picture, Sel::Picture) },
    case("arrange.wrapText", r#"{"side": "left"}"#, Setup::PictureFloating, Sel::Picture),
    case("arrange.moveWithText", r#"{"value": false}"#, Setup::PictureFloating, Sel::Picture),
    case("arrange.align", r#"{"value": "right"}"#, Setup::Picture, Sel::Picture),
    case("arrange.bringForward", "{}", Setup::Picture, Sel::Picture),
    case("arrange.sendBackward", "{}", Setup::Picture, Sel::Picture),
    Case { redraws: true, ..case("picture.style", r#"{"style": "rounded"}"#, Setup::Picture, Sel::Picture) },
    Case { redraws: true, ..case("picture.effects", r#"{"effect": "blur"}"#, Setup::Picture, Sel::Picture) },
    case("picture.reset", "{}", Setup::PictureEdited, Sel::Picture),
];

/// The first table of a document.
fn table_at(d: &Document) -> Option<usize> {
    d.body.iter().position(|b| b.as_table().is_some())
}

fn tables(d: &Document) -> Vec<Table> {
    d.body.iter().filter_map(|b| b.as_table()).cloned().collect()
}

/// Every inline object of every body paragraph, in order.
fn objects(d: &Document) -> Vec<InlineObject> {
    d.body.iter().filter_map(|b| b.as_para()).flat_map(|p| p.objects.clone()).collect()
}

fn cell_pos(ti: usize, r: usize, c: usize) -> Pos {
    Pos::new(StoryRef::Body, Path(vec![ti as u32, r as u32, c as u32, 0]), 0)
}

/// Type `text` at the end of the paragraph whose text starts with `start`.
fn type_in(e: &mut Ed, start: &str, text: &str) {
    let i = e.s.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.text.starts_with(start))).expect("the paragraph is there");
    e.end_of(i);
    assert!(e.run("text.insert", json!({"text": text})), "typing {text}");
}

/// Put the room in the case's starting state, through the holder's own commands.
fn prepare(room: &Room, eds: &mut [&mut Ed], setup: Setup) {
    match setup {
        Setup::Plain => {}
        Setup::Table | Setup::TableStyle | Setup::TableUneven => {
            eds[0].caret(1, 0);
            assert!(eds[0].run("insert.table", json!({"rows": 3, "cols": 3})));
            settle(room, eds);
            let ti = table_at(&eds[0].s.doc).expect("the table");
            for r in 0..3 {
                for c in 0..3 {
                    eds[0].s.sel = Selection { anchor: cell_pos(ti, r, c), focus: cell_pos(ti, r, c) };
                    let text = format!("{}{}", ["z", "m", "a"][r], c + 1);
                    assert!(eds[0].run("text.insert", json!({"text": text})), "filling a cell");
                    settle(room, eds);
                }
            }
            if setup == Setup::TableStyle {
                eds[0].s.sel = Selection { anchor: cell_pos(ti, 0, 0), focus: cell_pos(ti, 0, 0) };
                // A new style is applied to the table; the second one leaves the first free to apply.
                for name in ["Base style", "Other style"] {
                    assert!(eds[0].run("table.newStyle", json!({"name": name, "headerRow": {"bold": true}})));
                    settle(room, eds);
                }
            }
            if setup == Setup::TableUneven {
                eds[0].s.sel = Selection { anchor: cell_pos(ti, 0, 0), focus: cell_pos(ti, 0, 0) };
                assert!(eds[0].run("table.columnWidth", json!({"width": 150.0})));
                settle(room, eds);
            }
        }
        Setup::Picture | Setup::PictureEdited | Setup::PictureFloating => {
            eds[0].end_of(0);
            assert!(eds[0].run("insert.picture", json!({"data": PIXEL})));
            settle(room, eds);
            if setup == Setup::PictureFloating {
                select(eds[0], Sel::Picture);
                assert!(eds[0].run("arrange.wrap", json!({"wrap": "square"})));
                settle(room, eds);
            }
            if setup == Setup::PictureEdited {
                select(eds[0], Sel::Picture);
                assert!(eds[0].run("picture.crop", json!({"left": 0.2, "width": 30.0, "height": 20.0})));
                settle(room, eds);
            }
        }
    }
}

fn select(a: &mut Ed, sel: Sel) {
    let ti = table_at(&a.s.doc);
    match sel {
        Sel::End(n) => a.end_of(n),
        Sel::Para(n) => {
            let len = a.s.doc.body[n].as_para().unwrap().text.len();
            a.s.sel = Selection { anchor: Pos::body(n, 0), focus: Pos::body(n, len) };
        }
        Sel::Cell(r, c) => {
            let p = cell_pos(ti.expect("a table"), r, c);
            a.s.sel = Selection { anchor: p.clone(), focus: p };
        }
        Sel::Range((r0, c0), (r1, c1)) => {
            let ti = ti.expect("a table");
            a.s.sel = Selection { anchor: cell_pos(ti, r0, c0), focus: cell_pos(ti, r1, c1) };
        }
        Sel::Picture => {
            let (pi, at) =
                a.s.doc
                    .body
                    .iter()
                    .enumerate()
                    .find_map(|(i, b)| b.as_para().and_then(|p| p.text.find('\u{FFFC}')).map(|at| (i, at)))
                    .expect("a picture");
            a.s.sel = Selection { anchor: Pos::body(pi, at), focus: Pos::body(pi, at + '\u{FFFC}'.len_utf8()) };
        }
    }
}

/// The page coordinates of a gesture on the holder's table, from its layout.
fn gesture(a: &mut Ed, kind: Params) -> Value {
    if let Params::Json(s) = kind {
        return serde_json::from_str(s).unwrap();
    }
    let layout = a.s.layout();
    let rect = |row: usize, cell: usize| {
        layout.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Cell { rect, row: r, cell: c, .. } if *r == row && *c == cell => Some(*rect),
                _ => None,
            })
            .expect("the cell is on page 0")
    };
    let c = rect(0, 0);
    let y = c.y + c.h / 2.0;
    match kind {
        Params::ResizeDrag => json!({"page": 0, "x": c.right() + 1.0, "y": y, "toX": c.right() + 31.0, "toY": y}),
        Params::MoveDrag => {
            // The move handle's centre: 2 pt gap and half its 8 pt square past the table's corner.
            let (hx, hy) = (c.x - 6.0, c.y - 6.0);
            json!({"page": 0, "x": hx, "y": hy, "toX": hx + 50.0, "toY": hy + 30.0})
        }
        Params::Draw => {
            let x = c.x + c.w / 2.0;
            json!({"page": 0, "x0": x, "y0": c.y + 2.0, "x1": x, "y1": c.bottom() - 2.0})
        }
        Params::Eraser => json!({"page": 0, "x": c.right(), "y": y}),
        Params::InsertAt => json!({"page": 0, "x": c.x - 4.0, "y": c.bottom()}),
        Params::FitColumn => json!({"page": 0, "x": c.right(), "y": y}),
        Params::Json(_) => unreachable!(),
    }
}

/// The body parts the step touches, to compare an Undo with the state before.
fn shape(d: &Document) -> (Vec<Table>, Vec<InlineObject>) {
    (tables(d), objects(d))
}

/// The bytes each picture the body shows has, by media key.
fn shown(d: &Document) -> Vec<(String, Vec<u8>)> {
    objects(d)
        .iter()
        .filter_map(|o| match o {
            InlineObject::Image { media, .. } => Some((media.clone(), d.media.get(media).map(|m| m.to_vec()).unwrap_or_default())),
            _ => None,
        })
        .collect()
}

/// Every editor shows the same document and so does the saver's file; for a command that
/// redraws the picture the joiner is held to the pictures the body shows (it never saw the old
/// bitmap the others keep for Reset).
fn same_all(c: &Case, a: &mut Ed, b: &mut Ed, cc: &mut Ed, late: &mut Ed, saver: &mut Ed, what: &str) {
    if c.redraws {
        assert_eq!(shown(&late.s.doc), shown(&a.s.doc), "{what}: the joiner shows the same pictures");
        assert_eq!(late.le.drift(&late.s), None, "{what}: the joiner shows its replica");
        assert_all_same(&mut [a, b, cc, saver], 3, what);
    } else {
        assert_all_same(&mut [a, b, cc, late, saver], 4, what);
    }
}

/// The document the saver's file holds, read back.
fn saved_doc(saver: &mut Ed) -> Document {
    let state = saver.le.checkpoint().unwrap();
    let doc = saver.le.document_from_checkpoint(&state).unwrap();
    wordcraft_engine::io::open_bytes("plan.docx", &save_bytes("plan.docx", &doc).unwrap()).unwrap()
}

fn run_case(c: &Case) {
    let id = c.id;
    let room = Room::new(c.paras);
    let (mut a, mut b, mut cc, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
    prepare(&room, &mut [&mut a, &mut b, &mut cc, &mut saver], c.setup);
    assert!(a.le.steps_available(), "{id}: the room takes steps");
    assert_eq!(a.le.class(id), Class::Step, "{id} is a step with tests of its own");
    type_in(&mut b, "Alpha", " b1");
    type_in(&mut cc, "Delta", " c1");
    b.pump();
    select(&mut a, c.sel);
    let params = gesture(&mut a, c.params);
    let before = a.s.doc.clone();
    let ops = room.step_ops();
    let r = a.le.run(&mut a.s, id, &params);
    assert!(r.is_ok(), "{id}: {r:?}");
    // During: the peers type before the step reaches them.
    type_in(&mut b, "Alpha", " b2");
    type_in(&mut cc, "Delta", " c2");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
    assert!(shape(&a.s.doc) != shape(&before) || a.s.doc.changed_outside_body(&before).is_some(), "{id} changed the document");
    type_in(&mut b, "Alpha", " b3");
    type_in(&mut cc, "Delta", " c3");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
    assert!(!room.held(), "{id}: the lock went back");
    assert!(a.le.take_step_failures().is_empty(), "{id}: the step happened");
    assert_eq!(room.step_ops(), ops + 1, "{id}: one op, one gesture");
    let t = texts(&a.s.doc).join("|");
    assert!(["b1", "b2", "b3", "c1", "c2", "c3"].iter().all(|w| t.contains(w)), "{id}: every keystroke is kept: {t}");
    // The saved file, reopened, equals the holder's document, and so do all the editors.
    assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver], 3, id);
    // A joiner after the step, before the save.
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    same_all(c, &mut a, &mut b, &mut cc, &mut late, &mut saver, &format!("{id}: a joiner"));
    // Undo (rows 15-17): the step goes back as one step and every editor follows.
    let after = a.s.doc.clone();
    assert!(a.run("edit.undo", json!({})), "{id}: undo");
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    assert!(a.le.take_step_failures().is_empty(), "{id}: the Undo happened");
    assert_eq!(shape(&a.s.doc), shape(&before), "{id}: the body parts are back");

    // The redrawn bitmap stays in the media table after its Undo, unreferenced.
    let outside = a.s.doc.changed_outside_body(&before).filter(|k| !(c.redraws && *k == "media"));
    assert_eq!(outside, None, "{id}: the style sheet and settings are back");
    same_all(c, &mut a, &mut b, &mut cc, &mut late, &mut saver, &format!("{id}: after Undo"));
    settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
    // A bitmap an Undo left unreferenced is not written to the file.
    let saved = saved_doc(&mut saver);
    let shown_keys: std::collections::BTreeSet<String> = shown(&saved).into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        saved.media.keys().cloned().collect::<std::collections::BTreeSet<_>>(),
        shown_keys,
        "{id}: the file holds the pictures the body shows, no orphan"
    );
    if a.le.step_history_can(true) {
        assert!(a.run("edit.redo", json!({})), "{id}: redo");
        settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver, &mut late]);
        assert!(a.le.take_step_failures().is_empty(), "{id}: the Redo happened");
        assert_eq!(shape(&a.s.doc), shape(&after), "{id}: Redo brings the step back");
        same_all(c, &mut a, &mut b, &mut cc, &mut late, &mut saver, &format!("{id}: after Redo"));
    }
}

/// Run the cases, each on its own, and fail once with every case that did not pass.
fn run_all(cases: &[Case], only: Option<&str>) {
    let mut failed = Vec::new();
    for c in cases.iter().filter(|c| only.is_none_or(|o| o == c.id)) {
        if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_case(c))) {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default();
            failed.push(format!("{}: {why}", c.id));
        }
    }
    assert!(failed.is_empty(), "{} cases failed:\n{}", failed.len(), failed.join("\n"));
}

#[test]
fn table_steps_converge_while_two_peers_type() {
    let only = std::env::var("WORDCRAFT_W4C_ONLY").ok();
    run_all(TABLE_CASES, only.as_deref());
}

#[test]
fn picture_steps_converge_while_two_peers_type() {
    let only = std::env::var("WORDCRAFT_W4C_ONLY").ok();
    run_all(PICTURE_CASES, only.as_deref());
}

/// Commands of the family that stay generic steps (covered by the sweep only), with the reason.
const LEFT_GENERIC: &[(&str, &str)] = &[
    // They draw the bitmap again, as `picture.border` (a Step, with its own cases) does: a new
    // `media/<key>` in the step, the same 4 MiB limit. They are not in the 6.2 row and have no
    // case of their own yet; they run as generic steps, covered by the registry sweep only.
    ("picture.corrections", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.color", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.compress", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.iconColor", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.removeBackground", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.transparency", "kept Generic: redraws the bitmap like picture.border (same 4 MiB limit), no case of its own yet"),
    ("picture.change", "brings a new picture, not in the 6.2 row"),
    // Groups and copies of drawing objects: phase 3 (shapes and canvases), each family needs
    // its own check.
    ("arrange.group", "drawing objects, phase 3"),
    ("arrange.ungroup", "drawing objects, phase 3"),
    ("arrange.copyTo", "copies an object with its media, not in the 6.2 row"),
    ("arrange.selectionPane", "drawing objects, phase 3"),
    // The window runs it once for every key repeat of an arrow key (objects.rs), so a held key
    // would be about 30 steps a second. A step only once the window coalesces the repeats.
    ("arrange.nudge", "fires once per key repeat, not once per gesture"),
];

/// Every registered table, picture and arrange command is in exactly one place: a step with its
/// test here, a command that changes nothing, or named in [`LEFT_GENERIC`] with the reason.
#[test]
fn every_table_and_picture_command_is_accounted_for() {
    let registry = wordcraft_engine::cmd::registry();
    let tested: Vec<&str> = TABLE_CASES.iter().chain(PICTURE_CASES).map(|c| c.id).collect();
    let mut wrong = Vec::new();
    for spec in registry.all() {
        let id = spec.id;
        if !["table", "picture", "arrange"].contains(&id.split('.').next().unwrap_or("")) {
            continue;
        }
        let class = wordcraft_live::class_of(&registry, id);
        let left = LEFT_GENERIC.iter().any(|(l, _)| *l == id);
        let ok = if tested.contains(&id) {
            class == Class::Step && !left
        } else if class == Class::View {
            !spec.mutates
        } else {
            class == Class::Generic && left
        };
        if !ok {
            wrong.push(format!("{id}: {class:?}"));
        }
    }
    assert!(wrong.is_empty(), "not accounted for: {wrong:?}");
}

/// Commands run in sequence by two holders with two other editors typing between and during
/// them; then a late joiner. Each seed runs every command of the sweep once, in its own order,
/// putting the table or the picture back when an earlier command removed it. Every command must
/// have run (and been taken by the room) at least once over the seeds, and no step may fail.
/// Seeds from `WORDCRAFT_W4C_SEEDS` (a count), 24 by default.
#[test]
fn table_and_picture_sequences_converge() {
    let seeds: u64 = std::env::var("WORDCRAFT_W4C_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(24);
    let from: u64 = std::env::var("WORDCRAFT_W4C_SEED_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let pool: Vec<&Case> =
        TABLE_CASES.iter().filter(|c| matches!(c.setup, Setup::Table | Setup::TableStyle | Setup::TableUneven)).chain(PICTURE_CASES).collect();
    let mut ran: std::collections::BTreeMap<&str, usize> = pool.iter().map(|c| (c.id, 0)).collect();
    let mut unexpected: Vec<String> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    // What each editor's steps came to: successes counted per command, anything else kept.
    let mut tally = |eds: &mut [Ed], ran: &mut std::collections::BTreeMap<&str, usize>, count: bool| {
        for e in eds.iter_mut() {
            for o in e.le.take_step_outcomes() {
                match o {
                    StepOutcome::Ran(r) => match r.result {
                        Ok(_) if count => {
                            if let Some(n) = ran.get_mut(r.command.as_str()) {
                                *n += 1;
                            }
                        }
                        Ok(_) => {}
                        Err(err) => refused.push(format!("{}: {err}", r.command)),
                    },
                    // A gesture whose cell another holder removed while it waited does nothing.
                    StepOutcome::Failed { command, why: StepFailure::TargetGone, .. } => refused.push(format!("{command}: target gone")),
                    StepOutcome::Failed { command, why, .. } | StepOutcome::TakenBack { command, why, .. } => {
                        unexpected.push(format!("{command}: {}", why.code()))
                    }
                    StepOutcome::UndoReset { .. } => unexpected.push("undo reset".into()),
                }
            }
        }
    };
    for seed in from..seeds {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta epsilon", ""]);
        let mut eds: Vec<Ed> = ["alice", "bob", "carol", "dan", SERVICE_UID].iter().map(|u| room.open(u)).collect();
        let prepare_all = |eds: &mut Vec<Ed>, setup: Setup| {
            let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
            settle(&room, &mut refs);
            prepare(&room, &mut refs, setup);
        };
        prepare_all(&mut eds, Setup::TableStyle);
        prepare_all(&mut eds, Setup::Picture);
        tally(&mut eds, &mut ran, false);
        let mut rng = Rng(seed);
        let mut order: Vec<usize> = (0..pool.len()).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i + 1));
        }
        for ci in order {
            let c = pool[ci];
            let k = rng.below(2);
            // A command queued behind another runs at its turn with whatever is selected then:
            // this sweep issues one when the holder's last step is over.
            for _ in 0..40 {
                if eds[k].le.holding().is_none() && eds[k].le.step_waiting().is_none() {
                    break;
                }
                for e in eds.iter_mut() {
                    e.pump();
                }
                room.clock.add(15.0);
            }
            // The state the command needs: a table (or a picture) an earlier command removed.
            let has_table = table_at(&eds[k].s.doc).is_some();
            let has_picture = eds[k].s.doc.body.iter().filter_map(|b| b.as_para()).any(|p| p.text.contains('\u{FFFC}'));
            if matches!(c.sel, Sel::Cell(..) | Sel::Range(..)) && !has_table {
                // What ran so far counts; what the repair runs does not.
                tally(&mut eds, &mut ran, true);
                prepare_all(&mut eds, Setup::Table);
                tally(&mut eds, &mut ran, false);
            }
            if matches!(c.sel, Sel::Picture) && !has_picture {
                tally(&mut eds, &mut ran, true);
                prepare_all(&mut eds, Setup::Picture);
                tally(&mut eds, &mut ran, false);
            }
            // Someone else types, before and during.
            for (who, start) in [(2, "Alpha"), (3, "Delta")] {
                if rng.below(2) == 0 {
                    type_in(&mut eds[who], start, "t");
                }
            }
            let e = &mut eds[k];
            let dims =
                table_at(&e.s.doc).and_then(|ti| e.s.doc.body[ti].as_table().map(|t| (t.rows.len(), t.rows.first().map_or(0, |r| r.cells.len()))));
            let sel = match (c.sel, dims) {
                (Sel::Cell(..), Some((rows, cols))) if rows > 0 && cols > 0 => Sel::Cell(rng.below(rows), rng.below(cols)),
                (Sel::Range(..), Some((rows, cols))) if rows > 0 && cols > 0 => {
                    Sel::Range((rng.below(rows), rng.below(cols)), (rng.below(rows), rng.below(cols)))
                }
                (s, _) => s,
            };
            // The drag commands aim at the first cell, whatever is selected.
            let sel = if matches!(c.params, Params::Json(_)) { sel } else { Sel::Cell(0, 0) };
            select(e, sel);
            let params = gesture(e, c.params);
            let _ = e.le.run(&mut e.s, c.id, &params);
            for _ in 0..rng.below(3) {
                for e in eds.iter_mut() {
                    e.pump();
                }
                room.clock.add(15.0);
            }
        }
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room, &mut refs);
        tally(&mut eds, &mut ran, true);
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        // The joiner is held to what the body shows: it never saw the bitmaps a redrawn picture
        // replaced (see `Case::redraws`).
        let late = refs.pop().unwrap();
        assert_all_same(&mut refs, 4, &format!("seed {seed}"));
        let first = &refs[0];
        assert_eq!(texts(&late.s.doc), texts(&first.s.doc), "seed {seed}: the joiner's text");
        assert_eq!(tables(&late.s.doc), tables(&first.s.doc), "seed {seed}: the joiner's tables");
        assert_eq!(objects(&late.s.doc), objects(&first.s.doc), "seed {seed}: the joiner's objects");
        assert_eq!(shown(&late.s.doc), shown(&first.s.doc), "seed {seed}: the joiner's pictures");
        assert_eq!(late.s.doc.changed_outside_body(&first.s.doc).filter(|k| *k != "media"), None, "seed {seed}: the joiner outside the body");
    }
    eprintln!("W4C sweep: ran {ran:?}; refused by the command: {}", refused.len());
    assert!(unexpected.is_empty(), "steps that did not happen: {unexpected:?}");
    let never: Vec<&&str> = ran.iter().filter(|(_, n)| **n == 0).map(|(id, _)| id).collect();
    assert!(never.is_empty(), "commands the sweep never ran to the end: {never:?} (refused: {refused:?})");
}

/// The 4 MiB step cap and the missing blob store in the hosts (design 12): the geometry commands
/// of a picture that came with the file carry no bytes (the file's media is every editor's
/// already), so they are small steps whatever the picture's size. Only a command that draws the
/// picture again (border, style, effects, corrections, colour, transparency, background,
/// compress, change) puts a new bitmap into its step, and one over the cap fails as too large.
#[test]
fn geometry_steps_on_a_large_picture_from_the_file_carry_no_bytes() {
    let mut big = wordcraft_engine::cmd::insert::base64_decode(PIXEL).unwrap();
    big.resize(5 * 1024 * 1024, 0);
    let mut s = Session::new(plain(&PARAS_OF_FILE));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 0) };
    s.run("insert.picture", &json!({"data": wordcraft_engine::cmd::insert::base64_encode(&big)})).unwrap();
    let mut room = Room::new(&PARAS_OF_FILE);
    room.bytes = save_bytes("plan.docx", &s.doc).unwrap();
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(a.s.doc.media.values().any(|m| m.len() > 4 * 1024 * 1024), "the file's picture is over the cap");
    for (id, params) in [
        ("picture.size", json!({"width": 80.0, "height": 40.0, "lockAspect": false})),
        ("picture.crop", json!({"left": 0.1})),
        ("arrange.rotate", json!({"direction": "right"})),
        ("arrange.wrap", json!({"wrap": "square"})),
        ("picture.altText", json!({"text": "A big one"})),
    ] {
        select(&mut a, Sel::Picture);
        let r = a.le.run(&mut a.s, id, &params);
        assert!(r.is_ok(), "{id}: {r:?}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}: not too large");
    }
    assert_eq!(room.step_ops(), 5);
    assert!(room.largest_op() < 64 * 1024, "no op carries the picture ({} bytes)", room.largest_op());
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a large picture from the file");
}

const PARAS_OF_FILE: [&str; 3] = ["Alpha beta", "Gamma", "Delta"];

/// Review I-1: a mouse gesture is kept to what it hit. The holder's drag waits for another
/// editor's step that moves the page (new margins); when it runs, the table is somewhere else on
/// the page, and the drag must still change the column, cell or border it was made on: the table
/// ends up as when the same drag is made after that step.
#[test]
fn a_drag_that_waits_keeps_to_the_table_it_hit() {
    let drags = [Params::ResizeDrag, Params::MoveDrag, Params::Draw, Params::Eraser, Params::InsertAt, Params::FitColumn];
    let id_of = |p: Params| match p {
        Params::ResizeDrag => "table.resizeDrag",
        Params::MoveDrag => "table.moveDrag",
        Params::Draw => "table.draw",
        Params::Eraser => "table.eraser",
        Params::InsertAt => "table.insertAt",
        Params::FitColumn => "table.fitColumn",
        Params::Json(_) => unreachable!(),
    };
    let margins = json!({"top": 136, "bottom": 72, "left": 120, "right": 72});
    let mut failed = Vec::new();
    for kind in drags {
        let id = id_of(kind);
        let go = |wait: bool| {
            let room = Room::new(PARAS);
            let (mut a, mut b, mut cc, mut saver) = (room.open("alice"), room.open("bob"), room.open("carol"), room.open(SERVICE_UID));
            settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
            prepare(&room, &mut [&mut a, &mut b, &mut cc, &mut saver], Setup::Table);
            select(&mut a, Sel::Cell(0, 0));
            let (cell_before, params) = (first_cell_x(&mut a), gesture(&mut a, kind));
            b.caret(0, 0);
            let r = b.le.run(&mut b.s, "layout.margins", &margins).unwrap();
            assert!(is_pending(&r), "{r}");
            b.pump();
            if !wait {
                settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
                let params = gesture(&mut a, kind);
                select(&mut a, Sel::Cell(0, 0));
                assert!(a.le.run(&mut a.s, id, &params).is_ok());
            } else {
                select(&mut a, Sel::Cell(0, 0));
                let r = a.le.run(&mut a.s, id, &params).unwrap();
                assert!(is_pending(&r), "the drag waits for Bob's step: {r}");
            }
            settle(&room, &mut [&mut a, &mut b, &mut cc, &mut saver]);
            assert_ne!(first_cell_x(&mut a), cell_before, "{id}: the page moved");
            assert!(a.le.take_step_failures().is_empty(), "{id}: the drag happened");
            assert_all_same(&mut [&mut a, &mut b, &mut cc, &mut saver], 3, id);
            tables(&a.s.doc)
        };
        let (waited, direct) = (go(true), go(false));
        if waited != direct {
            failed.push(id);
        }
    }
    assert!(failed.is_empty(), "these drags hit something else after the page moved: {failed:?}");
}

fn first_cell_x(a: &mut Ed) -> f32 {
    let layout = a.s.layout();
    layout.pages[0].items.iter().find_map(|it| if let Placed::Cell { rect, .. } = it { Some(rect.x + rect.y) } else { None }).unwrap()
}

/// A drag whose table another editor deleted while it waited does nothing and says so.
#[test]
fn a_drag_whose_table_is_gone_does_nothing_and_says_so() {
    let room = Room::new(PARAS);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    prepare(&room, &mut [&mut a, &mut b, &mut saver], Setup::Table);
    select(&mut a, Sel::Cell(0, 0));
    let params = gesture(&mut a, Params::ResizeDrag);
    select(&mut b, Sel::Cell(1, 1));
    let r = b.le.run(&mut b.s, "table.deleteTable", &json!({})).unwrap();
    assert!(is_pending(&r), "{r}");
    b.pump();
    select(&mut a, Sel::Cell(0, 0));
    let r = a.le.run(&mut a.s, "table.resizeDrag", &params).unwrap();
    assert!(is_pending(&r), "{r}");
    let ops = room.step_ops();
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    assert!(table_at(&a.s.doc).is_none(), "Bob's delete went through");
    let outcomes = a.le.take_step_outcomes();
    assert_eq!(failures(&outcomes), vec![StepFailure::TargetGone], "{outcomes:?}");
    assert_eq!(StepFailure::TargetGone.text_key(None), wordcraft_live::failure::STEP_TARGET_GONE, "the notice the user reads");
    assert!(!wordcraft_live::failure::STEP_TARGET_GONE.contains("try again"), "retrying cannot help");
    assert_eq!(room.step_ops(), ops + 1, "only Bob's step was ordered");
    assert!(!room.held(), "the lock went back");
    assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, "a drag at a deleted table");
}

// ---------------------------------------------------------------------------------------------
// Review I-2 and I-3: pictures that are drawn again, over the step cap and for Reset Picture.

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A `w` x `h` RGB PNG of noise, in stored (uncompressed) deflate blocks: about `3 * w * h`
/// bytes, and still that big when an editor draws it again.
fn noise_png(w: u32, h: u32) -> Vec<u8> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for _ in 0..h {
        raw.extend(std::iter::repeat_n(0u8, 1));
        for _ in 0..w * 3 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            raw.push((seed >> 24) as u8);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut s2) = (1u32, 0u32);
    for b in &raw {
        a = (a + u32::from(*b)) % 65521;
        s2 = (s2 + a) % 65521;
    }
    z.extend_from_slice(&((s2 << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    png
}

/// A room whose file holds the picture `png`, its editors with no blob store (as the hosts are
/// today: values go inline up to the step cap).
fn room_with_file_picture(png: &[u8]) -> (Room, Ed, Ed, Ed) {
    let mut s = Session::new(plain(&PARAS_OF_FILE));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 0) };
    s.run("insert.picture", &json!({"data": wordcraft_engine::cmd::insert::base64_encode(png)})).unwrap();
    let mut room = Room::new(&PARAS_OF_FILE);
    room.bytes = save_bytes("plan.docx", &s.doc).unwrap();
    let none = || -> Arc<dyn BlobStore + Send + Sync> { Arc::new(wordcraft_live::extras::NoBlobs) };
    let (mut a, mut b, mut saver) = (room.open_with("alice", none()), room.open_with("bob", none()), room.open_with(SERVICE_UID, none()));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    (room, a, b, saver)
}

const REDRAWS: &[(&str, &str)] = &[
    ("picture.border", r#"{"color": "FF0000", "width": 6}"#),
    ("picture.style", r#"{"style": "rounded"}"#),
    ("picture.effects", r#"{"effect": "invert"}"#),
];

/// I-2: with no blob store, a picture over the 4 MiB step cap cannot be drawn again: the step is
/// put back whole (no op, the lock released, every editor as it was) and the user is told.
#[test]
fn a_redraw_of_a_picture_over_the_cap_is_put_back_whole() {
    let png = noise_png(1100, 1600);
    assert!(png.len() > 4 * 1024 * 1024);
    for (id, params) in REDRAWS {
        let (room, mut a, mut b, mut saver) = room_with_file_picture(&png);
        let before = a.s.doc.clone();
        select(&mut a, Sel::Picture);
        let r = a.le.run(&mut a.s, id, &serde_json::from_str::<Value>(params).unwrap());
        assert!(r.is_ok(), "{id}: {r:?}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        let outcomes = a.le.take_step_outcomes();
        assert_eq!(failures(&outcomes), vec![StepFailure::TooLarge], "{id}: {outcomes:?}");
        assert_eq!(StepFailure::TooLarge.text_key(None), wordcraft_live::failure::STEP_TOO_LARGE, "{id}: the notice the user reads");
        assert_eq!(room.step_ops(), 0, "{id}: no op was ordered");
        assert!(!room.held(), "{id}: the lock went back");
        assert!(a.le.holding().is_none(), "{id}: the holder is free");
        assert_unchanged(&a, &before, &format!("{id}: the holder"));
        assert_unchanged(&b, &before, &format!("{id}: the other editor"));
        assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, id);
    }
}

/// I-2: between 256 KiB and 4 MiB the same redraw goes (inline, as the hosts have no blob store).
#[test]
fn a_redraw_of_a_picture_between_the_inline_limit_and_the_cap_goes() {
    let png = noise_png(600, 600);
    assert!(png.len() > 256 * 1024 && png.len() < 3 * 1024 * 1024, "{}", png.len());
    for (id, params) in REDRAWS {
        let (room, mut a, mut b, mut saver) = room_with_file_picture(&png);
        let before = a.s.doc.clone();
        select(&mut a, Sel::Picture);
        let r = a.le.run(&mut a.s, id, &serde_json::from_str::<Value>(params).unwrap());
        assert!(r.is_ok(), "{id}: {r:?}");
        settle(&room, &mut [&mut a, &mut b, &mut saver]);
        assert!(a.le.take_step_failures().is_empty(), "{id}: not refused");
        assert_eq!(room.step_ops(), 1, "{id}: one op");
        assert_ne!(shown(&a.s.doc), shown(&before), "{id}: the picture is drawn again");
        assert_eq!(shown(&b.s.doc), shown(&a.s.doc), "{id}: the other editor shows it");
        assert!(shown(&b.s.doc).iter().all(|(_, bytes)| bytes.len() > 256 * 1024), "{id}: the bitmap arrived whole");
        assert_all_same(&mut [&mut a, &mut b, &mut saver], 2, id);
    }
}

/// The result of `picture.reset` that `e` ran, once the room is quiet: the command's error text.
fn reset_error(room: &Room, e: &mut Ed, others: &mut [&mut Ed]) -> Option<String> {
    select(e, Sel::Picture);
    let r = e.le.run(&mut e.s, "picture.reset", &json!({}));
    let mut all: Vec<&mut Ed> = others.iter_mut().map(|o| &mut **o).collect();
    all.push(e);
    settle(room, &mut all);
    let direct = match &r {
        Err(wordcraft_engine::CmdError::Failed(m)) => Some(m.clone()),
        _ => None,
    };
    let from_outcomes = e.le.take_step_outcomes().into_iter().find_map(|o| match o {
        StepOutcome::Ran(r) => match r.result {
            Err(wordcraft_engine::CmdError::Failed(m)) => Some(m),
            _ => None,
        },
        _ => None,
    });
    direct.or(from_outcomes)
}

/// I-3: Alice draws a border; Bob (who had the picture) resets it and every editor shows the
/// original again. An editor who joined after the border has no original: its Reset says so and
/// changes nothing, instead of resetting only the crop.
#[test]
fn reset_after_a_peers_redraw_restores_the_original_or_refuses() {
    let room = Room::new(PARAS);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    prepare(&room, &mut [&mut a, &mut b, &mut saver], Setup::Picture);
    let original = shown(&a.s.doc);
    select(&mut a, Sel::Picture);
    assert!(a.run("picture.border", json!({"color": "FF0000", "width": 6})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let bordered = shown(&b.s.doc);
    assert_ne!(bordered, original, "the border drew the picture again");
    // A joiner after the border: no original here.
    let mut late = room.open("late");
    settle(&room, &mut [&mut a, &mut b, &mut saver, &mut late]);
    let ops = room.step_ops();
    let before = late.s.doc.clone();
    let err = reset_error(&room, &mut late, &mut [&mut a, &mut b, &mut saver]);
    assert_eq!(err.as_deref(), Some(wordcraft_engine::cmd::objects::RESET_NO_ORIGINAL), "the joiner is told");
    assert_eq!(room.step_ops(), ops, "nothing was sent");
    assert_eq!(shown(&late.s.doc), shown(&before), "and nothing changed");
    assert_eq!(shown(&a.s.doc), bordered);
    // Bob had the original: his Reset brings it back for everyone.
    let err = reset_error(&room, &mut b, &mut [&mut a, &mut saver, &mut late]);
    assert_eq!(err, None, "Bob can reset");
    assert_eq!(shown(&a.s.doc), original, "Alice shows the original");
    assert_eq!(shown(&b.s.doc), original, "Bob shows it");
    assert_eq!(shown(&late.s.doc), original, "the joiner shows it");
    assert_all_same(&mut [&mut a, &mut b, &mut late, &mut saver], 3, "after Bob's Reset");
    settle(&room, &mut [&mut a, &mut b, &mut late, &mut saver]);
    assert_eq!(shown(&saved_doc(&mut saver)), original, "and so does the saved file");
}

/// R-5: two pictures, one drawn again, the file saved and read back: Reset on the redrawn one
/// restores its own original or refuses, and never turns it into the other picture. The other
/// picture is untouched.
#[test]
fn reset_after_save_and_reopen_never_restores_another_picture() {
    let room = Room::new(PARAS);
    let (mut a, mut b, mut saver) = (room.open("alice"), room.open("bob"), room.open(SERVICE_UID));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    prepare(&room, &mut [&mut a, &mut b, &mut saver], Setup::Picture);
    a.end_of(1);
    let other = wordcraft_engine::cmd::insert::base64_encode(&noise_png(8, 8));
    assert!(a.run("insert.picture", json!({"data": other})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let original = shown(&a.s.doc);
    assert_eq!(original.len(), 2, "two pictures");
    select(&mut a, Sel::Picture);
    assert!(a.run("picture.border", json!({"color": "FF0000", "width": 6})));
    settle(&room, &mut [&mut a, &mut b, &mut saver]);
    let saved = saved_doc(&mut saver);
    let mut s = Session::new(saved);
    select_in(&mut s, 0);
    let reset = s.run("picture.reset", &json!({}));
    let now = shown(&s.doc);
    match reset {
        Ok(_) => assert_eq!(now[0].1, original[0].1, "Reset restored the picture's own original"),
        Err(wordcraft_engine::CmdError::Failed(m)) => assert_eq!(m, wordcraft_engine::cmd::objects::RESET_NO_ORIGINAL),
        Err(e) => panic!("{e:?}"),
    }
    assert_ne!(now[0].1, original[1].1, "never the other picture");
    assert_eq!(now[1].1, original[1].1, "the other picture is untouched");
}

/// The picture in body paragraph `para`, selected in `s`.
fn select_in(s: &mut Session, para: usize) {
    let at = s.doc.body[para].as_para().unwrap().text.find('\u{FFFC}').expect("a picture");
    s.sel = Selection { anchor: Pos::body(para, at), focus: Pos::body(para, at + '\u{FFFC}'.len_utf8()) };
}
