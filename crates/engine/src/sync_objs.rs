//! Pictures and grouped artwork the page itself draws (not added items) in shared editing: one register per picture,
//! `obj:<page id>:<picture id>`, whose value is where it is drawn (its matrix), the part of the page that shows it (its
//! clip) and what it draws (a content hash, with a blob when the room may not have it: a replaced picture).
//!
//! A picture is named by its place among the page's pictures when the file was opened (position + 1). After a delete
//! the names of the rest are kept in the page's `/PCObjIds`, so a saved copy (and whoever opens it later) names them
//! the same. A picture is moved, cropped, replaced or deleted, never made: a picture that comes back (undo of a
//! delete) or one another kind of edit drew has no place the others can find, and goes to the gap (see [`gap`]).
//!
//! A delete is a register of its own, `obj:<page id>:<picture id>:gone` (the page keeps the names in `/PCObjGone`),
//! never changed by anything else: a move of the same picture at the same time cannot win over it, and every side
//! ends without the picture.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use pdfcraft_cos::{Document as Cos, ObjRef, Object};
use pdfcraft_edit::{ImageChange, PageImage};

use crate::sync_keys::{blob_hash, page_ids};

pub(crate) const PREFIX: &str = "obj:";
const IDS: &[u8] = b"PCObjIds";
const GONE: &[u8] = b"PCObjGone";
const GONE_KEY: &str = ":gone";

fn r4(v: f64) -> f64 {
    let r = (v * 1e4).round() / 1e4;
    if r == 0.0 { 0.0 } else { r }
}

/// Content hashes already taken, by object: the object as it was then (held weakly, so nothing is kept alive) and its
/// hash. An object the document still holds unchanged is the same allocation, so a picture is hashed once, not at
/// every look (a scan's page pictures are large).
pub(crate) type Hashes = BTreeMap<ObjRef, (Weak<Object>, String)>;

/// What the object `r` draws, by content.
fn hash_of(cos: &Cos, r: ObjRef, hashes: &mut Hashes) -> String {
    let now = cos.get(r);
    if let Some((was, h)) = hashes.get(&r)
        && was.upgrade().is_some_and(|w| Arc::ptr_eq(&w, &now))
    {
        return h.clone();
    }
    let h = crate::sync_fonts::font_hash(cos, &Object::Ref(r));
    // The entries of objects no longer held anywhere go when the table has grown to a power of two (from 256), so it
    // does not grow for the session and a table of living entries is not swept at every look.
    if hashes.insert(r, (Arc::downgrade(&now), h.clone())).is_none() && hashes.len() >= 256 && hashes.len().is_power_of_two() {
        hashes.retain(|_, (w, _)| w.strong_count() > 0);
    }
    h
}

/// What a picture draws, by content.
fn content_hash(cos: &Cos, img: &PageImage, hashes: &mut Hashes) -> String {
    img.object.map(|r| hash_of(cos, r, hashes)).unwrap_or_default()
}

/// The part of the page a picture shows when it is not cropped: the page's crop box.
fn page_box(cos: &Cos, page: usize) -> Option<[f64; 4]> {
    pdfcraft_model::pages(cos).get(page).map(|p| p.crop(cos))
}

/// The page's pictures (not added items) with their [`pdfcraft_edit::page_images`] index.
fn pictures(cos: &Cos, page: usize) -> Vec<(usize, PageImage)> {
    pdfcraft_edit::own_images(cos, page).unwrap_or_default()
}

/// The names the page keeps for its pictures, when it keeps as many as it draws.
fn kept_ids(cos: &Cos, p: &pdfcraft_model::Page, count: usize) -> Option<Vec<u64>> {
    let ids: Vec<u64> = cos.resolve(p.dict.get(IDS)?).as_array()?.iter().map(|o| o.as_int().and_then(|v| u64::try_from(v).ok())).collect::<Option<_>>()?;
    (ids.len() == count).then_some(ids)
}

/// The names of page `page`'s pictures: kept ones, or their places (1, 2, …) when the page keeps none.
fn ids_of(cos: &Cos, page: usize, count: usize) -> Option<Vec<u64>> {
    ids_in(cos, &pdfcraft_model::pages(cos).into_iter().nth(page)?, count)
}

