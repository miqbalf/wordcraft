use super::*;

/// Builds an IME edit outcome test fixture with `selection_changed` false.
fn outcome(classified: bool, content: bool, state: bool, transformed: bool) -> ImeEditOutcome {
    ImeEditOutcome { classified, content_changed: content, state_changed: state, transformed, selection_changed: false }
}

/// The central gate: a classified no-op leaves an earlier receipt alone, while any
/// unprovable mutation forces `Other`.
#[test]
fn ime_receipt_gate_distinguishes_noop_from_unproven_mutation() {
    let same = egui::ImeMutationStamp::from_committed("ab", 2, 2, None);
    assert_eq!(classify_ime_proof(outcome(true, false, false, false), &same, &same), ImeProof::NoMutation);
    let changed = egui::ImeMutationStamp::from_committed("abx", 3, 3, None);
    assert_eq!(classify_ime_proof(outcome(true, true, true, false), &same, &changed), ImeProof::Certified);
    assert_eq!(classify_ime_proof(outcome(true, true, true, true), &same, &changed), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(outcome(false, false, true, false), &same, &changed), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(outcome(true, true, true, false), &same, &same), ImeProof::UnprovenMutation);
}

/// Unavailable receipts need both checked revisions and a strict increase; mixed transitions
/// need the unavailable endpoint's revision.
#[test]
fn ime_receipt_gate_checks_unavailable_revisions() {
    let ten = egui::ImeMutationStamp::unavailable_at_revision(10);
    let eleven = egui::ImeMutationStamp::unavailable_at_revision(11);
    let missing = egui::ImeMutationStamp::unavailable();
    let content = outcome(true, true, true, false);
    assert_eq!(classify_ime_proof(content, &ten, &eleven), ImeProof::Certified);
    assert_eq!(classify_ime_proof(content, &eleven, &ten), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(content, &ten, &ten), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(content, &missing, &eleven), ImeProof::UnprovenMutation);
    let available = egui::ImeMutationStamp::from_committed("abx", 3, 3, None);
    assert_eq!(classify_ime_proof(content, &ten, &available), ImeProof::Certified);
    assert_eq!(classify_ime_proof(content, &missing, &available), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(content, &available, &ten), ImeProof::Certified);
    assert_eq!(classify_ime_proof(content, &available, &missing), ImeProof::UnprovenMutation);
}

/// A revision-only unavailable change is a changed observation, not a no-op.
#[test]
fn ime_receipt_gate_treats_revision_only_changes_as_unproven() {
    let ten = egui::ImeMutationStamp::unavailable_at_revision(10);
    let eleven = egui::ImeMutationStamp::unavailable_at_revision(11);
    assert_eq!(classify_ime_proof(outcome(true, false, false, false), &ten, &eleven), ImeProof::UnprovenMutation);
}

/// An exhausted engine allocator emits `Unavailable` without a revision. It can never prove
/// a content change; a classified no-op still leaves an earlier receipt alone.
#[test]
fn ime_receipt_gate_rejects_exhausted_unavailable_stamps() {
    let exhausted = egui::ImeMutationStamp::unavailable();
    assert_eq!(classify_ime_proof(outcome(true, true, true, false), &exhausted, &exhausted), ImeProof::UnprovenMutation);
    assert_eq!(classify_ime_proof(outcome(true, false, false, false), &exhausted, &exhausted), ImeProof::NoMutation);
}

/// #1678: Ctrl+F1 collapses or expands the ribbon (not on macOS); plain F1 stays Help's.
#[test]
fn ctrl_f1_collapses_the_ribbon() {
    let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
    let expect = if cfg!(target_os = "macos") { None } else { Some(("ui.collapseRibbon", json!({}))) };
    assert_eq!(ui_shortcut(Key::F1, ctrl), expect);
    assert_eq!(ui_shortcut(Key::F1, Modifiers::NONE), None);
    assert_eq!(ui_shortcut(Key::F1, Modifiers { shift: true, ..ctrl }), None);
}

/// #1678: a Ctrl+F1 the user binds runs their command instead of collapsing the ribbon.
#[test]
fn a_bound_ctrl_f1_beats_the_ribbon_toggle() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Mod+F1": "view.focus"}}));
    assert!(dispatch(&mut a, Key::F1, Modifiers { ctrl: true, command: true, ..Default::default() }));
    assert!(a.session.view.focus_mode && !a.ui.ribbon_collapsed);
}

/// #1678 review: only Ctrl+F1 gives way to a binding; a user's Alt+Q binding leaves Alt+Q
/// opening the command search.
#[test]
fn a_bound_alt_q_still_opens_command_search() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Alt+Q": "view.focus"}}));
    assert!(dispatch(&mut a, Key::Q, Modifiers { alt: true, ..Default::default() }));
    if cfg!(target_os = "macos") {
        // Option+Q is no interface shortcut on macOS, so the binding runs.
        assert!(a.session.view.focus_mode);
    } else {
        assert!(!a.session.view.focus_mode, "the binding doesn't run");
        assert!(matches!(a.dialog, Some(crate::dialogs::Dialog::Commands { .. })), "Alt+Q opens the command search");
    }
}

#[test]
fn shift_backspace_still_erases() {
    assert_eq!(shift_variant_params("text.backspace"), Some(json!({})));
    assert_eq!(shift_variant_params("caret.left"), Some(json!({"extend": true})));
    assert_eq!(shift_variant_params("text.delete"), None);
}

#[test]
fn alt_q_opens_command_search() {
    let m = |alt, shift, command| egui::Modifiers { alt, shift, command, ..Default::default() };
    let tell_me = Some(("ui.dialog", json!({"name": "commands"})));
    if cfg!(target_os = "macos") {
        assert_eq!(ui_shortcut(Key::Q, m(true, false, false)), None, "Option+Q types a character");
    } else {
        assert_eq!(ui_shortcut(Key::Q, m(true, false, false)), tell_me);
    }
    assert_eq!(ui_shortcut(Key::Q, m(true, true, false)), None, "Alt+Shift+Q");
    assert_eq!(ui_shortcut(Key::Q, m(true, false, true)), None, "Mod+Alt+Q");
    assert_eq!(ui_shortcut(Key::Q, m(false, false, false)), None, "a plain Q");
    assert_eq!(ui_shortcut(Key::W, m(true, false, false)), None);
}

#[test]
fn cmd_option_r_collapses_the_ribbon_on_macos() {
    let m = |mac_cmd, alt, shift| egui::Modifiers { mac_cmd, command: mac_cmd, alt, shift, ..Default::default() };
    let collapse = Some(("ui.collapseRibbon", json!({})));
    assert_eq!(ui_shortcut(Key::R, m(true, true, false)), if cfg!(target_os = "macos") { collapse } else { None });
    assert_eq!(ui_shortcut(Key::R, m(true, false, false)), None, "Mod+R aligns right");
    assert_eq!(ui_shortcut(Key::R, m(false, true, false)), None, "Option+R types a character");
    assert_eq!(ui_shortcut(Key::R, m(true, true, true)), None, "Mod+Alt+Shift+R");
}

/// The ribbon toggle's shortcut on each platform: Cmd+Option+R on macOS (already bound, as in
/// Word for Mac), Ctrl+F1 elsewhere; neither fires on the other platform.
#[test]
fn the_ribbon_toggle_shortcut_exists_on_each_platform() {
    let cmd_opt = egui::Modifiers { mac_cmd: true, command: true, alt: true, ..Default::default() };
    let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
    let toggle = Some(("ui.collapseRibbon", json!({})));
    if cfg!(target_os = "macos") {
        assert_eq!(ui_shortcut(Key::R, cmd_opt), toggle, "Cmd+Option+R on macOS");
        assert_eq!(ui_shortcut(Key::F1, ctrl), None, "Ctrl+F1 is the system's on macOS");
    } else {
        assert_eq!(ui_shortcut(Key::F1, ctrl), toggle, "Ctrl+F1 on Windows and Linux");
        assert_eq!(ui_shortcut(Key::R, cmd_opt), None);
    }
}

#[test]
fn only_plain_paste_releases_paste_a_clipboard_picture() {
    let m = |command, shift, alt| egui::Modifiers { command, shift, alt, ..Default::default() };
    assert!(is_paste_release(Key::V, m(true, false, false)), "Mod+V");
    assert!(is_paste_release(Key::Paste, m(false, false, false)), "the Paste key");
    assert!(!is_paste_release(Key::V, m(true, true, false)), "Mod+Shift+V is Paste Formatting");
    assert!(!is_paste_release(Key::V, m(true, false, true)), "Mod+Alt+V is Paste Special");
    assert!(!is_paste_release(Key::V, m(false, false, false)), "a plain V");
    assert!(is_paste_special_release(Key::V, m(true, false, true)), "Mod+Alt+V opens Paste Special");
    assert!(!is_paste_special_release(Key::V, m(true, true, true)) && !is_paste_special_release(Key::V, m(true, false, false)));
}

/// #1537: a browser sends Mod+Shift+V as a paste event; it pastes text only, in the destination's
/// formatting, though the clipboard also holds bold HTML. Plain Mod+V keeps the HTML's bold.
#[test]
fn a_mod_shift_paste_event_keeps_text_only() {
    for (modifiers, bold) in [(Modifiers::COMMAND | Modifiers::SHIFT, false), (Modifiers::COMMAND, true)] {
        let services = crate::Services { clipboard_html: Some(Box::new(|| Some("<p><b>external</b></p>".into()))), ..Default::default() };
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
        let ctx = egui::Context::default();
        mods_frame(&ctx, &mut a, modifiers, vec![egui::Event::Paste("external".into())]);
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "external", "{modifiers:?}");
        let state = a.session.run("format.state", &json!({})).unwrap();
        assert_eq!(state.get("bold").and_then(serde_json::Value::as_bool) == Some(true), bold, "{modifiers:?}: {state}");
    }
}

/// #5616: a browser sends Mod+Shift+V as its key and then a paste event. After Mod+Shift+C the
/// key pastes the formatting and the paste event that follows doesn't replace the text; a later
/// Mod+V still pastes.
#[test]
fn a_paste_event_after_mod_shift_v_pasted_formatting_is_ignored() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.canvas.paste_event_follows_chord = true;
    a.run("text.insert", json!({"text": "source target"})).unwrap();
    a.run("select.text", json!({"text": "source"})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    a.run("edit.copyFormat", json!({})).unwrap();
    a.run("select.text", json!({"text": "target"})).unwrap();
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord), egui::Event::Paste("clipboard text".into())]);
    let body = |a: &WordApp| a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(body(&a), "source target", "the paste event didn't replace the formatted text");
    let bold = a.session.run("format.state", &json!({})).unwrap().get("bold").and_then(serde_json::Value::as_bool);
    assert_eq!(bold, Some(true), "the key pasted the formatting");
    mods_frame(&ctx, &mut a, Modifiers::COMMAND, vec![key_event(Key::V, true, Modifiers::COMMAND), egui::Event::Paste("pasted".into())]);
    assert_eq!(body(&a), "source pasted", "the next Mod+V pastes");
}

/// #5616: on a desktop, Mod+Shift+V with nothing copied pastes the text; releasing Shift before V
/// leaves the V release as plain Mod+V, which mustn't paste a second time through the picture hook.
/// Likewise after pasting copied formatting.
#[test]
fn mod_shift_v_released_shift_first_pastes_once() {
    let chord = Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
    let ctrl = Modifiers { shift: false, ..chord };
    for formatting in [false, true] {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let services = crate::Services {
            clipboard_picture: Some(Box::new(move || {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                None
            })),
            ..Default::default()
        };
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
        a.canvas.paste_event_follows_chord = false;
        a.canvas.focused = true;
        a.run("text.insert", json!({"text": "source target"})).unwrap();
        if formatting {
            a.run("select.text", json!({"text": "source"})).unwrap();
            a.run("format.bold", json!({})).unwrap();
            a.run("edit.copyFormat", json!({})).unwrap();
        }
        // The clipboard holds "source"; "target" is selected.
        a.run("select.text", json!({"text": "source"})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        a.run("select.text", json!({"text": "target"})).unwrap();
        let ctx = egui::Context::default();
        mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord)]);
        mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::ShiftLeft, false, ctrl)]);
        mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::V, false, ctrl)]);
        let body = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_eq!(body, if formatting { "source target" } else { "source source" }, "formatting={formatting}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "formatting={formatting}: the release asked for a picture");
        // The release used it up: a later plain Mod+V release still pastes a picture.
        assert!(!a.canvas.pasted);
    }
}

