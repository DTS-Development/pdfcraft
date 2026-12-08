//! Annotation sharing with the embedding page (web `annotSync`, `pdfcraft:annots-*`).
//!
//! The engine does the work (`Session::take_annot_changes`, `annots_reset`…); this module carries
//! the page's messages in, the user's changes and selection out, and keeps the canvas selection
//! pointing at the same annotation when a remote patch moves the indices.

use std::sync::Arc;

use pdfcraft_engine::{AnnotChanges, AnnotOp, DocId, RejectedAnnot, RemoteAnnot};

use crate::PdfCraftApp;

/// What the host asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotCommand {
    /// `seq`: the last `annots-changed` number the page had received when it fetched the list.
    Reset {
        items: Vec<RemoteAnnot>,
        seq: u64,
    },
    Apply {
        upserts: Vec<RemoteAnnot>,
        deletes: Vec<String>,
    },
    Reject {
        items: Vec<RejectedAnnot>,
    },
    Select {
        annot_id: String,
        /// Bring the annotation into view (the default); `false` selects it and leaves the view alone.
        scroll: bool,
        /// Where it came in among the host's messages (see [`crate::host_view::Seq`]).
        seq: crate::host_view::Seq,
    },
}

/// What the host is told.
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotEvent {
    /// One `annots-changed` message; `seq` counts them from 1 for each document the page opens.
    Changed {
        seq: u64,
        changes: AnnotChanges,
    },
    Selected(Option<String>),
    /// The selected annotation is a sign box: its role and its place on the page as shown (`page` from 0).
    /// `from_api` is set when the program chose it (a sign box just added, `annots-select`), not the user.
    SignBoxSelected { annot_id: String, role: String, signer: Option<String>, page: usize, rect: [f64; 4], from_api: bool },
    /// A button the host put on the selected annotation's bar was clicked: the action's `id`, the annotation, its page (from 0)
    /// and its place on the page as shown (`[x, y, width, height]`, like `SignBoxSelected`).
    PopupAction { id: String, annot_id: String, subject: Option<String>, page: usize, rect: [f64; 4] },
    /// The user clicked this annotation on the page: told on every click, also when it was already
    /// selected (`Selected` only tells a change). Not for a drag, nor for the program's choice.
    Clicked(String),
    /// The user tried to delete or change this annotation and the `actor` rules refused it (someone
    /// else's, or replies from someone else). Told once per attempt; nothing changed, so no `Changed`.
    Denied {
        annot_id: String,
        action: &'static str,
        reason: &'static str,
    },
}

/// `action` of [`AnnotEvent::Denied`]: the annotation was to be deleted, or changed in any other way.
pub const DENY_DELETE: &str = "delete";
pub const DENY_EDIT: &str = "edit";
/// `reason` of [`AnnotEvent::Denied`]: someone else owns it (or nobody does), or it has replies from someone else.
pub const DENY_NOT_OWNER: &str = "not-owner";
pub const DENY_FOREIGN_REPLIES: &str = "foreign-replies";

/// Requests from the host, drained every frame once the shared document is open.
pub type AnnotInbox = Arc<std::sync::Mutex<Vec<AnnotCommand>>>;

/// Hands annotation changes and selections to the embedding page (web).
pub type HostAnnotFn = Box<dyn Fn(&AnnotEvent)>;

/// A message's `xfdf` is one annotation; this bounds what a page can make the app parse.
// A stamp's picture (at most 4 MB) travels inside it as base64, a third larger.
const MAX_ITEM_BYTES: usize = 8 << 20;

fn item(v: &serde_json::Value) -> Result<RemoteAnnot, String> {
    let text = |key: &str| v.get(key).and_then(|x| x.as_str()).ok_or_else(|| format!("{key} must be a string"));
    let xfdf = text("xfdf")?;
    if xfdf.len() > MAX_ITEM_BYTES {
        return Err("an annotation is too large".into());
    }
    let (annot_id, author_id) = (text("annotId")?, text("authorId")?);
    if annot_id.is_empty() || author_id.is_empty() {
        return Err("annotId and authorId can't be empty".into());
    }
    Ok(RemoteAnnot { annot_id: annot_id.into(), author_id: author_id.into(), xfdf: xfdf.into() })
}

fn items<'a>(v: &'a serde_json::Value, key: &str) -> Result<&'a [serde_json::Value], String> {
    v.get(key).and_then(|x| x.as_array()).map(Vec::as_slice).ok_or_else(|| format!("{key} must be an array"))
}

/// The items that read well; one that doesn't is left out and logged, so a single bad annotation
/// doesn't keep the rest of the server's list from showing.
fn good<T>(list: &[serde_json::Value], read: impl Fn(&serde_json::Value) -> Result<T, String>) -> Vec<T> {
    list.iter()
        .filter_map(|v| match read(v) {
            Ok(x) => Some(x),
            Err(e) => {
                log::warn!("an annotation from the host was left out: {e}");
                None
            }
        })
        .collect()
}

/// Whether a `pdfcraft:*` message type belongs to annotation sync ([`AnnotCommand::from_json`]). An exact list, not a
/// `pdfcraft:annots-` prefix: `pdfcraft:annots-visible` shares the prefix but is a view message with its own handler.
pub fn is_annot_sync_message(kind: &str) -> bool {
    matches!(kind, "pdfcraft:annots-reset" | "pdfcraft:annots-apply" | "pdfcraft:annots-reject" | "pdfcraft:annots-select")
}

impl AnnotCommand {
    /// Read a `pdfcraft:annots-*` message (`kind` is the part after `annots-`) from its JSON. A
    /// malformed envelope is an error; a malformed item is skipped.
    pub fn from_json(kind: &str, v: &serde_json::Value) -> Result<Self, String> {
        match kind {
            "reset" => Ok(Self::Reset { items: good(items(v, "items")?, item), seq: v.get("seq").and_then(|x| x.as_u64()).unwrap_or(0) }),
            "apply" => {
                let deletes = good(items(v, "deletes")?, |d| d.as_str().map(str::to_string).ok_or_else(|| "a delete must be a string".to_string()));
                Ok(Self::Apply { upserts: good(items(v, "upserts")?, item), deletes })
            }
            "reject" => {
                let one = |r: &serde_json::Value| {
                    let annot_id = r.get("annotId").and_then(|x| x.as_str()).filter(|a| !a.is_empty()).ok_or("annotId must be a string")?;
                    let server = match r.get("server") {
                        None | Some(serde_json::Value::Null) => None,
                        Some(s) => Some(item(s)?),
                    };
                    Ok::<_, String>(RejectedAnnot { annot_id: annot_id.into(), server })
                };
                Ok(Self::Reject { items: good(items(v, "items")?, one) })
            }
            "select" => {
                // `scroll` absent or null keeps the default; any other type is refused, not guessed at.
                let scroll = match v.get("scroll") {
                    None | Some(serde_json::Value::Null) => true,
                    Some(serde_json::Value::Bool(b)) => *b,
                    Some(_) => return Err("scroll must be a boolean".into()),
                };
                match v.get("annotId").and_then(|x| x.as_str()) {
                    Some(annot_id) => Ok(Self::Select { annot_id: annot_id.into(), scroll, seq: crate::host_view::Seq::next() }),
                    None => Err("annotId must be a string".into()),
                }
            }
            other => Err(format!("unknown annotation message {other}")),
        }
    }
}

/// The page takes at most this many upserts and this many deletes in one `annots-changed`.
const MAX_PER_MESSAGE: usize = 2000;

/// The longest id the page accepts, counted in UTF-16 units like its `.length`.
const MAX_ID_UNITS: usize = 200;

/// A change cut to what the page takes in one `annots-changed`: a delete id it can't take (it drops
/// the whole message for one) is left out, and the engine's order is kept, so a reply stays behind
/// the annotation it replies to.
pub(crate) fn split_changes(c: AnnotChanges) -> Vec<AnnotChanges> {
    let deletes: Vec<String> = c.deletes.into_iter().filter(|d| (1..=MAX_ID_UNITS).contains(&d.encode_utf16().count())).collect();
    let parts = c.upserts.len().div_ceil(MAX_PER_MESSAGE).max(deletes.len().div_ceil(MAX_PER_MESSAGE)).max(1);
    let mut upserts = c.upserts.into_iter();
    let mut deletes = deletes.into_iter();
    (0..parts)
        .map(|_| AnnotChanges {
            upserts: upserts.by_ref().take(MAX_PER_MESSAGE).collect(),
            deletes: deletes.by_ref().take(MAX_PER_MESSAGE).collect(),
        })
        .collect()
}

impl AnnotEvent {
    /// The message the page gets (`type` is added by the bridge): `annots-changed` or
    /// `annots-selected`, as a list for the bridge. `page` counts from 1, as the server's.
    pub fn to_messages(&self) -> Vec<(&'static str, serde_json::Value)> {
        use serde_json::json;
        match self {
            Self::Changed { seq, changes: c } => {
                let upserts: Vec<_> =
                    c.upserts.iter().map(|u| json!({"annotId": u.annot_id, "page": u.page + 1, "type": u.subtype, "xfdf": u.xfdf})).collect();
                vec![("pdfcraft:annots-changed", json!({ "seq": seq, "upserts": upserts, "deletes": c.deletes }))]
            }
            Self::Selected(id) => vec![("pdfcraft:annots-selected", json!({ "annotId": id }))],
            Self::SignBoxSelected { annot_id, role, signer, page, rect, from_api } => {
                let source = if *from_api { "api" } else { "user" };
                let mut msg = json!({ "annotId": annot_id, "role": role, "page": page, "x": rect[0], "y": rect[1], "width": rect[2], "height": rect[3], "source": source });
                // `signer` is there only for a box that has one, so an unassigned box's message is as it was.
                if let (Some(signer), Some(m)) = (signer, msg.as_object_mut()) {
                    m.insert("signer".into(), json!(signer));
                }
                vec![("pdfcraft:sign-box-selected", msg)]
            }
            Self::PopupAction { id, annot_id, subject, page, rect } => {
                let mut msg = json!({ "id": id, "annotId": annot_id, "page": page, "rect": { "x": rect[0], "y": rect[1], "width": rect[2], "height": rect[3] } });
                if let (Some(subject), Some(m)) = (subject, msg.as_object_mut()) {
                    m.insert("subject".into(), json!(subject));
                }
                vec![("pdfcraft:annotation-popup-action", msg)]
            }
            Self::Clicked(id) => vec![("pdfcraft:annot-clicked", json!({ "annotId": id, "source": "user" }))],
            Self::Denied { annot_id, action, reason } => {
                vec![("pdfcraft:annot-denied", json!({ "annotId": annot_id, "action": action, "reason": reason }))]
            }
        }
    }
}

