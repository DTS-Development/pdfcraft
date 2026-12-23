//! Simultaneous editing on the host bridge (`pdfcraft:open` `sync`): the messages between the page and the host, in
//! order, drive a [`SyncClient`] over the open document's sync registers (see the engine's `sync_keys`).
//!
//! From the host (kept in order in [`SyncInbox`], handled once the host's document is open): `collab-sync-state`
//! `{ rev, reset, floor?, meta? }`, `collab-apply` `{ changes: [{ rev, baseRev, own?, seq?, data: { v, ops } }], floor? }`,
//! `collab-reject` `{ seq, region, reason }`, `collab-ids` `{ from, count, error?, code? }`, `collab-rewrite-result`
//! `{ ok, rev? , reason? }`, `collab-blob` `{ hash, b64 }`, `collab-blob-missing` `{ hash }`, and an `open` marker the web
//! layer adds for each `pdfcraft:open` (`{ type: "open", sync }`). To the host: `collab-changed`, `collab-id-lease`,
//! `collab-resync`, `collab-meta`, `collab-rewrite` (with the bytes), `collab-blob-out`, `collab-need-blob`.
//!
//! A reset (`collab-sync-state` with `reset: true`) comes before the host opens the room's saved copy again: the
//! unconfirmed edits are taken from the old document then, and laid on the new one once its `open` marker comes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use craft_collab_ot::client::{Entry, SyncClient};
use pdfcraft_engine::{DocId, Session, SyncHold, SyncOp};
use serde_json::{Value, json};

use crate::PdfCraftApp;

/// The host's sync messages, pushed by the web layer in the order they came.
pub type SyncInbox = Arc<Mutex<VecDeque<Value>>>;

/// Hands one message to the host; `bytes` go with a `collab-rewrite` (as its `bytes`).
pub type HostSyncFn = Box<dyn Fn(&Value, Option<&Arc<Vec<u8>>>) -> Result<(), String>>;

/// Ids asked for per lease, and when to ask again.
const LEASE: u64 = 4096;
const LEASE_LOW: u64 = 1024;
/// Below this many ids, with a lease on its way, no edit is taken (a new page or line could find none).
const LEASE_STARVED: u64 = 256;
/// Wait before asking again after a temporary refusal.
const LEASE_RETRY_SECS: f64 = 3.0;
/// Asks again this many times when a grant starts at or below the document's largest id.
const LOW_GRANT_RETRIES: u8 = 2;
/// How long a blob asked for (`collab-need-blob`) is waited for before the page catches up with the server instead.
const BLOB_WAIT_SECS: f64 = 30.0;

/// The room's copy for a save: its bytes, the revision they hold and their meta.
pub(crate) type Snapshot = (Arc<Vec<u8>>, u64, Value);

/// What the host said about the saved revision the document is opened again at.
struct Reset {
    rev: u64,
    floor: Option<u64>,
    meta: Option<String>,
}

/// The document as the server has confirmed it: the same file, opened again beside the one shown, taking every
/// change in the server's order (this side's once confirmed) and nothing else. The room's saved copy is made from it,
/// so a save never waits for this side's edits to be confirmed.
struct Mirror {
    session: Session,
    id: DocId,
    /// Changes waiting to go in, in order, and when the first of them came (seconds). Putting a change in reads the
    /// whole file, so they go in together on a frame with nothing else to do, before a save, or after
    /// [`MIRROR_WAIT_SECS`].
    queue: Vec<Vec<SyncOp>>,
    since: f64,
}

/// Longest a change waits before it goes in the confirmed copy, when no frame is free.
const MIRROR_WAIT_SECS: f64 = 2.0;

#[derive(Default)]
pub(crate) struct HostSync {
    /// `None` until the sync state comes, or when it could not be kept (see [`PdfCraftApp::sync_snapshot`]).
    mirror: Option<Mirror>,
    /// The revision a bundle was last refused as stale at: a second refusal there resyncs.
    stale_at: Option<u64>,
    /// The rewrite waiting or on its way is an undo or redo (of a step the others cannot be told as steps).
    rewrite_history: bool,
    /// An undo (`true`) or redo that rewrites the whole document, asked for while this side had unconfirmed edits: it
    /// is done once they are confirmed, unless that takes past the deadline (seconds). Every edit waits meanwhile.
    history_wanted: Option<(bool, f64)>,
    /// The open document takes part in simultaneous editing.
    on: bool,
    /// The document the sync state belongs to.
    doc: Option<DocId>,
    client: Option<SyncClient<SyncOp>>,
    /// `collab-sync-state` has come for this document: its changes may go out.
    ready: bool,
    /// A reset came: it waits for the host's reload (`open` marker).
    reset_pending: Option<Reset>,
    /// The pages fell out of step and `collab-resync` went out: nothing is applied or sent until the reset.
    resyncing: bool,
    /// Simultaneous editing stopped for this document ([`PdfCraftApp::sync_failed`]): it is no longer waited for.
    stopped: bool,
    lease_out: bool,
    /// The server refused more ids for good: why.
    lease_denied: Option<String>,
    lease_retry_at: Option<f64>,
    lease_retried: bool,
    low_grants: u8,
    /// The document was rewritten here (why): it goes out as the room's new saved copy once nothing is unconfirmed.
    rewrite_wanted: Option<String>,
    /// `collab-rewrite` went out: the answer is awaited.
    rewriting: bool,
    /// Blobs asked for (`collab-need-blob`) and not here yet, with when.
    asked: BTreeMap<String, f64>,
    /// The blobs of this side's unconfirmed edits: put in again after a reset.
    own_blobs: BTreeMap<String, Arc<Vec<u8>>>,
    /// The engine notices already shown, by document ([`PdfCraftApp::sync_tell_notices`]).
    told: std::collections::HashSet<(DocId, &'static str)>,
}

/// How long an undo or redo waits for this side's edits to be confirmed.
const HISTORY_WAIT_SECS: f64 = 10.0;

fn now_secs() -> f64 {
    crate::control::now_secs()
}

/// The interface text of an engine notice ([`pdfcraft_engine::Session::sync_take_notices`]): the engine writes them in
/// Korean and the notice is known by that text; it is shown in the interface language. One not known here yet comes
/// as the engine wrote it. [`pdfcraft_engine::UNDO_NOTHING`] comes another way, from
/// [`pdfcraft_engine::Session::sync_take_empty_step`] after an undo (`history_step`).
pub(crate) fn notice_text(n: &str) -> &str {
    match n {
        pdfcraft_engine::UNDO_DROPPED => "Some older undo steps were removed while editing together.",
        pdfcraft_engine::UNDO_NOTHING => "Not undone: someone else has already changed that edit.",
        other => other,
    }
}

impl PdfCraftApp {
    /// The document taking part in simultaneous editing, if any.
    pub(crate) fn sync_doc(&self) -> Option<DocId> {
        self.sync.on.then_some(self.sync.doc).flatten()
    }

    /// Once a frame: handle the host's sync messages, then send what is due.
    pub(crate) fn host_sync_tick(&mut self) {
        if self.host_sync.is_none() {
            return;
        }
        // Messages after an open belong to the document it brings: wait until it is in.
        if self.host_open_pending() || self.open_in_flight() || self.password_prompt.is_some() {
            return;
        }
        self.take_unordered();
        let mut busy = false;
        // The guard is dropped inside the closure: the inbox is not locked while a message is handled.
        while let Some(m) = self.sync_inbox.lock().ok().and_then(|mut q| q.pop_front()) {
            busy = true;
            if !self.handle_sync(&m) {
                // It waits (for ids or a page's content): back to the front, in order.
                if let Ok(mut q) = self.sync_inbox.lock() {
                    q.push_front(m);
                }
                break;
            }
        }
        self.sync_tell_notices();
        self.flush_sync();
        self.sync_mirror_idle(busy);
    }

    /// What the engine has to tell after the messages handled (whatever path put the changes in: received, laid
    /// again after a reset): each notice once a document, as editing the same page together would bring it back
    /// with nearly every message.
    fn sync_tell_notices(&mut self) {
        let Some(doc) = self.sync_doc() else { return };
        for n in self.session.sync_take_notices(doc) {
            if self.sync.told.insert((doc, n)) {
                self.notify_tr(notice_text(n));
            }
        }
    }

    /// Ids and blobs are not ordered with the changes: handle the ones that came before the next open now, so a change
    /// waiting for them does not hold them up.
    fn take_unordered(&mut self) {
        let unordered = |m: &Value| {
            matches!(m.get("type").and_then(Value::as_str), Some("pdfcraft:collab-ids" | "pdfcraft:collab-blob" | "pdfcraft:collab-blob-missing"))
        };
        let taken: Vec<Value> = match self.sync_inbox.lock() {
            Ok(mut q) => {
                let end = q.iter().position(|m| m.get("type").and_then(Value::as_str) == Some("open")).unwrap_or(q.len());
                let mut out = Vec::new();
                let mut i = 0;
                let mut end = end;
                while i < end {
                    if unordered(&q[i]) {
                        out.extend(q.remove(i));
                        end -= 1;
                    } else {
                        i += 1;
                    }
                }
                out
            }
            Err(_) => Vec::new(),
        };
        for m in taken {
            self.handle_sync(&m);
        }
    }

    fn post_sync(&self, m: &Value, bytes: Option<&Arc<Vec<u8>>>) {
        if let Some(send) = self.host_sync.as_ref()
            && let Err(e) = send(m, bytes)
        {
            log::error!("sync message could not be sent: {e}");
        }
    }

