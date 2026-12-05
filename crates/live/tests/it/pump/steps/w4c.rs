//! Lane W4c (design 6.2, wave 1b): table and picture commands as steps, through the pump.
//!
//! A table is an opaque block of the shared body and a picture lives in its paragraph's `"o"`
//! attribute, so these commands need no `extras` key of their own (the table style commands
//! write the style sheet's `style/<id>` keys). For each command the holder runs it while two
//! peers type before, during and after; every editor and the saver's file end up the same; a
//! joiner after the step matches; Undo and Redo of the step go through the step history; the
//! saved file, reopened, equals the holder's document.

use wordcraft_doc::{Block, InlineObject, Table};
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
    case("arrange.nudge", r#"{"dx": 12.0, "dy": 6.0}"#, Setup::PictureFloating, Sel::Picture),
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
                select(&mut eds[0], Sel::Picture);
                assert!(eds[0].run("arrange.wrap", json!({"wrap": "square"})));
                settle(room, eds);
            }
            if setup == Setup::PictureEdited {
                select(&mut eds[0], Sel::Picture);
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
    // They rewrite the picture's pixels: the step brings new media bytes (a new `media/<key>`
    // entry), which over the 4 MiB step cap fail as too large, there being no blob store in the
    // hosts yet. Not in the §6.2 row; the sweep covers them.
    ("picture.corrections", "new pixels"),
    ("picture.color", "new pixels"),
    ("picture.compress", "new pixels"),
    ("picture.iconColor", "new pixels"),
    ("picture.removeBackground", "new pixels"),
    ("picture.transparency", "new pixels"),
    ("picture.change", "a new picture"),
    // Groups and copies of drawing objects: phase 3 (shapes and canvases), each family needs
    // its own check.
    ("arrange.group", "drawing objects"),
    ("arrange.ungroup", "drawing objects"),
    ("arrange.copyTo", "copies an object, with its media"),
    ("arrange.selectionPane", "drawing objects"),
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
/// them; then a late joiner. Seeds from `WORDCRAFT_W4C_SEEDS` (a count), 24 by default.
#[test]
fn table_and_picture_sequences_converge() {
    let seeds: u64 = std::env::var("WORDCRAFT_W4C_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(24);
    let from: u64 = std::env::var("WORDCRAFT_W4C_SEED_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let pool: Vec<&Case> =
        TABLE_CASES.iter().filter(|c| matches!(c.setup, Setup::Table | Setup::TableStyle | Setup::TableUneven)).chain(PICTURE_CASES).collect();
    let mut ran = 0;
    for seed in from..seeds {
        let room = Room::new(&["Alpha beta", "Gamma", "Delta epsilon", ""]);
        let mut eds: Vec<Ed> = ["alice", "bob", "carol", "dan", SERVICE_UID].iter().map(|u| room.open(u)).collect();
        {
            let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
            settle(&room, &mut refs);
            prepare(&room, &mut refs, Setup::Table);
            prepare(&room, &mut refs, Setup::Picture);
        }
        let ops0 = room.step_ops();
        let mut rng = Rng(seed);
        let mut steps = 0;
        for _ in 0..60 {
            let k = rng.below(4);
            match rng.below(4) {
                0 if k < 2 => {
                    let c = pool[rng.below(pool.len())];
                    // A command queued behind another runs at its turn with whatever is selected
                    // then: this sweep issues one when the holder's last step is over.
                    for _ in 0..40 {
                        if eds[k].le.holding().is_none() && eds[k].le.step_waiting().is_none() {
                            break;
                        }
                        for e in eds.iter_mut() {
                            e.pump();
                        }
                        room.clock.add(15.0);
                    }
                    let e = &mut eds[k];
                    let dims = table_at(&e.s.doc)
                        .and_then(|ti| e.s.doc.body[ti].as_table().map(|t| (t.rows.len(), t.rows.first().map_or(0, |r| r.cells.len()))));
                    let has_picture = e.s.doc.body.iter().filter_map(|b| b.as_para()).any(|p| p.text.contains('\u{FFFC}'));
                    let sel = match (c.sel, dims) {
                        (Sel::Picture, _) if !has_picture => continue,
                        (Sel::Cell(..) | Sel::Range(..), None) => continue,
                        (Sel::Cell(..), Some((rows, cols))) if rows > 0 && cols > 0 => Sel::Cell(rng.below(rows), rng.below(cols)),
                        (Sel::Range(..), Some((rows, cols))) if rows > 0 && cols > 0 => {
                            Sel::Range((rng.below(rows), rng.below(cols)), (rng.below(rows), rng.below(cols)))
                        }
                        (s, _) => s,
                    };
                    select(e, sel);
                    if matches!(c.params, Params::Json(_)) || dims.is_some() {
                        let params = gesture(e, c.params);
                        let _ = e.le.run(&mut e.s, c.id, &params);
                        steps += 1;
                    }
                }
                1 | 2 => {
                    let e = &mut eds[k];
                    let paras: Vec<usize> = e.s.doc.body.iter().enumerate().filter(|(_, b)| matches!(***b, Block::Para(_))).map(|(i, _)| i).collect();
                    let para = paras[rng.below(paras.len())];
                    e.end_of(para);
                    let _ = e.le.run(&mut e.s, "text.insert", &json!({"text": "t"}));
                }
                _ => {
                    eds[k].pump();
                    room.clock.add(15.0);
                }
            }
        }
        let _ = steps;
        let mut late = room.open("late");
        let mut refs: Vec<&mut Ed> = eds.iter_mut().collect();
        refs.push(&mut late);
        settle(&room, &mut refs);
        ran += room.step_ops() - ops0;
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
    eprintln!("W4C sweep: {} steps in {} seeds", ran, seeds - from);
    assert!(ran >= 2 * (seeds - from) as usize, "the sweep ran its commands as steps ({ran})");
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
