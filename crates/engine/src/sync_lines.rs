//! Concurrent edits of a page's text, by line and paragraph.
//!
//! A line has a stable id, so two people editing different lines both keep their change, and on the same
//! line the later write wins. A paragraph that is rewrapped gets new line ids (a rewrap can change the
//! number of lines); the edit says which lines it replaced and a `seed` the new ids come from, so every
//! side names the new lines alike. A line edit that meets a rewrap of its paragraph is not lost when it is
//! the later one: it becomes a write of the whole paragraph (it carries the paragraph's text as its author
//! saw it, `ctx`), aimed at the lines the rewrap made. All of this is decided by [`Transform`] alone.
use craft_collab_ot::core::Transform;
use serde::{Deserialize, Serialize};

/// The lines a paragraph write replaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v")]
pub enum Target {
    /// Lines by id (the paragraph as the author saw it).
    Ids(Vec<u64>),
    /// The lines an earlier paragraph write made from this seed.
    Seed(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum TextOp {
    /// New text for one line. `ctx` is the paragraph's lines after the change, `seed` is what a
    /// conversion into a paragraph write names its new lines from.
    Line { page: u64, id: u64, text: String, ctx: Vec<String>, seed: u64 },
    /// Replace the lines `old` by `lines`, one row each (the author's wrapping is kept, so every side gets
    /// the same lines whatever width its paragraph has); the new lines are named from `seed`.
    Para { page: u64, old: Target, seed: u64, lines: Vec<String> },
}

/// The id of line `k` of what a paragraph write made from `seed` (bit 63 apart from page-order ids).
pub fn line_id(seed: u64, k: usize) -> u64 {
    (1 << 63) | ((seed & ((1 << 50) - 1)) << 12) | (k.min(4095) as u64)
}

impl TextOp {
    pub fn page(&self) -> u64 {
        match self {
            TextOp::Line { page, .. } | TextOp::Para { page, .. } => *page,
        }
    }
}

/// `a`, a later write, aimed at the lines `by` made.
fn after(a_page: u64, by_seed: u64, seed: u64, lines: &[String]) -> TextOp {
    TextOp::Para { page: a_page, old: Target::Seed(by_seed), seed, lines: lines.to_vec() }
}

/// Whether line `id` is one of the lines `t` names.
fn hits(t: &Target, id: u64) -> bool {
    match t {
        Target::Ids(v) => v.contains(&id),
        // Lines a paragraph write made are named from its seed.
        Target::Seed(s) => id >> 63 == 1 && ((id >> 12) & ((1 << 50) - 1)) == (*s & ((1 << 50) - 1)),
    }
}

fn overlap(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::Ids(x), Target::Ids(y)) => x.iter().any(|i| y.contains(i)),
        (Target::Seed(x), Target::Seed(y)) => x == y,
        _ => false,
    }
}

impl Transform for TextOp {
    fn transform(&self, other: &Self, a_first: bool) -> Vec<Self> {
        if self.page() != other.page() {
            return vec![self.clone()];
        }
        match (self, other) {
            (TextOp::Line { id, .. }, TextOp::Line { id: id2, .. }) => {
                if id == id2 && a_first {
                    vec![]
                } else {
                    vec![self.clone()]
                }
            }
            // The line edit meets a rewrap of its paragraph.
            (TextOp::Line { page, id, ctx, seed, .. }, TextOp::Para { old, seed: by, .. }) if hits(old, *id) => {
                if a_first {
                    vec![] // the rewrap is later and wins
                } else {
                    vec![after(*page, *by, *seed, ctx)]
                }
            }
            (TextOp::Para { old, .. }, TextOp::Line { page, id, ctx, seed, .. }) if hits(old, *id) => {
                if a_first {
                    // The line edit is later and wins: this write goes through, then the line edit as a write.
                    let TextOp::Para { seed: mine, .. } = self else { unreachable!() };
                    vec![self.clone(), after(*page, *mine, *seed, ctx)]
                } else {
                    vec![self.clone()]
                }
            }
            (TextOp::Para { page, old, seed, lines }, TextOp::Para { old: old2, seed: by, lines: lines2, .. }) if overlap(old, old2) => {
                let retarget = after(*page, *by, *seed, lines);
                if a_first {
                    vec![retarget, after(*page, *seed, *by, lines2)]
                } else {
                    vec![retarget]
                }
            }
            _ => vec![self.clone()],
        }
    }
}

