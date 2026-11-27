//! Fonts that travel with the lines of a text step.
//!
//! A step writes a line's runs as the author's page has them, and a run names a font resource of that page. The
//! resource names are each page's own (a font the editor makes is named by a counter), so a run also says
//! which font it means by a hash of the font itself. Whoever applies the step finds the font on its page by that
//! hash, or, when the author made the font (its resource name starts with `PC`), takes it from the blob that
//! came with the step and adds it to the page. The font stays an ordinary font resource in the file.
use crate::sync_keys::blob_hash;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use std::collections::BTreeMap;

/// How deep the hash follows references (a font graph is a few levels).
const MAX_DEPTH: usize = 24;

/// The key of the font blob in its document's catalog.
const FONT_KEY: &[u8] = b"PpmFont";

fn canon(doc: &Document, o: &Object, out: &mut Vec<u8>, seen: &mut Vec<ObjRef>, depth: usize) {
    if depth > MAX_DEPTH {
        out.push(b'!');
        return;
    }
    match o {
        Object::Null => out.push(b'z'),
        Object::Bool(b) => out.push(if *b { b't' } else { b'f' }),
        Object::Int(i) => out.extend_from_slice(format!("i{i};").as_bytes()),
        Object::Real(r) => {
            // 1 and 1.0 are the same number.
            if r.fract() == 0.0 && r.abs() < 1e15 {
                out.extend_from_slice(format!("i{};", *r as i64).as_bytes());
            } else {
                out.extend_from_slice(format!("r{r};").as_bytes());
            }
        }
        Object::String(s) => {
            out.extend_from_slice(format!("s{}:", s.bytes.len()).as_bytes());
            out.extend_from_slice(&s.bytes);
        }
        Object::Name(n) => {
            out.extend_from_slice(format!("n{}:", n.len()).as_bytes());
            out.extend_from_slice(n);
        }
        Object::Array(a) => {
            out.push(b'[');
            for x in a {
                canon(doc, x, out, seen, depth + 1);
            }
            out.push(b']');
        }
        Object::Dict(d) => canon_dict(doc, d, out, seen, depth),
        Object::Stream(s) => {
            canon_dict(doc, &s.dict, out, seen, depth);
            // Its length is written at save time; what counts is the bytes.
            out.extend_from_slice(format!("S{}", blob_hash(&s.raw)).as_bytes());
        }
        Object::Ref(r) => {
            if seen.contains(r) {
                out.push(b'^');
                return;
            }
            seen.push(*r);
            let target = doc.resolve(o);
            canon(doc, &target, out, seen, depth + 1);
            seen.pop();
        }
    }
}

fn canon_dict(doc: &Document, d: &Dict, out: &mut Vec<u8>, seen: &mut Vec<ObjRef>, depth: usize) {
    let mut entries: Vec<_> = d.iter().filter(|(k, _)| k.as_slice() != b"Length").collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    out.push(b'<');
    for (k, v) in entries {
        out.extend_from_slice(format!("k{}:", k.len()).as_bytes());
        out.extend_from_slice(k);
        canon(doc, v, out, seen, depth + 1);
    }
    out.push(b'>');
}

/// The hash of a font: its dictionary and everything it points at, independent of object numbers.
pub(crate) fn font_hash(doc: &Document, font: &Object) -> String {
    let mut out = Vec::new();
    canon(doc, font, &mut out, &mut Vec::new(), 0);
    blob_hash(&out)
}

/// The fonts of page `page`'s resources: resource name and the object it holds.
pub(crate) fn page_fonts(doc: &Document, page: usize) -> Vec<(String, Object)> {
    let Some(p) = pdfcraft_model::pages(doc).into_iter().nth(page) else { return Vec::new() };
    let Some(res) = p.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()) else { return Vec::new() };
    let Some(fonts) = res.get(b"Font").and_then(|r| doc.resolve(r).as_dict().cloned()) else { return Vec::new() };
    fonts.iter().map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.clone())).collect()
}

/// A document holding one font and what it points at, as bytes: the blob that carries a font the author made.
pub(crate) fn export_font(doc: &Document, font: &Object) -> Option<Vec<u8>> {
    let mut out = Document::new_empty();
    let copy = pdfcraft_organize::copy_object(&mut out, doc, font, Default::default()).ok()?;
    let root = out.root()?;
    out.update_dict(root, |d| d.set(FONT_KEY.to_vec(), copy)).ok()?;
    pdfcraft_cos::write_full(&out, &pdfcraft_cos::SaveOptions::default()).ok()
}

/// Add the font a blob carries to `doc` (its objects too), as an object to put in a page's resources.
pub(crate) fn import_font(doc: &mut Document, blob: &[u8]) -> Option<Object> {
    let src = Document::open_with_password(std::sync::Arc::new(blob.to_vec()), None).ok()?;
    let root = src.root()?;
    let font = src.get(root).as_dict()?.get(FONT_KEY)?.clone();
    pdfcraft_organize::copy_object(doc, &src, &font, Default::default()).ok()
}

/// What a step needs of a page's fonts: for each font resource the runs name (the author's name), the name this
/// page holds it under, and the fonts to add to the page's resources.
pub(crate) struct Fonts {
    pub names: BTreeMap<String, String>,
    pub install: Vec<(String, Object)>,
}

/// Find on `doc`'s page `page` each font a step's runs mean: by hash among the page's fonts (the same name first),
/// else from the blob in `blobs`, added under the author's name when that is free here and a new one when not.
pub(crate) fn resolve(
    doc: &mut Document,
    page: usize,
    wanted: &[(String, String, Option<String>)],
    blobs: &BTreeMap<String, std::sync::Arc<Vec<u8>>>,
) -> Result<Fonts, String> {
    let have = page_fonts(doc, page);
    let mut taken: Vec<String> = have.iter().map(|(n, _)| n.clone()).collect();
    let mut out = Fonts { names: BTreeMap::new(), install: Vec::new() };
    for (name, hash, blob) in wanted {
        if out.names.contains_key(name) {
            continue;
        }
        let same_name = have.iter().filter(|(n, _)| n == name);
        let others = have.iter().filter(|(n, _)| n != name);
        if let Some((local, _)) = same_name.chain(others).find(|(_, f)| font_hash(doc, f) == *hash) {
            out.names.insert(name.clone(), local.clone());
            continue;
        }
        // The same font put in earlier by this very step (two runs, one font).
        let Some(bytes) = blob.as_ref().and_then(|b| blobs.get(b)) else {
            return Err(format!("the page has no font {name} like the author's"));
        };
        let Some(font) = import_font(doc, bytes) else { return Err(format!("the font {name} did not come out of its blob")) };
        let local = if taken.contains(name) {
            (1..).map(|i| format!("PCf{i}")).find(|n| !taken.contains(n)).unwrap_or_else(|| name.clone())
        } else {
            name.clone()
        };
        taken.push(local.clone());
        out.names.insert(name.clone(), local.clone());
        out.install.push((local, font));
    }
    Ok(out)
}