/// [`ids_of`] of a page already found.
fn ids_in(cos: &Cos, p: &pdfcraft_model::Page, count: usize) -> Option<Vec<u64>> {
    match p.dict.get(IDS) {
        Some(_) => kept_ids(cos, p, count),
        None => Some((1..=count as u64).collect()),
    }
}

fn int_list(cos: &Cos, page: &pdfcraft_model::Page, key: &[u8]) -> Vec<u64> {
    page.dict.get(key).and_then(|o| cos.resolve(o).as_array().cloned()).unwrap_or_default().iter().filter_map(|o| o.as_int().and_then(|v| u64::try_from(v).ok())).collect()
}

/// Keep the names of page `page`'s pictures, and `gone` among those deleted.
fn keep_ids(cos: &mut Cos, page: usize, ids: &[u64], gone: Option<u64>) {
    let Some(p) = pdfcraft_model::pages(cos).into_iter().nth(page) else { return };
    let mut was = int_list(cos, &p, GONE);
    if let Some(g) = gone.filter(|g| !was.contains(g)) {
        was.push(g);
    }
    let list = |v: &[u64]| Object::Array(v.iter().map(|i| Object::Int(*i as i64)).collect());
    let _ = cos.update_dict(p.obj, |d| {
        d.set(IDS.to_vec(), list(ids));
        if !was.is_empty() {
            d.set(GONE.to_vec(), list(&was));
        }
    });
}

/// The blobs of pictures that came in after the file was opened, by content hash.
pub(crate) struct Blobs<'a> {
    pub blobs: &'a mut BTreeMap<String, Arc<Vec<u8>>>,
    pub made: &'a mut BTreeMap<String, String>,
    /// The content hashes of the pictures the file was opened with: the room has them.
    pub base: &'a BTreeSet<String>,
    pub hashes: &'a mut Hashes,
    /// The registers as last told, when reading this side's changes: a picture whose content changed (a replace, or
    /// the undo of one) goes with its blob even when the file came with it, since whoever opened a later copy of the
    /// room's may not have it.
    pub told: Option<&'a BTreeMap<String, String>>,
}

fn value(cos: &Cos, page: &pdfcraft_model::Page, img: &PageImage, blobs: &mut Blobs, key: &str) -> String {
    let x = content_hash(cos, img, blobs.hashes);
    // A crop the picture has of its own; an uncropped one shows the page's box, which is the page's, not the picture's.
    let page_box = page.crop(cos);
    let crop = img.clip_rect.filter(|c| !near(c, &page_box));
    let mut v = serde_json::json!({
        "m": img.matrix.map(r4),
        "c": crop.map(|c| c.map(r4)),
        "x": x,
    });
    let changed = || {
        let was = blobs.told.and_then(|t| t.get(key)).and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok());
        was.is_some_and(|w| w.get("x").and_then(|x| x.as_str()) != Some(x.as_str()))
    };
    if !x.is_empty() && (!blobs.base.contains(&x) || changed()) {
        let blob = match blobs.made.get(&x) {
            Some(b) => Some(b.clone()),
            None => img.object.and_then(|r| crate::sync_fonts::export_font(cos, &Object::Ref(r))).map(|bytes| {
                let b = blob_hash(&bytes);
                blobs.blobs.entry(b.clone()).or_insert_with(|| Arc::new(bytes));
                blobs.made.insert(x.clone(), b.clone());
                b
            }),
        };
        if let Some(b) = blob {
            v["blob"] = serde_json::Value::String(b);
        }
    }
    v.to_string()
}

/// The content hashes of every picture the pages draw.
pub(crate) fn base_contents(cos: &Cos, hashes: &mut Hashes) -> BTreeSet<String> {
    pdfcraft_edit::own_images_all(cos).into_iter().flatten().map(|(_, img)| content_hash(cos, &img, hashes)).collect()
}

/// The blob a register value points at (a replaced picture's).
pub(crate) fn blob_of(value: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(value).ok()?.get("blob")?.as_str().map(str::to_string)
}

