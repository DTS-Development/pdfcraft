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

/// One run of a line as the author's page draws it (see `pdfcraft_edit::Run`): what every side writes as it
/// is, so none of them has to choose a font, an encoding or a place again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRun {
    /// The font resource the author's page names, and the hash of the font it stands for (see `sync_fonts`).
    pub font: String,
    pub fh: String,
    /// The blob holding the font when the author made it (a generated one): whoever lacks it fetches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    /// The content operators of the run (state, `Tm` in page space, the glyphs), in hex.
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum TextOp {
    /// New text for one line. `ctx` is the paragraph's lines after the change, `seed` is what a
    /// conversion into a paragraph write names its new lines from.
    ///
    /// `ctx_at` is where those lines start on the author's page (see `Para::at`), for the same conversion.
    Line {
        page: u64,
        #[serde(with = "wire_id")]
        id: u64,
        text: String,
        ctx: Vec<String>,
        // A seed is a leased id, below 2^53 so far, so it goes as a number; wrapped as `Para::seed` is (a conversion
        // carries it there), so a larger one would not be rounded either.
        #[serde(with = "wire_id")]
        seed: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ctx_at: Vec<[i64; 2]>,
        /// The runs of the line as written, and of each line of `ctx` (empty: the side applying it chooses).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        runs: Vec<WireRun>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ctx_runs: Vec<Vec<WireRun>>,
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
        #[serde(with = "wire_ids")]
        old: Vec<u64>,
        #[serde(with = "wire_id")]
        seed: u64,
        lines: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        at: Vec<[i64; 2]>,
        /// The runs of each row as the author's page draws them: written as they are (empty: the rows are
        /// written from their text, in the style of the old lines).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        runs: Vec<Vec<WireRun>>,
    },
    /// Remove these lines, which the author's edit took away as other drawings of the text it edited (fake
    /// bold, an invisible text layer). Whoever applies it removes exactly them, judging nothing on its own
    /// page. A line that was written over meanwhile is no longer there to remove, and what replaced it stays.
    Drop {
        page: u64,
        #[serde(with = "wire_ids")]
        ids: Vec<u64>,
    },
}

/// A line id or seed on the wire: past 2^53 a decimal string, since the host and the server read the change's JSON into
/// JavaScript numbers, which would round it (the lines a paragraph write made, `line_id`, were then found nowhere on the
/// other side: a resync each time, #190); below, a number, as before. Either is read, so an earlier build's change reads.
mod wire_id {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    /// The largest whole number a double holds exactly (`Number.MAX_SAFE_INTEGER`).
    const SAFE: u64 = (1 << 53) - 1;

    #[derive(Deserialize)]
    #[serde(untagged)]
    pub(super) enum Id {
        Num(u64),
        Text(String),
    }

    impl Id {
        pub(super) fn get<E: Error>(self) -> Result<u64, E> {
            match self {
                Id::Num(n) => Ok(n),
                Id::Text(t) => t.parse().map_err(|_| E::custom(format!("not a line id: {t:?}"))),
            }
        }
    }

    pub(super) fn put<S: Serializer>(id: u64, s: S) -> Result<S::Ok, S::Error> {
        if id > SAFE { s.collect_str(&id) } else { s.serialize_u64(id) }
    }

    pub fn serialize<S: Serializer>(id: &u64, s: S) -> Result<S::Ok, S::Error> {
        put(*id, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        Id::deserialize(d)?.get()
    }
}

/// A list of line ids on the wire, each as [`wire_id`] has it.
mod wire_ids {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    struct One(u64);

    impl Serialize for One {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            super::wire_id::put(self.0, s)
        }
    }

