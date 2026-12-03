//! Added text boxes and pictures in shared editing: one register per item, `item:<page id>:<item id>`, whose
//! value is the whole item (its box, text and look, or its picture by blob) and its place in the page's stack.
//!
//! An item is named by keys in its own parameters ([`pdfcraft_edit::item_keys`]): an id that is unique in the
//! room (a leased one) and its place in the stack, one above the highest on its page when it was made. Items the
//! file came with have none and are named by their place on their page (position + 1), as pages are. Every side
//! draws a page's items in the order of (place, id), so two added at once stack the same way everywhere and a
//! later one goes on top.

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_cos::{Document as Cos, ObjRef, Object};
use pdfcraft_edit::{Added, AddedImage, AddedText, Align, Content, Family};

use crate::sync_keys::{blob_hash, page_ids};

pub(crate) const PREFIX: &str = "item:";

/// Item keys (id, place in the stack) by item stream.
pub(crate) type Keys = BTreeMap<ObjRef, (u64, u64)>;

/// The keys of the items the file came with that carry none: their place on their page (position + 1).
pub(crate) fn base_keys(cos: &Cos) -> Keys {
    let mut out = Keys::new();
    let mut seen: BTreeMap<usize, u64> = BTreeMap::new();
    for a in pdfcraft_edit::list_added(cos) {
        let n = seen.entry(a.page).or_insert(0);
        *n += 1;
        if pdfcraft_edit::item_keys(cos, a.obj).0.is_none() {
            out.insert(a.obj, (*n, *n));
        }
    }
    out
}

/// The id and place of the item stream `obj`: its own keys, else the ones it got at the start.
fn keys_of(cos: &Cos, obj: ObjRef, base: &Keys) -> Option<(u64, u64)> {
    match pdfcraft_edit::item_keys(cos, obj) {
        (Some(id), Some(z)) => Some((id, z)),
        _ => base.get(&obj).copied(),
    }
}

/// Name the items made here since the last look (they have no keys): the next leased ids, each on top of its
/// page's stack. The keys are written into the items, so they go with them.
pub(crate) fn name_new(cos: &mut Cos, base: &Keys, ids: &mut crate::sync_keys::Ids) {
    let all = pdfcraft_edit::list_added(cos);
    let mut top: BTreeMap<usize, u64> = BTreeMap::new();
    let mut new = Vec::new();
    for a in &all {
        match keys_of(cos, a.obj, base) {
            Some((_, z)) => {
                let t = top.entry(a.page).or_insert(0);
                *t = (*t).max(z);
            }
            None => new.push((a.page, a.obj)),
        }
    }
    let mut pages = std::collections::BTreeSet::new();
    for (page, obj) in new {
        let z = top.entry(page).or_insert(0);
        *z += 1;
        let id = ids.take();
        if pdfcraft_edit::set_item_keys(cos, obj, id, *z).is_ok() {
            pages.insert(page);
        }
    }
    // Named on top, so drawn on top: an item that came in while this one had no name yet went below it.
    for page in pages {
        let _ = pdfcraft_edit::order_items(cos, page, |d, o| stack_key(d, o, base));
    }
}

/// Where an item stands in its page's stack: by (place, id); one not named yet is on top, where it will be.
fn stack_key(cos: &Cos, obj: ObjRef, base: &Keys) -> (u64, u64) {
    keys_of(cos, obj, base).map_or((u64::MAX, u64::MAX), |(id, z)| (z, id))
}

/// The pictures' blobs: what the room has (by blob hash) and which blob holds a picture (by its content hash).
pub(crate) struct Pictures<'a> {
    pub blobs: &'a mut BTreeMap<String, Arc<Vec<u8>>>,
    pub made: &'a mut BTreeMap<String, String>,
}

fn align_code(a: Align) -> u8 {
    match a {
        Align::Left => 0,
        Align::Center => 1,
        Align::Right => 2,
        Align::Justify => 3,
    }
}

