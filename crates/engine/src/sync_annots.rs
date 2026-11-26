//! Concurrent editing of annotations by property (when `annotSync` is off: with it on, the host's
//! database owns annotations and the room does not take them).
//!
//! An annotation is read as its XFDF element (the form the server and `annot_sync` already exchange,
//! free of object numbers). Its keys are
//! - `annot:<NM>`: it exists; the value is JSON `{"tag":..,"author":..}`;
//! - `annot:<NM>:a:<attribute>`: one XFDF attribute (color, rect, page, flags, ...);
//! - `annot:<NM>:c:<element>`: one child element as written (contents, popup, imagedata, ...).
//!
//! Each key is a last-writer-wins register, so two people changing different properties of the
//! same annotation both keep their change, and the same property goes to the later one.

use std::collections::{BTreeMap, HashMap};

use pdfcraft_annot::ownership::owner_of;
use pdfcraft_cos::Document as Cos;

pub(crate) const PREFIX: &str = "annot:";

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?><xfdf xmlns="http://ns.adobe.com/xfdf/" xml:space="preserve"><fields /><annots>"#;
const TAIL: &str = "</annots></xfdf>";

/// An annotation's XFDF element taken apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Parts {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    /// Children in order: element name and the text as written.
    pub children: Vec<(String, String)>,
}

/// `:` and `%` in a name are escaped so a key can be split on `:`.
fn enc(nm: &str) -> String {
    nm.replace('%', "%25").replace(':', "%3A")
}

fn dec(s: &str) -> String {
    s.replace("%3A", ":").replace("%25", "%")
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' => o.push_str("&#9;"),
            '\n' => o.push_str("&#10;"),
            '\r' => o.push_str("&#13;"),
            c => o.push(c),
        }
    }
    o
}

/// Take apart the one annotation element of an XFDF document.
pub(crate) fn split(xfdf: &str) -> Option<Parts> {
    let doc = roxmltree::Document::parse(xfdf).ok()?;
    let annots = doc.root_element().children().find(|n| n.is_element() && n.tag_name().name() == "annots")?;
    let el = annots.children().find(|n| n.is_element())?;
    let mut p = Parts { tag: el.tag_name().name().to_string(), ..Parts::default() };
    for a in el.attributes() {
        p.attrs.push((a.name().to_string(), a.value().to_string()));
    }
    for c in el.children().filter(|c| c.is_element()) {
        p.children.push((c.tag_name().name().to_string(), xfdf[c.range()].to_string()));
    }
    Some(p)
}

/// The XFDF document for `p`.
pub(crate) fn join(p: &Parts) -> String {
    let mut s = format!("{HEAD}<{}", p.tag);
    for (k, v) in &p.attrs {
        s.push_str(&format!(" {k}=\"{}\"", esc(v)));
    }
    if p.children.is_empty() {
        s.push_str("/>");
    } else {
        s.push('>');
        for (_, raw) in &p.children {
            s.push_str(raw);
        }
        s.push_str(&format!("</{}>", p.tag));
    }
    s.push_str(TAIL);
    s
}

/// Every shared annotation by name, with its owner.
fn walk(cos: &Cos) -> Vec<(String, Option<String>)> {
    let Ok(pages) = pdfcraft_annot::page_refs(cos) else { return Vec::new() };
    let mut out = Vec::new();
    for p in pages {
        let page = cos.get(p);
        let Some(list) = page.as_dict().and_then(|d| d.get(b"Annots")).map(|a| cos.resolve(a)) else { continue };
        let Some(list) = list.as_array() else { continue };
        for entry in list {
            let d = match entry.as_ref() {
                Some(r) => cos.get(r).as_dict().cloned(),
                None => entry.as_dict().cloned(),
            };
            let Some(d) = d else { continue };
            let nm = d.get(b"NM").map(|o| cos.resolve(o)).and_then(|o| o.as_string().map(|s| s.to_text())).filter(|s| !s.is_empty());
            let marked = d.get(b"StateModel").map(|o| cos.resolve(o)).and_then(|o| o.as_string().map(|s| s.to_text())).as_deref() == Some("Marked");
            if let (Some(nm), false) = (nm, marked) {
                let owner = owner_of(cos, &d);
                out.push((nm, owner));
            }
        }
    }
    out
}