    pub fn serialize<S: Serializer>(ids: &[u64], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(ids.iter().map(|i| One(*i)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
        Vec::<super::wire_id::Id>::deserialize(d)?.into_iter().map(super::wire_id::Id::get).collect()
    }
}

/// The id of line `k` of what a paragraph write made from `seed` (bit 63 apart from page-order ids).
pub fn line_id(seed: u64, k: usize) -> u64 {
    (1 << 63) | ((seed & ((1 << 50) - 1)) << 12) | (k.min(4095) as u64)
}

impl TextOp {
    pub fn page(&self) -> u64 {
        match self {
            TextOp::Line { page, .. } | TextOp::Para { page, .. } | TextOp::Drop { page, .. } => *page,
        }
    }
}

/// The blobs a step's runs carry (fonts the author made).
pub(crate) fn blobs_of(t: &TextOp) -> Vec<String> {
    match t {
        TextOp::Line { runs, ctx_runs, .. } => runs.iter().chain(ctx_runs.iter().flatten()).filter_map(|w| w.blob.clone()).collect(),
        TextOp::Para { runs, .. } => runs.iter().flatten().filter_map(|w| w.blob.clone()).collect(),
        TextOp::Drop { .. } => Vec::new(),
    }
}

/// The ids of the `n` lines a paragraph write from `seed` makes.
fn made(seed: u64, n: usize) -> Vec<u64> {
    (0..n).map(|k| line_id(seed, k)).collect()
}

/// `a`, a later write, aimed at the lines a write `by` made (`n` of them, from `by_seed`). Nothing is left
/// to write on when `by` deleted them: the deletion wins.
fn after(page: u64, by_seed: u64, n: usize, seed: u64, lines: &[String], at: &[[i64; 2]], runs: &[Vec<WireRun>]) -> Vec<TextOp> {
    let old = made(by_seed, n);
    if old.is_empty() {
        return vec![];
    }
    vec![TextOp::Para { page, old, seed, lines: lines.to_vec(), at: at.to_vec(), runs: runs.to_vec() }]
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
            (TextOp::Line { page, id, ctx, seed, ctx_at, ctx_runs, .. }, TextOp::Para { old, seed: by, lines: by_lines, .. }) if old.contains(id) => {
                if a_first {
                    vec![] // the rewrap is later and wins
                } else {
                    after(*page, *by, by_lines.len(), *seed, ctx, ctx_at, ctx_runs)
                }
            }
            (TextOp::Para { old, lines: mine_lines, seed: mine, page, .. }, TextOp::Line { id, ctx, seed, ctx_at, ctx_runs, .. }) if old.contains(id) => {
                if a_first {
                    // The line edit is later and wins: this write goes through, then the line edit as a write.
                    let mut v = vec![self.clone()];
                    v.extend(after(*page, *mine, mine_lines.len(), *seed, ctx, ctx_at, ctx_runs));
                    v
                } else {
                    vec![self.clone()]
                }
            }
            (TextOp::Para { page, old, seed, lines, at, runs }, TextOp::Para { old: old2, seed: by, lines: lines2, at: at2, runs: runs2, .. })
                if old.iter().any(|i| old2.contains(i)) =>
            {
                // The write that comes later wins where they meet, except that a deletion wins over any write:
                // then what either of them aimed at is deleted. The lines the other one made stand in for
                // the ones it replaced.
                let old = subst(old, old2, *by, lines2.len());
                let (seed_, lines_, at_, runs_) = if a_first {
                    if lines.is_empty() { (*seed, Vec::new(), Vec::new(), Vec::new()) } else { (*by, lines2.clone(), at2.clone(), runs2.clone()) }
                } else if lines2.is_empty() {
                    (*seed, Vec::new(), Vec::new(), Vec::new())
                } else {
                    (*seed, lines.clone(), at.clone(), runs.clone())
                };
                if old.is_empty() {
                    return vec![];
                }
                vec![TextOp::Para { page: *page, old, seed: seed_, lines: lines_, at: at_, runs: runs_ }]
            }
            // A removal of copies: the lines it names that a write meanwhile replaced are not there to remove.
            // A write that only covered lines the removal takes away goes with them (the removal wins), so what
            // it made goes too.
            (TextOp::Drop { page, ids }, TextOp::Para { old, seed, lines, .. }) => {
                let mut ids2: Vec<u64> = ids.iter().copied().filter(|i| !old.contains(i)).collect();
                if old.iter().all(|i| ids.contains(i)) {
                    ids2.extend(made(*seed, lines.len()));
                }
                if ids2.is_empty() { vec![] } else { vec![TextOp::Drop { page: *page, ids: ids2 }] }
            }
            (TextOp::Drop { page, ids }, TextOp::Drop { ids: gone, .. }) => {
                let ids: Vec<u64> = ids.iter().copied().filter(|i| !gone.contains(i)).collect();
                if ids.is_empty() { vec![] } else { vec![TextOp::Drop { page: *page, ids }] }
            }
            // A removal wins over an edit of the line it takes away.
            (TextOp::Line { id, .. }, TextOp::Drop { ids, .. }) if ids.contains(id) => vec![],
            // A write that covered lines the removal took away is a write of the rest (they are gone, so the
            // rest lies together).
            (TextOp::Para { page, old, seed, lines, at, runs }, TextOp::Drop { ids, .. }) if old.iter().any(|i| ids.contains(i)) => {
                let old: Vec<u64> = old.iter().copied().filter(|i| !ids.contains(i)).collect();
                if old.is_empty() {
                    return vec![];
                }
                vec![TextOp::Para { page: *page, old, seed: *seed, lines: lines.clone(), at: at.clone(), runs: runs.clone() }]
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
    /// How each line is drawn, besides where ([`look_of`]): a restyle that keeps the text is a change too.
    pub looks: Vec<u64>,
}

/// A page's lines, paragraphs and paragraph texts as the document holds them now.
struct Read {
    texts: Vec<String>,
    blocks: Vec<Vec<usize>>,
    pos: Vec<Option<[f64; 2]>>,
    /// How each line is drawn (its runs, as the page has them).
    runs: Vec<Vec<pdfcraft_edit::Run>>,
    looks: Vec<u64>,
}

/// A line's look on this side: its runs without where they are drawn (the place is followed apart). Only compared
/// with the same side's earlier reading.
fn look_of(runs: &[pdfcraft_edit::Run]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for r in runs {
        r.font.hash(&mut h);
        // The operator and its operands only (an `Op` also says where in the stream it was read).
        for op in r.ops.iter().filter(|o| o.op != b"Tm") {
            op.op.hash(&mut h);
            format!("{:?}", op.operands).hash(&mut h);
        }
    }
    h.finish()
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
    #[cfg(test)]
    READS.with(|c| c.set(c.get() + 1));
    let _capture = pdfcraft_edit::CaptureRuns::on();
    let lines = pdfcraft_edit::text_lines(cos, page).ok()?;
    let blocks = pdfcraft_edit::text_blocks(cos, page).ok()?;
    // The text of added items is not followed as lines: the items go as registers of their own (`sync_items`).
    let item = pdfcraft_edit::item_lines(cos, page, &lines);
    let at: BTreeMap<usize, usize> = (0..lines.len()).filter(|i| !item[*i]).enumerate().map(|(n, i)| (i, n)).collect();
    let blocks: Vec<pdfcraft_edit::TextBlock> = blocks
        .into_iter()
        .map(|mut b| {
            b.lines = b.lines.iter().filter_map(|l| at.get(l).copied()).collect();
            b
        })
        .filter(|b| !b.lines.is_empty())
        .collect();
    let lines: Vec<pdfcraft_edit::TextLine> = lines.into_iter().zip(item).filter(|(_, i)| !i).map(|(l, _)| l).collect();
    let pos = lines.iter().map(|l| l.is_upright().then(|| [l.origin_xy().0, l.origin_xy().1])).collect();
    let (texts, runs): (Vec<String>, Vec<Vec<pdfcraft_edit::Run>>) = lines.into_iter().map(|l| (l.text, l.runs)).unzip();
    let looks = runs.iter().map(|r| look_of(r)).collect();
    Some(Read { texts, blocks: blocks.into_iter().map(|b| b.lines).collect(), pos, runs, looks })
}

/// In shared editing an added text box is changed as a box ([`crate::Edit::UpdateContent`]), not as lines of the page:
/// its text goes as its own register, so an edit of its lines would reach no one. Refused, as the single editor
/// refuses what it cannot do (the editor's text tool picks the box first, so this is the tool's edge).
pub(crate) fn refuse_item_text(doc: &crate::Document, edit: &crate::Edit) -> Result<(), crate::EditError> {
    let (page, line, block) = match edit {
        crate::Edit::EditTextLine { page, line, .. } => (*page, Some(*line), None),
        crate::Edit::EditTextBlock { page, block, .. } => (*page, None, Some(*block)),
        _ => return Ok(()),
    };
    let (Some(_), Some(e)) = (doc.keysync.as_ref(), doc.editor.as_ref()) else { return Ok(()) };
    let Ok(lines) = pdfcraft_edit::text_lines(&e.cos, page) else { return Ok(()) };
    let item = pdfcraft_edit::item_lines(&e.cos, page, &lines);
    let hit = match (line, block) {
        (Some(l), _) => item.get(l).copied().unwrap_or(false),
        (_, Some(b)) => e.text_blocks(page).ok().and_then(|bs| bs.get(b).map(|b| b.lines.iter().any(|l| item.get(*l).copied().unwrap_or(false)))).unwrap_or(false),
        _ => false,
    };
    if hit {
        return Err(crate::EditError::Invalid("in shared editing an added text box is edited as a box: select it and change its text".into()));
    }
    Ok(())
}

/// Where the followed lines and paragraphs of a page (see `read_page`) stand among all of its own: for each followed
/// line its index in [`pdfcraft_edit::text_lines`], for each followed paragraph its index in
/// [`pdfcraft_edit::text_blocks`] (`None` when that paragraph also holds an added item's text). `None` when the page
/// has no added item: the two are the same.
type ItemMap = Option<(Vec<usize>, Vec<Option<usize>>)>;

fn item_map(cos: &pdfcraft_cos::Document, page: usize) -> ItemMap {
    let entries = pdfcraft_model::page(cos, page).and_then(|p| p.dict.get(b"Contents").cloned())?;
    let entries = match &*cos.resolve(&entries) {
        pdfcraft_cos::Object::Array(a) => a.clone(),
        _ => vec![entries],
    };
    if !entries.iter().any(|e| pdfcraft_edit::is_item_stream(cos, e)) {
        return None;
    }
    let lines = pdfcraft_edit::text_lines(cos, page).ok()?;
    let item = pdfcraft_edit::item_lines(cos, page, &lines);
    let raw: Vec<usize> = (0..lines.len()).filter(|i| !item[*i]).collect();
    let is_item = |l: &usize| item.get(*l).copied().unwrap_or(false);
    let blocks = pdfcraft_edit::text_blocks(cos, page).ok()?;
    let raw_blocks =
        blocks.iter().enumerate().filter(|(_, b)| !b.lines.iter().all(is_item)).map(|(k, b)| (!b.lines.iter().any(is_item)).then_some(k)).collect();
    Some((raw, raw_blocks))
}

/// The followed lines `x..y` (`x < y`) as a run of the page's own lines.
fn raw_span(map: &ItemMap, x: usize, y: usize) -> Result<(usize, usize), pdfcraft_edit::EditError> {
    let Some((raw, _)) = map else { return Ok((x, y)) };
    let bad = || pdfcraft_edit::EditError::Invalid("an added item's text stands among these lines".into());
    let (a, b) = (*raw.get(x).ok_or_else(bad)?, *raw.get(y.checked_sub(1).ok_or_else(bad)?).ok_or_else(bad)? + 1);
    if b - a != y - x {
        return Err(bad());
    }
    Ok((a, b))
}

/// The followed paragraph `k` as one of the page's own paragraphs.
fn raw_block(map: &ItemMap, k: usize) -> Result<usize, pdfcraft_edit::EditError> {
    let Some((_, blocks)) = map else { return Ok(k) };
    blocks.get(k).copied().flatten().ok_or_else(|| pdfcraft_edit::EditError::Invalid("an added item's text is in this paragraph".into()))
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The runs of the lines `rows` as they travel: one list per row. Empty when a row has no runs read or names a
/// font the page does not hold (the step then goes without, and whoever applies it chooses the style).
/// A font the editor made (its resource name starts with `PC`) goes as a blob the host uploads.
/// The fonts of one page as runs name them, for [`wire_rows`]: read once per page and diff.
#[derive(Default)]
struct PageWire {
    fonts: Option<Vec<(String, pdfcraft_cos::Object)>>,
    known: BTreeMap<String, (String, Option<String>)>,
}

fn wire_rows(st: &mut KeySync, cos: &pdfcraft_cos::Document, page: usize, now: &Read, rows: &[usize], wire: &mut PageWire) -> Vec<Vec<WireRun>> {
    let PageWire { fonts, known } = wire;
    let fonts = fonts.get_or_insert_with(|| crate::sync_fonts::page_fonts(cos, page));
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let Some(runs) = now.runs.get(*r).filter(|v| !v.is_empty()) else { return Vec::new() };
        let mut row = Vec::with_capacity(runs.len());
        for run in runs {
            if !known.contains_key(&run.font) {
                let Some((_, f)) = fonts.iter().find(|(n, _)| *n == run.font) else { return Vec::new() };
                let fh = crate::sync_fonts::font_hash(cos, f);
                let blob = if run.font.starts_with("PC") {
                    // A font made here goes out once: the same font (by its hash) names the blob it went as.
                    match st.font_blobs.get(&fh).filter(|h| st.blobs.contains_key(*h)) {
                        Some(h) => Some(h.clone()),
                        None => {
                            let Some(bytes) = crate::sync_fonts::export_font(cos, f) else { return Vec::new() };
                            let h = crate::sync_keys::blob_hash(&bytes);
                            if st.blobs.insert(h.clone(), std::sync::Arc::new(bytes)).is_none() {
                                st.outgoing.push(h.clone());
                            }
                            st.font_blobs.insert(fh.clone(), h.clone());
                            Some(h)
                        }
                    }
                } else {
                    None
                };
                known.insert(run.font.clone(), (fh, blob));
            }
            let (fh, blob) = known[&run.font].clone();
            row.push(WireRun { font: run.font.clone(), fh, blob, body: to_hex(&pdfcraft_content::serialize_ops(&run.ops)) });
        }
        out.push(row);
    }
    out
}

/// The runs a step carries, read back (`None` when they do not read: the step is then refused).
fn unwire(rows: &[Vec<WireRun>]) -> Option<Vec<Vec<pdfcraft_edit::Run>>> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|w| {
                    let bytes = from_hex(&w.body)?;
                    Some(pdfcraft_edit::Run { font: w.font.clone(), ops: pdfcraft_content::parse(&bytes).ops })
                })
                .collect()
        })
        .collect()
}

