//! The browser shell: web `Services`, drag-and-drop, the unsaved-changes guard and the eframe
//! web runner.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::JsCast as _;
use wordcraft_engine::Session;
use wordcraft_ui_egui::async_saves::{AsyncSaves, SaveOutcome};
use wordcraft_ui_egui::browser_saves::{self, BrowserHost, CopyHook, DownloadHook};
use wordcraft_ui_egui::system_clipboard::BrowserPaste;
use wordcraft_ui_egui::{Inbox, Services, WordApp};

const DOC_EXTS: &[&str] =
    &["docx", "docm", "dotx", "dotm", "doc", "dot", "odt", "ott", "fodt", "rtf", "txt", "md", "html", "htm", "mht", "mhtml", "tex", "json", "xml"];
const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "wmf", "emf"];
const RECIPIENT_EXTS: &[&str] = wordcraft_engine::cmd::mailings::RECIPIENT_EXTENSIONS;
mod font_store;
const CANVAS_ID: &str = "wordcraft_canvas";
const LOADING_ID: &str = "wordcraft_loading";

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing WordCraft, opens documents in
        // it and stores what it saves (`host`); unframed there is no parent, so that URL on its
        // own stays the normal app with downloads. `data-host="page"` on the canvas opts a page
        // in instead: it runs WordCraft in its own document and talks over DOM `CustomEvent`s
        // on the canvas (`host`). That page guards leaving it, so this one doesn't; a framing
        // page can't see the frame's unsaved changes, so a framed window guards itself.
        let bridge = crate::host::Bridge::detect(&canvas);
        let page_canvas = canvas.clone();
        let app_bridge = bridge.clone();
        let dirty = Rc::new(Cell::new(false));
        let saves = AsyncSaves::default();
        if crate::live_ticket::guards_own_leaving(bridge.as_ref().map(crate::host::Bridge::mode))
            && let Err(e) = guard_unload(dirty.clone(), saves.clone())
        {
            log::error!("no unsaved-changes guard: {e}");
        }
        // The page's visibility and closing, for the link (exclusive steps): the shell takes them in
        // its frame, and the listeners (below) hand them over at once when the runner is free.
        let page = crate::page_state::PageReports::new(document.hidden());
        let shell_page = page.clone();
        let live_page = page.clone();
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let runner = eframe::WebRunner::new();
        let result = runner
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    // Fonts the user added on an earlier visit (#582); the app notices them arrive.
                    font_store::load_all(cc.egui_ctx.clone());
                    // A browser drawing in software gets a one-time notice that editing may be slow (PERF2).
                    if let Some(render) = &cc.wgpu_render_state {
                        let info = render.adapter.get_info();
                        let cpu = info.device_type == eframe::wgpu::DeviceType::Cpu;
                        log::info!("wordcraft-web: wgpu backend {:?}, {} ({:?})", info.backend, info.name, info.device_type);
                        wordcraft_ui_egui::slow_graphics::renderer(&cc.egui_ctx, &info.name, cpu);
                    }
                    let inbox: Inbox = Inbox::default();
                    let pasted: Inbox = Inbox::default();
                    // Ctrl+C / Ctrl+V with the formatting and pictures: the page reads and writes
                    // the browser's clipboard events itself (eframe's carry text only).
                    let browser_paste = BrowserPaste::default();
                    if let Err(e) = crate::clipboard::listen(page_canvas.clone(), browser_paste.clone(), cc.egui_ctx.clone()) {
                        log::error!("formatted copy and paste is unavailable: {e}");
                    }
                    // The browser's locale picks the new document's paper, the units and the
                    // decimal separator (#838).
                    let region = wordcraft_ui_egui::i18n::system_region();
                    // In host mode the parent sends the document to edit; no sample meanwhile.
                    let sample = app_bridge.is_none() && query().contains("sample");
                    let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::blank_document(&region) };
                    let mut session = Session::new(doc);
                    session.system_region = region;
                    let messages = Rc::new(RefCell::new(Vec::new()));
                    let mut services = services(inbox.clone(), cc.egui_ctx.clone(), dirty.clone(), saves.clone(), messages.clone());
                    crate::clipboard::wire(&mut services, browser_paste);
                    let live_events = crate::host::LiveEvents::default();
                    let live = crate::host::Live::default().with_page(live_page);
                    let host_events = crate::host::HostEvents::default();
                    if let Some(bridge) = &app_bridge {
                        bridge.connect(&mut services, inbox.clone(), cc.egui_ctx.clone(), dirty.clone(), saves.clone(), host_events.clone());
                        bridge.listen_live(live_events.clone(), live.joining(), cc.egui_ctx.clone());
                        // Grammar check and AI help: only a framing page (`?host=parent`) can offer them.
                        if bridge.mode() == craft_web_host::Mode::Parent {
                            let assist_inbox = wordcraft_ui_egui::assist::AssistInbox::default();
                            services.assist = crate::assist::connect(assist_inbox.clone(), cc.egui_ctx.clone())
                                .map(|send| wordcraft_ui_egui::assist::AssistHost { send, inbox: assist_inbox });
                            // Comment @mentions: the page's `wordcraft:host` says whether it offers them.
                            let mention_inbox = wordcraft_ui_egui::mention::MentionInbox::default();
                            services.mentions = crate::mention::connect(mention_inbox.clone(), cc.egui_ctx.clone())
                                .map(|send| wordcraft_ui_egui::mention::MentionHost { send, inbox: mention_inbox });
                        }
                    }
                    let control = crate::api::install(cc.egui_ctx.clone());
                    let mut app = WordApp::new(session, services).with_control(control);
                    // Pasted pictures wait apart from dropped files: the app inserts one only when the page is the edit target (#1349).
                    app.services.pasted = Some(pasted);
                    app.autosave = false;
                    app.tell_about_font_downloads();
                    // Preferences from an earlier visit (#2132), as the desktop app reads `ui.json`.
                    let stored = stored_prefs();
                    crate::prefs::restore(&mut app, stored.as_deref());
                    // A region chosen in File › Options replaces the browser's for the first blank
                    // document too (#838).
                    if !sample && app.session.prefs.region.is_some() {
                        let doc = app.session.blank_document();
                        app.session.set_document(doc);
                    }
                    let mut prefs = crate::prefs::PrefsSync::new(stored);
                    // No document to show: start on File › Home, as the desktop app does (#766).
                    if !sample {
                        app.start_screen();
                    }
                    // The host's name for the user signs this visit's work, but isn't stored as the
                    // browser's own preference, which a visit outside the host would restore.
                    if app_bridge.is_some()
                        && let Some(author) = query_param("author")
                    {
                        let own = app.session.author.clone();
                        crate::host::Bridge::set_author(&mut app, &author);
                        prefs.keep_own_author(&app.session.author, &own);
                    }
                    Ok(Box::new(WebShell {
                        app,
                        inbox,
                        messages,
                        prefs,
                        live,
                        live_events,
                        bridge: app_bridge,
                        saves,
                        host_events,
                        page: shell_page,
                    }))
                }),
            )
            .await;
        if result.is_ok()
            && let Err(e) = listen_page_state(&runner, &page)
        {
            log::error!("the page's visibility is not reported to live editing: {e}");
        }
        // Ready only once the runner is up: starting can still fail after the app is made.
        if let Some(bridge) = &bridge {
            match &result {
                Ok(()) => bridge.post_ready(),
                Err(e) => bridge.post_failed(&format!("{e:?}")),
            }
        }
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>WordCraft failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
            }
        }
    });
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