/// #5616: Mod+Shift+V pressed with the canvas unfocused (after a ribbon click) runs through the
/// global shortcuts, and its V release never reaches the canvas: it mustn't leave a paste marked
/// done that swallows the clipboard picture of a later Mod+V.
#[test]
fn a_global_mod_shift_v_leaves_the_next_mod_v_picture_paste_alone() {
    let ctx = egui::Context::default();
    let mut a = picture_app();
    a.canvas.paste_event_follows_chord = false;
    a.canvas.focused = false;
    let chord = Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
    let events = vec![egui::Event::ModifiersChanged(chord), key_event(Key::V, true, chord)];
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| super::shortcuts::global_shortcuts(&mut a, ui.ctx()))
        .drop_without_applying_deltas();
    assert!(!a.canvas.pasted, "no canvas release is coming to use the mark up");
    a.canvas.focused = true;
    let ctrl = Modifiers { shift: false, ..chord };
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::V, false, ctrl)]);
    assert_eq!(pictures(&mut a), 1);
}

/// #5616: Mod+Shift+V pressed, then focus leaves before V is released: the lost release mustn't
/// swallow a later Mod+V's picture.
#[test]
fn a_focus_change_clears_the_mod_shift_v_paste_mark() {
    let ctx = egui::Context::default();
    let mut a = picture_app();
    a.canvas.paste_event_follows_chord = false;
    a.canvas.focused = true;
    let chord = Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord)]);
    assert!(a.canvas.pasted);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![egui::Event::WindowFocused(false)]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![egui::Event::WindowFocused(true)]);
    let ctrl = Modifiers { shift: false, ..chord };
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::V, false, ctrl)]);
    assert_eq!(pictures(&mut a), 1);
}

/// An empty document whose clipboard holds a 4 × 4 picture.
fn picture_app() -> WordApp {
    use crate::paste_picture::ClipboardPicture;
    let services = crate::Services {
        clipboard_picture: Some(Box::new(|| Some(ClipboardPicture::Pixels { width: 4, height: 4, rgba: vec![200; 4 * 4 * 4] }))),
        ..Default::default()
    };
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services)
}

/// How many pictures the document holds (the Selection Pane's list).
fn pictures(a: &mut WordApp) -> usize {
    a.session.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(|x| x.len()).unwrap_or(0)
}

/// One canvas frame with `modifiers` held, then `events`.
fn mods_frame(ctx: &egui::Context, a: &mut WordApp, modifiers: Modifiers, events: Vec<egui::Event>) {
    let events = std::iter::once(egui::Event::ModifiersChanged(modifiers)).chain(events).collect();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| canvas_events(a, ui.ctx())).drop_without_applying_deltas();
}

/// A source word in bold with Copy Formatting picked up, and "target" selected.
fn copied_bold_app() -> WordApp {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "source target"})).unwrap();
    a.run("select.text", json!({"text": "source"})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    a.run("edit.copyFormat", json!({})).unwrap();
    a.run("select.text", json!({"text": "target"})).unwrap();
    a
}

/// #5616: on a desktop no paste event follows Mod+Shift+V's key, so none is swallowed: a later
/// paste (from a menu, say) pastes.
#[test]
fn a_desktop_paste_after_mod_shift_v_is_not_swallowed() {
    let mut a = copied_bold_app();
    assert!(!a.canvas.paste_event_follows_chord || cfg!(target_arch = "wasm32"));
    a.canvas.paste_event_follows_chord = false;
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord)]);
    assert!(!a.canvas.ignore_next_paste);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![egui::Event::Paste("later".into())]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source later");
}

/// #5616: a pointer press ends the wait for the browser's paste event, so a later keyless paste
/// (context menu, touch) isn't swallowed.
#[test]
fn a_pointer_press_ends_the_wait_for_the_ignored_paste() {
    let mut a = copied_bold_app();
    a.canvas.ignore_next_paste = true;
    let ctx = egui::Context::default();
    let press =
        egui::Event::PointerButton { pos: egui::pos2(5.0, 5.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![press]);
    assert!(!a.canvas.ignore_next_paste);
}

/// #5616: the modifiers noted for a paste are used up by it: a later paste with no Mod held
/// keeps the HTML's formatting instead of reading the stale Mod+Shift.
#[test]
fn a_paste_event_uses_up_the_noted_paste_modifiers() {
    let services = crate::Services { clipboard_html: Some(Box::new(|| Some("<p><b>external</b></p>".into()))), ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    let ctx = egui::Context::default();
    mods_frame(&ctx, &mut a, Modifiers::COMMAND | Modifiers::SHIFT, vec![egui::Event::Paste("external".into())]);
    assert!(a.canvas.paste_mods.is_none());
    a.run("select.all", json!({})).unwrap();
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![egui::Event::Paste("external".into())]);
    let bold = a.session.run("format.state", &json!({})).unwrap().get("bold").and_then(serde_json::Value::as_bool);
    assert_eq!(bold, Some(true), "the later paste was a plain paste");
}

/// #5616: the dropped browser paste uses up its Mod+Shift, so a later menu-bar paste with no key
/// or pointer press in between isn't read as Keep Text Only.
#[test]
fn the_ignored_paste_uses_up_its_paste_modifiers() {
    let mut a = copied_bold_app();
    a.canvas.paste_event_follows_chord = true;
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord), egui::Event::Paste("x".into())]);
    assert!(!a.canvas.ignore_next_paste);
    assert!(a.canvas.paste_event_mods.is_none());
}

/// #5616: with no text on the clipboard the browser sends no paste event after Mod+Shift+V; the
/// wait for it ends, so a later menu-bar paste with no key or pointer press in between pastes.
#[test]
fn a_menu_bar_paste_after_an_unpaired_mod_shift_v_pastes() {
    let mut a = copied_bold_app();
    a.canvas.paste_event_follows_chord = true;
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    let frame = |a: &mut WordApp, time: f64, events: Vec<egui::Event>| {
        ctx.run_ui(egui::RawInput { time: Some(time), events, ..Default::default() }, |ui| canvas_events(a, ui.ctx())).drop_without_applying_deltas();
    };
    frame(&mut a, 10.0, vec![egui::Event::ModifiersChanged(chord), key_event(Key::V, true, chord)]);
    assert!(a.canvas.ignore_next_paste, "the key waits for its paired paste");
    // No Mod release reaches the canvas (the menu bar takes it).
    frame(&mut a, 10.5, vec![]);
    assert!(a.canvas.ignore_next_paste, "still within the wait");
    frame(&mut a, 12.0, vec![]);
    assert!(!a.canvas.ignore_next_paste, "the wait is over");
    assert!(a.canvas.paste_event_mods.is_none(), "the chord's Mod+Shift is used up");
    frame(&mut a, 12.1, vec![egui::Event::Paste("menu".into())]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source menu", "the menu-bar paste pasted");
}

/// #5616: the browser paste event after a formatting paste is dropped before an open equation
/// can type it.
#[test]
fn the_ignored_paste_event_never_reaches_an_open_equation() {
    let mut a = copied_bold_app();
    a.canvas.paste_event_follows_chord = true;
    a.run("insert.equation", json!({"linear": "abc"})).unwrap();
    a.canvas.ignore_next_paste = true;
    let ctx = egui::Context::default();
    let before = a.session.math.clone();
    mods_frame(&ctx, &mut a, Modifiers::COMMAND, vec![egui::Event::Paste("zzz".into())]);
    assert_eq!(a.session.math, before, "the ignored paste typed nothing into the equation");
    assert!(!a.canvas.ignore_next_paste);
}

/// #5616: only Mod+Shift+V leaves a browser paste event; Paste Formatting on another key neither
/// arms the ignore flag nor waits for a paste.
#[test]
fn paste_formatting_on_another_key_leaves_no_paste_to_ignore() {
    for formatting in [true, false] {
        let mut a = if formatting {
            copied_bold_app()
        } else {
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default())
        };
        a.canvas.paste_event_follows_chord = true;
        a.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Mod+Alt+P": "edit.pasteFormat"}}));
        let m = Modifiers::COMMAND | Modifiers::ALT;
        super::shortcuts::dispatch(&mut a, Key::P, m);
        assert!(!a.canvas.ignore_next_paste, "formatting={formatting}");
    }
}

/// A press or release of `key` with `modifiers`.
fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
}

/// Left Ctrl+V with one hand often lets Ctrl up a moment before V. egui-winit keeps the
/// Mod+V press, so the canvas sees only Ctrl's release, then V's without Mod: still a paste.
#[test]
fn mod_v_released_mod_first_pastes_the_clipboard_picture() {
    let ctx = egui::Context::default();
    let mut a = picture_app();
    let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::ControlLeft, true, ctrl)]);
    // The Mod+V press: egui-winit sends no event for it.
    mods_frame(&ctx, &mut a, ctrl, vec![]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::ControlLeft, false, Modifiers::NONE)]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::V, false, Modifiers::NONE)]);
    assert_eq!(pictures(&mut a), 1);

    // A plain V afterwards (its press arrives) isn't a paste.
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::V, true, Modifiers::NONE)]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::V, false, Modifiers::NONE)]);
    assert_eq!(pictures(&mut a), 1);

    // Nor is Ctrl+B, Ctrl up, then a V release whose press never came (focus moved in).
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::B, true, ctrl)]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::ControlLeft, false, Modifiers::NONE), egui::Event::WindowFocused(true)]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::V, false, Modifiers::NONE)]);
    assert_eq!(pictures(&mut a), 1);

    // Mod+Shift+V released Mod first stays Paste Formatting, not a picture paste.
    let ctrl_shift = Modifiers { shift: true, ..ctrl };
    mods_frame(&ctx, &mut a, ctrl_shift, vec![]);
    mods_frame(&ctx, &mut a, Modifiers::SHIFT, vec![key_event(Key::ControlLeft, false, Modifiers::SHIFT)]);
    mods_frame(&ctx, &mut a, Modifiers::SHIFT, vec![key_event(Key::V, false, Modifiers::SHIFT)]);
    assert_eq!(pictures(&mut a), 1);

    // Released V first, as before, still pastes.
    let mut a = picture_app();
    mods_frame(&ctx, &mut a, ctrl, vec![]);
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::V, false, ctrl)]);
    assert_eq!(pictures(&mut a), 1);
}

/// Ctrl down, the kept Mod+V press, Ctrl up and V up can all arrive in one frame: the frame's
/// modifiers no longer have Mod, but the ModifiersChanged events in between did.
#[test]
fn mod_v_within_one_frame_pastes_the_clipboard_picture() {
    let ctx = egui::Context::default();
    let mut a = picture_app();
    let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
    let events = vec![
        egui::Event::ModifiersChanged(ctrl),
        key_event(Key::ControlLeft, true, ctrl),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        key_event(Key::ControlLeft, false, Modifiers::NONE),
        key_event(Key::V, false, Modifiers::NONE),
    ];
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| canvas_events(&mut a, ui.ctx())).drop_without_applying_deltas();
    assert_eq!(pictures(&mut a), 1);
}

/// egui-winit 0.37 keeps both the Mod+V press and its release, and sends `PasteImage` when the
/// clipboard holds a picture and no text (Windows, macOS, X11): that pastes the picture, once.
#[test]
fn paste_image_event_pastes_the_clipboard_picture() {
    let ctx = egui::Context::default();
    let mut a = picture_app();
    let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
    let image = egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([4, 4], egui::Color32::WHITE)));
    mods_frame(&ctx, &mut a, ctrl, vec![key_event(Key::ControlLeft, true, ctrl), image]);
    mods_frame(&ctx, &mut a, Modifiers::NONE, vec![key_event(Key::ControlLeft, false, Modifiers::NONE)]);
    assert_eq!(pictures(&mut a), 1);
}

/// A V release keeps its own modifiers unless Mod went up first and no V press arrived.
#[test]
fn paste_release_modifiers_fall_back_to_those_held_with_mod() {
    let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
    assert_eq!(paste_release_modifiers(ctrl, false, None), ctrl, "Mod still down");
    assert_eq!(paste_release_modifiers(Modifiers::NONE, false, Some(ctrl)), ctrl, "Mod up first, press kept by egui-winit");
    assert_eq!(paste_release_modifiers(Modifiers::NONE, true, Some(ctrl)), Modifiers::NONE, "a plain V's press arrived");
    assert_eq!(paste_release_modifiers(Modifiers::NONE, false, None), Modifiers::NONE);
}

#[test]
fn shift_delete_is_only_shift_and_delete() {
    let m = |shift, ctrl, alt| egui::Modifiers { shift, ctrl, command: ctrl, alt, ..Default::default() };
    assert!(is_shift_delete(Key::Delete, m(true, false, false)));
    assert!(!is_shift_delete(Key::Delete, m(false, false, false)), "Delete alone erases");
    assert!(!is_shift_delete(Key::Delete, m(true, true, false)), "Ctrl+Shift+Delete");
    assert!(!is_shift_delete(Key::Delete, m(true, false, true)), "Alt+Shift+Delete");
    assert!(!is_shift_delete(Key::Backspace, m(true, false, false)), "Shift+Backspace erases (#707)");
}

