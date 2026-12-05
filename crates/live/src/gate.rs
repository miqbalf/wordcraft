//! How live editing runs each command: shared as it goes, or as a step.
//!
//! Nothing is left out. A command whose edit the body mapping shares on its own
//! ([`SHAREABLE`](crate::SHAREABLE)) runs at once, as before. Every other command that changes
//! the document runs as a **step**: a short room-wide lock (scope `doc/step`), the command run
//! once on the whole document, and its change (body ops plus `extras` values, see
//! [`crate::extras`]) sent as one ordered op. The difference between [`Class::Step`] and
//! [`Class::Generic`] is only how well it is known: a `Step` command has its own convergence and
//! saved-file tests (lanes W4a-d add them, each in its own block of [`STEP`]); a `Generic` one
//! is covered by the command sweep alone. Both run the same way.
//!
//! A command that changes nothing (`CommandSpec::mutates` false) is [`Class::View`] and always
//! runs.

use wordcraft_engine::Registry;

/// How live editing runs a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// Changes nothing: runs at once, live or not.
    View,
    /// Its edit is shared as it goes ([`SHAREABLE`](crate::SHAREABLE)).
    Shared,
    /// Runs as a step and has tests of its own ([`STEP`]).
    Step,
    /// Runs as a step whose command may take longer than the usual lease ([`STEP_SLOW`]): the
    /// relay gives it the long lease.
    StepSlow,
    /// Runs as a step through the generic before/after difference; covered by the sweep.
    Generic,
}

impl Class {
    /// Whether the command runs as a step.
    pub fn is_step(self) -> bool {
        matches!(self, Class::Step | Class::StepSlow | Class::Generic)
    }
}

/// Commands classed as steps with their own tests. Each command lane keeps its rows in its own
/// block, so merges stay trivial. A command here that is also in
/// [`SHAREABLE`](crate::SHAREABLE) is shared: the shared list wins.
pub const STEP: &[&str] = &[
    // W1: the first commands the exclusive-steps design names (page numbers, headers and
    // footers, page setup, lists, tables, styles), tested in `tests/it/step.rs`.
    // insert.pageNumber with position "current" only inserts a PAGE field in the body, but it stays
    // a step (W4a M-9, integration lane): a field is an inline object that phase 1 does not share
    // (see SHAREABLE: "inline objects other than ... body pictures"), so the shareable checks do
    // not accept it, and insert.pageField, the same field by another command, is a step in W4d.
    "insert.pageNumber",
    "insert.header",
    "insert.footer",
    "layout.margins",
    "layout.orientation",
    "layout.size",
    "layout.columns",
    "layout.break",
    "para.bullets",
    "para.numbering",
    "insert.table",
    "styles.create",
    "styles.modify",
    // W4a: layout and page numbers.
    // (insert.pageNumber and layout.margins, orientation, size, columns, break are W1 rows above;
    // layout.fitOnePage is in STEP_SLOW; layout.section and layout.manualHyphenation change
    // nothing, so they are View.)
    "layout.pageNumberFormat",
    "layout.lineNumbers",
    "layout.hyphenation",
    "layout.pageSetup",
    "layout.verticalAlign",
    "layout.sectionRtl",
    "layout.textDirection",
    "layout.differentFirstPage",
    "layout.differentOddEven",
    "layout.documentGrid",
    // Clears a section's header or footer reference (kind `headers`, design 6.2 wave 1c).
    "layout.linkToPrevious",
    // W4b: lists (para.bullets and para.numbering are in the W1 block above). Their numbering
    // definitions travel as the num/a/ID, num/n/ID and num/_order extras values.
    "para.multilevel",
    "para.restartNumbering",
    "para.setNumberingValue",
    "list.multilevelPreset",
    // W4b end.
    // W4c: tables and pictures.
    "table.fromText",
    "table.quick",
    "table.insertRowAbove",
    "table.insertRowBelow",
    "table.insertColumnLeft",
    "table.insertColumnRight",
    "table.deleteRow",
    "table.deleteColumn",
    "table.deleteCells",
    "table.deleteTable",
    "table.merge",
    "table.split",
    "table.splitTable",
    "table.style",
    "table.modifyStyle",
    "table.deleteStyle",
    "table.look",
    "table.shading",
    "table.borders",
    "table.cellAlign",
    "table.textDirection",
    "table.autofit",
    "table.distributeColumns",
    "table.distributeRows",
    "table.columnWidth",
    "table.rowHeight",
    "table.repeatHeader",
    "table.altText",
    "table.sort",
    "table.toText",
    "table.rtl",
    "table.properties",
    "table.newStyle",
    "table.formula",
    "table.resizeDrag",
    "table.moveDrag",
    "table.draw",
    "table.eraser",
    "table.insertAt",
    "table.fitColumn",
    "picture.size",
    "picture.crop",
    "arrange.wrap",
    "arrange.position",
    "arrange.bounds",
    "arrange.rotate",
    "arrange.rotation",
    "picture.altText",
    "picture.border",
    "picture.reset",
    "table.borderPainter",
    "table.cellMargins",
    "arrange.wrapText",
    "arrange.moveWithText",
    "arrange.align",
    "arrange.bringForward",
    "arrange.sendBackward",
    "picture.style",
    "picture.effects",
    // W4d: styles, links, fields, header and footer presets.
    // (insert.header, insert.footer, styles.create and styles.modify are W1's rows above; the slow
    // references.* ones are in STEP_SLOW. `insert.link` is Shared; the live session runs it as a
    // step only when `link_needs_step` says so. `format.charStyle` is shared: see SHAREABLE.)
    "styles.rename",
    "styles.delete",
    "styles.updateToMatch",
    "insert.bookmark",
    "insert.field",
    "insert.dateField",
    "insert.pageField",
    "insert.removeHeader",
    "insert.removeFooter",
    // (layout.differentFirstPage, differentOddEven and linkToPrevious are in the W4a block above.)
    // W4d end.
];

