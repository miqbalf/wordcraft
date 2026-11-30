//! The system clipboard for the Paste commands (#584, #687, #833).
//!
//! egui's paste event only carries text, so the host reads the rest through [`crate::Services`]:
//! another program's formatted copy as HTML or RTF (Paste keeps its formatting, Merge Formatting
//! its emphasis), a picture for Paste Special, and the names of the formats there so a paste that
//! finds nothing usable says what the clipboard holds instead of "empty". Everything read here
//! comes from other programs: sizes are capped before it reaches the engine.

use serde_json::Value;
use wordcraft_engine::cmd::paste::{MAX_PASTE_BYTES, MAX_PICTURE_BYTES};

use crate::{WordApp, paste_picture};

/// Straight RGBA8 pixels for a native image copy. Decode limits are applied before allocation.
#[derive(Clone, Debug)]
pub struct CopyImage {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Raw uncompressed RGBA pixel bytes (4 bytes per pixel).
    pub rgba: Vec<u8>,
}

/// What the browser's clipboard answered a read with (its text; empty when it was empty or the
/// read was refused); `None` until it answers.
pub type ClipboardAnswer = std::sync::Arc<std::sync::Mutex<Option<String>>>;

/// The param marking a paste whose browser clipboard read has answered.
const BROWSER_READ: &str = "browserClipboardRead";

/// Web (WA F7): the ribbon and context-menu Paste read the browser's clipboard
/// (`navigator.clipboard.readText()`), which answers later. `read` starts a read that puts the
/// answer in the [`ClipboardAnswer`] it is given and wakes the UI; the paste waits meanwhile.
pub struct BrowserClipboard {
    read: Box<dyn Fn(ClipboardAnswer)>,
    answer: ClipboardAnswer,
    /// The paste command and params waiting for the answer.
    waiting: Option<(String, Value)>,
}

impl BrowserClipboard {
    pub fn new(read: Box<dyn Fn(ClipboardAnswer)>) -> Self {
        Self { read, answer: ClipboardAnswer::default(), waiting: None }
    }
}

impl WordApp {
    /// Paste what the browser's clipboard answered (every frame): the waiting paste runs with
    /// its text, or, empty, with WordCraft's own copy.
    pub fn drain_browser_clipboard(&mut self) {
        let Some(clipboard) = self.services.browser_clipboard.as_mut() else { return };
        if clipboard.waiting.is_none() {
            return;
        }
        let Some(text) = clipboard.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return };
        let Some((id, mut params)) = clipboard.waiting.take() else { return };
        let read_text = !text.is_empty() && text.len() <= MAX_PASTE_BYTES;
        if let Some(o) = params.as_object_mut() {
            o.insert(BROWSER_READ.into(), Value::Bool(true));
            if read_text {
                o.insert("text".into(), Value::String(text));
            }
        }
        let r = self.run(&id, params);
        // The browser gives a button only the clipboard's text; its paste key carries the rest.
        if read_text && r.is_ok() && matches!(id.as_str(), "edit.paste" | "edit.pasteMerge") {
            self.status(ribbon_paste_hint(&crate::widgets::key_text("Mod+V")));
        }
    }
}

/// Web: what one browser paste event carried (`ClipboardEvent.clipboardData`, read in the event
/// itself, as browsers allow without asking): its text, the HTML and RTF beside it, and the
/// pictures among its files (their encoded bytes). eframe's own paste event carries the text only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PastePayload {
    pub text: String,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub pictures: Vec<Vec<u8>>,
}

/// Most browser pastes that wait for the next frame; more are dropped (a held Ctrl+V).
const MAX_QUEUED_PASTES: usize = 8;

/// Web: the browser's paste events, read by the page's own listener and handed to the app's next
/// frame as egui's paste event, with the HTML, RTF and pictures that came with it for that paste
/// only (`WordApp::take_browser_paste`). It also keeps the mark put on this window's last copy,
/// so the window's own copy pastes back whole, not through its HTML.
#[derive(Clone, Default)]
pub struct BrowserPaste(std::rc::Rc<std::cell::RefCell<BrowserPasteState>>);

#[derive(Default)]
struct BrowserPasteState {
    queue: std::collections::VecDeque<PastePayload>,
    /// The paste the current frame's paste event came with.
    active: Option<PastePayload>,
    /// Pictures that came with text but no HTML: inserted the frame after the text.
    pictures_next: Vec<Vec<u8>>,
    /// The mark on this window's last copy ([`marked_html`]).
    copy_mark: Option<String>,
}

impl BrowserPaste {
    /// A paste event's clipboard, for the next frame.
    pub fn push(&self, paste: PastePayload) {
        let mut st = self.0.borrow_mut();
        if st.queue.len() < MAX_QUEUED_PASTES {
            st.queue.push_back(paste);
        }
    }

    /// `html` marked as this window's newest copy (`mark` must be new for each copy).
    pub fn mark_copy(&self, html: &str, mark: &str) -> String {
        self.0.borrow_mut().copy_mark = Some(mark.to_owned());
        marked_html(html, mark)
    }

    /// Whether `html` is this window's newest copy.
    fn is_own(&self, html: &str) -> bool {
        let st = self.0.borrow();
        st.copy_mark.as_deref().is_some_and(|m| copy_mark_of(html) == Some(m))
    }

    fn active(&self) -> Option<PastePayload> {
        self.0.borrow().active.clone()
    }
}

/// The name of the `<meta>` that marks a WordCraft copy's HTML with the copy's mark.
const COPY_MARK: &str = "wordcraft-copy";