impl PdfCraftApp {
    /// The active document's host asked to hide this interface's comments panel.
    pub(crate) fn comments_panel_hidden(&self) -> bool {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).is_some_and(|d| d.ownership().hide_comments_panel)
    }

    /// The active document's host asked to hide the "Menu" button of the top bar.
    pub(crate) fn menu_button_hidden(&self) -> bool {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).is_some_and(|d| d.ownership().hide_menu_button)
    }

    /// The active document's host asked to hide the tab strip over the side panel.
    pub(crate) fn panel_tabs_hidden(&self) -> bool {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).is_some_and(|d| d.ownership().hide_panel_tabs)
    }

    /// The active document's host asked for the zoom controls in the top bar.
    pub(crate) fn zoom_controls_shown(&self) -> bool {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).is_some_and(|d| d.ownership().show_zoom_controls)
    }

    /// The active document is kept in the page's database (`annotSync`).
    pub(crate) fn active_shares_annotations(&self) -> bool {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).is_some_and(|d| d.annot_sync())
    }

    /// A file the host opened is still on its way in: its `annots-*` messages belong to it.
    pub(crate) fn host_open_pending(&self) -> bool {
        self.startup_inbox.lock().map(|q| !q.is_empty()).unwrap_or(false)
    }

    /// A file opened on a worker thread has not come in yet.
    pub(crate) fn open_in_flight(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            !self.pending_opens.is_empty()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Once a frame, after the frame's edits: report what the user changed, then apply the host's
    /// annotation messages, and report which annotation is selected. The user's changes go first so
    /// the page sees them before it sees its own news acted on.
    pub(crate) fn host_annots_tick(&mut self) {
        // This frame's clicks are taken from every view, so one on a document the page doesn't follow
        // (or made while it opens) is never told later as if it were new.
        let clicks: Vec<(DocId, (usize, usize))> = self.views.iter_mut().filter_map(|v| v.comments.clicked.take().map(|c| (v.id, c))).collect();
        // Refusals too: one of a document the page doesn't follow is dropped, not told later.
        let denied = std::mem::take(&mut self.annot_denied);
        // The messages wait for the document they belong to (the page sends them right behind
        // `pdfcraft:open`): not for an earlier one, nor while a password is still asked for.
        if self.annot_open_waiting {
            if self.password_prompt.is_some() || self.open_in_flight() {
                return;
            }
            self.adopt_annot_target();
            // Nothing left to wait for and no shared document came: the open did not produce one.
            if self.annot_open_waiting {
                self.annot_open_finished(false);
                return;
            }
        }
        let Some(doc) = self.annot_target.filter(|d| self.session.get(*d).is_some_and(|d| d.annot_sync())) else {
            self.annot_target = None;
            return;
        };
        if self.host_open_pending() {
            return;
        }
        // Name the clicked annotations now: the host's messages below may reorder the page's
        // annotations, and a place in `/Annots` would then name another one.
        let clicked: Vec<String> =
            clicks.iter().filter(|(d, _)| *d == doc).filter_map(|&(_, (page, index))| self.annot_name(doc, page, index)).collect();
        self.post_annot_changes(doc);
        let commands: Vec<AnnotCommand> = self.annot_inbox.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        self.run_annot_commands(doc, commands);
        if self.host_annots.is_some() {
            self.report_annot_selection(doc);
            // After the selection the click made was told.
            if let Some(report) = self.host_annots.as_ref() {
                for name in clicked {
                    report(&AnnotEvent::Clicked(name));
                }
            }
            self.report_popup_click(doc);
            if let Some(report) = self.host_annots.as_ref() {
                for (_, event) in denied.iter().filter(|(d, _)| *d == doc) {
                    report(event);
                }
            }
        }
    }

    /// Hand the user's changes to the page, and tell the user of annotations that can't be kept there.
    fn post_annot_changes(&mut self, doc: DocId) {
        if self.host_annots.is_some()
            && let Some(changes) = self.session.take_annot_changes(doc)
            && !changes.is_empty()
        {
            // A changed selected annotation: if it is a sign box (moved, or put back by undo) the page is told its
            // place again; the bridge drops what it knew of it when the change goes by. Nothing else is repeated.
            if selection_needs_resend(self.annot_selected_sent.as_ref(), changes.upserts.iter().map(|u| u.annot_id.as_str())) {
                self.annot_selected_changed = true;
            }
            for part in split_changes(changes) {
                self.annot_seq += 1;
                // A reset the page fetched before it had this message must not undo it.
                let names = part.upserts.iter().map(|u| u.annot_id.clone()).chain(part.deletes.iter().cloned()).collect();
                self.session.record_annot_sent(doc, self.annot_seq, names);
                if let Some(report) = self.host_annots.as_ref() {
                    report(&AnnotEvent::Changed { seq: self.annot_seq, changes: part });
                }
            }
        }
        let problems = self.session.take_annot_problems(doc);
        if !problems.is_empty() {
            self.notify_fmt("{n} annotations can't be saved to the server (too large or not supported)", &[("n", &problems.len().to_string())]);
        }
    }

    /// The newest shared document becomes the one the messages go to, if it is a new one.
    fn adopt_annot_target(&mut self) {
        let newest = self.session.annot_sync_doc();
        if newest.is_some() && newest != self.annot_target {
            self.annot_target = newest;
            self.annot_open_waiting = false;
            self.annot_selected_sent = None;
            self.annot_selected_changed = false;
            self.annot_seq = 0;
        }
    }

    /// A file the host opened with `annotSync` went through the open: its messages follow it, or
    /// (open failed) are dropped, never applied to the document that was open before.
    pub(crate) fn annot_open_finished(&mut self, ok: bool) {
        self.annot_open_waiting = ok;
        if ok {
            self.adopt_annot_target();
        } else {
            self.annot_target = None;
            if let Ok(mut q) = self.annot_inbox.lock() {
                q.clear();
            }
        }
    }

    /// Apply the messages in order; a run of them between two selections is one patch with one refresh.
    fn run_annot_commands(&mut self, doc: DocId, commands: Vec<AnnotCommand>) {
        let mut ops: Vec<AnnotOp> = Vec::new();
        for command in commands {
            match command {
                AnnotCommand::Reset { items, seq } => ops.push(AnnotOp::Reset { items, seq }),
                AnnotCommand::Apply { upserts, deletes } => ops.push(AnnotOp::Apply { upserts, deletes }),
                AnnotCommand::Reject { items } => ops.push(AnnotOp::Reject(items)),
                AnnotCommand::Select { annot_id, scroll, seq } => {
                    self.run_annot_ops(doc, std::mem::take(&mut ops));
                    // A `goto` that came after this select is the later wish: the selection is made, the view is left to it.
                    self.select_annot(doc, &annot_id, scroll && seq.not_before(self.goto_seq));
                }
            }
        }
        self.run_annot_ops(doc, ops);
    }

    fn run_annot_ops(&mut self, doc: DocId, ops: Vec<AnnotOp>) {
        if ops.is_empty() {
            return;
        }
        // Remote patches shift (page, index): the selection, the open inline edit, a drag and an
        // open composer follow their annotation by `/NM`, or go when it is gone.
        let name_of = |app: &Self, at: Option<(usize, usize)>| at.and_then(|(p, i)| app.annot_name(doc, p, i));
        let view = self.view_of(doc);
        let selected = name_of(self, view.and_then(|v| v.comments.selected));
        let editing = view.and_then(|v| v.comments.editing.as_ref().map(|(p, i, t)| (*p, *i, t.clone())));
        let editing_name = name_of(self, editing.as_ref().map(|(p, i, _)| (*p, *i)));
        let dragged = name_of(
            self,
            match view.and_then(|v| v.comments.gesture.as_ref()) {
                Some(crate::comments::Gesture::Move { page, index, .. } | crate::comments::Gesture::Resize { page, index, .. }) => {
                    Some((*page, *index))
                }
                _ => None,
            },
        );
        let composing = name_of(
            self,
            match view.and_then(|v| v.comments.composer.as_ref()) {
                Some(c) => match c.kind {
                    crate::comments::ComposerKind::Edit(i) => Some((c.page, i)),
                    _ => None,
                },
                None => None,
            },
        );
        // The pages to draw again; `None` is every page.
        let mut redraw: Option<std::collections::BTreeSet<usize>> = Some(Default::default());
        let generation = self.session.get(doc).map(|d| d.edit_generation());
        let changed = match self.session.annots_run(doc, ops) {
            Ok(reports) => {
                for report in &reports {
                    for (annot_id, why) in &report.failed {
                        log::warn!("annotation {annot_id} from the host was not applied: {why}");
                    }
                }
                for report in &reports {
                    match (&mut redraw, report.pages_unknown) {
                        (Some(pages), false) => pages.extend(&report.pages),
                        _ => redraw = None,
                    }
                }
                reports.iter().any(|r| r.applied > 0)
            }
            Err(e) => {
                log::warn!("annotation message refused: {e}");
                // A refusal that changed nothing (the generation is the same) draws nothing again;
                // one that came after some messages were applied does not say which pages.
                redraw = None;
                self.session.get(doc).map(|d| d.edit_generation()) != generation
            }
        };
        // A message that put in or took away nothing moved nothing.
        if !changed {
            return;
        }
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
        let position = |app: &Self, name: &Option<String>| name.as_deref().and_then(|n| app.session.get(doc)?.annot_position(n));
        let (selected_at, editing_at) = (position(self, &selected), position(self, &editing_name));
        let (dragged_at, composing_at) = (position(self, &dragged), position(self, &composing));
        if let Some(view) = self.views.iter_mut().find(|v| v.id == doc) {
            // What is on screen was drawn before the message: draw the pages again.
            view.annotations_changed_remotely(redraw.as_ref());
            view.comments.selected = selected_at;
            view.comments.editing = match (editing, editing_at) {
                (Some((_, _, text)), Some((p, i))) => Some((p, i, text)),
                _ => None,
            };
            if selected_at.is_none() {
                view.comments.reply.clear();
            }
            match (view.comments.gesture.as_mut(), dragged_at) {
                (Some(crate::comments::Gesture::Move { page, index, .. } | crate::comments::Gesture::Resize { page, index, .. }), Some((p, i))) => {
                    (*page, *index) = (p, i);
                }
                (Some(crate::comments::Gesture::Move { .. } | crate::comments::Gesture::Resize { .. }), None) => view.comments.gesture = None,
                _ => {}
            }
            if let Some(c) = view.comments.composer.as_mut()
                && matches!(c.kind, crate::comments::ComposerKind::Edit(_))
            {
                match composing_at {
                    Some((p, i)) => (c.page, c.kind) = (p, crate::comments::ComposerKind::Edit(i)),
                    None => view.comments.composer = None,
                }
            }
        }
    }

    fn view_of(&self, doc: DocId) -> Option<&crate::canvas::DocView> {
        self.views.iter().find(|v| v.id == doc)
    }

    pub(crate) fn annot_name(&self, doc: DocId, page: usize, index: usize) -> Option<String> {
        self.session.get(doc)?.annot_name_at(page, index)
    }

    /// `annots-select`: select the annotation and, unless `scroll` is false, bring it into view: left
    /// where it is when wholly shown, else its centre goes to the window's centre (not the page top,
    /// which undid a `goto` just before). An id this document doesn't have reports "nothing
    /// selected", so the page's card doesn't stay lit.
    fn select_annot(&mut self, doc: DocId, annot_id: &str, scroll: bool) {
        let at = self.session.get(doc).and_then(|d| d.annot_position(annot_id));
        // Where it is on the page, in user space.
        let state = self.session.get(doc);
        let rect = at.and_then(|(page, index)| Some(state?.info.annotations.iter().find(|a| a.page == page && a.index == index)?.rect));
        let Some(view) = self.views.iter_mut().find(|v| v.id == doc) else { return };
        match at {
            Some((page, index)) => {
                if scroll {
                    match (rect, state) {
                        (Some(r), Some(state)) => view.reveal_rect(page, r, &state.info),
                        _ => view.go_to_page(page),
                    }
                }
                view.comments.selected = Some((page, index));
                view.comments.reveal = true;
                self.api_selected = Some(annot_id.to_string());
            }
            None => view.comments.selected = None,
        }
    }

    /// The selected annotation as a sign box: its rectangle is turned from user space into the page
    /// as shown (origin top-left, after `/Rotate`), the space `stamp-place` takes.
    fn sign_box_selected(&mut self, doc: DocId, name: Option<&str>) -> Option<AnnotEvent> {
        let annot_id = name?;
        let (page, index) = self.view_of(doc)?.comments.selected?;
        let state = self.session.get(doc)?;
        let (role, signer, rect) = state.sign_box_at(page, index)?;
        let info = state.info.pages.get(page)?;
        let rect = user_rect_to_view(info, rect);
        // The program's choice is told once; whatever is reported next is the user's.
        let from_api = self.api_selected.take().as_deref() == Some(annot_id);
        Some(AnnotEvent::SignBoxSelected { annot_id: annot_id.into(), role, signer, page, rect, from_api })
    }

    /// A click on one of the host's buttons next to the selected annotation: the page hears which, and where the annotation is.
    fn report_popup_click(&mut self, doc: DocId) {
        let Some(click) = self.views.iter_mut().find(|v| v.id == doc).and_then(|v| v.host_popup_click.take()) else { return };
        let Some(state) = self.session.get(doc) else { return };
        // The click was on an annotation by name; where it is now is looked up again (the server may have changed the list since).
        let Some((page, index)) = state.annot_position(&click.name) else { return };
        let (Some(info), Some(a)) = (state.info.pages.get(page), state.info.annotations.iter().find(|a| a.page == page && a.index == index)) else {
            return;
        };
        let subject = state.annot_subject(&click.name);
        let annot_id = click.name;
        // Hundredths of a point: the rectangle is stored in f32, and the page doesn't need its noise.
        let rect = user_rect_to_view(info, a.rect.map(f64::from)).map(|v| (v * 100.0).round() / 100.0);
        if let Some(report) = self.host_annots.as_ref() {
            report(&AnnotEvent::PopupAction { id: click.id, annot_id, subject, page, rect });
        }
        // `closeOnClick`: the selection goes after the action was told (the page hears the action, then `annots-selected` null).
        // Only when that annotation is still the selected one: a click that moved the selection elsewhere keeps the new one.
        if click.close
            && let Some(v) = self.views.iter_mut().find(|v| v.id == doc)
            && v.comments.selected == Some((page, index))
        {
            v.comments.selected = None;
        }
    }

    /// Tell the page when the canvas selection changed (once per change).
    fn report_annot_selection(&mut self, doc: DocId) {
        let selected = self.view_of(doc).and_then(|v| v.comments.selected).and_then(|(p, i)| self.annot_name(doc, p, i));
        if self.annot_selected_sent.as_ref() == Some(&selected) {
            // Same selection: only a changed sign box is reported again, and `annots-selected` is not.
            if std::mem::take(&mut self.annot_selected_changed)
                && let Some(event) = self.sign_box_selected(doc, selected.as_deref())
                && let Some(report) = self.host_annots.as_ref()
            {
                report(&event);
            }
            return;
        }
        self.annot_selected_changed = false;
        let sign_box = self.sign_box_selected(doc, selected.as_deref());
        if let Some(report) = self.host_annots.as_ref() {
            report(&AnnotEvent::Selected(selected.clone()));
            if let Some(event) = sign_box {
                report(&event);
            }
        }
        // A program's choice that was not a sign box is not kept for a later click.
        self.api_selected = None;
        self.annot_selected_sent = Some(selected);
    }
}

