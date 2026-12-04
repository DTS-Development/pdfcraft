//! The embedding page asking for the document's bytes (`pdfcraft:request-bytes`): the parent's
//! own Save (Ctrl/Cmd+S pressed outside the frame) takes the file as it is now, without the
//! user pressing Save in here. Answered with `pdfcraft:bytes`, or `pdfcraft:bytes-failed`.

use std::sync::Arc;

use pdfcraft_engine::DocId;

use crate::PdfCraftApp;

/// Why the page wants the bytes. `Save` stores the file (it counts as saved, as after a Save in
/// here); `Check` and `Preview` change nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BytesPurpose {
    Save,
    Check,
    Preview,
}

impl BytesPurpose {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "save" => Some(Self::Save),
            "check" => Some(Self::Check),
            "preview" => Some(Self::Preview),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Check => "check",
            Self::Preview => "preview",
        }
    }
}

/// A request of the page, its `id` already checked by the web app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BytesRequest {
    pub id: String,
    pub purpose: BytesPurpose,
    /// `snapshot: true`: the server asks for the room's saved copy (simultaneous editing), not the user's save.
    pub snapshot: bool,
    /// `local: true`: the document as shown, this side's unconfirmed edits included (to keep them when simultaneous
    /// editing stopped), not the user's save. Asked for together with `snapshot`, it is refused (`invalid-argument`).
    pub local: bool,
}

/// Requests from the host, drained every frame.
pub type BytesInbox = Arc<std::sync::Mutex<Vec<BytesRequest>>>;

/// The answer to one request.
#[derive(Clone, Debug)]
pub enum BytesReply {
    /// `pages_changed` is only ever `true` for a builder's document (see `Session::pages_changed`). `collab`: for a
    /// save of a document in simultaneous editing, the confirmed revision the bytes hold and their meta.
    Bytes { id: String, purpose: BytesPurpose, name: String, bytes: Arc<Vec<u8>>, pages_changed: bool, collab: Option<(u64, serde_json::Value)> },
    /// `reason`: `not-ready` (no document is open), `edit-pending`, `unconfirmed` (simultaneous editing: the server
    /// has not confirmed all of this side's edits yet), `saving is not allowed` or an error text.
    Failed { id: String, purpose: BytesPurpose, reason: String },
}

/// What a `Save` request marks as saved once its reply is delivered.
type SavedDoc = Option<(DocId, Arc<Vec<u8>>)>;

/// Hands one answer to the embedding page (web); an error says it could not be delivered.
pub type HostBytesFn = Box<dyn Fn(&BytesReply) -> Result<(), String>>;

impl PdfCraftApp {
    /// Once a frame: answer the host's byte requests with the active document.
    pub(crate) fn host_bytes_tick(&mut self) {
        let requests: Vec<BytesRequest> = self.bytes_inbox.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for request in requests {
            let (reply, saved) = self.bytes_reply(&request);
            let delivered = self.host_bytes.as_ref().map(|send| send(&reply));
            match (delivered, saved) {
                // Handed over for storing: the document counts as saved.
                (Some(Ok(())), Some((id, bytes))) => {
                    let _ = self.session.mark_saved(id, bytes, None);
                    if let Some(doc) = self.session.get(id)
                        && let Some(view) = self.views.iter_mut().find(|v| v.id == id)
                    {
                        view.document_changed(&doc.info);
                    }
                }
                (Some(Err(e)), _) => log::error!("couldn't answer the bytes request {}: {e}", request.id),
                _ => {}
            }
        }
    }