/// `html` with `mark` in a `<meta>` at its start, which pasting ignores.
pub fn marked_html(html: &str, mark: &str) -> String {
    let mark: String = mark.chars().filter(char::is_ascii_alphanumeric).collect();
    format!("<meta name=\"{COPY_MARK}\" content=\"{mark}\">{html}")
}

/// The mark [`marked_html`] put on `html`, if it has one.
pub fn copy_mark_of(html: &str) -> Option<&str> {
    let head = html.get(..html.len().min(4096))?;
    let at = head.find(&format!("<meta name=\"{COPY_MARK}\" content=\""))?;
    let rest = head.get(at..)?.split_once("content=\"")?.1;
    rest.split_once('"').map(|(m, _)| m)
}

/// Most `<img>` tags looked at in pasted HTML.
const MAX_IMG_TAGS: usize = 256;

/// The `src` values of the `<img>` tags in `html` (byte ranges of the value), in order.
fn img_sources(html: &str) -> Vec<std::ops::Range<usize>> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while out.len() < MAX_IMG_TAGS
        && let Some(i) = lower.get(from..).and_then(|r| r.find("<img"))
    {
        let start = from + i;
        let end = lower.get(start..).and_then(|r| r.find('>')).map_or(lower.len(), |e| start + e);
        from = end;
        let Some(tag) = lower.get(start..end) else { break };
        // ` src=` (not `data-src=`): the attribute itself.
        let Some(a) = tag.find(" src=").or_else(|| tag.find("\tsrc=")).or_else(|| tag.find("\nsrc=")) else { continue };
        let v = start + a + " src=".len();
        let (open, close) = match lower.as_bytes().get(v) {
            Some(b'"') => (v + 1, '"'),
            Some(b'\'') => (v + 1, '\''),
            _ => (v, ' '),
        };
        let stop = lower.get(open..end).and_then(|r| r.find([close, '>'])).map_or(end, |e| open + e);
        out.push(open..stop);
    }
    out
}

/// The MIME type of a picture's bytes, for a data URI (`None` when it isn't one browsers show).
fn picture_mime(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'B', b'M', ..] => "image/bmp",
        _ => return None,
    })
}

/// Pasted HTML with the pictures it names but doesn't carry (a file or web address the page
/// can't read: Word's `file:///…/clip_image001.png`) filled from the paste's picture files, when
/// there is one file for each, in order. `None` when they don't pair up.
pub fn fill_html_pictures(html: &str, pictures: &[Vec<u8>]) -> Option<String> {
    // A `data:` picture is carried already, and a web address is one a host may load (a
    // browser's Copy Image gives its picture as the file anyway): only names the page can't read
    // (`file:`, a relative path) are the files'.
    let readable = |v: &str| {
        let v = v.trim_start().to_ascii_lowercase();
        v.starts_with("data:") || v.starts_with("http:") || v.starts_with("https:")
    };
    let missing: Vec<_> = img_sources(html).into_iter().filter(|r| !html.get(r.clone()).is_some_and(readable)).collect();
    if missing.is_empty() || missing.len() != pictures.len() {
        return None;
    }
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    for (r, bytes) in missing.iter().zip(pictures) {
        let mime = picture_mime(bytes)?;
        out.push_str(html.get(at..r.start)?);
        out.push_str(&format!("data:{mime};base64,{}", wordcraft_engine::cmd::insert::base64_encode(bytes)));
        at = r.end;
    }
    out.push_str(html.get(at..)?);
    Some(out)
}

/// Settle a browser paste's picture files against its HTML, as web editors do: pictures the HTML
/// names go into it; HTML with content of its own is the paste (a word processor's copy also
/// offers a picture of the whole selection, which mustn't be pasted beside it); HTML with nothing
/// to paste (a browser's Copy Image: an `<img>` naming a web address) gives way to its pictures.
/// Returns the pictures to insert on their own.
pub fn settle_pictures(paste: &mut PastePayload) -> Vec<Vec<u8>> {
    if paste.pictures.is_empty() {
        return Vec::new();
    }
    let Some(html) = paste.html.as_deref() else { return std::mem::take(&mut paste.pictures) };
    if let Some(filled) = fill_html_pictures(html, &paste.pictures) {
        paste.html = Some(filled);
        paste.pictures.clear();
        return Vec::new();
    }
    if wordcraft_engine::cmd::paste::html_has_content(html) {
        paste.pictures.clear();
        return Vec::new();
    }
    paste.html = None;
    std::mem::take(&mut paste.pictures)
}

