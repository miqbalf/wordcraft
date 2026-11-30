//! The paste options button: after a paste that brought formatting (Ctrl+V of another
//! program's copy, or of our own), a small button under the caret offers to paste it again
//! keeping its formatting, merging it into the destination's, or as text only
//! (`edit.pasteOptions`). It stays while the document is as the paste left it, as in Word, and
//! goes with the next edit, an undo or a co-author's change there.

use egui::{Order, Rect, vec2};
use serde_json::json;
use wordcraft_engine::cmd::paste::{PasteHow, last_paste};

use crate::WordApp;

/// Room the button needs below and right of its corner to show at all.
const ROOM: egui::Vec2 = vec2(24.0, 18.0);

/// Whether the button shows: a paste to change, in a view that edits.
pub fn visible(app: &WordApp) -> bool {
    !app.session.view.read_mode && app.dialog.is_none() && last_paste(&app.session).is_some()
}

/// Draw the button under the caret, inside `viewport` (the document area).
pub fn show(app: &mut WordApp, ctx: &egui::Context, viewport: Rect) {
    if !visible(app) {
        return;
    }
    let Some((caret, height)) = crate::canvas::caret_screen(app) else { return };
    let at = caret + vec2(2.0, height + 2.0);
    let rect = Rect::from_min_size(at, ROOM);
    if !rect.is_finite() || !viewport.contains_rect(rect) {
        return;
    }
    let current = last_paste(&app.session).map(|l| l.how);
    let label = crate::i18n::t("Paste Options").to_owned();
    let text = format!("{label} ▾");
    // Above the page, below every popup and menu, like the mini toolbar.
    let area = egui::Area::new(egui::Id::unique("wc_paste_options")).order(Order::Middle).fixed_pos(at).constrain_to(viewport);
    area.show(ctx, |ui| {
        let r = ui.menu_button(text, |ui| {
            for how in PasteHow::ALL {
                if ui.radio(current == Some(how), crate::i18n::t(how.label())).clicked() {
                    let _ = app.run("edit.pasteOptions", json!({"as": how.id()}));
                    ui.close();
                }
            }
        });
        r.response.on_hover_text(crate::i18n::t("Choose how the pasted text is formatted"));
    });
}
