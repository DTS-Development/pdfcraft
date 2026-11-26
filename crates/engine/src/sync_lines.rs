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
    /// New text for one line. `ctx` is the paragraph's whole text after the change, `seed` is what a
    /// conversion into a paragraph write names its new lines from.
    Line { page: u64, id: u64, text: String, ctx: String, seed: u64 },
    /// Replace the lines `old` by the paragraph `text`, rewrapped; the new lines are named from `seed`.
    Para { page: u64, old: Target, seed: u64, text: String },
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
fn after(a_page: u64, by_seed: u64, seed: u64, text: &str) -> TextOp {
    TextOp::Para { page: a_page, old: Target::Seed(by_seed), seed, text: text.to_string() }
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
            (TextOp::Line { page, id, ctx, seed, .. }, TextOp::Para { old: Target::Ids(ids), seed: by, .. }) if ids.contains(id) => {
                if a_first {
                    vec![] // the rewrap is later and wins
                } else {
                    vec![after(*page, *by, *seed, ctx)]
                }
            }
            (TextOp::Para { old: Target::Ids(ids), .. }, TextOp::Line { page, id, ctx, seed, .. }) if ids.contains(id) => {
                if a_first {
                    // The line edit is later and wins: this write goes through, then the line edit as a write.
                    let TextOp::Para { seed: mine, .. } = self else { unreachable!() };
                    vec![self.clone(), after(*page, *mine, *seed, ctx)]
                } else {
                    vec![self.clone()]
                }
            }
            (TextOp::Para { page, old, seed, text }, TextOp::Para { old: old2, seed: by, text: text2, .. }) if overlap(old, old2) => {
                let retarget = after(*page, *by, *seed, text);
                if a_first {
                    vec![retarget, after(*page, *seed, *by, text2)]
                } else {
                    vec![retarget]
                }
            }
            _ => vec![self.clone()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page as lines in paragraphs: (line id, text).
    type Model = Vec<Vec<(u64, String)>>;

    /// How a paragraph's text breaks into lines in this model: two words to a line.
    fn wrap(seed: u64, text: &str) -> Vec<(u64, String)> {
        let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
        words.chunks(2).enumerate().map(|(k, c)| (line_id(seed, k), c.join(" "))).collect()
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
            TextOp::Para { old, seed, text, .. } => {
                let at = find(m, old).unwrap_or_else(|| panic!("{op:?} finds nothing in {m:?}"));
                m[at] = wrap(*seed, text);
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
                base.push(wrap(seeds, &format!("w{p} aa bb cc dd ee")));
            }
            let mut make = |rnd: &mut dyn FnMut(u64) -> u64, seeds: &mut u64| -> TextOp {
                *seeds += 1;
                let p = rnd(3) as usize;
                if rnd(2) == 0 {
                    let l = rnd(base[p].len() as u64) as usize;
                    let text = format!("t{}", rnd(5));
                    let mut after = base[p].clone();
                    after[l].1 = text.clone();
                    let ctx = after.iter().map(|x| x.1.clone()).collect::<Vec<_>>().join(" ");
                    TextOp::Line { page: 1, id: base[p][l].0, text, ctx, seed: *seeds }
                } else {
                    let words = 1 + rnd(7);
                    let text = (0..words).map(|k| format!("n{}{}", rnd(3), k)).collect::<Vec<_>>().join(" ");
                    TextOp::Para { page: 1, old: Target::Ids(base[p].iter().map(|l| l.0).collect()), seed: *seeds, text }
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