/// Does a change to one of `upserted` hit the annotation last reported as selected?
fn selection_needs_resend<'a>(sent: Option<&Option<String>>, upserted: impl IntoIterator<Item = &'a str>) -> bool {
    matches!(sent, Some(Some(selected)) if upserted.into_iter().any(|id| id == selected))
}

/// A user-space rectangle as `[x, y, width, height]` on the page as shown (top-left origin, points,
/// after `/Rotate`): the inverse of what `stamp-place` does.
pub(crate) fn user_rect_to_view(page: &pdfcraft_render::PageInfo, r: [f64; 4]) -> [f64; 4] {
    let a = page.user_to_view(r[0] as f32, r[1] as f32);
    let b = page.user_to_view(r[2] as f32, r[3] as f32);
    let (x0, x1) = (f64::from(a[0].min(b[0])), f64::from(a[0].max(b[0])));
    let (y0, y1) = (f64::from(a[1].min(b[1])), f64::from(a[1].max(b[1])));
    [x0, y0, x1 - x0, y1 - y0]
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_annotation_sync_messages_are_routed_to_the_sync_queue() {
        use super::is_annot_sync_message;
        for k in ["reset", "apply", "reject", "select"] {
            let kind = format!("pdfcraft:annots-{k}");
            assert!(is_annot_sync_message(&kind), "{kind}");
            // What the router sends on must be something `from_json` knows.
            assert!(!AnnotCommand::from_json(k, &serde_json::json!({})).is_err_and(|e| e.starts_with("unknown annotation message")), "{kind}");
        }
        // Same prefix, own handler (view message); and other new 0.11.0 messages never reach the sync queue.
        for kind in ["pdfcraft:annots-visible", "pdfcraft:annotation-defaults", "pdfcraft:annotation-popup-actions", "pdfcraft:annotation-popup-action", "pdfcraft:page-info", "pdfcraft:sign-box-add", "pdfcraft:watermark", "pdfcraft:compare"] {
            assert!(!is_annot_sync_message(kind), "{kind}");
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn reads_every_message_shape() {
        let it = json!({"annotId": "a", "authorId": "u", "xfdf": "<x/>"});
        let reset = AnnotCommand::from_json("reset", &json!({"items": [it]})).unwrap();
        assert_eq!(
            reset,
            AnnotCommand::Reset { seq: 0, items: vec![RemoteAnnot { annot_id: "a".into(), author_id: "u".into(), xfdf: "<x/>".into() }] }
        );
        let apply = AnnotCommand::from_json("apply", &json!({"upserts": [], "deletes": ["z"]})).unwrap();
        assert_eq!(apply, AnnotCommand::Apply { upserts: vec![], deletes: vec!["z".into()] });
        let reject =
            AnnotCommand::from_json("reject", &json!({"items": [{"annotId": "a", "server": null}, {"annotId": "b", "server": it}]})).unwrap();
        let AnnotCommand::Reject { items } = reject else { panic!("not a reject") };
        assert!(items[0].server.is_none() && items[1].server.is_some());
        assert_eq!(AnnotCommand::from_json("select", &json!({"annotId": "a"})).unwrap(), AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "a".into() });
    }

    #[test]
    fn refuses_wrong_shapes() {
        assert!(AnnotCommand::from_json("reset", &json!({})).is_err());
        assert!(AnnotCommand::from_json("reset", &json!({"items": "no"})).is_err());
        assert!(AnnotCommand::from_json("apply", &json!({"upserts": []})).is_err());
        assert!(AnnotCommand::from_json("select", &json!({"annotId": 3})).is_err());
        assert!(AnnotCommand::from_json("nope", &json!({})).is_err());
    }

    #[test]
    fn a_bad_item_is_left_out_and_the_rest_stay() {
        let good = json!({"annotId": "a", "authorId": "u", "xfdf": "<x/>"});
        let bad = json!({"annotId": "b", "xfdf": "<x/>"});
        let AnnotCommand::Reset { items, .. } = AnnotCommand::from_json("reset", &json!({"items": [bad, good, 3]})).unwrap() else {
            panic!("not a reset")
        };
        assert_eq!(items.iter().map(|i| i.annot_id.as_str()).collect::<Vec<_>>(), ["a"]);
        let AnnotCommand::Apply { upserts, deletes } =
            AnnotCommand::from_json("apply", &json!({"upserts": [bad, good], "deletes": [1, "z"]})).unwrap()
        else {
            panic!("not an apply")
        };
        assert_eq!((upserts.len(), deletes), (1, vec!["z".to_string()]));
        let AnnotCommand::Reject { items } =
            AnnotCommand::from_json("reject", &json!({"items": [{"server": null}, {"annotId": "c", "server": bad}, {"annotId": "d"}]})).unwrap()
        else {
            panic!("not a reject")
        };
        assert_eq!(items.iter().map(|i| i.annot_id.as_str()).collect::<Vec<_>>(), ["d"]);
    }

    #[test]
    fn a_sign_box_rect_goes_back_to_the_view_space_stamp_place_uses() {
        // A page with a crop box whose origin is not 0, in every /Rotate.
        for rotation in [0u16, 90, 180, 270] {
            let (w, h) = if rotation % 180 == 0 { (200.0, 300.0) } else { (300.0, 200.0) };
            let page = pdfcraft_render::PageInfo { width: w, height: h, label: String::new(), crop: [10.0, 20.0, 210.0, 320.0], rotation };
            let (x, y, bw, bh) = (30.0, 40.0, 60.0, 25.0);
            let user = crate::host_stamp::view_rect_to_user(&page, x, y, bw, bh);
            let back = user_rect_to_view(&page, user);
            for (got, want) in back.iter().zip([x, y, bw, bh]) {
                assert!((got - want).abs() < 1e-3, "rotation {rotation}: {back:?}");
            }
        }
    }

    #[test]
    fn a_change_of_the_selected_annotation_is_noticed_by_its_id() {
        assert!(selection_needs_resend(Some(&Some("a".to_string())), ["a", "b"]));
        assert!(!selection_needs_resend(Some(&Some("a".to_string())), ["b"]));
        assert!(!selection_needs_resend(Some(&None), ["a"]));
        assert!(!selection_needs_resend(None, ["a"]));
    }

    #[test]
    fn a_sign_box_selection_becomes_a_message() {
        let e = AnnotEvent::SignBoxSelected { annot_id: "a".into(), role: "reviewer".into(), signer: None, page: 1, rect: [1.0, 2.0, 3.0, 4.0], from_api: false };
        assert_eq!(
            e.to_messages(),
            vec![(
                "pdfcraft:sign-box-selected",
                json!({"annotId": "a", "role": "reviewer", "page": 1, "x": 1.0, "y": 2.0, "width": 3.0, "height": 4.0, "source": "user"})
            )]
        );
        let e = AnnotEvent::SignBoxSelected { annot_id: "a".into(), role: "reviewer".into(), signer: Some("u-kim".into()), page: 1, rect: [1.0, 2.0, 3.0, 4.0], from_api: true };
        assert_eq!(
            e.to_messages(),
            vec![(
                "pdfcraft:sign-box-selected",
                json!({"annotId": "a", "role": "reviewer", "page": 1, "x": 1.0, "y": 2.0, "width": 3.0, "height": 4.0, "source": "api", "signer": "u-kim"})
            )]
        );
    }

    #[test]
    fn events_become_messages() {
        assert_eq!(AnnotEvent::Selected(None).to_messages(), vec![("pdfcraft:annots-selected", json!({"annotId": null}))]);
        let changes = AnnotChanges {
            upserts: vec![pdfcraft_engine::AnnotUpsert { annot_id: "a".into(), page: 2, subtype: "Text".into(), xfdf: "<x/>".into() }],
            deletes: vec!["d".into()],
        };
        let messages = AnnotEvent::Changed { seq: 7, changes }.to_messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0, "pdfcraft:annots-changed");
        // The page counts from 1, the engine from 0.
        assert_eq!(messages[0].1, json!({"seq": 7, "upserts": [{"annotId": "a", "page": 3, "type": "Text", "xfdf": "<x/>"}], "deletes": ["d"]}));
        let reset = AnnotCommand::from_json("reset", &json!({"items": [], "seq": 9})).unwrap();
        assert_eq!(reset, AnnotCommand::Reset { items: vec![], seq: 9 });
    }

    /// One blank page.
    fn pdf() -> Vec<u8> {
        pdf_pages(1)
    }

    fn pdf_pages(n: usize) -> Vec<u8> {
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")),
        ];
        objs.extend((0..n).map(|_| "<< /Type /Page /Parent 2 0 R >>".to_string()));
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn square(id: &str) -> RemoteAnnot {
        square_on(id, 0)
    }

    fn square_on(id: &str, page: usize) -> RemoteAnnot {
        let xfdf = format!(
            r#"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><square page="{page}" name="{id}" rect="10,10,60,60" title="Kim" flags="print"/></annots></xfdf>"#
        );
        RemoteAnnot { annot_id: id.into(), author_id: "u-kim".into(), xfdf }
    }

    fn share() -> pdfcraft_engine::Ownership {
        pdfcraft_engine::Ownership { actor: Some("alice".into()), annot_sync: true, ..Default::default() }
    }

    /// The page's messages go to the document they were sent for: after a second open fails, the
    /// first document is not the target of its list.
    #[test]
    fn messages_of_a_failed_open_are_not_applied_to_the_document_before() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let (_, a) = h.state().active_ids().unwrap();
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("first")] });
        h.run_steps(2);
        let at = |h: &egui_kittest::Harness<'_, PdfCraftApp>, nm: &str| h.state().session.get(a).unwrap().annot_position(nm);
        assert!(at(&h, "first").is_some(), "the target receives its list");

        // The second open fails; its list arrives right behind it and must not land on `a`.
        h.state().ownership_inbox.lock().unwrap().push(share());
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), b"not a pdf".to_vec()));
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("second")] });
        h.run_steps(4);
        assert!(at(&h, "second").is_none(), "a failed open's list is dropped");
        assert!(at(&h, "first").is_some(), "and the document is as it was");
        assert!(inbox.lock().unwrap().is_empty());
    }

    /// The page posts its list in the same frame as the open: the messages wait for the document
    /// and then apply in the order they came (the delete of the second message hits the first's item).
    #[test]
    fn messages_sent_with_the_open_wait_for_the_document_and_keep_their_order() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        {
            let mut q = app.annot_inbox.lock().unwrap();
            q.push(AnnotCommand::Reset { seq: 0, items: vec![square("one"), square("two")] });
            q.push(AnnotCommand::Apply { upserts: vec![square("three")], deletes: vec!["one".into()] });
            q.push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "three".into() });
        }
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let (_, a) = h.state().active_ids().unwrap();
        let doc = h.state().session.get(a).unwrap();
        assert!(doc.annot_position("one").is_none(), "deleted by the second message");
        assert!(doc.annot_position("two").is_some() && doc.annot_position("three").is_some());
        let view = h.state().views.iter().find(|v| v.id == a).unwrap();
        assert_eq!(view.comments.selected, doc.annot_position("three"), "and the third selected it");
        assert!(h.state().annot_inbox.lock().unwrap().is_empty());
    }

    /// A shared document is not saved from here: no command, button or shortcut writes it. Another
    /// document (not shared) saves as before.
    #[test]
    fn a_shared_document_has_no_manual_save() {
        let mut app = PdfCraftApp::new();
        app.session.set_open_ownership(share());
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        assert!(!app.host_allows("file.save") && !app.host_allows("file.save_as"));
        assert!(!app.save_active(crate::SaveTarget::InPlace) && !app.save_active(crate::SaveTarget::As));
        app.session.set_open_ownership(Default::default());
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        assert!(app.host_allows("file.save") && app.host_allows("file.save_as"), "a document that isn't shared saves as before");
    }

    /// The page's limits: a big change is split, a delete id it can't take is left out, replies
    /// stay behind their parent, and a page-0 annotation of the engine goes out as page 1.
    #[test]
    fn a_big_change_is_split_for_the_page() {
        let up = |i: usize| pdfcraft_engine::AnnotUpsert { annot_id: format!("a{i}"), page: 0, subtype: "Text".into(), xfdf: "<x/>".into() };
        let changes =
            AnnotChanges { upserts: (0..4500).map(up).collect(), deletes: vec!["ok".into(), String::new(), "x".repeat(201), "é".repeat(200)] };
        let parts = split_changes(changes);
        let sizes: Vec<usize> = parts.iter().map(|p| p.upserts.len()).collect();
        assert_eq!(sizes, [2000, 2000, 500]);
        assert_eq!(parts[0].deletes, ["ok", &"é".repeat(200)], "the empty and the 201-unit ids are left out");
        assert_eq!(parts[0].upserts[0].annot_id, "a0", "order is kept");
    }

    /// The reply order and the page number hold from the engine to the message.
    #[test]
    fn what_the_engine_hands_out_reaches_the_page_one_based_and_replies_last() {
        let mut app = PdfCraftApp::new();
        app.session.set_open_ownership(share());
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        let (_, id) = app.active_ids().unwrap();
        let add = |app: &mut PdfCraftApp, x: f64| {
            let shape = pdfcraft_engine::Shape::Rectangle { rect: [x, 20.0, x + 40.0, 60.0] };
            let style = pdfcraft_engine::Style::default_for(&shape);
            let new = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: "c".into(), author: "alice".into() };
            app.session.apply(id, pdfcraft_engine::Edit::AddAnnotation(new)).unwrap();
        };
        add(&mut app, 10.0);
        app.session.apply(id, pdfcraft_engine::Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "alice".into() }).unwrap();
        let changes = app.session.take_annot_changes(id).unwrap();
        let messages = AnnotEvent::Changed { seq: 1, changes }.to_messages();
        let ups = messages[0].1["upserts"].as_array().unwrap();
        assert!(ups.iter().all(|u| u["page"] == 1), "{ups:?}");
        assert!(!ups[0]["xfdf"].as_str().unwrap().contains("inreplyto") && ups[1]["xfdf"].as_str().unwrap().contains("inreplyto"));
    }

    /// Opening a shared file leaves nothing of the sharing behind: a file opened afterwards is a
    /// plain one, with its comments panel.
    #[test]
    fn the_sharing_does_not_carry_over_to_later_opens() {
        let app = PdfCraftApp::new();
        let own = pdfcraft_engine::Ownership { hide_comments_panel: true, ..share() };
        app.ownership_inbox.lock().unwrap().push(own);
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let app = h.state_mut();
        let (_, shared) = app.active_ids().unwrap();
        assert!(app.session.get(shared).unwrap().annot_sync());
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        let (_, plain) = app.active_ids().unwrap();
        assert_ne!(plain, shared);
        let d = app.session.get(plain).unwrap();
        assert!(!d.annot_sync() && !d.ownership().hide_comments_panel);
    }

    /// `menuButton: false` takes the top bar's "Menu" button away and keeps the command search
    /// box; a document opened without it has the button.
    #[test]
    fn the_menu_button_goes_when_the_host_asks() {
        use egui_kittest::kittest::Queryable;
        let shown = |hide: bool| {
            let app = PdfCraftApp::new();
            app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { hide_menu_button: hide, ..Default::default() });
            app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
            let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
            h.run_steps(4);
            assert_eq!(h.state_mut().menu_button_hidden(), hide);
            (h.query_by_label("Menu").is_some(), h.query_by_label("Find tools and commands").is_some())
        };
        assert_eq!(shown(false), (true, true));
        assert_eq!(shown(true), (false, true));
    }

    /// `zoomControls: true` puts the zoom group in the top bar: its percentage follows the view,
    /// and a zoom picked from its list leaves fit mode. A bar too narrow for it leaves it out.
    #[test]
    fn the_zoom_controls_follow_the_view_and_give_way_in_a_narrow_bar() {
        use egui_kittest::kittest::Queryable;
        let open = |on: bool, width: f32| {
            let app = PdfCraftApp::new();
            app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { show_zoom_controls: on, ..Default::default() });
            app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(width, 800.0)).build_eframe(move |_| app);
            h.run_steps(4);
            h
        };
        // Off by default: no percentage in the bar.
        let mut h = open(false, 1600.0);
        h.state_mut().views[0].set_zoom(1.25);
        h.run_steps(3);
        assert!(h.query_by_label("125%").is_none());
        assert!(!h.state_mut().zoom_controls_shown());
        // On: the percentage follows zoom set any way, and a listed zoom ends fit mode.
        let mut h = open(true, 1600.0);
        assert!(h.state_mut().zoom_controls_shown());
        h.state_mut().views[0].set_zoom(1.25);
        h.run_steps(3);
        h.get_by_label("125%").click();
        h.run_steps(3);
        h.get_by_label("50%").click();
        h.run_steps(3);
        // [fit] works like the rail's button: from a page fit it goes to fit width.
        h.state_mut().views[0].fit = crate::canvas::Fit::Page;
        h.run_steps(3);
        h.query_all_by_label_contains("Fit to width").next().expect("fit button").click();
        h.run_steps(3);
        assert_eq!(h.state_mut().views[0].fit, crate::canvas::Fit::Width);
        h.state_mut().views[0].set_zoom(0.5);
        h.run_steps(3);
        let v = &h.state_mut().views[0];
        assert!((v.zoom - 0.5).abs() < 1e-3 && v.fit == crate::canvas::Fit::None, "zoom {} fit {:?}", v.zoom, v.fit);
        h.run_steps(3);
        assert!(h.query_by_label("50%").is_some());
        // A bar too narrow for the group keeps the search box and drops the group.
        let mut h = open(true, 700.0);
        h.state_mut().views[0].set_zoom(1.25);
        h.run_steps(3);
        assert!(h.query_by_label("125%").is_none() && h.query_by_label("Find tools and commands").is_some());
    }

    /// Waiting for a shared open that produced no shared document ends: its messages are dropped
    /// and the document that was open before is not touched.
    #[test]
    fn waiting_for_an_open_that_never_comes_ends() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let target = h.state().annot_target;
        assert!(target.is_some());
        h.state_mut().annot_open_waiting = true;
        // An open that adopts nothing new: the same document is still the newest shared one.
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("late")] });
        h.run_steps(2);
        assert!(inbox.lock().unwrap().is_empty());
        assert!(!h.state().annot_open_waiting);
        let (_, id) = h.state().active_ids().unwrap();
        assert!(h.state().session.get(id).unwrap().annot_position("late").is_none(), "dropped, not applied");
    }

    /// A message that changes nothing leaves a drag and an open edit alone; one that moves things
    /// makes them follow their annotation.
    #[test]
    fn a_patch_that_changes_nothing_keeps_the_drag_and_the_composer() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let (_, id) = h.state().active_ids().unwrap();
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("one")] });
        h.run_steps(2);
        let gesture = crate::comments::Gesture::Move { page: 0, index: 0, from: egui::Pos2::ZERO };
        let composer =
            crate::comments::Composer { page: 0, at: [0.0; 2], kind: crate::comments::ComposerKind::Edit(0), text: "typing".into(), focus: false };
        let view = h.state_mut().views.iter_mut().find(|v| v.id == id).unwrap();
        view.comments.gesture = Some(gesture.clone());
        view.comments.composer = Some(composer.clone());
        // The same list again: nothing to put in.
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("one")] });
        h.run_steps(2);
        let view = h.state().views.iter().find(|v| v.id == id).unwrap();
        assert_eq!(view.comments.gesture, Some(gesture));
        assert_eq!(view.comments.composer, Some(composer));
        // The annotation goes away: so do they.
        inbox.lock().unwrap().push(AnnotCommand::Apply { upserts: vec![], deletes: vec!["one".into()] });
        h.run_steps(2);
        let view = h.state().views.iter().find(|v| v.id == id).unwrap();
        assert!(view.comments.gesture.is_none() && view.comments.composer.is_none());
    }

    /// A host file behind a password keeps its rules: the prompt holds up the open, and the rules
    /// of the host must still be there when the password lets it in.
    #[test]
    fn a_password_protected_host_file_keeps_its_rules() {
        let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf())).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "pw",
            owner_password: "owner",
            permissions: -1,
            encrypt_metadata: true,
            seed: [4; 32],
        })
        .unwrap();
        let locked = pdfcraft_cos::write_full(&doc, &Default::default()).unwrap();
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), locked));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..50 {
            h.run_steps(2);
            if h.state().password_prompt.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(h.state().password_prompt.is_some());
        h.run_steps(3);
        h.state_mut().submit_password(Some("pw".into()));
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().active_ids().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (_, id) = h.state().active_ids().expect("the file opened");
        let d = h.state().session.get(id).unwrap();
        assert_eq!((d.ownership().actor.as_deref(), d.ownership().read_only, d.annot_sync()), (Some("alice"), true, true));
    }

    /// `pdf()` behind the user password "pw".
    fn locked_pdf() -> Vec<u8> {
        let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf())).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "pw",
            owner_password: "owner",
            permissions: -1,
            encrypt_metadata: true,
            seed: [4; 32],
        })
        .unwrap();
        pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
    }

    fn rules_of(h: &egui_kittest::Harness<'_, PdfCraftApp>, name: &str) -> (Option<String>, bool, bool) {
        let state = h.state();
        let d = state.views.iter().filter_map(|v| state.session.get(v.id)).find(|d| d.name == name).unwrap_or_else(|| {
            panic!("{name} is not open: {:?}", state.views.iter().filter_map(|v| state.session.get(v.id)).map(|d| d.name.clone()).collect::<Vec<_>>())
        });
        (d.ownership().actor.clone(), d.ownership().read_only, d.annot_sync())
    }

    /// The rules the answer to a password prompt makes the document with are the ones the file came
    /// with, not whatever the session holds by the time the password is in.
    #[test]
    fn a_password_prompt_carries_the_rules_of_its_file_whatever_the_session_holds_then() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), locked_pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..50 {
            h.run_steps(2);
            if h.state().password_prompt.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(h.state().password_prompt.is_some());
        h.state_mut().session.set_open_ownership(Default::default());
        h.state_mut().submit_password(Some("pw".into()));
        h.state_mut().session.set_open_ownership(pdfcraft_engine::Ownership { actor: Some("mallory".into()), ..Default::default() });
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().active_ids().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(rules_of(&h, "a.pdf"), (Some("alice".into()), true, true));
        assert_eq!(h.state().session.open_ownership().actor.as_deref(), Some("mallory"), "the rules in force are put back");
    }

    /// Files opened in one frame each get the rules sent with them, and one sent without gets the
    /// build's own, not the one before it's.
    #[test]
    fn files_opened_in_one_frame_each_get_their_own_rules() {
        for host_lock in [false, true] {
            let mut app = PdfCraftApp::new();
            app.host_lock = host_lock;
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            {
                let mut o = app.ownership_inbox.lock().unwrap();
                o.push(pdfcraft_engine::Ownership { read_only: true, ..share() });
                o.push(pdfcraft_engine::Ownership { actor: Some("bob".into()), ..Default::default() });
                let mut q = app.startup_inbox.lock().unwrap();
                for name in ["a.pdf", "b.pdf", "c.pdf"] {
                    q.push((name.into(), pdf()));
                }
            }
            let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
            h.run_steps(4);
            assert_eq!(rules_of(&h, "a.pdf"), (Some("alice".into()), true, true));
            assert_eq!(rules_of(&h, "b.pdf"), (Some("bob".into()), false, false));
            assert_eq!(rules_of(&h, "c.pdf"), (None, false, false), "host lock {host_lock}: no rules came with it");
            let c = h.state().views.iter().filter_map(|v| h.state().session.get(v.id)).find(|d| d.name == "c.pdf").unwrap();
            let want = if host_lock { crate::host_lock::viewer_ownership().scope } else { Default::default() };
            assert_eq!(c.ownership().scope, want);
        }
    }

    /// A file that asks for a password holds the ones after it back, rules and all, and its prompt
    /// is not dropped by the next file's open.
    #[test]
    fn a_file_behind_a_prompt_keeps_the_prompt_and_the_files_after_it_wait_with_their_rules() {
        let app = PdfCraftApp::new();
        {
            let mut o = app.ownership_inbox.lock().unwrap();
            o.push(pdfcraft_engine::Ownership { read_only: true, ..share() });
            o.push(pdfcraft_engine::Ownership { actor: Some("bob".into()), annot_sync: true, ..Default::default() });
            let mut q = app.startup_inbox.lock().unwrap();
            q.push(("locked.pdf".into(), locked_pdf()));
            q.push(("plain.pdf".into(), pdf()));
        }
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..50 {
            h.run_steps(2);
            if h.state().password_prompt.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        h.run_steps(3);
        assert_eq!(h.state().password_prompt.as_ref().map(|p| p.name.as_str()), Some("locked.pdf"));
        assert_eq!((h.state().startup_inbox.lock().unwrap().len(), h.state().ownership_inbox.lock().unwrap().len()), (1, 1), "the second file waits");
        assert!(h.state().views.is_empty());
        h.state_mut().submit_password(Some("pw".into()));
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().views.len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(rules_of(&h, "locked.pdf"), (Some("alice".into()), true, true));
        assert_eq!(rules_of(&h, "plain.pdf"), (Some("bob".into()), false, true));
        assert!(h.state().password_prompt.is_none());
    }

    type Heard = std::rc::Rc<std::cell::RefCell<Vec<(u64, Vec<String>)>>>;

    /// What the page hears: the messages with their numbers, in the order they went out.
    fn listen(app: &mut PdfCraftApp) -> Heard {
        let heard = Heard::default();
        let sink = heard.clone();
        app.host_annots = Some(Box::new(move |e| {
            if let AnnotEvent::Changed { seq, changes } = e {
                sink.borrow_mut().push((*seq, changes.upserts.iter().map(|u| u.annot_id.clone()).collect()));
            }
        }));
        heard
    }

    /// An annotation by the user on the document the page's messages belong to.
    fn add_square(app: &mut PdfCraftApp, x: f64) {
        let id = app.annot_target.unwrap();
        let shape = pdfcraft_engine::Shape::Rectangle { rect: [x, 20.0, x + 4.0, 24.0] };
        let style = pdfcraft_engine::Style::default_for(&shape);
        let new = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: "c".into(), author: "alice".into() };
        app.session.apply(id, pdfcraft_engine::Edit::AddAnnotation(new)).unwrap();
    }

    /// Seq rule 1: the first message of each document opened starts at 1 (never 0, never missing).
    #[test]
    fn the_first_message_of_each_opened_document_is_number_one() {
        let mut app = PdfCraftApp::new();
        let heard = listen(&mut app);
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        add_square(h.state_mut(), 10.0);
        h.run_steps(2);
        add_square(h.state_mut(), 30.0);
        h.run_steps(2);
        assert_eq!(heard.borrow().iter().map(|m| m.0).collect::<Vec<_>>(), [1, 2], "and one more for each message after it");
        // The next document starts over.
        heard.borrow_mut().clear();
        h.state().ownership_inbox.lock().unwrap().push(share());
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), pdf()));
        h.run_steps(4);
        add_square(h.state_mut(), 10.0);
        h.run_steps(2);
        assert_eq!(heard.borrow().iter().map(|m| m.0).collect::<Vec<_>>(), [1]);
    }

    /// Seq rule 2: every message has the next number, the pieces of a split change included.
    #[test]
    fn a_change_split_in_pieces_numbers_each_piece() {
        let mut app = PdfCraftApp::new();
        let heard = listen(&mut app);
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        for i in 0..(MAX_PER_MESSAGE + 5) {
            add_square(h.state_mut(), (i % 150) as f64);
        }
        h.run_steps(2);
        add_square(h.state_mut(), 5.0);
        h.run_steps(2);
        let heard = heard.borrow();
        assert_eq!(heard.iter().map(|m| m.0).collect::<Vec<_>>(), [1, 2, 3], "{:?}", heard.iter().map(|m| (m.0, m.1.len())).collect::<Vec<_>>());
        assert_eq!((heard[0].1.len(), heard[1].1.len(), heard[2].1.len()), (MAX_PER_MESSAGE, 5, 1));
    }

    /// Seq rule 3: a reset numbered N leaves alone what the messages after N carry, and treats what
    /// the earlier messages carried as the server has it (here: gone from the list).
    #[test]
    fn a_reset_leaves_the_annotations_of_messages_after_its_number_alone() {
        let mut app = PdfCraftApp::new();
        let heard = listen(&mut app);
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        add_square(h.state_mut(), 10.0);
        h.run_steps(2);
        add_square(h.state_mut(), 40.0);
        h.run_steps(2);
        let names: Vec<String> = heard.borrow().iter().map(|m| m.1[0].clone()).collect();
        assert_eq!(heard.borrow().iter().map(|m| m.0).collect::<Vec<_>>(), [1, 2]);
        // The page fetched an empty list after message 1: the second annotation is not in it yet.
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 1, items: vec![] });
        h.run_steps(2);
        let (_, id) = h.state().active_ids().unwrap();
        let d = h.state().session.get(id).unwrap();
        assert!(d.annot_position(&names[0]).is_none(), "the list is the truth for what it had seen");
        assert!(d.annot_position(&names[1]).is_some(), "message 2 came after the list was fetched");
    }
    /// A change from the page makes the pages it touched be drawn again: what is on screen was
    /// rendered before it.
    #[test]
    fn a_remote_change_makes_the_pages_be_drawn_again() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..40 {
            h.run_steps(2);
            let m = h.state().views.first().map(|v| v.raster_memory());
            if m.is_some_and(|m| m.page_count + m.tile_count + m.thumbnail_count > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(h.state().views[0].raster_memory().page_count + h.state().views[0].raster_memory().tile_count > 0, "the page was drawn");
        assert!(!h.state().views[0].page_is_stale(0));
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("one")] });
        // Stop before the next render replaces the old raster.
        h.step();
        assert!(h.state().views[0].page_is_stale(0), "the old raster waits for its replacement");
    }

    /// Only the pages the message touched are drawn again, not every page of a large document.
    #[test]
    fn a_remote_change_draws_only_its_own_pages_again() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(3)));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..80 {
            h.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let view = &h.state().views[0];
        assert!(view.has_raster(1), "page 1 was drawn");
        assert!([0, 1, 2].iter().all(|p| !view.page_is_stale(*p)));
        inbox.lock().unwrap().push(AnnotCommand::Apply { upserts: vec![square_on("one", 1)], deletes: vec![] });
        h.step();
        let view = &h.state().views[0];
        assert!(view.page_is_stale(1), "the page with the new annotation is drawn again");
        assert!(!view.page_is_stale(0) && !view.page_is_stale(2), "the other pages are left alone");
        // Taking it away draws the page it was on again.
        assert!(h.state().session.get(h.state().views[0].id).unwrap().annot_position("one").is_some(), "the annotation is there to be taken away");
        for _ in 0..80 {
            h.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        inbox.lock().unwrap().push(AnnotCommand::Apply { upserts: vec![], deletes: vec!["one".into()] });
        h.step();
        let view = &h.state().views[0];
        assert!(view.page_is_stale(1) && !view.page_is_stale(0) && !view.page_is_stale(2));
    }

    fn open_read_only(language: Option<&str>) -> (egui_kittest::Harness<'static, PdfCraftApp>, std::sync::Arc<std::sync::Mutex<Vec<AnnotCommand>>>) {
        let mut app = PdfCraftApp::new();
        if let Some(l) = language {
            app.set_option("language", l).unwrap();
        }
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        assert!(h.state().views.first().is_some_and(|v| h.state().session.get(v.id).is_some()), "the document is open");
        (h, inbox)
    }

    /// A user's click selects an annotation in a read-only (viewer) shared document, and the page hears
    /// `annots-selected`: the host's popup buttons hang on this.
    #[test]
    fn a_click_selects_an_annotation_of_a_read_only_shared_document_and_the_page_hears_it() {
        let heard: std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>> = Default::default();
        let sink = heard.clone();
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        app.host_annots = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        assert!(h.state().session.get(h.state().views[0].id).unwrap().ownership().read_only);
        let xfdf = r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><square page="0" name="big" rect="5,5,195,295" title="Kim" flags="print" interior-color="#FF0000"/></annots></xfdf>"##;
        let item = RemoteAnnot { annot_id: "big".into(), author_id: "u-kim".into(), xfdf: xfdf.into() };
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![item] });
        h.run_steps(4);
        let center = h.state().views[0].viewport_rect().center();
        h.hover_at(center);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(2);
        }
        h.run_steps(3);
        let heard = heard.borrow();
        assert!(heard.contains(&AnnotEvent::Selected(Some("big".into()))), "selected by the click in a read-only document: {heard:?}");
    }

    /// A shared document (`read_only` for a viewer) holding `squares` (name, author, rect) in that
    /// order, with what the page hears.
    #[allow(clippy::type_complexity)]
    fn open_with_squares(
        read_only: bool,
        squares: &[(&str, &str, &str)],
    ) -> (egui_kittest::Harness<'static, PdfCraftApp>, std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>>) {
        let (h, heard, _) = open_shared(read_only, pdf(), squares.iter().map(|(name, author, rect)| remote_square(name, author, rect)).collect());
        (h, heard)
    }

    /// A remote square annotation `name` by `author` at `rect`.
    fn remote_square(name: &str, author: &str, rect: &str) -> RemoteAnnot {
        RemoteAnnot {
            annot_id: name.into(),
            author_id: author.into(),
            xfdf: format!(
                r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><square page="0" name="{name}" rect="{rect}" title="Kim" flags="print" interior-color="#FF0000"/></annots></xfdf>"##
            ),
        }
    }

    /// `bytes` opened as a shared document (`read_only` for a viewer) holding `items`, with what the
    /// page hears and the host's inbox.
    #[allow(clippy::type_complexity)]
    fn open_shared(
        read_only: bool,
        bytes: Vec<u8>,
        items: Vec<RemoteAnnot>,
    ) -> (egui_kittest::Harness<'static, PdfCraftApp>, std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>>, AnnotInbox) {
        let heard: std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>> = Default::default();
        let sink = heard.clone();
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), bytes));
        app.host_annots = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items });
        h.run_steps(4);
        (h, heard, inbox)
    }

    fn press_release(h: &mut egui_kittest::Harness<'static, PdfCraftApp>, down: egui::Pos2, up: egui::Pos2) {
        h.hover_at(down);
        h.event(egui::Event::PointerButton { pos: down, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
        if up != down {
            for k in 1..=4 {
                h.hover_at(down + (up - down) * (k as f32 / 4.0));
                h.run_steps(1);
            }
        }
        h.event(egui::Event::PointerButton { pos: up, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(3);
    }

    /// The annotations selected and clicked that the page heard, in order (not the "nothing
    /// selected" told when the document opens).
    fn selections_and_clicks(heard: &[AnnotEvent]) -> Vec<AnnotEvent> {
        heard.iter().filter(|e| matches!(e, AnnotEvent::Selected(Some(_)) | AnnotEvent::Clicked(_))).cloned().collect()
    }

    /// `annot-clicked` comes on every click, the selected annotation's again too, while
    /// `annots-selected` still comes only when the selection changes; in a viewer's read-only document.
    #[test]
    fn every_click_on_an_annotation_is_told_even_when_it_is_already_selected() {
        let (mut h, heard) = open_with_squares(true, &[("big", "u-kim", "5,5,195,295")]);
        let center = h.state().views[0].viewport_rect().center();
        for _ in 0..3 {
            press_release(&mut h, center, center);
        }
        let big = || "big".to_string();
        assert_eq!(
            selections_and_clicks(&heard.borrow()),
            vec![AnnotEvent::Selected(Some(big())), AnnotEvent::Clicked(big()), AnnotEvent::Clicked(big()), AnnotEvent::Clicked(big())],
            "{:?}",
            heard.borrow()
        );
        assert_eq!(
            AnnotEvent::Clicked(big()).to_messages(),
            vec![("pdfcraft:annot-clicked", serde_json::json!({"annotId": "big", "source": "user"}))]
        );
    }

    /// A host message handled in the frame of the click, here one that takes the clicked annotation
    /// away so another one takes its place in `/Annots`, does not change which annotation is named.
    #[test]
    fn a_click_names_its_annotation_even_when_a_host_message_reorders_the_page_in_that_frame() {
        let (mut h, heard, inbox) = open_shared(true, pdf(), vec![remote_square("big", "u-kim", "5,5,195,295")]);
        let center = h.state().views[0].viewport_rect().center();
        h.hover_at(center);
        h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 1, items: vec![remote_square("other", "u-kim", "5,5,40,40")] });
        h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(3);
        let clicks: Vec<_> = heard.borrow().iter().filter(|e| matches!(e, AnnotEvent::Clicked(_))).cloned().collect();
        assert_eq!(clicks, vec![AnnotEvent::Clicked("big".into())], "{:?}", heard.borrow());
    }

    /// A plain click on text highlighting over a link follows the link: it selects nothing, so it is
    /// no annotation click either.
    #[test]
    fn a_click_on_highlighting_over_a_link_is_no_annotation_click() {
        let bytes = {
            let objs = [
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
                "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
                "<< /Type /Annot /Subtype /Link /Rect [5 5 195 295] /Border [0 0 0] /A << /S /URI /URI (https://example.com/) >> >>",
            ];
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
        };
        let highlight = RemoteAnnot {
            annot_id: "hl".into(),
            author_id: "u-kim".into(),
            xfdf: r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><highlight page="0" name="hl" rect="20,20,180,280" coords="20,280,180,280,20,20,180,20" title="Kim" flags="print" color="#FFFF00"/></annots></xfdf>"##.into(),
        };
        let (mut h, heard, _) = open_shared(true, bytes, vec![highlight]);
        assert!(
            h.state().session.get(h.state().views[0].id).unwrap().info.annotations.iter().any(|a| a.subtype == "Highlight"),
            "the highlight is there"
        );
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        assert!(h.state().pending_link.is_some(), "the click followed the link");
        assert!(!heard.borrow().iter().any(|e| matches!(e, AnnotEvent::Clicked(_) | AnnotEvent::Selected(Some(_)))), "{:?}", heard.borrow());
    }

    /// Where annotations overlap, the click names the one it selects: the one drawn on top.
    #[test]
    fn a_click_where_annotations_overlap_names_the_one_on_top() {
        let (mut h, heard) = open_with_squares(true, &[("under", "u-kim", "5,5,195,295"), ("over", "u-kim", "50,50,150,250")]);
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        assert_eq!(selections_and_clicks(&heard.borrow()), vec![AnnotEvent::Selected(Some("over".into())), AnnotEvent::Clicked("over".into())]);
    }

    /// With `pointer-coords` on, a click on an annotation is told as `annot-clicked` first and then
    /// as `page-clicked`, in the same frame.
    #[test]
    fn a_click_on_an_annotation_is_told_before_the_page_click() {
        use crate::host_view::ViewEvent;
        let told: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let (annots, view) = (told.clone(), told.clone());
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        app.host_annots = Some(Box::new(move |e| {
            if let AnnotEvent::Clicked(name) = e {
                annots.borrow_mut().push(format!("annot-clicked {name}"));
            }
        }));
        app.host_view = Some(Box::new(move |e| {
            if let ViewEvent::PageClicked { at } = e {
                view.borrow_mut().push(format!("page-clicked {}", at.page));
            }
        }));
        app.pointer_coords.enabled = true;
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![remote_square("big", "u-kim", "5,5,195,295")] });
        h.run_steps(4);
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        assert_eq!(*told.borrow(), vec!["annot-clicked big".to_string(), "page-clicked 0".to_string()]);
    }

    /// Moving an annotation by dragging it is no click; the program selecting one is none either.
    #[test]
    fn a_drag_or_the_programs_choice_is_no_click() {
        let (mut h, heard) = open_with_squares(false, &[("mine", "alice", "50,50,150,250")]);
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center + egui::vec2(40.0, 30.0));
        let heard_now = heard.borrow().clone();
        assert!(
            heard_now.iter().any(|e| matches!(e, AnnotEvent::Changed { changes, .. } if changes.upserts.iter().any(|u| u.annot_id == "mine"))),
            "the drag moved it: {heard_now:?}"
        );
        assert!(!heard_now.iter().any(|e| matches!(e, AnnotEvent::Clicked(_))), "{heard_now:?}");
        let doc = h.state().views[0].id;
        h.state_mut().select_annot(doc, "mine", false);
        h.run_steps(3);
        assert!(!heard.borrow().iter().any(|e| matches!(e, AnnotEvent::Clicked(_))), "{:?}", heard.borrow());
    }

    /// Five pages, a note near the bottom of page 3 and one near the top of page 1, selected in a read-only document.
    fn open_for_select() -> (egui_kittest::Harness<'static, PdfCraftApp>, std::sync::Arc<std::sync::Mutex<Vec<AnnotCommand>>>) {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(5)));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let item = |name: &str, page: usize, rect: &str| RemoteAnnot {
            annot_id: name.into(),
            author_id: "u-kim".into(),
            xfdf: format!(
                r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><square page="{page}" name="{name}" rect="{rect}" title="Kim" flags="print"/></annots></xfdf>"##
            ),
        };
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![item("top", 0, "20,230,80,280"), item("low", 2, "60,20,140,50"), item("low2", 2, "60,200,140,230"), item("p3top", 2, "20,250,80,290")] });
        h.run_steps(4);
        (h, inbox)
    }

    fn scroll_y(h: &egui_kittest::Harness<'static, PdfCraftApp>) -> f32 {
        h.state().views[0].last_scroll.y
    }

    /// `annots-select` brings the annotation into view the way `goto(rect)` does (centred), leaves a shown one
    /// where it is, does not undo a `goto(rect)` just before it, and does not scroll at all with `scroll: false`.
    #[test]
    fn select_scrolls_to_the_annotation_only_when_it_is_not_shown() {
        let goto = |h: &egui_kittest::Harness<'static, PdfCraftApp>, page: usize, rect: Option<[f64; 4]>| {
            h.state().view_inbox.lock().unwrap().push(crate::host_view::ViewCommand::Goto { id: "g".into(), page, rect, seq: crate::host_view::Seq::next() });
        };
        // What goto(rect) alone does to the annotation on page 3 (view: 60,252 80x30 from the top).
        let (mut h, _) = open_for_select();
        goto(&h, 2, Some([60.0, 250.0, 80.0, 30.0]));
        h.run_steps(6);
        let centred = scroll_y(&h);
        assert!(centred > 100.0, "goto scrolled down: {centred}");

        // Select alone, from the top: the same place, not the page's top.
        let (mut h, inbox) = open_for_select();
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: crate::host_view::Seq::next() });
        h.run_steps(6);
        let y = scroll_y(&h);
        assert!((y - centred).abs() < 6.0, "select centres the annotation like goto: {y} vs {centred}");
        assert_eq!(h.state().views[0].comments.selected.map(|(p, _)| p), Some(2));

        // Selected again while it is wholly shown: nothing moves, and the page does not change.
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "top".into(), scroll: false, seq: crate::host_view::Seq::next() });
        h.run_steps(4);
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: crate::host_view::Seq::next() });
        h.run_steps(6);
        assert!((scroll_y(&h) - y).abs() < 0.5, "already shown: the view stays");

        // goto(rect) then select, one tick apart and in the same tick: the centring stays.
        for same_tick in [false, true] {
            let (mut h, inbox) = open_for_select();
            goto(&h, 2, Some([60.0, 250.0, 80.0, 30.0]));
            if !same_tick {
                h.run_steps(6);
            }
            inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: crate::host_view::Seq::next() });
            h.run_steps(8);
            assert!((scroll_y(&h) - centred).abs() < 6.0, "same_tick={same_tick}: {} vs {centred}", scroll_y(&h));
        }

        // `scroll: false` selects and leaves the view.
        let (mut h, inbox) = open_for_select();
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: false, seq: crate::host_view::Seq::next() });
        h.run_steps(6);
        assert_eq!(scroll_y(&h), 0.0);
        assert_eq!(h.state().views[0].comments.selected.map(|(p, _)| p), Some(2));
    }

    /// Whichever of `goto` and `annots-select` was sent last decides where the view ends, in one tick or across ticks
    /// (the two reach the page through different queues, and the tick takes the `goto` first).
    #[test]
    fn the_later_of_goto_and_select_decides_the_view() {
        use crate::host_view::{Seq, ViewCommand};
        let goto_top = |h: &egui_kittest::Harness<'static, PdfCraftApp>| {
            h.state().view_inbox.lock().unwrap().push(ViewCommand::Goto { id: "g".into(), page: 0, rect: None, seq: Seq::next() });
        };
        let select_low = |inbox: &std::sync::Arc<std::sync::Mutex<Vec<AnnotCommand>>>| {
            inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: Seq::next() });
        };
        let (mut h, inbox) = open_for_select();
        select_low(&inbox);
        h.run_steps(6);
        let low = scroll_y(&h);
        assert!(low > 100.0);
        // Where `goto` to the first page alone leaves the view.
        let (mut h, _) = open_for_select();
        goto_top(&h);
        h.run_steps(6);
        let top = scroll_y(&h);
        // Steps between the two: none (one tick), one (the select's reveal is still waiting), and many.
        for gap in [0usize, 1, 6] {
            // select, then goto to the top: the top wins.
            let (mut h, inbox) = open_for_select();
            select_low(&inbox);
            if gap > 0 {
                h.run_steps(gap);
            }
            goto_top(&h);
            h.run_steps(8);
            assert!((scroll_y(&h) - top).abs() < 1.0, "select then goto, gap={gap}: {}", scroll_y(&h));
            // goto to the top, then select: the annotation wins.
            let (mut h, inbox) = open_for_select();
            goto_top(&h);
            if gap > 0 {
                h.run_steps(gap);
            }
            select_low(&inbox);
            h.run_steps(8);
            assert!((scroll_y(&h) - low).abs() < 6.0, "goto then select, gap={gap}: {} vs {low}", scroll_y(&h));
        }
    }

    /// An annotation that is already wholly shown is selected without moving the view, the page being read, or the
    /// view history: no second `page-changed`.
    #[test]
    fn selecting_a_shown_annotation_leaves_the_page_and_history_alone() {
        let (mut h, inbox) = open_for_select();
        // The window's middle at the foot of page 2: page 3's top is in the lower half, page 2 is the one being read.
        h.state().view_inbox.lock().unwrap().push(crate::host_view::ViewCommand::Goto {
            id: "g".into(),
            page: 1,
            rect: Some([60.0, 270.0, 80.0, 30.0]),
            seq: Default::default(),
        });
        h.run_steps(8);
        assert_eq!(h.state().views[0].current, 1, "page 2 is the one being read");
        let (y, current, back, forward) = {
            let v = &h.state().views[0];
            (v.last_scroll.y, v.current, v.back.clone(), v.forward.clone())
        };
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "p3top".into(), scroll: true, seq: Default::default() });
        h.run_steps(8);
        let v = &h.state().views[0];
        assert_eq!(v.comments.selected.map(|(p, _)| p), Some(2), "selected");
        assert!((v.last_scroll.y - y).abs() < 0.5, "the view stays: {} vs {y}", v.last_scroll.y);
        assert_eq!((v.current, &v.back, &v.forward), (current, &back, &forward), "page and history untouched");
    }

    /// A `goto(rect)` to a place other than the selected annotation's, sent after the select, wins: the view ends where
    /// `goto` alone puts it, in the same tick and in the next.
    #[test]
    fn a_later_goto_rect_elsewhere_beats_the_select() {
        use crate::host_view::{Seq, ViewCommand};
        // low2 is at view y 70..100 of page 3; low at 250..280. Distinct places on the same page.
        let goto_low2 = |h: &egui_kittest::Harness<'static, PdfCraftApp>| {
            h.state().view_inbox.lock().unwrap().push(ViewCommand::Goto { id: "g".into(), page: 2, rect: Some([60.0, 70.0, 80.0, 30.0]), seq: Seq::next() });
        };
        let (mut h, _) = open_for_select();
        goto_low2(&h);
        h.run_steps(8);
        let alone = scroll_y(&h);
        let (mut h, inbox) = open_for_select();
        inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: Seq::next() });
        h.run_steps(8);
        assert!((scroll_y(&h) - alone).abs() > 20.0, "the two places differ ({} vs {alone})", scroll_y(&h));
        for same_tick in [true, false] {
            let (mut h, inbox) = open_for_select();
            inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: "low".into(), scroll: true, seq: Seq::next() });
            if !same_tick {
                h.run_steps(8);
            }
            goto_low2(&h);
            h.run_steps(10);
            assert!((scroll_y(&h) - alone).abs() < 6.0, "same_tick={same_tick}: {} vs {alone}", scroll_y(&h));
        }
    }

    /// The selection goes by `/NM`, never by position: with two annotations on a page, the one named is the one selected.
    #[test]
    fn select_picks_the_annotation_by_its_name_among_several_on_a_page() {
        let (mut h, inbox) = open_for_select();
        for name in ["low2", "low", "low2"] {
            inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: name.into(), scroll: true, seq: Default::default() });
            h.run_steps(4);
            let (page, index) = h.state().views[0].comments.selected.unwrap();
            assert_eq!(h.state().annot_name(h.state().views[0].id, page, index).as_deref(), Some(name));
        }
    }

    #[test]
    fn select_reads_the_scroll_option_strictly() {
        let parse = |v: serde_json::Value| AnnotCommand::from_json("select", &v);
        assert_eq!(parse(json!({"annotId": "a", "scroll": false})).unwrap(), AnnotCommand::Select { annot_id: "a".into(), scroll: false, seq: Default::default() });
        assert_eq!(parse(json!({"annotId": "a", "scroll": true})).unwrap(), AnnotCommand::Select { annot_id: "a".into(), scroll: true, seq: Default::default() });
        assert_eq!(parse(json!({"annotId": "a", "scroll": null})).unwrap(), AnnotCommand::Select { annot_id: "a".into(), scroll: true, seq: Default::default() });
        for bad in [json!("no"), json!(0), json!(1), json!([]), json!({})] {
            assert!(parse(json!({"annotId": "a", "scroll": bad})).is_err());
        }
    }

    fn popup_actions(list: &[(&str, &str, &str)]) -> crate::StampCommand {
        let actions = list.iter().map(|(id, label, icon)| crate::PopupAction { id: (*id).into(), label: (*label).into(), icon: (*icon).into(), close_on_click: false }).collect();
        crate::StampCommand::AnnotationPopupActions { actions }
    }

    /// The host's buttons: shown next to the selected annotation of a read-only shared document, a click reports the
    /// action, the annotation and its place on the page as shown; a new list replaces an open bar at once; a sign box
    /// and an unselected annotation have no bar.
    #[test]
    fn the_hosts_buttons_hang_on_a_selected_annotation_and_report_their_click() {
        use egui_kittest::kittest::Queryable;
        let heard: std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>> = Default::default();
        let sink = heard.clone();
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        app.host_annots = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        let (inbox, stamps) = (app.annot_inbox.clone(), app.stamp_inbox.clone());
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let item = |name: &str, tag: &str, extra: &str| RemoteAnnot {
            annot_id: name.into(),
            author_id: "u-kim".into(),
            xfdf: format!(
                r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><{tag} page="0" name="{name}" rect="20,40,120,140" title="Kim" flags="print">{extra}</{tag}></annots></xfdf>"##
            ),
        };
        let sign_box = r#"<trn-custom-data bytes="{&quot;ppmSignRole&quot;:&quot;reviewer&quot;}"/><contents>sign</contents><defaultappearance>0 0 0 rg /Helvetica 12 Tf</defaultappearance>"#;
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![item("note", "square", ""), item("box", "freetext", sign_box)] });
        stamps.lock().unwrap().push(popup_actions(&[("open-sheet", "Open comments", "message-square"), ("locate", "Locate", "compass")]));
        h.run_steps(4);
        assert!(h.query_by_label("Open comments").is_none(), "nothing selected: no bar");

        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "note".into() });
        h.run_steps(4);
        assert!(h.query_by_label("Open comments").is_some() && h.query_by_label("Locate").is_some(), "the bar of the selected annotation");

        // Another list replaces the open bar at once, without selecting again.
        stamps.lock().unwrap().push(popup_actions(&[("go", "Go there", "navigation")]));
        h.run_steps(3);
        assert!(h.query_by_label("Open comments").is_none() && h.query_by_label("Go there").is_some(), "the new list shows in the open bar");

        h.get_by_label("Go there").click();
        h.run_steps(3);
        let click = heard.borrow().iter().find_map(|e| match e {
            AnnotEvent::PopupAction { id, annot_id, page, rect, .. } => Some((id.clone(), annot_id.clone(), *page, *rect)),
            _ => None,
        });
        let (id, annot_id, page, rect) = click.expect("the click is reported");
        assert_eq!((id.as_str(), annot_id.as_str(), page), ("go", "note", 0));
        // The page as shown is 200 x 300 points: the square at user y 40..140 is 160..260 from the top.
        for (got, want) in rect.iter().zip([20.0, 160.0, 100.0, 100.0]) {
            assert!((got - want).abs() < 0.5, "{rect:?}");
        }
        let json = AnnotEvent::PopupAction { id, annot_id, subject: None, page, rect }.to_messages();
        assert!(json[0].1.get("subject").is_none());
        assert_eq!(json[0].0, "pdfcraft:annotation-popup-action");
        assert_eq!(json[0].1["rect"]["width"], 100.0);

        // A sign box has no bar.
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "box".into() });
        h.run_steps(4);
        assert!(h.query_by_label("Go there").is_none(), "no bar on a sign box");

        // Taking the list away takes the bar away.
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "note".into() });
        h.run_steps(3);
        assert!(h.query_by_label("Go there").is_some());
        stamps.lock().unwrap().push(crate::StampCommand::AnnotationPopupActions { actions: Vec::new() });
        h.run_steps(3);
        assert!(h.query_by_label("Go there").is_none());
    }

    /// `closeOnClick` deselects after the click is told (action first, then the selection going); without it the
    /// selection stays. The event carries the annotation's subject: its `/Subj`, else the XFDF tag name.
    #[test]
    fn close_on_click_deselects_after_the_action_and_the_event_has_the_subject() {
        let heard: std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>> = Default::default();
        let sink = heard.clone();
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        app.host_annots = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let item = |name: &str, tag: &str, subject: &str| RemoteAnnot {
            annot_id: name.into(),
            author_id: "u-kim".into(),
            xfdf: format!(
                r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><{tag} page="0" name="{name}" rect="20,40,120,140" title="Kim" flags="print"{subject}/></annots></xfdf>"##
            ),
        };
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![item("named", "square", r#" subject="Rectangle""#), item("bare", "circle", "")] });
        h.run_steps(3);
        let click = |h: &mut egui_kittest::Harness<'_, PdfCraftApp>, name: &str, close: bool| {
            inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: name.into() });
            h.run_steps(3);
            h.state_mut().views[0].host_popup_click = Some(crate::host_popup::PopupClick { id: "go".into(), name: name.into(), close });
            h.run_steps(4);
        };
        click(&mut h, "named", false);
        assert!(h.state().views[0].comments.selected.is_some(), "without closeOnClick the annotation stays selected");
        heard.borrow_mut().clear();
        click(&mut h, "bare", true);
        assert!(h.state().views[0].comments.selected.is_none(), "closeOnClick deselects");
        let heard = heard.borrow();
        let at = |f: &dyn Fn(&AnnotEvent) -> bool| heard.iter().position(f);
        let action = at(&|e| matches!(e, AnnotEvent::PopupAction { annot_id, .. } if annot_id == "bare")).expect("the action is told");
        let gone = at(&|e| matches!(e, AnnotEvent::Selected(None))).expect("the deselection is told");
        assert!(action < gone, "action first, then the selection going: {heard:?}");
        let subjects: Vec<_> = heard.iter().filter_map(|e| if let AnnotEvent::PopupAction { subject, .. } = e { subject.clone() } else { None }).collect();
        assert_eq!(subjects, ["circle"], "no /Subj: the XFDF tag name, as the upserts' subtype has it");
    }

    #[test]
    fn close_on_click_keeps_a_selection_that_moved_to_another_annotation() {
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let item = |name: &str, tag: &str| RemoteAnnot {
            annot_id: name.into(),
            author_id: "u-kim".into(),
            xfdf: format!(
                r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><{tag} page="0" name="{name}" rect="20,40,120,140" title="Kim" flags="print"/></annots></xfdf>"##
            ),
        };
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![item("a", "square"), item("b", "circle")] });
        h.run_steps(3);
        // The click was on "a", but "b" is the selected one by the time it is handled.
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "b".into() });
        h.run_steps(3);
        let selected = h.state().views[0].comments.selected;
        assert!(selected.is_some());
        h.state_mut().views[0].host_popup_click = Some(crate::host_popup::PopupClick { id: "go".into(), name: "a".into(), close: true });
        h.run_steps(4);
        assert_eq!(h.state().views[0].comments.selected, selected, "the selection is not b's to close");
    }

    #[test]
    fn the_event_has_the_subject_only_when_there_is_one_and_closeonclick_is_read_strictly() {
        let with = AnnotEvent::PopupAction { id: "a".into(), annot_id: "n".into(), subject: Some("Rectangle".into()), page: 0, rect: [0.0; 4] }.to_messages();
        assert_eq!(with[0].1["subject"], "Rectangle");
        let list = |v: serde_json::Value| crate::host_popup::parse_actions(Some(&v));
        let on = list(serde_json::json!([{"id": "a", "label": "A", "icon": "compass", "closeOnClick": true}])).unwrap();
        assert!(on[0].close_on_click);
        assert!(list(serde_json::json!([{"id": "a", "label": "A", "icon": "compass", "closeOnClick": "yes"}])).is_err());
    }

    /// A reply is part of its comment: it has no bar of its own.
    #[test]
    fn a_reply_has_no_bar_but_its_comment_has() {
        use egui_kittest::kittest::Queryable;
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let (inbox, stamps) = (app.annot_inbox.clone(), app.stamp_inbox.clone());
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let reply = RemoteAnnot {
            annot_id: "re".into(),
            author_id: "u-kim".into(),
            xfdf: r##"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><annots><text page="0" name="re" rect="20,40,40,60" title="Kim" inreplyto="parent" replyType="R"><contents>re</contents></text></annots></xfdf>"##.into(),
        };
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("parent"), reply] });
        stamps.lock().unwrap().push(popup_actions(&[("go", "Go there", "navigation")]));
        h.run_steps(4);
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "re".into() });
        h.run_steps(4);
        assert!(h.query_by_label("Go there").is_none(), "no bar on a reply");
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: "parent".into() });
        h.run_steps(4);
        assert!(h.query_by_label("Go there").is_some(), "the bar on its comment (a document that can be edited too)");
    }

    /// A placed signature stamp is a comment of its own: it has the bar (a sign box and a reply do not).
    #[test]
    fn a_signature_stamp_has_the_bar() {
        use egui_kittest::kittest::Queryable;
        let app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(share());
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        let (inbox, stamps) = (app.annot_inbox.clone(), app.stamp_inbox.clone());
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255u8; 16]).unwrap();
        drop(w);
        let (_, id) = h.state().active_ids().unwrap();
        let file = pdfcraft_engine::MarkFile { name: "sig.png".into(), bytes: png.into(), page: 0 };
        h.state_mut()
            .session
            .apply(
                id,
                pdfcraft_engine::Edit::AddCustomStamp {
                    page: 0,
                    rect: [20.0, 40.0, 120.0, 90.0],
                    name: "Signature".into(),
                    file,
                    author: "alice".into(),
                    extra: Some(("PpmStamp".into(), "meta-1".into())),
                },
            )
            .unwrap();
        h.run_steps(3);
        let name = h.state().session.get(id).unwrap().annot_name_at(0, 0).expect("the stamp is named");
        stamps.lock().unwrap().push(popup_actions(&[("go", "Go there", "navigation")]));
        inbox.lock().unwrap().push(AnnotCommand::Select { scroll: true, seq: Default::default(), annot_id: name });
        h.run_steps(4);
        assert!(h.query_by_label("Go there").is_some(), "the bar on a signature stamp");
    }

    /// A click waits for the next tick; a server change in between must not make it speak of another annotation.
    #[test]
    fn a_click_is_not_reported_for_another_annotation_after_the_list_changes() {
        let heard: std::rc::Rc<std::cell::RefCell<Vec<AnnotEvent>>> = Default::default();
        let sink = heard.clone();
        let mut app = PdfCraftApp::new();
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..share() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf()));
        app.host_annots = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        let inbox = app.annot_inbox.clone();
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        for _ in 0..20 {
            h.run_steps(2);
        }
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("first"), square("second")] });
        h.run_steps(3);
        // The click on "first" is recorded, then the server deletes "first" before the tick that reports it.
        h.state_mut().views[0].host_popup_click = Some(crate::host_popup::PopupClick { id: "go".into(), name: "first".into(), close: false });
        inbox.lock().unwrap().push(AnnotCommand::Apply { upserts: vec![], deletes: vec!["first".into()] });
        h.run_steps(3);
        let spoken: Vec<String> = heard.borrow().iter().filter_map(|e| if let AnnotEvent::PopupAction { annot_id, .. } = e { Some(annot_id.clone()) } else { None }).collect();
        assert!(spoken.is_empty(), "a click on a deleted annotation is dropped, not told for the one that took its place: {spoken:?}");

        // On an annotation that is still there, the click is told with where it is now.
        h.state_mut().views[0].host_popup_click = Some(crate::host_popup::PopupClick { id: "go".into(), name: "second".into(), close: false });
        h.run_steps(3);
        let spoken: Vec<String> = heard.borrow().iter().filter_map(|e| if let AnnotEvent::PopupAction { annot_id, .. } = e { Some(annot_id.clone()) } else { None }).collect();
        assert_eq!(spoken, ["second"]);
    }

    /// A read-only (viewer-only) shared document shows other people's annotations as they come.
    #[test]
    fn a_read_only_shared_document_takes_the_remote_annotations() {
        let (mut h, inbox) = open_read_only(None);
        let doc = h.state().views[0].id;
        assert!(h.state().session.get(doc).unwrap().ownership().read_only);
        inbox.lock().unwrap().push(AnnotCommand::Reset { seq: 0, items: vec![square("one")] });
        h.step();
        assert!(h.state().session.get(doc).unwrap().annot_position("one").is_some(), "reset");
        inbox.lock().unwrap().push(AnnotCommand::Apply { upserts: vec![square("two")], deletes: vec!["one".into()] });
        h.step();
        let d = h.state().session.get(doc).unwrap();
        assert!(d.annot_position("two").is_some() && d.annot_position("one").is_none(), "apply");
    }

    /// Undo and redo refused by the sharing rules say so in the UI language.
    #[test]
    fn a_refused_undo_is_said_in_the_ui_language() {
        let (mut h, _) = open_read_only(Some("ko"));
        h.state_mut().undo();
        assert_eq!(h.state().toast.as_ref().map(|t| t.0.as_str()), Some("문서가 읽기 전용입니다"));
        h.state_mut().toast = None;
        h.state_mut().redo();
        assert_eq!(h.state().toast.as_ref().map(|t| t.0.as_str()), Some("문서가 읽기 전용입니다"));
    }

    /// The annotations refused to the user that the page heard.
    fn denials(heard: &[AnnotEvent]) -> Vec<AnnotEvent> {
        heard.iter().filter(|e| matches!(e, AnnotEvent::Denied { .. })).cloned().collect()
    }

    fn changed(heard: &[AnnotEvent]) -> bool {
        heard.iter().any(|e| matches!(e, AnnotEvent::Changed { .. }))
    }

    fn toast_text(h: &egui_kittest::Harness<'static, PdfCraftApp>) -> String {
        h.state().toast.as_ref().map(|t| t.0.clone()).unwrap_or_default()
    }

    /// #184: Delete on someone else's comment is refused as before, but now said (as a page rotation
    /// refused for the same reason is) and told to the page once; the comment stays selected.
    #[test]
    fn deleting_someone_elses_comment_is_said_and_told_once() {
        let (mut h, heard) = open_with_squares(false, &[("theirs", "u-kim", "5,5,195,295")]);
        h.state_mut().set_option("language", "ko").unwrap();
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        let doc = h.state().views[0].id;
        assert!(h.state().views[0].comments.selected.is_some(), "the click selected it");
        heard.borrow_mut().clear();
        h.key_press(egui::Key::Delete);
        h.run_steps(3);
        assert_eq!(toast_text(&h), "주석 삭제 실패: 다른 사람의 주석입니다");
        assert_eq!(h.state().session.get(doc).unwrap().info.annotations.len(), 1, "the comment stays");
        assert!(h.state().views[0].comments.selected.is_some(), "and stays selected");
        let heard_now = heard.borrow().clone();
        assert!(!changed(&heard_now), "nothing changed: {heard_now:?}");
        assert_eq!(
            denials(&heard_now),
            vec![AnnotEvent::Denied { annot_id: "theirs".into(), action: DENY_DELETE, reason: DENY_NOT_OWNER }],
            "{heard_now:?}"
        );
    }

    /// Holding Delete on someone else's comment repeats the key, but the refusal is told once: the
    /// comment stays selected, so each repeat would be another notice and another message.
    #[test]
    fn holding_delete_on_someone_elses_comment_is_told_once() {
        let (mut h, heard) = open_with_squares(false, &[("theirs", "u-kim", "5,5,195,295")]);
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        assert!(h.state().views[0].comments.selected.is_some(), "the click selected it");
        heard.borrow_mut().clear();
        let key =
            |pressed, repeat| egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE };
        h.event(key(true, false));
        h.run_steps(2);
        for _ in 0..3 {
            h.event(key(true, true));
            h.run_steps(2);
        }
        h.event(key(false, false));
        h.run_steps(2);
        assert_eq!(denials(&heard.borrow()).len(), 1, "{:?}", heard.borrow());
        // A new press is a new attempt.
        h.event(key(true, false));
        h.run_steps(2);
        h.event(key(false, false));
        h.run_steps(2);
        assert_eq!(denials(&heard.borrow()).len(), 2);
    }

    /// Moving someone else's comment by dragging it is refused once, at the drop: one notice, one
    /// message, not one per frame of the drag.
    #[test]
    fn dragging_someone_elses_comment_is_said_and_told_once() {
        let (mut h, heard) = open_with_squares(false, &[("theirs", "u-kim", "50,50,150,250")]);
        h.state_mut().set_option("language", "ko").unwrap();
        let center = h.state().views[0].viewport_rect().center();
        heard.borrow_mut().clear();
        press_release(&mut h, center, center + egui::vec2(40.0, 30.0));
        h.run_steps(3);
        assert_eq!(toast_text(&h), "주석 이동 실패: 다른 사람의 주석입니다");
        let heard_now = heard.borrow().clone();
        assert!(!changed(&heard_now), "nothing changed: {heard_now:?}");
        assert_eq!(
            denials(&heard_now),
            vec![AnnotEvent::Denied { annot_id: "theirs".into(), action: DENY_EDIT, reason: DENY_NOT_OWNER }],
            "{heard_now:?}"
        );
    }

    /// The user's own comment is deleted with the key as before: it goes out, and nothing is refused.
    #[test]
    fn deleting_ones_own_comment_still_goes_out() {
        let (mut h, heard) = open_with_squares(false, &[("mine", "alice", "5,5,195,295")]);
        let center = h.state().views[0].viewport_rect().center();
        press_release(&mut h, center, center);
        heard.borrow_mut().clear();
        h.key_press(egui::Key::Delete);
        h.run_steps(3);
        let heard_now = heard.borrow().clone();
        assert!(
            heard_now.iter().any(|e| matches!(e, AnnotEvent::Changed { changes, .. } if changes.deletes == vec!["mine".to_string()])),
            "{heard_now:?}"
        );
        assert!(denials(&heard_now).is_empty(), "{heard_now:?}");
    }

    #[test]
    fn a_denial_becomes_a_message() {
        let e = AnnotEvent::Denied { annot_id: "a".into(), action: DENY_DELETE, reason: DENY_FOREIGN_REPLIES };
        assert_eq!(e.to_messages(), vec![("pdfcraft:annot-denied", json!({"annotId": "a", "action": "delete", "reason": "foreign-replies"}))]);
    }
}
