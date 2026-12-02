//! Decorations a text edit draws (an underline, see [`pdfcraft_edit::deco`]) in shared editing: one register per
//! decoration, `deco:<page id>:<hash>:<n>`, whose value is the decoration (its matrix and operators). `hash` names
//! the value, `n` counts equal ones on the page. A decoration is added or removed, never changed: an edit that
//! moves an underline removes one and adds another, and the text it goes with travels as lines.

use std::collections::BTreeMap;

use pdfcraft_cos::{Document as Cos, ObjRef};
use pdfcraft_edit::Deco;

use crate::sync_keys::{blob_hash, page_ids};

pub(crate) const PREFIX: &str = "deco:";

/// The name a decoration's value goes by.
fn name_of(value: &str) -> String {
    blob_hash(value.as_bytes())[..16].to_string()
}

/// Every decoration on the pages that have an id, by register key.
pub(crate) fn read(cos: &Cos, pages: &BTreeMap<ObjRef, u64>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // Every page's decorations at once: per page, each would walk the page tree again.
    let all = pdfcraft_edit::decos_all(cos);
    for (pid, decos) in page_ids(cos, pages).into_iter().zip(all) {
        let Some(pid) = pid else { continue };
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for d in decos {
            let v = d.value();
            let n = seen.entry(name_of(&v)).or_insert(0);
            out.insert(format!("{PREFIX}{pid}:{}:{n}", name_of(&v)), v);
            *n += 1;
        }
    }
    out
}

/// Apply decoration registers to `cos`. A page this side does not have skips them. Returns how many took effect.
pub(crate) fn apply(cos: &mut Cos, pages: &BTreeMap<ObjRef, u64>, ops: &[(&str, Option<&str>)]) -> Result<usize, String> {
    // A key set and then removed in one batch ends removed: only its last value counts.
    let last: BTreeMap<&str, Option<&str>> = ops.iter().map(|(k, v)| (*k, *v)).collect();
    let mut parsed: Vec<(u64, &str, usize, Option<&str>)> = last
        .into_iter()
        .filter_map(|(key, v)| {
            let mut parts = key.strip_prefix(PREFIX)?.split(':');
            let (pid, name, n) = (parts.next()?.parse().ok()?, parts.next()?, parts.next()?.parse().ok()?);
            Some((pid, name, n, v))
        })
        .collect();
    // Removals first and the last of equal ones first, so each `n` still names the one it did.
    parsed.sort_by_key(|(pid, name, n, v)| (v.is_some(), *pid, *name, std::cmp::Reverse(*n)));
    let mut done = 0;
    for (pid, name, n, v) in parsed {
        let Some(page) = page_ids(cos, pages).iter().position(|p| *p == Some(pid)) else { continue };
        let equal: Vec<usize> =
            pdfcraft_edit::decos(cos, page).iter().enumerate().filter(|(_, d)| name_of(&d.value()) == name).map(|(i, _)| i).collect();
        match v {
            None => {
                if let Some(i) = equal.get(n) {
                    pdfcraft_edit::remove_decos(cos, page, &[*i]).map_err(|e| e.to_string())?;
                    done += 1;
                }
            }
            Some(v) => {
                let deco = Deco::from_value(v).ok_or_else(|| format!("the decoration does not read: {v}"))?;
                // Up to the `n`th equal one (an earlier one may come in a later step; it then finds itself there).
                for _ in equal.len()..=n {
                    pdfcraft_edit::add_deco(cos, page, &deco).map_err(|e| e.to_string())?;
                    done += 1;
                }
            }
        }
    }
    Ok(done)
}