#[test]
fn shift_f10_is_the_context_menu_key() {
    let m = |shift, ctrl, alt| egui::Modifiers { shift, ctrl, command: ctrl, alt, ..Default::default() };
    assert!(is_context_menu_key(Key::F10, m(true, false, false)));
    assert!(!is_context_menu_key(Key::F10, m(false, false, false)), "F10 alone shows keytips");
    assert!(!is_context_menu_key(Key::F10, m(true, true, false)), "Ctrl+Shift+F10");
    assert!(!is_context_menu_key(Key::F9, m(true, false, false)), "Shift+F9 is a field key");
}

#[test]
fn alt_shortcuts_work_without_the_canvas_focused() {
    let m = |command, alt, shift| egui::Modifiers { command, alt, shift, ..Default::default() };
    assert!(is_global_shortcut(Key::Q, m(false, true, false)), "Alt+Q (#819)");
    assert!(is_global_shortcut(Key::D, m(false, true, true)), "Alt+Shift+D");
    assert!(is_global_shortcut(Key::B, m(true, false, false)), "Mod+B");
    assert!(is_global_shortcut(Key::F7, m(false, false, false)), "F7");
    assert!(!is_global_shortcut(Key::Q, m(false, false, false)), "a plain letter is typing");
    assert!(!is_global_shortcut(Key::Q, m(false, false, true)), "Shift+letter is typing");
}

/// Alt held, keypad 0 2 3 3, Alt released: é (й on a Russian system) is typed, the digits
/// aren't, and keytips stay off (#961). Linux sends each digit's text too; Windows may send the
/// composed character.
#[test]
fn alt_numpad_code_types_its_character_without_keytips() {
    if cfg!(target_os = "macos") {
        return;
    }
    let doc_text = |a: &WordApp| a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    let ctx = egui::Context::default();
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    // Windows reads codes in the system locale's code pages (0233 is é in 1252 and 1250, й in
    // 1251); elsewhere the ANSI page is 1252 and the OEM page the locale's own. The app records
    // the locale when it starts, so ask after `WordApp::new`.
    let (ansi, oem_page) = if cfg!(target_os = "windows") {
        wordcraft_engine::cmd::text::system_code_pages()
    } else {
        (1252, wordcraft_engine::cmd::text::system_oem_code_page())
    };
    let typed = wordcraft_engine::cmd::text::alt_code_char("0233", ansi, oem_page).unwrap_or('?');
    let alt = Modifiers { alt: true, ..Default::default() };
    let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
    let frame = |a: &mut WordApp, events: Vec<egui::Event>| {
        ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            crate::keytips::logic(a, ui.ctx());
            canvas_events(a, ui.ctx());
        })
        .drop_without_applying_deltas();
    };
    frame(&mut a, vec![egui::Event::ModifiersChanged(alt), key(Key::AltLeft, true, alt)]);
    for (k, t) in [(Key::Num0, "0"), (Key::Num2, "2"), (Key::Num3, "3"), (Key::Num3, "3")] {
        frame(&mut a, vec![key(k, true, alt), egui::Event::Text(t.into()), key(k, false, alt)]);
    }
    assert_eq!(doc_text(&a).trim_end(), "", "nothing typed while Alt is held");
    frame(&mut a, vec![key(Key::AltLeft, false, alt), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(doc_text(&a).trim_end(), typed.to_string());
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off, "an Alt code doesn't open keytips");
    // The platform's own composed character isn't typed twice; the next typing is.
    frame(&mut a, vec![egui::Event::Text(typed.to_string())]);
    frame(&mut a, vec![key(Key::E, true, Modifiers::NONE), egui::Event::Text("é".into())]);
    assert_eq!(doc_text(&a).trim_end(), format!("{typed}é"));
    // Without the leading zero: the system locale's OEM code page (233 is Θ in 437, Ú in 850).
    frame(&mut a, vec![egui::Event::ModifiersChanged(alt), key(Key::AltLeft, true, alt)]);
    for k in [Key::Num2, Key::Num3, Key::Num3] {
        frame(&mut a, vec![key(k, true, alt), key(k, false, alt)]);
    }
    frame(&mut a, vec![key(Key::AltLeft, false, alt), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    let oem = wordcraft_engine::cmd::text::alt_code_char("233", ansi, oem_page);
    assert_eq!(doc_text(&a).trim_end(), format!("{typed}é{}", oem.unwrap_or('?')));
    // A bare Alt tap still opens keytips.
    frame(&mut a, vec![egui::Event::ModifiersChanged(alt), key(Key::AltLeft, true, alt)]);
    frame(&mut a, vec![key(Key::AltLeft, false, alt), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Tabs);
}

/// #2388: AltGr (Right Alt on a Polish layout under Wayland) arrives as the Right Alt key
/// followed by a modifiers event without Alt (it's Level 3 Shift). That event read as Alt
/// let go opened keytips while AltGr was still held, and the next letter went to them
/// instead of typing ś, ł, ż. A bare AltGr tap doesn't open keytips either; a Right Alt
/// that is Alt (US layout) still does.
#[test]
fn altgr_types_its_characters_without_keytips() {
    if cfg!(target_os = "macos") {
        return;
    }
    let doc_text = |a: &WordApp| a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    let ctx = egui::Context::default();
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let none = Modifiers::NONE;
    let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
    let frame = |a: &mut WordApp, events: Vec<egui::Event>| {
        ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            crate::keytips::logic(a, ui.ctx());
            canvas_events(a, ui.ctx());
        })
        .drop_without_applying_deltas();
    };
    let altgr_down = || vec![key(Key::AltRight, true, none), egui::Event::ModifiersChanged(none)];
    let altgr_up = || vec![key(Key::AltRight, false, none), egui::Event::ModifiersChanged(none)];
    // Held through three letters, one frame per event batch.
    frame(&mut a, altgr_down());
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off, "AltGr down doesn't open keytips");
    for (k, t) in [(Key::S, "ś"), (Key::L, "ł"), (Key::Z, "ż")] {
        frame(&mut a, vec![key(k, true, none), egui::Event::Text(t.into())]);
        frame(&mut a, vec![key(k, false, none)]);
        assert_eq!(a.ui.keytips, crate::keytips::Phase::Off, "{t}");
    }
    frame(&mut a, altgr_up());
    assert_eq!(doc_text(&a).trim_end(), "śłż");
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off);
    // All in one frame.
    frame(&mut a, [altgr_down(), vec![key(Key::A, true, none), egui::Event::Text("ą".into()), key(Key::A, false, none)], altgr_up()].concat());
    assert_eq!(doc_text(&a).trim_end(), "śłżą");
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off);
    // A bare AltGr tap, in two frames or one.
    frame(&mut a, altgr_down());
    frame(&mut a, altgr_up());
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off, "an AltGr tap isn't an Alt tap");
    frame(&mut a, [altgr_down(), altgr_up()].concat());
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Off);
    // Right Alt that is Alt still opens keytips.
    let alt = Modifiers { alt: true, ..Default::default() };
    frame(&mut a, vec![key(Key::AltRight, true, none), egui::Event::ModifiersChanged(alt)]);
    frame(&mut a, vec![key(Key::AltRight, false, alt), egui::Event::ModifiersChanged(none)]);
    assert_eq!(a.ui.keytips, crate::keytips::Phase::Tabs);
}

/// The Find dialog's Find what box, after the frames that open the dialog and focus the box.
fn find_box_harness() -> egui_kittest::Harness<'static, WordApp> {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.dialog = crate::dialogs::Dialog::open("find", &mut a);
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    h
}

/// What the Find dialog's Find what box holds.
fn find_box(h: &egui_kittest::Harness<'static, WordApp>) -> String {
    match &h.state().dialog {
        Some(crate::dialogs::Dialog::Find { query, .. }) => query.clone(),
        _ => panic!("the Find dialog is open"),
    }
}

/// One frame: Alt held, `digits` pressed and released (with their text, as Linux sends it, when
/// `digit_text`), Alt let go; then `after`, which a platform may send once Alt is up.
fn alt_code_frame(h: &mut egui_kittest::Harness<'static, WordApp>, digits: &str, digit_text: bool, after: &[&str]) {
    let alt = Modifiers { alt: true, ..Default::default() };
    let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
    h.event(egui::Event::ModifiersChanged(alt));
    h.event(key(Key::AltLeft, true, alt));
    for d in digits.chars() {
        let k = Key::from_name(&d.to_string()).expect("a digit key");
        h.event(key(k, true, alt));
        if digit_text {
            h.event(egui::Event::Text(d.to_string()));
        }
        h.event(key(k, false, alt));
    }
    h.event(key(Key::AltLeft, false, alt));
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    for t in after {
        h.event(egui::Event::Text((*t).to_string()));
    }
    h.step();
}

/// #4403: an Alt code typed in a text box (here Find what) types its character there, as on the
/// page. Before, the box got the digits (Linux sends their text with Alt held), or on Windows only
/// what the system composes, a byte for a code above 255. The page's text is left alone.
#[test]
fn alt_code_types_its_character_in_a_text_box() {
    if cfg!(target_os = "macos") {
        return;
    }
    // The code pages the page's Alt codes use (`text.typeCode`).
    let (ansi, oem) = if cfg!(target_os = "windows") {
        wordcraft_engine::cmd::text::system_code_pages()
    } else {
        (1252, wordcraft_engine::cmd::text::system_oem_code_page())
    };
    let ch = |code| wordcraft_engine::cmd::text::alt_code_char(code, ansi, oem).expect("a character code").to_string();
    let mut h = find_box_harness();
    assert_eq!(find_box(&h), "");
    // Linux: each digit's text arrives too; none of it is typed.
    alt_code_frame(&mut h, "0233", true, &[]);
    let mut want = ch("0233");
    assert_eq!(find_box(&h), want);
    // Above 255 the code is the Unicode character's (Word's €), and a platform's echo of the
    // same character isn't typed twice.
    alt_code_frame(&mut h, "8364", false, &["\u{20AC}"]);
    want.push('\u{20AC}');
    assert_eq!(find_box(&h), want);
    // Windows composes a code itself: up to 255 its character replaces ours (it knows the code
    // pages), above that ours stays (it reduces the code to a byte). Elsewhere text after the
    // release is typed as it comes.
    alt_code_frame(&mut h, "0199", false, &["\u{1E9E}"]);
    alt_code_frame(&mut h, "9731", false, &["X"]);
    if cfg!(target_os = "windows") {
        want.push_str("\u{1E9E}\u{2603}");
    } else {
        want.push_str(&format!("{}\u{1E9E}\u{2603}X", ch("0199")));
    }
    assert_eq!(find_box(&h), want);
    // A code we name no character for (past Unicode here; a double-byte lead byte on Windows)
    // types nothing of ours, and the character the system composes for it is typed, not taken
    // for a digit's text. Windows sends no digit text; Linux does.
    assert_eq!(wordcraft_engine::cmd::text::alt_code_char("1114112", ansi, oem), None);
    alt_code_frame(&mut h, "1114112", !cfg!(target_os = "windows"), &["Y"]);
    want.push('Y');
    assert_eq!(find_box(&h), want);
    // Digits without Alt type themselves; a bare Alt tap types nothing and opens no keytips.
    h.event(egui::Event::Key { key: Key::Num5, physical_key: Some(Key::Num5), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.event(egui::Event::Text("5".into()));
    h.step();
    alt_code_frame(&mut h, "", false, &[]);
    want.push('5');
    assert_eq!(find_box(&h), want);
    assert_eq!(h.state().ui.keytips, crate::keytips::Phase::Off);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "", "the page typed nothing");
}

fn alt_frame_app() -> (egui::Context, WordApp) {
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    (egui::Context::default(), a)
}

fn alt_frame(ctx: &egui::Context, a: &mut WordApp, events: Vec<egui::Event>) {
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| canvas_events(a, ui.ctx())).drop_without_applying_deltas();
}

fn alt_key(key: Key, pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key { key, physical_key: Some(key), pressed, repeat, modifiers: Modifiers { alt: true, ..Default::default() } }
}

/// Option+Shift+- types an em dash outside Outline view, where Word's Alt+Shift+- (Collapse)
/// can't run, so its shortcut doesn't swallow the character (#1933).
#[test]
fn disabled_alt_shortcut_leaves_the_typed_character() {
    let (ctx, mut a) = alt_frame_app();
    let alt_shift = Modifiers { alt: true, shift: true, ..Default::default() };
    let key = |pressed| egui::Event::Key { key: Key::Minus, physical_key: Some(Key::Minus), pressed, repeat: false, modifiers: alt_shift };
    alt_frame(&ctx, &mut a, vec![key(true), egui::Event::Text("\u{2014}".into()), key(false)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "\u{2014}");
}

/// Holding a digit with Alt adds it once: its auto-repeat presses don't (#961).
#[test]
fn alt_code_ignores_auto_repeat() {
    if cfg!(target_os = "macos") {
        return;
    }
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![alt_key(Key::Num6, true, false), alt_key(Key::Num6, true, true), alt_key(Key::Num6, true, true)]);
    alt_frame(&ctx, &mut a, vec![alt_key(Key::Num5, true, false)]);
    assert_eq!(a.canvas.alt_code, "65");
    alt_frame(&ctx, &mut a, vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "A");
}

