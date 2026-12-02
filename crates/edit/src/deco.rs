//! Decorations a text edit draws beside its text (an underline): each in its own `/PCDeco BMC … EMC`
//! sequence, so shared editing can follow them as marks of their own rather than as a change of what the
//! page draws (see [`crate::text::contents_shape`]).

use pdfcraft_content::{Matrix, Op, Pieces};
use pdfcraft_cos::{Document, Object};

use crate::EditError;

/// The marked-content tag around a decoration.
pub const TAG: &[u8] = b"PCDeco";

/// One decoration on a page: the matrix it is drawn under (rounded, see [`Deco::value`]) and its operators.
#[derive(Clone, Debug, PartialEq)]
pub struct Deco {
    pub ctm: [f64; 6],
    pub ops: Vec<u8>,
}

impl Deco {
    /// Its matrix and operators as one string: two equal decorations give the same.
    pub fn value(&self) -> String {
        let m: Vec<String> = self.ctm.iter().map(|v| fmt(*v)).collect();
        format!("{}|{}", m.join(" "), String::from_utf8_lossy(&self.ops))
    }

    /// The decoration a [`Deco::value`] gives back.
    pub fn from_value(v: &str) -> Option<Deco> {
        let (m, ops) = v.split_once('|')?;
        let ctm: Vec<f64> = m.split(' ').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        Some(Deco { ctm: ctm.try_into().ok()?, ops: ops.as_bytes().to_vec() })
    }
}

fn fmt(v: f64) -> String {
    let r = (v * 1e4).round() / 1e4;
    // `-0` and `0` are the same matrix.
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

/// Whether `op` opens a decoration.
pub(crate) fn opens(op: &Op) -> bool {
    op.is("BMC") && op.operands.first().and_then(Object::as_name).is_some_and(|n| n == TAG)
}

/// A decoration and the operators it spans (its `BMC` to its `EMC`).
type Span = (Deco, std::ops::Range<usize>);

/// Each decoration on the page's joined content, with the operators it spans.
fn spans(doc: &Document, page: &pdfcraft_model::Page) -> (Pieces, Vec<Op>, Vec<Span>) {
    let streams = crate::text::content_streams(doc, &page.dict);
    let pieces = Pieces::join(&streams.iter().map(|(_, d)| d.as_slice()).collect::<Vec<_>>());
    let ops = pieces.parse().ops;
    let (mut ctm, mut stack) = (Matrix::IDENTITY, Vec::<Matrix>::new());
    let mut out = Vec::new();
    // The decoration being read: where it starts, its matrix, and how deep marked content is inside it.
    let mut open: Option<(usize, Matrix, usize)> = None;
    for (i, op) in ops.iter().enumerate() {
        if let Some((start, m, depth)) = open.as_mut() {
            match op.op.as_slice() {
                b"BMC" | b"BDC" => *depth += 1,
                b"EMC" if *depth > 0 => *depth -= 1,
                b"EMC" => {
                    let mut bytes = Vec::new();
                    for o in &ops[*start + 1..i] {
                        pdfcraft_content::write_op(o, &mut bytes);
                    }
                    out.push((Deco { ctm: m.0.map(|v| (v * 1e4).round() / 1e4), ops: bytes }, *start..i + 1));
                    open = None;
                }
                _ => {}
            }
            // What a decoration sets stays inside its q/Q: the matrix outside is the one it began with.
            continue;
        }
        match op.op.as_slice() {
            b"q" => stack.push(ctm),
            b"Q" => ctm = stack.pop().unwrap_or(ctm),
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    ctm = Matrix(m).then(&ctm);
                }
            }
            _ if opens(op) => open = Some((i, ctm, 0)),
            _ => {}
        }
    }
    (pieces, ops, out)
}

/// The decorations on page `page` (0-based), in content order.
pub fn decos(doc: &Document, page: usize) -> Vec<Deco> {
    let Some(p) = pdfcraft_model::pages(doc).into_iter().nth(page) else { return Vec::new() };
    spans(doc, &p).2.into_iter().map(|(d, _)| d).collect()
}

/// [`decos`] of every page, walking the page list once (not once per page).
pub fn decos_all(doc: &Document) -> Vec<Vec<Deco>> {
    pdfcraft_model::pages(doc).iter().map(|p| spans(doc, p).2.into_iter().map(|(d, _)| d).collect()).collect()
}

/// Remove the decorations at these places of [`decos`]' list.
pub fn remove_decos(doc: &mut Document, page: usize, which: &[usize]) -> Result<(), EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let (pieces, ops, found) = spans(doc, &p);
    let drop: std::collections::HashSet<usize> = which.iter().filter_map(|k| found.get(*k)).flat_map(|(_, r)| r.clone()).collect();
    if drop.is_empty() {
        return Ok(());
    }
    let streams = crate::text::content_streams(doc, &p.dict);
    let new = crate::text::splice(&pieces, &ops, |i| (Vec::new(), !drop.contains(&i)));
    let contents = crate::text::rewritten_contents(doc, &streams, new);
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Draw `deco` on top of page `page` (0-based), in a stream of its own.
pub fn add_deco(doc: &mut Document, page: usize, deco: &Deco) -> Result<(), EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let m: Vec<String> = deco.ctm.iter().map(|v| fmt(*v)).collect();
    let mut content = format!("q {} cm /PCDeco BMC\n", m.join(" ")).into_bytes();
    content.extend_from_slice(&deco.ops);
    content.extend_from_slice(b"\nEMC Q\n");
    crate::place_tagged(doc, &p, "Deco", content, false)
}
