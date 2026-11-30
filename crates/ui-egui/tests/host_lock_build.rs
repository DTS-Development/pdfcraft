//! The build for an embedding page, as it ships: the lib linked without `cfg(test)`, so a new app
//! has the build's lock. The unit tests start unlocked (`STARTS_LOCKED`), so only this file checks
//! that a shipped app starts locked and fails closed.
#![cfg(feature = "host-lock")]

use pdfcraft_engine::EditScope;
use pdfcraft_ui_egui::PdfCraftApp;

fn pdf() -> Vec<u8> {
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>", "<< /Type /Page /Parent 2 0 R >>"];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn a_new_app_starts_locked_as_a_viewer() {
    let app = PdfCraftApp::new();
    assert!(app.host_locked(), "a shipped build starts locked");
    assert_eq!(app.session.open_ownership().scope, EditScope::Viewer, "and opens documents as a viewer");
}

#[test]
fn a_saved_language_is_not_restored() {
    let mut app = PdfCraftApp::new();
    app.restore(r#"{"language":"en"}"#);
    assert_eq!(app.language, pdfcraft_ui_egui::i18n::AUTO);
}

#[test]
fn without_a_host_nothing_opens() {
    let app = PdfCraftApp::new();
    app.startup_inbox.lock().unwrap().push(("doc.pdf".into(), pdf()));
    let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
    h.run_steps(4);
    assert!(h.state().views.is_empty(), "no host: nothing opens");
}
