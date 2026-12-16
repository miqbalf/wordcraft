use super::{BTreeMap, StoryRef, Stroke, Tokens, Ui, Value, WordApp, json, regular, semibold};
use crate::mention::Field;

/// Draws the Comments pane: New Comment and scrollable comment and reply cards with edit, go-to,
/// reply, resolve or reopen, and delete actions.
pub(super) fn comments(app: &mut WordApp, ui: &mut Ui) {
    if crate::widgets::icon_text_button(ui, "newComment", tl!("New Comment"), regular(12.5)).clicked() {
        let _ = app.run("review.newComment", json!({"text": ""}));
    }
    mention_notices(app, ui);
    ui.separator();
    let list = app.session.run("review.comments", &json!({})).unwrap_or_default();
    let t = Tokens::get(ui.ctx());
    // Comment ids are the document's own; another window's document has the same ones.
    let document = app.session.document_id();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for c in list.as_array().cloned().unwrap_or_default() {
            let id = c.get("id").and_then(Value::as_u64).unwrap_or(0);
            let reply = c.get("parent").is_some_and(|p| !p.is_null());
            let when = u32::try_from(id).ok().and_then(|i| app.session.doc.comments.get(&i)).map(crate::local_time::comment_time).unwrap_or_default();
            let card = egui::Frame::NONE.fill(t.input).stroke(Stroke::new(1.0, t.border)).corner_radius(6).inner_margin(8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if reply {
                    ui.add_space(0.0);
                }
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(c.get("author").and_then(Value::as_str).unwrap_or("")).font(semibold(12.0)));
                    ui.label(egui::RichText::new(when).small().weak());
                    if c.get("resolved").and_then(Value::as_bool).unwrap_or(false) {
                        ui.label(egui::RichText::new(tl!("Resolved")).small().color(t.green));
                    }
                });
                // Editable comment text (one undo step per edit, like the balloons).
                comment_editor(app, ui, id as u32, None, false);
                let open_key = egui::Id::unique(("comment_reply_open", document, id));
                let mut replying = ui.data(|d| d.get_temp::<bool>(open_key)).unwrap_or(false);
                ui.horizontal(|ui| {
                    if ui.small_button(tl!("Go to")).clicked()
                        && let Some(a) = c.get("anchor").filter(|a| !a.is_null())
                    {
                        let _ = app.run("caret.set", json!({"pos": a}));
                    }
                    if ui.small_button(tl!("Reply")).clicked() {
                        replying = true;
                        ui.data_mut(|d| d.insert_temp(open_key, true));
                        ui.data_mut(|d| d.insert_temp(egui::Id::unique(("comment_reply_focus", document, id)), true));
                    }
                    let resolved = c.get("resolved").and_then(Value::as_bool).unwrap_or(false);
                    if ui.small_button(if resolved { tl!("Reopen") } else { tl!("Resolve") }).clicked() {
                        let _ = app.run("review.resolveComment", json!({"id": id}));
                    }
                    if ui.small_button(tl!("Delete")).clicked() {
                        let _ = app.run("review.deleteComment", json!({"id": id}));
                    }
                });
                if replying {
                    let focus = ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(("comment_reply_focus", document, id)))).unwrap_or(false);
                    if reply_editor(app, ui, id as u32, None, focus) {
                        ui.data_mut(|d| d.remove::<bool>(open_key));
                    }
                }
            });
            // The comment a mention's link opened (`focusComment`).
            if app.mentions.scroll_to == Some(id as u32) {
                app.mentions.scroll_to = None;
                card.response.scroll_to_me(Some(egui::Align::Center));
            }
            ui.add_space(6.0);
        }
    });
}