use crate::sync_keys::{KeySync, SyncOp, page_ids};
use std::collections::BTreeMap;

/// What is known of a page's text: the id of each line (in [`pdfcraft_edit::text_lines`] order), its text,
/// and the lines of each paragraph. It is the baseline the next take compares with.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PageLines {
    pub ids: Vec<u64>,
    pub texts: Vec<String>,
    pub blocks: Vec<Vec<usize>>,
}

/// A page's lines, paragraphs and paragraph texts as the document holds them now.
struct Read {
    texts: Vec<String>,
    blocks: Vec<Vec<usize>>,
}

impl Read {
    /// The texts of the lines of paragraph `b`.
    fn block_lines(&self, b: usize) -> Vec<String> {
        self.blocks[b].iter().map(|l| self.texts[*l].clone()).collect()
    }
}

fn read_page(cos: &pdfcraft_cos::Document, page: usize) -> Option<Read> {
    let lines = pdfcraft_edit::text_lines(cos, page).ok()?;
    let blocks = pdfcraft_edit::text_blocks(cos, page).ok()?;
    Some(Read { texts: lines.into_iter().map(|l| l.text).collect(), blocks: blocks.into_iter().map(|b| b.lines).collect() })
}

/// A paragraph is usable for line ids when its lines are consecutive.
fn consecutive(b: &[usize]) -> bool {
    !b.is_empty() && b.windows(2).all(|w| w[1] == w[0] + 1)
}

/// The page's lines as they stand, each named by its position (+1): what every side starts with.
fn fresh(r: &Read) -> PageLines {
    PageLines { ids: (1..=r.texts.len() as u64).collect(), texts: r.texts.clone(), blocks: r.blocks.clone() }
}

/// Start following the text of page `page` (0-based) from what it is now. Called before the page's text is
/// edited here or by someone else, so there is a baseline to compare with.
pub(crate) fn ensure_lines(doc: &mut crate::Document, page: usize) {
    let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_ref()) else { return };
    let Some(Some(pid)) = page_ids(&editor.cos, &st.base_ids).get(page).copied() else { return };
    if st.lines.contains_key(&pid) {
        return;
    }
    if let Some(r) = read_page(&editor.cos, page) {
        st.lines.insert(pid, fresh(&r));
    }
}