fn query_param(key: &str) -> Option<String> {
    web_sys::UrlSearchParams::new_with_str(&query()).ok()?.get(key)
}

/// Wraps the app to read dropped files asynchronously (browsers can't read them synchronously)
/// and feed them through the inbox.
struct WebShell {
    app: WordApp,
    inbox: Inbox,
    messages: Rc<RefCell<Vec<String>>>,
    prefs: crate::prefs::PrefsSync,
    /// Live editing: the parent page's `live` messages and the session's tickets (`host`).
    live: crate::host::Live,
    live_events: crate::host::LiveEvents,
    /// The host page's bridge, when hosted: it says when saves go to the host.
    bridge: Option<crate::host::Bridge>,
    saves: AsyncSaves,
    host_events: crate::host::HostEvents,
    /// What the page reported about itself that the link has not heard yet.
    page: crate::page_state::PageReports,
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// The preferences stored on an earlier visit, if the browser allows storage.
fn stored_prefs() -> Option<String> {
    local_storage()?.get_item(crate::prefs::KEY).ok()?
}

impl eframe::App for WebShell {
    /// The page's listeners reach the shell through the runner (`app_mut`).
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    /// Runs one browser frame: forwards queued host messages to the status bar, advances the app,
    /// then writes changed preferences to browser storage immediately, because a reload or closed
    /// tab never runs the exit path.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let msgs = std::mem::take(&mut *self.messages.borrow_mut());
        for msg in msgs {
            self.app.status(msg);
        }
        self.live.frame(&mut self.app, &self.live_events, ctx);
        self.page.deliver(&mut self.app);
        if let Some(bridge) = &self.bridge {
            bridge.apply_saves(&mut self.app.services, &self.saves);
            bridge.apply_share(&mut self.app.services);
        }
        let arrived = std::mem::take(&mut *self.host_events.borrow_mut());
        for event in arrived {
            match event {
                crate::host::HostEvent::Saves | crate::host::HostEvent::Share => {}
                crate::host::HostEvent::FontsComing(coming) => self.app.host_fonts_coming(coming),
                crate::host::HostEvent::Font(file, bytes) => {
                    if let Err(e) = self.app.install_host_font(&file, &bytes) {
                        log::warn!("host font {file} not installed: {e}");
                    }
                }
            }
        }
        self.app.logic(ctx);
        // Store changed preferences straight away: a reload or closed tab runs no exit code (#2132).
        if let Some(json) = self.prefs.changed(&self.app) {
            match local_storage() {
                Some(store) => {
                    if let Err(e) = store.set_item(crate::prefs::KEY, &json) {
                        log::warn!("preferences: cannot save: {e:?}");
                    }
                }
                None => log::warn!("preferences: browser storage is unavailable"),
            }
        }
    }