/// The mention questions ("<name> can't open this file", with Share and mention and Cancel) and
/// the latest mention results, above the comments.
fn mention_notices(app: &mut WordApp, ui: &mut Ui) {
    use crate::mention::{CANCEL, CANT_OPEN, SHARE_AND_MENTION};
    if app.mentions.prompts.is_empty() && app.mentions.notes.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    let mut share = None;
    let mut cancel = None;
    for (i, p) in app.mentions.prompts.iter().enumerate() {
        egui::Frame::NONE.fill(t.panel).stroke(Stroke::new(1.0, t.border_strong)).corner_radius(6).inner_margin(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for m in &p.people {
                ui.label(egui::RichText::new(crate::i18n::fmt(tl!(CANT_OPEN), &[("name", &m.label)])).color(t.text));
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!p.busy, egui::Button::new(tl!(SHARE_AND_MENTION))).clicked() {
                    share = Some(i);
                }
                if ui.add_enabled(!p.busy, egui::Button::new(tl!(CANCEL))).clicked() {
                    cancel = Some(i);
                }
            });
        });
        ui.add_space(4.0);
    }
    for note in &app.mentions.notes {
        ui.label(egui::RichText::new(note).small().color(t.text_dim));
    }
    if let Some(i) = share {
        app.mention_share(i);
    } else if let Some(i) = cancel {
        app.mention_cancel(i);
    }
}

/// What has been typed in comment and reply fields but not yet written to the document (#1348).
/// Drafts belong to one document ([`Session::document_id`](wordcraft_engine::Session::document_id)):
/// when another document replaces it they are dropped, so a comment there with the same id never
/// shows them. A draft is removed only once its command succeeds; a refused edit keeps it.
#[derive(Default)]
pub(crate) struct CommentDrafts {
    document: u64,
    edits: BTreeMap<u32, String>,
    replies: BTreeMap<u32, String>,
}

impl CommentDrafts {
    /// The drafts for `document`, dropping any left from another one.
    fn of(&mut self, document: u64) -> &mut Self {
        if self.document != document {
            self.edits.clear();
            self.replies.clear();
            self.document = document;
        }
        self
    }

    /// Nothing typed and not yet written.
    pub(crate) fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.replies.is_empty()
    }
}

/// The pending draft of comment `id`'s text in the open document, if any.
#[cfg(test)]
pub(crate) fn comment_draft(app: &WordApp, id: u32) -> Option<String> {
    let d = &app.comment_drafts;
    if d.document == app.session.document_id() { d.edits.get(&id).cloned() } else { None }
}

/// Comment `id`'s field holds `text`, as if typed.
pub(crate) fn set_draft(app: &mut WordApp, id: u32, text: &str) {
    drafts(app).edits.insert(id, text.to_string());
}

/// Tests: the reply field under comment `id` holds `text`, as if typed.
#[cfg(test)]
pub(crate) fn set_reply(app: &mut WordApp, id: u32, text: &str) {
    drafts(app).replies.insert(id, text.to_string());
}

/// Whether the open document has a comment or reply draft not yet written to it (typed, or
/// kept after the document refused it): closing the page would lose it.
pub(crate) fn has_comment_drafts(app: &WordApp) -> bool {
    let d = &app.comment_drafts;
    d.document == app.session.document_id() && !(d.edits.is_empty() && d.replies.is_empty())
}

fn drafts(app: &mut WordApp) -> &mut CommentDrafts {
    let document = app.session.document_id();
    app.comment_drafts.of(document)
}

/// A comment's text, editable in place (the Comments pane and the balloons). Typing stays in a
/// draft until the field loses focus; then [`commit_comment`] writes it back with one
/// `review.editComment`, so each editing session is one undo step. With the host's mentions on,
/// `@` opens the people picker ([`crate::mention`]).
pub(crate) fn comment_editor(app: &mut WordApp, ui: &mut Ui, id: u32, font: Option<egui::FontId>, focus: bool) {
    let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part) else { return };
    let draft = drafts(app).edits.get(&id).cloned();
    let mut text = draft.unwrap_or_else(|| app.session.doc.plain_text(StoryRef::Part(part)));
    // Read-only where comments can't change (a protected document), so nothing is typed in vain.
    let editable = crate::widgets::enabled(app, "review.editComment");
    let field = field_id(app, ui, "comment_edit", id);
    let key = Field::Edit(id);
    let keyed = picker_keys(app, ui, field, key);
    let mut edit = egui::TextEdit::multiline(&mut text)
        .id(field)
        .interactive(editable)
        .desired_rows(1)
        .desired_width(f32::INFINITY)
        .hint_text(tl!("Add a comment"));
    if let Some(f) = &font {
        edit = edit.font(f.clone());
    }
    let r = capped_field(ui, field.with("scroll"), font.as_ref(), edit);
    if focus {
        r.request_focus();
    }
    if r.changed() {
        drafts(app).edits.insert(id, text.clone());
    }
    let chosen = keyed.or_else(|| picker_rows(app, ui, key));
    if let Some(row) = chosen {
        if choose(app, ui, field, key, &mut text, row) {
            drafts(app).edits.insert(id, text);
        }
        return;
    }
    if r.has_focus() {
        typed(app, ui, field, key, &text);
    }
    if r.lost_focus() && !over_picker(app, ui) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Escape throws the draft away: the field shows the comment's text again.
            drafts(app).edits.remove(&id);
            app.mention_committed(key, false, id);
        } else {
            // A refusal is on the status line, and the draft stays in the field.
            let _ = commit_comment(app, id);
        }
    }
}