/// Switching to another window mid-code drops the digits: releasing Alt later types nothing.
#[test]
fn alt_code_is_dropped_when_the_window_loses_focus() {
    if cfg!(target_os = "macos") {
        return;
    }
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![alt_key(Key::Num6, true, false), alt_key(Key::Num5, true, false)]);
    alt_frame(&ctx, &mut a, vec![egui::Event::WindowFocused(false)]);
    assert_eq!(a.canvas.alt_code, "");
    alt_frame(&ctx, &mut a, vec![egui::Event::WindowFocused(true), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "");
}

/// Windows composes Alt codes with the system's code pages: for a code up to 255 its
/// character replaces ours (Polish Alt+0185 is ą, not ¹); above 255 Windows reduces the code
/// to a byte, so ours stays and its text isn't typed (#961).
#[test]
fn system_composed_alt_code_character_wins_up_to_255() {
    let (ctx, mut a) = alt_frame_app();
    let text = |a: &WordApp| a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end().to_string();
    let _ = a.run("text.typeCode", json!({"code": "0185", "ansi": 1252}));
    a.canvas.alt_code_echo = Some(AltCodeEcho { typed: "¹".into(), system_composes: true, byte_code: true });
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("ą".into())]);
    assert_eq!(text(&a), "ą");
    let _ = a.run("text.typeCode", json!({"code": "8364"}));
    a.canvas.alt_code_echo = Some(AltCodeEcho { typed: "€".into(), system_composes: true, byte_code: false });
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("|".into())]);
    assert_eq!(text(&a), "ą€");
    // Elsewhere a different text after the code is ordinary typing.
    a.canvas.alt_code_echo = Some(AltCodeEcho { typed: "€".into(), system_composes: false, byte_code: false });
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("x".into())]);
    assert_eq!(text(&a), "ą€x");
}

fn body(a: &WordApp) -> String {
    a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end_matches(['\r', '\n']).to_string()
}

fn surround(before_chars: usize, after_chars: usize) -> egui::Event {
    egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars, after_chars })
}

/// A real body replacement invalidates the old preedit even if its text is unchanged.
/// Its queued replacement must not edit the new body or add an Undo checkpoint.
#[test]
fn ime_interrupted_body_preedit_drops_queued_replacement_before_mutation() {
    for replacement in [
        vec![egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))],
        vec![surround(1, 1), egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))],
        vec![surround_bytes(1, 1), egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))],
        vec![surround_bytes(1, 1), egui::Event::Text("stale".into()), egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))],
    ] {
        let (ctx, mut a) = alt_frame_app();
        a.run("document.setText", json!({"text": "ABCDE"})).unwrap();
        a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
        alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "に".into(), active_range_chars: None })]);
        assert_eq!(a.canvas.ime_preedit, "に");
        a.run("document.setText", json!({"text": "ABCDE"})).unwrap();
        a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
        let depth = a.session.undo_depth();
        alt_frame(&ctx, &mut a, replacement);
        assert_eq!(body(&a), "ABCDE", "queued events cannot replace text in the new body");
        assert_eq!(a.session.sel.focus.off, 2, "not even the new caret moves");
        assert_eq!(a.session.undo_depth(), depth, "rejection happens before any transaction");
        assert!(a.canvas.ime_preedit.is_empty());
        assert!(a.canvas.ime_interrupt_now);
    }
}

/// Exiting the equation through a real key in the same raw batch invalidates its preedit
/// before the following body deletion/commit, as does an external target change.
#[test]
fn ime_interrupted_equation_preedit_drops_queued_body_replacement() {
    for in_batch in [false, true] {
        let (ctx, mut a) = alt_frame_app();
        a.run("insert.equation", json!({"linear": "abc"})).unwrap();
        alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "に".into(), active_range_chars: None })]);
        assert_eq!(a.canvas.ime_preedit, "に");
        let mut events = Vec::new();
        if in_batch {
            events.push(egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        } else {
            a.run("equation.exit", json!({})).unwrap();
        }
        let before = body(&a);
        let depth = a.session.undo_depth();
        events.extend([surround(1, 0), egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))]);
        alt_frame(&ctx, &mut a, events);
        assert!(a.session.math.is_none(), "the equation exit itself still takes effect");
        assert_eq!(body(&a), before, "the equation's queued replacement cannot edit the body");
        assert_eq!(a.session.undo_depth(), depth, "neither rejected event creates an Undo step");
    }
}

/// Untagged commits are legitimate without an interrupted composition, after a fresh
/// preedit, after the one stale replacement, and after an empty intervening batch.
#[test]
fn ime_interrupted_preedit_does_not_suppress_fresh_input() {
    for fresh_case in 0..4 {
        let (ctx, mut a) = alt_frame_app();
        a.run("document.setText", json!({"text": "ABCDE"})).unwrap();
        if fresh_case != 0 {
            alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "old".into(), active_range_chars: None })]);
        }
        a.run("document.setText", json!({"text": "ABCDE"})).unwrap();
        a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
        let depth = a.session.undo_depth();
        let mut events = Vec::new();
        match fresh_case {
            1 => events.push(egui::Event::Ime(egui::ImeEvent::Preedit { text: "fresh".into(), active_range_chars: None })),
            2 => events.push(egui::Event::Ime(egui::ImeEvent::Commit("stale".into()))),
            3 => alt_frame(&ctx, &mut a, vec![]),
            _ => {}
        }
        events.push(egui::Event::Ime(egui::ImeEvent::Commit("X".into())));
        alt_frame(&ctx, &mut a, events);
        assert_eq!(body(&a), "ABXCDE", "fresh case {fresh_case} must remain eligible");
        assert_eq!(a.session.undo_depth(), depth + 1);
        a.run("edit.undo", json!({})).unwrap();
        assert_eq!(body(&a), "ABCDE");
    }
}

/// The web's text agent keeps what it typed and, when its value changes other than by an
/// addition at the end, sends `DeleteSurrounding` for the changed tail and then the new text
/// (#1480). The document follows the agent's value instead of repeating it.
#[test]
fn delete_surrounding_from_the_web_text_agent_does_not_repeat_text() {
    let (ctx, mut a) = alt_frame_app();
    // The trace from #1480: the agent's caret jumped to 0 after `м`, so it reported `иabм`
    // and `риabм` as its whole new tail.
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("a".into())]);
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("b".into())]);
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("м".into())]);
    alt_frame(&ctx, &mut a, vec![surround(3, 0), egui::Event::Text("иabм".into())]);
    alt_frame(&ctx, &mut a, vec![surround(4, 0), egui::Event::Text("риabм".into())]);
    assert_eq!(body(&a), "риabм");
    // A correction (`teh` -> `the`): erase three characters, type the replacement.
    alt_frame(&ctx, &mut a, vec![egui::Event::Text(" teh".into())]);
    alt_frame(&ctx, &mut a, vec![surround(3, 0), egui::Event::Text("the".into())]);
    assert_eq!(body(&a), "риabм the");
    // A plain deletion (Android Backspace): no text follows, or an empty one.
    alt_frame(&ctx, &mut a, vec![surround(1, 0), egui::Event::Text(String::new())]);
    assert_eq!(body(&a), "риabм th");
    alt_frame(&ctx, &mut a, vec![surround(2, 0)]);
    assert_eq!(body(&a), "риabм ");
}

/// Builds an `ImeEvent::DeleteSurroundingBytes` event with the given before and after byte counts.
fn surround_bytes(before_bytes: usize, after_bytes: usize) -> egui::Event {
    egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes, after_bytes })
}

/// macOS and Wayland IME replacement counts UTF-8 bytes and must delete exactly that range.
/// A byte count into the middle of a character is refused rather than slicing the string.
#[test]
fn delete_surrounding_bytes_replaces_exact_utf8_and_joins_one_undo_step() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "aé👍b"})).unwrap();
    // The caret is before `b`, after the four-byte emoji.
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 7));
    alt_frame(&ctx, &mut a, vec![surround_bytes(4, 0), egui::Event::Text("x".into())]);
    assert_eq!(body(&a), "aéxb");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "aé👍b", "delete plus commit is one undo step");

    // A range that starts inside the emoji is not a UTF-8 boundary: nothing changes.
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 7));
    alt_frame(&ctx, &mut a, vec![surround_bytes(3, 0)]);
    assert_eq!(body(&a), "aé👍b");
    // Beyond the paragraph is refused too, and never joins the next paragraph.
    alt_frame(&ctx, &mut a, vec![surround_bytes(0, 99)]);
    assert_eq!(body(&a), "aé👍b");
    let depth = a.session.undo_depth();
    for (before, after) in [(99, 0), (usize::MAX, 0), (0, usize::MAX)] {
        alt_frame(&ctx, &mut a, vec![surround_bytes(before, after)]);
        assert_eq!(body(&a), "aé👍b", "out-of-range counts must not erase a prefix");
        assert_eq!(a.session.undo_depth(), depth);
    }
}

/// A combining accent is its own UTF-8 range; replacing it does not erase the base letter.
/// `document.setText` leaves the caret at the start, so the test moves it past `e` + accent.
#[test]
fn delete_surrounding_bytes_replaces_a_combining_mark_and_accepts_empty_commit() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "e\u{301}"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, "e\u{301}".len()));
    alt_frame(&ctx, &mut a, vec![surround_bytes(2, 0), egui::Event::Text(String::new())]);
    assert_eq!(body(&a), "e");
    // A deletion-only batch and a 0/0 batch stay harmless.
    alt_frame(&ctx, &mut a, vec![surround_bytes(1, 0)]);
    assert_eq!(body(&a), "");
    alt_frame(&ctx, &mut a, vec![surround_bytes(0, 0)]);
    assert_eq!(body(&a), "");
}

/// The real macOS/Wayland path is `ImeEvent::Commit`, not `Event::Text`: the byte deletion
/// and the committed replacement are one edit, and Undo restores the original text.
#[test]
fn ime_commit_replaces_delete_surrounding_bytes_in_one_undo_step() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "e\u{301}"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, "e\u{301}".len()));
    alt_frame(&ctx, &mut a, vec![surround_bytes("e\u{301}".len(), 0), egui::Event::Ime(egui::ImeEvent::Commit("é".into()))]);
    assert_eq!(body(&a), "é", "the combining sequence is replaced by the IME's committed text");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "e\u{301}", "delete plus Commit is one undo step");
}

/// A platform may deliver the `Commit` that replaces a `DeleteSurrounding` in a later raw
/// batch than the deletion. The undo join belongs to the deletion transaction, not to the
/// frame: the commit still shares its checkpoint, so one Undo restores the original input.
#[test]
fn ime_commit_in_a_later_frame_joins_the_delete_surrounding_undo_step() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "teh"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 3));
    let depth = a.session.undo_depth();

    alt_frame(&ctx, &mut a, vec![surround_bytes(3, 0)]);
    assert_eq!(body(&a), "");
    assert_eq!(a.session.undo_depth(), depth + 1, "the deletion is one step");

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("the".into()))]);
    assert_eq!(body(&a), "the", "the later commit replaces the erased text");
    assert_eq!(a.session.undo_depth(), depth + 1, "the later commit joins the deletion's checkpoint");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "teh", "one Undo restores the original input");
}

/// An accepted IME commit can also be empty: it finishes composition without adding text.
#[test]
fn ime_empty_commit_finishes_without_inserting() {
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit(String::new()))]);
    assert_eq!(body(&a), "");
}

/// `after_chars` erases after the caret; both counts are characters, not bytes.
#[test]
fn delete_surrounding_erases_characters_on_both_sides_of_the_caret() {
    let (ctx, mut a) = alt_frame_app();
    a.run("text.insert", json!({"text": "мир дом"})).unwrap();
    for _ in 0..3 {
        a.run("caret.left", json!({})).unwrap();
    }
    // The caret is after `мир `: two before (`р `) and one after (`д`).
    alt_frame(&ctx, &mut a, vec![surround(2, 1)]);
    assert_eq!(body(&a), "миом");
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("X".into())]);
    assert_eq!(body(&a), "миXом", "the caret stays where the deletion was");
}

/// The counts come from outside: larger than the paragraph they stop at its ends, never
/// joining paragraphs or panicking.
#[test]
fn delete_surrounding_stays_inside_the_paragraph() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "one\ntwo\nthree"})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    // After the `t` of `two`.
    for _ in 0..5 {
        a.run("caret.right", json!({})).unwrap();
    }
    alt_frame(&ctx, &mut a, vec![surround(usize::MAX, usize::MAX)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "one\n\nthree");
    alt_frame(&ctx, &mut a, vec![surround(5, 5), egui::Event::Text("2".into())]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "one\n2\nthree");
}