    /// Forwards this frame's raw browser input to the app before widgets run.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
    }

    /// Draws the app. On the first pass of a visible frame it takes the browser's dropped files and
    /// spawns asynchronous byte reads into the inbox; later passes only draw.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Browser drops are input: take them only in the first real UI pass, never in a hidden
        // `run_logic` tick that still sees the previous shown frame's RawInput.
        if ui.ctx().current_pass_index() == 0 {
            let ctx = ui.ctx().clone();
            let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            for f in dropped {
                let inbox = self.inbox.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped".into());
                    match f.bytes_async().await {
                        Ok(bytes) => {
                            inbox.lock().unwrap_or_else(|e| e.into_inner()).push((name, bytes));
                            ctx.request_repaint();
                        }
                        Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                    }
                });
            }
        }
        self.app.ui(ui);
        wordcraft_ui_egui::slow_graphics::show(ui.ctx());
    }
}

/// `dirty` is the flag the `beforeunload` guard reads ([`guard_unload`]).
fn services(inbox: Inbox, ctx: egui::Context, dirty: Rc<Cell<bool>>, saves: AsyncSaves, messages: Rc<RefCell<Vec<String>>>) -> Services {
    let open_inbox = inbox.clone();
    let save_ctx = ctx.clone();
    let font_ctx = ctx.clone();
    let font_messages = messages.clone();
    let clipboard_ctx = ctx.clone();
    let mut services = Services {
        // The ribbon and context-menu Paste read the browser's clipboard (WA F7).
        browser_clipboard: Some(wordcraft_ui_egui::system_clipboard::BrowserClipboard::new(Box::new(move |answer| {
            read_clipboard_text(answer, clipboard_ctx.clone())
        }))),
        open_async: Some(Box::new(move |purpose: &str| {
            let inbox = open_inbox.clone();
            let ctx = ctx.clone();
            let dialog = if purpose == "picture" {
                rfd::AsyncFileDialog::new().add_filter("Pictures", IMAGE_EXTS)
            } else if purpose == "font" {
                rfd::AsyncFileDialog::new().add_filter("Fonts", wordcraft_fonts::FONT_FILE_EXTS)
            } else if purpose == "recipients" {
                rfd::AsyncFileDialog::new().add_filter("Recipient lists", RECIPIENT_EXTS)
            } else {
                rfd::AsyncFileDialog::new().add_filter("Documents", DOC_EXTS)
            };
            let many = purpose == "font";
            wasm_bindgen_futures::spawn_local(async move {
                // Add Font takes every selected file (#1789); the others one.
                let files = if many { dialog.pick_files().await.unwrap_or_default() } else { dialog.pick_file().await.into_iter().collect() };
                for file in files.into_iter().take(MAX_PICKED_FILES) {
                    let mut bytes = file.read().await;
                    let mut pending = inbox.lock().unwrap_or_else(|e| e.into_inner());
                    // Fonts waiting for the app to drain them stay under a byte cap. A file
                    // over it is queued empty, so Add Font reports that file on its own.
                    let held: usize = pending.iter().map(|(_, b)| b.len()).fold(0, usize::saturating_add);
                    if many && held.saturating_add(bytes.len()) > MAX_PENDING_PICKED_BYTES {
                        bytes = Vec::new();
                    }
                    pending.push((file.file_name(), bytes));
                    drop(pending);
                    ctx.request_repaint();
                }
            });
        })),
        // Exports ask for a name; the browser decides where the download goes.
        pick_save: Some(Box::new(|name: &str| Some(name.to_string()))),
        async_saves: Some(saves.clone()),
        print: Some(Box::new(print_pdf)),
        inbox: Some(inbox),
        on_dirty: Some(Box::new(move |d| dirty.set(d))),
        animations_enabled: Some(animations_enabled()),
        store_font: Some(Box::new(font_store::store)),
        forget_font: Some(Box::new(font_store::forget)),
        load_system_fonts: Some(Box::new(move || {
            load_system_fonts(font_ctx.clone(), font_messages.clone());
        })),
        ..Default::default()
    };
    // Save As / Export copies always download here, framed or not, and never go to a host page
    // (`browser_saves` in wordcraft-ui-egui; the host bridge rewires the rest).
    let download_save: DownloadHook = Box::new(move |path: &str, bytes: &[u8]| download(&saves, &save_ctx, path, bytes));
    browser_saves::wire(&mut services, BrowserHost::Plain, copy_hook(), download_save);
    services
}

