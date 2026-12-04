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
    // W4b: lists.
    // W4c: tables and pictures.
    // W4d: styles, links, fields, header and footer presets.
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

/// The step's `kind`, for the notice the other editors see ("{name} is changing {what}…"): at
/// most 16 ASCII letters, from the command's family.
pub fn kind_of(id: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| id.contains(w));
    let family = id.split('.').next().unwrap_or("");
    if has(&["header", "footer", "pageNumber"]) || family == "hf" {
        "headers"
    } else if family == "layout" || has(&["section", "margin", "orientation", "pageSetup", "Break", "columns"]) {
        "layout"
    } else if family == "styles" || has(&["Style", "style"]) || family == "design" {
        "styles"
    } else if family == "list" || has(&["bullet", "numbering", "Bullet", "Numbering"]) {
        "lists"
    } else if family == "table" {
        "table"
    } else if matches!(family, "picture" | "arrange" | "object" | "shape" | "draw" | "canvas" | "chart" | "smartArt" | "wordart") {
        "picture"
    } else if matches!(family, "references" | "fields" | "citations" | "index") || has(&["field", "link", "bookmark", "note", "toc"]) {
        "refs"
    } else if family == "review" || has(&["comment", "track"]) {
        "review"
    } else {
        "document"
    }
}