/// The register value of item `a`, at place `z`; a picture is exported as a blob the first time it is seen.
fn value(cos: &Cos, a: &Added, z: u64, pics: &mut Pictures) -> Option<String> {
    let v = match &a.content {
        Content::Text(t) => serde_json::json!({
            "z": z, "k": "text", "rect": t.rect, "text": t.text, "family": t.family.label(), "bold": t.bold, "italic": t.italic,
            "size": t.size, "color": t.color, "align": align_code(t.align),
        }),
        Content::Image(i) => {
            let img = crate::sync_fonts::font_hash(cos, &Object::Ref(i.image));
            let blob = match pics.made.get(&img) {
                Some(b) => b.clone(),
                None => {
                    let bytes = crate::sync_fonts::export_font(cos, &Object::Ref(i.image))?;
                    let b = blob_hash(&bytes);
                    pics.blobs.entry(b.clone()).or_insert_with(|| Arc::new(bytes));
                    pics.made.insert(img.clone(), b.clone());
                    b
                }
            };
            serde_json::json!({
                "z": z, "k": "image", "rect": i.rect, "rot": i.rotation, "fh": i.flip_h, "fv": i.flip_v, "crop": i.crop,
                "img": img, "blob": blob,
            })
        }
    };
    Some(v.to_string())
}

/// The registers of every added item on a page that has an id.
pub(crate) fn read(cos: &Cos, pages: &BTreeMap<ObjRef, u64>, base: &Keys, pics: &mut Pictures) -> BTreeMap<String, String> {
    let pids = page_ids(cos, pages);
    let mut out = BTreeMap::new();
    for a in pdfcraft_edit::list_added(cos) {
        let (Some(Some(pid)), Some((id, z))) = (pids.get(a.page), keys_of(cos, a.obj, base)) else { continue };
        if let Some(v) = value(cos, &a, z, pics) {
            out.insert(format!("{PREFIX}{pid}:{id}"), v);
        }
    }
    out
}

/// The blob a register value points at (a picture's).
pub(crate) fn blob_of(value: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(value).ok()?.get("blob")?.as_str().map(str::to_string)
}

fn nums<const N: usize>(v: &serde_json::Value) -> Option<[f64; N]> {
    let a: Vec<f64> = v.as_array()?.iter().map(serde_json::Value::as_f64).collect::<Option<_>>()?;
    a.try_into().ok()
}

/// The item a register value describes, with its place in the stack. A picture is the one `current` already
/// shows when it is the same, else the blob's, added to `cos`.
fn content_of(cos: &mut Cos, v: &str, current: Option<&Content>, blobs: &BTreeMap<String, Arc<Vec<u8>>>) -> Result<(Content, u64), String> {
    let j: serde_json::Value = serde_json::from_str(v).map_err(|e| format!("the item does not read: {e}"))?;
    let bad = || format!("the item does not read: {v}");
    let z = j.get("z").and_then(serde_json::Value::as_u64).ok_or_else(bad)?;
    let rect = j.get("rect").and_then(nums::<4>).ok_or_else(bad)?;
    let flag = |k: &str| j.get(k).and_then(serde_json::Value::as_bool).unwrap_or(false);
    let content = match j.get("k").and_then(|k| k.as_str()) {
        Some("text") => Content::Text(AddedText {
            rect,
            text: j.get("text").and_then(|t| t.as_str()).ok_or_else(bad)?.to_string(),
            family: match j.get("family").and_then(|f| f.as_str()) {
                Some("Times") => Family::Times,
                Some("Courier") => Family::Courier,
                _ => Family::Helvetica,
            },
            bold: flag("bold"),
            italic: flag("italic"),
            size: j.get("size").and_then(serde_json::Value::as_f64).ok_or_else(bad)?,
            color: j.get("color").and_then(nums::<3>).ok_or_else(bad)?,
            align: match j.get("align").and_then(serde_json::Value::as_u64) {
                Some(1) => Align::Center,
                Some(2) => Align::Right,
                Some(3) => Align::Justify,
                _ => Align::Left,
            },
        }),
        Some("image") => {
            let img = j.get("img").and_then(|i| i.as_str()).ok_or_else(bad)?;
            let same = match current {
                Some(Content::Image(c)) if crate::sync_fonts::font_hash(cos, &Object::Ref(c.image)) == img => Some(c.image),
                _ => None,
            };
            let image = match same {
                Some(r) => r,
                None => {
                    let blob = j.get("blob").and_then(|b| b.as_str()).and_then(|b| blobs.get(b)).ok_or_else(|| format!("the picture of {v} has not arrived"))?;
                    crate::sync_fonts::import_font(cos, blob).and_then(|o| o.as_ref()).ok_or_else(|| "the picture's blob does not read".to_string())?
                }
            };
            Content::Image(AddedImage {
                rect,
                image,
                rotation: j.get("rot").and_then(serde_json::Value::as_u64).and_then(|r| u8::try_from(r).ok()).unwrap_or(0),
                flip_h: flag("fh"),
                flip_v: flag("fv"),
                crop: j.get("crop").and_then(nums::<4>).unwrap_or([0.0; 4]),
            })
        }
        _ => return Err(bad()),
    };
    Ok((content, z))
}