/// Most files one multi-select pick (Add Font) reads.
const MAX_PICKED_FILES: usize = 2000;
/// Most bytes of picked fonts held in the inbox before the app drains them.
const MAX_PENDING_PICKED_BYTES: usize = 256 << 20;
/// Most local fonts one Load System Installed Fonts installs (a designer's machine has thousands).
const MAX_SYSTEM_FONTS: usize = 500;
/// Most font bytes one Load System Installed Fonts reads into memory (wasm memory is small).
const MAX_SYSTEM_FONT_BYTES: usize = 256 << 20;
/// Most local fonts looked at, installed or not (already available, unreadable, too big).
const MAX_SYSTEM_FONTS_TRIED: u32 = 4000;

/// Query the browser's Local Font Access API (`window.queryLocalFonts()`) and install the faces
/// into the global font database, up to [`MAX_SYSTEM_FONTS`] faces and [`MAX_SYSTEM_FONT_BYTES`].
fn load_system_fonts(ctx: egui::Context, messages: Rc<RefCell<Vec<String>>>) {
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else {
            return;
        };
        let query_fn = match js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("queryLocalFonts")) {
            Ok(val) if val.is_function() => js_sys::Function::from(val),
            _ => {
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access is not supported by your browser.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_promise = match query_fn.call0(&window) {
            Ok(p) => js_sys::Promise::from(p),
            Err(e) => {
                log::warn!("queryLocalFonts call failed: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_val = match wasm_bindgen_futures::JsFuture::from(fonts_promise).await {
            Ok(val) => val,
            Err(e) => {
                log::warn!("queryLocalFonts promise rejected: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let font_list = js_sys::Array::from(&fonts_val);
        let len = font_list.length();
        let mut loaded = 0usize;
        let mut total_bytes = 0usize;
        for i in 0..len.min(MAX_SYSTEM_FONTS_TRIED) {
            if loaded >= MAX_SYSTEM_FONTS || total_bytes >= MAX_SYSTEM_FONT_BYTES {
                log::warn!("local fonts: stopped after {loaded} fonts ({total_bytes} bytes)");
                break;
            }
            let font_data = font_list.get(i);
            let Ok(blob_fn) = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("blob")) else {
                continue;
            };
            if !blob_fn.is_function() {
                continue;
            }
            let Ok(blob_val) = js_sys::Function::from(blob_fn).call0(&font_data) else {
                continue;
            };
            let Ok(blob_js) = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(blob_val)).await else {
                continue;
            };
            let Ok(blob) = blob_js.dyn_into::<web_sys::Blob>() else {
                continue;
            };
            // Skip a face too big on its own or for what is left of the budget, before reading it.
            let size = blob.size().clamp(0.0, usize::MAX as f64) as usize;
            if size > wordcraft_fonts::MAX_FONT_FILE_BYTES || total_bytes.saturating_add(size) > MAX_SYSTEM_FONT_BYTES {
                continue;
            }
            let Ok(array_buffer) = wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await else {
                continue;
            };
            let bytes = js_sys::Uint8Array::new(&array_buffer).to_vec();
            if bytes.len() > wordcraft_fonts::MAX_FONT_FILE_BYTES {
                continue;
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            let ps_name = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("postscriptName"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| format!("local-font-{i}"));
            let name = format!("{ps_name}.ttf");
            match wordcraft_fonts::FontDb::global().install_font(&name, &bytes) {
                Ok(_) => loaded += 1,
                Err(wordcraft_fonts::UserFontError::AlreadyAvailable(_)) => {}
                Err(e) => log::warn!("local font {name} skipped: {e}"),
            }
        }
        if loaded > 0 {
            let msg = wordcraft_ui_egui::i18n::fmt(wordcraft_ui_egui::i18n::t("Loaded {count} system fonts."), &[("count", &loaded.to_string())]);
            messages.borrow_mut().push(msg);
        } else {
            messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("All system fonts are already available.").to_string());
        }
        ctx.request_repaint();
    });
}

/// Whether the system has animation effects on, as the browser passes it on: off while the
/// `prefers-reduced-motion: reduce` media query matches. `None` when the browser can't say. The
/// query is made once and asked every frame; it follows the system's setting by itself.
fn animations_enabled() -> Box<dyn Fn() -> Option<bool>> {
    let reduce = web_sys::window().and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten());
    Box::new(move || reduce.as_ref().map(|query| !query.matches()))
}

/// Closing, reloading or leaving the tab with unsaved changes asks first. Browsers show their own
/// confirmation (a page can only ask for it), so there is no Save button: Cancel, then File › Save.
fn guard_unload(dirty: Rc<Cell<bool>>, saves: AsyncSaves) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_unload = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        // A save still in the browser's picker hasn't written anything yet.
        if dirty.get() || saves.pending() > 0 {
            e.prevent_default();
            // Older browsers ask only when `returnValue` is set.
            e.set_return_value("unsaved changes");
        }
    });
    window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_unload.forget();
    Ok(())
}