/// Every picture register of the pages that have an id. A page whose pictures cannot all be named is in `unnamed`.
pub(crate) fn read(cos: &Cos, pages: &BTreeMap<ObjRef, u64>, blobs: &mut Blobs, unnamed: &mut Vec<usize>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // The page list and the pictures are found once for all pages: per page, each would walk the page tree again.
    let all = pdfcraft_model::pages(cos);
    let mut pics_of = pdfcraft_edit::own_images_all(cos);
    for (i, pid) in page_ids(cos, pages).into_iter().enumerate() {
        let (Some(pid), Some(p)) = (pid, all.get(i)) else { continue };
        let pics = pics_of.get_mut(i).map(std::mem::take).unwrap_or_default();
        let Some(ids) = ids_in(cos, p, pics.len()) else {
            unnamed.push(i);
            continue;
        };
        for (id, (_, img)) in ids.iter().zip(&pics) {
            let key = format!("{PREFIX}{pid}:{id}");
            let v = value(cos, p, img, blobs, &key);
            out.insert(key, v);
        }
        for id in int_list(cos, p, GONE) {
            out.insert(format!("{PREFIX}{pid}:{id}{GONE_KEY}"), "1".into());
        }
    }
    out
}

/// A picture deleted here, before the delete: the page object, the names its pictures keep after it and the deleted
/// one's, written into the page once the delete is done (see [`name_pending`]).
pub(crate) type Pending = (ObjRef, Vec<u64>, u64);

/// [`Pending`] for page `page`'s picture `index` (a [`pdfcraft_edit::page_images`] index).
pub(crate) fn names_after_delete(cos: &Cos, page: usize, index: usize) -> Option<Pending> {
    let pics = pictures(cos, page);
    let mut ids = ids_of(cos, page, pics.len())?;
    let at = pics.iter().position(|(i, _)| *i == index)?;
    let gone = ids.remove(at);
    Some((pdfcraft_model::pages(cos).into_iter().nth(page)?.obj, ids, gone))
}

/// Keep the names [`names_after_delete`] gave, when the page now draws that many pictures (the delete was done).
pub(crate) fn name_pending(cos: &mut Cos, pending: Pending) {
    let (obj, ids, gone) = pending;
    let Some(page) = pdfcraft_model::pages(cos).iter().position(|p| p.obj == obj) else { return };
    if pictures(cos, page).len() == ids.len() {
        keep_ids(cos, page, &ids, Some(gone));
    }
}