/// The fonts a step's runs name: author's resource name, font hash and blob.
fn wanted_fonts(rows: &[Vec<WireRun>]) -> Vec<(String, String, Option<String>)> {
    rows.iter().flatten().map(|w| (w.font.clone(), w.fh.clone(), w.blob.clone())).collect()
}

/// A paragraph is usable for line ids when its lines are consecutive.
fn consecutive(b: &[usize]) -> bool {
    !b.is_empty() && b.windows(2).all(|w| w[1] == w[0] + 1)
}

/// The page's lines as they stand, each named by its position (+1): what every side starts with.
fn fresh(r: &Read) -> PageLines {
    PageLines { ids: (1..=r.texts.len() as u64).collect(), texts: r.texts.clone(), blocks: r.blocks.clone(), pos: r.pos.clone(), looks: r.looks.clone() }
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
    /// How many times a page's text was read.
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times a received step was written again into an undo or redo state.
    pub(crate) static STATE_PUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times two pages' lines were paired by text ([`matched`]).
    pub(crate) static MATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
    let page_list = pdfcraft_model::pages(cos);
    let mut out = Vec::new();
    for (pi, pid) in ids.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))) {
        // What the page draws besides its text cannot be told as steps: a change of it is a gap. The old shape is the one
        // kept when the entry was last seen (the streams it named may be freed since).
        if let Some(new) = page_list.get(pi).and_then(|p| p.dict.get(b"Contents").cloned()) {
            match st.contents.get(&pid) {
                Some((was, _)) if *was == new => {}
                other => {
                    let shape = pdfcraft_edit::contents_shape(cos, &new);
                    if let Some((_, old_shape)) = other
                        && *old_shape != shape
                    {
                        st.gap.get_or_insert(format!("page {} changed in more than its text lines", pi + 1));
                    }
                    st.contents.insert(pid, (new, shape));
                }
            }
        }
        let Some(mut old) = st.lines.get(&pid).cloned() else { continue };
        let gone: Vec<u64> = st.dropped.iter().filter(|(p, _)| *p == pid).flat_map(|(_, v)| v.iter().copied()).collect();
        st.dropped.retain(|(p, _)| *p != pid);
        let Some(now) = read_page(cos, pi) else { continue };
        let mut wire = PageWire::default();
        // The copies the edit removed (fake bold, an invisible text layer) go as deletions of those lines: every
        // side removes exactly them, whatever its own page looks like. They are no part of the baseline any more.
        if !gone.is_empty() {
            let at: Vec<usize> = (0..old.ids.len()).filter(|i| gone.contains(&old.ids[*i])).collect();
            if !at.is_empty() {
                out.push(TextOp::Drop { page: pid, ids: at.iter().map(|i| old.ids[*i]).collect() });
            }
            let keep: Vec<usize> = (0..old.ids.len()).filter(|i| !at.contains(i)).collect();
            let map: BTreeMap<usize, usize> = keep.iter().enumerate().map(|(n, i)| (*i, n)).collect();
            old = PageLines {
                ids: keep.iter().map(|i| old.ids[*i]).collect(),
                texts: keep.iter().map(|i| old.texts[*i].clone()).collect(),
                pos: keep.iter().map(|i| old.pos[*i]).collect(),
                looks: keep.iter().map(|i| old.looks[*i]).collect(),
                blocks: old.blocks.iter().map(|b| b.iter().filter_map(|l| map.get(l).copied()).collect::<Vec<_>>()).filter(|b| !b.is_empty()).collect(),
            };
        }
        if old.texts == now.texts && same_places(&old.pos, &now.pos) && old.looks == now.looks {
            if !gone.is_empty() {
                st.lines.insert(pid, PageLines { ids: old.ids, texts: now.texts, blocks: now.blocks, pos: now.pos, looks: now.looks });
            }
            continue;
        }
        // The paragraphs before and after, paired from both ends; what is left in the middle pairs up in order
        // (a change that makes or merges paragraphs cannot be told as ops).
        fn sig(r: &PageLines, i: usize) -> Vec<(&String, u64)> {
            r.blocks[i].iter().map(|l| (&r.texts[*l], r.looks[*l])).collect()
        }
        let now_t = PageLines { ids: Vec::new(), texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone(), looks: now.looks.clone() };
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
                // A paragraph whose lines moved (a move of the page's text) is written anew where it now is, on its
                // own: a line edit someone makes meanwhile then meets only its paragraph.
                if obk.len() == nbk.len() && obk.iter().zip(nbk).any(|(o, n)| !same_place(&old.pos[*o], &now.pos[*n])) {
                    let seed = st.ids.take();
                    made.push(TextOp::Para {
                        page: pid,
                        old: obk.iter().map(|l| old.ids[*l]).collect(),
                        seed,
                        lines: now.block_lines(bi),
                        at: places(&now.pos, nbk),
                        runs: wire_rows(st, cos, pi, &now, nbk, &mut wire),
                    });
                    ids.extend((0..nbk.len()).map(|k| line_id(seed, k)));
                    continue;
                }
                if !changed {
                    if obk.len() != nbk.len() {
                        fits = false;
                        break;
                    }
                    ids.extend(obk.iter().map(|l| old.ids[*l]));
                } else if obk.len() == nbk.len() {
                    ids.extend(obk.iter().map(|l| old.ids[*l]));
                    for (k, l) in nbk.iter().enumerate().filter(|(k, l)| old.texts[obk[*k]] != now.texts[**l] || old.looks[obk[*k]] != now.looks[**l]).map(|(k, l)| (k, *l)) {
                        let seed = st.ids.take();
                        let runs = wire_rows(st, cos, pi, &now, &[l], &mut wire).into_iter().next().unwrap_or_default();
                        let ctx_runs = if runs.is_empty() { Vec::new() } else { wire_rows(st, cos, pi, &now, nbk, &mut wire) };
                        made.push(TextOp::Line {
                            page: pid,
                            id: old.ids[obk[k]],
                            text: now.texts[l].clone(),
                            ctx: now.block_lines(bi),
                            seed,
                            ctx_at: places(&now.pos, nbk),
                            runs,
                            ctx_runs,
                        });
                    }
                } else {
                    let seed = st.ids.take();
                    made.push(TextOp::Para {
                        page: pid,
                        old: obk.iter().map(|l| old.ids[*l]).collect(),
                        seed,
                        lines: now.block_lines(bi),
                        at: places(&now.pos, nbk),
                        runs: wire_rows(st, cos, pi, &now, nbk, &mut wire),
                    });
                    ids.extend((0..nbk.len()).map(|k| line_id(seed, k)));
                }
            }
        }
        let next = if fits && ids.len() == now.texts.len() {
            out.extend(made);
            PageLines { ids, texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone(), looks: now.looks.clone() }
        } else {
            // Not told line by line (paragraphs were made, merged or moved): the changed run of lines, found from
            // both ends, goes as one paragraph write.
            if !old.ids.is_empty() {
                let seed = st.ids.take();
                let (a, b, d, ids2, run) = splice(&old, &now, seed);
                #[cfg(test)]
                SPLICES.with(|c| c.set(c.get() + 1));
                let rows: Vec<usize> = (a..d).collect();
                let runs = wire_rows(st, cos, pi, &now, &rows, &mut wire);
                out.push(TextOp::Para { page: pid, old: old.ids[a..b].to_vec(), seed, lines: run, at: places(&now.pos, &rows), runs });
                PageLines { ids: ids2, texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone(), looks: now.looks.clone() }
            } else {
                st.gap.get_or_insert(format!("the text of page {} has no lines to follow", pi + 1));
                fresh(&now)
            }
        };
        st.lines.insert(pid, next);
    }
    out
}