/// Tell the live link when the page is hidden or shown (`visibilitychange`, `pageshow`) and when it
/// is closing (`pagehide`), so a hidden tab is not waited for in a step and a closing one
/// replays and sends what it kept at once. A hidden tab's frames run only about once a second, so
/// the report goes to the app from the listener itself when the runner is free; the shell's frame
/// takes it otherwise.
fn listen_page_state(runner: &eframe::WebRunner, page: &crate::page_state::PageReports) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let hand_over = {
        let (runner, page) = (runner.clone(), page.clone());
        move || {
            if let Some(mut shell) = runner.app_mut::<WebShell>() {
                page.deliver(&mut shell.app);
            }
        }
    };
    let on_visibility = {
        let (page, document, hand_over) = (page.clone(), document.clone(), hand_over.clone());
        wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            page.visibility(document.hidden());
            hand_over();
        })
    };
    document.add_event_listener_with_callback("visibilitychange", on_visibility.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    let on_hide = {
        let (page, hand_over) = (page.clone(), hand_over.clone());
        wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::PageTransitionEvent)>::new(move |e: web_sys::PageTransitionEvent| {
            page.closing(e.persisted());
            hand_over();
        })
    };
    window.add_event_listener_with_callback("pagehide", on_hide.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    let on_show = {
        let (page, document, hand_over) = (page.clone(), document.clone(), hand_over.clone());
        wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::PageTransitionEvent)>::new(move |e: web_sys::PageTransitionEvent| {
            // A page the browser kept (back-forward cache) is live again; a fresh load is not a restore.
            if e.persisted() {
                page.restored(document.hidden());
                hand_over();
            }
        })
    };
    window.add_event_listener_with_callback("pageshow", on_show.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The page may have been hidden or shown while the runner started, before these listeners
    // were in: take what it is now, through the same path as every later change.
    page.sync(document.hidden());
    hand_over();
    // The listeners live as long as the page.
    on_visibility.forget();
    on_hide.forget();
    on_show.forget();
    Ok(())
}