    /// Handle one message; `false`: it cannot be handled yet (leave it in the inbox).
    fn handle_sync(&mut self, m: &Value) -> bool {
        let num = |k: &str| m.get(k).and_then(Value::as_u64);
        let on = self.sync.on;
        match m.get("type").and_then(Value::as_str) {
            Some("open") => self.sync_opened(m.get("sync").and_then(Value::as_bool) == Some(true)),
            Some("pdfcraft:collab-sync-state") if on => {
                let Some(rev) = num("rev") else { return true };
                let is_reset = m.get("reset").and_then(Value::as_bool) == Some(true);
                if self.sync.resyncing && !is_reset {
                    return true;
                }
                let meta = m.get("meta").filter(|v| v.is_object()).map(Value::to_string);
                let r = Reset { rev, floor: num("floor"), meta };
                if is_reset {
                    // The host opens the room's copy next: keep what this side did, to lay it on the new document.
                    self.sync_take_local();
                    self.sync.resyncing = false;
                    self.sync.ready = false;
                    self.sync.reset_pending = Some(r);
                } else if self.sync.client.is_none() {
                    self.sync_start(r);
                } else if let Some(c) = self.sync.client.as_mut() {
                    // Joined again (the connection came back): the server's floor is the one to go by.
                    if let Some(f) = r.floor {
                        c.welcome_floor(f);
                    }
                    self.sync.ready = true;
                }
            }
            Some("pdfcraft:collab-apply") if on => {
                if self.sync.resyncing || self.sync.rewriting || self.sync.reset_pending.is_some() || !self.sync.ready {
                    return true;
                }
                return self.sync_apply_changes(m);
            }
            Some("pdfcraft:collab-reject") if on => {
                let reason = m.get("reason").and_then(Value::as_str).unwrap_or("unknown");
                if reason == "stale" {
                    self.sync_on_stale(num("seq"));
                } else {
                    // A refused change will never be confirmed: catch up with the server again.
                    self.sync_resync(&format!("the server refused a change ({reason})"));
                }
            }
            Some("pdfcraft:collab-ids") if on => self.sync_ids(m),
            Some("pdfcraft:collab-rewrite-result") if on && self.sync.rewriting => {
                if m.get("ok").and_then(Value::as_bool) == Some(true) {
                    // The reset and the reload follow.
                    return true;
                }
                self.sync.rewriting = false;
                self.sync.rewrite_wanted = None;
                let reason = m.get("reason").and_then(Value::as_str).unwrap_or("unknown");
                // This side's copy is the rewritten one: open the room's again. Its notice goes first, so the user is
                // left with why their change was cancelled.
                self.sync_resync(&format!("the rewrite was refused ({reason})"));
                if self.sync.rewrite_history {
                    // The room's copy comes back without the undo or redo: the step is not taken.
                    self.notify_fmt("Can't undo or redo this right now: {why}", &[("why", reason)]);
                } else if reason == "stale-rewrite" {
                    self.notify_tr("Someone else changed the whole document first: your change to the whole document was cancelled.");
                } else {
                    self.notify_fmt("The change to the whole document was not taken: {why}.", &[("why", reason)]);
                }
            }
            Some("pdfcraft:collab-blob") if on => {
                let (Some(hash), Some(b64)) = (m.get("hash").and_then(Value::as_str), m.get("b64").and_then(Value::as_str)) else { return true };
                self.sync.asked.remove(hash);
                let put = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string()).and_then(|bytes| {
                    let doc = self.sync_doc().ok_or("no document")?;
                    self.session.sync_blob_put(doc, hash, bytes).map_err(|e| e.to_string())
                });
                if let Err(e) = put {
                    self.sync_resync(&format!("a page's content from the server does not read: {e}"));
                }
            }
            Some("pdfcraft:collab-blob-missing") if on => {
                let hash = m.get("hash").and_then(Value::as_str).unwrap_or_default().to_string();
                self.sync.asked.remove(&hash);
                self.sync_resync(&format!("the server does not have a page's content ({hash})"));
            }
            _ => {}
        }
        true
    }

    /// A `pdfcraft:open` was handled: the shown document is the new one.
    fn sync_opened(&mut self, sync: bool) {
        let active = self.active_ids().map(|(_, id)| id);
        let s = &mut self.sync;
        s.ready = false;
        s.lease_out = false;
        s.lease_denied = None;
        s.lease_retry_at = None;
        s.lease_retried = false;
        s.low_grants = 0;
        s.rewriting = false;
        s.rewrite_wanted = None;
        s.resyncing = false;
        s.stopped = false;
        s.asked.clear();
        s.stale_at = None;
        s.mirror = None;
        let waiting = s.history_wanted.take().is_some();
        let reload = s.reset_pending.is_some();
        s.on = sync || reload;
        s.doc = if s.on { active } else { None };
        if !self.sync.on || !reload {
            // A new document (not the room's copy opened again) starts afresh with its sync state.
            self.sync.client = None;
            self.sync.own_blobs.clear();
        }
        if waiting {
            // The document was opened again: the step waited for is not there to take.
            self.sync_history_cancelled();
        }
        if let Some(r) = self.sync.reset_pending.take() {
            self.sync_start(r);
        }
        // Nothing is edited before the sync state comes (see `sync_set_hold`).
        if let Some(doc) = self.sync_doc() {
            self.sync_set_hold(doc);
        }
    }

    /// Start (or, after a reset, start again) on the open document at saved revision `r.rev`.
    fn sync_start(&mut self, r: Reset) {
        let Some(doc) = self.sync.doc.filter(|d| self.session.get(*d).is_some()) else {
            return self.sync_failed("the document did not open");
        };
        if let Err(e) = self.session.sync_keys_open(doc, r.meta.as_deref()) {
            return self.sync_failed(&e.to_string());
        }
        let dropped = match self.sync.client.as_mut() {
            Some(c) => c.reset(r.rev),
            None => {
                self.sync.client = Some(SyncClient::new(r.rev, 0));
                Vec::new()
            }
        };
        if let (Some(f), Some(c)) = (r.floor, self.sync.client.as_mut()) {
            c.welcome_floor(f);
        }
        self.sync.ready = true;
        self.sync.stale_at = None;
        self.sync.mirror = self.sync_mirror_open(doc, r.meta.as_deref());
        self.sync_ask_lease();
        if !dropped.is_empty() {
            // The content of pages this side made goes in again before its edits do.
            for hash in pdfcraft_engine::blob_refs(&dropped) {
                if let Some(bytes) = self.sync.own_blobs.get(&hash) {
                    let _ = self.session.sync_blob_put(doc, &hash, bytes.clone());
                }
            }
            self.sync.own_blobs.clear();
            if let Err(e) = self.session.sync_reapply(doc, &dropped) {
                log::warn!("sync reset: unconfirmed edits could not all be kept: {e}");
                self.notify_tr("Some of your changes the server had not confirmed could not be kept.");
            }
            self.sync_doc_changed(doc);
        }
    }

    /// Open the confirmed copy (see [`Mirror`]) from the file the shown document was just opened with, before any of
    /// this side's edits are laid on it.
    fn sync_mirror_open(&self, doc: DocId, meta: Option<&str>) -> Option<Mirror> {
        let d = self.session.get(doc)?;
        let mut session = Session::new();
        // The same rules as the shown document's (with annotSync the room holds no annotations there either).
        session.set_open_ownership(d.ownership().clone());
        let made = session.open(&d.name, None, d.bytes.clone(), d.password.as_deref()).map_err(|e| e.to_string()).and_then(|id| {
            session.sync_keys_open(id, meta).map_err(|e| e.to_string())?;
            session.sync_mirror(id);
            Ok(id)
        });
        match made {
            Ok(id) => Some(Mirror { session, id, queue: Vec::new(), since: 0.0 }),
            Err(e) => {
                log::warn!("sync: the confirmed copy could not be opened: {e}");
                None
            }
        }
    }

    /// Queue a change the server ordered for the confirmed copy (see [`Mirror::queue`]), with the page content it
    /// needs.
    fn sync_mirror_queue(&mut self, doc: DocId, ops: &[SyncOp]) {
        let Some(m) = self.sync.mirror.as_mut() else { return };
        if ops.is_empty() {
            return;
        }
        for hash in m.session.sync_missing_blobs(m.id, ops) {
            if let Some(bytes) = self.session.sync_blob(doc, &hash) {
                let _ = m.session.sync_blob_put(m.id, &hash, bytes.clone());
            }
        }
        if m.queue.is_empty() {
            m.since = now_secs();
        }
        m.queue.push(ops.to_vec());
    }