/// Steps whose command lays the whole document out, or updates every field: they get the long
/// lease. Also classed by [`class_of`] when not in [`STEP`].
pub const STEP_SLOW: &[&str] = &[
    "references.toc",
    "references.updateToc",
    "references.updateFields",
    "references.updateFigures",
    "references.updateIndex",
    "references.updateAuthorities",
    "layout.fitOnePage",
    "document.setText",
    "styles.copyFrom",
];

/// Whether command `id` can bring new bytes (a picture, a file, a paste) that may go to the blob
/// store under its grant: it asks for the long lease (review G-3).
pub fn may_upload(id: &str) -> bool {
    kind_of(id) == "picture" || id.starts_with("edit.paste") || ["picture", "image", "media", "object", "file"].iter().any(|w| id.contains(w))
}

/// The class of command `id` in `registry`. An id the registry does not know is
/// [`Class::Generic`]: it may change anything, so it may only run as a step.
pub fn class_of(registry: &Registry, id: &str) -> Class {
    match registry.get(id) {
        Some(spec) if !spec.mutates => Class::View,
        _ if crate::is_shareable(id) => Class::Shared,
        _ if STEP_SLOW.contains(&id) => Class::StepSlow,
        _ if STEP.contains(&id) => Class::Step,
        _ => Class::Generic,
    }
}