/// Trigger a browser save dialog or download of `bytes` named after the last component of `path`.
fn download(saves: &AsyncSaves, ctx: &egui::Context, path: &str, bytes: &[u8]) -> Result<(), String> {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "document".into());
    let window = web_sys::window().ok_or("no window")?;

    // On browsers supporting the File System Access API (Chromium: Chrome, Edge, etc.),
    // `showSaveFilePicker` lets the user choose the save location and filename natively.
    if let Ok(picker_val) = js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("showSaveFilePicker"))
        && let Ok(picker_fn) = picker_val.dyn_into::<js_sys::Function>()
    {
        match trigger_save_file_picker(saves, ctx, &window, &picker_fn, &name, bytes) {
            Ok(()) => return Ok(()),
            Err(e) => {
                log::warn!("showSaveFilePicker failed: {e}; falling back to anchor download");
            }
        }
    }

    // Fallback for browsers without showSaveFilePicker (e.g. Firefox, Safari):
    anchor_download(&name, bytes)
}

fn trigger_save_file_picker(
    saves: &AsyncSaves,
    ctx: &egui::Context,
    window: &web_sys::Window,
    picker_fn: &js_sys::Function,
    name: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let ext = std::path::Path::new(name).extension().and_then(std::ffi::OsStr::to_str).unwrap_or("docx").to_ascii_lowercase();
    let dot_ext = format!(".{ext}");
    let mime = wordcraft_ui_egui::save_as::mime_of(name);

    let accept_obj = js_sys::Object::new();
    let exts_arr = js_sys::Array::new();
    exts_arr.push(&wasm_bindgen::JsValue::from_str(&dot_ext));
    let _ = js_sys::Reflect::set(&accept_obj, &wasm_bindgen::JsValue::from_str(mime), &exts_arr);

    // Our own neutral description: the format's name, as its extension says it.
    let type_desc = match ext.as_str() {
        "htm" => "HTML".to_string(),
        "txt" => "Text".to_string(),
        e if !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()) => e.to_ascii_uppercase(),
        _ => "Document".to_string(),
    };

    let type_obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&type_obj, &wasm_bindgen::JsValue::from_str("description"), &wasm_bindgen::JsValue::from_str(&type_desc));
    let _ = js_sys::Reflect::set(&type_obj, &wasm_bindgen::JsValue::from_str("accept"), &accept_obj);

    let types_arr = js_sys::Array::new();
    types_arr.push(&type_obj);

    let picker_opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&picker_opts, &wasm_bindgen::JsValue::from_str("suggestedName"), &wasm_bindgen::JsValue::from_str(name));
    let _ = js_sys::Reflect::set(&picker_opts, &wasm_bindgen::JsValue::from_str("types"), &types_arr);

    // Call showSaveFilePicker synchronously while transient user activation is active:
    let prom_val = picker_fn.call1(window, &picker_opts).map_err(js)?;
    let prom: js_sys::Promise = prom_val.dyn_into().map_err(|_| "not a promise".to_string())?;

    let bytes_vec = bytes.to_vec();
    let saves = saves.clone();
    let ctx = ctx.clone();
    let name = name.to_string();
    // The app holds back a Save Changes prompt's New/Open until this ticket ends (#1315).
    let ticket = saves.start();
    wasm_bindgen_futures::spawn_local(async move {
        // The document counts as saved only once the file is written and closed.
        let outcome = match wasm_bindgen_futures::JsFuture::from(prom).await {
            Ok(handle_val) => match write_file_handle(&handle_val, &bytes_vec).await {
                Ok(()) => {
                    log::info!("saved {name} through the save picker");
                    SaveOutcome::Saved
                }
                Err(e) => {
                    log::error!("couldn't write {name}: {e}");
                    SaveOutcome::Failed(e)
                }
            },
            Err(e) => {
                let err_name =
                    js_sys::Reflect::get(&e, &wasm_bindgen::JsValue::from_str("name")).ok().and_then(|v| v.as_string()).unwrap_or_default();
                // A browser can expose the picker but reject its promise (for example in
                // a cross-origin iframe). Use the same download path as an absent API;
                // cancelling a picker must never start an unwanted download (#1246).
                crate::save_fallback::picker_rejected(&err_name, || anchor_download(&name, &bytes_vec))
            }
        };
        saves.finish(ticket, outcome);
        ctx.request_repaint();
    });
    Ok(())
}

