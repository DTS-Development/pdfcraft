//! Concurrent editing (`sync` mode): the document's state as keyed registers, a diff that turns
//! the user's edits into register changes, and the application of other people's changes outside
//! the edit pipeline. First slice: form field values (key `field:<fully qualified name>`).
//!
//! The model stays what it is (an object graph with undo snapshots). After every edit, undo and
//! redo [`Session::take_sync_ops`] compares each key's value with what it last handed out and
//! returns only the keys that differ. A remote change ([`Session::sync_apply`]) is written into the
//! working document and into every undo and redo state, with no undo step and no dirty flag, so
//! undo never takes back what someone else did (the same way `annot_sync` treats annotations).
//! Keys are meaningful names, never object numbers: those differ between clients.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_forms::{FieldKind, FieldValue};

use crate::{DocId, Document, EditError, Scope, Session};

/// One change of a register, the shared crate's op: `value` of `None` deletes the key. A field's
/// value is a JSON string every client reads the same way (see [`encode_field`]).
pub type SyncReg = craft_collab_ot::reg::RegOp;

/// One change handed out or taken in: a register or a page-order step.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SyncOp {
    Reg(SyncReg),
    /// The order of the pages, as a list of page ids (see [`page_ids`]).
    Pages(craft_collab_ot::seq::SeqOp),
    /// New text for a line or a paragraph (see [`crate::sync_lines`]).
    Text(crate::sync_lines::TextOp),
}

/// What the document handed out so far, per key, and the generation it was compared at.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeySync {
    /// The confirmed copy a page keeps beside the one shown (nobody looks at it): changes skip the refresh.
    pub(crate) mirror: bool,
    pub(crate) last: BTreeMap<String, String>,
    pub(crate) seen: u64,
    /// Ids of the pages the file came with, by page object; they never change and are never reused.
    pub(crate) base_ids: BTreeMap<pdfcraft_cos::ObjRef, u64>,
    /// The ids for what is made in this session (pages, added items, paragraph seeds): ranges the server leases.
    pub(crate) ids: Ids,
    /// The text of the pages whose lines are tracked, by page id (built when a page's text is first edited).
    pub(crate) lines: BTreeMap<u64, crate::sync_lines::PageLines>,
    /// The page order as last handed out.
    last_order: Vec<u64>,
    /// Changes found by a take that [`Session::sync_apply`] had to make first, for the next take.
    pub(crate) stash: Vec<SyncOp>,
    /// Each page's `/Contents` entry as of the last look: a change of what the page draws besides its text is
    /// found by comparing the old and the new one (see [`pdfcraft_edit::contents_shape`]).
    pub(crate) contents: BTreeMap<u64, (pdfcraft_cos::Object, Vec<u8>)>,
    /// Lines the user's text edits removed as copies of what they edited (page id, their ids): the next
    /// take tells them as deletions.
    pub(crate) dropped: Vec<(u64, Vec<u64>)>,
    /// The page objects seen at the last look: a copy of a page (Duplicate) is one that is not among them
    /// and carries the id of the original.
    known_pages: std::collections::BTreeSet<pdfcraft_cos::ObjRef>,
    /// Why this side could not follow a remote change (a step that did not fit): set while the rest of the
    /// batch is applied, then reported once as a `resync` error.
    pub(crate) desync: Option<String>,
    /// A change made here that the others cannot be told (see [`Session::sync_take_gap`]).
    pub(crate) gap: Option<String>,
    /// An edit that rewrote the whole document (redaction, sanitizing, flattening, protection, PDF/A,
    /// a signature) and was not yet reported (see [`Session::sync_take_rewrite`]).
    pub(crate) rewrite: Option<String>,
    /// A rewrite was reported: nothing is handed out until the document is tracked again from the new copy.
    pub(crate) rewriting: bool,
    /// What the host holds back for now (see [`Session::sync_hold`]).
    pub(crate) hold: SyncHold,
    /// The last undo or redo changed nothing the others see (see [`Session::sync_take_empty_step`]).
    empty_step: bool,
    /// The labels of the edits that rewrote the document: undoing or redoing one is a rewrite too.
    pub(crate) rewrite_labels: std::collections::BTreeSet<String>,
    /// Whether the document needed a full rewrite at the last look (a change of it is a rewrite too: undo).
    rw_flags: bool,
    /// Every page id that has stood in the list: an id comes in once (undoing a delete brings the page back
    /// under a new id), which is what the list steps rely on.
    ever: std::collections::BTreeSet<u64>,
    /// Pages' content by SHA-256 (lowercase hex): what an insert step points at. Kept for the session.
    pub(crate) blobs: BTreeMap<String, std::sync::Arc<Vec<u8>>>,
    /// The blob each font this side made went out as, by the font's hash: the font is not exported again.
    pub(crate) font_blobs: BTreeMap<String, String>,
    /// Hashes made here and not yet taken by the host for upload.
    pub(crate) outgoing: Vec<String>,
    /// The keys of the added items the file came with (see [`crate::sync_items`]).
    pub(crate) items: crate::sync_items::Keys,
    /// Which blob holds a picture of an added item, by the picture's content hash.
    pub(crate) item_blobs: BTreeMap<String, String>,
    /// The pictures' blobs already handed to the host for upload.
    pub(crate) sent: std::collections::BTreeSet<String>,
    /// The content hashes of the pictures the pages drew at the start: the room has them (see [`crate::sync_objs`]).
    pub(crate) obj_base: std::collections::BTreeSet<String>,
    /// Which blob holds a page's picture, by the picture's content hash.
    pub(crate) obj_blobs: BTreeMap<String, String>,
    /// The names a page's pictures keep once a picture deleted here is gone (see [`crate::sync_objs::names_after_delete`]).
    pub(crate) obj_pending: Option<crate::sync_objs::Pending>,
    /// The pictures' content hashes taken so far (see [`crate::sync_objs::Hashes`]).
    pub(crate) obj_hashes: crate::sync_objs::Hashes,
}

/// Ids below this belong to the pages the file came with (position + 1); the rest are leased.
pub const FIRST_LEASED_ID: u64 = 1 << 32;
const PAGE_ID: &[u8] = b"PpmPid";

/// Where the dry ids start (see [`Ids::take`]): far above any range the server leases (those stay below 2^32).
const DRY_IDS: u64 = 1 << 40;

/// The ids this side hands out for what it makes: the ranges the server leased, used in order. A test or a
/// single editor starts with one range without an end ([`Session::sync_keys_start_at`]).
#[derive(Clone, Debug, Default)]
pub(crate) struct Ids {
    next: u64,
    end: u64,
    more: std::collections::VecDeque<(u64, u64)>,
    /// Ids taken while no leased one was left.
    dry: u64,
}

impl KeySync {
    /// The page order as last handed out.
    pub(crate) fn last_order(&self) -> &[u64] {
        &self.last_order
    }
}

impl Ids {
    fn from(first: u64) -> Self {
        Ids { next: first, end: u64::MAX, ..Default::default() }
    }

    /// The next id. With none left it hands out one no lease gives (above [`DRY_IDS`]) and counts it: the
    /// change that took it is told as a gap (another side may hand out the same one), see [`Self::take_dry`].
    pub(crate) fn take(&mut self) -> u64 {
        loop {
            if self.next < self.end {
                self.next += 1;
                return self.next - 1;
            }
            match self.more.pop_front() {
                Some((from, count)) => (self.next, self.end) = (from, from + count),
                None => {
                    self.dry += 1;
                    return DRY_IDS + self.dry;
                }
            }
        }
    }

    /// How many ids were handed out without a lease since the last call.
    fn take_dry(&mut self) -> u64 {
        std::mem::take(&mut self.dry)
    }

    fn add(&mut self, from: u64, count: u64) {
        if count > 0 {
            self.more.push_back((from, count));
        }
    }

    fn left(&self) -> u64 {
        (self.end - self.next).saturating_add(self.more.iter().map(|(_, c)| *c).sum())
    }
}
/// The id of the page that stands in while a batch has deleted every page and not yet put others in.
const STAND_IN: u64 = 1 << 62;