/// The step `kind` of each command (design 4.1): an exact id, or a whole family as `family.*`.
/// [`kind_of`] takes the first row that matches; the exact ids come first. Every family of the
/// registry has a row (test `every_command_has_a_step_kind`).
pub const KINDS: &[(&str, &str)] = &[
    // Insert, by what it inserts.
    ("insert.table", "table"),
    ("insert.picture", "picture"),
    ("insert.shape", "picture"),
    ("insert.chart", "picture"),
    ("insert.textBox", "picture"),
    ("insert.equation", "picture"),
    ("insert.canvas", "picture"),
    ("insert.smartArt", "picture"),
    ("insert.wordArt", "picture"),
    ("insert.icon", "picture"),
    ("insert.object", "picture"),
    ("insert.signatureLine", "picture"),
    ("insert.horizontalLine", "picture"),
    ("insert.header", "headers"),
    ("insert.footer", "headers"),
    ("insert.createHeader", "headers"),
    ("insert.createFooter", "headers"),
    ("insert.removeHeader", "headers"),
    ("insert.removeFooter", "headers"),
    ("insert.removeEmptyHeaders", "headers"),
    ("insert.pageNumber", "layout"),
    // Design row 1c: the header and footer options are kind headers, not layout.
    ("layout.differentFirstPage", "headers"),
    ("layout.differentOddEven", "headers"),
    ("layout.linkToPrevious", "headers"),
    ("insert.pageBreak", "layout"),
    ("insert.blankPage", "layout"),
    ("insert.coverPage", "layout"),
    ("insert.crossReference", "refs"),
    ("insert.field", "refs"),
    ("insert.dateField", "refs"),
    ("insert.timeField", "refs"),
    ("insert.pageField", "refs"),
    ("insert.docProperty", "refs"),
    ("insert.link", "refs"),
    ("insert.removeLink", "refs"),
    ("insert.bookmark", "refs"),
    ("insert.deleteBookmark", "refs"),
    // Paragraph commands that are list or style changes.
    ("para.bullets", "lists"),
    ("para.numbering", "lists"),
    ("para.defineBullet", "lists"),
    ("para.defineNumber", "lists"),
    ("para.multilevel", "lists"),
    ("para.listLevel", "lists"),
    ("para.restartNumbering", "lists"),
    ("para.setNumberingValue", "lists"),
    ("para.heading1", "styles"),
    ("para.heading2", "styles"),
    ("para.heading3", "styles"),
    ("format.charStyle", "styles"),
    ("review.restrict", "document"),
    // Whole families.
    ("layout.*", "layout"),
    ("hf.*", "headers"),
    ("styles.*", "styles"),
    ("design.*", "styles"),
    ("list.*", "lists"),
    ("table.*", "table"),
    ("picture.*", "picture"),
    ("arrange.*", "picture"),
    ("shape.*", "picture"),
    ("draw.*", "picture"),
    ("canvas.*", "picture"),
    ("chart.*", "picture"),
    ("smartArt.*", "picture"),
    ("wordArt.*", "picture"),
    ("object.*", "picture"),
    ("equation.*", "picture"),
    ("references.*", "refs"),
    ("fields.*", "refs"),
    ("mailings.*", "refs"),
    ("review.*", "review"),
    ("insert.*", "document"),
    ("para.*", "document"),
    ("format.*", "document"),
    ("text.*", "document"),
    ("edit.*", "document"),
    ("outline.*", "document"),
    ("file.*", "document"),
    ("document.*", "document"),
    ("view.*", "document"),
    ("caret.*", "document"),
    ("select.*", "document"),
    ("developer.*", "document"),
    ("tools.*", "document"),
    ("readAloud.*", "document"),
    ("font.*", "document"),
    ("test.*", "document"),
    ("proof.*", "document"),
    ("link.*", "refs"),
];

/// The [`KINDS`] row for command `id`, if one matches.
pub fn kind_rule(id: &str) -> Option<(&'static str, &'static str)> {
    let family = id.split('.').next().unwrap_or("");
    KINDS.iter().copied().find(|(pat, _)| *pat == id || pat.strip_suffix(".*") == Some(family))
}

/// The step's `kind`, for the notice the other editors see ("{name} is changing {what}…"), from
/// [`KINDS`]; `document` for a command no row names.
pub fn kind_of(id: &str) -> &'static str {
    kind_rule(id).map_or("document", |(_, kind)| kind)
}