async fn write_file_handle(handle: &wasm_bindgen::JsValue, bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let create_fn: js_sys::Function = js_sys::Reflect::get(handle, &wasm_bindgen::JsValue::from_str("createWritable"))
        .map_err(js)?
        .dyn_into()
        .map_err(|_| "createWritable is not a function".to_string())?;
    let stream_prom: js_sys::Promise = create_fn.call0(handle).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    let stream = wasm_bindgen_futures::JsFuture::from(stream_prom).await.map_err(js)?;

    let write_fn: js_sys::Function = js_sys::Reflect::get(&stream, &wasm_bindgen::JsValue::from_str("write"))
        .map_err(js)?
        .dyn_into()
        .map_err(|_| "write is not a function".to_string())?;
    let uint8 = js_sys::Uint8Array::from(bytes);
    let write_prom: js_sys::Promise = write_fn.call1(&stream, &uint8).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    wasm_bindgen_futures::JsFuture::from(write_prom).await.map_err(js)?;

    let close_fn: js_sys::Function = js_sys::Reflect::get(&stream, &wasm_bindgen::JsValue::from_str("close"))
        .map_err(js)?
        .dyn_into()
        .map_err(|_| "close is not a function".to_string())?;
    let close_prom: js_sys::Promise = close_fn.call0(&stream).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    wasm_bindgen_futures::JsFuture::from(close_prom).await.map_err(js)?;
    Ok(())
}