/// The agent's rewrite belongs to the typing it corrects: one Undo takes back the typing
/// and its correction together, not a half-erased word.
#[test]
fn delete_surrounding_joins_the_typing_undo_step() {
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("teh".into())]);
    alt_frame(&ctx, &mut a, vec![surround(3, 0), egui::Event::Text("the".into())]);
    assert_eq!(body(&a), "the");
    // Typing goes on in the same group, not one step per keystroke.
    alt_frame(&ctx, &mut a, vec![egui::Event::Text(" more".into())]);
    alt_frame(&ctx, &mut a, vec![surround(4, 0), egui::Event::Text("mores".into())]);
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("t".into())]);
    assert_eq!(body(&a), "the morest");
    assert_eq!(a.session.undo_label(), Some("Typing"));
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "");
}

/// The rewritten text keeps the formatting of the text it replaces: a bold `helo` corrected
/// to `hello` stays bold, as typing over a word does.
#[test]
fn delete_surrounding_keeps_the_replaced_texts_formatting() {
    let (ctx, mut a) = alt_frame_app();
    a.run("text.insert", json!({"text": "plain "})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("helo".into())]);
    alt_frame(&ctx, &mut a, vec![surround(4, 0), egui::Event::Text("hello".into())]);
    assert_eq!(body(&a), "plain hello");
    let f = a.session.sel.focus.clone();
    let para = a.session.doc.para_at(&f).expect("a paragraph");
    let bold: Vec<bool> = para.text.char_indices().map(|(i, _)| para.props_of_char(i).bold == Some(true)).collect();
    assert_eq!(bold, [false, false, false, false, false, false, true, true, true, true, true], "{bold:?}");
}

/// Overtype replaces characters after the caret when typing, but the text an input method
/// sends to replace what it erased only replaces that.
#[test]
fn delete_surrounding_text_does_not_overtype() {
    let (ctx, mut a) = alt_frame_app();
    a.run("text.insert", json!({"text": "texXY"})).unwrap();
    for _ in 0..2 {
        a.run("caret.left", json!({})).unwrap();
    }
    a.run("file.options", json!({"overtype": true})).unwrap();
    alt_frame(&ctx, &mut a, vec![surround(3, 0), egui::Event::Text("Texas".into())]);
    assert_eq!(body(&a), "TexasXY");
}

/// A key pressed between the erasure and the text ends the input method's rewrite: the text
/// is ordinary typing, its own undo step.
#[test]
fn delete_surrounding_rewrite_ends_at_a_key_press() {
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("ab".into())]);
    let key = egui::Event::Key { key: Key::F20, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    alt_frame(&ctx, &mut a, vec![surround(1, 0), key, egui::Event::Text("X".into())]);
    assert_eq!(body(&a), "aX");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "a");
}

/// An automatic change while typing (AutoCorrect `(c)` -> `©`) changes the text behind the
/// web's text agent, so its later counts would be wrong: the page asks it to start afresh.
#[test]
fn automatic_change_asks_the_input_method_to_start_afresh() {
    let (ctx, mut a) = alt_frame_app();
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("Word".into())]);
    alt_frame(&ctx, &mut a, vec![egui::Event::Text(" ".into())]);
    assert!(!a.canvas.ime_reset, "plain typing keeps the agent's text");
    alt_frame(&ctx, &mut a, vec![egui::Event::Text("(c)".into())]);
    alt_frame(&ctx, &mut a, vec![egui::Event::Text(" ".into())]);
    assert_eq!(body(&a), "Word \u{a9} ");
    assert!(a.canvas.ime_reset, "AutoCorrect changed the text");
}

/// Both sides of one `DeleteSurrounding` are one request: when the second `text.backspace`
/// is refused (here by a content control locked against editing), the first half is rolled
/// back and no rewrite or receipt is promised.
#[test]
fn a_refused_second_delete_surrounding_rolls_the_request_back() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "ab"})).unwrap();
    // Wrap `b` in a rich-text control that refuses edits, leaving `a` editable.
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(0, 2) };
    a.run("developer.richText", json!({"tag": "locked"})).unwrap();
    a.run("developer.properties", json!({"control": "locked", "lockEdit": true})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 1));
    let depth = a.session.undo_depth();
    let pending = wordcraft_doc::props::CharProps { bold: Some(true), ..Default::default() };
    a.session.pending = Some(pending.clone());
    a.session.goal_x = Some(123.0);
    alt_frame(&ctx, &mut a, vec![surround(1, 1)]);
    assert_eq!(body(&a), "ab", "the applied left side is rolled back with the refused right one");
    assert_eq!(a.session.undo_depth(), depth, "no half-erasure is left in Undo");
    assert!(a.canvas.ime_join_text.is_none(), "no text rewrite is promised");
    assert!(a.canvas.ime_interrupt_now, "the platform's stale surrounding snapshot is discarded");
    assert_eq!(a.session.sel.focus.off, 1, "the caret is back where the request found it");
    assert_eq!(a.session.pending, Some(pending), "pending formatting is restored");
    assert_eq!(a.session.goal_x, Some(123.0), "the Up/Down goal column is restored");
}

/// A successful body `DeleteSurrounding` followed in the same raw batch by a commit refused
/// by the locked content at the caret must leave no trace but the deletion: the replacement's
/// pending formatting is rolled back, the composition is interrupted, no undo step or
/// fabricated AutoFormat change is recorded, and the caret stays at the deletion.
///
/// Forms mode makes the `za` control fillable and everything outside it protected. Deleting
/// its final `a` is allowed; the following commit starts at the locked `X` control's content
/// start, which typing moves beside the control (as Word does at a content-control edge) and
/// into protected text, where Restrict Editing refuses it. The deletion therefore stands and
/// the replacement does not.
#[test]
fn a_refused_ime_commit_after_a_successful_delete_restores_pending_and_interrupts() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "zaXY"})).unwrap();
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, 2) };
    a.run("developer.richText", json!({"tag": "fill"})).unwrap();
    a.run("select.text", json!({"text": "X"})).unwrap();
    a.run("developer.richText", json!({"tag": "locked"})).unwrap();
    a.run("developer.properties", json!({"control": "locked", "lockEdit": true})).unwrap();
    a.run("review.restrict", json!({"mode": "forms"})).unwrap();
    let locked =
        a.session.doc.control_ranges(wordcraft_doc::StoryRef::Body).into_iter().find(|r| r.control.tag == "locked").expect("the locked control");
    a.session.sel = wordcraft_engine::Selection::caret(locked.content_start());
    a.session.pending = None;
    a.canvas.ime_reset = false;
    let _ = a.session.take_pending_ime_application_change();
    let depth = a.session.undo_depth();
    alt_frame(&ctx, &mut a, vec![surround(1, 0), egui::Event::Ime(egui::ImeEvent::Commit("\"".into()))]);
    assert_eq!(body(&a), "zXY", "the locked replacement is refused, the earlier deletion stands");
    assert_eq!(a.session.undo_depth(), depth + 1, "only the successful deletion added an undo step");
    let locked = a
        .session
        .doc
        .control_ranges(wordcraft_doc::StoryRef::Body)
        .into_iter()
        .find(|r| r.control.tag == "locked")
        .expect("the locked control remains");
    assert_eq!(a.session.sel.focus, locked.content_start(), "the caret stays where the deletion left it");
    assert_eq!(a.session.sel.anchor, locked.content_start());
    assert_eq!(a.session.pending, None, "the refused replacement leaves no pending formatting from the erased text");
    assert!(a.canvas.ime_join_text.is_none(), "the refused replacement promises no rewrite");
    assert!(a.canvas.ime_interrupt_now, "the platform's stale surrounding snapshot is interrupted");
    assert!(!a.canvas.ime_reset, "a refused commit is not an AutoFormat change");
    assert!(!a.session.take_pending_ime_application_change(), "no application-origin receipt is fabricated");
}

/// Track Changes can remove the author's own insertion from the stored text. The right-hand
/// range and the final caret then move left by what was actually removed: the second side
/// must erase the character the platform named, not the one that took its stored offset.
#[test]
fn tracked_delete_surrounding_shifts_past_its_own_insertion() {
    let (ctx, mut a) = alt_frame_app();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("text.insert", json!({"text": "abXY"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
    alt_frame(&ctx, &mut a, vec![surround(1, 1)]);
    assert_eq!(body(&a), "aY", "the own insertion `b` and the following `X` are erased");
    assert_eq!(a.session.sel.focus.off, 1, "the caret points after the stored deletion");
    assert_eq!(a.session.sel.anchor.off, 1);
}

/// Track Changes plus a refusal: the first side really removes this author's own insertion
/// from the stored paragraph, then a locked control refuses the second side. The whole
/// request is rolled back, including the shifted caret and undo stack.
#[test]
fn tracked_own_insertion_then_a_refused_side_rolls_the_whole_request_back() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "aXY"})).unwrap();
    // Lock the following `X`; inserting `b` before it under Track Changes is this author's own
    // insertion, which a tracked delete removes from the stored text instead of marking.
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(0, 2) };
    a.run("developer.richText", json!({"tag": "locked"})).unwrap();
    a.run("developer.properties", json!({"control": "locked", "lockEdit": true})).unwrap();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 1));
    a.run("text.insert", json!({"text": "b"})).unwrap();
    assert_eq!(body(&a), "abXY");
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
    let depth = a.session.undo_depth();
    let revisions = a.session.doc.revisions.len();
    let pending = wordcraft_doc::props::CharProps { bold: Some(true), ..Default::default() };
    a.session.pending = Some(pending.clone());
    a.session.goal_x = Some(123.0);
    alt_frame(&ctx, &mut a, vec![surround(1, 1)]);
    assert_eq!(body(&a), "abXY", "the first side's own-insertion deletion is rolled back with the refused second side");
    assert_eq!(a.session.undo_depth(), depth, "the half-erasure leaves no undo step");
    assert_eq!(a.session.doc.revisions.len(), revisions, "revision metadata is restored too");
    assert!(a.canvas.ime_join_text.is_none(), "no rewrite is promised");
    assert!(a.canvas.ime_interrupt_now, "the platform's stale surrounding snapshot is discarded");
    assert_eq!(a.session.sel.focus.off, 2, "the caret is back where the request found it");
    assert_eq!(a.session.pending, Some(pending), "pending formatting is restored");
    assert_eq!(a.session.goal_x, Some(123.0), "the Up/Down goal column is restored");
}

/// Selects a body range, wraps it in a rich-text content control with `tag`, and sets its
/// placeholder.
fn wrap_in_control(a: &mut WordApp, start: usize, end: usize, tag: &str, placeholder: &str) {
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, start), focus: wordcraft_doc::Pos::body(0, end) };
    a.run("developer.richText", json!({"tag": tag})).unwrap();
    a.run("developer.properties", json!({"control": tag, "placeholder": placeholder})).unwrap();
}

/// Finds the body content control with `tag`, panicking if it is absent.
fn control(a: &WordApp, tag: &str) -> wordcraft_doc::ControlRange {
    a.session
        .doc
        .control_ranges(wordcraft_doc::StoryRef::Body)
        .into_iter()
        .find(|r| r.control.tag == tag)
        .unwrap_or_else(|| panic!("the {tag} control remains"))
}

/// Emptying a control restores a placeholder longer than the erased text. The right-hand
/// range and the caret must move by the *signed* length change: the `X` after the control is
/// erased (not a placeholder character), the caret lands at the placeholder's end, and the
/// commit replaces the placeholder in the same undo step as the deletion.
#[test]
fn delete_surrounding_maps_after_text_and_caret_past_a_growing_placeholder() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "Name: AdaX"})).unwrap();
    wrap_in_control(&mut a, 6, 9, "name", "Enter the full name");
    let r = control(&a, "name");
    let placeholder = r.control.placeholder_shown().to_string();
    assert!(placeholder.len() > "Ada".len(), "the fixture grows the paragraph: {placeholder:?}");
    a.session.sel = wordcraft_engine::Selection::caret(r.end.clone());
    let depth = a.session.undo_depth();

    alt_frame(&ctx, &mut a, vec![surround(3, 1)]);
    assert_eq!(body(&a), format!("Name: {placeholder}"), "the following `X` is erased, not a placeholder character");
    let end = control(&a, "name").content_start().off + placeholder.len();
    assert_eq!((a.session.sel.anchor.off, a.session.sel.focus.off), (end, end), "the caret is at the placeholder's end, never inside it");
    assert_eq!(a.session.undo_depth(), depth + 1, "both erased sides are one undo step");

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("N".into()))]);
    assert_eq!(body(&a), "Name: N", "the commit replaces the restored placeholder");
    assert_eq!(a.session.undo_depth(), depth + 1, "the replacement joins the deletion");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "Name: AdaX", "one Undo restores both erased sides and the replacement");
}