/// Put the remote registers `ops` (key, value; `None` deletes) in `cos`, stacking the page's items as every side
/// does after each. Returns how many items were written or removed; the first that did not fit is the error.
pub(crate) fn apply(
    cos: &mut Cos,
    pages: &BTreeMap<ObjRef, u64>,
    base: &Keys,
    blobs: &BTreeMap<String, Arc<Vec<u8>>>,
    ops: &[(&str, Option<&str>)],
) -> Result<usize, String> {
    let mut done = 0;
    let mut failed: Option<String> = None;
    for (key, v) in ops {
        let Some((pid, iid)) = key.strip_prefix(PREFIX).and_then(|r| r.split_once(':')).and_then(|(p, i)| Some((p.parse::<u64>().ok()?, i.parse::<u64>().ok()?)))
        else {
            continue;
        };
        // A page this side does not have (any more) has no place for it.
        let Some(page) = page_ids(cos, pages).iter().position(|p| *p == Some(pid)) else { continue };
        let items: Vec<Added> = pdfcraft_edit::list_added(cos).into_iter().filter(|a| a.page == page).collect();
        let at = items.iter().position(|a| keys_of(cos, a.obj, base).map(|k| k.0) == Some(iid));
        let r = match (v, at) {
            (None, None) => Ok(()),
            (None, Some(i)) => pdfcraft_edit::delete_content(cos, page, i).map_err(|e| e.to_string()),
            (Some(v), at) => content_of(cos, v, at.map(|i| &items[i].content), blobs).and_then(|(content, z)| match at {
                Some(i) => pdfcraft_edit::update_content(cos, page, i, &content).map_err(|e| e.to_string()),
                None => {
                    let i = pdfcraft_edit::add_content(cos, page, &content).map_err(|e| e.to_string())?;
                    let obj = pdfcraft_edit::list_added(cos).into_iter().filter(|a| a.page == page).nth(i).map(|a| a.obj);
                    obj.ok_or_else(|| "the item was not added".to_string())
                        .and_then(|o| pdfcraft_edit::set_item_keys(cos, o, iid, z).map_err(|e| e.to_string()))
                }
            }),
        };
        match r {
            Ok(()) => {
                done += 1;
                // Stacked after each step, not once at the end: where an item lands among the page's streams
                // depends on the items there when it is stacked, so the copy that takes the room's changes in a
                // batch ends as the one taking them one at a time only if both stack at the same steps.
                let _ = pdfcraft_edit::order_items(cos, page, |d, o| stack_key(d, o, base));
            }
            Err(e) => {
                failed.get_or_insert(format!("item {key}: {e}"));
            }
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(done),
    }
}