/// Read the browser's clipboard text (`navigator.clipboard.readText()`) into `answer` and wake
/// the app; a browser without it, or a refused read, answers empty (the app's own copy pastes).
fn read_clipboard_text(answer: wordcraft_ui_egui::system_clipboard::ClipboardAnswer, ctx: egui::Context) {
    let get = |target: &wasm_bindgen::JsValue, key: &str| js_sys::Reflect::get(target, &wasm_bindgen::JsValue::from_str(key)).ok();
    let promise = web_sys::window()
        .and_then(|w| get(&w, "navigator"))
        .and_then(|n| get(&n, "clipboard"))
        .filter(|c| !c.is_undefined() && !c.is_null())
        .and_then(|c| {
            let read = get(&c, "readText")?.dyn_into::<js_sys::Function>().ok()?;
            read.call0(&c).ok()?.dyn_into::<js_sys::Promise>().ok()
        });
    wasm_bindgen_futures::spawn_local(async move {
        let text = match promise {
            Some(p) => match wasm_bindgen_futures::JsFuture::from(p).await {
                Ok(v) => v.as_string().unwrap_or_default(),
                Err(e) => {
                    log::warn!("the browser refused to read the clipboard: {e:?}");
                    String::new()
                }
            },
            None => String::new(),
        };
        *answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text);
        ctx.request_repaint();
    });
}

/// The browser download every Save As and Export copy goes to ([`browser_saves::wire`]).
pub(crate) fn copy_hook() -> CopyHook {
    Box::new(|name: &str, mime: &str, bytes: &[u8]| craft_web_host::web::download(name, mime, bytes))
}

/// A plain browser download of `bytes` named `name` (craft-web-host's `<a download>`, no
/// network), typed by its extension.
pub(crate) fn anchor_download(name: &str, bytes: &[u8]) -> Result<(), String> {
    craft_web_host::web::download(name, wordcraft_ui_egui::save_as::mime_of(name), bytes)
}

/// The hidden iframe the last print loaded its PDF into.
const PRINT_FRAME_ID: &str = "wordcraft-print-frame";

/// Opens `bytes` (a PDF) as an object URL in a hidden iframe and calls the
/// iframe's own `print()` once it has finished loading — this is the
/// standard way to drive the browser's native print dialog on a PDF without
/// a download or a popup window the browser might block. The previous
/// print's iframe and object URL are removed first, so only one copy of the
/// document's PDF stays in the page (the last one may still be printing).
fn print_pdf(bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;

    if let Some(old) = document.get_element_by_id(PRINT_FRAME_ID) {
        if let Ok(frame) = old.clone().dyn_into::<web_sys::HtmlIFrameElement>() {
            let src = frame.src();
            if src.starts_with("blob:") {
                web_sys::Url::revoke_object_url(&src).ok();
            }
        }
        old.remove();
    }

    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/pdf");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;

    let iframe: web_sys::HtmlIFrameElement =
        match document.create_element("iframe").map_err(js).and_then(|e| e.dyn_into().map_err(|_| "not an iframe".to_string())) {
            Ok(f) => f,
            Err(e) => {
                web_sys::Url::revoke_object_url(&url).ok();
                return Err(e);
            }
        };
    iframe.set_id(PRINT_FRAME_ID);
    let attached = iframe
        .style()
        .set_property("display", "none")
        .map_err(js)
        .and_then(|()| document.body().ok_or_else(|| "no body".to_string()))
        .and_then(|body| body.append_child(&iframe).map_err(js));
    if let Err(e) = attached {
        iframe.remove();
        web_sys::Url::revoke_object_url(&url).ok();
        return Err(e);
    }

    // `onload` fires once the PDF has actually rendered inside the iframe;
    // printing before that would show a blank page. Set the handler BEFORE
    // `src` so a fast/cached load can't fire before we're listening.
    let iframe_for_load = iframe.clone();
    let on_load = wasm_bindgen::closure::Closure::once_into_js(move || {
        if let Some(w) = iframe_for_load.content_window() {
            // Ignore errors: some browsers (notably Firefox with a built-in
            // PDF viewer) print fine but report a benign cross-origin-style
            // error back on this call.
            let _ = w.print();
        }
    });
    iframe.set_onload(Some(on_load.unchecked_ref()));
    iframe.set_src(&url);
    Ok(())
}