/// The picker's keys, taken before the field sees them while its list shows: Up and Down move,
/// Enter picks (the row), Escape closes the list and keeps the field focused.
fn picker_keys(app: &mut WordApp, ui: &mut Ui, field: egui::Id, key: Field) -> Option<usize> {
    if !app.mention_picking(key) || !ui.memory(|m| m.has_focus(field)) {
        return None;
    }
    let none = egui::Modifiers::NONE;
    let (down, up, enter, escape) = ui.input_mut(|i| {
        (
            i.consume_key(none, egui::Key::ArrowDown),
            i.consume_key(none, egui::Key::ArrowUp),
            i.consume_key(none, egui::Key::Enter),
            i.consume_key(none, egui::Key::Escape),
        )
    });
    if down {
        app.mention_move(1);
    }
    if up {
        app.mention_move(-1);
    }
    if escape {
        app.mention_close();
    }
    let p = &app.mentions.picker;
    (enter && !p.rows.is_empty()).then_some(p.selected)
}

/// The text or caret of a focused field may have changed: the picker follows it.
fn typed(app: &mut WordApp, ui: &Ui, field: egui::Id, key: Field, text: &str) {
    if !app.mentions_on() {
        return;
    }
    let caret = egui::TextEdit::load_state(ui.ctx(), field).and_then(|s| s.cursor.char_range()).map(|r| usize::from(r.primary.index));
    let Some(caret) = caret else { return };
    app.mention_typed(key, text, caret, crate::clock::now_ms());
}

/// Puts row `row` into the field's `text` and gives the field back its focus, with the caret
/// after the name. False when nothing changed.
fn choose(app: &mut WordApp, ui: &Ui, field: egui::Id, key: Field, text: &mut String, row: usize) -> bool {
    let Some((new, caret)) = app.mention_choose(key, text, row) else { return false };
    *text = new;
    let ctx = ui.ctx();
    let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
    state.store(ctx, field);
    ctx.memory_mut(|m| m.request_focus(field));
    true
}

/// Whether the pointer is on the picker's list: a click there takes the focus from the field
/// only to pick a row, so the draft is not written yet.
fn over_picker(app: &WordApp, ui: &Ui) -> bool {
    let area = app.mentions.picker.area;
    ui.input(|i| i.pointer.interact_pos()).zip(area).is_some_and(|(p, a)| a.contains(p))
}

/// The picker's list under the field it belongs to; returns the row clicked.
fn picker_rows(app: &mut WordApp, ui: &mut Ui, key: Field) -> Option<usize> {
    if !app.mention_picking(key) {
        if app.mentions.picker.field == Some(key) {
            app.mentions.picker.area = None;
        }
        return None;
    }
    let t = Tokens::get(ui.ctx());
    let picker = app.mentions.picker.clone();
    let mut chosen = None;
    let shown = egui::Frame::NONE.fill(t.panel).stroke(Stroke::new(1.0, t.border_strong)).corner_radius(4).inner_margin(4).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new(tl!(crate::mention::MENTION_LIST)).small().color(t.text_dim));
        if picker.rows.is_empty() {
            let why = if picker.failed { tl!(crate::mention::SEARCH_FAILED) } else { tl!(crate::mention::NO_PEOPLE) };
            ui.label(egui::RichText::new(why).color(t.text_dim));
        }
        for (i, p) in picker.rows.iter().enumerate() {
            let selected = i == picker.selected;
            let r = person_row(ui, &t, p, selected);
            if r.clicked() {
                chosen = Some(i);
            }
            if selected && picker.rows.len() > 1 {
                r.scroll_to_me(None);
            }
        }
    });
    app.mentions.picker.area = Some(shown.response.rect);
    chosen
}

