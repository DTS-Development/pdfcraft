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

use std::collections::BTreeMap;

use pdfcraft_forms::{FieldKind, FieldValue};

use crate::{DocId, EditError, Scope, Session};

/// One change of a register. `value` of `None` deletes the key. Values are text the same on every
/// client (see [`encode_field`]); the interface layer wraps these in the shared op envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncReg {
    pub key: String,
    pub value: Option<String>,
}

/// What the document handed out so far, per key, and the generation it was compared at.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeySync {
    last: BTreeMap<String, String>,
    seen: u64,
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
fn read_keys(cos: &pdfcraft_cos::Document) -> BTreeMap<String, String> {
    pdfcraft_forms::fields(cos).iter().filter_map(|f| encode_field(f).map(|v| (format!("{FIELD}{}", f.name), v))).collect()
}

impl Session {
    /// Start tracking `id` for concurrent editing from the document as it is: nothing in it is
    /// handed out. Calling it again starts over from the current state.
    pub fn sync_keys_start(&mut self, id: DocId) -> Result<(), EditError> {
        let doc = self.doc_mut(id)?;
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        let last = read_keys(&editor.cos);
        doc.keysync = Some(KeySync { last, seen: doc.generation });
        Ok(())
    }

    /// The registers the user's edits changed since this was last called (also what undo and redo
    /// did). Empty when nothing changed or the document is not tracked.
    pub fn take_sync_ops(&mut self, id: DocId) -> Vec<SyncReg> {
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) else { return Vec::new() };
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_ref()) else { return Vec::new() };
        if st.seen == doc.generation {
            return Vec::new();
        }
        st.seen = doc.generation;
        let now = read_keys(&editor.cos);
        let mut out: Vec<SyncReg> = now.iter().filter(|(k, v)| st.last.get(*k) != Some(v)).map(|(k, v)| SyncReg { key: k.clone(), value: Some(v.clone()) }).collect();
        out.extend(st.last.keys().filter(|k| !now.contains_key(*k)).map(|k| SyncReg { key: k.clone(), value: None }));
        st.last = now;
        out
    }

    /// Other people's changes, in server order. Applied to the working document and to every undo and
    /// redo state; no undo step, no dirty flag, and not handed out again by [`Self::take_sync_ops`].
    /// A key the user changed and has not handed out yet keeps the user's value: the user's change
    /// comes later in the server's order and wins. Returns how many keys changed the working document.
    pub fn sync_apply(&mut self, id: DocId, ops: &[SyncReg]) -> Result<usize, EditError> {
        let doc = self.doc_mut(id)?;
        if doc.keysync.is_none() {
            return Err(EditError::Invalid("the document is not tracked for concurrent editing".into()));
        }
        // The user's pending changes are the keys whose value differs from what was handed out.
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        let now = read_keys(&editor.cos);
        let pending = |st: &KeySync, k: &str| now.get(k) != st.last.get(k);
        let mut applied = 0;
        let mut todo: Vec<&SyncReg> = Vec::new();
        if let Some(st) = doc.keysync.as_ref() {
            todo.extend(ops.iter().filter(|op| !pending(st, &op.key)));
        }
        if todo.is_empty() {
            return Ok(0);
        }
        let Some(editor) = doc.editor.as_mut() else { return Ok(0) };
        for op in &todo {
            let Some(name) = op.key.strip_prefix(FIELD) else { continue };
            // A delete of a field is not applied in this slice: fields go with a document rewrite.
            let Some(value) = op.value.as_deref().and_then(decode_field) else { continue };
            for cos in std::iter::once(&mut editor.cos).chain(editor.undo.iter_mut().map(|s| &mut s.1)).chain(editor.redo.iter_mut().map(|s| &mut s.1)) {
                // A state without the field (older than it) or whose field differs in kind skips it.
                let _ = pdfcraft_forms::set_value(cos, name, &value);
            }
            applied += 1;
        }
        if let Some(st) = doc.keysync.as_mut() {
            for op in &todo {
                match &op.value {
                    Some(v) => st.last.insert(op.key.clone(), v.clone()),
                    None => st.last.remove(&op.key),
                };
            }
        }
        // The same refresh as a form edit, without an undo step or the dirty flag.
        let was_seen = doc.keysync.as_ref().is_some_and(|st| st.seen == doc.generation);
        doc.generation += 1;
        // Only when the user has no change waiting to be handed out; otherwise the next take
        // must still see the generation move.
        if was_seen && let Some(st) = doc.keysync.as_mut() {
            st.seen = doc.generation;
        }
        if let Err(e) = Session::refresh_scoped(doc, Scope::Form) {
            Session::show_released(doc);
            return Err(e);
        }
        Ok(applied)
    }
}