/// A paragraph write that brings the runs of its rows (written as they are, see `write_step`).
fn with_runs(step: &TextOp) -> bool {
    matches!(step, TextOp::Para { runs, lines, .. } if !runs.is_empty() && runs.len() == lines.len())
}

/// A paragraph write whose rows say where they go, whatever lines they go over ([`between`]).
fn placed_rows(step: &TextOp) -> bool {
    matches!(step, TextOp::Para { at, lines, .. } if at.len() == lines.len()) || with_runs(step)
}

/// Write `step` over lines `x..y` of page `page` whose lines are `texts` in paragraphs `blocks` (the baseline's, or an
/// older state's).
#[allow(clippy::too_many_arguments)]
fn write_step(
    cos: &mut pdfcraft_cos::Document,
    page: usize,
    step: &TextOp,
    blobs: &BTreeMap<String, std::sync::Arc<Vec<u8>>>,
    x: usize,
    y: usize,
    texts: &[String],
    blocks: &[Vec<usize>],
) -> Result<(), pdfcraft_edit::EditError> {
    // Rows with their places are written as they say, line by line; without, as paragraphs.
    let placed = matches!(step, TextOp::Para { .. });
    // The runs the author's page has for what this step writes: written as they are, when they came.
    let given_runs: Option<Vec<Vec<WireRun>>> = match step {
        TextOp::Line { runs, .. } if !runs.is_empty() => Some(vec![runs.clone()]),
        TextOp::Para { runs, .. } if with_runs(step) => Some(runs.clone()),
        _ => None,
    };
    // The step names followed lines; the page's own count the lines of its added items too.
    let map = item_map(cos, page);
    let (rx, ry) = raw_span(&map, x, y)?;
    if let Some(rows) = &given_runs {
        let invalid = |m: String| pdfcraft_edit::EditError::Invalid(m);
        let parsed = unwire(rows).ok_or_else(|| invalid("the runs of the step do not read".into()))?;
        let fonts = crate::sync_fonts::resolve(cos, page, &wanted_fonts(rows), blobs).map_err(invalid)?;
        return pdfcraft_edit::place_lines(cos, page, rx, ry, &parsed, &fonts.names, &fonts.install).map(|_| ());
    }
    match step {
        TextOp::Drop { .. } => Ok(()),
        TextOp::Line { text, .. } => pdfcraft_edit::replace_line(cos, page, rx, text).map(|_| ()),
        TextOp::Para { lines, at, .. } => {
            if placed {
                // The places the author gave, or (a line edit that became a write) the old lines' own.
                let given: Option<Vec<[f64; 2]>> =
                    (at.len() == lines.len()).then(|| at.iter().map(|p| [p[0] as f64 / 100.0, p[1] as f64 / 100.0]).collect());
                if let Some(places) = given.or_else(|| derive_places(cos, page, rx, ry, lines.len())) {
                    let rows: Vec<(String, [f64; 2])> = lines.iter().cloned().zip(places).collect();
                    if pdfcraft_edit::rewrite_lines(cos, page, rx, ry, &rows).is_ok() {
                        return Ok(());
                    }
                }
            }
            // The paragraphs the run touches, and every line of them: the new text is written over all of
            // them, the lines outside the run as they are.
            let (bi, bj) = match (blocks.iter().position(|b| b.contains(&x)), blocks.iter().position(|b| b.contains(&(y - 1)))) {
                (Some(bi), Some(bj)) if (bi..=bj).all(|k| consecutive(&blocks[k])) => (bi, bj),
                _ => return Err(pdfcraft_edit::EditError::Invalid("the lines are not in order".into())),
            };
            let (Some(&first), Some(&last)) = (blocks[bi].first(), blocks[bj].last()) else {
                return Err(pdfcraft_edit::EditError::Invalid("a paragraph has no lines".into()));
            };
            // One row per line, each kept as it is: the width only has to be more than any row needs.
            let style = pdfcraft_edit::BlockStyle { width: Some(14_000.0), ..Default::default() };
            let mut all: Vec<&str> = texts[first..x].iter().map(|t| t.as_str()).collect();
            all.extend(lines.iter().map(|t| t.as_str()));
            all.extend(texts[y..=last].iter().map(|t| t.as_str()));
            // The later paragraphs go first, so the numbers of the earlier ones hold.
            for k in (bi + 1..=bj).rev() {
                pdfcraft_edit::rewrite_block(cos, page, raw_block(&map, k)?, Some(""), &style)?;
            }
            pdfcraft_edit::rewrite_block(cos, page, raw_block(&map, bi)?, Some(&all.join("\n")), &style).map(|_| ())
        }
    }
}