/// The id of the page `obj`: its `/PpmPid` when it has one (a page made in this session), else the one
/// the file's page got at the start. `None` for a page seen for the first time.
pub(crate) fn page_id(cos: &pdfcraft_cos::Document, page: &pdfcraft_model::Page, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>) -> Option<u64> {
    page.dict.get(PAGE_ID).and_then(|o| cos.resolve(o).as_int()).and_then(|n| u64::try_from(n).ok()).or_else(|| base.get(&page.obj).copied())
}

/// The page ids in order, with `None` where a page has no id yet.
pub(crate) fn page_ids(cos: &pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>) -> Vec<Option<u64>> {
    pdfcraft_model::pages(cos).iter().map(|p| page_id(cos, p, base)).collect()
}

/// Where a step is applied in `sync_put_inner`'s order of passes.
fn pass_rank(op: &SyncOp) -> u8 {
    match op {
        SyncOp::Pages(_) => 0,
        SyncOp::Text(_) => 1,
        SyncOp::Reg(r) if r.key.starts_with(crate::sync_annots::PREFIX) => 3,
        SyncOp::Reg(r) if r.key.starts_with(crate::sync_items::PREFIX) => 4,
        SyncOp::Reg(r) if r.key.starts_with(crate::sync_deco::PREFIX) => 5,
        SyncOp::Reg(r) if r.key.starts_with(crate::sync_objs::PREFIX) => 6,
        SyncOp::Reg(_) => 2,
    }
}

/// Where a page goes in `here` (another state's pages): after the nearest of the pages `before` it that `here` has, or
/// first.
fn place_after(before: &[Option<u64>], here: &[Option<u64>]) -> usize {
    before.iter().rev().filter(|p| p.is_some()).find_map(|p| here.iter().position(|x| x == p)).map_or(0, |k| k + 1)
}

/// Remove the stand-in page once another page is there. Every side does the same, so the sides agree: when
/// two people delete the last pages between them, all end with the same one blank page, and it goes as soon
/// as a page comes (the list the steps work on never holds it).
fn drop_stand_in(editor: &mut crate::Editor, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>) {
    let ids = page_ids(&editor.cos, base);
    if ids.len() > 1
        && let Some(k) = ids.iter().position(|x| *x == Some(STAND_IN))
    {
        let _ = pdfcraft_organize::delete_pages(&mut editor.cos, &[k]);
    }
}

/// An undo or redo of `label`: a step that rewrote the document is a rewrite again. `before` is the document
/// the step left (the lines' ids are carried over to the one it brought back).
/// The end of the reason [`Session::sync_take_rewrite`] gives for an undo or redo that rewrites the whole document.
pub const HISTORY_REWRITE: &str = " was undone or redone";

pub(crate) fn note_history_rewrite(doc: &mut Document, label: &crate::Label, before: Option<&pdfcraft_cos::Document>) {
    if let Some(st) = doc.keysync.as_mut() {
        let text = label.to_string();
        if st.rewrite_labels.contains(&text) {
            st.rewrite.get_or_insert_with(|| format!("{text}{HISTORY_REWRITE}"));
            if let (Some(before), Some(editor)) = (before, doc.editor.as_ref()) {
                crate::sync_lines::carry_over(st, before, &editor.cos);
            }
        }
    }
}

/// What a page in a room refuses for now, with the reason the user sees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncHold {
    #[default]
    Nothing,
    /// Edits that rewrite the whole document (and the undo or redo of one): this side has edits the server has not
    /// confirmed yet, which a rewrite would carry into the room's new document as well.
    Rewrites(String),
    /// Every edit: the document is about to be replaced (a rewrite waits for the server's answer).
    Everything(String),
}

/// Refuse an edit (an undo or redo, a signature) when the host holds it back (see [`Session::sync_hold`]);
/// `rewrites`: it rewrites the whole document.
pub(crate) fn check_hold(doc: &Document, rewrites: bool) -> Result<(), crate::EditError> {
    match doc.keysync.as_ref().map_or(&doc.sync_wait, |st| &st.hold) {
        SyncHold::Everything(why) => Err(crate::EditError::Invalid(why.clone())),
        SyncHold::Rewrites(why) if rewrites => Err(crate::EditError::Invalid(why.clone())),
        _ => Ok(()),
    }
}

/// Whether undoing or redoing the step `label` rewrites the whole document.
pub(crate) fn step_rewrites(doc: &Document, label: Option<&crate::Label>) -> bool {
    doc.keysync.as_ref().zip(label).is_some_and(|(st, l)| st.rewrite_labels.contains(&l.to_string()))
}

/// Whether `edit` rewrites the whole document (it cannot go as steps: the room starts again from the result).
pub(crate) fn rewrites_document(edit: &crate::Edit) -> bool {
    use crate::Edit::*;
    match edit {
        ApplyRedactions { .. }
        | AddHeaderFooter { .. }
        | AddWatermark { .. }
        | AddBackground { .. }
        | RemoveMarks { .. }
        | RemoveHidden { .. }
        | Sanitize
        | XfaToStatic
        | Flatten { .. }
        | FlattenFillSign
        | Protect(_)
        | RemoveProtection
        | ConvertPdfA { .. } => true,
        Batch { edits, .. } => edits.iter().any(rewrites_document),
        _ => false,
    }
}

/// The steps that turn the page order `old` into `new` (both without repeats): deletes of what is gone
/// (highest first), then, front to back, a move for a page that is elsewhere or an insert for a new one.
/// Every step is in the coordinates of the list after the steps before it.
pub fn order_ops(old: &[u64], new: &[u64]) -> Vec<craft_collab_ot::seq::SeqOp> {
    use craft_collab_ot::seq::SeqOp;
    let keep: std::collections::HashSet<u64> = new.iter().copied().collect();
    let mut work: Vec<u64> = old.to_vec();
    let mut out = Vec::new();
    for i in (0..work.len()).rev() {
        if !keep.contains(&work[i]) {
            out.push(SeqOp::Del { i, id: work[i] });
            work.remove(i);
        }
    }
    for (t, &id) in new.iter().enumerate() {
        if work.get(t) == Some(&id) {
            continue;
        }
        match work.iter().position(|&x| x == id) {
            Some(f) => {
                out.push(SeqOp::Mov { id, from: f, to: t });
                let e = work.remove(f);
                work.insert(t, e);
            }
            None => {
                out.push(SeqOp::Ins { i: t, id, v: serde_json::Value::Null });
                work.insert(t, id);
            }
        }
    }
    out
}

const FIELD: &str = "field:";
const SEP: char = '\u{1f}';

/// A field's value as one string: `t<text>`, `c1`/`c0`, `r<state>` or `n` (none selected),
/// `l<value>␟<value>...`. `None` for what is not shared (push buttons, signatures, read-only).
fn encode_field(f: &pdfcraft_forms::Field) -> Option<String> {
    if f.read_only() {
        return None;
    }
    Some(match f.kind {
        FieldKind::Text => format!("t{}", f.value.first().map_or("", String::as_str)),
        FieldKind::CheckBox => if f.value.is_empty() { "c0" } else { "c1" }.to_string(),
        FieldKind::Radio => f.value.first().map_or_else(|| "n".to_string(), |v| format!("r{v}")),
        FieldKind::Combo | FieldKind::List => format!("l{}", f.value.join(&SEP.to_string())),
        FieldKind::PushButton | FieldKind::Signature => return None,
    })
}

fn decode_field(s: &str) -> Option<FieldValue> {
    let mut chars = s.chars();
    let tag = chars.next()?;
    let rest = chars.as_str();
    Some(match tag {
        't' => FieldValue::Text(rest.to_string()),
        'c' => FieldValue::Check(rest == "1"),
        'r' => FieldValue::Radio(Some(rest.to_string())),
        'n' => FieldValue::Radio(None),
        'l' => FieldValue::Choice(if rest.is_empty() { Vec::new() } else { rest.split(SEP).map(str::to_string).collect() }),
        _ => return None,
    })
}

