//! Which editing commands live editing shares in phase 1.

/// The editing commands whose effect live editing shares: typing and deleting text, splitting
/// and joining paragraphs, character formatting, paragraph styles and paragraph formatting,
/// moving paragraphs, cut and paste, and Undo and Redo (which the live layer owns while live).
///
/// A paste keeps to what the body shares on its own: while live, the engine maps a pasted list
/// or paragraph style onto the document's own (by kind and number format, by name), pastes a
/// table as one table (shared whole, the last writer wins it), keeps body pictures (W12: their
/// bytes ride in the paragraph, made smaller past 1.5 MB), and pastes fields, notes, comments
/// and pictures in table cells as their text (`wordcraft_engine::cmd::paste::live_text`), and the window
/// says what was left out ([`crate::PASTED_ITEMS`]). A cut is a copy and a delete.
///
/// Left out, because what they change is not shared in phase 1: inline objects other than body
/// pictures (shapes, fields, equations, bookmarks, note and comment marks), media, numbering definitions
/// (bullets and numbering), notes, comments, tracked changes, headers and footers, character
/// styles (they may add a style definition), the Clipboard pane's pastes, Paste Formatting, and
/// any table edit.
pub const SHAREABLE: &[&str] = &[
    // Text.
    "text.insert",
    "text.delete",
    "text.backspace",
    "text.deleteWordBack",
    "text.deleteWordForward",
    "text.deleteSentenceBack",
    "text.newParagraph",
    "text.lineBreak",
    "text.pageBreak",
    "text.columnBreak",
    "text.tab",
    "text.nbsp",
    "text.nbHyphen",
    "text.optionalHyphen",
    "text.emDash",
    "text.ellipsis",
    "text.copyright",
    "text.registered",
    "text.trademark",
    // Proofing fixes and Improve with AI replace text in place (Ruling R15).
    "review.applySuggestion",
    "review.improveApply",
    // Character formatting.
    "format.bold",
    "format.italic",
    "format.underline",
    "format.doubleUnderline",
    "format.wordUnderline",
    "format.strikethrough",
    "format.doubleStrikethrough",
    "format.subscript",
    "format.superscript",
    "format.allCaps",
    "format.smallCaps",
    "format.hidden",
    "format.outline",
    "format.shadow",
    "format.emboss",
    "format.engrave",
    "format.font",
    "format.size",
    "format.growFont",
    "format.shrinkFont",
    "format.color",
    "format.underlineColor",
    "format.highlight",
    "format.shading",
    "format.changeCase",
    "format.clear",
    "format.resetChar",
    "format.spacing",
    "format.scale",
    "format.position",
    // Paragraph styles and formatting.
    "para.style",
    "para.normal",
    "para.alignLeft",
    "para.alignCenter",
    "para.alignRight",
    "para.justify",
    "para.distribute",
    "para.align",
    "para.rtl",
    "para.ltr",
    "para.indent",
    "para.outdent",
    "para.hangingIndent",
    "para.removeHanging",
    "para.indents",
    "para.lineSpacing",
    "para.single",
    "para.double",
    "para.oneAndHalf",
    "para.spacing",
    "para.addSpaceBefore",
    "para.removeSpaceAfter",
    "para.reset",
    "para.keepNext",
    "para.keepLines",
    "para.pageBreakBefore",
    "para.widowControl",
    "para.shading",
    "para.borders",
    "para.outlineLevel",
    "para.moveUp",
    "para.moveDown",
    // Body text and formatting only (live unblock A, audit 1.3 rows 23-31). What one of these
    // can also reach outside the body is refused by the safety net in `local.rs`, with its
    // notice: a replace that takes out a field or other inline object, a new default tab stop
    // (Tabs: document settings), a new default language or the whole document's (Language:
    // the styles, headers and notes), a link to a heading or bookmark (Link: it adds a
    // bookmark). Replace works in the story the caret is in, so in the body while live.
    "edit.replace",
    "edit.replaceAll",
    // The Font and Paragraph dialogs' OK, and tab stops from the Tabs dialog and the ruler.
    "format.set",
    "para.set",
    "para.tabs",
    // Ctrl+Alt+1..3, as the style gallery (`para.style`) applies them.
    "para.heading1",
    "para.heading2",
    "para.heading3",
    // A symbol is text, in its own font; a page break is the character Ctrl+Enter types.
    "insert.symbol",
    "insert.pageBreak",
    "insert.blankPage",
    // A link to a web address is a character property (with the `Hyperlink` style's id).
    "insert.link",
    "insert.removeLink",
    // The level is the paragraph's own list reference; Sort moves paragraphs as Move Up does.
    "para.listLevel",
    "para.sort",
    // The proofing language of the selection is a character property.
    "review.language",
    // Clipboard. Copy changes nothing, so it needs no entry.
    "edit.cut",
    "edit.paste",
    // A picture (a screenshot pasted, Insert › Pictures): shared with its bytes in its
    // paragraph (W12; at most 1.5 MB each and 6 MB a room, made smaller past that).
    "insert.picture",
    "edit.pasteText",
    "edit.pasteMerge",
    "edit.pasteSpecial",
    // A paste's options paste it again (through the same live filter); Paste Formatting applies
    // character and paragraph formatting picked up in this document.
    "edit.pasteOptions",
    "edit.pasteFormat",
    // History, owned by the live layer while live.
    "edit.undo",
    "edit.redo",
];

/// Whether live editing shares what the editing command `command_id` changes ([`SHAREABLE`]).
///
/// It classifies commands that change the document. Commands that change nothing (moving the
/// caret, selecting, the view, `CommandSpec::mutates` false) need no check. The app disables
/// every other editing command while live. [`LiveMap::local_updates`](crate::LiveMap::local_updates)
/// still refuses an edit that changes what is not shared, as a safety net.
pub fn is_shareable(command_id: &str) -> bool {
    SHAREABLE.contains(&command_id)
}