/// What the user changed in the text of the followed pages since the last look.
pub(crate) fn diff_text(st: &mut KeySync, cos: &pdfcraft_cos::Document) -> Vec<TextOp> {
    let ids = page_ids(cos, &st.base_ids);
    let mut out = Vec::new();
    for (pi, pid) in ids.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))) {
        let Some(old) = st.lines.get(&pid).cloned() else { continue };
        let Some(now) = read_page(cos, pi) else { continue };
        if old.texts == now.texts {
            continue;
        }
        // The paragraphs before and after, paired from both ends; what is left in the middle pairs up in order
        // (a change that makes or merges paragraphs cannot be told as ops).
        fn sig(r: &PageLines, i: usize) -> Vec<&String> {
            r.blocks[i].iter().map(|l| &r.texts[*l]).collect()
        }
        let now_t = PageLines { ids: Vec::new(), texts: now.texts.clone(), blocks: now.blocks.clone() };
        let _ = &now_t;
        let (ob, nb) = (old.blocks.len(), now.blocks.len());
        let mut head = 0;
        while head < ob.min(nb) && sig(&old, head) == sig(&now_t, head) {
            head += 1;
        }
        let mut tail = 0;
        while tail < ob.min(nb) - head && sig(&old, ob - 1 - tail) == sig(&now_t, nb - 1 - tail) {
            tail += 1;
        }
        let pairs: Vec<(usize, usize)> = if ob - head - tail == nb - head - tail { (head..ob - tail).map(|i| (i, i)).collect() } else { Vec::new() };
        let whole = old.blocks.iter().all(|b| consecutive(b)) && now.blocks.iter().all(|b| consecutive(b));
        let mut ids: Vec<u64> = Vec::new();
        let mut made: Vec<TextOp> = Vec::new();
        let mut fits = whole && (ob - head - tail == nb - head - tail);
        if fits {
            for bi in 0..nb {
                let nbk = &now.blocks[bi];
                let obk = &old.blocks[bi];
                let changed = pairs.iter().any(|(i, _)| *i == bi) && sig(&old, bi) != sig(&now_t, bi);
                if !changed {
                    if obk.len() != nbk.len() {
                        fits = false;
                        break;
                    }
                    ids.extend(obk.iter().map(|l| old.ids[*l]));
                } else if obk.len() == nbk.len() {
                    ids.extend(obk.iter().map(|l| old.ids[*l]));
                    for (k, l) in nbk.iter().enumerate().filter(|(k, l)| old.texts[obk[*k]] != now.texts[**l]).map(|(k, l)| (k, *l)) {
                        let seed = st.next_id;
                        st.next_id += 1;
                        made.push(TextOp::Line { page: pid, id: old.ids[obk[k]], text: now.texts[l].clone(), ctx: now.block_lines(bi), seed });
                    }
                } else {
                    let seed = st.next_id;
                    st.next_id += 1;
                    made.push(TextOp::Para { page: pid, old: Target::Ids(obk.iter().map(|l| old.ids[*l]).collect()), seed, lines: now.block_lines(bi) });
                    ids.extend((0..nbk.len()).map(|k| line_id(seed, k)));
                }
            }
        }
        let next = if fits && ids.len() == now.texts.len() {
            out.extend(made);
            PageLines { ids, texts: now.texts.clone(), blocks: now.blocks.clone() }
        } else {
            // Not described by line and paragraph steps: the others cannot be told. The lines start again from
            // their positions, and the host is asked to open the room's saved copy again.
            st.gap.get_or_insert(format!("the text of page {} changed in a way that is not a line or paragraph edit", pi + 1));
            fresh(&now)
        };
        st.lines.insert(pid, next);
    }
    out
}