/// Every shared key of `cos` with its value.
fn read_keys(cos: &pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>, annots: bool) -> BTreeMap<String, String> {
    let mut keys: BTreeMap<String, String> =
        pdfcraft_forms::fields(cos).iter().filter_map(|f| encode_field(f).map(|v| (format!("{FIELD}{}", f.name), v))).collect();
    // The turn of each page that has an id (a page just made has none until the next take names it).
    for p in pdfcraft_model::pages(cos) {
        if let Some(id) = page_id(cos, &p, base) {
            let turn = p.dict.get(b"Rotate").and_then(|r| cos.resolve(r).as_f64()).map_or(0, |r| (r as i64).rem_euclid(360));
            keys.insert(format!("page:{id}:rot"), turn.to_string());
        }
    }
    // With annotSync on the host's database owns the annotations.
    if annots {
        keys.extend(crate::sync_annots::read(cos, None));
    }
    keys
}

/// Put the turn `deg` on the page with `id`, when the document has it.
fn set_turn(cos: &mut pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>, id: u64, deg: i64) {
    let target = pdfcraft_model::pages(cos).into_iter().find(|p| page_id(cos, p, base) == Some(id)).map(|p| p.obj);
    if let Some(obj) = target {
        let _ = cos.update_dict(obj, |d| d.set(b"Rotate".to_vec(), pdfcraft_cos::Object::Int(deg)));
    }
}

/// Registers meet registers and page steps meet page steps; the two kinds do not touch each other (a turn
/// of a page that was deleted is skipped when it is applied).
impl craft_collab_ot::core::Transform for SyncOp {
    fn transform(&self, other: &Self, a_first: bool) -> Vec<Self> {
        match (self, other) {
            (SyncOp::Reg(a), SyncOp::Reg(b)) => a.transform(b, a_first).into_iter().map(SyncOp::Reg).collect(),
            (SyncOp::Pages(a), SyncOp::Pages(b)) => a.transform(b, a_first).into_iter().map(SyncOp::Pages).collect(),
            (SyncOp::Text(a), SyncOp::Text(b)) => a.transform(b, a_first).into_iter().map(SyncOp::Text).collect(),
            _ => vec![self.clone()],
        }
    }
}

/// The name of a blob: SHA-256 of its bytes, lowercase hex (64 characters).
/// The lines of a page that is gone are not followed any more: a deleted page's id is never given again (a page back
/// after it was deleted gets a new one), so nothing can name them, and the meta tells only the pages the document has.
fn forget_deleted_pages(st: &mut KeySync) {
    let live: std::collections::BTreeSet<u64> = st.last_order.iter().copied().collect();
    st.lines.retain(|pid, _| *pid == STAND_IN || live.contains(pid));
}