/// The working page before a write of a run after the first (see `apply_text`): how it looked, and the baseline's ids
/// and texts as the writes before had left them.
struct Mark {
    look: Option<Look>,
    ids: Vec<u64>,
    texts: Vec<String>,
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
    // Each write looks its page up several times (the edit, the fonts, the look), in the working document and in the
    // states: the page tree is walked once, not each time (a move of many paragraphs on a page of a long document).
    let pages_found = pdfcraft_model::PageCache::on();
    let mut budget = Budget::new();
    let mut k = 0;
    while let Some(&step) = steps.get(k) {
        k += 1;
        // The baseline first: the page's text as it is before this step.
        let (page, pages) = {
            let (Some(st), Some(editor)) = (doc.keysync.as_ref(), doc.editor.as_ref()) else { return Ok(done) };
            let ids = page_ids(&editor.cos, &st.base_ids);
            (ids.iter().position(|p| *p == Some(step.page())), ids.len())
        };
        let Some(page) = page else { continue };
        ensure_lines(doc, page);
        let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_mut()) else { return Ok(done) };
        let Some(tbl) = st.lines.get(&step.page()).cloned() else { continue };
        // Removal of copies: exactly the lines named, one by one.
        if let TextOp::Drop { ids, .. } = step {
            let mut at: Vec<usize> = ids.iter().filter_map(|i| tbl.ids.iter().position(|x| x == i)).collect();
            at.sort_unstable();
            at.dedup();
            if at.is_empty() {
                continue;
            }
            let put = |cos: &mut pdfcraft_cos::Document, page: usize, at: &[usize]| -> Result<(), pdfcraft_edit::EditError> {
                let map = item_map(cos, page);
                for k in at.iter().rev() {
                    let (a, b) = raw_span(&map, *k, *k + 1)?;
                    pdfcraft_edit::rewrite_lines(cos, page, a, b, &[])?;
                }
                Ok(())
            };
            let was = page_look(&editor.cos, page);
            // (Only when there are states to take it.)
            let (before, reads) = (editor.cos.clone(), if editor.undo.is_empty() && editor.redo.is_empty() { None } else { read_nums(&editor.cos, page) });
            if let Err(e) = put(&mut editor.cos, page, &at) {
                st.desync.get_or_insert(format!("text step {step:?} was refused: {e}"));
                continue;
            }
            let changes = editor.cos.changes_since(&before);
            budget.arm();
            let cost = Budget::cost(tbl.texts.len(), pages, 1);
            // The same in the older states, on the lines they have there (see `locate_in`); a state that holds the page
            // as it was takes what was written (see `take_changes`), one whose page reads the same is written the same.
            editor.put_in_lists(|list, s| {
                if reads.as_ref().is_some_and(|r| s.take_changes(&before, &changes, r)) {
                    return true;
                }
                #[cfg(test)]
                STATE_PUTS.with(|c| c.set(c.get() + 1));
                let Some((pg, same)) = state_page(s, &st.base_ids, step.page(), was.as_ref()) else { return true };
                // (A state without the page has nothing to write: it costs nothing.)
                if !budget.take(list, cost) {
                    return false;
                }
                if same {
                    return put(s, pg, &at).is_ok();
                }
                let Some(r) = read_page(s, pg) else { return false };
                let inv = paired(&tbl, &r);
                let Some(mut here) = at.iter().map(|k| locate_in(&tbl, &r, &inv, *k, *k + 1)).collect::<Option<Vec<usize>>>() else { return false };
                here.sort_unstable();
                here.dedup();
                put(s, pg, &here).is_ok()
            });
            done += 1;
            if own {
                continue;
            }
            let Some(now) = read_page(&editor.cos, page) else { continue };
            let keep: Vec<usize> = (0..tbl.ids.len()).filter(|i| !at.contains(i)).collect();
            let mut next = PageLines { ids: keep.iter().map(|i| tbl.ids[*i]).collect(), texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone(), looks: now.looks.clone() };
            if keep.iter().map(|i| &tbl.texts[*i]).ne(now.texts.iter()) {
                st.desync.get_or_insert("the lines removed did not leave the others' text".to_string());
                next = fresh(&now);
            }
            st.lines.insert(step.page(), next);
            continue;
        }
        // A run of paragraph writes on this page that bring their runs (a move of many paragraphs is one each) goes in
        // together: the page is read once for all of them, not once each, and so is a state that holds the page as it
        // was (`take_changes`). Each is still written as it would be alone, in order, here and in the states, so the
        // page and the states come out the same however the changes are batched.
        // (So when every write comes out as its rows say. When one does not, the run ends in a resync, as one by one;
        // only on the way there it differs: the later writes of the run still go in here, where one by one they found
        // their lines no more, and a state that needs the page's lines between is dropped, see `Mark`.)
        // (`own`, the person's steps put back after the others': one by one the baseline did not move, so a second
        // write of the run went at the place its lines had before the first. A take can hold several such writes on a
        // page that change its number of lines (paragraphs rewritten with more or fewer lines, then taken together);
        // in a run each goes where the writes before left its lines, which is where the person wrote it.)
        let was = page_look(&editor.cos, page);
        // (Only when there are states to take it.)
        let (before, reads) = (editor.cos.clone(), if editor.undo.is_empty() && editor.redo.is_empty() { None } else { read_nums(&editor.cos, page) });
        // The baseline's ids and texts as the writes leave them.
        let (mut ids, mut texts) = (tbl.ids.clone(), tbl.texts.clone());
        let mut wrote: Vec<(&TextOp, usize, usize)> = Vec::new();
        // Before each write after the first, for the states (when there are any).
        let mut marks: Vec<Mark> = Vec::new();
        let states = !(editor.undo.is_empty() && editor.redo.is_empty());
        let mut next_step = Some(step);
        while let Some(step) = next_step.take() {
            // Which line, or which run of lines (and the paragraphs it touches).
            let run: Option<(usize, usize)> = match step {
                TextOp::Line { id, .. } => ids.iter().position(|x| x == id).map(|i| (i, i + 1)),
                TextOp::Drop { .. } => None,
                TextOp::Para { old, .. } => old
                    .first()
                    .and_then(|f| ids.iter().position(|x| x == f))
                    .filter(|x| ids.get(*x..*x + old.len()).is_some_and(|w| w == old.as_slice()))
                    .map(|x| (x, x + old.len())),
            };
            match run {
                None => {
                    st.desync.get_or_insert(format!("text step {step:?} finds no such line or paragraph here"));
                }
                Some((x, y)) => {
                    let mark = (states && !wrote.is_empty())
                        .then(|| Mark { look: page_look(&editor.cos, page), ids: ids.clone(), texts: texts.clone() });
                    // (The texts and paragraphs are those of the run's baseline, not of the page as the writes before left
                    // it: a write in the run brings its runs and does not read them, see `write_step`.)
                    debug_assert!(wrote.is_empty() || with_runs(step));
                    match write_step(&mut editor.cos, page, step, &st.blobs, x, y, &tbl.texts, &tbl.blocks) {
                        Err(e) => {
                            st.desync.get_or_insert(format!("text step {step:?} was refused: {e}"));
                        }
                        Ok(()) => {
                            marks.extend(mark);
                            if let TextOp::Para { seed, lines, .. } = step {
                                ids.splice(x..y, made(*seed, lines.len()));
                                texts.splice(x..y, lines.iter().cloned());
                            }
                            wrote.push((step, x, y));
                        }
                    }
                }
            }
            // The next step joins the run when it is another such write on this page.
            if let Some(&n) = steps.get(k).filter(|n| n.page() == step.page() && with_runs(n) && with_runs(step)) {
                k += 1;
                next_step = Some(n);
            }
        }
        if wrote.is_empty() {
            continue;
        }
        // The same in the older states, on the lines they have there (see `locate_in`). A state without the page is
        // older than it and has nothing to change; a state with the page but not the lines is dropped (`put_in_states`).
        // A state that holds the page as it was (an edit elsewhere since) takes what was written, sharing it
        // (`take_changes`); one whose page only reads the same is written the same way, without reading it.
        let changes = editor.cos.changes_since(&before);
        budget.arm();
        let cost = Budget::cost(tbl.texts.len(), pages, wrote.len());
        let blobs = &st.blobs;
        // The page's lines before each write after the first (with the ids they had then), read when a state needs them:
        // from the page as it was, with the writes before put in again (a write comes out the same each time it is
        // made; that copies of the room agree byte for byte rests on it too). `replay` is that page and how many of the
        // writes it has; a state that needs an earlier one starts it again.
        let mut lines_at: Vec<Option<PageLines>> = vec![None; marks.len()];
        let mut replay: Option<(pdfcraft_cos::Document, usize)> = None;
        editor.put_in_lists(|list, s| {
            if reads.as_ref().is_some_and(|r| s.take_changes(&before, &changes, r)) {
                return true;
            }
            #[cfg(test)]
            STATE_PUTS.with(|c| c.set(c.get() + 1));
            let Some((pg, mut same)) = state_page(s, &st.base_ids, step.page(), was.as_ref()) else { return true };
            // (A state without the page has nothing to write: it costs nothing.)
            if !budget.take(list, cost) {
                return false;
            }
            for (i, (step, x, y)) in wrote.iter().enumerate() {
                // The baseline as it was before this write, and whether the state's page reads as the page did then.
                let tbl = match i.checked_sub(1) {
                    None => &tbl,
                    Some(m) => {
                        let Mark { look, ids, texts } = &marks[m];
                        same = look.as_ref().is_some_and(|w| page_look(s, pg).is_some_and(|l| same_look(&l, w)));
                        if lines_at[m].is_none() && !same {
                            if replay.as_ref().is_none_or(|(_, n)| *n > m + 1) {
                                replay = Some((before.clone(), 0));
                            }
                            let Some((cos, n)) = replay.as_mut() else { return false };
                            while *n <= m {
                                let (step, x, y) = wrote[*n];
                                if write_step(cos, page, step, blobs, x, y, &tbl.texts, &tbl.blocks).is_err() {
                                    return false;
                                }
                                *n += 1;
                            }
                            let Some(now) = read_page(cos, page) else { return false };
                            // A write before came out otherwise than its rows say (the run ends in a resync): the lines
                            // this one was aimed at are not where the ids put them. The state is not guessed at.
                            if now.texts != *texts {
                                return false;
                            }
                            lines_at[m] = Some(PageLines { ids: ids.clone(), ..fresh(&now) });
                        }
                        match &lines_at[m] {
                            Some(t) => t,
                            None => &tbl,
                        }
                    }
                };
                let ok = if same {
                    write_step(s, pg, step, blobs, *x, *y, &tbl.texts, &tbl.blocks).is_ok()
                } else {
                    let Some(r) = read_page(s, pg) else { return false };
                    let inv = paired(tbl, &r);
                    // A paragraph write whose rows say where they go can also go over the state's lines between the same
                    // neighbours (the state has them elsewhere or worded otherwise: an edit of the person's that this
                    // write meets). Undo then takes back only what is left of that edit. Not a line edit: one line between
                    // two neighbours would also go over the lines of the person's around it, which their undo would then
                    // lose.
                    let span = locate_in(tbl, &r, &inv, *x, *y)
                        .map(|sx| (sx, sx + (y - x)))
                        .or_else(|| if placed_rows(step) { between(tbl, &r, &inv, *x, *y) } else { None });
                    span.is_some_and(|(sx, sy)| write_step(s, pg, step, blobs, sx, sy, &r.texts, &r.blocks).is_ok())
                };
                if !ok {
                    return false;
                }
            }
            true
        });
        done += wrote.len();
        if own {
            continue;
        }
        // The baseline moves to what the page now holds.
        let Some(now) = read_page(&editor.cos, page) else { continue };
        let mut next = PageLines { ids: tbl.ids.clone(), texts: now.texts.clone(), blocks: now.blocks.clone(), pos: now.pos.clone(), looks: now.looks.clone() };
        if wrote.iter().any(|(s, ..)| matches!(s, TextOp::Para { .. })) {
            if texts == now.texts {
                next.ids = ids;
            } else {
                st.desync.get_or_insert(format!("the paragraph did not come out as the others' did: {:?} on {:?} gave {:?}", wrote, tbl.texts, now.texts));
                next = fresh(&now);
            }
        } else if now.texts.len() != tbl.texts.len() {
            st.desync.get_or_insert("a line edit changed the number of lines".to_string());
            next = fresh(&now);
        }
        st.lines.insert(step.page(), next);
    }
    drop(pages_found);
    if done > 0 {
        let was_seen = doc.keysync.as_ref().is_some_and(|st| st.seen == doc.generation);
        doc.generation += 1;
        if was_seen
            && !own
            && let Some(st) = doc.keysync.as_mut()
        {
            st.seen = doc.generation;
        }
        if let Err(e) = crate::Session::sync_refresh(doc, crate::Scope::Full) {
            crate::Session::show_released(doc);
            return Err(e);
        }
    }
    Ok(done)
}

