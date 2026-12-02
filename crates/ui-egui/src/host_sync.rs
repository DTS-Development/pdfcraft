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
use pdfcraft_engine::{DocId, SyncHold, SyncOp};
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

/// The room's copy for a save: its bytes, the revision they hold and their meta.
pub(crate) type Snapshot = (Arc<Vec<u8>>, u64, Value);

/// What the host said about the saved revision the document is opened again at.
struct Reset {
    rev: u64,
    floor: Option<u64>,
    meta: Option<String>,
}

#[derive(Default)]
pub(crate) struct HostSync {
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
    /// Blobs asked for (`collab-need-blob`) and not here yet.
    asked: BTreeSet<String>,
    /// The blobs of this side's unconfirmed edits: put in again after a reset.
    own_blobs: BTreeMap<String, Arc<Vec<u8>>>,
}

fn now_secs() -> f64 {
    crate::control::now_secs()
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
        // The guard is dropped inside the closure: the inbox is not locked while a message is handled.
        while let Some(m) = self.sync_inbox.lock().ok().and_then(|mut q| q.pop_front()) {
            if !self.handle_sync(&m) {
                // It waits (for ids or a page's content): back to the front, in order.
                if let Ok(mut q) = self.sync_inbox.lock() {
                    q.push_front(m);
                }
                break;
            }
        }
        self.flush_sync();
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
                if reason == "stale-rewrite" {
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
        s.asked.clear();
        let reload = s.reset_pending.is_some();
        s.on = sync || reload;
        s.doc = if s.on { active } else { None };
        if !self.sync.on || !reload {
            // A new document (not the room's copy opened again) starts afresh with its sync state.
            self.sync.client = None;
            self.sync.own_blobs.clear();
        }
        if let Some(r) = self.sync.reset_pending.take() {
            self.sync_start(r);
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
        self.sync_ask_lease();
        if !dropped.is_empty() {
            // The content of pages this side made goes in again before its edits do.
            for hash in pdfcraft_engine::blob_refs(&dropped) {
                if let Some(bytes) = self.sync.own_blobs.get(&hash) {
                    let _ = self.session.sync_blob_put(doc, &hash, bytes.as_ref().clone());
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
                if self.sync.asked.insert(hash.clone()) {
                    self.post_sync(&json!({ "type": "pdfcraft:collab-need-blob", "hash": hash }), None);
                }
            }
            return false;
        }
        self.sync_take_local();
        let mut changed = false;
        for e in &entries {
            let Some(client) = self.sync.client.as_mut() else { return true };
            let got = match client.receive(e) {
                Ok(got) => got,
                Err(err) => {
                    self.sync_resync(&err.to_string());
                    break;
                }
            };
            if got.local.is_empty() {
                continue;
            }
            match self.session.sync_apply(doc, &got.local) {
                Ok(n) => changed |= n > 0,
                Err(err) => {
                    changed = true;
                    self.sync_resync(&err.to_string());
                    break;
                }
            }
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

    /// My bundle was refused as `stale` (based on a revision too far back for the server). The pinned client cannot
    /// send it again from the revision the page has now (no `requeue` at this revision of craft-collab-ot): the page
    /// opens the room's copy again and lays its edits on it. A refusal naming a bundle no longer in flight is ignored.
    fn sync_on_stale(&mut self, seq: Option<u64>) {
        let Some(out) = self.sync.client.as_ref().and_then(SyncClient::resend).map(|b| b.seq) else { return };
        if seq.is_some_and(|s| s != out) {
            return;
        }
        self.sync_resync("the server refused a change as stale");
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
        self.notify_fmt("Simultaneous editing stopped: {why}. Reopen the document.", &[("why", why)]);
    }

    /// The bytes of the room's saved copy, the revision they hold and their meta, for a save the host asked for
    /// (`request-bytes` `save`). `Err("unconfirmed")` while this side has edits the server has not confirmed (the
    /// server asks again later); `None` when the document does not take part.
    pub(crate) fn sync_snapshot(&mut self, doc: DocId) -> Option<Result<Snapshot, String>> {
        if self.sync_doc() != Some(doc) {
            return None;
        }
        if !self.sync.ready || self.sync.rewriting || self.sync.rewrite_wanted.is_some() {
            return Some(Err("unconfirmed".into()));
        }
        if !self.sync_starved() {
            self.sync_take_local();
        }
        let client = self.sync.client.as_ref()?;
        if client.has_pending() || self.sync_starved() {
            return Some(Err("unconfirmed".into()));
        }
        let rev = client.rev();
        let meta = self.sync_meta_value(doc);
        let made = self.session.sync_save_bytes(doc).map_err(|e| e.to_string());
        Some(made.map(|bytes| {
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
        if let Some(why) = self.session.sync_take_rewrite(doc) {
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

    /// Hold back what cannot go now: every edit while a rewrite is on its way or no ids can be had, else rewrites
    /// while something is unconfirmed (a rewrite would carry it into the room's copy before the server took it).
    fn sync_set_hold(&mut self, doc: DocId) {
        let s = &self.sync;
        let pending = s.client.as_ref().is_some_and(SyncClient::has_pending);
        let hold = if s.rewrite_wanted.is_some() || s.rewriting {
            SyncHold::Everything(tl!("the whole document is being changed for everyone").to_string())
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
            let mut p = Page::new();
            p.open(bytes, own, true);
            p.send(json!({ "type": "pdfcraft:collab-sync-state", "rev": rev, "reset": false, "floor": rev }));
            let lease = p.took("collab-id-lease");
            assert_eq!(lease.len(), 1, "one lease request");
            assert_eq!(lease[0].0["n"], LEASE);
            p.send(json!({ "type": "pdfcraft:collab-ids", "from": from, "count": LEASE }));
            p
        }
    }

    /// The server's order: `changed` (a `collab-changed` of the page `from`) as revision `rev`, to everyone.
    fn serve(pages: &mut [&mut Page], from: usize, changed: &Value, rev: u64) {
        for (i, p) in pages.iter_mut().enumerate() {
            let own = i == from;
            p.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": rev, "baseRev": changed["baseRev"], "own": own, "seq": changed["seq"], "data": changed["data"] }], "floor": 0 }));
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
        assert!(!matches!(a.hold(), SyncHold::Everything(_)), "edits are no longer held for the answer");
    }

    #[test]
    fn a_snapshot_waits_for_confirmation_and_carries_its_revision_and_meta() {
        use crate::{BytesPurpose, BytesReply, BytesRequest};
        let replies: Rc<RefCell<Vec<BytesReply>>> = Rc::default();
        let mut a = Page::joined(pdf(2), Ownership::default(), 3, 1000);
        let sink = replies.clone();
        a.h.state_mut().host_bytes = Some(Box::new(move |r| {
            sink.borrow_mut().push(r.clone());
            Ok(())
        }));
        let ask = |a: &mut Page, id: &str| {
            a.h.state().bytes_inbox.lock().unwrap().push(BytesRequest { id: id.into(), purpose: BytesPurpose::Save });
            a.h.run_steps(2);
        };
        assert!(a.edit(Edit::DeletePages { pages: vec![0] }));
        let sent = a.took("collab-changed").remove(0).0;
        ask(&mut a, "r1");
        assert!(matches!(&replies.borrow()[0], BytesReply::Failed { reason, .. } if reason == "unconfirmed"));
        a.send(json!({ "type": "pdfcraft:collab-apply", "changes": [{ "rev": 4, "baseRev": 3, "own": true, "seq": sent["seq"], "data": sent["data"] }] }));
        ask(&mut a, "r2");
        let BytesReply::Bytes { collab: Some((rev, meta)), .. } = &replies.borrow()[1] else { panic!("{:?}", replies.borrow()[1]) };
        assert_eq!(*rev, 4);
        assert_eq!(meta["pages"], json!(["2"]), "the copy names its pages as the room does");
        let metas = a.took("collab-meta");
        assert_eq!(metas.len(), 1);
        assert_eq!(&metas[0].0["meta"], meta);
        // Not this side's save: nothing is marked saved.
        assert!(a.h.state().session.get(a.doc()).unwrap().dirty);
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