/// One person in the picker. A Nextcloud account shows its name and "Nextcloud user"; an email
/// row shows the address in italics with "Email address"; someone who can't open the file yet
/// says so in words.
fn person_row(ui: &mut Ui, t: &Tokens, p: &crate::mention::Person, selected: bool) -> egui::Response {
    use crate::mention::{CANT_OPEN_YET, EMAIL_ADDRESS, NEXTCLOUD_USER};
    use wordcraft_engine::mention::MentionKind;
    let (name, detail) = match p.kind {
        MentionKind::User => (egui::RichText::new(&p.label).font(semibold(12.5)), tl!(NEXTCLOUD_USER).to_string()),
        MentionKind::Email => {
            let detail = if p.label != p.id { format!("{} · {}", p.id, tl!(EMAIL_ADDRESS)) } else { tl!(EMAIL_ADDRESS).to_string() };
            (egui::RichText::new(&p.label).font(regular(12.5)).italics(), detail)
        }
    };
    let mut job = egui::text::LayoutJob::default();
    name.append_to(&mut job, ui.style(), egui::FontSelection::Default, egui::Align::LEFT);
    let mut rest = format!("  {detail}");
    if !p.access {
        rest.push_str(&format!(" · {}", tl!(CANT_OPEN_YET)));
    }
    egui::RichText::new(rest).small().color(t.text_dim).append_to(&mut job, ui.style(), egui::FontSelection::Default, egui::Align::LEFT);
    ui.selectable_label(selected, job)
}

/// Lines of a comment's text that its card or balloon shows; longer text scrolls in its field and
/// is cut off in a balloon that isn't selected (#3382).
pub(crate) const COMMENT_ROWS: usize = 10;

/// The height a text field's frame and padding add to its text, in points.
const FIELD_FRAME: f32 = 4.0;

/// A comment or reply field at most [`COMMENT_ROWS`] lines tall. Longer text scrolls inside it,
/// and the field keeps its caret in view.
fn capped_field(ui: &mut Ui, scroll_id: egui::Id, font: Option<&egui::FontId>, edit: egui::TextEdit<'_>) -> egui::Response {
    let font = font.cloned().unwrap_or_else(|| egui::FontSelection::Default.resolve(ui.style()));
    let row = ui.fonts_mut(|f| f.row_height(&font));
    let max = row * COMMENT_ROWS as f32 + FIELD_FRAME;
    egui::ScrollArea::vertical().id_salt(scroll_id).max_height(max).auto_shrink([false, true]).show(ui, |ui| ui.add(edit)).inner
}

/// A comment field's widget id, per document: egui's own state for the field (its cursor, undo
/// history and scroll position) never carries over to another document's comment with the same id.
fn field_id(app: &WordApp, ui: &Ui, kind: &str, id: u32) -> egui::Id {
    ui.scope_id().with((kind, app.session.document_id(), id))
}

/// Write a comment's draft text back, when it has one that differs from the comment. The draft
/// is dropped once written (or when there is nothing to write); a refused edit keeps it. People
/// picked in the draft go with it as `mentions`.
pub(crate) fn commit_comment(app: &mut WordApp, id: u32) -> Result<(), String> {
    let Some(text) = drafts(app).edits.get(&id).cloned() else { return Ok(()) };
    let mut written = false;
    if let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part)
        && text != app.session.doc.plain_text(StoryRef::Part(part))
    {
        let mut params = json!({"id": id, "text": text});
        if let Some(m) = app.mention_list_for(Field::Edit(id), &text) {
            params["mentions"] = json!(m);
        }
        app.run("review.editComment", params)?;
        written = true;
    }
    drafts(app).edits.remove(&id);
    app.mention_committed(Field::Edit(id), written, id);
    Ok(())
}