/// Put the text steps of `ops` into the working document and every undo and redo state. The page lines
/// follow (unless `own`: the steps are the user's, the next take sends them). A step that finds no line
/// (the page or the line is gone) is skipped; one the document refuses is reported through `desync`.
pub(crate) fn apply_text(doc: &mut crate::Document, ops: &[SyncOp], own: bool) -> Result<usize, crate::EditError> {
    let steps: Vec<&TextOp> = ops.iter().filter_map(|o| if let SyncOp::Text(t) = o { Some(t) } else { None }).collect();
    if steps.is_empty() {
        return Ok(0);
    }
    let mut done = 0;
    for step in steps {
        // The baseline first: the page's text as it is before this step.
        let page = {
            let (Some(st), Some(editor)) = (doc.keysync.as_ref(), doc.editor.as_ref()) else { return Ok(done) };
            page_ids(&editor.cos, &st.base_ids).iter().position(|p| *p == Some(step.page()))
        };
        let Some(page) = page else { continue };
        ensure_lines(doc, page);
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_mut()) else { return Ok(done) };
        let Some(tbl) = st.lines.get(&step.page()).cloned() else { continue };
        // Which line, or which paragraph.
        let target = match step {
            TextOp::Line { id, .. } => tbl.ids.iter().position(|x| x == id).map(|i| (i, None)),
            TextOp::Para { old, .. } => tbl
                .blocks
                .iter()
                .position(|b| {
                    let found: Vec<u64> = b.iter().map(|i| tbl.ids[*i]).collect();
                    match old {
                        Target::Ids(v) => *v == found,
                        Target::Seed(s) => found.iter().enumerate().all(|(k, id)| *id == line_id(*s, k)),
                    }
                })
                .map(|b| (tbl.blocks[b][0], Some(b))),
        };
        let Some((at, block)) = target else {
            st.desync.get_or_insert(format!("text step {step:?} finds no such line or paragraph here"));
            continue;
        };
        let put = |cos: &mut pdfcraft_cos::Document, page: usize| -> Result<(), pdfcraft_edit::EditError> {
            match step {
                TextOp::Line { text, .. } => pdfcraft_edit::replace_line(cos, page, at, text).map(|_| ()),
                TextOp::Para { lines, .. } => {
                    // One row per line, each kept as it is: the width only has to be more than any row needs.
                    let style = pdfcraft_edit::BlockStyle { width: Some(14_000.0), ..Default::default() };
                    pdfcraft_edit::rewrite_block(cos, page, block.unwrap_or(0), Some(&lines.join("\n")), &style).map(|_| ())
                }
            }
        };
        if let Err(e) = put(&mut editor.cos, page) {
            st.desync.get_or_insert(format!("text step {step:?} was refused: {e}"));
            continue;
        }
        // The same in the older states, where they have the same lines.
        for s in editor.undo.iter_mut().map(|s| &mut s.1).chain(editor.redo.iter_mut().map(|s| &mut s.1)) {
            let here = page_ids(s, &st.base_ids).iter().position(|p| *p == Some(step.page()));
            if let Some(pg) = here
                && read_page(s, pg).is_some_and(|r| r.texts == tbl.texts && r.blocks == tbl.blocks)
            {
                let _ = put(s, pg);
            }
        }
        done += 1;
        if own {
            continue;
        }
        // The baseline moves to what the page now holds.
        let Some(now) = read_page(&editor.cos, page) else { continue };
        let mut next = PageLines { ids: tbl.ids.clone(), texts: now.texts.clone(), blocks: now.blocks.clone() };
        if let (TextOp::Para { seed, .. }, Some(b)) = (step, block) {
            let ob = &tbl.blocks[b];
            let first = ob[0];
            match now.blocks.iter().find(|nb| nb.contains(&first)).filter(|nb| nb[0] == first && consecutive(nb)) {
                Some(nb) if tbl.texts.len() - ob.len() + nb.len() == now.texts.len() => {
                    let mut ids = tbl.ids[..first].to_vec();
                    ids.extend((0..nb.len()).map(|k| line_id(*seed, k)));
                    ids.extend_from_slice(&tbl.ids[ob[ob.len() - 1] + 1..]);
                    next.ids = ids;
                }
                _ => {
                    st.desync.get_or_insert("the paragraph did not come out as the others' did".into());
                    next = fresh(&now);
                }
            }
        } else if now.texts.len() != tbl.texts.len() {
            st.desync.get_or_insert("a line edit changed the number of lines".into());
            next = fresh(&now);
        }
        st.lines.insert(step.page(), next);
    }
    if done > 0 {
        let was_seen = doc.keysync.as_ref().is_some_and(|st| st.seen == doc.generation);
        doc.generation += 1;
        if was_seen && !own && let Some(st) = doc.keysync.as_mut() {
            st.seen = doc.generation;
        }
        if let Err(e) = crate::Session::refresh_scoped(doc, crate::Scope::Full) {
            crate::Session::show_released(doc);
            return Err(e);
        }
    }
    Ok(done)
}

