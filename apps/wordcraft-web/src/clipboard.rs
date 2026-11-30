//! Copy and paste with formatting and pictures in the browser (CP-W12).
//!
//! eframe reads and writes only the clipboard's text. Here the page takes the browser's own
//! `copy`, `cut` and `paste` events, which carry every format without a permission prompt:
//!
//! - Copy and Cut: eframe runs the app inside its `copy`/`cut` event, so the copy reaches
//!   [`Services::set_clipboard_rich`] while the event is still being dispatched. That hook puts
//!   the copy's HTML (pictures as PNG data) and text on the event's `clipboardData`. A copied
//!   picture on its own also goes to the clipboard as `image/png`, through
//!   `navigator.clipboard.write`, which only adds formats. A copy made outside the event (the
//!   ribbon's Copy) uses `navigator.clipboard.write` alone, inside the click's user activation.
//! - Paste: the `paste` event's text, HTML, RTF and picture files go to [`BrowserPaste`], which
//!   hands them to the next frame as egui's paste event, so Ctrl+V pastes another program's
//!   formatting and pictures the same way as on the desktop.
//!
//! The ribbon's Paste button still reads only the text (`navigator.clipboard.readText`): reading
//! more makes the browser ask first. It says that the paste key keeps the formatting.

use std::cell::{Cell, RefCell};

use wasm_bindgen::JsCast as _;
use wordcraft_ui_egui::Services;
use wordcraft_ui_egui::system_clipboard::{BrowserPaste, CopyImage, PastePayload};

/// Largest picture file one paste reads (as `insert.picture` allows).
const MAX_PASTED_BYTES: f64 = (200u32 << 20) as f64;
/// Most picture files one paste reads.
const MAX_PASTED_PICTURES: u32 = 20;

thread_local! {
    /// The `copy` or `cut` event being dispatched, for the copy hooks.
    static COPY_EVENT: RefCell<Option<web_sys::ClipboardEvent>> = const { RefCell::new(None) };
    /// Numbers the marks on this page's copies.
    static COPIES: Cell<u64> = const { Cell::new(0) };
}

/// Listen to the page's `copy`, `cut` and `paste` events, ahead of eframe's own listeners
/// (capture on the window). Paste events reach the app through `pastes`.
pub fn listen(canvas: web_sys::HtmlCanvasElement, pastes: BrowserPaste, ctx: egui::Context) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let on_copy = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
        COPY_EVENT.with(|c| *c.borrow_mut() = Some(e));
    });
    for name in ["copy", "cut"] {
        window.add_event_listener_with_callback_and_bool(name, on_copy.as_ref().unchecked_ref(), true).map_err(js)?;
    }
    // The listeners live as long as the page.
    on_copy.forget();
    let on_paste = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
        // Another field on the page (a host's own form) keeps its paste.
        if !app_has_focus(&canvas) {
            return;
        }
        let Some(data) = e.clipboard_data() else { return };
        let get = |kind: &str| data.get_data(kind).ok().filter(|t| !t.trim().is_empty());
        let paste = PastePayload {
            text: data.get_data("text/plain").unwrap_or_default().replace("\r\n", "\n"),
            html: get("text/html"),
            rtf: get("text/rtf"),
            pictures: Vec::new(),
        };
        let files = picture_files(&data);
        if paste.text.is_empty() && paste.html.is_none() && paste.rtf.is_none() && files.is_empty() {
            return;
        }
        // The app pastes it: eframe's own listener (text only) mustn't paste it again.
        e.stop_immediate_propagation();
        e.prevent_default();
        if files.is_empty() {
            pastes.push(paste);
            ctx.request_repaint();
            return;
        }
        // Picture files are read asynchronously; the paste waits for them, so its text and
        // pictures stay one paste.
        let pastes = pastes.clone();
        let ctx = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let mut paste = paste;
            for file in files {
                match wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await {
                    Ok(buf) => paste.pictures.push(js_sys::Uint8Array::new(&buf).to_vec()),
                    Err(e) => log::error!("couldn't read the pasted picture: {e:?}"),
                }
            }
            pastes.push(paste);
            ctx.request_repaint();
        });
    });
    window.add_event_listener_with_callback_and_bool("paste", on_paste.as_ref().unchecked_ref(), true).map_err(js)?;
    on_paste.forget();
    Ok(())
}

/// The picture files of a paste (a screenshot, a browser's Copy Image), up to the limits.
fn picture_files(data: &web_sys::DataTransfer) -> Vec<web_sys::File> {
    let Some(files) = data.files() else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..files.length().min(MAX_PASTED_PICTURES) {
        let Some(file) = files.get(i) else { continue };
        if !file.type_().starts_with("image/") {
            continue;
        }
        if file.size() > MAX_PASTED_BYTES {
            log::warn!("pasted picture is larger than 200 MB; not inserted");
            continue;
        }
        out.push(file);
    }
    out
}