pub fn blob_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The blob hashes the steps point at (for the batch's top-level `blobs`).
pub fn blob_refs(ops: &[SyncOp]) -> Vec<String> {
    let mut out: Vec<String> = ops
        .iter()
        .flat_map(|o| match o {
            SyncOp::Pages(craft_collab_ot::seq::SeqOp::Ins { v, .. }) => v.as_str().map(str::to_string).into_iter().collect::<Vec<_>>(),
            SyncOp::Text(t) => crate::sync_lines::blobs_of(t),
            SyncOp::Reg(r) if r.key.starts_with(crate::sync_items::PREFIX) => {
                r.value.as_ref().and_then(|v| v.as_str()).and_then(crate::sync_items::blob_of).into_iter().collect()
            }
            SyncOp::Reg(r) if r.key.starts_with(crate::sync_objs::PREFIX) => {
                r.value.as_ref().and_then(|v| v.as_str()).and_then(crate::sync_objs::blob_of).into_iter().collect()
            }
            _ => Vec::new(),
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Told when a received change dropped older undo steps: they would have taken it back (an edit of the same lines),
/// or writing it into them went past the budget of a step (see `sync_lines`). Known by this text (the host says it
/// in the interface language).
pub const UNDO_DROPPED: &str = "동시 편집 중이라 오래된 실행 취소 기록 일부를 지웠습니다";

/// Told when an undo or redo of this user's page content changed nothing: someone else wrote over all of it later
/// (a line is written whole, so their text stays). The step is used up all the same. Known by this text, as grid's.
pub const UNDO_NOTHING: &str = "되돌릴 편집을 다른 사람이 이미 바꿔 되돌리지 않았습니다";

/// Before an undo or redo step: what changed before it is told first, so the step's own changes stand apart.
pub(crate) fn tell_before_step(doc: &mut Document) {
    if doc.keysync.is_none() {
        return;
    }
    let told = Session::diff_sync(doc);
    if let Some(st) = doc.keysync.as_mut() {
        st.stash.extend(told);
        st.empty_step = false;
    }
}

/// After an undo or redo step of page content that other people's changes came into since it was put on its list
/// (`judged`): whether it hands the others nothing (see [`UNDO_NOTHING`]). A step nothing came into is not judged: what
/// hands out nothing there is this side's own (an edit that changed nothing, or one not told as steps), not someone
/// else's. A rewrite is told otherwise, and comments and form values go by their own channel: those are not judged.
///
/// (The mark is broad: any change received, on any page or of any kind, marks every step. So a step of this side's
/// own that changed nothing, taken after something came in, is told as if someone else's change had taken it back.
/// The view does not make such steps: it does not write a line with the text it has.)
pub(crate) fn note_step(doc: &mut Document, judged: bool) {
    if doc.keysync.is_none() {
        return;
    }
    let told = Session::diff_sync(doc);
    if let Some(st) = doc.keysync.as_mut() {
        st.empty_step = judged && told.is_empty() && st.rewrite.is_none() && !st.rewriting;
        st.stash.extend(told);
    }
}

impl Session {
    /// Blobs made here since the last call, for the host to upload (`blob-put`) before it sends the
    /// steps that point at them.
    pub fn take_sync_blobs(&mut self, id: DocId) -> Vec<(String, std::sync::Arc<Vec<u8>>)> {
        let Some(st) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.keysync.as_mut()) else { return Vec::new() };
        std::mem::take(&mut st.outgoing).into_iter().filter_map(|h| st.blobs.get(&h).map(|b| (h, b.clone()))).collect()
    }

    /// The bytes of a blob this document has (made here or come from the room).
    pub fn sync_blob(&self, id: DocId, hash: &str) -> Option<std::sync::Arc<Vec<u8>>> {
        self.docs.iter().find(|d| d.id == id)?.keysync.as_ref()?.blobs.get(hash).cloned()
    }

    /// A blob the host fetched (`blob-get`). Refused when the bytes do not hash to `hash`.
    pub fn sync_blob_put(&mut self, id: DocId, hash: &str, bytes: impl Into<std::sync::Arc<Vec<u8>>>) -> Result<(), EditError> {
        let st = self.doc_mut(id)?.keysync.as_mut().ok_or_else(|| EditError::Invalid("the document is not tracked for concurrent editing".into()))?;
        if st.blobs.contains_key(hash) {
            return Ok(());
        }
        let bytes = bytes.into();
        if blob_hash(&bytes) != hash {
            return Err(EditError::Invalid("the blob does not match its hash".into()));
        }
        st.blobs.insert(hash.to_string(), bytes);
        Ok(())
    }

    /// The blobs `ops` point at that this side does not have yet: fetch them and call
    /// [`Self::sync_blob_put`] before [`Self::sync_apply`].
    pub fn sync_missing_blobs(&self, id: DocId, ops: &[SyncOp]) -> Vec<String> {
        let have = self.docs.iter().find(|d| d.id == id).and_then(|d| d.keysync.as_ref());
        blob_refs(ops).into_iter().filter(|h| !have.is_some_and(|st| st.blobs.contains_key(h))).collect()
    }

    /// Start tracking `id` for concurrent editing from the document as it is: nothing in it is
    /// handed out. Calling it again starts over from the current state.
    pub fn sync_keys_start(&mut self, id: DocId) -> Result<(), EditError> {
        self.sync_keys_start_at(id, FIRST_LEASED_ID)
    }

    /// [`Self::sync_keys_start`] with the first id the server leased for pages made here.
    pub fn sync_keys_start_at(&mut self, id: DocId, first_id: u64) -> Result<(), EditError> {
        self.sync_keys_start_meta(id, first_id, None)
    }

    /// The meta that goes with this side's saved copy ([`Self::save_bytes`]): the ids of the text lines
    /// (nothing in the file carries them, so a signed file stays as it is). `None` when there is nothing to
    /// tell: everything is still named by its place. Whoever opens that copy passes it to
    /// [`Self::sync_keys_start_meta`]; none means the copy is the first document and counts from 1.
    ///
    /// It describes the document [`Self::save_bytes`] writes right now, edits not yet handed out included
    /// (they are told first, so the lines' ids and texts are those of the bytes). The host that wants the
    /// room's confirmed document takes both from a side that holds no unconfirmed edit.
    pub fn sync_meta(&mut self, id: DocId) -> Option<String> {
        let doc = self.doc_mut(id).ok()?;
        let told = Session::diff_sync(doc);
        let st = doc.keysync.as_mut()?;
        st.stash.extend(told);
        crate::sync_lines::meta_of(st)
    }

    /// [`Self::sync_keys_start_at`] for a copy the room saved: `meta` is what [`Self::sync_meta`] gave then.
    pub fn sync_keys_start_meta(&mut self, id: DocId, first_id: u64, meta: Option<&str>) -> Result<(), EditError> {
        self.sync_keys_track(id, Ids::from(first_id), meta)
    }

    /// [`Self::sync_keys_start_meta`] for a page in a room: no id is handed out until the server leases a range
    /// ([`Self::sync_add_ids`]). Take nothing ([`Self::take_sync_ops`]) while [`Self::sync_ids_left`] is low: what
    /// the user does stays in the document and is told once ids are here.
    pub fn sync_keys_open(&mut self, id: DocId, meta: Option<&str>) -> Result<(), EditError> {
        self.sync_keys_track(id, Ids::default(), meta)
    }

    /// Make `id` the confirmed copy a page keeps beside the one shown: it only takes the server's changes and is never
    /// shown, so they go in without reading the document again for the view (its pages, fields and links).
    pub fn sync_mirror(&mut self, id: DocId) {
        if let Some(st) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.keysync.as_mut()) {
            st.mirror = true;
        }
    }

    /// The refresh after a change from the room: none for a mirror (see [`Self::sync_mirror`]).
    pub(crate) fn sync_refresh(doc: &mut Document, scope: Scope) -> Result<(), EditError> {
        if doc.keysync.as_ref().is_some_and(|st| st.mirror) {
            return Ok(());
        }
        Session::refresh_scoped(doc, scope)
    }

    /// Hold back edits for now (see [`SyncHold`]); [`SyncHold::Nothing`] lets them through again. Also before the
    /// document is tracked: an edit made before it joins the room would be part of what tracking starts from, and
    /// never reach the others.
    pub fn sync_hold(&mut self, id: DocId, hold: SyncHold) {
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            match d.keysync.as_mut() {
                Some(st) => st.hold = hold,
                None => d.sync_wait = hold,
            }
        }
    }

    /// What [`Self::sync_hold`] holds back now.
    pub fn sync_hold_now(&self, id: DocId) -> SyncHold {
        self.docs.iter().find(|d| d.id == id).map(|d| d.keysync.as_ref().map_or(&d.sync_wait, |st| &st.hold).clone()).unwrap_or_default()
    }

    /// A whole-document rewrite (or its undo or redo) was found and the document has not been opened again since:
    /// until it is, edits are not told as steps (see [`Self::sync_take_rewrite`]).
    pub fn sync_rewriting(&self, id: DocId) -> bool {
        self.docs.iter().find(|d| d.id == id).and_then(|d| d.keysync.as_ref()).is_some_and(|st| st.rewriting || st.rewrite.is_some())
    }

    /// What the person should be told since last asked (a status-bar notice each): so far only [`UNDO_DROPPED`].
    pub fn sync_take_notices(&mut self, id: DocId) -> Vec<&'static str> {
        let Some(editor) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.editor.as_mut()) else { return Vec::new() };
        if std::mem::take(&mut editor.states_dropped) { vec![UNDO_DROPPED] } else { Vec::new() }
    }

    /// Whether the last undo or redo changed nothing the others see ([`UNDO_NOTHING`]); asked once after it.
    pub fn sync_take_empty_step(&mut self, id: DocId) -> bool {
        self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.keysync.as_mut()).is_some_and(|st| std::mem::take(&mut st.empty_step))
    }

    /// A range of ids the server leased (`from`, `count`), used after the ones already given.
    pub fn sync_add_ids(&mut self, id: DocId, from: u64, count: u64) {
        if let Some(st) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.keysync.as_mut()) {
            st.ids.add(from, count);
        }
    }

    /// How many leased ids are left (0 when the document is not tracked).
    pub fn sync_ids_left(&self, id: DocId) -> u64 {
        self.docs.iter().find(|d| d.id == id).and_then(|d| d.keysync.as_ref()).map_or(0, |st| st.ids.left())
    }

    /// The largest id below 2^32 the tracked document names something by (pages, added items, pictures, the seeds of
    /// line ids): a lease must start above it (`minFrom`).
    pub fn sync_max_id(&self, id: DocId) -> u64 {
        let Some(st) = self.docs.iter().find(|d| d.id == id).and_then(|d| d.keysync.as_ref()) else { return 0 };
        let keys = st.last.keys().filter_map(|k| {
            let rest = k.strip_prefix(crate::sync_items::PREFIX).or_else(|| k.strip_prefix(crate::sync_objs::PREFIX))?;
            rest.split(':').nth(1)?.parse::<u64>().ok()
        });
        let seeds = st.lines.values().flat_map(|t| t.ids.iter()).filter(|i| *i >> 63 == 1).map(|i| (i >> 12) & ((1 << 50) - 1));
        st.ever.iter().copied().chain(keys).chain(seeds).filter(|i| *i < 1 << 32).max().unwrap_or(0)
    }

    fn sync_keys_track(&mut self, id: DocId, ids: Ids, meta: Option<&str>) -> Result<(), EditError> {
        let doc = self.doc_mut(id)?;
        let editor = doc.editor.as_mut().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        let pages = pdfcraft_model::pages(&editor.cos);
        // A file that already carries ids (a saved copy of a session) keeps them; the rest count from 1, unless the
        // room's meta names them (pages the file came with were deleted or moved before the copy was saved).
        let mut bad: Vec<String> = Vec::new();
        let named = meta.and_then(|m| crate::sync_lines::pages_from_meta(m, pages.len(), &mut bad));
        let base_ids: BTreeMap<_, _> = pages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.obj, page_id(&editor.cos, p, &BTreeMap::new()).or_else(|| named.as_ref().map(|n| n[i])).unwrap_or(i as u64 + 1)))
            .collect();
        // The room's meta names the text lines (only where the page's text is still the one it was made for).
        let (lines, bad_lines) = meta.map(|m| crate::sync_lines::lines_from_meta(&editor.cos, &base_ids, m)).unwrap_or_default();
        bad.extend(bad_lines);
        // Ids that do not fit the copy would leave this side naming lines differently from the others: say so
        // (the host asks the room for a fresh saved copy) rather than count from 1 quietly.
        let mismatch = (!bad.is_empty()).then(|| format!("meta-mismatch: {}", bad.join("; ")));
        let last_order: Vec<u64> = pages.iter().map(|p| base_ids[&p.obj]).collect();
        // The entry and what it draws besides text, kept because the streams the entry names can be freed (and their numbers reused) by later edits.
        let contents: BTreeMap<u64, (pdfcraft_cos::Object, Vec<u8>)> = pages.iter().filter_map(|p| { let c = p.dict.get(b"Contents")?.clone(); let shape = pdfcraft_edit::contents_shape(&editor.cos, &c); Some((base_ids[&p.obj], (c, shape))) }).collect();
        let mut last = read_keys(&editor.cos, &base_ids, doc.sync.is_none());
        let mut blobs = doc.keysync.take().map(|k| k.blobs).unwrap_or_default();
        let items = crate::sync_items::base_keys(&editor.cos);
        let mut item_blobs = BTreeMap::new();
        last.extend(crate::sync_items::read(
            &editor.cos,
            &base_ids,
            &items,
            &mut crate::sync_items::Pictures { blobs: &mut blobs, made: &mut item_blobs },
        ));
        last.extend(crate::sync_deco::read(&editor.cos, &base_ids));
        let mut obj_hashes = Default::default();
        let obj_base = crate::sync_objs::base_contents(&editor.cos, &mut obj_hashes);
        let mut obj_blobs = BTreeMap::new();
        last.extend(crate::sync_objs::read(
            &editor.cos,
            &base_ids,
            &mut crate::sync_objs::Blobs { blobs: &mut blobs, made: &mut obj_blobs, base: &obj_base, hashes: &mut obj_hashes, told: None },
            &mut Vec::new(),
        ));
        doc.keysync = Some(KeySync {
            mirror: false,
            last,
            seen: doc.generation,
            base_ids,
            ids,
            ever: last_order.iter().copied().collect(),
            last_order,
            stash: Vec::new(),
            contents,
            dropped: Vec::new(),
            desync: None,
            gap: mismatch,
            rewrite: None,
            rewriting: false,
            empty_step: false,
            rewrite_labels: Default::default(),
            // What was held before tracking holds on until the host says otherwise.
            hold: std::mem::take(&mut doc.sync_wait),
            rw_flags: editor.cos.full_save_required() || editor.cos.encryption_changed(),
            lines,
            known_pages: pages.iter().map(|p| p.obj).collect(),
            blobs,
            font_blobs: BTreeMap::new(),
            outgoing: Vec::new(),
            items,
            item_blobs,
            sent: Default::default(),
            obj_base,
            obj_blobs,
            obj_pending: None,
            obj_hashes,
        });
        Ok(())
    }

    /// Why this side's text cannot be sent as steps, once (a change that is not a line or paragraph edit): the
    /// host opens the room's saved copy again (`client.reset`), which drops this side's unconfirmed changes.
    pub fn sync_take_gap(&mut self, id: DocId) -> Option<String> {
        self.doc_mut(id).ok()?.keysync.as_mut()?.gap.take()
    }

    /// Why the whole document was rewritten here (once): the others cannot follow it as steps. The page sends the
    /// copy ([`Self::sync_save_bytes`] with [`Self::sync_meta`]) to the host as the room's new saved copy
    /// (`collab-rewrite`, only with no unconfirmed edits: see [`SyncHold`]); once the server takes it every side opens
    /// it again (`client.reset`). Steps taken before the edit were already handed out. Nothing is handed out by
    /// [`Self::take_sync_ops`] from now on, until [`Self::sync_keys_open`] tracks the new copy.
    pub fn sync_take_rewrite(&mut self, id: DocId) -> Option<String> {
        self.doc_mut(id).ok()?.keysync.as_mut()?.rewrite.take()
    }

    /// The registers the user's edits changed since this was last called (also what undo and redo
    /// did). Empty when nothing changed or the document is not tracked.
    pub fn take_sync_ops(&mut self, id: DocId) -> Vec<SyncOp> {
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) else { return Vec::new() };
        let mut out = std::mem::take(&mut doc.keysync.as_mut().map(|s| std::mem::take(&mut s.stash)).unwrap_or_default());
        out.extend(Self::diff_sync(doc));
        out
    }

    /// What changed in `doc` since the last diff (see [`Self::take_sync_ops`]).
    pub(crate) fn diff_sync(doc: &mut Document) -> Vec<SyncOp> {
        let annots = doc.sync.is_none();
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_mut()) else { return Vec::new() };
        if st.seen == doc.generation {
            return Vec::new();
        }
        st.seen = doc.generation;
        // A whole-document rewrite (or its undo) is not told as steps.
        let flags = editor.cos.full_save_required() || editor.cos.encryption_changed();
        if flags != st.rw_flags {
            st.rw_flags = flags;
            st.rewrite.get_or_insert_with(|| "the document was rewritten".into());
        }
        if st.rewrite.is_some() {
            st.rewriting = true;
        }
        if st.rewriting {
            st.gap = None;
            return Vec::new();
        }
        // The pages and their ids, read once (and again only after an id was written).
        let walk = |cos: &pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>| {
            let pages = pdfcraft_model::pages(cos);
            let found: Vec<Option<u64>> = pages.iter().map(|p| page_id(cos, p, base)).collect();
            (pages, found)
        };
        let (mut pages, mut found) = walk(&editor.cos, &st.base_ids);
        // A page that is back after it was deleted (undo, redo) is a new element: it gets a new id.
        {
            let last: std::collections::HashSet<u64> = st.last_order.iter().copied().collect();
            let mut wrote = false;
            for (i, f) in found.iter().enumerate() {
                if let Some(id) = f
                    && !last.contains(id)
                    && st.ever.contains(id)
                {
                    let n = st.ids.take();
                    let _ = editor.cos.update_dict(pages[i].obj, |d| d.set(PAGE_ID.to_vec(), pdfcraft_cos::Object::Int(n as i64)));
                    wrote = true;
                }
            }
            if wrote {
                (pages, found) = walk(&editor.cos, &st.base_ids);
            }
        }
        // A copy of a page carries its original's id: the copy (the one not seen before) gets a new one.
        {
            let mut wrote = false;
            let mut by_id: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
            for (i, f) in found.iter().enumerate() {
                if let Some(id) = f {
                    by_id.entry(*id).or_default().push(i);
                }
            }
            for at in by_id.values().filter(|v| v.len() > 1) {
                let keep = at.iter().copied().find(|i| st.known_pages.contains(&pages[*i].obj)).unwrap_or(at[0]);
                for i in at.iter().copied().filter(|i| *i != keep) {
                    let n = st.ids.take();
                    let _ = editor.cos.update_dict(pages[i].obj, |d| d.set(PAGE_ID.to_vec(), pdfcraft_cos::Object::Int(n as i64)));
                    wrote = true;
                }
            }
            if wrote {
                (pages, found) = walk(&editor.cos, &st.base_ids);
            }
        }
        // A page without an id is new here: it gets the next leased one, written into the page.
        if found.iter().any(Option::is_none) {
            for (p, f) in pages.iter().zip(&found) {
                if f.is_none() {
                    let n = st.ids.take();
                    let _ = editor.cos.update_dict(p.obj, |d| d.set(PAGE_ID.to_vec(), pdfcraft_cos::Object::Int(n as i64)));
                }
            }
        }
        drop_stand_in(editor, &st.base_ids);
        let (pages, found) = walk(&editor.cos, &st.base_ids);
        let order: Vec<u64> = found.iter().copied().flatten().filter(|i| *i != STAND_IN).collect();
        st.known_pages = pages.iter().map(|p| p.obj).collect();
        st.ever.extend(order.iter().copied());
        let mut page_ops = order_ops(&st.last_order, &order);
        // A page that came in carries its content: a one-page PDF (the id is in its page dictionary).
        for op in &mut page_ops {
            if let craft_collab_ot::seq::SeqOp::Ins { id, v, .. } = op {
                let at = found.iter().position(|x| *x == Some(*id));
                if let Some(bytes) = at
                    .and_then(|k| pdfcraft_organize::extract_pages(&editor.cos, &[k]).ok())
                    .and_then(|d| pdfcraft_cos::write_full(&d, &pdfcraft_cos::SaveOptions::default()).ok())
                {
                    // The step names the page's content by hash; the host uploads the bytes as a blob.
                    let hash = blob_hash(&bytes);
                    if st.blobs.insert(hash.clone(), std::sync::Arc::new(bytes)).is_none() {
                        st.outgoing.push(hash.clone());
                    }
                    *v = serde_json::Value::String(hash);
                }
            }
        }
        let before_order = std::mem::replace(&mut st.last_order, order);
        if before_order != st.last_order {
            forget_deleted_pages(st);
        }
        // A picture deleted here: the rest keep their names.
        if let Some(p) = st.obj_pending.take() {
            crate::sync_objs::name_pending(&mut editor.cos, p);
        }
        // An added item made here is named first (its keys go into it).
        crate::sync_items::name_new(&mut editor.cos, &st.items, &mut st.ids);
        let mut now = read_keys(&editor.cos, &st.base_ids, annots);
        now.extend(crate::sync_items::read(
            &editor.cos,
            &st.base_ids,
            &st.items,
            &mut crate::sync_items::Pictures { blobs: &mut st.blobs, made: &mut st.item_blobs },
        ));
        now.extend(crate::sync_deco::read(&editor.cos, &st.base_ids));
        let mut unnamed = Vec::new();
        now.extend(crate::sync_objs::read(
            &editor.cos,
            &st.base_ids,
            &mut crate::sync_objs::Blobs { blobs: &mut st.blobs, made: &mut st.obj_blobs, base: &st.obj_base, hashes: &mut st.obj_hashes, told: Some(&st.last) },
            &mut unnamed,
        ));
        if let Some(i) = unnamed.first() {
            st.gap.get_or_insert(format!("the pictures of page {} cannot be named", i + 1));
        } else if let Some(why) = crate::sync_objs::gap(&editor.cos, &st.base_ids, &before_order, &st.last, &now) {
            st.gap.get_or_insert(why);
        }
        let mut out: Vec<SyncReg> = now
            .iter()
            .filter(|(k, v)| st.last.get(*k) != Some(v))
            .map(|(k, v)| SyncReg::set(k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        // A page's turn is kept for the id even when the page is gone: it comes back with undo, with its turn.
        out.extend(st.last.keys().filter(|k| !now.contains_key(*k) && !k.starts_with("page:")).map(|k| SyncReg::del(k.clone())));
        // The picture a step points at goes up once, before the step.
        for v in out
            .iter()
            .filter(|r| r.key.starts_with(crate::sync_items::PREFIX) || r.key.starts_with(crate::sync_objs::PREFIX))
            .filter_map(|r| r.value.as_ref()?.as_str())
        {
            if let Some(b) = crate::sync_items::blob_of(v).or_else(|| crate::sync_objs::blob_of(v))
                && st.sent.insert(b.clone())
            {
                st.outgoing.push(b);
            }
        }
        let text_ops = crate::sync_lines::diff_text(st, &editor.cos);
        let out: Vec<SyncOp> =
            page_ops.into_iter().map(SyncOp::Pages).chain(text_ops.into_iter().map(SyncOp::Text)).chain(out.into_iter().map(SyncOp::Reg)).collect();
        let kept: Vec<(String, String)> =
            st.last.iter().filter(|(k, _)| k.starts_with("page:") && !now.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        st.last = now;
        st.last.extend(kept);
        // Something was named without a leased id: another side may name something else the same.
        if st.ids.take_dry() > 0 {
            st.gap.get_or_insert_with(|| "ran out of leased ids".to_string());
        }
        out
    }

    /// Other people's changes as [`craft_collab_ot::client::SyncClient::receive`] hands them over
    /// (`Received::local`: already moved past this side's unconfirmed edits). Applied to the working
    /// document and to every undo and redo state; no undo step, no dirty flag, and not handed out again
    /// by [`Self::take_sync_ops`]. An error starting with `resync` means a step did not fit and was skipped (the rest was applied): open the room's saved copy again.
    /// Call [`Self::take_sync_ops`] (and give the result to the client's
    /// `local_edit`) first; a change found here instead is an error. Returns how many changes took effect.
    pub fn sync_apply(&mut self, id: DocId, ops: &[SyncOp]) -> Result<usize, EditError> {
        self.sync_put_ops(id, ops, false)
    }

    /// Put several confirmed changes, in order, in a confirmed copy ([`Self::sync_mirror`]), in as few passes as gives
    /// the same result as one at a time: a pass reads every page (its cost grows with the file, not the change), and
    /// applies page steps, then text, then the registers kind by kind. Changes share a pass while none has a step of a
    /// kind the pass applies before a kind an earlier change in it had; otherwise a new pass starts. What a pass leaves
    /// to take is dropped (a copy has no edits of its own). Returns how many steps took effect.
    pub fn sync_mirror_apply(&mut self, id: DocId, changes: &[Vec<SyncOp>]) -> Result<usize, EditError> {
        if !self.doc_mut(id)?.keysync.as_ref().is_some_and(|st| st.mirror) {
            return Err(EditError::Invalid("not a confirmed copy".into()));
        }
        self.sync_apply_passes(changes, |s, ops| {
            let _ = s.take_sync_ops(id);
            s.sync_apply(id, ops)
        })
    }

    /// [`Self::sync_apply`] for several received changes, in order, in as few passes as gives the same result as one
    /// at a time (the passes of [`Self::sync_mirror_apply`]): each pass reads the pages again and tidies every undo
    /// state, once instead of once per change. Stops at the first pass that fails, with its error.
    pub fn sync_apply_many(&mut self, id: DocId, changes: &[Vec<SyncOp>]) -> Result<usize, EditError> {
        self.sync_apply_passes(changes, |s, ops| s.sync_apply(id, ops))
    }

    fn sync_apply_passes(&mut self, changes: &[Vec<SyncOp>], mut pass_of: impl FnMut(&mut Self, &[SyncOp]) -> Result<usize, EditError>) -> Result<usize, EditError> {
        // The decorations of a pass go in at their last value per key, and a decoration's key counts the equal ones
        // before it on the page: a change that takes up a key an earlier change of the pass did goes in a pass of its
        // own, as it would alone. (Added items and pictures go in step by step, see `sync_items::apply`.)
        let counted = |op: &SyncOp| match op {
            SyncOp::Reg(r) if r.key.starts_with(crate::sync_deco::PREFIX) => Some(r.key.clone()),
            _ => None,
        };
        let mut done = 0;
        let mut pass: Vec<SyncOp> = Vec::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        let mut highest = 0;
        for ops in changes.iter().filter(|o| !o.is_empty()) {
            let (low, high) = ops.iter().map(pass_rank).fold((u8::MAX, 0), |(l, h), r| (l.min(r), h.max(r)));
            let again = ops.iter().filter_map(counted).any(|k| keys.contains(&k));
            if !pass.is_empty() && (low < highest || again) {
                done += pass_of(self, &std::mem::take(&mut pass))?;
                keys.clear();
                highest = 0;
            }
            keys.extend(ops.iter().filter_map(counted));
            pass.extend(ops.iter().cloned());
            highest = highest.max(high);
        }
        if !pass.is_empty() {
            done += pass_of(self, &pass)?;
        }
        Ok(done)
    }

    /// After a reset (the document was opened again from a saved copy), put back the edits the client
    /// dropped: they are applied as the user's own changes, so the next take hands them out again. A
    /// step that no longer fits the new document is skipped. Returns how many took effect.
    pub fn sync_reapply(&mut self, id: DocId, ops: &[SyncOp]) -> Result<usize, EditError> {
        self.sync_put_ops(id, ops, true)
    }

    fn sync_put_ops(&mut self, id: DocId, all: &[SyncOp], own: bool) -> Result<usize, EditError> {
        let done = self.sync_put_inner(id, all, own);
        // The streams the changes replaced, here and in the undo steps they were also put in, are dropped:
        // otherwise every confirmed change from anyone stays in the copy and in each save of it.
        if let Some(editor) = self.doc_mut(id)?.editor.as_mut() {
            for cos in std::iter::once(&mut editor.cos).chain(editor.undo.iter_mut().map(|s| &mut s.cos)).chain(editor.redo.iter_mut().map(|s| &mut s.cos)) {
                cos.drop_unreferenced_new();
            }
        }
        let done = done?;
        // Other people's changes came into the undo and redo states (an undo of a step they changed since may then
        // change nothing: see `note_step`). Not marked on an error: most put nothing in (a blob missing, this side's
        // own steps not taken first). One that went in and failed after (the view could not be refreshed) is not
        // marked either: an undo it emptied is then not told as someone else's (rare, and only the notice differs).
        // One with a step that did not fit comes here and is marked.
        if done > 0
            && !own
            && let Some(editor) = self.doc_mut(id)?.editor.as_mut()
        {
            for step in editor.undo.iter_mut().chain(editor.redo.iter_mut()) {
                step.others = true;
            }
        }
        // A step that did not fit was skipped and the rest applied; the host is told to open the room's saved
        // copy again, so that no one is left with a document that differs from the others.
        match self.doc_mut(id)?.keysync.as_mut().and_then(|st| st.desync.take()) {
            Some(why) => Err(EditError::Invalid(format!("resync: {why}"))),
            None => Ok(done),
        }
    }

    fn sync_put_inner(&mut self, id: DocId, all: &[SyncOp], own: bool) -> Result<usize, EditError> {
        let doc = self.doc_mut(id)?;
        if doc.keysync.is_none() {
            return Err(EditError::Invalid("the document is not tracked for concurrent editing".into()));
        }
        // Nothing is applied when a page's content has not arrived.
        let missing: Vec<String> = {
            let have = doc.keysync.as_ref();
            blob_refs(all).into_iter().filter(|h| !have.is_some_and(|st| st.blobs.contains_key(h))).collect()
        };
        if !missing.is_empty() {
            return Err(EditError::Invalid(format!("missing-blob {}", missing.join(" "))));
        }
        // Steps are in the coordinates of the document as it is now: what the user changed since the last
        // take would be in the wrong coordinates, so it must have been taken.
        let found = Self::diff_sync(doc);
        if !found.is_empty() {
            if let Some(st) = doc.keysync.as_mut() {
                st.stash.extend(found);
            }
            return Err(EditError::Invalid("take_sync_ops must come before sync_apply".into()));
        }
        let mut applied = Self::apply_page_ops(doc, all, own)?;
        applied += crate::sync_lines::apply_text(doc, all, own)?;
        // The pictures of a page that came in are the room's: nothing of them is this side's change.
        if !own {
            Self::objs_seen(doc);
        }
        let ops: Vec<&SyncReg> = all.iter().filter_map(|o| if let SyncOp::Reg(r) = o { Some(r) } else { None }).collect();
        if ops.is_empty() {
            return Ok(applied);
        }
        let annots = doc.sync.is_none();
        let base = doc.keysync.as_ref().map(|s| s.base_ids.clone()).unwrap_or_default();
        let Some(editor) = doc.editor.as_mut() else { return Ok(applied) };
        // A turned page changes the page list the view reads, which a form refresh leaves alone.
        let mut turned = false;
        for op in &ops {
            if let Some((id, "rot")) =
                op.key.strip_prefix("page:").and_then(|r| r.split_once(':')).and_then(|(i, k)| Some((i.parse::<u64>().ok()?, k)))
            {
                if let Some(deg) = op.value.as_ref().and_then(|v| v.as_str()).and_then(|v| v.parse::<i64>().ok()) {
                    for cos in std::iter::once(&mut editor.cos)
                        .chain(editor.undo.iter_mut().map(|s| &mut s.cos))
                        .chain(editor.redo.iter_mut().map(|s| &mut s.cos))
                    {
                        set_turn(cos, &base, id, deg);
                    }
                    applied += 1;
                    turned = true;
                }
                continue;
            }
            if op.key.starts_with(crate::sync_annots::PREFIX)
                || op.key.starts_with(crate::sync_items::PREFIX)
                || op.key.starts_with(crate::sync_deco::PREFIX)
                || op.key.starts_with(crate::sync_objs::PREFIX)
            {
                continue; // applied below, together
            }
            let Some(name) = op.key.strip_prefix(FIELD) else { continue };
            // A delete of a field is not applied in this slice: fields go with a document rewrite.
            let Some(value) = op.value.as_ref().and_then(|v| v.as_str()).and_then(decode_field) else { continue };
            let _ = pdfcraft_forms::set_value(&mut editor.cos, name, &value);
            // A state without the field (older than it) skips it; one that has it but does not take the value (a
            // field of another kind there) is no longer gone back to, nor any older one: it would take this back.
            editor.put_in_states(|cos| {
                !matches!(pdfcraft_forms::set_value(cos, name, &value),
                    Err(e) if !matches!(e, pdfcraft_forms::FormError::NoForm | pdfcraft_forms::FormError::NoSuchField(_)))
            });
            applied += 1;
        }
        // Annotation properties go in together, so a reply finds its parent.
        let notes: Vec<(&str, Option<&str>)> = ops
            .iter()
            .filter(|o| o.key.starts_with(crate::sync_annots::PREFIX))
            .map(|o| (o.key.as_str(), o.value.as_ref().and_then(|v| v.as_str())))
            .collect();
        let notes_done = !notes.is_empty();
        if notes_done {
            for cos in
                std::iter::once(&mut editor.cos).chain(editor.undo.iter_mut().map(|s| &mut s.cos)).chain(editor.redo.iter_mut().map(|s| &mut s.cos))
            {
                crate::sync_annots::apply(cos, &notes);
            }
            applied += notes.len();
        }
        // Added items, in every state (a state without the page or the item skips what it has no place for).
        let items: Vec<(&str, Option<&str>)> = ops
            .iter()
            .filter(|o| o.key.starts_with(crate::sync_items::PREFIX))
            .map(|o| (o.key.as_str(), o.value.as_ref().and_then(|v| v.as_str())))
            .collect();
        let items_done = !items.is_empty();
        if items_done && let Some(st) = doc.keysync.as_mut() {
            match crate::sync_items::apply(&mut editor.cos, &base, &st.items, &st.blobs, &items) {
                Ok(n) => applied += n,
                Err(e) => {
                    st.desync.get_or_insert(e);
                }
            }
            editor.put_in_states(|cos| crate::sync_items::apply(cos, &base, &st.items, &st.blobs, &items).is_ok());
        }
        // Decorations (an underline), in every state too.
        let decos: Vec<(&str, Option<&str>)> = ops
            .iter()
            .filter(|o| o.key.starts_with(crate::sync_deco::PREFIX))
            .map(|o| (o.key.as_str(), o.value.as_ref().and_then(|v| v.as_str())))
            .collect();
        let decos_done = !decos.is_empty();
        if decos_done && let Some(st) = doc.keysync.as_mut() {
            match crate::sync_deco::apply(&mut editor.cos, &base, &decos) {
                Ok(n) => applied += n,
                Err(e) => {
                    st.desync.get_or_insert(e);
                }
            }
            editor.put_in_states(|cos| crate::sync_deco::apply(cos, &base, &decos).is_ok());
        }
        // The page's own pictures (moved, cropped, replaced, deleted), in every state too.
        let objs: Vec<(&str, Option<&str>)> = ops
            .iter()
            .filter(|o| o.key.starts_with(crate::sync_objs::PREFIX))
            .map(|o| (o.key.as_str(), o.value.as_ref().and_then(|v| v.as_str())))
            .collect();
        let objs_done = !objs.is_empty();
        if objs_done && let Some(st) = doc.keysync.as_mut() {
            match crate::sync_objs::apply(&mut editor.cos, &base, &st.blobs, &mut st.obj_hashes, &objs) {
                Ok(n) => applied += n,
                Err(e) => {
                    st.desync.get_or_insert(e);
                }
            }
            editor.put_in_states(|cos| crate::sync_objs::apply(cos, &base, &st.blobs, &mut st.obj_hashes, &objs).is_ok());
        }
        // What the document now holds for these keys is the baseline: a value that does not round-trip
        // exactly, or a key the document has no place for, must not come back as the user's own change.
        if !own {
            let mut after = read_keys(&editor.cos, &base, annots);
            if let Some(st) = doc.keysync.as_mut() {
                after.extend(crate::sync_items::read(
                    &editor.cos,
                    &base,
                    &st.items,
                    &mut crate::sync_items::Pictures { blobs: &mut st.blobs, made: &mut st.item_blobs },
                ));
                after.extend(crate::sync_deco::read(&editor.cos, &base));
                after.extend(crate::sync_objs::read(
                    &editor.cos,
                    &base,
                    &mut crate::sync_objs::Blobs { blobs: &mut st.blobs, made: &mut st.obj_blobs, base: &st.obj_base, hashes: &mut st.obj_hashes, told: None },
                    &mut Vec::new(),
                ));
                for op in &ops {
                    match (after.get(&op.key), &op.value) {
                        (Some(v), _) => st.last.insert(op.key.clone(), v.clone()),
                        // The turn of a page this side does not have (yet) is remembered for when it comes.
                        (None, Some(v)) if op.key.starts_with("page:") => st.last.insert(op.key.clone(), v.as_str().unwrap_or_default().to_string()),
                        (None, _) => st.last.remove(&op.key),
                    };
                }
            }
        }
        // The same refresh as a form edit, without an undo step or the dirty flag.
        let was_seen = doc.keysync.as_ref().is_some_and(|st| st.seen == doc.generation);
        doc.generation += 1;
        // Only when the user has no change waiting to be handed out; otherwise the next take
        // must still see the generation move.
        if was_seen
            && !own
            && let Some(st) = doc.keysync.as_mut()
        {
            st.seen = doc.generation;
        }
        if let Err(e) = Session::sync_refresh(doc, if turned || notes_done || items_done || decos_done || objs_done { Scope::Full } else { Scope::Form }) {
            Session::show_released(doc);
            return Err(e);
        }
        Ok(applied)
    }

    /// Take the pictures the pages draw now as what was last told (after other people's changes came in, with nothing
    /// of this side's waiting): a page that came in brings its pictures, which are no change of this side's.
    fn objs_seen(doc: &mut Document) {
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_ref()) else { return };
        let now = crate::sync_objs::read(
            &editor.cos,
            &st.base_ids,
            &mut crate::sync_objs::Blobs { blobs: &mut st.blobs, made: &mut st.obj_blobs, base: &st.obj_base, hashes: &mut st.obj_hashes, told: None },
            &mut Vec::new(),
        );
        st.last.retain(|k, _| !k.starts_with(crate::sync_objs::PREFIX));
        st.last.extend(now);
    }

    /// Apply the page steps of `ops` (in order) to the working document and to every undo and redo
    /// state, refreshing once. A step in another state goes by page id: a state without the page skips
    /// it, and a move puts the page after the page that now stands before it.
    fn apply_page_ops(doc: &mut Document, ops: &[SyncOp], own: bool) -> Result<usize, EditError> {
        let steps: Vec<&craft_collab_ot::seq::SeqOp> = ops.iter().filter_map(|o| if let SyncOp::Pages(p) = o { Some(p) } else { None }).collect();
        if steps.is_empty() {
            return Ok(0);
        }
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_mut()) else { return Ok(0) };
        let bad = |m: String| EditError::Invalid(format!("page step {m}"));
        for step in &steps {
            use craft_collab_ot::seq::SeqOp;
            let ids: Vec<Option<u64>> = page_ids(&editor.cos, &st.base_ids);
            match step {
                SeqOp::Del { i, id } => {
                    if ids.get(*i) != Some(&Some(*id)) {
                        if !own {
                            st.desync.get_or_insert(format!("page step {step:?} does not fit the document"));
                        }
                        continue;
                    }
                    // A document cannot be empty, even between two steps of one batch (undo can swap every page
                    // for others): a stand-in page, always last, holds the place until the batch is through.
                    if ids.len() == 1 && ids[0] != Some(STAND_IN) {
                        let r = pdfcraft_organize::insert_blank_page(&mut editor.cos, 1, 595.0, 842.0).map_err(|e| bad(e.to_string()))?;
                        editor
                            .cos
                            .update_dict(r, |d| d.set(PAGE_ID.to_vec(), pdfcraft_cos::Object::Int(STAND_IN as i64)))
                            .map_err(|e| bad(e.to_string()))?;
                    }
                    pdfcraft_organize::delete_pages(&mut editor.cos, &[*i]).map_err(|e| bad(e.to_string()))?;
                    editor.put_in_states(|s| match page_ids(s, &st.base_ids).iter().position(|x| *x == Some(*id)) {
                        Some(k) => pdfcraft_organize::delete_pages(s, &[k]).is_ok(),
                        None => true,
                    });
                }
                SeqOp::Mov { id, from, to } => {
                    if ids.get(*from) != Some(&Some(*id)) {
                        if !own {
                            st.desync.get_or_insert(format!("page step {step:?} does not fit the document"));
                        }
                        continue;
                    }
                    pdfcraft_organize::move_pages(&mut editor.cos, &[*from], *to).map_err(|e| bad(e.to_string()))?;
                    // The pages that stand before it now: the others put it after the nearest one they have.
                    let after: Vec<Option<u64>> = page_ids(&editor.cos, &st.base_ids);
                    let before = &after[..(*to).min(after.len())];
                    editor.put_in_states(|s| {
                        let here = page_ids(s, &st.base_ids);
                        let Some(f) = here.iter().position(|x| *x == Some(*id)) else { return true };
                        let rest: Vec<Option<u64>> = here.iter().enumerate().filter(|(i, _)| *i != f).map(|(_, x)| *x).collect();
                        pdfcraft_organize::move_pages(s, &[f], place_after(before, &rest)).is_ok()
                    });
                }
                SeqOp::Ins { i, id, v } => {
                    if ids.contains(&Some(*id)) {
                        continue;
                    }
                    let src = v.as_str().and_then(|h| st.blobs.get(h)).and_then(|b| pdfcraft_cos::Document::open_with_password(b.clone(), None).ok());
                    let Some(src) = src else {
                        st.desync.get_or_insert(format!("page step {step:?} carries no readable page"));
                        continue;
                    };
                    let at = (*i).min(ids.iter().filter(|x| **x != Some(STAND_IN)).count());
                    let turn = st.last.get(&format!("page:{id}:rot")).and_then(|t| t.parse::<i64>().ok());
                    let put = |cos: &mut pdfcraft_cos::Document, at: usize| -> Result<(), EditError> {
                        let made = pdfcraft_organize::import_pages(cos, &src, &[0], at).map_err(|e| bad(e.to_string()))?;
                        for r in made {
                            cos.update_dict(r, |d| d.set(PAGE_ID.to_vec(), pdfcraft_cos::Object::Int(*id as i64))).map_err(|e| bad(e.to_string()))?;
                            if let Some(t) = turn {
                                cos.update_dict(r, |d| d.set(b"Rotate".to_vec(), pdfcraft_cos::Object::Int(t))).map_err(|e| bad(e.to_string()))?;
                            }
                        }
                        Ok(())
                    };
                    put(&mut editor.cos, at)?;
                    let after: Vec<Option<u64>> = page_ids(&editor.cos, &st.base_ids);
                    let before = &after[..at.min(after.len())];
                    editor.put_in_states(|s| {
                        let here = page_ids(s, &st.base_ids);
                        here.contains(&Some(*id)) || put(s, place_after(before, &here)).is_ok()
                    });
                }
            }
        }
        drop_stand_in(editor, &st.base_ids);
        if !own {
            st.last_order = page_ids(&editor.cos, &st.base_ids).into_iter().flatten().filter(|i| *i != STAND_IN).collect();
            forget_deleted_pages(st);
            st.known_pages = pdfcraft_model::pages(&editor.cos).iter().map(|p| p.obj).collect();
        }
        st.ever.extend(page_ids(&editor.cos, &st.base_ids).into_iter().flatten().filter(|i| *i != STAND_IN));
        let was_seen = st.seen == doc.generation;
        doc.generation += 1;
        if was_seen && !own {
            st.seen = doc.generation;
        }
        if let Err(e) = Session::sync_refresh(doc, Scope::Full) {
            Session::show_released(doc);
            return Err(e);
        }
        Ok(steps.len())
    }
}

#[cfg(test)]
impl Session {
    /// The id of each page, in order (a page without one is `None`).
    pub(crate) fn sync_page_ids(&self, id: DocId) -> Vec<Option<u64>> {
        let d = self.docs.iter().find(|d| d.id == id).unwrap();
        page_ids(&d.editor.as_ref().unwrap().cos, &d.keysync.as_ref().unwrap().base_ids)
    }
}
