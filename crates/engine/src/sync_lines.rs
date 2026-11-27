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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum TextOp {
    /// New text for one line. `ctx` is the paragraph's lines after the change, `seed` is what a
    /// conversion into a paragraph write names its new lines from.
    ///
    /// `ctx_at` is where those lines start on the author's page (see `Para::at`), for the same conversion.
    Line {
        page: u64,
        id: u64,
        text: String,
        ctx: Vec<String>,
        seed: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ctx_at: Vec<[i64; 2]>,
    },
    /// Replace the run of lines `old` (in page order, one after the other) by `lines`, one row each (the
    /// author's wrapping is kept, so every side gets the same lines whatever width its paragraph has); the
    /// new lines are named from `seed`. An empty `lines` deletes the run.
    ///
    /// `at` is where each new row starts (user space x, baseline, in hundredths), as the author's page has it:
    /// with it every side puts the rows at the same place whatever its paragraphs look like. Empty when the
    /// author's page is not known (a line edit that became a write): the rows then go where the paragraph's are.
    Para {
        page: u64,
        old: Vec<u64>,
        seed: u64,
        lines: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        at: Vec<[i64; 2]>,
    },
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

/// The ids of the `n` lines a paragraph write from `seed` makes.
fn made(seed: u64, n: usize) -> Vec<u64> {
    (0..n).map(|k| line_id(seed, k)).collect()
}

/// `a`, a later write, aimed at the lines a write `by` made (`n` of them, from `by_seed`). Nothing is left
/// to write on when `by` deleted them: the deletion wins.
fn after(page: u64, by_seed: u64, n: usize, seed: u64, lines: &[String], at: &[[i64; 2]]) -> Vec<TextOp> {
    let old = made(by_seed, n);
    if old.is_empty() {
        return vec![];
    }
    vec![TextOp::Para { page, old, seed, lines: lines.to_vec(), at: at.to_vec() }]
}

/// `old` with the lines `by_old` taken out and the `n` lines made from `by_seed` put where they were.
fn subst(old: &[u64], by_old: &[u64], by_seed: u64, n: usize) -> Vec<u64> {
    let mut out = Vec::with_capacity(old.len());
    let mut put = false;
    for id in old {
        if by_old.contains(id) {
            if !put {
                out.extend(made(by_seed, n));
                put = true;
            }
        } else {
            out.push(*id);
        }
    }
    out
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
            // The line edit meets a write over its line.
            (TextOp::Line { page, id, ctx, seed, ctx_at, .. }, TextOp::Para { old, seed: by, lines: by_lines, .. }) if old.contains(id) => {
                if a_first {
                    vec![] // the rewrap is later and wins
                } else {
                    after(*page, *by, by_lines.len(), *seed, ctx, ctx_at)
                }
            }
            (TextOp::Para { old, lines: mine_lines, seed: mine, page, .. }, TextOp::Line { id, ctx, seed, ctx_at, .. }) if old.contains(id) => {
                if a_first {
                    // The line edit is later and wins: this write goes through, then the line edit as a write.
                    let mut v = vec![self.clone()];
                    v.extend(after(*page, *mine, mine_lines.len(), *seed, ctx, ctx_at));
                    v
                } else {
                    vec![self.clone()]
                }
            }
            (TextOp::Para { page, old, seed, lines, at }, TextOp::Para { old: old2, seed: by, lines: lines2, at: at2, .. })
                if old.iter().any(|i| old2.contains(i)) =>
            {
                // The write that comes later wins where they meet, except that a deletion wins over any write:
                // then what either of them aimed at is deleted. The lines the other one made stand in for
                // the ones it replaced.
                let old = subst(old, old2, *by, lines2.len());
                let (seed_, lines_, at_) = if a_first {
                    if lines.is_empty() { (*seed, Vec::new(), Vec::new()) } else { (*by, lines2.clone(), at2.clone()) }
                } else if lines2.is_empty() {
                    (*seed, Vec::new(), Vec::new())
                } else {
                    (*seed, lines.clone(), at.clone())
                };
                if old.is_empty() {
                    return vec![];
                }
                vec![TextOp::Para { page: *page, old, seed: seed_, lines: lines_, at: at_ }]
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
    /// Where each line starts (user space x, baseline); `None` for text that is turned.
    pub pos: Vec<Option<[f64; 2]>>,
}

/// A page's lines, paragraphs and paragraph texts as the document holds them now.
struct Read {
    texts: Vec<String>,
    blocks: Vec<Vec<usize>>,
    pos: Vec<Option<[f64; 2]>>,
}

/// A position in hundredths: what travels in a step.
fn hundredths(p: [f64; 2]) -> [i64; 2] {
    [(p[0] * 100.0).round() as i64, (p[1] * 100.0).round() as i64]
}

/// Whether two lines' positions are the same place (the page's own noise in the last digits is not a move).
fn same_place(a: &Option<[f64; 2]>, b: &Option<[f64; 2]>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a[0] - b[0]).abs() < 0.02 && (a[1] - b[1]).abs() < 0.02,
        (None, None) => true,
        _ => false,
    }
}