/// The comment a reply to `id` answers: replies to a reply join its thread.
fn thread_root(app: &WordApp, id: u32) -> u32 {
    match app.session.doc.comments.get(&id).and_then(|c| c.parent) {
        Some(p) if app.session.doc.comments.contains_key(&p) => p,
        _ => id,
    }
}

/// A field for replying to a comment. When it loses focus a non-empty reply is posted with
/// `review.reply`; returns true when the field is done (posted or left empty). A refused reply
/// keeps the field open with its text.
pub(crate) fn reply_editor(app: &mut WordApp, ui: &mut Ui, id: u32, font: Option<egui::FontId>, focus: bool) -> bool {
    let mut text = drafts(app).replies.get(&id).cloned().unwrap_or_default();
    let editable = crate::widgets::enabled(app, "review.reply");
    let field = field_id(app, ui, "comment_reply", id);
    let key = Field::Reply(id);
    let keyed = picker_keys(app, ui, field, key);
    let mut edit = egui::TextEdit::multiline(&mut text)
        .id(field)
        .interactive(editable)
        .desired_rows(1)
        .desired_width(f32::INFINITY)
        .hint_text(tl!("Write a reply"));
    if let Some(f) = &font {
        edit = edit.font(f.clone());
    }
    let r = capped_field(ui, field.with("scroll"), font.as_ref(), edit);
    if focus {
        r.request_focus();
    }
    if r.changed() {
        drafts(app).replies.insert(id, text.clone());
    }
    let chosen = keyed.or_else(|| picker_rows(app, ui, key));
    if let Some(row) = chosen {
        if choose(app, ui, field, key, &mut text, row) {
            drafts(app).replies.insert(id, text);
        }
        return false;
    }
    if r.has_focus() {
        typed(app, ui, field, key, &text);
    }
    if r.lost_focus() && over_picker(app, ui) {
        return false;
    }
    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        // Escape throws the reply away and closes the field.
        drafts(app).replies.remove(&id);
        app.mention_committed(key, false, id);
        return true;
    }
    r.lost_focus() && commit_reply(app, id).is_ok()
}

/// Post a pending reply draft to comment `id` (nothing when there is none or it is blank). The
/// draft is dropped once posted; a refused reply keeps it. People picked in the draft go with it.
pub(crate) fn commit_reply(app: &mut WordApp, id: u32) -> Result<(), String> {
    let Some(text) = drafts(app).replies.get(&id).cloned() else { return Ok(()) };
    let mut written = None;
    if !text.trim().is_empty() && app.session.doc.comments.contains_key(&id) {
        let root = thread_root(app, id);
        let text = text.trim_end();
        let mut params = json!({"id": root, "text": text});
        if let Some(m) = app.mention_list_for(Field::Reply(id), text) {
            params["mentions"] = json!(m);
        }
        app.run("review.reply", params)?;
        written = Some(root);
    }
    drafts(app).replies.remove(&id);
    app.mention_committed(Field::Reply(id), written.is_some(), written.unwrap_or(id));
    Ok(())
}

/// Write every pending comment and reply draft to the document, so a save has them and a close,
/// New or Open sees them as unsaved changes (#1348). Every draft is tried; the first refusal is
/// returned (and is on the status line), and refused drafts stay.
pub(crate) fn flush_comment_drafts(app: &mut WordApp) -> Result<(), String> {
    let (edits, replies): (Vec<u32>, Vec<u32>) = {
        let d = drafts(app);
        (d.edits.keys().copied().collect(), d.replies.keys().copied().collect())
    };
    let mut first = Ok(());
    for id in edits {
        let r = commit_comment(app, id);
        if first.is_ok() {
            first = r;
        }
    }
    for id in replies {
        let r = commit_reply(app, id);
        if first.is_ok() {
            first = r;
        }
    }
    first
}