/// Why the pictures read now cannot be told as steps, if they cannot: a page that was there at the last look
/// (`before`, page ids) draws a picture it did not (an undone delete, a picture another kind of edit drew), or
/// draws fewer without keeping their names (another kind of edit took one away).
pub(crate) fn gap(cos: &Cos, pages: &BTreeMap<ObjRef, u64>, before: &[u64], last: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Option<String> {
    // The pictures drawn (not the deletes).
    let of = |m: &BTreeMap<String, String>, pid: u64| -> BTreeSet<String> {
        let p = format!("{PREFIX}{pid}:");
        m.range(p.clone()..).take_while(|(k, _)| k.starts_with(&p)).map(|(k, _)| k.clone()).filter(|k| !k.ends_with(GONE_KEY)).collect()
    };
    let all = pdfcraft_model::pages(cos);
    for (i, pid) in page_ids(cos, pages).into_iter().enumerate() {
        let Some(pid) = pid.filter(|p| before.contains(p)) else { continue };
        let (was, is) = (of(last, pid), of(now, pid));
        if !is.is_subset(&was) {
            return Some(format!("page {} draws a picture the others do not know", i + 1));
        }
        if is.len() < was.len() && all.get(i).is_some_and(|p| p.dict.get(IDS).is_none()) {
            return Some(format!("page {} lost a picture the others cannot find", i + 1));
        }
    }
    None
}

/// A picture the pages' resources hold whose content hash is `x` (one the file came with, drawn again after an undo).
fn find(cos: &Cos, x: &str, hashes: &mut Hashes) -> Option<ObjRef> {
    pdfcraft_model::pages(cos).iter().find_map(|p| {
        let res = p.dict.get(b"Resources").and_then(|r| cos.resolve(r).as_dict().cloned())?;
        let xo = res.get(b"XObject").and_then(|r| cos.resolve(r).as_dict().cloned())?;
        xo.iter().filter_map(|(_, o)| o.as_ref()).find(|r| hash_of(cos, *r, hashes) == x)
    })
}

fn nums<const N: usize>(v: &serde_json::Value) -> Option<[f64; N]> {
    let a: Vec<f64> = v.as_array()?.iter().map(serde_json::Value::as_f64).collect::<Option<_>>()?;
    a.try_into().ok()
}

fn near(a: &[f64], b: &[f64]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
}

/// Put the remote registers `ops` (key, value; `None` deletes) in `cos`. A picture this side does not have (it was
/// deleted here) has no place to come back to and is left out. Returns how many took effect.
pub(crate) fn apply(
    cos: &mut Cos,
    pages: &BTreeMap<ObjRef, u64>,
    blobs: &BTreeMap<String, Arc<Vec<u8>>>,
    hashes: &mut Hashes,
    ops: &[(&str, Option<&str>)],
) -> Result<usize, String> {
    let mut done = 0;
    for (key, v) in ops {
        let (key, gone) = match key.strip_suffix(GONE_KEY) {
            Some(k) => (k, true),
            None => (*key, false),
        };
        let Some((pid, id)) = key.strip_prefix(PREFIX).and_then(|r| r.split_once(':')).and_then(|(p, i)| Some((p.parse::<u64>().ok()?, i.parse::<u64>().ok()?))) else {
            continue;
        };
        if gone && v.is_none() {
            continue; // only an undo here takes a delete back, and that is a gap
        }
        let Some(page) = page_ids(cos, pages).iter().position(|p| *p == Some(pid)) else { continue };
        let pics = pictures(cos, page);
        let Some(mut ids) = ids_of(cos, page, pics.len()) else {
            return Err(format!("the pictures of page {} cannot be named", page + 1));
        };
        let at = ids.iter().position(|i| *i == id);
        // A delete (its own register, or the picture's register taken away): the picture goes, its name stays gone.
        if gone || v.is_none() {
            if let Some(at) = at {
                pdfcraft_edit::change_image(cos, page, pics[at].0, &ImageChange::Delete).map_err(|e| e.to_string())?;
                ids.remove(at);
                done += 1;
            }
            keep_ids(cos, page, &ids, Some(id));
            continue;
        }
        // A picture deleted here is not made again by a change of it.
        let (Some(at), Some(v)) = (at, v) else { continue };
        let index = pics[at].0;
        let j: serde_json::Value = serde_json::from_str(v).map_err(|e| format!("the picture does not read: {e}"))?;
        let bad = || format!("the picture does not read: {v}");
        let m = j.get("m").and_then(nums::<6>).ok_or_else(bad)?;
        let x = j.get("x").and_then(|x| x.as_str()).unwrap_or_default();
        // Grouped artwork is never replaced (it cannot be): what it draws does not drive a change.
        if !x.is_empty() && !pics[at].1.is_form && content_hash(cos, &pics[at].1, hashes) != x {
            let r = match find(cos, x, hashes) {
                Some(r) => r,
                None => {
                    let blob = j.get("blob").and_then(|b| b.as_str()).and_then(|b| blobs.get(b)).ok_or_else(|| format!("the picture of {v} has not arrived"))?;
                    crate::sync_fonts::import_font(cos, blob).and_then(|o| o.as_ref()).ok_or_else(|| "the picture's blob does not read".to_string())?
                }
            };
            pdfcraft_edit::change_image(cos, page, index, &ImageChange::Replace(r)).map_err(|e| e.to_string())?;
        }
        let now = pictures(cos, page).into_iter().find(|(i, _)| *i == index).map(|(_, img)| img).ok_or_else(bad)?;
        if !near(&now.matrix, &m) {
            let t = pdfcraft_content::Matrix(now.matrix).invert().ok_or_else(bad)?.then(&pdfcraft_content::Matrix(m));
            pdfcraft_edit::change_image(cos, page, index, &ImageChange::Transform(t.0)).map_err(|e| e.to_string())?;
        }
        // The part that shows: its own crop, or the page's box when it has none.
        if let Some(c) = j.get("c").and_then(nums::<4>).or_else(|| page_box(cos, page)) {
            let now = pictures(cos, page).into_iter().find(|(i, _)| *i == index).map(|(_, img)| img).ok_or_else(bad)?;
            if !now.clip_rect.is_some_and(|k| near(&k, &c)) {
                pdfcraft_edit::change_image(cos, page, index, &ImageChange::Crop(c)).map_err(|e| e.to_string())?;
            }
        }
        done += 1;
    }
    Ok(done)
}