    /// Put the queued changes in the confirmed copy. A copy that cannot take them is dropped (saves then wait for
    /// nothing to be unconfirmed) until the next reset opens a new one.
    fn sync_mirror_drain(&mut self) {
        let Some(m) = self.sync.mirror.as_mut() else { return };
        if m.queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut m.queue);
        if let Err(e) = m.session.sync_mirror_apply(m.id, &queue) {
            log::warn!("sync: the confirmed copy fell out of step: {e}");
            self.sync.mirror = None;
        }
    }

    /// Once a frame: the queued changes go in when nothing else is going on (no change came this frame and no button
    /// is held), or once the first has waited [`MIRROR_WAIT_SECS`]; otherwise look again shortly.
    fn sync_mirror_idle(&mut self, busy: bool) {
        let Some(m) = self.sync.mirror.as_ref() else { return };
        if m.queue.is_empty() {
            return;
        }
        let held = self.ctx.as_ref().is_some_and(|c| c.input(|i| i.pointer.any_down()));
        if (!busy && !held) || now_secs() - m.since >= MIRROR_WAIT_SECS {
            self.sync_mirror_drain();
        } else if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Hand this side's edits since the last look to the client.
    fn sync_take_local(&mut self) {
        let (Some(doc), Some(_)) = (self.sync_doc(), self.sync.client.as_ref()) else { return };
        let ops = self.session.take_sync_ops(doc);
        if let Some(c) = self.sync.client.as_mut()
            && !ops.is_empty()
        {
            c.local_edit(ops);
        }
    }

    /// Too few ids to take edits with, while more are on their way.
    fn sync_starved(&self) -> bool {
        self.sync_doc().is_some_and(|doc| self.session.sync_ids_left(doc) < LEASE_STARVED) && self.sync.lease_out
    }

    fn sync_apply_changes(&mut self, m: &Value) -> bool {
        let Some(doc) = self.sync_doc() else { return true };
        let Some(changes) = m.get("changes").and_then(Value::as_array) else { return true };
        let mut entries = Vec::new();
        for c in changes {
            let rev = c.get("rev").and_then(Value::as_u64);
            let ops = c.pointer("/data/ops").cloned().and_then(|v| serde_json::from_value::<Vec<SyncOp>>(v).ok());
            let (Some(rev), Some(ops)) = (rev, ops) else {
                self.sync_resync("a change from the host could not be read");
                return true;
            };
            let base = c.get("baseRev").and_then(Value::as_u64).unwrap_or(0);
            entries.push(Entry { rev, base, own: c.get("own").and_then(Value::as_bool) == Some(true), ops });
        }
        // Taking this side's edits needs ids; a page's content must be here before its change goes in.
        if self.sync_starved() {
            return false;
        }
        let missing: BTreeSet<String> = entries.iter().flat_map(|e| self.session.sync_missing_blobs(doc, &e.ops)).collect();
        if !missing.is_empty() {
            for hash in missing {
                if !self.sync.asked.contains_key(&hash) {
                    self.sync.asked.insert(hash.clone(), now_secs());
                    self.post_sync(&json!({ "type": "pdfcraft:collab-need-blob", "hash": hash }), None);
                }
            }
            return false;
        }
        self.sync_take_local();
        // The client takes the entries one by one (each is transformed over the ones before); what they change here
        // goes in together, in as few passes as one at a time would give (the page is read again once per pass).
        let mut locals: Vec<Vec<SyncOp>> = Vec::new();
        let mut refused = None;
        for e in &entries {
            let Some(client) = self.sync.client.as_mut() else { return true };
            let got = match client.receive(e) {
                Ok(got) => got,
                Err(err) => {
                    refused = Some(err.to_string());
                    break;
                }
            };
            if !got.old {
                self.sync_mirror_queue(doc, &got.confirmed);
            }
            if !got.local.is_empty() {
                locals.push(got.local);
            }
        }
        let mut changed = false;
        if !locals.is_empty() {
            match self.session.sync_apply_many(doc, &locals) {
                Ok(n) => changed = n > 0,
                Err(err) => {
                    changed = true;
                    refused.get_or_insert(err.to_string());
                }
            }
        }
        if let Some(why) = refused {
            self.sync_resync(&why);
        }
        if let (Some(f), Some(c)) = (m.get("floor").and_then(Value::as_u64), self.sync.client.as_mut()) {
            c.set_floor(f);
        }
        if changed {
            self.sync_doc_changed(doc);
        }
        true
    }

    /// The document changed outside the edit pipeline: its view reads it again.
    fn sync_doc_changed(&mut self, doc: DocId) {
        if let Some(d) = self.session.get(doc)
            && let Some(view) = self.views.iter_mut().find(|v| v.id == doc)
        {
            view.document_changed(&d.info);
        }
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }

    /// My bundle was refused as `stale` (based on a revision too far back for the server): it goes out again from the
    /// revision the page has now. Refused again at the same revision, the page catches up with the server instead. A
    /// refusal naming a bundle no longer in flight is ignored.
    fn sync_on_stale(&mut self, seq: Option<u64>) {
        let Some(c) = self.sync.client.as_mut() else { return };
        let Some(out) = c.resend().map(|b| b.seq) else { return };
        if seq.is_some_and(|s| s != out) {
            return;
        }
        let at = c.rev();
        if self.sync.stale_at == Some(at) {
            self.sync.stale_at = None;
            return self.sync_resync("the server refused a change as stale twice at the same revision");
        }
        self.sync.stale_at = Some(at);
        c.requeue();
    }

    fn sync_ids(&mut self, m: &Value) {
        let num = |k: &str| m.get(k).and_then(Value::as_u64);
        self.sync.lease_out = false;
        let count = num("count").unwrap_or(0);
        let Some(doc) = self.sync_doc() else { return };
        if count == 0 {
            let code = m.get("code").and_then(Value::as_str).unwrap_or("unknown");
            let why = match code {
                "exhausted" => tl!("the document has no more ids to give out").to_string(),
                "user-cap" => tl!("you have used up your share of ids in this document").to_string(),
                "view-role" => tl!("this page is view-only").to_string(),
                "min-from" => tl!("the document's ids are too far ahead for the server to give out more").to_string(),
                _ => m.get("error").and_then(Value::as_str).unwrap_or("the server gave no ids").to_string(),
            };
            if matches!(code, "rate" | "store") && !self.sync.lease_retried {
                self.sync.lease_retried = true;
                self.sync.lease_retry_at = Some(now_secs() + LEASE_RETRY_SECS);
            } else if !matches!(code, "rate" | "store") {
                self.sync.lease_denied = Some(why);
            }
            return;
        }
        let Some(from) = num("from") else { return };
        // A grant at or below an id the document has could collide with it: asked for again (twice at most).
        if from <= self.session.sync_max_id(doc) {
            self.sync.low_grants += 1;
            if self.sync.low_grants <= LOW_GRANT_RETRIES {
                self.sync_ask_lease();
            } else {
                self.sync.lease_denied = Some(tl!("the server gave ids that the document already uses").to_string());
            }
            return;
        }
        self.sync.low_grants = 0;
        self.sync.lease_denied = None;
        self.sync.lease_retried = false;
        self.sync.lease_retry_at = None;
        self.session.sync_add_ids(doc, from, count);
    }

    fn sync_ask_lease(&mut self) {
        let Some(doc) = self.sync_doc() else { return };
        let min_from = self.session.sync_max_id(doc).min(u64::from(u32::MAX) - 1);
        self.sync.lease_out = true;
        self.post_sync(&json!({ "type": "pdfcraft:collab-id-lease", "n": LEASE, "minFrom": min_from }), None);
    }

    /// The pages fell out of step: ask the host to open the room's saved copy again and wait for its reset. The
    /// unconfirmed edits are kept (taken at the reset).
    fn sync_resync(&mut self, why: &str) {
        if self.sync.resyncing {
            return;
        }
        log::warn!("simultaneous editing out of step: {why}");
        self.sync.resyncing = true;
        self.sync.ready = false;
        let reason: String = why.chars().take(200).collect();
        self.post_sync(&json!({ "type": "pdfcraft:collab-resync", "reason": reason }), None);
        self.notify_tr("Simultaneous editing is catching up with the server.");
    }

    /// The document can no longer be kept in step: stop, and tell the user.
    fn sync_failed(&mut self, why: &str) {
        log::error!("simultaneous editing stopped: {why}");
        self.sync.client = None;
        self.sync.ready = false;
        self.sync.stopped = true;
        self.notify_fmt("Simultaneous editing stopped: {why}. Reopen the document.", &[("why", why)]);
    }

    /// The bytes of the room's saved copy, the revision they hold and their meta, for a save the host asked for
    /// (`request-bytes` `save`): made from the confirmed copy, so this side's unconfirmed edits stay out and the save
    /// never waits for them. The annotations the host's database keeps stay out too. `None` when the document does not
    /// take part.
    pub(crate) fn sync_snapshot(&mut self, doc: DocId) -> Option<Result<Snapshot, String>> {
        if self.sync_doc() != Some(doc) {
            return None;
        }
        let rev = self.sync.client.as_ref().map(SyncClient::rev);
        // The copy holds every confirmed change first.
        self.sync_mirror_drain();
        let names = self.session.sync_shared_names(doc);
        let made = match (self.sync.mirror.as_mut(), rev) {
            (Some(m), Some(rev)) => {
                let meta = m.session.sync_meta(m.id).and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
                m.session.sync_save_bytes_without(m.id, &names).map(|bytes| (bytes, rev, meta)).map_err(|e| e.to_string())
            }
            // No confirmed copy (it could not be kept): the shown document is one only with nothing unconfirmed.
            _ => {
                if !self.sync_starved() {
                    self.sync_take_local();
                }
                let pending = self.sync.client.as_ref().is_none_or(SyncClient::has_pending);
                if pending || !self.sync.ready || self.sync.rewriting || self.sync.rewrite_wanted.is_some() || self.sync_starved() {
                    return Some(Err("unconfirmed".into()));
                }
                let meta = self.sync_meta_value(doc);
                self.session.sync_save_bytes(doc).map(|bytes| (bytes, rev.unwrap_or(0), meta)).map_err(|e| e.to_string())
            }
        };
        Some(made.map(|(bytes, rev, meta)| {
            self.post_sync(&json!({ "type": "pdfcraft:collab-meta", "meta": meta }), None);
            (bytes, rev, meta)
        }))
    }

    /// The meta stored beside the room's saved copy: always an object (the host refuses a copy without one).
    fn sync_meta_value(&mut self, doc: DocId) -> Value {
        self.session.sync_meta(doc).and_then(|m| serde_json::from_str::<Value>(&m).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    /// Send what is due: an id lease, this side's edits, a rewrite; and hold back the edits that cannot go now.
    fn flush_sync(&mut self) {
        let Some(doc) = self.sync_doc() else { return };
        if self.sync.client.is_none() || !self.sync.ready || self.sync.resyncing {
            self.sync_set_hold(doc);
            return;
        }
        // A blob that does not come (the answer was lost): the changes waiting for it never go in, so the page
        // catches up with the server instead.
        if let Some(first) = self.sync.asked.values().copied().reduce(f64::min) {
            if now_secs() - first >= BLOB_WAIT_SECS {
                self.sync.asked.clear();
                self.sync_resync("a page's content asked for from the server did not come");
                self.sync_set_hold(doc);
                return;
            }
            if let Some(ctx) = &self.ctx {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        let retry_due = self.sync.lease_retry_at.is_some_and(|t| now_secs() >= t);
        if retry_due {
            self.sync.lease_retry_at = None;
        }
        let low = self.session.sync_ids_left(doc) < LEASE_LOW;
        if !self.sync.lease_out && self.sync.lease_denied.is_none() && self.sync.lease_retry_at.is_none() && (retry_due || (low && !self.sync.lease_retried)) {
            self.sync_ask_lease();
        }
        if !self.sync_starved() && !self.sync.rewriting {
            self.sync_take_local();
        }
        if let Some(why) = self.session.sync_take_gap(doc) {
            self.sync_resync(&why);
            self.sync_set_hold(doc);
            return;
        }
        // An undo or redo waiting for this side's edits to be confirmed: done now, or given up at the deadline.
        if let Some((undo, deadline)) = self.sync.history_wanted {
            let pending = self.sync.client.as_ref().is_some_and(SyncClient::has_pending);
            if !pending && !self.sync.rewriting && self.sync.rewrite_wanted.is_none() {
                self.sync.history_wanted = None;
                self.session.sync_hold(doc, SyncHold::Nothing);
                self.history_step(undo);
            } else if now_secs() >= deadline {
                self.sync.history_wanted = None;
                self.sync_history_cancelled();
            } else if let Some(ctx) = &self.ctx {
                // Look again at the deadline even when nothing comes in.
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        if let Some(why) = self.session.sync_take_rewrite(doc) {
            self.sync.rewrite_history = why.ends_with(pdfcraft_engine::HISTORY_REWRITE);
            self.sync.rewrite_wanted = Some(why);
        }
        // A page's content before the change that names it.
        for (hash, bytes) in self.session.take_sync_blobs(doc) {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
            self.post_sync(&json!({ "type": "pdfcraft:collab-blob-out", "hash": hash, "b64": b64 }), None);
            self.sync.own_blobs.insert(hash, bytes);
        }
        let Some(c) = self.sync.client.as_mut() else { return };
        if let Some(b) = c.next_send() {
            let blobs = pdfcraft_engine::blob_refs(&b.ops);
            let m = json!({
                "type": "pdfcraft:collab-changed",
                "seq": b.seq,
                "region": "doc",
                "kind": "ops",
                "data": { "v": 1, "ops": b.ops, "blobs": blobs },
                "baseRev": b.base,
            });
            self.post_sync(&m, None);
        }
        let pending = self.sync.client.as_ref().is_some_and(SyncClient::has_pending);
        if !pending {
            self.sync.own_blobs.clear();
        }
        // The rewrite goes out once everything before it is confirmed: the copy then holds nothing unconfirmed.
        if self.sync.rewrite_wanted.is_some() && !self.sync.rewriting && !pending {
            let rev = self.sync.client.as_ref().map_or(0, SyncClient::rev);
            let meta = self.sync_meta_value(doc);
            match self.session.sync_save_bytes(doc) {
                Ok(bytes) => {
                    self.sync.rewriting = true;
                    self.post_sync(&json!({ "type": "pdfcraft:collab-rewrite", "rev": rev, "meta": meta }), Some(&bytes));
                    self.notify_tr("Changing the whole document for everyone…");
                }
                Err(e) => {
                    self.sync.rewrite_wanted = None;
                    self.notify_fmt("The change to the whole document was not taken: {why}.", &[("why", &e.to_string())]);
                    self.sync_resync(&format!("the rewritten document could not be saved: {e}"));
                }
            }
        }
        self.sync_set_hold(doc);
    }

    /// An undo or redo of a step that rewrites the whole document, refused while this side has unconfirmed edits: it
    /// waits (every edit with it) until they are confirmed, which takes one trip to the server. `false` when the
    /// refusal is not that one.
    pub(crate) fn sync_defer_history(&mut self, undo: bool, refusal: &str) -> bool {
        let Some(doc) = self.sync_doc() else { return false };
        let held = matches!(self.session.sync_hold_now(doc), SyncHold::Rewrites(h) if h == refusal);
        if !held || self.sync.history_wanted.is_some() {
            return false;
        }
        self.sync.history_wanted = Some((undo, now_secs() + HISTORY_WAIT_SECS));
        self.sync_set_hold(doc);
        self.notify_tr("wait until the others have your last changes");
        true
    }

    fn sync_history_cancelled(&mut self) {
        self.notify_fmt("Can't undo or redo this right now: {why}", &[("why", tl!("wait until the others have your last changes"))]);
    }

    /// Hold back what cannot go now: every edit while a rewrite is on its way or no ids can be had, else rewrites
    /// while something is unconfirmed (a rewrite would carry it into the room's copy before the server took it).
    ///
    /// Every edit is held too where it could not be told later: before the first sync state (tracking starts from the
    /// document as it is then), from a rewrite until the room's copy is opened again (the engine tells nothing as steps
    /// meanwhile, even when the rewrite was refused), and from a reset until its copy is open (what was done is taken
    /// to lay on it when the reset comes).
    fn sync_set_hold(&mut self, doc: DocId) {
        let s = &self.sync;
        let pending = s.client.as_ref().is_some_and(SyncClient::has_pending);
        let hold = if s.rewrite_wanted.is_some() || s.rewriting || s.history_wanted.is_some() || self.session.sync_rewriting(doc) {
            SyncHold::Everything(tl!("the whole document is being changed for everyone").to_string())
        } else if (s.client.is_none() && !s.stopped) || s.reset_pending.is_some() {
            SyncHold::Everything(tl!("Simultaneous editing is catching up with the server.").to_string())
        } else if let Some(why) = s.lease_denied.clone().filter(|_| self.session.sync_ids_left(doc) == 0) {
            SyncHold::Everything(why)
        } else if pending || s.resyncing || !s.ready {
            SyncHold::Rewrites(tl!("wait until the others have your last changes").to_string())
        } else {
            SyncHold::Nothing
        };
        self.session.sync_hold(doc, hold);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use pdfcraft_engine::{Edit, Ownership};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// `n` blank pages.
    fn pdf(n: usize) -> Vec<u8> {
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objects = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" "))];
        objects.extend((0..n).map(|_| "<< /Type /Page /Parent 2 0 R >>".to_string()));
        objects.push("<< /Title (p) >>".to_string());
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
        let info = objects.len();
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info {info} 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    /// One page that draws a picture of its own.
    fn picture_pdf() -> Vec<u8> {
        let content = "q 40 0 0 30 20 20 cm /Im1 Do Q";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 12 >>\nstream\nAAAAAAzzzzzz\nendstream".to_string(),
            "<< /Title (p) >>".to_string(),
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
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    /// One page of `lines` lines of text.
    fn text_pdf(lines: usize) -> Vec<u8> {
        let content: String = (0..lines).map(|i| format!("BT /F1 8 Tf 10 {} Td (line {i}) Tj ET\n", 790 - i * 16)).collect();
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 800] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Title (p) >>".to_string(),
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
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    type Sent = Rc<RefCell<Vec<(Value, Option<Arc<Vec<u8>>>)>>>;

    struct Page {
        h: Harness<'static, PdfCraftApp>,
        sent: Sent,
    }

    impl Page {
        fn new() -> Self {
            let sent: Sent = Rc::default();
            let sink = sent.clone();
            let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
                let mut app = PdfCraftApp::new();
                let sink = sink.clone();
                app.host_sync = Some(Box::new(move |m, bytes| {
                    sink.borrow_mut().push((m.clone(), bytes.cloned()));
                    Ok(())
                }));
                // A host-lock build shows nothing and opens nothing until a host takes saves.
                app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
                app
            });
            h.run_steps(2);
            Page { h, sent }
        }

        /// The host opens `bytes` (as the bridge does: the rules, the file, the marker).
        fn open(&mut self, bytes: Vec<u8>, own: Ownership, sync: bool) {
            let app = self.h.state();
            app.ownership_inbox.lock().unwrap().push(Ownership { replace: true, ..own });
            app.startup_inbox.lock().unwrap().push(("p.pdf".into(), bytes));
            app.sync_inbox.lock().unwrap().push_back(json!({ "type": "open", "sync": sync }));
            for _ in 0..50 {
                self.h.step();
                if self.h.state().startup_inbox.lock().unwrap().is_empty() && !self.h.state().open_in_flight() && self.h.state().active_ids().is_some() {
                    break;
                }
            }
            self.h.run_steps(2);
        }

        fn send(&mut self, m: Value) {
            self.h.state().sync_inbox.lock().unwrap().push_back(m);
            self.h.run_steps(2);
        }

        /// The messages of `kind` sent since the last look (the others stay).
        fn took(&self, kind: &str) -> Vec<(Value, Option<Arc<Vec<u8>>>)> {
            let mut all = self.sent.borrow_mut();
            let (hit, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(m, _)| m["type"] == format!("pdfcraft:{kind}"));
            *all = rest;
            hit
        }

        fn edit(&mut self, e: Edit) -> bool {
            let ok = self.h.state_mut().apply_edit(e);
            self.h.run_steps(2);
            ok
        }

        fn doc(&self) -> DocId {
            self.h.state().active_ids().unwrap().1
        }

        fn rotation(&self, page: usize) -> u16 {
            self.h.state().session.get(self.doc()).unwrap().info.pages[page].rotation
        }

        fn hold(&self) -> SyncHold {
            self.h.state().session.sync_hold_now(self.doc())
        }

        /// Opened with `sync`, joined at revision `rev` with ids from `from`.
        fn joined(bytes: Vec<u8>, own: Ownership, rev: u64, from: u64) -> Self {
            Page::new().join(bytes, own, rev, from)
        }

        fn join(mut self, bytes: Vec<u8>, own: Ownership, rev: u64, from: u64) -> Self {
            let p = &mut self;
            p.open(bytes, own, true);
            p.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": rev, "reset": false, "floor": rev }));
            let lease = p.took("collab-id-lease");
            assert_eq!(lease.len(), 1, "one lease request");
            assert_eq!(lease[0].0["n"], LEASE);
            p.send(json!({ "type": "pdfcraft:collab-ids", "from": from, "count": LEASE }));
            self
        }
    }

    /// The server's order: `changed` (a `collab-changed` of the page `from`) as revision `rev`, to everyone.
    fn serve(pages: &mut [&mut Page], from: usize, changed: &Value, rev: u64) {
        for (i, p) in pages.iter_mut().enumerate() {
            let own = i == from;
            p.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": rev, "baseRev": changed["baseRev"], "own": own, "seq": changed["seq"], "data": changed["data"] }], "floor": 0 }));
        }
    }

    /// Every reason a hold gives is known to `hold_for_host`: one missing there would reach the host in the
    /// interface language.
    #[test]
    fn every_hold_reason_can_be_told_to_the_host() {
        let source = include_str!("host_sync.rs");
        let mut found: Vec<&str> = Vec::new();
        for name in ["fn sync_ids(", "fn sync_set_hold("] {
            let body = source.split_once(name).unwrap().1.split_once("\n    }\n").unwrap().0;
            found.extend(body.split("tl!(\"").skip(1).map(|s| s.split_once("\")").unwrap().0));
        }
        found.sort_unstable();
        let mut known = crate::i18n::SYNC_HOLDS.to_vec();
        known.sort_unstable();
        assert_eq!(found, known);
    }

    /// The same edit sends the same change to the others in Korean, English and Japanese.
    #[test]
    fn changes_do_not_follow_the_interface_language() {
        let sent = |tag: &str| {
            let mut p = Page::new();
            p.h.state_mut().host_lock = true;
            p.h.state_mut().set_host_language(Some(tag));
            let mut p = p.join(pdf(1), Ownership::default(), 0, 1000);
            assert_eq!(crate::i18n::current().code(), tag);
            let style = pdfcraft_engine::AddedText { rect: [10.0, 40.0, 11.0, 54.0], ..crate::content_ui::default_style() };
            let draft =
                crate::content_ui::TextDraft { page: 0, index: None, rect: style.rect, text: "“quoted” – … €".into(), style, focus: true };
            p.h.state_mut().views[0].content.draft = Some(draft);
            p.h.run_steps(3);
            let edit = p.h.state_mut().views[0].content.finish_draft(&[]).expect("the box is written");
            assert!(p.edit(edit), "{:?}", p.h.state().toast);
            let text = p.took("collab-changed");
            serve(&mut [&mut p], 0, &text[0].0, 1);
            // A text box comment with Hangul, hanja and symbols.
            assert!(p.edit(Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
                page: 0,
                shape: pdfcraft_engine::Shape::TextBox { rect: [10.0, 10.0, 90.0, 90.0], font_size: 12.0 },
                style: pdfcraft_engine::Style { color: [1.0, 0.0, 0.0], opacity: 1.0, width: 1.0, fill: None },
                contents: "가나 漢字、℃ ※ 「あ」".into(),
                author: "A".into(),
            })));
            let comment = p.took("collab-changed");
            crate::i18n::set_document(None);
            assert_eq!((text.len(), comment.len()), (1, 1));
            // Without the comment's id and times, which differ each time.
            let mut comment = comment[0].0.to_string();
            let id = comment.split_once("\"annot:").and_then(|(_, s)| s.split_once('"')).unwrap().0.to_owned();
            comment = comment.replace(&id, "ID");
            while let Some(at) = comment.find("\"D:") {
                comment.replace_range(at..at + "\"D:20261223023949Z\"".len(), "TIME");
            }
            assert!(comment.contains("漢字"), "{comment}");
            (text, comment)
        };
        let ko = sent("ko");
        for tag in ["en", "ja"] {
            assert!(sent(tag) == ko, "{tag}: the change differs");
        }
    }

    #[test]
    fn two_pages_exchange_changes_through_host_messages() {
        let mut a = Page::joined(pdf(2), Ownership::default(), 0, 1000);
        let mut b = Page::joined(pdf(2), Ownership::default(), 0, 100_000);
        assert!(a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        let sent = a.took("collab-changed");
        assert_eq!(sent.len(), 1, "one bundle in flight");
        let m = &sent[0].0;
        // The keys the bridge reads (craft-bridge messages.ts, `collab-changed`).
        let keys: Vec<&str> = m.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["baseRev", "data", "kind", "region", "seq", "type"]);
        assert_eq!((m["region"].as_str(), m["kind"].as_str(), m["data"]["v"].as_u64()), (Some("doc"), Some("ops"), Some(1)));
        assert!(m["data"]["blobs"].as_array().is_some_and(Vec::is_empty));
        // Unconfirmed: a rewrite is held back, other edits are not.
        assert!(matches!(a.hold(), SyncHold::Rewrites(_)));
        serve(&mut [&mut a, &mut b], 0, m, 1);
        assert_eq!(b.rotation(0), 90, "b has a's rotation");
        assert!(!b.h.state().session.get(b.doc()).unwrap().dirty, "a change from the room does not dirty b");
        assert_eq!(a.hold(), SyncHold::Nothing, "a's change is confirmed");
        assert!(b.took("collab-changed").is_empty(), "nothing echoes back");
        // A refused change asks for a resync.
        b.send(json!({ "type": "pdfcraft:collab-reject", "seq": 1, "region": "doc", "reason": "invalid" }));
        let resync = b.took("collab-resync");
        assert_eq!(resync.len(), 1);
        assert!(resync[0].0["reason"].as_str().is_some_and(|r| r.contains("refused")));
    }

    #[test]
    fn several_changes_in_one_message_all_go_in() {
        let mut a = Page::joined(pdf(3), Ownership::default(), 0, 1000);
        let mut b = Page::joined(pdf(3), Ownership::default(), 0, 100_000);
        let mut changes = Vec::new();
        for (rev, (page, degrees)) in [(0, 90), (1, 180), (0, 270)].into_iter().enumerate() {
            assert!(a.edit(Edit::RotatePages { pages: vec![page], degrees }));
            let m = a.took("collab-changed").remove(0).0;
            a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": rev + 1, "baseRev": m["baseRev"], "own": true, "seq": m["seq"], "data": m["data"] }], "floor": 0 }));
            changes.push(json!({ "rev": rev + 1, "baseRev": m["baseRev"], "own": false, "seq": m["seq"], "data": m["data"] }));
        }
        b.send(json!({ "type": "pdfcraft:collab-apply", "changes": changes, "floor": 0 }));
        assert!(b.took("collab-resync").is_empty());
        assert_eq!([b.rotation(0), b.rotation(1), b.rotation(2)], [a.rotation(0), a.rotation(1), a.rotation(2)]);
        assert_eq!([b.rotation(0), b.rotation(1)], [0, 180], "90 then 270 more");
    }

    #[test]
    fn a_blob_that_does_not_come_ends_in_catching_up_with_the_server() {
        let mut a = Page::joined(pdf(1), Ownership::default(), 0, 1000);
        let mut b = Page::joined(pdf(1), Ownership::default(), 0, 100_000);
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 20, 10);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header().unwrap().write_image_data(&[0u8; 600]).unwrap();
        }
        assert!(a.edit(Edit::AddImage { page: 0, rect: None, name: "dot.png".into(), bytes: Arc::new(png) }));
        let m = a.took("collab-changed").remove(0).0;
        assert!(!a.took("collab-blob-out").is_empty(), "the picture goes as a blob");
        b.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": m["baseRev"], "own": false, "seq": m["seq"], "data": m["data"] }], "floor": 0 }));
        assert_eq!(b.took("collab-need-blob").len(), 1);
        b.h.run_steps(3);
        assert!(b.took("collab-need-blob").is_empty(), "asked once");
        assert!(b.took("collab-resync").is_empty(), "still waiting");
        // The answer was lost: past the wait, the page catches up with the server.
        for t in b.h.state_mut().sync.asked.values_mut() {
            *t -= BLOB_WAIT_SECS;
        }
        b.h.run_steps(2);
        let resync = b.took("collab-resync");
        assert_eq!(resync.len(), 1);
        assert!(resync[0].0["reason"].as_str().is_some_and(|r| r.contains("did not come")), "{resync:?}");
    }

    #[test]
    fn a_reset_lays_the_unconfirmed_edits_on_the_reloaded_copy() {
        let mut a = Page::joined(pdf(3), Ownership::default(), 0, 1000);
        assert!(a.edit(Edit::RotatePages { pages: vec![1], degrees: 180 }));
        assert_eq!(a.took("collab-changed").len(), 1);
        // The room says to open its saved copy at revision 4 (a gap, a rewrite elsewhere): the copy comes, then changes.
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 4, "reset": true, "floor": 4, "meta": {} }));
        assert!(a.took("collab-changed").is_empty(), "nothing goes out until the copy is open");
        a.open(pdf(3), Ownership::default(), true);
        assert_eq!(a.rotation(1), 180, "the edit is laid on the new copy");
        // A fresh lease is asked for; once it comes the edit goes out again on revision 4.
        assert_eq!(a.took("collab-id-lease").len(), 1);
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 5000, "count": LEASE }));
        let again = a.took("collab-changed");
        assert_eq!(again.len(), 1, "sent again");
        assert_eq!(again[0].0["baseRev"], 4);
        // The marker a rewrite leaves (no ops, the rewriter's client, seq 0, not own) is taken quietly.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 5, "baseRev": 4, "seq": 0, "data": { "v": 1, "ops": [], "rewrite": true } }] }));
        assert!(a.took("collab-resync").is_empty(), "the rewrite marker is an empty change");
        assert_eq!(a.h.state().sync.client.as_ref().map(SyncClient::rev), Some(5));
        // The confirmed copy is the reloaded one at revision 5, without the edit still unconfirmed.
        let doc = a.doc();
        let (bytes, rev, _) = a.h.state_mut().sync_snapshot(doc).unwrap().unwrap();
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        assert_eq!((s.get(id).unwrap().info.pages[1].rotation, rev), (0, 5));
        assert_eq!(a.rotation(1), 180);
    }

    #[test]
    fn a_rewrite_waits_for_confirmation_goes_out_with_the_copy_and_holds_edits_until_answered() {
        let mut a = Page::joined(pdf(2), Ownership::default(), 0, 1000);
        assert!(a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        let first = a.took("collab-changed").remove(0).0;
        // Unconfirmed: the rewrite is refused (the engine holds it back).
        assert!(!a.edit(Edit::Sanitize), "no rewrite while something is unconfirmed");
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "own": true, "seq": first["seq"], "data": first["data"] }] }));
        assert!(a.edit(Edit::Sanitize));
        let out = a.took("collab-rewrite");
        assert_eq!(out.len(), 1, "the rewrite goes out");
        let (m, bytes) = &out[0];
        assert_eq!(m["rev"], 1);
        assert!(m["meta"].is_object());
        assert!(bytes.as_ref().is_some_and(|b| b.starts_with(b"%PDF")), "with the copy's bytes");
        // Every edit waits for the answer.
        assert!(matches!(a.hold(), SyncHold::Everything(_)));
        assert!(!a.edit(Edit::RotatePages { pages: vec![1], degrees: 90 }));
        // Someone else rewrote first: the user hears it, and the room's copy is opened again.
        a.send(json!({ "type": "pdfcraft:collab-rewrite-result", "ok": false, "reason": "stale-rewrite" }));
        assert_eq!(a.took("collab-resync").len(), 1);
        let toast = a.h.state().toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default();
        assert!(toast.contains("whole document"), "{toast}");
        // Until the room's copy is open again every edit is held: this side tells nothing as steps meanwhile, and an
        // edit made now would be lost with the copy it was made on.
        assert!(matches!(a.hold(), SyncHold::Everything(_)), "edits are held until the room's copy is open again");
        assert!(!a.edit(Edit::RotatePages { pages: vec![1], degrees: 90 }));
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 1, "reset": true, "floor": 1, "meta": {} }));
        assert!(matches!(a.hold(), SyncHold::Everything(_)), "and while the copy is on its way");
        a.open(pdf(2), Ownership::default(), true);
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 5000, "count": LEASE }));
        assert!(a.edit(Edit::RotatePages { pages: vec![1], degrees: 90 }), "edits go once the copy is open");
        assert_eq!(a.took("collab-changed").len(), 1, "and go out");
    }

    #[test]
    fn nothing_is_edited_before_the_sync_state_comes() {
        let mut a = Page::new();
        a.open(pdf(2), Ownership::default(), true);
        assert!(matches!(a.hold(), SyncHold::Everything(_)), "held until the sync state");
        assert!(!a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }), "an edit before joining would never reach the others");
        assert_eq!(a.rotation(0), 0);
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 0, "reset": false, "floor": 0 }));
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 1000, "count": LEASE }));
        assert!(a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        assert_eq!(a.took("collab-changed").len(), 1, "an edit after joining goes out");
        // A document opened without simultaneous editing is not held.
        let mut b = Page::new();
        b.open(pdf(2), Ownership::default(), false);
        assert!(b.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
    }

    /// The pictures page 1 of `bytes` draws.
    fn pictures_in(bytes: &Arc<Vec<u8>>) -> usize {
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes.clone(), None).unwrap();
        s.get(id).unwrap().page_images(0).len()
    }

    impl Page {
        fn pictures(&self) -> usize {
            self.h.state().session.get(self.doc()).unwrap().page_images(0).len()
        }

        fn toast(&self) -> String {
            self.h.state().toast.as_ref().map(|(t, _)| t.clone()).unwrap_or_default()
        }

        /// Delete page 1's picture: the bundle sent.
        fn delete_picture(&mut self) -> Value {
            assert!(self.edit(Edit::EditPageImage { page: 0, index: 0, change: pdfcraft_engine::ImageEdit::Delete }));
            let sent = self.took("collab-changed").remove(0).0;
            assert_eq!(self.pictures(), 0);
            sent
        }

        fn undo(&mut self) {
            self.h.state_mut().undo();
            self.h.run_steps(2);
        }

        fn redo(&mut self) {
            self.h.state_mut().redo();
            self.h.run_steps(2);
        }
    }

    /// The undo of a line someone else wrote over later changes nothing (their line stays): the person is told so,
    /// not that it was undone, every time.
    #[test]
    fn the_undo_of_a_line_written_over_later_says_nothing_was_undone() {
        let mut a = Page::joined(text_pdf(3), Ownership::default(), 0, 1000);
        let mut b = Page::joined(text_pdf(3), Ownership::default(), 0, 100_000);
        let mut rev = 0;
        let mut step = |a: &mut Page, b: &mut Page, from: usize, text: &str| {
            let p = if from == 0 { &mut *a } else { &mut *b };
            assert!(p.edit(Edit::EditTextLine { page: 0, line: 0, text: text.into() }));
            let m = p.took("collab-changed").remove(0).0;
            rev += 1;
            serve(&mut [a, b], from, &m, rev);
        };
        let nothing = "Not undone: someone else has already changed that edit.";
        for round in 0..2 {
            step(&mut a, &mut b, 1, &format!("mine {round}"));
            step(&mut a, &mut b, 0, &format!("theirs {round}"));
            b.h.state_mut().toast = None;
            b.undo();
            assert_eq!(b.toast(), nothing, "round {round}");
            assert!(b.took("collab-changed").is_empty(), "nothing goes out");
        }
        // An undo that takes something back is said as before.
        step(&mut a, &mut b, 1, "mine again");
        b.undo();
        assert_ne!(b.toast(), nothing);
    }

    /// The redo of a line someone else wrote over after the undo changes nothing either: it is told as not redone.
    #[test]
    fn the_redo_of_a_line_written_over_later_says_nothing_was_redone() {
        let mut a = Page::joined(text_pdf(3), Ownership::default(), 0, 1000);
        let mut b = Page::joined(text_pdf(3), Ownership::default(), 0, 100_000);
        let mut rev = 0;
        let mut send = |a: &mut Page, b: &mut Page, from: usize| {
            let p = if from == 0 { &mut *a } else { &mut *b };
            let m = p.took("collab-changed").remove(0).0;
            rev += 1;
            serve(&mut [a, b], from, &m, rev);
        };
        assert!(b.edit(Edit::EditTextLine { page: 0, line: 0, text: "mine".into() }));
        send(&mut a, &mut b, 1);
        b.undo();
        assert_ne!(b.toast(), "Not undone: someone else has already changed that edit.");
        send(&mut a, &mut b, 1);
        assert!(a.edit(Edit::EditTextLine { page: 0, line: 0, text: "theirs".into() }));
        send(&mut a, &mut b, 0);
        b.h.state_mut().toast = None;
        b.redo();
        assert_eq!(b.toast(), "Not redone: someone else has already changed that edit.");
        assert!(b.took("collab-changed").is_empty(), "nothing goes out");
    }

    /// Editing the same page together past the undo budget drops old undo states again with nearly every message
    /// received: the notice is shown once.
    #[test]
    fn the_notice_of_dropped_undo_states_is_shown_once() {
        let mut a = Page::joined(text_pdf(45), Ownership::default(), 0, 1000);
        let mut b = Page::joined(text_pdf(45), Ownership::default(), 0, 100_000);
        let mut rev = 0;
        let mut step = |a: &mut Page, b: &mut Page, from: usize, line: usize, text: String| {
            let p = if from == 0 { &mut *a } else { &mut *b };
            assert!(p.edit(Edit::EditTextLine { page: 0, line, text }));
            let m = p.took("collab-changed").remove(0).0;
            rev += 1;
            serve(&mut [a, b], from, &m, rev);
        };
        for i in 0..60 {
            step(&mut a, &mut b, 0, i % 40, format!("mine {i}"));
        }
        let dropped = "Some older undo steps were removed while editing together.";
        step(&mut a, &mut b, 1, 44, "theirs 0".into());
        assert_eq!(a.toast(), dropped);
        for i in 1..4 {
            a.h.state_mut().toast = None;
            step(&mut a, &mut b, 0, 0, format!("again {i}"));
            step(&mut a, &mut b, 1, 44, format!("theirs {i}"));
            assert_ne!(a.toast(), dropped, "told once ({i})");
        }
        assert!(a.took("collab-resync").is_empty() && b.took("collab-resync").is_empty());
    }

    #[test]
    fn the_undo_of_a_deleted_picture_goes_to_everyone_as_a_rewrite() {
        let mut a = Page::joined(picture_pdf(), Ownership::default(), 0, 1000);
        let sent = a.delete_picture();
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "own": true, "seq": sent["seq"], "data": sent["data"] }] }));
        a.undo();
        assert_eq!(a.pictures(), 1, "the picture is back here");
        assert!(a.took("collab-changed").is_empty(), "not as steps");
        let out = a.took("collab-rewrite");
        assert_eq!(out.len(), 1, "the whole document goes, with the picture");
        assert_eq!(out[0].0["rev"], 1);
        assert_eq!(pictures_in(out[0].1.as_ref().unwrap()), 1);
        assert!(matches!(a.hold(), SyncHold::Everything(_)));
        // Taken: the room's copy is the one sent, opened again (as for any rewrite).
        a.send(json!({ "type": "pdfcraft:collab-rewrite-result", "ok": true }));
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 2, "reset": true, "floor": 2, "meta": {} }));
        a.open(out[0].1.as_ref().unwrap().as_ref().clone(), Ownership::default(), true);
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 5000, "count": LEASE }));
        assert_eq!(a.pictures(), 1);
        assert_eq!(a.hold(), SyncHold::Nothing);
        assert!(a.took("collab-resync").is_empty());
    }

    #[test]
    fn the_undo_of_a_deleted_picture_is_cancelled_when_it_cannot_go_to_everyone() {
        let mut a = Page::joined(picture_pdf(), Ownership::default(), 0, 1000);
        let sent = a.delete_picture();
        // Unconfirmed: the undo waits for the delete to be confirmed (one trip), every edit with it.
        a.undo();
        assert_eq!(a.pictures(), 0);
        assert!(a.took("collab-rewrite").is_empty());
        assert!(matches!(a.hold(), SyncHold::Everything(_)));
        assert!(!a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "own": true, "seq": sent["seq"], "data": sent["data"] }] }));
        // Confirmed: the undo is done and goes out; the server refuses it (someone else rewrote first).
        assert_eq!(a.pictures(), 1);
        assert_eq!(a.took("collab-rewrite").len(), 1);
        a.send(json!({ "type": "pdfcraft:collab-rewrite-result", "ok": false, "reason": "stale-rewrite" }));
        assert!(a.toast().contains("Can't undo or redo this right now: stale-rewrite"), "{}", a.toast());
        // The room's copy comes back without the picture: the undo is cancelled, nothing is told as a change.
        assert_eq!(a.took("collab-resync").len(), 1);
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 3, "reset": true, "floor": 3, "meta": {} }));
        let mut room = Session::new();
        let r = room.open("p.pdf", None, Arc::new(picture_pdf()), None).unwrap();
        room.apply(r, Edit::EditPageImage { page: 0, index: 0, change: pdfcraft_engine::ImageEdit::Delete }).unwrap();
        a.open(room.save_bytes(r).unwrap().as_ref().clone(), Ownership::default(), true);
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 5000, "count": LEASE }));
        assert_eq!(a.pictures(), 0);
        assert!(a.took("collab-changed").is_empty() && a.took("collab-rewrite").is_empty());
        assert_eq!(a.hold(), SyncHold::Nothing);
    }

    #[test]
    fn an_undo_that_waits_too_long_for_confirmation_is_given_up_and_said() {
        let mut a = Page::joined(picture_pdf(), Ownership::default(), 0, 1000);
        let sent = a.delete_picture();
        a.undo();
        assert!(a.h.state().sync.history_wanted.is_some());
        // The server does not answer in time.
        a.h.state_mut().sync.history_wanted.as_mut().unwrap().1 = 0.0;
        a.h.run_steps(2);
        assert!(a.h.state().sync.history_wanted.is_none());
        assert!(a.toast().contains("Can't undo or redo this right now"), "{}", a.toast());
        assert_eq!(a.pictures(), 0, "the picture stays deleted");
        assert!(matches!(a.hold(), SyncHold::Rewrites(_)), "other edits go on");
        // A confirmation later does not bring the undo back.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "own": true, "seq": sent["seq"], "data": sent["data"] }] }));
        assert_eq!(a.pictures(), 0);
        assert!(a.took("collab-rewrite").is_empty());
    }

    #[test]
    fn confirmed_changes_go_in_the_copy_together_on_a_free_frame_or_before_a_save() {
        let queued = |a: &Page| a.h.state().sync.mirror.as_ref().map(|m| m.queue.len());
        let mut a = Page::joined(pdf(3), Ownership::default(), 3, 1000);
        let mut b = Page::joined(pdf(3), Ownership::default(), 3, 100_000);
        // b turns a page and has it confirmed: the change as the room hands it to a.
        let turn = |b: &mut Page, page: usize, rev: u64| {
            assert!(b.edit(Edit::RotatePages { pages: vec![page], degrees: 90 }));
            let c = b.took("collab-changed").remove(0).0;
            b.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": rev, "baseRev": rev - 1, "own": true, "seq": c["seq"], "data": c["data"] }] }));
            json!({ "rev": rev, "baseRev": rev - 1, "seq": c["seq"], "data": c["data"] })
        };
        let changes = vec![turn(&mut b, 0, 4), turn(&mut b, 2, 5)];
        // The frame that takes the changes leaves them queued; the shown document has them at once.
        a.h.state().sync_inbox.lock().unwrap().push_back(json!({ "type": "pdfcraft:collab-apply", "changes": changes }));
        a.h.step();
        assert_eq!(queued(&a), Some(2));
        assert_eq!((a.rotation(0), a.rotation(2)), (90, 90));
        // The next frame with nothing to do puts them in.
        a.h.step();
        assert_eq!(queued(&a), Some(0));

        // A save asked for in the same frame finds them in.
        let c = turn(&mut b, 1, 6);
        a.h.state().sync_inbox.lock().unwrap().push_back(json!({ "type": "pdfcraft:collab-apply", "changes": [c] }));
        a.h.step();
        assert_eq!(queued(&a), Some(1));
        let doc = a.doc();
        let (bytes, rev, _) = a.h.state_mut().sync_snapshot(doc).unwrap().unwrap();
        assert_eq!(queued(&a), Some(0));
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        assert_eq!((s.get(id).unwrap().info.pages.iter().map(|p| p.rotation).collect::<Vec<_>>(), rev), (vec![90, 90, 90], 6));

        // A busy room: changes that keep coming go in once the first has waited long enough.
        let c = turn(&mut b, 0, 7);
        a.h.state().sync_inbox.lock().unwrap().push_back(json!({ "type": "pdfcraft:collab-apply", "changes": [c] }));
        a.h.step();
        assert_eq!(queued(&a), Some(1));
        a.h.state_mut().sync.mirror.as_mut().unwrap().since -= MIRROR_WAIT_SECS;
        a.h.state().sync_inbox.lock().unwrap().push_back(json!({ "type": "pdfcraft:collab-sync-state-noop" }));
        a.h.step();
        assert_eq!(queued(&a), Some(0));
    }

    /// The room's saved copy comes from the hidden confirmed copy: after a page whose lines were renamed is deleted,
    /// its meta names only the pages the copy has, and the copy opens with it without a resync (12-03: the deleted
    /// page stayed in the meta).
    #[test]
    fn a_snapshot_meta_leaves_out_a_deleted_page() {
        let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen";
        let mut a = Page::joined(Session::new().create_from_text("t", "alpha one two\nthree four five").unwrap().to_vec(), Ownership::default(), 0, 1000);
        let mut rev = 0;
        let mut confirm = |a: &mut Page| {
            let sent = a.took("collab-changed");
            assert_eq!(sent.len(), 1);
            rev += 1;
            serve(&mut [a], 0, &sent[0].0, rev);
        };
        assert!(a.edit(Edit::DuplicatePages { pages: vec![0], at: None }));
        confirm(&mut a);
        assert!(a.edit(Edit::EditTextBlock { page: 1, block: 0, text: long.into(), style: Default::default() }));
        confirm(&mut a);
        assert!(a.edit(Edit::EditTextBlock { page: 0, block: 0, text: long.into(), style: Default::default() }));
        confirm(&mut a);
        assert!(a.edit(Edit::DeletePages { pages: vec![1] }));
        confirm(&mut a);
        let doc = a.doc();
        let (bytes, at, meta) = a.h.state_mut().sync_snapshot(doc).unwrap().unwrap();
        assert_eq!(at, 4);
        let named: Vec<&String> = meta["lines"].as_object().map(|l| l.keys().collect()).unwrap_or_default();
        assert_eq!(named, vec!["1"], "only the page the copy has: {meta}");
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        s.sync_keys_start_meta(id, pdfcraft_engine::FIRST_LEASED_ID + 9000, Some(&meta.to_string())).unwrap();
        assert_eq!(s.sync_take_gap(id), None);
    }

    /// Someone who joins late opens the room's saved copy (bytes and meta) and names everything in it as the others
    /// do: pages (a base page moved by a delete, a copy made in the room), text lines, annotations and added text.
    /// Changes go both ways after that and every side ends the same.
    #[test]
    fn a_late_joiner_from_the_saved_copy_names_everything_as_the_others_do() {
        use pdfcraft_engine::{NewAnnotation, Shape, Style};
        // Two pages the file came with, neither carrying an id.
        let base = {
            let mut s = Session::new();
            let id = s.open("p.pdf", None, Arc::new(text_pdf(3)), None).unwrap();
            s.apply(id, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
            s.save_bytes(id).unwrap().to_vec()
        };
        let mut a = Page::joined(base.clone(), Ownership::default(), 0, 1000);
        let mut b = Page::joined(base, Ownership::default(), 0, 100_000);
        let mut rev = 0;
        // The server's blob store: what the pages upload, handed to whoever asks.
        let mut blobs: std::collections::HashMap<String, Value> = Default::default();
        // `from`'s one bundle in flight, served to `all` as the next revision (with the page content it needs).
        let mut go = |all: &mut [&mut Page], from: usize| {
            let sent = all[from].took("collab-changed");
            assert_eq!(sent.len(), 1, "one bundle");
            for (m, _) in all[from].took("collab-blob-out") {
                blobs.insert(m["hash"].as_str().unwrap().to_string(), m["b64"].clone());
            }
            rev += 1;
            serve(all, from, &sent[0].0, rev);
            for p in all.iter_mut() {
                for (m, _) in p.took("collab-need-blob") {
                    let hash = m["hash"].as_str().unwrap();
                    p.send(json!({ "type": "pdfcraft:collab-blob", "hash": hash, "b64": blobs[hash] }));
                }
            }
        };
        let block = |p: &Page, page: usize| p.h.state().session.get(p.doc()).unwrap().text_blocks(page).first().map(|b| b.text.clone());
        let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
        let note = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: "n".into(), author: "Ada".into() };
        for e in [
            Edit::DeletePages { pages: vec![0] },
            Edit::DuplicatePages { pages: vec![0], at: None },
            Edit::EditTextBlock { page: 0, block: 0, text: "first page edited".into(), style: Default::default() },
            Edit::EditTextBlock { page: 1, block: 0, text: "the copy edited".into(), style: Default::default() },
            Edit::AddAnnotation(note),
            Edit::AddText {
                page: 1,
                text: pdfcraft_engine::AddedText { rect: [20.0, 250.0, 180.0, 280.0], text: "Added".into(), ..Default::default() },
            },
        ] {
            assert!(a.edit(e.clone()), "{e:?}");
            go(&mut [&mut a, &mut b], 0);
        }
        assert_eq!(b.h.state().session.get(b.doc()).unwrap().info.pages.len(), 2, "b has the copy too");
        // The room's saved copy, and a third side opened from it.
        let doc = a.doc();
        let (bytes, at, meta) = a.h.state_mut().sync_snapshot(doc).unwrap().unwrap();
        assert_eq!(at, 6, "six changes confirmed");
        let mut c = Page::new();
        c.open(bytes.to_vec(), Ownership::default(), true);
        c.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": at, "reset": false, "floor": at, "meta": meta }));
        assert_eq!(c.took("collab-id-lease").len(), 1);
        c.send(json!({ "type": "pdfcraft:collab-ids", "from": 200_000, "count": LEASE }));
        // What a and b do reaches c, and the other way round.
        assert!(a.edit(Edit::EditTextBlock { page: 0, block: 0, text: "a again".into(), style: Default::default() }));
        go(&mut [&mut a, &mut b, &mut c], 0);
        assert!(b.edit(Edit::EditTextBlock { page: 1, block: 0, text: "b on the copy".into(), style: Default::default() }));
        go(&mut [&mut a, &mut b, &mut c], 1);
        assert!(a.edit(Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }));
        go(&mut [&mut a, &mut b, &mut c], 0);
        assert!(b.edit(Edit::RotatePages { pages: vec![1], degrees: 90 }));
        go(&mut [&mut a, &mut b, &mut c], 1);
        assert!(c.edit(Edit::EditTextBlock { page: 0, block: 0, text: "c writes".into(), style: Default::default() }));
        go(&mut [&mut a, &mut b, &mut c], 2);
        assert!(c.edit(Edit::SetAnnotationContents { page: 0, index: 0, text: "c's note".into() }));
        go(&mut [&mut a, &mut b, &mut c], 2);
        for p in [&a, &b, &c] {
            assert!(p.took("collab-resync").is_empty(), "nobody falls behind");
        }
        let state = |p: &mut Page| {
            let doc = p.doc();
            let d = p.h.state().session.get(doc).unwrap();
            let pages: Vec<u16> = d.info.pages.iter().map(|g| g.rotation).collect();
            let notes: Vec<(Option<String>, Option<String>, Vec<i32>)> =
                d.info.annotations.iter().map(|n| (n.name.clone(), n.contents.clone(), n.rect.iter().map(|v| v.round() as i32).collect())).collect();
            let texts = (0..pages.len()).map(|i| block(p, i)).collect::<Vec<_>>();
            let meta = p.h.state_mut().session.sync_meta(doc);
            (pages, notes, texts, meta)
        };
        let (sa, sb, sc) = (state(&mut a), state(&mut b), state(&mut c));
        assert_eq!(sa.2, vec![Some("c writes".to_string()), Some("b on the copy".to_string())]);
        assert_eq!(sa.1[0].1.as_deref(), Some("c's note"));
        assert_eq!(sa, sb);
        assert_eq!(sc, sa, "the late joiner is the same as the others");
    }

    #[test]
    fn a_snapshot_holds_what_the_server_confirmed_even_with_unconfirmed_edits() {
        use crate::{BytesPurpose, BytesReply, BytesRequest};
        let replies: Rc<RefCell<Vec<BytesReply>>> = Rc::default();
        let mut a = Page::joined(pdf(2), Ownership::default(), 3, 1000);
        let mut b = Page::joined(pdf(2), Ownership::default(), 3, 100_000);
        let sink = replies.clone();
        a.h.state_mut().host_bytes = Some(Box::new(move |r| {
            sink.borrow_mut().push(r.clone());
            Ok(())
        }));
        let ask = |a: &mut Page, id: &str| {
            a.h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: id.into(), purpose: BytesPurpose::Save, snapshot: true, local: false });
            a.h.run_steps(2);
        };
        let reply = |i: usize| -> (Vec<u16>, u64, Value) {
            let BytesReply::Bytes { bytes, collab: Some((rev, meta)), .. } = &replies.borrow()[i] else { panic!("{:?}", replies.borrow()[i]) };
            let mut s = Session::new();
            let id = s.open("p.pdf", None, bytes.clone(), None).unwrap();
            (s.get(id).unwrap().info.pages.iter().map(|p| p.rotation).collect(), *rev, meta.clone())
        };
        // b turns page 2; a deletes page 1 and turns (what is now) page 1 before either is confirmed.
        assert!(b.edit(Edit::RotatePages { pages: vec![1], degrees: 90 }));
        let from_b = b.took("collab-changed").remove(0).0;
        assert!(a.edit(Edit::DeletePages { pages: vec![0] }));
        let sent = a.took("collab-changed").remove(0).0;
        // Unconfirmed: the copy is the room's at revision 3, without a's delete.
        ask(&mut a, "r1");
        assert_eq!(reply(0), (vec![0, 0], 3, json!({})));
        // b's turn is ordered first: it is in the copy, a's delete still is not.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 4, "baseRev": 3, "seq": from_b["seq"], "data": from_b["data"] }] }));
        ask(&mut a, "r2");
        assert_eq!(reply(1), (vec![0, 90], 4, json!({})));
        // a's delete is confirmed (on revision 4): the copy has it and names its pages as the room does.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 5, "baseRev": 3, "own": true, "seq": sent["seq"], "data": sent["data"] }] }));
        ask(&mut a, "r3");
        let (turns, rev, meta) = reply(2);
        assert_eq!((turns, rev), (vec![90], 5));
        assert_eq!(meta["pages"], json!(["2"]));
        // The meta goes first as its own message too.
        let metas = a.took("collab-meta");
        assert_eq!(metas.len(), 3);
        assert_eq!(metas[2].0["meta"], meta);
        // Not this side's save: nothing is marked saved.
        assert!(a.h.state().session.get(a.doc()).unwrap().dirty);
        // The user's own save (no `snapshot`) is the document as shown, and it counts as saved, while editing with others too.
        a.h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "u1".into(), purpose: BytesPurpose::Save, snapshot: false, local: false });
        a.h.run_steps(2);
        assert!(matches!(&replies.borrow()[3], BytesReply::Bytes { collab: None, .. }), "{:?}", replies.borrow()[3]);
        assert!(!a.h.state().session.get(a.doc()).unwrap().dirty);
    }

    /// `local` while editing with others: the document as shown, this side's unconfirmed edit in, no `collab` and no
    /// meta sent, nothing marked saved, and what is waiting for the server stays as it was.
    #[test]
    fn a_local_save_holds_my_unconfirmed_edit_and_leaves_the_room_as_it_is() {
        use crate::{BytesPurpose, BytesReply, BytesRequest};
        let replies: Rc<RefCell<Vec<BytesReply>>> = Rc::default();
        let mut a = Page::joined(pdf(2), Ownership::default(), 3, 1000);
        let sink = replies.clone();
        a.h.state_mut().host_bytes = Some(Box::new(move |r| {
            sink.borrow_mut().push(r.clone());
            Ok(())
        }));
        assert!(a.edit(Edit::DeletePages { pages: vec![0] }));
        assert_eq!(a.took("collab-changed").len(), 1);
        let hold = a.hold();
        a.h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "l".into(), purpose: BytesPurpose::Save, snapshot: false, local: true });
        a.h.run_steps(2);
        let r = replies.borrow()[0].clone();
        let BytesReply::Bytes { bytes, collab: None, .. } = r else { panic!("{r:?}") };
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        assert_eq!(s.get(id).unwrap().info.pages.len(), 1, "my unconfirmed delete is in");
        assert!(a.took("collab-meta").is_empty(), "no meta goes out");
        assert!(a.took("collab-changed").is_empty(), "nothing goes out again");
        assert_eq!(a.hold(), hold, "what waits for the server is as it was");
        assert!(a.h.state().session.get(a.doc()).unwrap().dirty, "nothing is marked saved");
        // The server's copy still leaves it out.
        a.h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: "r".into(), purpose: BytesPurpose::Save, snapshot: true, local: false });
        a.h.run_steps(2);
        let r = replies.borrow()[1].clone();
        let BytesReply::Bytes { bytes, collab: Some((rev, _)), .. } = r else { panic!("{r:?}") };
        let id = s.open("r.pdf", None, bytes, None).unwrap();
        assert_eq!((s.get(id).unwrap().info.pages.len(), rev), (2, 3));
    }

    #[test]
    fn a_stale_bundle_goes_out_again_and_a_second_refusal_at_the_same_revision_resyncs() {
        let mut a = Page::joined(pdf(2), Ownership::default(), 0, 1000);
        assert!(a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        let first = a.took("collab-changed").remove(0).0;
        // Someone else's change is ordered, then the server refuses a's bundle as stale.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "data": { "v": 1, "ops": [] } }] }));
        a.send(json!({ "type": "pdfcraft:collab-reject", "seq": first["seq"], "region": "doc", "reason": "stale" }));
        let again = a.took("collab-changed");
        assert_eq!(again.len(), 1, "sent again");
        assert_eq!(again[0].0["baseRev"], 1, "from the revision the page has now");
        assert_eq!(again[0].0["data"]["ops"], first["data"]["ops"]);
        assert_ne!(again[0].0["seq"], first["seq"]);
        assert!(a.took("collab-resync").is_empty());
        // A refusal of a bundle no longer in flight is ignored.
        a.send(json!({ "type": "pdfcraft:collab-reject", "seq": first["seq"], "region": "doc", "reason": "stale" }));
        assert!(a.took("collab-resync").is_empty());
        // Refused again at the same revision: catch up with the server.
        a.send(json!({ "type": "pdfcraft:collab-reject", "seq": again[0].0["seq"], "region": "doc", "reason": "stale" }));
        assert_eq!(a.took("collab-resync").len(), 1);
    }

    #[test]
    fn with_shared_annotations_the_rooms_copy_leaves_them_to_the_database() {
        use pdfcraft_engine::{NewAnnotation, Shape, Style};
        let own = || Ownership { actor: Some("u1".into()), annot_sync: true, ..Default::default() };
        let mut a = Page::joined(pdf(1), own(), 0, 1000);
        let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
        assert!(a.edit(Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() })));
        assert!(a.took("collab-changed").is_empty(), "annotations do not go through the room");
        let notes = |p: &Page| p.h.state().session.get(p.doc()).unwrap().info.annotations.len();
        assert_eq!(notes(&a), 1);
        // A rewrite (one that keeps comments): its copy has no annotation (the database keeps it and the host puts it
        // back after the reload).
        assert!(a.edit(Edit::RemoveHidden { which: vec![pdfcraft_engine::Hidden::Metadata] }));
        let (_, bytes) = a.took("collab-rewrite").remove(0);
        let mut s = pdfcraft_engine::Session::new();
        let id = s.open("p.pdf", None, bytes.unwrap(), None).unwrap();
        assert_eq!(s.get(id).unwrap().info.annotations.len(), 0, "the copy does not hold the shared annotation");
        assert_eq!(notes(&a), 1, "the working document still shows it");
    }

    #[test]
    fn a_rewrite_that_would_take_someone_elses_annotation_is_refused_and_said() {
        use pdfcraft_engine::{NewAnnotation, RemoteAnnot, Shape, Style};
        let own = |u: &str| Ownership { actor: Some(u.into()), annot_sync: true, ..Default::default() };
        let mut a = Page::joined(pdf(1), own("u1"), 0, 1000);
        let mut b = Page::joined(pdf(1), own("u2"), 0, 100_000);
        let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
        assert!(a.edit(Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() })));
        let doc = a.doc();
        let ch = a.h.state_mut().session.take_annot_changes(doc).unwrap();
        let theirs = ch.upserts.iter().map(|u| RemoteAnnot { annot_id: u.annot_id.clone(), author_id: "u1".into(), xfdf: u.xfdf.clone() }).collect();
        let bd = b.doc();
        b.h.state_mut().session.annots_apply(bd, theirs, vec![]).unwrap();
        // As alone in /viewer: the edit is refused, the user is told, the annotation stays and nothing goes out.
        assert!(!b.edit(Edit::Sanitize));
        assert!(b.toast().contains("comments from someone else"), "{}", b.toast());
        assert_eq!(b.h.state().session.get(bd).unwrap().info.annotations.len(), 1);
        assert!(b.took("collab-rewrite").is_empty());
    }

    #[test]
    fn edits_wait_for_ids_and_a_refusal_for_good_holds_them() {
        let mut a = Page::new();
        a.open(pdf(2), Ownership::default(), true);
        a.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 0, "reset": false }));
        assert_eq!(a.took("collab-id-lease").len(), 1);
        // No ids yet: the edit stays in the document and nothing goes out.
        assert!(a.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        assert!(a.took("collab-changed").is_empty());
        // A change from the room waits too (taking this side's edit needs ids), in order.
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 1, "baseRev": 0, "data": { "v": 1, "ops": [] } }] }));
        assert_eq!(a.h.state().sync_inbox.lock().unwrap().len(), 1, "the change waits");
        a.send(json!({ "type": "pdfcraft:collab-ids", "from": 1000, "count": LEASE }));
        assert!(a.h.state().sync_inbox.lock().unwrap().is_empty(), "then goes in");
        let sent = a.took("collab-changed");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0["baseRev"], 1, "on the revision it came after");

        // A page that may get no ids holds every edit once it has none left.
        let mut b = Page::new();
        b.open(pdf(2), Ownership::default(), true);
        b.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": 0, "reset": false }));
        b.send(json!({ "type": "pdfcraft:collab-ids", "count": 0, "code": "view-role" }));
        assert!(matches!(b.hold(), SyncHold::Everything(_)));
        assert!(!b.edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
    }
}