impl WordApp {
    /// Web, at the start of each frame: the next browser paste becomes egui's paste event, its
    /// HTML and RTF serving that paste ([`fill`]); its pictures go to the `pasted` queue (with
    /// text beside them, the frame after the text, so they land after it).
    pub fn take_browser_paste(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(bp) = self.services.browser_paste.clone() else { return };
        let (next, later) = {
            let mut st = bp.0.borrow_mut();
            st.active = None;
            (st.queue.pop_front(), std::mem::take(&mut st.pictures_next))
        };
        self.queue_pasted_pictures(later);
        let Some(mut paste) = next else { return };
        if !bp.0.borrow().queue.is_empty() {
            ctx.request_repaint();
        }
        let pictures = settle_pictures(&mut paste);
        let rich = || paste.rtf.is_some() || paste.html.as_deref().is_some_and(wordcraft_engine::cmd::paste::html_has_content);
        if paste.text.is_empty() && !rich() {
            self.queue_pasted_pictures(pictures);
            return;
        }
        raw.events.push(egui::Event::Paste(paste.text.clone()));
        let mut st = bp.0.borrow_mut();
        st.active = Some(paste);
        st.pictures_next = pictures;
        if !st.pictures_next.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Pictures for the `pasted` queue, inserted where the page is the edit target.
    fn queue_pasted_pictures(&mut self, pictures: Vec<Vec<u8>>) {
        if pictures.is_empty() {
            return;
        }
        if let Some(pasted) = &self.services.pasted {
            pasted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(pictures.into_iter().map(|b| ("pasted.png".to_owned(), b)));
        }
    }
}

/// The English key of the line a browser's Paste button leaves: the browser lets a button read
/// only text, so it says which key keeps the formatting.
pub const RIBBON_PASTE_HINT: &str = "Pasted as text. To keep the formatting, paste with {key}.";

/// [`RIBBON_PASTE_HINT`] in the interface language, naming `key` (`Ctrl+V`, `⌘V`).
pub fn ribbon_paste_hint(key: &str) -> String {
    crate::i18n::fmt(crate::i18n::t(RIBBON_PASTE_HINT), &[("key", key)])
}

/// The commands that paste the clipboard.
pub(crate) fn is_paste(id: &str) -> bool {
    matches!(id, "edit.paste" | "edit.pasteText" | "edit.pasteMerge" | "edit.pasteSpecial")
}

/// Most format names an error lists.
const MAX_NAMES: usize = 6;
/// Longest format name shown.
const MAX_NAME_CHARS: usize = 60;

/// Add what the system clipboard holds to a paste command's params: its text (the ribbon and
/// context-menu Paste send none), its HTML and RTF, and for Paste Special its picture. Params a
/// caller already gave are kept. `Some` when the paste was done here instead (copied picture
/// files, which reach us as their paths).
pub(crate) fn fill(app: &mut WordApp, id: &str, params: &mut Value) -> Option<Result<Value, String>> {
    if !is_paste(id) {
        return None;
    }
    // Browser: the ribbon's Paste asks the browser's clipboard, which answers later
    // ([`WordApp::drain_browser_clipboard`] pastes it, marked as already read).
    let read = params.as_object_mut().is_some_and(|o| o.remove(BROWSER_READ).is_some());
    if !read
        && params.get("text").is_none()
        && app.services.clipboard_text.is_none()
        && let Some(clipboard) = app.services.browser_clipboard.as_mut()
    {
        clipboard.waiting = Some((id.to_string(), params.clone()));
        *clipboard.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        (clipboard.read)(clipboard.answer.clone());
        return Some(Ok(serde_json::json!({"pending": "clipboard"})));
    }
    // Web: the HTML and RTF that came with this frame's paste event (not a ribbon Paste's read).
    let web = if read { None } else { app.services.browser_paste.as_ref().and_then(BrowserPaste::active) };
    let o = params.as_object_mut()?;
    // This window's own copy (its mark on the HTML) pastes back whole; another window's or
    // program's HTML pastes as HTML.
    if let (Some(bp), Some(html)) = (&app.services.browser_paste, web.as_ref().and_then(|w| w.html.as_deref()))
        && !o.contains_key("privateClipboard")
    {
        o.insert("privateClipboard".into(), Value::Bool(bp.is_own(html)));
    }
    // A caller that captured ownership already (Paste Special's dialog) keeps that value.
    if app.services.clipboard_is_own.is_some() && !o.contains_key("privateClipboard") {
        let own = app.clipboard_published && app.services.clipboard_is_own.as_ref().is_some_and(|f| f());
        o.insert("privateClipboard".into(), Value::Bool(own));
    }
    if !o.contains_key("text")
        && let Some(text) = app.services.clipboard_text.as_ref().and_then(|f| f()).filter(|t| !t.is_empty())
    {
        // Picture files copied in a file manager reach us as their paths: paste the pictures,
        // as Ctrl+V does.
        if id == "edit.paste"
            && app.session.math.is_none()
            && paste_picture::names_picture_files(&text)
            && let Some(r) = paste_picture::paste(app)
        {
            return Some(r);
        }
        o.insert("text".into(), Value::String(text));
    }
    // Keep Text Only needs nothing more; a caller that passed formats of its own (an agent, Paste
    // Special's OK) has them already.
    if id == "edit.pasteText" || ["html", "rtf", "picture"].iter().any(|k| o.contains_key(*k)) {
        return None;
    }
    let fits = |t: &String| !t.trim().is_empty() && t.len() <= MAX_PASTE_BYTES;
    if let Some(html) = app.services.clipboard_html.as_ref().and_then(|f| f()).filter(fits) {
        o.insert("html".into(), Value::String(html));
    }
    if let Some(rtf) = app.services.clipboard_rtf.as_ref().and_then(|f| f()).filter(fits) {
        o.insert("rtf".into(), Value::String(rtf));
    }
    if let Some(web) = web {
        for (k, v) in [("html", web.html), ("rtf", web.rtf)] {
            if let Some(v) = v.filter(fits)
                && !o.contains_key(k)
            {
                o.insert(k.into(), Value::String(v));
            }
        }
    }
    // Native bitmap/image formats are for other programs. Our own paste keeps the original
    // fragment (size, cropping and floating-picture properties), while its owner mark lasts.
    if app.session.clipboard.is_some() && o.get("privateClipboard").and_then(Value::as_bool) == Some(true) {
        o.insert("text".into(), Value::String(app.session.clipboard_text.clone()));
    }
    if id == "edit.pasteSpecial"
        && let Some(png) = paste_picture::clipboard_png(app)
    {
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        if data.len() <= MAX_PICTURE_BYTES {
            o.insert("picture".into(), Value::String(data));
        }
    }
    None
}

/// Put a copy on the system clipboard: its HTML and RTF beside the text (the formatting, #1523,
/// and equations as MathML, #816; a lone equation in the MathML formats too, #1297) when the host
/// can set them, else the text through egui. egui sets its text at the end of the frame, which
/// would replace the rest, so only one of them runs.
pub(crate) fn put(app: &WordApp, ctx: &egui::Context, text: &str, html: &str, rtf: &str, mathml: &str) -> bool {
    if text.is_empty() {
        // A copied picture or shape has no text, only HTML (#2276): empty the clipboard's text,
        // else Paste would find the text copied before it and paste that instead of our copy.
        if !html.is_empty() {
            if !(html.is_empty() && rtf.is_empty()) && app.services.set_clipboard_rich.as_ref().is_some_and(|f| f(text, html, rtf, mathml)) {
                return true;
            }
            ctx.copy_text(String::new());
        }
        return false;
    }
    if !(html.is_empty() && rtf.is_empty()) && app.services.set_clipboard_rich.as_ref().is_some_and(|f| f(text, html, rtf, mathml)) {
        return true;
    }
    ctx.copy_text(text.to_string());
    false
}

/// Return whether the command result `r` contains any copied payload (text, HTML, RTF, or MathML).
fn has_copied_content(r: &Value) -> bool {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    !s("text").is_empty() || !s("html").is_empty() || !s("rtf").is_empty() || !s("mathml").is_empty()
}

/// Put what Copy or Cut returned on the system clipboard (see [`put`]).
///
/// When `r` contains no copied content (e.g. Copy on a collapsed selection),
/// this does nothing: it avoids overwriting external clipboard contents with
/// previously-copied fragments or modifying the published ownership state.
pub(crate) fn put_result(app: &mut WordApp, ctx: &egui::Context, r: &Value) {
    if !has_copied_content(r) {
        return;
    }
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    app.clipboard_published = false;
    if app.services.set_clipboard_image.is_some()
        && let Some(res) = copied_image(app)
    {
        match res {
            Ok(image) => {
                let set = app.services.set_clipboard_image.as_ref().map(|f| f(&image, s("html"), s("text"))).unwrap_or(false);
                if set {
                    app.clipboard_published = true;
                    return;
                }
            }
            Err(e) => {
                app.status(format!("Couldn't copy the picture: {e}"));
            }
        }
    }
    app.clipboard_published = put(app, ctx, s("text"), s("html"), s("rtf"), s("mathml"));
}

/// Extract the single copied image from the clipboard fragment, if that is all that was copied.
fn copied_image(app: &WordApp) -> Option<Result<CopyImage, String>> {
    use wordcraft_doc::{Block, para::InlineObject};
    let fragment = app.session.clipboard.as_ref()?;
    let [Block::Para(para)] = fragment.blocks.as_slice() else { return None };
    let [InlineObject::Image { media, .. }] = para.objects.as_slice() else { return None };
    if para.text != wordcraft_doc::para::OBJ.to_string() {
        return None;
    }
    let bytes = fragment.media.get(media).or_else(|| app.session.doc.media.get(media))?;
    Some(match wordcraft_render::metafile_size(bytes) {
        Some((w, h, _)) => {
            let rect = wordcraft_geom::Rect::new(0.0, 0.0, w, h);
            let items = [wordcraft_layout::display::Draw::Image {
                rect,
                media: media.clone(),
                crop: [0.0; 4],
                alpha: 1.0,
                alt: String::new(),
                fx: Default::default(),
                decorative: false,
            }];
            let doc = fragment.to_document();
            let image = wordcraft_render::render_items(&doc, &items, rect, 96.0 / 72.0, &Default::default());
            Ok(CopyImage { width: image.width as usize, height: image.height as usize, rgba: image.to_straight() })
        }
        None => decode_image(bytes),
    })
}

/// Decode raster image bytes into unpremultiplied RGBA8 pixels under bounded size limits.
fn decode_image(bytes: &[u8]) -> Result<CopyImage, String> {
    if bytes.len() as u64 > paste_picture::MAX_FILE_BYTES {
        return Err("the picture file is larger than 200 MB".into());
    }
    let (w, h) = wordcraft_geom::picture::dimensions(bytes).ok_or_else(|| "unsupported or unreadable picture".to_string())?;
    let pixels = (w as usize).checked_mul(h as usize);
    if w == 0
        || h == 0
        || w as usize > paste_picture::MAX_SIDE
        || h as usize > paste_picture::MAX_SIDE
        || pixels.is_none_or(|n| n > paste_picture::MAX_PIXELS)
    {
        return Err(format!("the picture is too large to copy ({w} × {h} pixels)"));
    }
    let budget = (paste_picture::MAX_PIXELS as u64).saturating_mul(8);
    let img = wordcraft_geom::picture::decode_for_drawing(bytes, budget, paste_picture::MAX_SIDE as u32).map_err(|e| e.to_string())?;
    let rgba = img.into_rgba8();
    Ok(CopyImage { width: w as usize, height: h as usize, rgba: rgba.into_raw() })
}

/// Format names worth showing: not the clipboard protocol's own bookkeeping targets.
fn shown(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && !matches!(n, "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "SAVE_TARGETS" | "DELETE" | "INCR")
        && !n.starts_with("chromium/")
        && !n.starts_with("application/x-qt-")
}

/// What to say when a paste found nothing it can use: the formats on the clipboard when the
/// host lists them (#833), else that it is empty.
pub(crate) fn nothing_to_paste(app: &WordApp) -> String {
    let names: Vec<String> = app.services.clipboard_formats.as_ref().map(|f| f()).unwrap_or_default();
    let mut shown_names: Vec<String> = Vec::new();
    for n in names.iter().filter(|n| shown(n)) {
        let n: String = n.trim().chars().take(MAX_NAME_CHARS).collect();
        if !shown_names.contains(&n) {
            shown_names.push(n);
        }
    }
    if shown_names.is_empty() {
        return "the clipboard is empty".into();
    }
    let more = shown_names.len().saturating_sub(MAX_NAMES);
    shown_names.truncate(MAX_NAMES);
    let mut list = shown_names.join(", ");
    if more > 0 {
        list.push_str(&format!(" and {more} more"));
    }
    format!("nothing on the clipboard can be pasted here (it holds {list})")
}

/// A paste that found the clipboard empty, explained (#833): the status bar says what is there.
pub(crate) fn explain(app: &mut WordApp, id: &str, r: Result<Value, String>) -> Result<Value, String> {
    match r {
        Err(e) if is_paste(id) && e == "the clipboard is empty" => {
            let e = nothing_to_paste(app);
            app.status(e.clone());
            Err(e)
        }
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use crate::paste_picture::ClipboardPicture;
    use serde_json::json;
    use wordcraft_engine::Session;

    fn app(services: Services) -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::new()), services)
    }