/// A placeholder shorter than the erased text also has to map the suffix and caret by the
/// signed delta; subtracting a removed-byte count alone describes only this direction.
#[test]
fn delete_surrounding_maps_a_shrinking_placeholder_and_after_text() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "Name: AdaX"})).unwrap();
    wrap_in_control(&mut a, 6, 9, "name", "N");
    let r = control(&a, "name");
    a.session.sel = wordcraft_engine::Selection::caret(r.end.clone());
    let depth = a.session.undo_depth();

    alt_frame(&ctx, &mut a, vec![surround(3, 1)]);
    assert_eq!(body(&a), "Name: N", "the shorter placeholder replaces `Ada`, and `X` still goes");
    let end = control(&a, "name").content_start().off + 1;
    assert_eq!((a.session.sel.anchor.off, a.session.sel.focus.off), (end, end));
    assert_eq!(a.session.undo_depth(), depth + 1);

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("Z".into()))]);
    assert_eq!(body(&a), "Name: Z");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "Name: AdaX", "one Undo restores the original value and the following text");
}

/// The after side alone can empty a control and restore a longer placeholder. Its caret
/// must map to the restored placeholder's end, not to the old pre-deletion offset, and the
/// text beyond the after-side range stays put.
#[test]
fn delete_surrounding_maps_a_placeholder_restored_by_the_after_side() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "aXY"})).unwrap();
    wrap_in_control(&mut a, 1, 2, "name", "Enter the value");
    let r = control(&a, "name");
    let placeholder = r.control.placeholder_shown().to_string();
    assert!(placeholder.len() > 1);
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 1));
    let depth = a.session.undo_depth();

    alt_frame(&ctx, &mut a, vec![surround(0, 1)]);
    assert_eq!(body(&a), format!("a{placeholder}Y"), "only the one after-side `X` is erased; `Y` is beyond the range");
    let end = control(&a, "name").content_start().off + placeholder.len();
    assert_eq!((a.session.sel.anchor.off, a.session.sel.focus.off), (end, end));
    assert_eq!(a.session.undo_depth(), depth + 1);

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("Q".into()))]);
    assert_eq!(body(&a), "aQY", "the commit replaces the placeholder and leaves the following `Y`");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "aXY", "one Undo restores the emptied control, the following text and the commit");
}

/// A refused body request clears the locally painted pre-edit and every replacement join.
/// The earlier successful deletion stays, but the following commit gets its own Undo step.
#[test]
fn a_refused_body_delete_clears_preedit_and_joins() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "ab"})).unwrap();
    wrap_in_control(&mut a, 1, 2, "locked", "b");
    a.run("developer.properties", json!({"control": "locked", "lockEdit": true})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 1));
    let depth = a.session.undo_depth();

    alt_frame(
        &ctx,
        &mut a,
        vec![surround(1, 0), egui::Event::Ime(egui::ImeEvent::Preedit { text: "に".into(), active_range_chars: None }), surround(0, 1)],
    );
    assert_eq!(body(&a), "b", "the editable `a` is erased; the locked control's `b` is not");
    assert!(a.canvas.ime_preedit.is_empty(), "a refused request must not leave its pre-edit painted");
    assert_eq!(a.canvas.ime_preedit_range, None);
    assert!(a.canvas.ime_join_text.is_none(), "no replacement formatting is promised");
    assert!(a.canvas.ime_interrupt_now, "the platform's stale surroundings are interrupted");
    assert_eq!(a.session.undo_depth(), depth + 1, "only the accepted first deletion has a step");

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("X".into()))]);
    assert_eq!(body(&a), "Xb");
    assert_eq!(a.session.undo_depth(), depth + 2, "the cleared join gives the commit its own checkpoint");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "b", "Undo takes back only the commit, not the earlier deletion");
}

/// A body deletion promises its join only to the immediate matching replacement. An ordinary
/// mutating command in between consumes the promise and keeps its own Undo checkpoint.
#[test]
fn body_delete_join_does_not_leak_to_an_intervening_command() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "abcd"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 4));
    let base = a.session.undo_depth();

    alt_frame(&ctx, &mut a, vec![surround(1, 0)]);
    assert_eq!(body(&a), "abc");
    assert_eq!(a.session.undo_depth(), base + 1, "the deletion is its own step");

    a.run("format.bold", json!({})).unwrap();
    assert_eq!(body(&a), "abc", "the intervening command changes no text");
    assert_eq!(a.session.undo_depth(), base + 2, "an intervening ordinary command owns its checkpoint");

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("X".into()))]);
    assert_eq!(body(&a), "abcX", "the replacement still applies");
    assert_eq!(a.session.undo_depth(), base + 3, "the replacement no longer joins across the ordinary command");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "abc", "Undo takes back only the commit, not the deletion or the Bold step");
}

/// A cross-block selection has no single surrounding snapshot. Refusing the request must
/// also interrupt the composition instead of leaving the platform's hidden text stale.
#[test]
fn cross_block_delete_surrounding_is_refused_and_interrupts() {
    let (ctx, mut a) = alt_frame_app();
    a.run("document.setText", json!({"text": "one\ntwo"})).unwrap();
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(1, 1) };
    alt_frame(&ctx, &mut a, vec![surround(1, 0)]);
    assert_eq!(body(&a), "one\ntwo", "nothing is deleted across blocks");
    assert!(a.canvas.ime_interrupt_now, "the refused request interrupts the composition");
}

/// An IME replacement inside an equation erases the counted characters with the equation's
/// commands; a byte count (which has no mapping into the tree) deletes nothing. A refusal
/// drops only the replacement immediately paired with it: the next `Commit`, or an adjacent
/// `Text` + `Commit`. A later key, pre-edit or direct commit in the same raw batch is fresh
/// input and applies; so does one in a later frame.
#[test]
fn ime_equation_byte_delete_drops_only_its_immediate_replacement() {
    let (ctx, mut a) = alt_frame_app();
    a.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    let linear = |a: &mut WordApp| a.run("equation.get", json!({})).unwrap().get("linear").and_then(|v| v.as_str()).unwrap_or("").to_string();
    assert_eq!(linear(&mut a), "x+y");
    alt_frame(&ctx, &mut a, vec![surround(1, 0)]);
    assert_eq!(linear(&mut a), "x+", "the character before the caret in the equation is erased");
    let base = linear(&mut a);

    // A direct commit in a later frame is fresh input, not the stale replacement.
    a.canvas.ime_interrupt_now = false;
    alt_frame(&ctx, &mut a, vec![surround_bytes(1, 0)]);
    assert_eq!(linear(&mut a), base, "a byte count is not guessed into equation characters");
    assert!(a.canvas.ime_interrupt_now, "the refused byte deletion interrupts the composition");
    a.canvas.ime_interrupt_now = false;
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("D".into()))]);
    assert_eq!(linear(&mut a), format!("{base}D"), "a later direct commit applies without a pre-edit");

    // The immediately following commit belongs to the refused replacement and is dropped;
    // the next commit in the same raw batch is fresh input and applies.
    let after_pair = linear(&mut a);
    a.canvas.ime_interrupt_now = false;
    alt_frame(
        &ctx,
        &mut a,
        vec![surround_bytes(1, 0), egui::Event::Ime(egui::ImeEvent::Commit("Z".into())), egui::Event::Ime(egui::ImeEvent::Commit("Y".into()))],
    );
    assert_eq!(linear(&mut a), format!("{after_pair}Y"), "only the adjacent stale commit is dropped");
    let after_commit = linear(&mut a);

    // A platform that routes the replacement through `Text` before its `Commit` sends the
    // adjacent pair; both belong to the refused deletion, and a later commit still applies.
    a.canvas.ime_interrupt_now = false;
    alt_frame(
        &ctx,
        &mut a,
        vec![
            surround_bytes(1, 0),
            egui::Event::Text("Q".into()),
            egui::Event::Ime(egui::ImeEvent::Commit("Q2".into())),
            egui::Event::Ime(egui::ImeEvent::Commit("R".into())),
        ],
    );
    assert_eq!(linear(&mut a), format!("{after_commit}R"), "the adjacent Text+Commit pair is stale, the next commit is not");

    // Any intervening event ends the pair: a key then its Text is ordinary fresh input.
    let after_commit = linear(&mut a);
    a.canvas.ime_interrupt_now = false;
    let key = egui::Event::Key { key: Key::F20, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    alt_frame(&ctx, &mut a, vec![surround_bytes(1, 0), key, egui::Event::Text("K".into())]);
    assert_eq!(linear(&mut a), format!("{after_commit}K"), "a key between the deletion and text clears the suppression");

    // A pre-edit likewise ends the stale pair; its commit is fresh.
    let after_commit = linear(&mut a);
    a.canvas.ime_interrupt_now = false;
    alt_frame(
        &ctx,
        &mut a,
        vec![
            surround_bytes(1, 0),
            egui::Event::Ime(egui::ImeEvent::Preedit { text: "p".into(), active_range_chars: None }),
            egui::Event::Ime(egui::ImeEvent::Commit("P".into())),
        ],
    );
    assert_eq!(linear(&mut a), format!("{after_commit}P"), "a fresh composition in the same batch is accepted");
}

/// An over-cap equation deletion is still a new surrounding request: it discards the
/// composition that was painted for the snapshot it refuses, and interrupts it.
#[test]
fn over_cap_equation_delete_clears_the_painted_preedit() {
    let (ctx, mut a) = alt_frame_app();
    a.run("insert.equation", json!({"linear": "abc"})).unwrap();
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "p".into(), active_range_chars: None })]);
    assert_eq!(a.canvas.ime_preedit, "p");
    a.canvas.ime_interrupt_now = false;
    alt_frame(&ctx, &mut a, vec![surround(wordcraft_engine::MAX_EQUATION_DELETE_UNITS + 1, 0)]);
    assert_eq!(body(&a), "abc", "the over-cap request deletes nothing");
    assert!(a.canvas.ime_preedit.is_empty(), "the refused request's pre-edit is not left painted");
    assert_eq!(a.canvas.ime_preedit_range, None);
    assert!(a.canvas.ime_interrupt_now, "the platform's stale snapshot is interrupted");
}

/// An over-cap equation deletion also clears a previous equation deletion's promised join,
/// so the next commit cannot silently merge into that earlier undo step.
#[test]
fn over_cap_equation_delete_clears_the_previous_replacement_join() {
    let (ctx, mut a) = alt_frame_app();
    a.run("insert.equation", json!({"linear": "abcd"})).unwrap();
    alt_frame(&ctx, &mut a, vec![surround(1, 0), surround(wordcraft_engine::MAX_EQUATION_DELETE_UNITS + 1, 0)]);
    assert_eq!(body(&a), "abc", "the first, valid deletion stands");
    assert!(a.canvas.ime_interrupt_now, "the over-cap request interrupts the composition");
    let depth = a.session.undo_depth();
    a.canvas.ime_interrupt_now = false;
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("X".into()))]);
    assert_eq!(body(&a), "abcX");
    assert_eq!(a.session.undo_depth(), depth + 1, "the cleared join gives the commit its own undo step");
}

/// The transactional equation delete and the following commit are one undo step, like the
/// body's `DeleteSurrounding` plus its replacement text.
#[test]
fn ime_equation_delete_and_commit_are_one_undo_step() {
    let (ctx, mut a) = alt_frame_app();
    a.run("insert.equation", json!({"linear": "abcd"})).unwrap();
    alt_frame(&ctx, &mut a, vec![surround(1, 0), egui::Event::Ime(egui::ImeEvent::Commit("X".into()))]);
    assert_eq!(body(&a), "abcX");
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "abcd", "one Undo restores the deleted unit and the commit together");
}

/// An equation deletion promises a join only to its immediate replacement. An unrelated
/// command in between consumes the promise without joining, so it gets its own undo step
/// instead of being merged into the deletion.
#[test]
fn ime_equation_delete_join_does_not_leak_to_an_unrelated_command() {
    let (ctx, mut a) = alt_frame_app();
    a.run("insert.equation", json!({"linear": "abcd"})).unwrap();
    let base = a.session.undo_depth();
    alt_frame(&ctx, &mut a, vec![surround(1, 0)]);
    assert_eq!(body(&a), "abc");
    assert_eq!(a.session.undo_depth(), base + 1, "the deletion is its own undo step");

    a.run("equation.justify", json!({"jc": "right"})).unwrap();
    assert_eq!(a.session.undo_depth(), base + 2, "an unrelated command keeps its own checkpoint");

    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit("X".into()))]);
    assert_eq!(body(&a), "abcX");
    assert_eq!(a.session.undo_depth(), base + 3, "the replacement no longer joins across the unrelated command");

    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&a), "abc", "Undo takes back only the commit, not the deletion and the unrelated command");
}