/// Whether the app has the page's keyboard focus: its canvas, or eframe's hidden text input
/// beside it (where typing and IME go).
fn app_has_focus(canvas: &web_sys::HtmlCanvasElement) -> bool {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return false };
    if document.hidden() {
        return false;
    }
    let Some(active) = document.active_element() else { return false };
    let canvas: &web_sys::Element = canvas;
    if &active == canvas {
        return true;
    }
    active.tag_name().eq_ignore_ascii_case("input") && active.parent_node().is_some_and(|p| canvas.parent_node().is_some_and(|c| c == p))
}

/// The `copy` or `cut` event being dispatched now, if any.
fn copy_event() -> Option<web_sys::ClipboardEvent> {
    COPY_EVENT.with(|c| c.borrow().clone()).filter(|e| e.event_phase() != web_sys::Event::NONE)
}

/// A new mark for a copy of this page.
fn new_mark() -> String {
    let n = COPIES.with(|c| {
        c.set(c.get().wrapping_add(1));
        c.get()
    });
    // A random part tells this page's copies from another tab's.
    format!("{:x}{n:x}", (js_sys::Math::random() * f64::from(u32::MAX)) as u64)
}

/// Set the copy hooks and the paste queue on the web `Services`.
pub fn wire(services: &mut Services, pastes: BrowserPaste) {
    let marks = pastes.clone();
    services.set_clipboard_rich = Some(Box::new(move |text: &str, html: &str, _rtf: &str, _mathml: &str| {
        // RTF and MathML: browsers write only text, HTML and PNG to the system clipboard.
        let html = marks.mark_copy(html, &new_mark());
        match copy_event() {
            Some(e) if put_on_event(&e, text, &html) => true,
            _ => match write_item(text, &html, None) {
                Ok(()) => true,
                Err(e) => {
                    log::warn!("formatted copy unavailable: {e}");
                    false
                }
            },
        }
    }));
    let marks = pastes.clone();
    services.set_clipboard_image = Some(Box::new(move |image: &CopyImage, html: &str, text: &str| {
        let html = marks.mark_copy(html, &new_mark());
        let png = match wordcraft_ui_egui::paste_picture::png_from_rgba(image.width, image.height, image.rgba.clone()) {
            Ok(png) => Some(png),
            Err(e) => {
                log::warn!("copied picture not offered as PNG: {e}");
                None
            }
        };
        let on_event = copy_event().is_some_and(|e| put_on_event(&e, text, &html));
        // The event can't carry a picture file: the PNG goes through the asynchronous write,
        // with the HTML and text again, replacing them only once it succeeds.
        let written = match write_item(text, &html, png.as_deref()) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("copied picture not offered as PNG: {e}");
                false
            }
        };
        on_event || written
    }));
    services.browser_paste = Some(pastes);
}

/// Put the copy's HTML and text on the copy event's clipboard (the browser keeps them only when
/// the event's default is prevented, which eframe also does).
fn put_on_event(e: &web_sys::ClipboardEvent, text: &str, html: &str) -> bool {
    let Some(data) = e.clipboard_data() else { return false };
    if data.set_data("text/plain", text).is_err() || data.set_data("text/html", html).is_err() {
        return false;
    }
    e.prevent_default();
    true
}

/// Write text, HTML and a PNG to the clipboard with `navigator.clipboard.write` (secure context,
/// inside a user gesture), as GridCraft does; a refused write falls back to the text.
fn write_item(text: &str, html: &str, png: Option<&[u8]>) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    if !window.is_secure_context() {
        return Err("the browser's clipboard needs a secure (https) page".into());
    }
    let clipboard = window.navigator().clipboard();
    if !js_sys::Reflect::get(&clipboard, &"write".into()).map_err(js)?.is_function() {
        return Err("this browser can't write formatted copies".into());
    }
    let data = js_sys::Object::new();
    let blob = |mime: &str, part: &wasm_bindgen::JsValue| -> Result<web_sys::Blob, String> {
        let opts = web_sys::BlobPropertyBag::new();
        opts.set_type(mime);
        web_sys::Blob::new_with_u8_array_sequence_and_options(&js_sys::Array::of1(part), &opts).map_err(js)
    };
    for (mime, value) in [("text/html", html), ("text/plain", text)] {
        if !value.is_empty() {
            let b = blob(mime, &js_sys::Uint8Array::from(value.as_bytes()).into())?;
            js_sys::Reflect::set(&data, &mime.into(), &b).map_err(js)?;
        }
    }
    if let Some(png) = png {
        let b = blob("image/png", &js_sys::Uint8Array::from(png).into())?;
        js_sys::Reflect::set(&data, &"image/png".into(), &b).map_err(js)?;
    }
    let item = web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&data).map_err(js)?;
    let promise = clipboard.write(&js_sys::Array::of1(&item));
    let text = text.to_owned();
    let only_text = png.is_none();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = wasm_bindgen_futures::JsFuture::from(promise).await {
            log::warn!("formatted clipboard write refused: {e:?}");
            // A copy with its HTML already on the copy event keeps it; one written only here
            // keeps at least its text.
            if only_text
                && !text.is_empty()
                && let Err(e) = wasm_bindgen_futures::JsFuture::from(clipboard.write_text(&text)).await
            {
                log::error!("plain-text clipboard fallback also failed: {e:?}");
            }
        }
    });
    Ok(())
}