/// A short fingerprint of a page's line texts: the ids only apply to the text they were made for.
fn texts_sum(texts: &[String]) -> String {
    crate::sync_keys::blob_hash(texts.join("\n").as_bytes())[..32].to_string()
}

/// The ids of the lines of every followed page whose ids are not the default (position + 1), as the meta that
/// goes with the room's saved copy: whoever opens that copy names the lines as the room does. The ids are
/// decimal strings (a number would lose its low bits in a host that reads JSON into doubles). `None` when
/// every page still has the default ids.
pub(crate) fn meta_of(st: &KeySync) -> Option<String> {
    let mut pages = serde_json::Map::new();
    for (pid, t) in &st.lines {
        if t.ids.iter().enumerate().all(|(k, id)| *id == k as u64 + 1) {
            continue;
        }
        let ids: Vec<serde_json::Value> = t.ids.iter().map(|id| serde_json::Value::String(id.to_string())).collect();
        pages.insert(pid.to_string(), serde_json::json!({ "sum": texts_sum(&t.texts), "ids": ids }));
    }
    // The pages' ids when they are not their places (a page the file came with was deleted or moved): whoever opens
    // the copy would otherwise name them by place, differently from the others.
    let order = st.last_order();
    let moved = order.iter().enumerate().any(|(k, id)| *id != k as u64 + 1);
    if pages.is_empty() && !moved {
        return None;
    }
    let mut meta = serde_json::json!({ "v": 1, "lines": pages });
    if moved {
        meta["pages"] = order.iter().map(|id| serde_json::Value::String(id.to_string())).collect();
    }
    Some(meta.to_string())
}

/// The page ids a room's meta holds, in page order, when it holds them for `count` pages (`None` without any). A
/// list that does not read or is not as long goes to `bad`. A document whose last page was deleted holds a stand-in
/// page under its own id: the meta lists no page then.
pub(crate) fn pages_from_meta(meta: &str, count: usize, bad: &mut Vec<String>) -> Option<Vec<u64>> {
    let v = serde_json::from_str::<serde_json::Value>(meta).ok()?;
    let list = v.get("pages")?;
    let ids: Option<Vec<u64>> = list.as_array().and_then(|a| a.iter().map(|x| x.as_str()?.parse().ok()).collect::<Option<_>>());
    match ids {
        Some(ids) if ids.len() == count => Some(ids),
        Some(ids) if ids.is_empty() => None,
        _ => {
            bad.push(format!("the meta names {} page(s), the copy has {count}", list.as_array().map_or(0, Vec::len)));
            None
        }
    }
}

/// The line ids a room's meta holds, with what did not fit: a page the meta names whose text is not the one the
/// ids were made for, or a meta that does not read. Those pages count
/// from 1 here and so would name lines differently from the others: the caller asks for a resync.
pub(crate) fn lines_from_meta(
    cos: &pdfcraft_cos::Document,
    base: &BTreeMap<pdfcraft_cos::ObjRef, u64>,
    meta: &str,
) -> (BTreeMap<u64, PageLines>, Vec<String>) {
    let mut out = BTreeMap::new();
    let Some(v) = serde_json::from_str::<serde_json::Value>(meta).ok().filter(serde_json::Value::is_object) else {
        return (out, vec!["the meta does not read".to_string()]);
    };
    // A meta without `lines` (`{}`, the room's copy of a file whose lines keep their places) holds none.
    let Some(pages) = v.get("lines").map_or(Some(serde_json::Map::new()), |l| l.as_object().cloned()) else {
        return (out, vec!["the meta does not read".to_string()]);
    };
    let mut bad: Vec<String> = Vec::new();
    for (pi, pid) in page_ids(cos, base).into_iter().enumerate() {
        let Some(pid) = pid else { continue };
        let Some(entry) = pages.get(&pid.to_string()) else { continue };
        let ids: Option<Vec<u64>> = entry.get("ids").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()?.parse().ok()).collect());
        match (ids, read_page(cos, pi)) {
            (Some(ids), Some(r)) if ids.len() == r.texts.len() && entry.get("sum").and_then(|x| x.as_str()) == Some(texts_sum(&r.texts).as_str()) => {
                out.insert(pid, PageLines { ids, texts: r.texts, blocks: r.blocks, pos: r.pos, looks: r.looks });
            }
            _ => bad.push(format!("page {pid} is not the text its line ids were made for")),
        }
    }
    // A page the meta names that the copy does not have was deleted (a meta saved before deleted pages were left
    // out of it): its id is never given again, so nothing follows its lines.
    (out, bad)
}

