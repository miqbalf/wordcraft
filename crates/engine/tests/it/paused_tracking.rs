//! Track Changes paused for live editing (`Settings::track_changes_paused`) is the window's
//! state, never the file's: every save path writes the file's own Track Changes setting.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use wordcraft_doc::Document;
use wordcraft_engine::{Session, io};

/// A document with Track Changes on, as the file has it, and the same one paused.
fn tracked_and_paused() -> (Document, Document) {
    let mut tracked = Document::from_text("Hello\nWorld");
    tracked.settings.track_changes = true;
    let mut paused = tracked.clone();
    paused.settings.track_changes = false;
    paused.settings.track_changes_paused = true;
    (tracked, paused)
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("wordcraft-paused-tracking-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every writer: a paused document saves exactly as the tracked one does.
#[test]
fn every_format_saves_the_files_own_track_changes() {
    let (tracked, paused) = tracked_and_paused();
    for ext in io::SAVE_EXTS {
        let name = format!("plan.{ext}");
        let (a, b) = (io::save_bytes(&name, &tracked).unwrap(), io::save_bytes(&name, &paused).unwrap());
        assert!(a == b, "{ext}: the paused document writes the file's setting");
    }
    for ext in ["docx", "odt"] {
        let name = format!("plan.{ext}");
        let back = io::open_bytes(&name, &io::save_bytes(&name, &paused).unwrap()).unwrap();
        assert!(back.settings.track_changes && !back.settings.track_changes_paused, "{ext}: reopens with Track Changes on");
    }
    // A password-protected copy goes the same way.
    let opts = io::ExportOptions::default();
    let bytes = io::save_bytes_with("plan.docx", &paused, Some("pw"), &opts).unwrap();
    assert!(io::open_bytes_with("plan.docx", &bytes, Some("pw")).unwrap().0.settings.track_changes);
}

/// The window's commands that write a file: Save As (a copy or not) and Save as Template.
#[test]
fn save_as_and_templates_write_the_files_own_track_changes() {
    let dir = Scratch::new();
    let (_, paused) = tracked_and_paused();
    let mut s = Session::new(paused);
    for (id, name, params) in [
        ("file.saveAs", "copy.docx", json!({"copy": true})),
        ("file.saveAs", "as.docx", json!({})),
        ("file.saveAs", "as.odt", json!({})),
        ("file.saveTemplate", "plan.dotx", json!({})),
    ] {
        let path = dir.0.join(name);
        let mut params = params;
        params["path"] = json!(path.to_string_lossy());
        s.run(id, &params).unwrap();
        let back = io::open_path(&path).unwrap();
        assert!(back.settings.track_changes, "{id} {name}: the file keeps Track Changes on");
    }
    assert!(s.doc.settings.track_changes_paused && !s.doc.settings.track_changes, "the window stays paused");
}