/// Hostile pre-edit and commit sizes are refused before they reach the canvas or the model.
#[test]
fn oversized_ime_events_are_ignored() {
    let (ctx, mut a) = alt_frame_app();
    let huge = "a".repeat(MAX_IME_PREEDIT_BYTES + 1);
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: huge, active_range_chars: Some(0..1) })]);
    assert!(a.canvas.ime_preedit.is_empty(), "an oversized pre-edit is not painted");
    assert_eq!(a.canvas.ime_preedit_range, None);
    let huge = "b".repeat(MAX_IME_COMMIT_BYTES + 1);
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit(huge))]);
    assert_eq!(body(&a), "", "an oversized commit is not inserted");
    // The equation cap is lower than the byte cap: an over-cap commit is refused before the
    // command, with no prefix committed and the composition interrupted.
    a.run("insert.equation", json!({})).unwrap();
    a.canvas.ime_interrupt_now = false;
    let long = "c".repeat(wordcraft_engine::MAX_EQUATION_TYPE_CHARS + 1);
    alt_frame(&ctx, &mut a, vec![egui::Event::Ime(egui::ImeEvent::Commit(long))]);
    assert_eq!(body(&a), "", "no equation prefix is committed");
    assert!(a.canvas.ime_interrupt_now, "the refused commit starts the composition afresh");
}

/// A pre-edit belongs to the editor that had focus: losing it drops the painted composition.
#[test]
fn observe_ime_drops_a_preedit_without_focus() {
    let ctx = egui::Context::default();
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.canvas.ime_preedit = "に".into();
    a.canvas.ime_preedit_range = Some(0..1);
    a.canvas.focused = false;
    let r = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(10.0, 10.0));
    observe_ime(&mut a, &ctx, Some((r, r)), false);
    assert!(a.canvas.ime_preedit.is_empty(), "no composition is kept for an unfocused editor");
    assert_eq!(a.canvas.ime_preedit_range, None);
}

#[test]
fn typing_with_smart_art_selected_types_into_an_item() {
    let ctx = egui::Context::default();
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.smartArt", json!({"layout": "matrix", "items": ["Ada", "Bea"]})).unwrap();
    for t in ["x", "y"] {
        ctx.run_ui(egui::RawInput { events: vec![egui::Event::Text(t.into())], ..Default::default() }, |ui| canvas_events(&mut a, ui.ctx()))
            .drop_without_applying_deltas();
    }
    let g = wordcraft_engine::cmd::smart_art::selected_smart_art(&a.session).expect("the graphic stays");
    assert_eq!(g.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Adaxy", "Bea"]);
    assert!(a.session.view.smart_art_pane, "the Text Pane opens");
    a.run("edit.undo", json!({})).unwrap();
    let g = wordcraft_engine::cmd::smart_art::selected_smart_art(&a.session).expect("still there");
    assert_eq!(g.items[0].text, "Ada", "one undo step for the typing");
}

/// #5616: modifiers recorded for an unrelated key (Mod+Shift+C) don't steer a later keyless paste,
/// whether Mod was released or is still held with no change event.
#[test]
fn an_unrelated_keys_modifiers_do_not_steer_a_later_paste() {
    for mod_still_held in [false, true] {
        let services = crate::Services { clipboard_html: Some(Box::new(|| Some("<p><b>external</b></p>".into()))), ..Default::default() };
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
        let ctx = egui::Context::default();
        let chord = Modifiers::COMMAND | Modifiers::SHIFT;
        mods_frame(&ctx, &mut a, chord, vec![key_event(Key::C, true, chord)]);
        // Shift released, Mod still held: Mod+C's chord isn't the paste's modifiers.
        let after = if mod_still_held { Modifiers::COMMAND } else { Modifiers::NONE };
        mods_frame(&ctx, &mut a, after, vec![egui::Event::Paste("external".into())]);
        let bold = a.session.run("format.state", &json!({})).unwrap().get("bold").and_then(serde_json::Value::as_bool);
        assert_eq!(bold, Some(true), "held={mod_still_held}: a plain paste keeps the HTML's bold");
    }
}

#[test]
fn delete_previous_sentence_shortcut_dispatches_and_can_be_reassigned() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("text.insert", json!({"text": "First. Second sentence.", "raw": true})).unwrap();
    let mods = if cfg!(target_os = "macos") {
        Modifiers { mac_cmd: true, command: true, shift: true, ..Default::default() }
    } else {
        Modifiers { ctrl: true, command: true, shift: true, ..Default::default() }
    };
    assert!(dispatch(&mut app, Key::Backspace, mods));
    assert_eq!(app.session.doc.para_at(&app.session.sel.focus).unwrap().text, "First. ");
    app.run("edit.undo", json!({})).unwrap();
    assert!(dispatch(&mut app, Key::Backspace, Modifiers { shift: false, ..mods }));
    assert_eq!(app.session.doc.para_at(&app.session.sel.focus).unwrap().text, "First. Second ");
    app.run("edit.undo", json!({})).unwrap();
    app.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Mod+Shift+Backspace": "select.all"}}));
    assert!(dispatch(&mut app, Key::Backspace, mods));
    assert!(!app.session.sel.is_collapsed());
    assert_eq!(app.session.doc.para_at(&app.session.sel.focus).unwrap().text, "First. Second sentence.");
}

/// The three answers Share can get, as a test sets them up.
#[derive(Clone, Copy, Debug)]
enum Via {
    /// Framed by a Nextcloud page that shares files (`Services::host_share`).
    Page,
    /// The desktop, the file in a folder the Nextcloud client syncs (`Services::share_route`).
    Desktop,
    /// No Nextcloud: a plain web page, or a desktop file outside every synced folder.
    Nowhere,
}

/// What a Share hook saw: page requests, desktop lookups (by path).
#[derive(Default)]
struct Asked {
    page: std::cell::Cell<usize>,
    desktop: std::cell::RefCell<Vec<std::path::PathBuf>>,
}

fn share_app(via: Via, asked: &std::rc::Rc<Asked>) -> WordApp {
    let mut services = crate::Services::default();
    match via {
        Via::Page => {
            let asked = asked.clone();
            services.host_share = Some(Box::new(move || {
                asked.page.set(asked.page.get() + 1);
                Ok(())
            }));
        }
        Via::Desktop | Via::Nowhere => {
            let asked = asked.clone();
            services.share_route = Some(Box::new(move |path: &std::path::Path| {
                asked.desktop.borrow_mut().push(path.to_path_buf());
                match via {
                    Via::Desktop => craft_share::ShareRoute::NextcloudDesktop {
                        server: "https://cloud.example.test".into(),
                        user: "alice".into(),
                        remote_path: "/Docs/Plan.docx".into(),
                    },
                    _ => craft_share::ShareRoute::None,
                }
            }));
        }
    }
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Text")), services);
    a.session.path = Some(if matches!(via, Via::Page) { "Plan.docx".into() } else { "/home/alice/Nextcloud/Docs/Plan.docx".into() });
    if matches!(via, Via::Page) {
        // The document the page sent.
        a.host_document = Some(a.session.document_id());
    }
    a
}

/// Every way to Share goes through the one share function, and that only shares through
/// Nextcloud: `file.share` run from the ribbon, Backstage or command search (`WordApp::run`), a
/// shortcut the user bound to it, and the control channel (automation, `window.wordcraft`), for
/// the active document and for another open one. Framed by a Nextcloud page each asks the page;
/// on the desktop each opens the file's sharing in the browser; with no Nextcloud each says "No
/// Nextcloud connected". None exports, opens Save As or Export, or opens a dialog.
#[test]
fn every_share_entry_point_goes_through_the_one_share_function() {
    let url = craft_share::sharing_url("https://cloud.example.test", "/Docs/Plan.docx");
    for via in [Via::Page, Via::Desktop, Via::Nowhere] {
        let asked = std::rc::Rc::new(Asked::default());
        let mut a = share_app(via, &asked);
        a.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Mod+Shift+F12": "file.share"}}));
        let ctx = egui::Context::default();
        let mut entries = 0;
        let check = |a: &mut WordApp, entries: usize, what: &str| {
            match via {
                Via::Page => assert_eq!(asked.page.get(), entries, "{via:?} {what}: asks the page once"),
                Via::Desktop => {
                    assert_eq!(asked.desktop.borrow().len(), entries, "{via:?} {what}: looks the file up once");
                    assert_eq!(a.canvas.open_url.take().as_deref(), Some(url.as_str()), "{via:?} {what}: opens sharing in the browser");
                }
                Via::Nowhere => {
                    assert_eq!(a.status_msg.take().map(|m| m.0).as_deref(), Some(tl!(craft_share::NO_NEXTCLOUD)), "{via:?} {what}: says so");
                    assert!(a.canvas.open_url.is_none());
                }
            }
            assert!(a.dialog.is_none() && !a.ui.backstage, "{via:?} {what}: no Save As, Export or dialog opens");
            assert!(a.session.ui_requests.is_empty(), "{via:?} {what}: nothing asks the window for more");
        };
        // Ribbon, Backstage and command search run it by id.
        let r = a.run("file.share", json!({}));
        entries += 1;
        let shared = match via {
            Via::Page => json!({"shared": "host"}),
            Via::Desktop => json!({"shared": "browser", "url": url}),
            Via::Nowhere => json!({"shared": "none", "message": tl!(craft_share::NO_NEXTCLOUD)}),
        };
        assert_eq!(r, Ok(shared.clone()), "{via:?}");
        check(&mut a, entries, "run");
        // A shortcut the user gave it.
        assert!(dispatch(&mut a, Key::F12, Modifiers { ctrl: true, command: true, shift: true, ..Default::default() }));
        entries += 1;
        check(&mut a, entries, "shortcut");
        // Automation, on the active document.
        let (req, _reply) = crate::ControlRequest::new("command", json!({"command": "file.share"}));
        let _ = crate::control::handle(&mut a, &ctx, &req);
        entries += 1;
        check(&mut a, entries, "control channel");
    }
}

/// Automation can name another open document: Share goes through the same function, for that
/// document's file. On the desktop that is its own synced file; a framing page shares only the
/// file it opened, and an untitled document has no file, so both say "No Nextcloud connected".
#[test]
fn share_on_another_open_document_shares_that_documents_file() {
    let ctx = egui::Context::default();
    for via in [Via::Page, Via::Desktop] {
        let asked = std::rc::Rc::new(Asked::default());
        let mut a = share_app(via, &asked);
        let first = a.session.document_id();
        a.session.add_document(wordcraft_doc::Document::from_text("Other"));
        assert_ne!(a.session.document_id(), first);
        let (req, _rx) = crate::ControlRequest::new("command", json!({"command": "file.share", "doc": first}));
        let crate::control::Outcome::Done(reply) = crate::control::handle(&mut a, &ctx, &req) else { panic!("a reply") };
        assert_eq!(reply["ok"], true, "{reply}");
        match via {
            Via::Page => {
                // The active window shows another document, but the one named is the page's file.
                assert_eq!(asked.page.get(), 1, "{reply}");
            }
            _ => {
                assert_eq!(asked.desktop.borrow().as_slice(), [std::path::PathBuf::from("/home/alice/Nextcloud/Docs/Plan.docx")], "{reply}");
                assert!(a.canvas.open_url.take().is_some());
            }
        }
        // The new document has no file: nothing to share.
        let (req, _rx) = crate::ControlRequest::new("command", json!({"command": "file.share"}));
        let _ = crate::control::handle(&mut a, &ctx, &req);
        assert_eq!(a.status_msg.take().map(|m| m.0).as_deref(), Some(tl!(craft_share::NO_NEXTCLOUD)), "{via:?}");
        assert_eq!(asked.page.get(), usize::from(matches!(via, Via::Page)), "{via:?}: the page is not asked for a file it didn't open");
        assert_eq!(asked.desktop.borrow().len(), usize::from(matches!(via, Via::Desktop)), "{via:?}: an untitled document is not looked up");
    }
}

/// The page shares the document it sent to the frame, by identity. Another document in the
/// window (a new one, or one with a file name of its own) is not that file: Share says "No
/// Nextcloud connected" and asks nothing. The page's document keeps Share whatever its name
/// (a legacy .doc saved as .docx).
#[test]
fn share_is_only_for_the_file_the_page_opened() {
    let asked = std::rc::Rc::new(Asked::default());
    let mut a = share_app(Via::Page, &asked);
    let page = a.session.document_id();
    a.session.add_document(wordcraft_doc::Document::from_text("Other"));
    for other in [None, Some("Plan.docx")] {
        a.session.path = other.map(Into::into);
        assert_eq!(a.share_route(), craft_share::ShareRoute::None, "{other:?}");
        let r = a.run("file.share", json!({})).unwrap();
        assert_eq!(r["shared"], "none", "{other:?}");
        assert_eq!(a.status_msg.take().map(|m| m.0).as_deref(), Some(tl!(craft_share::NO_NEXTCLOUD)));
    }
    assert_eq!(asked.page.get(), 0, "the page is not asked to share another file");
    a.session.switch_document(page).unwrap();
    a.session.path = Some("Plan.docx".into());
    assert_eq!(a.share_route(), craft_share::ShareRoute::NextcloudWebHost);
    assert_eq!(a.run("file.share", json!({})), Ok(json!({"shared": "host"})));
    a.session.path = Some("Plan (converted).docx".into());
    assert_eq!(a.run("file.share", json!({})), Ok(json!({"shared": "host"})), "the same document under a new name");
    assert_eq!(asked.page.get(), 2);
}