fn same_places(a: &[Option<[f64; 2]>], b: &[Option<[f64; 2]>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_place(x, y))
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
    let pos = lines.iter().map(|l| l.is_upright().then(|| [l.origin_xy().0, l.origin_xy().1])).collect();
    Some(Read { texts: lines.into_iter().map(|l| l.text).collect(), blocks: blocks.into_iter().map(|b| b.lines).collect(), pos })
}

/// A paragraph is usable for line ids when its lines are consecutive.
fn consecutive(b: &[usize]) -> bool {
    !b.is_empty() && b.windows(2).all(|w| w[1] == w[0] + 1)
}

/// The page's lines as they stand, each named by its position (+1): what every side starts with.
fn fresh(r: &Read) -> PageLines {
    PageLines { ids: (1..=r.texts.len() as u64).collect(), texts: r.texts.clone(), blocks: r.blocks.clone(), pos: r.pos.clone() }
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

/// The lines `old` and `now` differ in, from both ends: the run `a..b` of the old lines became `run`, and
/// `ids` names the new lines. A run that would be empty takes a neighbour with it, so a write always has a
/// line to aim at.
fn splice(old: &PageLines, now: &Read, seed: u64) -> (usize, usize, usize, Vec<u64>, Vec<String>) {
    let (n, m) = (old.texts.len(), now.texts.len());
    // A line that only moved is a changed line too: its place travels with the run.
    let same = |i: usize, j: usize| old.texts[i] == now.texts[j] && same_place(&old.pos[i], &now.pos[j]);
    let mut a = 0;
    while a < n.min(m) && same(a, a) {
        a += 1;
    }
    let mut s = 0;
    while s < n.min(m) - a && same(n - 1 - s, m - 1 - s) {
        s += 1;
    }
    let (mut b, mut d) = (n - s, m - s);
    if b == a && n > 0 {
        if a > 0 {
            a -= 1; // the line before is the same in both
        } else {
            b += 1; // the line after is the same in both
            d += 1;
        }
    }
    let run: Vec<String> = now.texts[a..d].to_vec();
    let mut ids = old.ids[..a].to_vec();
    ids.extend(made(seed, run.len()));
    ids.extend_from_slice(&old.ids[b..]);
    (a, b, d, ids, run)
}

#[cfg(test)]
thread_local! {
    /// How many changes went as a run of lines (what the tests look at).
    pub(crate) static SPLICES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where `n` rows replacing the lines `x..y` go when nobody said: each on the place of the old line of its
/// number, the ones past them on below the last, one old gap further (1.2 times the size for a single old line).
fn derive_places(cos: &pdfcraft_cos::Document, page: usize, x: usize, y: usize, n: usize) -> Option<Vec<[f64; 2]>> {
    let cur = pdfcraft_edit::text_lines(cos, page).ok()?;
    let old: Vec<[f64; 2]> = cur.get(x..y)?.iter().map(|l| [l.origin_xy().0, l.origin_xy().1]).collect();
    let (first, last) = (*old.first()?, *old.last()?);
    let gap = if old.len() >= 2 { old[old.len() - 2][1] - last[1] } else { cur[x].size * 1.2 };
    Some((0..n).map(|i| old.get(i).copied().unwrap_or_else(|| [first[0], last[1] - gap * (i + 1 - old.len()) as f64])).collect())
}

/// Where the lines `rows` start, to travel with a write; empty when one of them has no place (it is turned).
fn places(pos: &[Option<[f64; 2]>], rows: &[usize]) -> Vec<[i64; 2]> {
    let v: Option<Vec<[i64; 2]>> = rows.iter().map(|i| pos.get(*i).copied().flatten().map(hundredths)).collect();
    v.unwrap_or_default()
}

/// What the user changed in the text of the followed pages since the last look.
pub(crate) fn diff_text(st: &mut KeySync, cos: &pdfcraft_cos::Document) -> Vec<TextOp> {
    let ids = page_ids(cos, &st.base_ids);
    let mut out = Vec::new();
    for (pi, pid) in ids.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))) {
        let Some(old) = st.lines.get(&pid).cloned() else { continue };
        let Some(now) = read_page(cos, pi) else { continue };
        if old.texts == now.texts && same_places(&old.pos, &now.pos) {
            continue;
        }
        // The paragraphs before and after, paired from both ends; what is left in the middle pairs up in order
        // (a change that makes or merges paragraphs cannot be told as ops).
        fn sig(r: &PageLines, i: usize) -> Vec<&String> {
            r.blocks[i].iter().map(|l| &r.texts[*l]).collect()
        }
        let now_t = PageLines { ids: Vec::new(), texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone() };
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
                // A line that only moved is not a text change: it goes as a run.
                if obk.len() == nbk.len() && obk.iter().zip(nbk).any(|(o, n)| !same_place(&old.pos[*o], &now.pos[*n])) {
                    fits = false;
                    break;
                }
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
                        made.push(TextOp::Line {
                            page: pid,
                            id: old.ids[obk[k]],
                            text: now.texts[l].clone(),
                            ctx: now.block_lines(bi),
                            seed,
                            ctx_at: places(&now.pos, nbk),
                        });
                    }
                } else {
                    let seed = st.next_id;
                    st.next_id += 1;
                    made.push(TextOp::Para {
                        page: pid,
                        old: obk.iter().map(|l| old.ids[*l]).collect(),
                        seed,
                        lines: now.block_lines(bi),
                        at: places(&now.pos, nbk),
                    });
                    ids.extend((0..nbk.len()).map(|k| line_id(seed, k)));
                }
            }
        }
        let next = if fits && ids.len() == now.texts.len() {
            out.extend(made);
            PageLines { ids, texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone() }
        } else {
            // Not told line by line (paragraphs were made, merged or moved): the changed run of lines, found from
            // both ends, goes as one paragraph write.
            if !old.ids.is_empty() {
                let (a, b, d, ids2, run) = splice(&old, &now, st.next_id);
                #[cfg(test)]
                SPLICES.with(|c| c.set(c.get() + 1));
                st.next_id += 1;
                let rows: Vec<usize> = (a..d).collect();
                out.push(TextOp::Para { page: pid, old: old.ids[a..b].to_vec(), seed: st.next_id - 1, lines: run, at: places(&now.pos, &rows) });
                PageLines { ids: ids2, texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone() }
            } else {
                st.gap.get_or_insert(format!("the text of page {} has no lines to follow", pi + 1));
                fresh(&now)
            }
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
    let _exact = pdfcraft_edit::ExactText::on(true);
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
        // Which line, or which run of lines (and the paragraphs it touches).
        let run: Option<(usize, usize)> = match step {
            TextOp::Line { id, .. } => tbl.ids.iter().position(|x| x == id).map(|i| (i, i + 1)),
            TextOp::Para { old, .. } => old
                .first()
                .and_then(|f| tbl.ids.iter().position(|x| x == f))
                .filter(|x| tbl.ids.get(*x..*x + old.len()).is_some_and(|w| w == old.as_slice()))
                .map(|x| (x, x + old.len())),
        };
        let Some((x, y)) = run else {
            st.desync.get_or_insert(format!("text step {step:?} finds no such line or paragraph here"));
            continue;
        };
        // The paragraphs the run touches, and every line of them: the new text is written over all of
        // them, the lines outside the run as they are.
        let span = match (tbl.blocks.iter().position(|b| b.contains(&x)), tbl.blocks.iter().position(|b| b.contains(&(y - 1)))) {
            (Some(bi), Some(bj)) if (bi..=bj).all(|k| consecutive(&tbl.blocks[k])) => Some((bi, bj)),
            _ => None,
        };
        // Rows with their places are written as they say, line by line; without, as paragraphs.
        let placed = matches!(step, TextOp::Para { lines, .. } if !lines.is_empty());
        if span.is_none() && !placed && matches!(step, TextOp::Para { .. }) {
            st.desync.get_or_insert(format!("text step {step:?} touches lines that are not in order"));
            continue;
        }
        let put = |cos: &mut pdfcraft_cos::Document, page: usize| -> Result<(), pdfcraft_edit::EditError> {
            match step {
                TextOp::Line { text, .. } => pdfcraft_edit::replace_line(cos, page, x, text).map(|_| ()),
                TextOp::Para { lines, at, .. } => {
                    if placed {
                        // The places the author gave, or (a line edit that became a write) the old lines' own.
                        let given: Option<Vec<[f64; 2]>> =
                            (at.len() == lines.len()).then(|| at.iter().map(|p| [p[0] as f64 / 100.0, p[1] as f64 / 100.0]).collect());
                        if let Some(places) = given.or_else(|| derive_places(cos, page, x, y, lines.len())) {
                            let rows: Vec<(String, [f64; 2])> = lines.iter().cloned().zip(places).collect();
                            if pdfcraft_edit::rewrite_lines(cos, page, x, y, &rows).is_ok() {
                                return Ok(());
                            }
                        }
                    }
                    let (bi, bj) = span.ok_or_else(|| pdfcraft_edit::EditError::Invalid("the lines are not in order".into()))?;
                    let (first, last) = (tbl.blocks[bi][0], *tbl.blocks[bj].last().unwrap());
                    // One row per line, each kept as it is: the width only has to be more than any row needs.
                    let style = pdfcraft_edit::BlockStyle { width: Some(14_000.0), ..Default::default() };
                    let mut all: Vec<&str> = tbl.texts[first..x].iter().map(|t| t.as_str()).collect();
                    all.extend(lines.iter().map(|t| t.as_str()));
                    all.extend(tbl.texts[y..=last].iter().map(|t| t.as_str()));
                    // The later paragraphs go first, so the numbers of the earlier ones hold.
                    for k in (bi + 1..=bj).rev() {
                        pdfcraft_edit::rewrite_block(cos, page, k, Some(""), &style)?;
                    }
                    pdfcraft_edit::rewrite_block(cos, page, bi, Some(&all.join("\n")), &style).map(|_| ())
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
                && read_page(s, pg).is_some_and(|r| r.texts == tbl.texts && r.blocks == tbl.blocks && same_places(&r.pos, &tbl.pos))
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
        let mut next = PageLines { ids: tbl.ids.clone(), texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone() };
        if let TextOp::Para { seed, lines, .. } = step {
            let mut texts = tbl.texts[..x].to_vec();
            texts.extend(lines.iter().cloned());
            texts.extend_from_slice(&tbl.texts[y..]);
            if texts == now.texts {
                let mut ids = tbl.ids[..x].to_vec();
                ids.extend(made(*seed, lines.len()));
                ids.extend_from_slice(&tbl.ids[y..]);
                next.ids = ids;
            } else {
                st.desync.get_or_insert("the paragraph did not come out as the others' did".to_string());
                next = fresh(&now);
            }
        } else if now.texts.len() != tbl.texts.len() {
            st.desync.get_or_insert("a line edit changed the number of lines".to_string());
            next = fresh(&now);
        }
        st.lines.insert(step.page(), next);
    }
    if done > 0 {
        let was_seen = doc.keysync.as_ref().is_some_and(|st| st.seen == doc.generation);
        doc.generation += 1;
        if was_seen
            && !own
            && let Some(st) = doc.keysync.as_mut()
        {
            st.seen = doc.generation;
        }
        if let Err(e) = crate::Session::refresh_scoped(doc, crate::Scope::Full) {
            crate::Session::show_released(doc);
            return Err(e);
        }
    }
    Ok(done)
}

const LINES_KEY: &[u8] = b"PpmLines";
const LINES_SUM: &[u8] = b"PpmLinesH";

/// A short fingerprint of a page's line texts: the saved ids only apply to the text they were saved with.
fn texts_sum(texts: &[String]) -> String {
    crate::sync_keys::blob_hash(texts.join("\n").as_bytes())[..32].to_string()
}

/// Write the line ids of every followed page whose ids are not the default (position + 1) into the page
/// dictionaries of `cos`, a copy made for the room's saved file. They are never written into the working
/// document, so a file the user saves or exports does not have them.
pub(crate) fn write_ids(cos: &mut pdfcraft_cos::Document, st: &KeySync) {
    for (pi, page) in pdfcraft_model::pages(cos).iter().enumerate() {
        let Some(Some(pid)) = page_ids(cos, &st.base_ids).get(pi).copied() else { continue };
        let Some(t) = st.lines.get(&pid) else { continue };
        if t.ids.iter().enumerate().all(|(k, id)| *id == k as u64 + 1) {
            continue;
        }
        // Ids with the top bit set go as the same bits read as a signed number.
        let ids: Vec<pdfcraft_cos::Object> = t.ids.iter().map(|id| pdfcraft_cos::Object::Int(*id as i64)).collect();
        let sum = texts_sum(&t.texts);
        let _ = cos.update_dict(page.obj, |d| {
            d.set(LINES_KEY.to_vec(), pdfcraft_cos::Object::Array(ids));
            d.set(LINES_SUM.to_vec(), pdfcraft_cos::PdfString::text(&sum));
        });
    }
}

/// Take the line ids out of the page dictionaries of a room's saved file (they stay out of the working
/// document) and return those that still fit the page's text.
pub(crate) fn read_ids(cos: &mut pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>, signed: bool) -> BTreeMap<u64, PageLines> {
    let mut out = BTreeMap::new();
    let mut found = false;
    for (pi, page) in pdfcraft_model::pages(cos).iter().enumerate() {
        if page.dict.get(LINES_KEY).is_none() {
            continue;
        }
        found = true;
        let ids: Vec<u64> = page
            .dict
            .get(LINES_KEY)
            .and_then(|o| cos.resolve(o).as_array().map(|a| a.iter().filter_map(|x| cos.resolve(x).as_int()).map(|n| n as u64).collect()))
            .unwrap_or_default();
        let sum = page.dict.get(LINES_SUM).and_then(|o| cos.resolve(o).as_string().map(|s| s.to_text()));
        if let (Some(pid), Some(r)) = (page_ids(cos, base).get(pi).copied().flatten(), read_page(cos, pi))
            && ids.len() == r.texts.len()
            && sum.as_deref() == Some(texts_sum(&r.texts).as_str())
        {
            out.insert(pid, PageLines { ids, texts: r.texts, blocks: r.blocks, pos: r.pos });
        }
        let _ = cos.update_dict(page.obj, |d| {
            d.remove(LINES_KEY);
            d.remove(LINES_SUM);
        });
    }
    // The copy the user saves must not carry the key anywhere in its bytes: a full rewrite drops the old
    // revision that holds it (a signed file cannot be rewritten; its earlier revision stays as it is).
    if found && !signed {
        cos.require_full_save();
    }
    out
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

    /// A page as lines: (line id, text).
    type Model = Vec<(u64, String)>;

    /// The lines a paragraph write makes, named from `seed`.
    fn wrap(seed: u64, lines: &[String]) -> Vec<(u64, String)> {
        lines.iter().enumerate().map(|(k, l)| (line_id(seed, k), l.clone())).collect()
    }

    fn apply(m: &mut Model, op: &TextOp) {
        match op {
            TextOp::Line { id, text, .. } => {
                for l in m.iter_mut() {
                    if l.0 == *id {
                        l.1 = text.clone();
                    }
                }
            }
            TextOp::Para { old, seed, lines, .. } => {
                let at = m.iter().position(|l| l.0 == old[0]).unwrap_or_else(|| panic!("{op:?} finds nothing in {m:?}"));
                assert!(m[at..].iter().map(|l| l.0).take(old.len()).eq(old.iter().copied()), "{op:?} is not a run of {m:?}");
                m.splice(at..at + old.len(), wrap(*seed, lines));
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
        for _ in 0..6000 {
            // A page of 9 lines in 3 paragraphs of 3.
            let base: Model = (0..9).map(|i| (i as u64 + 1, format!("b{i}"))).collect();
            let make = |rnd: &mut dyn FnMut(u64) -> u64, seeds: &mut u64| -> TextOp {
                *seeds += 1;
                if rnd(2) == 0 {
                    let l = rnd(9) as usize;
                    let text = format!("t{}", rnd(5));
                    let mut after: Vec<String> = base.iter().map(|x| x.1.clone()).collect();
                    after[l] = text.clone();
                    let p = l / 3 * 3;
                    TextOp::Line { page: 1, id: base[l].0, text, ctx: after[p..p + 3].to_vec(), seed: *seeds, ctx_at: Vec::new() }
                } else {
                    // A run of 1..=6 lines, replaced by 0..=4 lines (a paragraph, or several merged).
                    let from = rnd(9) as usize;
                    let len = 1 + rnd(6.min(9 - from as u64)) as usize;
                    let lines: Vec<String> = (0..rnd(5)).map(|k| format!("n{}{}", rnd(3), k)).collect();
                    TextOp::Para { page: 1, old: base[from..from + len].iter().map(|l| l.0).collect(), seed: *seeds, lines, at: Vec::new() }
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