    /// The reply, and for `Save` the document and bytes to mark saved once the reply is delivered.
    fn bytes_reply(&mut self, request: &BytesRequest) -> (BytesReply, SavedDoc) {
        let (id, purpose) = (request.id.clone(), request.purpose);
        let failed = |reason: &str| (BytesReply::Failed { id: id.clone(), purpose, reason: reason.to_string() }, None);
        // The flags only mean something for a save: elsewhere they are refused rather than passed over.
        if (request.snapshot && request.local) || ((request.snapshot || request.local) && purpose != BytesPurpose::Save) {
            return failed("invalid-argument");
        }
        let Some((_, doc)) = self.active_ids() else { return failed("not-ready") };
        // The document as shown, this side's unconfirmed edits included, for the host to keep when simultaneous
        // editing stopped. It only reads the document, as a check does: nothing is marked saved.
        if purpose == BytesPurpose::Save && request.local {
            if !self.commit_typing_in(doc) {
                return failed("edit-pending");
            }
            let bytes = match self.session.save_bytes(doc) {
                Ok(b) => b,
                Err(e) => return failed(&e.to_string()),
            };
            let Some(d) = self.session.get(doc) else { return failed("not-ready") };
            let pages_changed = self.pages_changed_for_host(doc);
            return (BytesReply::Bytes { id: id.clone(), purpose, name: d.name.clone(), bytes, pages_changed, collab: None }, None);
        }
        // The room's copy for the server (simultaneous editing), made from what the server confirmed. It is not this
        // side's save (nothing is marked saved), and the annotations the host's database keeps stay out of it. A save
        // without the flag is the user's own, while editing with others too.
        // What is being typed is not committed: the copy is made without it (from what the server confirmed), and the
        // server asks for it unseen, so the user's typing and place are left alone.
        if purpose == BytesPurpose::Save && request.snapshot {
            let Some(d) = self.session.get(doc) else { return failed("not-ready") };
            let name = d.name.clone();
            return match self.sync_snapshot(doc) {
                Some(Ok((bytes, rev, meta))) => (BytesReply::Bytes { id: id.clone(), purpose, name, bytes, pages_changed: false, collab: Some((rev, meta)) }, None),
                Some(Err(reason)) => failed(&reason),
                None => failed("not-sync"),
            };
        }
        if purpose == BytesPurpose::Save {
            // Save in here refuses these too: the page keeps the annotations itself, or the host
            // turned saving off. Nothing is marked saved then.
            if self.active_shares_annotations() || !self.host_allows("file.save") {
                return failed("saving is not allowed");
            }
            // What is typed in a field is saved with the document, as for Save in here.
            if !self.commit_typing_in(doc) {
                return failed("edit-pending");
            }
            if !self.flatten_fill_sign_for_save(doc) {
                return failed("the document can't be changed");
            }
        }
        // Only a save is kept by the host; a check or preview leaves the document as it is.
        let saved = if purpose == BytesPurpose::Save { self.save_bytes_for_host(doc) } else { self.session.save_bytes(doc) };
        let bytes = match saved {
            Ok(b) => b,
            Err(e) => return failed(&e.to_string()),
        };
        let Some(d) = self.session.get(doc) else { return failed("not-ready") };
        let pages_changed = self.pages_changed_for_host(doc);
        let reply = BytesReply::Bytes { id: id.clone(), purpose, name: d.name.clone(), bytes: bytes.clone(), pages_changed, collab: None };
        (reply, (purpose == BytesPurpose::Save).then_some((doc, bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use pdfcraft_engine::{Edit, EditScope, Ownership};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Two blank pages.
    fn pdf() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    type Replies = Rc<RefCell<Vec<BytesReply>>>;

    fn app(scope: EditScope, with_doc: bool) -> (Harness<'static, PdfCraftApp>, Replies) {
        app_with(scope, with_doc.then(pdf))
    }

    fn app_with(scope: EditScope, doc: Option<Vec<u8>>) -> (Harness<'static, PdfCraftApp>, Replies) {
        let replies: Replies = Rc::default();
        let sink = replies.clone();
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.session.set_open_ownership(Ownership { scope, ..Default::default() });
            if let Some(bytes) = doc.clone() {
                app.open_bytes("a.pdf", None, bytes).unwrap();
            }
            app.host_bytes = Some(Box::new(move |r| {
                sink.borrow_mut().push(r.clone());
                Ok(())
            }));
            // A host-lock build shows nothing and opens nothing until a host takes saves.
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app
        });
        harness.run_steps(3);
        (harness, replies)
    }

    fn ask(h: &mut Harness<'static, PdfCraftApp>, id: &str, purpose: BytesPurpose) {
        h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: id.into(), purpose, snapshot: false, local: false });
        h.run_steps(2);
    }