/// Hook for the edit path: the baseline of the page whose text is about to be edited. What was changed
/// before is told first (the baseline must be what the page holds when the edit starts).
pub(crate) fn before_edit(doc: &mut crate::Document, edit: &crate::Edit) {
    let _ = pdfcraft_edit::take_dropped_copies();
    if doc.keysync.is_none() {
        return;
    }
    // A move of the page's own text lines changes them as a text edit does: their new places go out as line steps.
    let text_page = match edit {
        crate::Edit::EditTextLine { page, .. } | crate::Edit::EditTextBlock { page, .. } => Some(page),
        crate::Edit::MoveObjects { page, objects, .. } if objects.iter().any(|o| o.kind == pdfcraft_edit::ObjectKind::Text) => Some(page),
        _ => None,
    };
    if let Some(page) = text_page {
        let told = crate::Session::diff_sync(doc);
        if let Some(st) = doc.keysync.as_mut() {
            st.stash.extend(told);
        }
        ensure_lines(doc, *page);
    } else if let crate::Edit::EditPageImage { page, index, change: crate::ImageEdit::Delete } = edit {
        // Told one at a time: the names the page's other pictures keep are those of the document as it is now.
        let told = crate::Session::diff_sync(doc);
        let cos = doc.editor.as_ref().map(|e| &e.cos);
        if let Some(st) = doc.keysync.as_mut() {
            st.stash.extend(told);
            st.obj_pending = cos.and_then(|c| crate::sync_objs::names_after_delete(c, *page, *index));
        }
    } else if crate::sync_keys::rewrites_document(edit) {
        // The lines' ids are carried over the rewrite from what was told last (see `carry_over`).
        let told = crate::Session::diff_sync(doc);
        if let Some(st) = doc.keysync.as_mut() {
            st.stash.extend(told);
        }
    }
}

/// What a page's text is read from: its resources and its content streams (resolved one level).
type Look = (Option<std::sync::Arc<pdfcraft_cos::Object>>, Vec<std::sync::Arc<pdfcraft_cos::Object>>);

fn read_from(cos: &pdfcraft_cos::Document, dict: &pdfcraft_cos::Dict) -> Look {
    use pdfcraft_cos::Object;
    let res = dict.get(b"Resources").map(|r| cos.resolve(r));
    let parts = match dict.get(b"Contents").map(|c| cos.resolve(c)) {
        None => Vec::new(),
        Some(c) => match &*c {
            Object::Array(v) => v.iter().map(|e| cos.resolve(e)).collect(),
            _ => vec![c.clone()],
        },
    };
    (res, parts)
}

/// The objects page `page`'s text is read from, by number: the page itself, its resources and its content streams.
/// `None` when the page takes its resources from the page tree (a state holding these objects could still read
/// otherwise).
///
/// The fonts the resources name are not among them: a step never writes over a font in place. A font it needs comes
/// in under a new number (`sync_fonts::resolve` copies it) and is put in the resources, which then are among the
/// changes, and whatever the changed objects point at is compared too ([`pdfcraft_cos::Document::take_changes`]).
/// Growing a font where it is would make a state that takes the changes show text its older copy of the font lacks:
/// add the font numbers here then.
fn read_nums(cos: &pdfcraft_cos::Document, page: usize) -> Option<Vec<u32>> {
    use pdfcraft_cos::Object;
    let p = pdfcraft_model::page(cos, page)?;
    let raw = cos.get(p.obj);
    let dict = raw.as_dict()?;
    let mut nums = vec![p.obj.num];
    if let Object::Ref(r) = dict.get(b"Resources")? {
        nums.push(r.num);
    }
    if let Some(Object::Ref(r)) = dict.get(b"Contents") {
        nums.push(r.num);
    }
    if let Object::Array(v) = &*dict.get(b"Contents").map(|c| cos.resolve(c)).unwrap_or_else(|| std::sync::Arc::new(Object::Null)) {
        nums.extend(v.iter().filter_map(|e| if let Object::Ref(r) = e { Some(r.num) } else { None }));
    }
    Some(nums)
}

/// [`read_from`] page `page` of `cos`.
fn page_look(cos: &pdfcraft_cos::Document, page: usize) -> Option<Look> {
    pdfcraft_model::page(cos, page).map(|p| read_from(cos, &p.dict))
}

/// Where the page with id `id` is in an undo or redo state, and whether it reads as `was` (then its text is the one
/// the step was written on, and the state needs no reading).
fn state_page(s: &pdfcraft_cos::Document, base: &BTreeMap<pdfcraft_cos::ObjRef, u64>, id: u64, was: Option<&Look>) -> Option<(usize, bool)> {
    let pages = pdfcraft_model::pages(s);
    let pg = pages.iter().position(|p| crate::sync_keys::page_id(s, p, base) == Some(id))?;
    let same = was.is_some_and(|w| same_look(&read_from(s, &pages[pg].dict), w));
    Some((pg, same))
}

/// Whether two looks are the same: the same objects (most often, a state sharing the page) or equal ones.
fn same_look(a: &Look, b: &Look) -> bool {
    use std::sync::Arc;
    let one = |x: &Arc<pdfcraft_cos::Object>, y: &Arc<pdfcraft_cos::Object>| Arc::ptr_eq(x, y) || x == y;
    let res = match (&a.0, &b.0) {
        (Some(x), Some(y)) => one(x, y),
        (None, None) => true,
        _ => false,
    };
    res && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(|(x, y)| one(x, y))
}

/// Whether two pages' `/Contents` are the same streams with the same bytes (then their text is too).
fn same_contents(a: &pdfcraft_cos::Document, pa: &pdfcraft_cos::Dict, b: &pdfcraft_cos::Document, pb: &pdfcraft_cos::Dict) -> bool {
    use pdfcraft_cos::Object;
    let (Some(x), Some(y)) = (pa.get(b"Contents"), pb.get(b"Contents")) else { return pa.get(b"Contents").is_none() && pb.get(b"Contents").is_none() };
    let parts = |d: &pdfcraft_cos::Document, o: &Object| -> Vec<std::sync::Arc<Object>> {
        match &*d.resolve(o) {
            Object::Array(v) => v.iter().map(|e| d.resolve(e)).collect(),
            _ => vec![d.resolve(o)],
        }
    };
    pa.get(b"Resources") == pb.get(b"Resources") && parts(a, x) == parts(b, y)
}

/// What one received change (all its text steps together) may spend writing into the undo and redo states that do
/// not take it whole ([`pdfcraft_cos::Document::take_changes`]), in µs: the nearest states are written first, and the
/// first one past the budget is dropped with all older ones ([`Editor::put_in_states`]), so a long history on the
/// page being edited together does not make every change it receives slower, however many steps the change has (a
/// move of many paragraphs is one step each). The nearest state of each list (undo, redo) always takes every step:
/// what was just undone can still be redone.
///
/// Counted, not timed: a state's cost is estimated from the page's lines and the document's pages (release
/// measurements: about 20 µs a line to read, locate and write, and 4 µs a page to find the page in a state, once for
/// a run of writes), so the same steps keep the same states on every machine, in tests, and in wasm, which has no
/// clock.
const STATE_BUDGET_US: u64 = 50_000;

/// The share of [`STATE_BUDGET_US`] a received change has left, for the undo and redo lists together.
struct Budget {
    left: u64,
    /// The nearest state of each list (undo, redo) is still to come for this step: it is written whatever is left.
    first: [bool; 2],
}

impl Budget {
    fn new() -> Self {
        Budget { left: STATE_BUDGET_US, first: [true; 2] }
    }

    /// What writing `writes` steps (a run written together) into a state costs, on a page of `lines` lines in a
    /// document of `pages` pages: the page is found once for the run ([`pdfcraft_model::PageCache`]).
    fn cost(lines: usize, pages: usize, writes: usize) -> u64 {
        4 * pages as u64 + writes as u64 * (200 + 20 * lines as u64)
    }

    /// The next step (or run of steps written together) begins: the nearest states are to take it too.
    fn arm(&mut self) {
        self.first = [true; 2];
    }

    /// Whether one more state of `list` (0 undo, 1 redo) may be written at `cost` (it is taken). Past the budget
    /// only for the nearest states.
    fn take(&mut self, list: usize, cost: u64) -> bool {
        let ok = std::mem::take(&mut self.first[list]) || self.left >= cost;
        self.left = self.left.saturating_sub(cost);
        ok
    }
}

/// The line of the state's page `r` each baseline line is paired with by text ([`matched`]); made once per state for
/// [`locate_in`] and [`between`].
fn paired(tbl: &PageLines, r: &Read) -> Vec<Option<usize>> {
    let mut inv = vec![None; tbl.texts.len()];
    for (j, i) in matched(&tbl.texts, &r.texts).into_iter().enumerate() {
        if let Some(i) = i {
            inv[i] = Some(j);
        }
    }
    inv
}