    fn first_para(a: &WordApp) -> String {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).map(|p| p.text.clone()).unwrap_or_default()
    }

    fn bold_at(a: &WordApp, off: usize) -> bool {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
    }

    /// Ctrl+V (a paste event with the text) and the ribbon's Paste keep another program's
    /// formatting from the clipboard's HTML (#687); Keep Text Only doesn't.
    #[test]
    fn paste_keeps_formatting_from_the_system_clipboard_html() {
        let services = Services {
            clipboard_text: Some(Box::new(|| Some("plain strong".into()))),
            clipboard_html: Some(Box::new(|| Some("<p>plain <b>strong</b></p>".into()))),
            ..Default::default()
        };
        let mut a = app(services);
        // Ctrl+V: the paste event carries the text.
        a.run("edit.paste", json!({"text": "plain strong"})).unwrap();
        assert_eq!(first_para(&a), "plain strong");
        assert!(!bold_at(&a, 0) && bold_at(&a, 7));
        a.run("edit.undo", json!({})).unwrap();
        // The ribbon's Paste sends nothing.
        a.run("edit.paste", json!({})).unwrap();
        assert!(bold_at(&a, 7));
        a.run("edit.undo", json!({})).unwrap();
        // Merge Formatting inserts it, keeping the bold.
        a.run("edit.pasteMerge", json!({})).unwrap();
        assert_eq!(first_para(&a), "plain strong");
        assert!(bold_at(&a, 7));
        a.run("edit.undo", json!({})).unwrap();
        a.run("edit.pasteText", json!({})).unwrap();
        assert!(!bold_at(&a, 7));
        // Paste Special lists what is on the system clipboard.
        let r = a.run("edit.pasteSpecial", json!({})).unwrap();
        let ids: Vec<&str> = r["formats"].as_array().unwrap().iter().filter_map(|f| f["id"].as_str()).collect();
        assert_eq!(ids, ["html", "text"]);
    }

    /// Browser (WA F7): the ribbon's Paste has no clipboard text to read at once, so it asks the
    /// browser (`navigator.clipboard.readText()`), and pastes the answer when it comes. A refused
    /// or empty read pastes WordCraft's own copy, as before.
    #[test]
    fn ribbon_paste_in_a_browser_waits_for_the_clipboard() {
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let asked = reads.clone();
        let services = Services {
            browser_clipboard: Some(BrowserClipboard::new(Box::new(move |answer: ClipboardAnswer| {
                asked.set(asked.get() + 1);
                *answer.lock().unwrap() = Some(if asked.get() == 1 { "from the browser".into() } else { String::new() });
            }))),
            ..Default::default()
        };
        let mut a = app(services);
        let r = a.run("edit.paste", json!({})).unwrap();
        assert_eq!(r["pending"], "clipboard");
        assert_eq!(first_para(&a), "", "nothing pasted before the browser answers");
        a.drain_browser_clipboard();
        assert_eq!(first_para(&a), "from the browser");
        assert_eq!(reads.get(), 1, "the answer is pasted, not asked for again");
        // Ctrl+V's paste event carries its text: no read.
        a.run("edit.paste", json!({"text": " typed"})).unwrap();
        assert_eq!(reads.get(), 1);
        // An empty answer pastes the app's own copy.
        a.run("select.all", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        a.run("edit.paste", json!({})).unwrap();
        a.drain_browser_clipboard();
        assert_eq!(reads.get(), 2);
        assert_eq!(first_para(&a), "from the browser typed");
    }

    /// Only the user's Paste (ribbon, context menu, shortcut: [`WordApp::run`]) waits for the
    /// browser's clipboard. A script, an agent or the control channel ([`WordApp::execute`],
    /// `engine.execute`) pastes at once, as before, and its result is the paste's own.
    #[test]
    fn a_scripted_paste_in_a_browser_does_not_wait_for_the_clipboard() {
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let asked = reads.clone();
        let services = Services {
            browser_clipboard: Some(BrowserClipboard::new(Box::new(move |answer: ClipboardAnswer| {
                asked.set(asked.get() + 1);
                *answer.lock().unwrap() = Some("from the browser".into());
            }))),
            ..Default::default()
        };
        let mut a = app(services);
        a.session.run("text.insert", &json!({"text": "own"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        let r = a.execute("edit.paste", json!({}));
        assert!(r.as_ref().is_ok_and(|v| v.get("pending").is_none()), "{r:?}");
        let ctx = egui::Context::default();
        let (req, _reply) = crate::ControlRequest::new("engine.execute", json!({"command": "edit.paste", "params": {}}));
        match crate::control::handle(&mut a, &ctx, &req) {
            crate::control::Outcome::Done(v) => assert!(v["ok"] == true && v["result"].get("pending").is_none(), "{v}"),
            crate::control::Outcome::Screenshot { .. } => panic!("not a reply"),
        }
        assert_eq!(reads.get(), 0, "no browser clipboard read for a script");
        a.drain_browser_clipboard();
        assert!(!first_para(&a).contains("from the browser"), "nothing pastes later");
        // The user's Paste still asks the browser.
        assert_eq!(a.run("edit.paste", json!({})).unwrap()["pending"], "clipboard");
        assert_eq!(reads.get(), 1);
    }

    /// RTF is used where the clipboard has no HTML; oversized payloads are dropped, not pasted.
    #[test]
    fn rtf_and_oversized_clipboard_payloads() {
        let services = Services {
            clipboard_text: Some(Box::new(|| Some("bold".into()))),
            clipboard_html: Some(Box::new(|| Some(format!("<b>{}</b>", "x".repeat(MAX_PASTE_BYTES))))),
            clipboard_rtf: Some(Box::new(|| Some(r"{\rtf1\ansi {\b bold}}".into()))),
            ..Default::default()
        };
        let mut a = app(services);
        a.run("edit.paste", json!({})).unwrap();
        assert_eq!(first_para(&a), "bold");
        assert!(bold_at(&a, 0), "the RTF's bold, not the oversized HTML");
    }

    /// Paste Special lists a picture on the system clipboard and pastes it.
    #[test]
    fn paste_special_offers_the_clipboard_picture() {
        let services = Services {
            clipboard_picture: Some(Box::new(|| Some(ClipboardPicture::Pixels { width: 4, height: 4, rgba: vec![200; 64] }))),
            ..Default::default()
        };
        let mut a = app(services);
        let r = a.run("edit.pasteSpecial", json!({})).unwrap();
        let ids: Vec<&str> = r["formats"].as_array().unwrap().iter().filter_map(|f| f["id"].as_str()).collect();
        assert_eq!(ids, ["picture"]);
        // Choosing it in the dialog (or naming it) pastes the picture.
        let r = a.run("edit.pasteSpecial", json!({"as": "picture"})).unwrap();
        assert_eq!(r["pastedAs"], "picture");
        assert_eq!(a.session.doc.media.len(), 1);
    }

    /// A clipboard holding nothing WordCraft can paste says what it holds (#833); one that can't
    /// be read says why; a truly empty one says it is empty.
    #[test]
    fn nothing_to_paste_says_what_the_clipboard_holds() {
        let services = Services {
            clipboard_formats: Some(Box::new(|| vec!["TARGETS".into(), "image/x-unknown".into(), "text/x-moz-url".into(), "image/x-unknown".into()])),
            clipboard_picture: Some(Box::new(|| None)),
            ..Default::default()
        };
        let mut a = app(services);
        let e = a.run("edit.paste", json!({})).unwrap_err();
        assert_eq!(e, "nothing on the clipboard can be pasted here (it holds image/x-unknown, text/x-moz-url)");
        assert_eq!(a.run("edit.pasteMerge", json!({})).unwrap_err(), e);
        let many = Services { clipboard_formats: Some(Box::new(|| (0..20).map(|i| format!("f{i}")).collect())), ..Default::default() };
        assert!(nothing_to_paste(&app(many)).ends_with("f5 and 14 more)"));
        let mut a = app(Services::default());
        assert_eq!(a.run("edit.paste", json!({})).unwrap_err(), "the clipboard is empty");
        let unreadable = Services {
            clipboard_picture: Some(Box::new(|| Some(ClipboardPicture::Unreadable("its format isn't supported".into())))),
            ..Default::default()
        };
        let e = app(unreadable).run("edit.paste", json!({})).unwrap_err();
        assert!(e.contains("couldn't be read") && e.contains("isn't supported"), "{e}");
    }

    #[test]
    fn copying_an_equation_puts_its_html_on_the_system_clipboard() {
        // #816: the host gets HTML with the equation as MathML beside the text, and RTF.
        let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(String, String, String, String)>::new()));
        let sink = got.clone();
        let mut a = app(Services {
            set_clipboard_rich: Some(Box::new(move |t, h, r, m| {
                sink.borrow_mut().push((h.to_string(), t.to_string(), m.to_string(), r.to_string()));
                true
            })),
            ..Default::default()
        });
        a.run("document.setText", json!({"text": "Speed "})).unwrap();
        a.run("caret.docEnd", json!({})).unwrap();
        a.run("insert.equation", json!({"linear": "y=2x_s", "edit": false})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = egui::Context::default();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        let got_now = got.borrow().clone();
        assert_eq!(got_now.len(), 1);
        assert!(got_now[0].0.contains("<math") && got_now[0].1.contains("y=2x_s"), "{got_now:?}");
        // With text around it, no MathML formats: Word would paste the equation alone (#1297).
        assert!(got_now[0].2.is_empty(), "{got_now:?}");
        // Text without an equation gets HTML too, so other programs keep its formatting (#1523),
        // and RTF for the programs that read that (gap-clipboard-rtf).
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        let got_now = got.borrow().clone();
        assert_eq!(got_now.len(), 2);
        assert!(got_now[1].0.contains("Speed") && !got_now[1].0.contains("<math") && got_now[1].1 == "Speed", "{got_now:?}");
        assert!(got_now[1].2.is_empty(), "{got_now:?}");
        assert!(got_now[1].3.starts_with("{\\rtf1") && got_now[1].3.contains("Speed"), "{got_now:?}");
        // The equation alone: its MathML for the platform's MathML formats too (#1297).
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 9}})).unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        let got_now = got.borrow().clone();
        assert_eq!(got_now.len(), 3);
        assert!(got_now[2].2.starts_with("<math") && got_now[2].2.contains("<msub>") && got_now[2].1 == "y=2x_s", "{got_now:?}");
    }

    #[test]
    fn copying_an_image_publishes_image_and_html_to_system_clipboard() {
        let got_image = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(usize, usize, String, String)>::new()));
        let sink = got_image.clone();
        let services = Services {
            set_clipboard_image: Some(Box::new(move |img, html, text| {
                sink.borrow_mut().push((img.width, img.height, html.to_string(), text.to_string()));
                true
            })),
            ..Default::default()
        };
        let mut a = app(services);
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = egui::Context::default();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(a.clipboard_published);
        let got = got_image.borrow().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 2);
        assert_eq!(got[0].1, 2);
        assert!(got[0].2.contains("<img src=\"data:image/png;base64,"));
    }

    #[test]
    fn pasting_own_image_uses_private_clipboard_fragment() {
        let services =
            Services { set_clipboard_image: Some(Box::new(|_, _, _| true)), clipboard_is_own: Some(Box::new(|| true)), ..Default::default() };
        let mut a = app(services);
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = egui::Context::default();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(a.clipboard_published);

        a.run("document.setText", json!({"text": ""})).unwrap();
        assert_eq!(a.session.doc.body.len(), 1);
        assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty());

        let mut params = json!({});
        fill(&mut a, "edit.paste", &mut params);
        assert_eq!(params.get("privateClipboard"), Some(&Value::Bool(true)));
        a.run("edit.paste", params).unwrap();

        assert!(!a.session.doc.media.is_empty());
    }

    /// Paste Special captures ownership when it opens; `fill` must keep that captured value
    /// when the dialog submits, even if the clipboard changed meanwhile. Callers that pass no
    /// flag still get it read from the clipboard ownership service.
    #[test]
    fn fill_keeps_a_callers_private_clipboard_flag() {
        let services = Services { clipboard_is_own: Some(Box::new(|| true)), ..Default::default() };
        let mut a = app(services);
        a.clipboard_published = true;

        let mut params = json!({"privateClipboard": false, "text": "Bold"});
        fill(&mut a, "edit.pasteSpecial", &mut params);
        assert_eq!(params.get("privateClipboard"), Some(&Value::Bool(false)), "the captured flag wins");

        let mut params = json!({});
        fill(&mut a, "edit.paste", &mut params);
        assert_eq!(params.get("privateClipboard"), Some(&Value::Bool(true)), "without a flag fill reads ownership");
    }

    #[test]
    fn empty_copy_does_not_publish_or_overwrite_clipboard_state() {
        let got_image = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(usize, usize, String, String)>::new()));
        let sink = got_image.clone();
        let services = Services {
            set_clipboard_image: Some(Box::new(move |img, html, text| {
                sink.borrow_mut().push((img.width, img.height, html.to_string(), text.to_string()));
                true
            })),
            ..Default::default()
        };
        let mut a = app(services);
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = egui::Context::default();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(a.clipboard_published);
        assert_eq!(got_image.borrow().len(), 1);

        a.run("caret.docEnd", json!({})).unwrap();
        assert!(a.session.sel.is_collapsed());

        let empty_r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &empty_r);

        assert_eq!(got_image.borrow().len(), 1, "empty copy must not call set_clipboard_image");
        assert!(a.clipboard_published, "empty copy must not change published-copy state");

        let mut a2 = app(Services { set_clipboard_image: Some(Box::new(|_, _, _| true)), ..Default::default() });
        assert!(!a2.clipboard_published);
        let empty_r2 = a2.run("edit.copy", json!({})).unwrap();
        put_result(&mut a2, &ctx, &empty_r2);
        assert!(!a2.clipboard_published, "empty copy must not change published-copy state when false");
    }

    /// A web window: its browser paste queue, and a copy hook that marks copies as the page does.
    fn web_app() -> (WordApp, BrowserPaste, std::rc::Rc<std::cell::RefCell<String>>) {
        let bp = BrowserPaste::default();
        let copied = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let (marks, sink) = (bp.clone(), copied.clone());
        let n = std::cell::Cell::new(0);
        let services = Services {
            set_clipboard_rich: Some(Box::new(move |_t, h, _r, _m| {
                n.set(n.get() + 1);
                *sink.borrow_mut() = marks.mark_copy(h, &format!("tab1copy{}", n.get()));
                true
            })),
            browser_paste: Some(bp.clone()),
            pasted: Some(Default::default()),
            ..Default::default()
        };
        (app(services), bp, copied)
    }

    /// One frame's browser paste: the paste event it makes, run as Ctrl+V runs it.
    fn browser_frame(a: &mut WordApp) -> Vec<egui::Event> {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        a.take_browser_paste(&ctx, &mut raw);
        for e in &raw.events {
            if let egui::Event::Paste(t) = e {
                a.run("edit.paste", json!({"text": t})).unwrap();
            }
        }
        raw.events
    }

    fn pasted_pictures(a: &WordApp) -> usize {
        a.services.pasted.as_ref().map_or(0, |p| p.lock().unwrap().len())
    }

    const OTHER_HTML: &str = "<p><span style=\"color:#ff0000\">red</span> <b>strong</b></p>";

    /// CP-W12: Ctrl+V in a browser keeps another program's formatting: the page's paste listener
    /// hands the HTML with the text, for that paste only.
    #[test]
    fn a_browser_paste_keeps_the_html_formatting_for_that_paste_only() {
        let (mut a, bp, _) = web_app();
        bp.push(PastePayload { text: "red strong".into(), html: Some(OTHER_HTML.into()), ..Default::default() });
        let events = browser_frame(&mut a);
        assert_eq!(events.len(), 1, "one paste event");
        assert_eq!(first_para(&a), "red strong");
        assert!(bold_at(&a, 4), "the HTML's bold came with it");
        // The next frame has no paste: a later Paste doesn't find that HTML.
        assert!(browser_frame(&mut a).is_empty());
        a.run("select.all", json!({})).unwrap();
        a.run("edit.paste", json!({"text": "red strong"})).unwrap();
        assert!(!bold_at(&a, 4), "the HTML served one paste");
    }

    /// CP-W12: the window's own copy pastes back whole (its mark), another tab's through its HTML.
    #[test]
    fn a_browser_paste_of_this_windows_copy_is_its_own() {
        let (mut a, bp, copied) = web_app();
        a.run("text.insert", json!({"text": "mine"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = egui::Context::default();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        let own_html = copied.borrow().clone();
        assert!(copy_mark_of(&own_html).is_some(), "the copy is marked");
        let own = |a: &mut WordApp, html: &str| {
            bp.push(PastePayload { text: "mine".into(), html: Some(html.into()), ..Default::default() });
            let mut raw = egui::RawInput::default();
            a.take_browser_paste(&ctx, &mut raw);
            let mut params = json!({"text": "mine"});
            fill(a, "edit.paste", &mut params);
            params["privateClipboard"].clone()
        };
        assert_eq!(own(&mut a, &own_html), json!(true));
        assert_eq!(own(&mut a, &marked_html("<p>mine</p>", "othertab1")), json!(false), "another tab's copy");
        assert_eq!(own(&mut a, "<p>mine</p>"), json!(false), "another program's");
    }

    /// CP-W12: picture files beside the HTML are settled as web editors do.
    #[test]
    fn browser_paste_pictures_settle_against_the_html() {
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        // Word names its pictures as files the page can't read: the files fill them in, in order.
        let mut word = PastePayload {
            text: "a b".into(),
            html: Some("<p>a <img width=2 src=\"file:///C:/clip_image001.png\"> b</p>".into()),
            pictures: vec![png.clone()],
            ..Default::default()
        };
        assert!(settle_pictures(&mut word).is_empty());
        assert!(word.html.as_deref().is_some_and(|h| h.contains("src=\"data:image/png;base64,") && !h.contains("file:")), "{word:?}");
        // A copy with text and a picture of the whole selection beside it: the HTML is the paste.
        let mut snapshot =
            PastePayload { text: "a b".into(), html: Some("<p>a <b>b</b></p>".into()), pictures: vec![png.clone()], ..Default::default() };
        assert!(settle_pictures(&mut snapshot).is_empty() && snapshot.pictures.is_empty() && snapshot.html.is_some());
        // A browser's Copy Image: an `<img>` naming a web address, and the picture itself.
        let mut copy_image =
            PastePayload { html: Some("<img src=\"https://example.org/p.png\">".into()), pictures: vec![png.clone()], ..Default::default() };
        assert_eq!(settle_pictures(&mut copy_image).len(), 1);
        assert!(copy_image.html.is_none());
        // Text and a picture with no HTML: both.
        let mut both = PastePayload { text: "caption".into(), pictures: vec![png.clone()], ..Default::default() };
        assert_eq!(settle_pictures(&mut both).len(), 1);
        // Two named pictures and one file don't pair up: the HTML stays as it was.
        let two = "<p>x<img src=\"file:///a.png\"><img src=\"file:///b.png\"></p>";
        assert!(fill_html_pictures(two, std::slice::from_ref(&png)).is_none());
        // A data picture already carried is not one to fill; `data-src` is not `src`.
        assert!(fill_html_pictures("<img data-src=\"x\" src=\"data:image/png;base64,AA\">", std::slice::from_ref(&png)).is_none());
    }

    /// CP-W12: a paste of text and a screenshot keeps both: the text, then the picture after it.
    #[test]
    fn a_browser_paste_of_text_and_a_picture_keeps_both() {
        let (mut a, bp, _) = web_app();
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        bp.push(PastePayload { text: "caption".into(), pictures: vec![png.clone()], ..Default::default() });
        assert_eq!(browser_frame(&mut a).len(), 1);
        assert_eq!(first_para(&a), "caption");
        assert_eq!(pasted_pictures(&a), 0, "the picture waits for the frame after the text");
        browser_frame(&mut a);
        assert_eq!(pasted_pictures(&a), 1, "then goes where pasted pictures go");
        // A picture alone makes no paste event.
        bp.push(PastePayload { pictures: vec![png], ..Default::default() });
        assert!(browser_frame(&mut a).is_empty());
        assert_eq!(pasted_pictures(&a), 2);
    }

    /// CP-W12: the ribbon's Paste in a browser reads only text (the browser asks before more), so
    /// it says which key keeps the formatting; it never takes a paste event's HTML.
    #[test]
    fn a_browser_ribbon_paste_is_text_only_and_says_how_to_keep_formatting() {
        let (mut a, bp, _) = web_app();
        a.services.browser_clipboard = Some(BrowserClipboard::new(Box::new(|answer: ClipboardAnswer| {
            *answer.lock().unwrap() = Some("red strong".into());
        })));
        bp.0.borrow_mut().active = Some(PastePayload { text: "red strong".into(), html: Some(OTHER_HTML.into()), ..Default::default() });
        assert_eq!(a.run("edit.paste", json!({})).unwrap()["pending"], "clipboard");
        a.drain_browser_clipboard();
        assert_eq!(first_para(&a), "red strong");
        assert!(!bold_at(&a, 4), "text only");
        let status = a.status_msg.as_ref().map(|(m, _)| m.clone()).unwrap_or_default();
        assert_eq!(status, ribbon_paste_hint(&crate::widgets::key_text("Mod+V")));
        assert!(status.contains("V"), "{status}");
    }
}