/// A plain web page (no hosting page) and a desktop build without the lookup have no Nextcloud:
/// Share says so, exports nothing and opens nothing.
#[test]
fn share_without_nextcloud_only_says_so() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    for path in [None, Some("/tmp/Plan.docx")] {
        a.session.path = path.map(Into::into);
        assert_eq!(a.share_route(), craft_share::ShareRoute::None);
        assert_eq!(a.run("file.share", json!({})).unwrap()["shared"], "none");
        assert_eq!(a.status_msg.take().map(|m| m.0).as_deref(), Some(tl!(craft_share::NO_NEXTCLOUD)));
        assert!(a.dialog.is_none() && !a.ui.backstage && a.canvas.open_url.is_none() && a.session.ui_requests.is_empty());
    }
}

/// A page that failed to get the request: Share says it couldn't open sharing.
#[test]
fn share_says_when_the_page_did_not_get_the_request() {
    let services = crate::Services { host_share: Some(Box::new(|| Err("no same-origin parent".into()))), ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Text")), services);
    a.session.path = Some("Plan.docx".into());
    a.host_document = Some(a.session.document_id());
    let e = a.run("file.share", json!({})).unwrap_err();
    assert!(e.contains("no same-origin parent"), "{e}");
    // Every entry point says so on the status bar, not only the ribbon's button.
    a.session.keymap = wordcraft_engine::keymap::KeyMap::from_value(&json!({"assigned": {"Mod+Shift+F12": "file.share"}}));
    for entry in ["run", "shortcut", "control channel"] {
        a.status_msg = None;
        match entry {
            "run" => {
                let _ = a.run("file.share", json!({}));
            }
            "shortcut" => {
                dispatch(&mut a, Key::F12, Modifiers { ctrl: true, command: true, shift: true, ..Default::default() });
            }
            _ => {
                let (req, _rx) = crate::ControlRequest::new("command", json!({"command": "file.share"}));
                let _ = crate::control::handle(&mut a, &egui::Context::default(), &req);
            }
        }
        let shown = a.status_msg.as_ref().map(|m| m.0.clone()).unwrap_or_default();
        assert!(shown.contains("no same-origin parent"), "{entry}: {shown:?}");
    }
}

/// A web app: the browser follows Mod+C, Mod+X and Mod+V with its own copy, cut or paste event.
fn web_app(text: &str) -> WordApp {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.canvas.paste_event_follows_chord = true;
    a.run("text.insert", json!({"text": text})).unwrap();
    a
}

/// One frame at input time `t`, returning the texts it put on the clipboard.
fn web_frame(ctx: &egui::Context, a: &mut WordApp, t: f64, modifiers: Modifiers, events: Vec<egui::Event>) -> Vec<String> {
    a.ctx = Some(ctx.clone());
    let events = std::iter::once(egui::Event::ModifiersChanged(modifiers)).chain(events).collect();
    let mut out = ctx.run_ui(egui::RawInput { events, time: Some(t), ..Default::default() }, |ui| canvas_events(a, ui.ctx()));
    let commands = std::mem::take(&mut out.platform_output.commands);
    out.drop_without_applying_deltas();
    commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn caret_at_end(a: &mut WordApp) {
    let end = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).len();
    a.session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, end));
}

/// A browser (eframe web) sends Mod+V as its key press and then a paste event with the
/// clipboard's text. With something copied in the app, that is one paste, not two: the key
/// mustn't paste the app's own copy as well (LP1 keyboard e2e). Both when the clipboard holds
/// that copy (it keeps its formatting) and when another program's text replaced it.
#[test]
fn a_browser_mod_v_with_a_copy_in_the_app_pastes_once() {
    for (event_text, want, bold) in [("source", "source target source", true), ("outside", "source target outside", false)] {
        let mut a = web_app("source target ");
        a.run("select.text", json!({"text": "source"})).unwrap();
        a.run("format.bold", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        caret_at_end(&mut a);
        let ctx = egui::Context::default();
        web_frame(&ctx, &mut a, 0.0, Modifiers::COMMAND, vec![key_event(Key::V, true, Modifiers::COMMAND), egui::Event::Paste(event_text.into())]);
        web_frame(&ctx, &mut a, 0.05, Modifiers::COMMAND, vec![key_event(Key::V, false, Modifiers::COMMAND)]);
        web_frame(&ctx, &mut a, 3.0, Modifiers::NONE, vec![]);
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), want, "{event_text}");
        // The pasted word: bold when it was the app's own copy (as the ribbon's Paste keeps it).
        let end = want.len();
        a.session.sel =
            wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, end - event_text.len()), focus: wordcraft_doc::Pos::body(0, end) };
        let state = a.session.run("format.state", &json!({})).unwrap();
        assert_eq!(state.get("bold").and_then(serde_json::Value::as_bool) == Some(true), bold, "{event_text}: {state}");
    }
}

/// The app's own copy that the browser's paste event can't carry (a picture alone puts no text
/// on the clipboard, so no paste event comes): Mod+V still pastes it once, after a short wait,
/// or at once when the next key comes.
#[test]
fn a_browser_mod_v_with_no_paste_event_pastes_the_apps_copy_once() {
    let mut a = web_app("source target ");
    a.run("select.text", json!({"text": "source"})).unwrap();
    a.run("edit.copy", json!({})).unwrap();
    caret_at_end(&mut a);
    let ctx = egui::Context::default();
    web_frame(&ctx, &mut a, 0.0, Modifiers::COMMAND, vec![key_event(Key::V, true, Modifiers::COMMAND)]);
    web_frame(&ctx, &mut a, 0.05, Modifiers::COMMAND, vec![key_event(Key::V, false, Modifiers::COMMAND)]);
    web_frame(&ctx, &mut a, 3.0, Modifiers::NONE, vec![]);
    web_frame(&ctx, &mut a, 6.0, Modifiers::NONE, vec![]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source target source");
    // The next key doesn't wait: the paste lands before the typing.
    web_frame(&ctx, &mut a, 7.0, Modifiers::COMMAND, vec![key_event(Key::V, true, Modifiers::COMMAND)]);
    web_frame(&ctx, &mut a, 7.05, Modifiers::NONE, vec![key_event(Key::V, false, Modifiers::NONE), egui::Event::Text("!".into())]);
    web_frame(&ctx, &mut a, 9.0, Modifiers::NONE, vec![]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source target sourcesource!");
}

/// Mod+C and Mod+X in a browser (and Shift+Delete, the other Cut key): the key and the
/// browser's copy or cut event are one copy, one cut: the clipboard is written once.
#[test]
fn a_browser_mod_c_and_mod_x_run_once() {
    for (key, m, event, left) in [
        (Key::C, Modifiers::COMMAND, egui::Event::Copy, "source target"),
        (Key::X, Modifiers::COMMAND, egui::Event::Cut, " target"),
        (Key::Delete, Modifiers::SHIFT, egui::Event::Cut, " target"),
    ] {
        let mut a = web_app("source target");
        a.run("select.text", json!({"text": "source"})).unwrap();
        let ctx = egui::Context::default();
        let mut put = web_frame(&ctx, &mut a, 0.0, m, vec![key_event(key, true, m), event.clone()]);
        put.extend(web_frame(&ctx, &mut a, 0.05, m, vec![key_event(key, false, m)]));
        put.extend(web_frame(&ctx, &mut a, 3.0, Modifiers::NONE, vec![]));
        assert_eq!(put, ["source"], "{key:?}: written once");
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), left, "{key:?}");
    }
}

/// The desktop sends no paste event after Mod+V's key (egui-winit pastes from the key): the key
/// still pastes there, at once.
#[test]
fn a_desktop_mod_v_key_still_pastes_at_once() {
    let mut a = web_app("source target ");
    a.canvas.paste_event_follows_chord = false;
    a.run("select.text", json!({"text": "source"})).unwrap();
    a.run("edit.copy", json!({})).unwrap();
    caret_at_end(&mut a);
    let ctx = egui::Context::default();
    web_frame(&ctx, &mut a, 0.0, Modifiers::COMMAND, vec![key_event(Key::V, true, Modifiers::COMMAND)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source target source");
}

/// Shift+Delete in an open equation, in a browser that follows it with a cut event: one
/// command runs, the cut, as in body text; the equation does not also lose a character
/// (review round 3, M2). With no cut event (the desktop shape), the key still deletes.
#[test]
fn a_browser_shift_delete_in_an_equation_runs_once() {
    let linear = |a: &mut WordApp| a.run("equation.get", json!({})).unwrap().get("linear").and_then(|v| v.as_str()).unwrap_or("").to_string();
    for (events_with_cut, want) in [(true, "abc"), (false, "bc")] {
        let mut a = web_app("x ");
        a.run("insert.equation", json!({"linear": "abc"})).unwrap();
        a.run("equation.move", json!({"dir": "home"})).unwrap();
        let ctx = egui::Context::default();
        let m = Modifiers::SHIFT;
        let mut events = vec![key_event(Key::Delete, true, m)];
        if events_with_cut {
            events.push(egui::Event::Cut);
        }
        web_frame(&ctx, &mut a, 0.0, m, events);
        web_frame(&ctx, &mut a, 0.05, m, vec![key_event(Key::Delete, false, m)]);
        assert!(a.session.math.is_some(), "still in the equation");
        assert_eq!(linear(&mut a), want, "cut event: {events_with_cut}");
    }
}

/// The browser build's clipboard keys (CP-W12), whatever this build is.
fn web_keys(a: &mut WordApp) {
    let mut commands = a.session.registry.all().to_vec();
    for c in &mut commands {
        if let Some(k) = wordcraft_engine::cmd::edit::clipboard_shortcut(c.id, true) {
            c.shortcut = k;
        }
    }
    a.session.registry = std::sync::Arc::new(wordcraft_engine::Registry::new(commands));
    a.canvas.paste_event_follows_chord = true;
}

/// CP-W12: in a browser Mod+Shift+V pastes text only, once, as web editors do, even with
/// formatting picked up: its key leaves the paste to the browser's paste event.
#[test]
fn web_mod_shift_v_pastes_text_only_once() {
    for picked_up in [false, true] {
        let services = crate::Services { clipboard_html: Some(Box::new(|| Some("<p><b>external</b></p>".into()))), ..Default::default() };
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
        web_keys(&mut a);
        if picked_up {
            a.run("text.insert", json!({"text": "x"})).unwrap();
            a.run("select.all", json!({})).unwrap();
            a.run("format.italic", json!({})).unwrap();
            a.run("edit.copyFormat", json!({})).unwrap();
            a.run("document.setText", json!({"text": ""})).unwrap();
        }
        let ctx = egui::Context::default();
        let chord = Modifiers::COMMAND | Modifiers::SHIFT;
        mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord), egui::Event::Paste("external".into())]);
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "external", "picked_up={picked_up}: pasted once");
        let state = a.session.run("format.state", &json!({})).unwrap();
        assert_ne!(state.get("bold").and_then(serde_json::Value::as_bool), Some(true), "picked_up={picked_up}: text only: {state}");
    }
}

/// CP-W12: in a browser Mod+Alt+C copies formatting and Mod+Alt+V pastes it (web editors' keys);
/// the text stays as it was.
#[test]
fn web_mod_alt_c_and_v_copy_and_paste_formatting() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    web_keys(&mut a);
    a.run("text.insert", json!({"text": "source target"})).unwrap();
    a.run("select.text", json!({"text": "source"})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::ALT;
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::C, true, chord)]);
    assert!(a.session.copied_format.is_some(), "Mod+Alt+C picked the formatting up");
    a.run("select.text", json!({"text": "target"})).unwrap();
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord)]);
    assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "source target");
    let bold = a.session.run("format.state", &json!({})).unwrap().get("bold").and_then(serde_json::Value::as_bool);
    assert_eq!(bold, Some(true), "Mod+Alt+V pasted it");
    // Mod+Alt+C no longer types the copyright sign there.
    assert!(!a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains('©'));
}

/// CP-W12: on the desktop the keys stay Word's: Mod+Shift+C and Mod+Shift+V copy and paste
/// formatting, and Mod+Alt+V opens Paste Special.
#[test]
fn desktop_clipboard_keys_follow_word() {
    if cfg!(target_arch = "wasm32") {
        return;
    }
    let mut a = copied_bold_app();
    a.canvas.paste_event_follows_chord = false;
    let ctx = egui::Context::default();
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    mods_frame(&ctx, &mut a, chord, vec![key_event(Key::V, true, chord)]);
    let bold = a.session.run("format.state", &json!({})).unwrap().get("bold").and_then(serde_json::Value::as_bool);
    assert_eq!(bold, Some(true), "Mod+Shift+V pasted the formatting");
    let resolve = |k: &str| a.session.keymap.resolve(&a.session.registry, k).map(|c| c.id);
    assert_eq!(resolve("Mod+Shift+C"), Some("edit.copyFormat"));
    assert_eq!(resolve("Mod+Alt+V"), Some("edit.pasteSpecial"));
}