/// Hook for the edit path: the baseline of the page whose text is about to be edited.
pub(crate) fn before_edit(doc: &mut crate::Document, edit: &crate::Edit) {
    if doc.keysync.is_none() {
        return;
    }
    match edit {
        crate::Edit::EditTextLine { page, .. } | crate::Edit::EditTextBlock { page, .. } => ensure_lines(doc, *page),
        _ => {}
    }
}

#[allow(dead_code)]
type _Unused = BTreeMap<u8, u8>;

#[cfg(test)]
mod tests {
    use super::*;

    /// A page as lines in paragraphs: (line id, text).
    type Model = Vec<Vec<(u64, String)>>;

    /// The lines a paragraph write makes, named from `seed`.
    fn wrap(seed: u64, lines: &[String]) -> Vec<(u64, String)> {
        lines.iter().enumerate().map(|(k, l)| (line_id(seed, k), l.clone())).collect()
    }
    fn lines_of(text: &str) -> Vec<String> {
        text.split(' ').collect::<Vec<_>>().chunks(2).map(|c| c.join(" ")).collect()
    }

    fn find(m: &Model, t: &Target) -> Option<usize> {
        m.iter().position(|p| match t {
            Target::Ids(ids) => p.iter().map(|l| l.0).eq(ids.iter().copied()),
            Target::Seed(s) => p.first().is_some_and(|l| l.0 == line_id(*s, 0)),
        })
    }

    fn apply(m: &mut Model, op: &TextOp) {
        match op {
            TextOp::Line { id, text, .. } => {
                for l in m.iter_mut().flatten() {
                    if l.0 == *id {
                        l.1 = text.clone();
                    }
                }
            }
            TextOp::Para { old, seed, lines, .. } => {
                let at = find(m, old).unwrap_or_else(|| panic!("{op:?} finds nothing in {m:?}"));
                m[at] = wrap(*seed, lines);
            }
        }
    }

    fn rnd_with(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut seed = seed;
        move |n| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        }
    }

    #[test]
    fn two_concurrent_text_ops_converge_in_both_orders() {
        let mut rnd = rnd_with(0x51ed_270b_a1f3_9c5d);
        let mut seeds = 1u64;
        for _ in 0..4000 {
            // A page of 3 paragraphs.
            let mut base: Model = Vec::new();
            for p in 0..3u64 {
                seeds += 1;
                base.push(wrap(seeds, &lines_of(&format!("w{p} aa bb cc dd ee"))));
            }
            let make = |rnd: &mut dyn FnMut(u64) -> u64, seeds: &mut u64| -> TextOp {
                *seeds += 1;
                let p = rnd(3) as usize;
                if rnd(2) == 0 {
                    let l = rnd(base[p].len() as u64) as usize;
                    let text = format!("t{}", rnd(5));
                    let mut after = base[p].clone();
                    after[l].1 = text.clone();
                    let ctx: Vec<String> = after.iter().map(|x| x.1.clone()).collect();
                    TextOp::Line { page: 1, id: base[p][l].0, text, ctx, seed: *seeds }
                } else {
                    let words = 1 + rnd(7);
                    let text = (0..words).map(|k| format!("n{}{}", rnd(3), k)).collect::<Vec<_>>().join(" ");
                    TextOp::Para { page: 1, old: Target::Ids(base[p].iter().map(|l| l.0).collect()), seed: *seeds, lines: lines_of(&text) }
                }
            };
            let a = make(&mut rnd, &mut seeds);
            let b = make(&mut rnd, &mut seeds);
            // a first on the server, then b.
            let mut s1 = base.clone();
            apply(&mut s1, &a);
            for op in b.transform(&a, false) {
                apply(&mut s1, &op);
            }
            let mut s2 = base.clone();
            apply(&mut s2, &b);
            for op in a.transform(&b, true) {
                apply(&mut s2, &op);
            }
            assert_eq!(s1, s2, "a {a:?} b {b:?}");
        }
    }
}