/// Where lines `x..y` of the baseline `tbl` are on an older state's page `r` (the first of them): the state has them
/// in the same places, paired by text in order ([`matched`]) or, between two paired lines with as many lines between
/// them on both sides, by their place in that run (a line written over since, by someone or by an edit undo would
/// take back). `None` when the state has no such lines. `inv` is the pairing, made once per state ([`paired`]).
fn locate_in(tbl: &PageLines, r: &Read, inv: &[Option<usize>], x: usize, y: usize) -> Option<usize> {
    let paired = inv.get(x).copied().flatten().filter(|sx| (x..y).all(|i| inv[i] == Some(sx + i - x)));
    let sx = match paired {
        Some(sx) => sx,
        None => {
            let (t0, s0) = (0..x).rev().find_map(|i| Some((i + 1, inv[i]? + 1))).unwrap_or((0, 0));
            let (t1, s1) = (y..tbl.texts.len()).find_map(|i| Some((i, inv[i]?))).unwrap_or((tbl.texts.len(), r.texts.len()));
            if s1 < s0 || t1 - t0 != s1 - s0 {
                return None;
            }
            let sx = s0 + (x - t0);
            // Another unpaired line of the run in a paragraph with these may be where their words went (a word
            // pushed to the next line by an edit before): the place says nothing then.
            if mixed(&tbl.blocks, t0..t1, x..y) || mixed(&r.blocks, s0..s1, sx..sx + (y - x)) {
                return None;
            }
            sx
        }
    };
    (x..y).all(|i| inv[i].is_none_or(|k| k == sx + i - x) && same_place(&tbl.pos[i], &r.pos[sx + i - x])).then_some(sx)
}

/// The lines of an older state's page `r` that stand where lines `x..y` of the baseline `tbl` do: those between the
/// nearest lines before and after the run that both have, paired by text ([`matched`]), when no other line lies between
/// them and the lines of the run the state also has are among them. `None` when the state has no such lines, or when
/// a neighbour's text is on either page more than once (which line it is would be a guess: writing over someone's
/// lines by mistake is worse than losing the step).
/// `inv` is the pairing [`locate_in`] was given ([`paired`]).
fn between(tbl: &PageLines, r: &Read, inv: &[Option<usize>], x: usize, y: usize) -> Option<(usize, usize)> {
    let once = |i: usize| {
        let t = &tbl.texts[i];
        tbl.texts.iter().filter(|u| *u == t).count() == 1 && r.texts.iter().filter(|u| *u == t).count() == 1
    };
    // The neighbours: the lines right before and right after the run, or the page's ends.
    let s0 = match x.checked_sub(1) {
        None => 0,
        Some(i) => once(i).then_some(inv[i]? + 1)?,
    };
    let s1 = if y == tbl.texts.len() { r.texts.len() } else { once(y).then_some(inv[y]?)? };
    (s0 < s1 && (x..y).all(|i| inv[i].is_none_or(|k| (s0..s1).contains(&k)))).then_some((s0, s1))
}

/// Whether a line of `run` outside `these` is in a paragraph (`blocks`) with one of `these`.
fn mixed(blocks: &[Vec<usize>], run: std::ops::Range<usize>, these: std::ops::Range<usize>) -> bool {
    blocks.iter().any(|b| b.iter().any(|i| these.contains(i)) && b.iter().any(|i| run.contains(i) && !these.contains(i)))
}

/// Which line of `old` each line of `new` is, by the longest run of texts the two share in order (`None`: a line the
/// change made).
fn matched(old: &[String], new: &[String]) -> Vec<Option<usize>> {
    #[cfg(test)]
    MATCHES.with(|c| c.set(c.get() + 1));
    let (n, m) = (old.len(), new.len());
    let mut len = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            len[i][j] = if old[i] == new[j] { len[i + 1][j + 1] + 1 } else { len[i + 1][j].max(len[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, vec![None; m]);
    while i < n && j < m {
        if old[i] == new[j] {
            out[j] = Some(i);
            i += 1;
            j += 1;
        } else if len[i + 1][j] >= len[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// An edit rewrote the whole document (or such an edit was undone or redone): `old` is the document before it. A
/// page whose text it changed (a header, a watermark, flattened comments) is followed from now with its lines named
/// anew: a line that is still there keeps its id, a line the rewrite made gets a new one. The meta of the copy the
/// room opens next names them, so a step someone made before the rewrite still finds its line on the copy.
pub(crate) fn carry_over(st: &mut KeySync, old: &pdfcraft_cos::Document, new: &pdfcraft_cos::Document) {
    let (old_pages, new_pages) = (pdfcraft_model::pages(old), pdfcraft_model::pages(new));
    let (old_ids, new_ids) = (page_ids(old, &st.base_ids), page_ids(new, &st.base_ids));
    for (ni, pid) in new_ids.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))) {
        let Some(oi) = old_ids.iter().position(|x| *x == Some(pid)) else { continue };
        if same_contents(old, &old_pages[oi].dict, new, &new_pages[ni].dict) {
            continue;
        }
        let Some(now) = read_page(new, ni) else { continue };
        let (ids, texts) = match st.lines.get(&pid) {
            Some(t) => (t.ids.clone(), t.texts.clone()),
            None => match read_page(old, oi) {
                Some(r) => ((1..=r.texts.len() as u64).collect(), r.texts),
                None => continue,
            },
        };
        if texts == now.texts {
            continue;
        }
        let seed = st.ids.take();
        let ids = matched(&texts, &now.texts).iter().enumerate().map(|(k, at)| at.map_or_else(|| line_id(seed, k), |i| ids[i])).collect();
        st.lines.insert(pid, PageLines { ids, texts: now.texts, blocks: now.blocks, pos: now.pos, looks: now.looks });
    }
}

/// After a text edit: the lines it removed as copies of the text it edited, by id, for the next take.
pub(crate) fn note_dropped(doc: &mut crate::Document, edit: &crate::Edit) {
    let dropped = pdfcraft_edit::take_dropped_copies();
    let (crate::Edit::EditTextLine { page, .. } | crate::Edit::EditTextBlock { page, .. }) = edit else { return };
    let (Some(st), Some(editor)) = (doc.keysync.as_mut(), doc.editor.as_ref()) else { return };
    let Some(Some(pid)) = page_ids(&editor.cos, &st.base_ids).get(*page).copied() else { return };
    let Some(base) = st.lines.get(&pid) else { return };
    let ids: Vec<u64> = dropped.iter().filter_map(|i| base.ids.get(*i).copied()).collect();
    if !ids.is_empty() {
        st.dropped.push((pid, ids));
    }
}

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
            TextOp::Drop { ids, .. } => m.retain(|l| !ids.contains(&l.0)),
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
                let kind = rnd(5);
                if kind == 4 {
                    // Copies taken away: one to three lines, not nearby each other.
                    let mut ids: Vec<u64> = (0..1 + rnd(3)).map(|_| base[rnd(9) as usize].0).collect();
                    ids.sort_unstable();
                    ids.dedup();
                    return TextOp::Drop { page: 1, ids };
                }
                if kind < 2 {
                    let l = rnd(9) as usize;
                    let text = format!("t{}", rnd(5));
                    let mut after: Vec<String> = base.iter().map(|x| x.1.clone()).collect();
                    after[l] = text.clone();
                    let p = l / 3 * 3;
                    TextOp::Line { page: 1, id: base[l].0, text, ctx: after[p..p + 3].to_vec(), seed: *seeds, ctx_at: Vec::new(), runs: Vec::new(), ctx_runs: Vec::new() }
                } else {
                    // A run of 1..=6 lines, replaced by 0..=4 lines (a paragraph, or several merged).
                    let from = rnd(9) as usize;
                    let len = 1 + rnd(6.min(9 - from as u64)) as usize;
                    let lines: Vec<String> = (0..rnd(5)).map(|k| format!("n{}{}", rnd(3), k)).collect();
                    TextOp::Para { page: 1, old: base[from..from + len].iter().map(|l| l.0).collect(), seed: *seeds, lines, at: Vec::new(), runs: Vec::new() }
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