    #[test]
    fn a_builder_save_request_carries_pages_changed_and_counts_as_saved() {
        let (mut h, replies) = app(EditScope::All, true);
        ask(&mut h, "r1", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Bytes { id, purpose: BytesPurpose::Save, pages_changed: false, .. } if id == "r1"));
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(h.state_mut().apply_edit(Edit::DeletePages { pages: vec![0] }));
        assert!(h.state().session.get(doc).unwrap().dirty);
        ask(&mut h, "r2", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[1], BytesReply::Bytes { id, pages_changed: true, .. } if id == "r2"));
        assert!(!h.state().session.get(doc).unwrap().dirty, "a delivered save counts as saved");
        // Stored: the pages are now measured from that file.
        ask(&mut h, "r3", BytesPurpose::Check);
        assert!(matches!(&replies.borrow()[2], BytesReply::Bytes { purpose: BytesPurpose::Check, pages_changed: false, .. }));
    }

    /// `local`: the document as shown with its unsaved edit, and nothing is marked saved. With `snapshot` too it is refused.
    #[test]
    fn a_local_save_is_the_document_as_shown_and_marks_nothing_saved() {
        let (mut h, replies) = app(EditScope::All, true);
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "l".into(), purpose: BytesPurpose::Save, snapshot: false, local: true });
        h.run_steps(2);
        let r = replies.borrow()[0].clone();
        let BytesReply::Bytes { bytes, collab: None, .. } = r else { panic!("{r:?}") };
        let mut s = pdfcraft_engine::Session::new();
        let opened = s.open("l.pdf", None, bytes, None).unwrap();
        assert_eq!(s.get(opened).unwrap().info.pages[0].rotation, 90, "the edit is in");
        assert!(h.state().session.get(doc).unwrap().dirty, "nothing is marked saved");
        h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "b".into(), purpose: BytesPurpose::Save, snapshot: true, local: true });
        h.run_steps(2);
        assert!(matches!(&replies.borrow()[1], BytesReply::Failed { id, reason, .. } if id == "b" && reason == "invalid-argument"), "{:?}", replies.borrow()[1]);
        assert!(h.state().session.get(doc).unwrap().dirty);
    }

    /// `snapshot` and `local` belong to a save: on another purpose they are refused, not passed over. A snapshot of a
    /// document that does not take part in simultaneous editing says so, and leaves what is being typed alone (the
    /// server asks for it unseen).
    #[test]
    fn save_flags_elsewhere_are_refused_and_a_snapshot_leaves_typing_alone() {
        let (mut h, replies) = app(EditScope::All, true);
        let (_, doc) = h.state().active_ids().unwrap();
        for (i, (purpose, snapshot)) in [(BytesPurpose::Check, true), (BytesPurpose::Preview, false)].into_iter().enumerate() {
            h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: format!("f{i}"), purpose, snapshot, local: !snapshot });
            h.run_steps(2);
            assert!(matches!(&replies.borrow()[i], BytesReply::Failed { reason, .. } if reason == "invalid-argument"), "{:?}", replies.borrow()[i]);
        }
        h.state_mut().views[0].fill_text = Some(crate::fill_sign::TypeBox { page: 0, at: [72.0, 700.0], text: "typed".into(), size: 12.0, focus: true });
        h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "s".into(), purpose: BytesPurpose::Save, snapshot: true, local: false });
        h.run_steps(2);
        assert!(matches!(&replies.borrow()[2], BytesReply::Failed { reason, .. } if reason == "not-sync"), "{:?}", replies.borrow()[2]);
        assert!(h.state().views[0].fill_text.as_ref().is_some_and(|t| t.text == "typed"), "what is typed stays open");
        assert!(!h.state().session.get(doc).unwrap().dirty, "and is not committed");
    }

    /// A `readOnly` page still gives the document as shown with `local`.
    #[test]
    fn a_local_save_works_on_a_read_only_page() {
        let (mut h, replies) = app(EditScope::All, false);
        h.state_mut().session.set_open_ownership(Ownership { read_only: true, ..Default::default() });
        h.state_mut().open_bytes("r.pdf", None, pdf()).unwrap();
        h.run_steps(2);
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(h.state().session.get(doc).unwrap().ownership().read_only);
        h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "l".into(), purpose: BytesPurpose::Save, snapshot: false, local: true });
        h.run_steps(2);
        let r = replies.borrow()[0].clone();
        assert!(matches!(&r, BytesReply::Bytes { id, collab: None, .. } if id == "l"), "{r:?}");
    }

    #[test]
    fn check_changes_nothing_and_no_document_is_not_ready() {
        let (mut h, replies) = app(EditScope::All, true);
        assert!(h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        ask(&mut h, "c", BytesPurpose::Check);
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(h.state().session.get(doc).unwrap().dirty);
        assert!(matches!(&replies.borrow()[0], BytesReply::Bytes { pages_changed: true, .. }));
        let (mut h, replies) = app(EditScope::All, false);
        ask(&mut h, "n", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Failed { reason, .. } if reason == "not-ready"));
    }

    /// A check of a shared (annotSync) document hands out the bytes, annotations with the host's own
    /// custom data (`/PpmCustomData`) included, where a save is refused.
    #[test]
    fn a_check_of_a_shared_document_carries_the_custom_data_of_applied_annotations() {
        use crate::host_annots::AnnotCommand;
        use pdfcraft_engine::RemoteAnnot;
        let replies: Replies = Rc::default();
        let sink = replies.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.ownership_inbox.lock().unwrap().push(Ownership {
                scope: EditScope::Viewer,
                actor: Some("alice".into()),
                annot_sync: true,
                ..Default::default()
            });
            app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
            app.host_bytes = Some(Box::new(move |r| {
                sink.borrow_mut().push(r.clone());
                Ok(())
            }));
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app.host_annots = Some(Box::new(|_| {}));
            app
        });
        for _ in 0..20 {
            h.run_steps(2);
        }
        // A save is refused for a shared document; a check is not.
        ask(&mut h, "s", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Failed { reason, .. } if reason == "saving is not allowed"));
        let (_, doc) = h.state().active_ids().unwrap();
        let json = serde_json::json!({"trn-attachments": "QUJD", "commentId": "c-1", "iframeComment": "true", "tagNo": "T-9"})
            .to_string()
            .replace('"', "&quot;");
        let xfdf = format!(
            r#"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><square page="0" name="n1" rect="10,10,60,60" title="Kim" flags="print"><trn-custom-data bytes="{json}"/></square></annots></xfdf>"#
        );
        h.state()
            .annot_inbox
            .lock()
            .unwrap()
            .push(AnnotCommand::Apply { upserts: vec![RemoteAnnot { annot_id: "n1".into(), author_id: "u-kim".into(), xfdf }], deletes: vec![] });
        h.run_steps(3);
        assert!(h.state().session.get(doc).unwrap().annot_position("n1").is_some(), "applied");
        ask(&mut h, "k", BytesPurpose::Check);
        let replies = replies.borrow();
        let BytesReply::Bytes { bytes, .. } = &replies[1] else { panic!("{:?}", replies[1]) };
        let text = String::from_utf8_lossy(bytes);
        assert!(text.contains("PpmCustomData") && text.contains("trn-attachments") && text.contains("c-1"), "custom data is in the file");
    }

    #[test]
    fn a_viewer_never_reports_pages_changed() {
        let (mut h, replies) = app(EditScope::Viewer, true);
        ask(&mut h, "v", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Bytes { pages_changed: false, .. }));
    }

    /// What `pdfcraft:save` carries as `pagesChanged` after `edit`s on a builder's document.
    fn save_flag(edits: &[Edit]) -> Vec<bool> {
        let flags: Rc<RefCell<Vec<bool>>> = Rc::default();
        let sink = flags.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.session.set_open_ownership(Ownership { scope: EditScope::All, ..Default::default() });
            app.open_bytes("a.pdf", None, pdf()).unwrap();
            app.host_save = Some(Box::new(move |_, _, _, changed| {
                sink.borrow_mut().push(changed);
                Ok(())
            }));
            app
        });
        h.run_steps(3);
        for e in edits {
            assert!(h.state_mut().apply_edit(e.clone()));
        }
        let (_, id) = h.state().active_ids().unwrap();
        let bytes = h.state().session.save_bytes(id).unwrap();
        assert_eq!(h.state().deliver_to_host(id, "a.pdf", &bytes, false), Some(Ok(())));
        flags.borrow().clone()
    }

    #[test]
    fn pdfcraft_save_carries_pages_changed() {
        let rotate = Edit::RotatePages { pages: vec![0], degrees: 90 };
        let back = Edit::RotatePages { pages: vec![0], degrees: 270 };
        assert_eq!(save_flag(&[]), [false]);
        assert_eq!(save_flag(std::slice::from_ref(&rotate)), [true], "rotated");
        assert_eq!(save_flag(&[Edit::DeletePages { pages: vec![0] }]), [true], "deleted");
        assert_eq!(save_flag(&[rotate, back]), [false], "put back as it was");
        let comment = Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page: 0,
            shape: pdfcraft_engine::Shape::Rectangle { rect: [10.0, 10.0, 60.0, 60.0] },
            style: pdfcraft_engine::Style { color: [1.0, 0.0, 0.0], opacity: 1.0, width: 2.0, fill: None },
            contents: "note".into(),
            author: "A".into(),
        });
        assert_eq!(save_flag(&[comment]), [false], "a comment is no page change");
    }

    #[test]
    fn a_save_request_is_refused_where_save_is_and_marks_nothing_saved() {
        // The page keeps the annotations (annotSync): the file isn't saved from here.
        let replies: Replies = Rc::default();
        let sink = replies.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.session.set_open_ownership(Ownership { actor: Some("u".into()), annot_sync: true, scope: EditScope::All, ..Default::default() });
            app.open_bytes("a.pdf", None, pdf()).unwrap();
            app.host_bytes = Some(Box::new(move |r| {
                sink.borrow_mut().push(r.clone());
                Ok(())
            }));
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app
        });
        h.run_steps(3);
        assert!(h.state().active_shares_annotations());
        h.state_mut().session.set_open_ownership(Ownership::default());
        ask(&mut h, "s", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Failed { reason, .. } if reason == "saving is not allowed"));
        // The host turned file.save off for this document.
        let (mut h, replies) = app(EditScope::All, true);
        h.state_mut().host_lock = true;
        let (_, doc2) = h.state().active_ids().unwrap();
        assert!(h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        let own = Ownership { scope: EditScope::All, overrides: vec![("file.save".into(), false)], ..Default::default() };
        h.state_mut().session.set_ownership(own);
        ask(&mut h, "t", BytesPurpose::Save);
        assert!(matches!(&replies.borrow()[0], BytesReply::Failed { reason, .. } if reason == "saving is not allowed"));
        assert!(h.state().session.get(doc2).unwrap().dirty, "refused: not marked saved");
    }

    #[test]
    fn pages_changed_is_measured_from_the_last_delivered_save() {
        let (mut h, replies) = app(EditScope::All, true);
        let rotate = |degrees| Edit::RotatePages { pages: vec![0], degrees };
        assert!(h.state_mut().apply_edit(rotate(90)));
        ask(&mut h, "1", BytesPurpose::Save);
        // Stored: with no page change since, the next save is false.
        ask(&mut h, "2", BytesPurpose::Save);
        // Rotated again after the store: true again, though the file as opened differs from it too.
        assert!(h.state_mut().apply_edit(rotate(270)));
        ask(&mut h, "3", BytesPurpose::Save);
        // A check does not store anything.
        assert!(h.state_mut().apply_edit(rotate(90)));
        ask(&mut h, "4", BytesPurpose::Check);
        ask(&mut h, "5", BytesPurpose::Check);
        let flags: Vec<bool> = replies.borrow().iter().map(|r| matches!(r, BytesReply::Bytes { pages_changed: true, .. })).collect();
        assert_eq!(flags, [true, false, true, true, true]);
    }

    #[test]
    fn cropping_a_page_counts_as_a_page_change() {
        let (mut h, replies) = app(EditScope::All, true);
        let crop = Edit::SetPageBox { pages: vec![0], which: pdfcraft_engine::PageBox::Crop, spec: pdfcraft_engine::BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) };
        assert!(h.state_mut().apply_edit(crop));
        ask(&mut h, "c", BytesPurpose::Check);
        assert!(matches!(&replies.borrow()[0], BytesReply::Bytes { pages_changed: true, .. }));
    }

    /// One page with two comments that have no `/NM`.
    fn pdf_with_unnamed_comments() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] /C [1 0 0] /F 4 >>",
            "<< /Type /Annot /Subtype /Square /Rect [70 10 120 60] /C [0 0 1] /F 4 >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    /// The `/NM` values of the bytes in a reply.
    fn names_in(reply: &BytesReply) -> Vec<String> {
        let BytesReply::Bytes { bytes, .. } = reply else { panic!("not bytes") };
        let text = String::from_utf8_lossy(bytes).into_owned();
        text.split("/NM (").skip(1).filter_map(|t| t.split(')').next()).map(String::from).collect()
    }

    #[test]
    fn a_builder_save_names_unnamed_comments_but_a_viewer_save_and_a_check_do_not() {
        let (mut h, replies) = app_with(EditScope::All, Some(pdf_with_unnamed_comments()));
        ask(&mut h, "c", BytesPurpose::Check);
        ask(&mut h, "p", BytesPurpose::Preview);
        ask(&mut h, "s1", BytesPurpose::Save);
        ask(&mut h, "s2", BytesPurpose::Save);
        let r = replies.borrow();
        assert!(names_in(&r[0]).is_empty() && names_in(&r[1]).is_empty(), "a check or preview leaves the document as it is");
        let first = names_in(&r[2]);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0], first[1]);
        assert_eq!(names_in(&r[3]), first, "stored: the next save repeats them");
        assert!(matches!(&r[2], BytesReply::Bytes { pages_changed: false, .. }), "naming is no page change");
        drop(r);
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(!h.state().session.get(doc).unwrap().dirty);
        let (mut h, replies) = app_with(EditScope::Viewer, Some(pdf_with_unnamed_comments()));
        ask(&mut h, "v", BytesPurpose::Save);
        assert!(names_in(&replies.borrow()[0]).is_empty(), "a viewer's comments are left alone");
    }
}