/// The registers of the annotations `only` (all when `None`) as they are in `cos`.
pub(crate) fn read(cos: &Cos, only: Option<&[String]>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let idx = pdfcraft_xfdf::AnnotIndex::new(cos);
    let mut seen = std::collections::HashSet::new();
    for (nm, owner) in walk(cos) {
        if only.is_some_and(|o| !o.contains(&nm)) || !seen.insert(nm.clone()) {
            continue;
        }
        let Some(p) = pdfcraft_xfdf::export_annotation_in(cos, &idx, &nm).ok().and_then(|e| split(&e.xfdf)) else { continue };
        let k = format!("{PREFIX}{}", enc(&nm));
        out.insert(k.clone(), serde_json::json!({ "tag": p.tag, "author": owner.unwrap_or_default() }).to_string());
        for (a, v) in &p.attrs {
            // The name is the key already.
            if a != "name" {
                out.insert(format!("{k}:a:{a}"), v.clone());
            }
        }
        let mut kids: BTreeMap<&str, String> = BTreeMap::new();
        for (t, raw) in &p.children {
            kids.entry(t).or_default().push_str(raw);
        }
        for (t, raw) in kids {
            out.insert(format!("{k}:c:{t}"), raw);
        }
    }
    out
}

/// The annotation name a key belongs to.
pub(crate) fn name_of(key: &str) -> Option<String> {
    key.strip_prefix(PREFIX).map(|r| dec(r.split(':').next().unwrap_or("")))
}

/// Put the remote registers `ops` (key, value; `None` deletes) in `cos`. Returns how many
/// annotations were written or removed.
pub(crate) fn apply(cos: &mut Cos, ops: &[(&str, Option<&str>)]) -> usize {
    let mut by_nm: BTreeMap<String, Vec<(&str, Option<&str>)>> = BTreeMap::new();
    for (k, v) in ops {
        if let Some(nm) = name_of(k) {
            by_nm.entry(nm).or_default().push((k, *v));
        }
    }
    let owners: HashMap<String, Option<String>> = walk(cos).into_iter().collect();
    let idx = pdfcraft_xfdf::AnnotIndex::new(cos);
    let mut deletes = Vec::new();
    let mut upserts: Vec<(String, String, String)> = Vec::new();
    for (nm, list) in &by_nm {
        let own_key = format!("{PREFIX}{}", enc(nm));
        let exists = list.iter().find(|(k, _)| *k == own_key);
        if let Some((_, None)) = exists {
            deletes.push(nm.clone());
            continue;
        }
        let mut author = owners.get(nm).cloned().flatten().unwrap_or_default();
        let current = pdfcraft_xfdf::export_annotation_in(cos, &idx, nm).ok().and_then(|e| split(&e.xfdf));
        let mut parts = match (current, exists) {
            (Some(p), _) => p,
            (None, Some((_, Some(v)))) => {
                let meta: serde_json::Value = serde_json::from_str(v).unwrap_or_default();
                author = meta["author"].as_str().unwrap_or_default().to_string();
                let tag = meta["tag"].as_str().unwrap_or_default().to_string();
                if tag.is_empty() {
                    continue;
                }
                Parts { tag, attrs: vec![("name".into(), nm.clone())], children: Vec::new() }
            }
            // Property of an annotation this state does not have.
            _ => continue,
        };
        for (k, v) in list {
            let Some(rest) = k.strip_prefix(&own_key).and_then(|r| r.strip_prefix(':')) else { continue };
            if let Some(a) = rest.strip_prefix("a:") {
                parts.attrs.retain(|(n, _)| n != a);
                if let Some(v) = v {
                    parts.attrs.push((a.to_string(), v.to_string()));
                }
            } else if let Some(t) = rest.strip_prefix("c:") {
                let at = parts.children.iter().position(|(n, _)| n == t);
                parts.children.retain(|(n, _)| n != t);
                if let Some(v) = v {
                    parts.children.insert(at.unwrap_or(parts.children.len()).min(parts.children.len()), (t.to_string(), v.to_string()));
                }
            }
        }
        upserts.push((nm.clone(), author, join(&parts)));
    }
    let items: Vec<pdfcraft_xfdf::RemoteItem> = upserts.iter().map(|(n, a, x)| pdfcraft_xfdf::RemoteItem { annot_id: n, author_id: a, xfdf: x }).collect();
    let r = pdfcraft_xfdf::apply_remote(cos, &items, &deletes);
    r.applied.len() + r.removed.len()
}
