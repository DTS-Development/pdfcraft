//! The PPM server's view of a PDF's annotations, for Node (`wasm-bindgen --target nodejs`).
//!
//! Seven functions, bytes as `Uint8Array` and everything else as JSON text. Pages are 1-based
//! everywhere here (as in the list); `index` is the entry's place in that page's `/Annots` array,
//! every subtype counted, so annotations without `/NM` are addressed the same way.
//!
//! * `list(pdf)` → `[{page, index, subtype, nm, title, irt: {page, index} | null, exportable}]`
//! * `exportXfdf(pdf, [{page, index, name, inReplyTo}])` → `[{name, xfdf} | {name, error}]`
//! * `strip(pdf, [{page, index}])` → PDF without those annotations and their pop-ups
//! * `merge(pdf, [{annotId, authorId, xfdf}])` → PDF with them added, appearances drawn
//! * `flatten(pdf)` → PDF with every comment and form field baked into the pages
//! * `decrypt(pdf)` → the PDF without its `/Encrypt` when it opens with the empty user password (the input as is when it is not encrypted)
//! * `extractText(pdf, options)` → `[{page, width, height, rotation, cropBox, lines: [{text, bbox, words?, glyphs?}]}]`,
//!   boxes in the editor's page view space (points, top-left origin, y down, `/Rotate` and crop box applied)
//!
//! The logic lives in plain functions ([`list_json`] …) so that it is testable on the host; the
//! `#[wasm_bindgen]` functions only convert errors.

use std::sync::Arc;

use pdfcraft_cos::{CosError, Document, SaveOptions, write_full};
use pdfcraft_edit::{EditError, flatten_export};
use pdfcraft_render::{ExtractError, OpenError, PageText, extract_pages_each, extract_pages_each_capped};
use pdfcraft_xfdf::{ExportRequest, RemoteItem, apply_remote, export_positions_within, list_annotations_with, strip_positions};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

fn open(pdf: Vec<u8>) -> Result<Document, String> {
    Document::open(Arc::new(pdf)).map_err(|e| format!("the PDF can't be opened: {e}"))
}

/// Prefix of the error when a stream decodes to more than the caller's `maxStreamBytes`: the file
/// is too large to read inside that memory, not broken. The caller tells the two apart by it.
pub const STREAM_TOO_LARGE: &str = "stream too large: ";

/// The bounds of `maxStreamBytes` (bytes one stream decode may produce): below 1 MiB ordinary
/// pages would be refused, above 1 GiB is the decoders' own limit.
const MIN_STREAM: usize = 1 << 20;
const MAX_STREAM: usize = 1 << 30;

fn check_max_stream(max_stream: Option<usize>) -> Result<Option<usize>, String> {
    match max_stream {
        Some(n) if !(MIN_STREAM..=MAX_STREAM).contains(&n) => Err(format!("maxStreamBytes must be from {MIN_STREAM} to {MAX_STREAM}")),
        n => Ok(n),
    }
}

fn too_large(max_stream: usize) -> String {
    format!("{STREAM_TOO_LARGE}a stream decodes to more than {max_stream} bytes")
}

/// Opens for reading only; with `max_stream`, a stream that decodes past it (an object stream, a
/// cross-reference stream) is refused instead of held in memory. See [`limit_hit`].
fn open_within(pdf: Vec<u8>, max_stream: Option<usize>) -> Result<Document, String> {
    let Some(max) = max_stream else { return open(pdf) };
    Document::open_with_stream_limit(Arc::new(pdf), None, max)
        .map_err(|e| if e.is_decode_limit() { too_large(max) } else { format!("the PDF can't be opened: {e}") })
}

/// After reading with a stream limit: objects in a refused stream read as missing, so the result
/// would describe a smaller document than the file. Refuse it instead.
fn limit_hit(doc: &Document, max_stream: Option<usize>) -> Result<(), String> {
    match max_stream {
        Some(max) if doc.stream_limit_hit() => Err(too_large(max)),
        _ => Ok(()),
    }
}

fn save(doc: &Document) -> Result<Vec<u8>, String> {
    write_full(doc, &SaveOptions::default()).map_err(|e| format!("the PDF can't be saved: {e}"))
}

#[derive(Serialize)]
struct Position {
    page: usize,
    index: usize,
}

#[derive(Serialize)]
struct ListEntry {
    page: usize,
    index: usize,
    subtype: String,
    nm: Option<String>,
    title: Option<String>,
    irt: Option<Position>,
    exportable: bool,
}

pub fn list_json(pdf: Vec<u8>, max_len: Option<usize>) -> Result<String, String> {
    list_json_within(pdf, max_len, None)
}

/// [`list_json`] that refuses a stream decoding past `max_stream` bytes ([`STREAM_TOO_LARGE`]).
pub fn list_json_within(pdf: Vec<u8>, max_len: Option<usize>, max_stream: Option<usize>) -> Result<String, String> {
    let max_len = check_max_len(max_len)?;
    let max_stream = check_max_stream(max_stream)?;
    let doc = open_within(pdf, max_stream)?;
    let list: Vec<ListEntry> = list_annotations_with(&doc, max_len)
        .into_iter()
        .map(|e| ListEntry {
            page: e.page + 1,
            index: e.index,
            subtype: e.subtype,
            nm: e.nm,
            title: e.title,
            irt: e.irt.map(|(page, index)| Position { page: page + 1, index }),
            exportable: e.exportable,
        })
        .collect();
    limit_hit(&doc, max_stream)?;
    serde_json::to_string(&list).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportIn {
    page: usize,
    index: usize,
    name: String,
    #[serde(default)]
    in_reply_to: Option<String>,
}

#[derive(Serialize)]
struct ExportOut {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    xfdf: Option<String>,
    /// Why this one could not be exported (the rest still are).
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The host's `maxAnnotationXfdfLength` (UTF-16 units of one annotation's XFDF): none is the default 200,000; a
/// value outside 200,000..=8,000,000 is refused rather than clamped.
fn check_max_len(max_len: Option<usize>) -> Result<usize, String> {
    let (lo, hi) = (pdfcraft_xfdf::MAX_XFDF_LEN, pdfcraft_xfdf::MAX_XFDF_LEN_CEILING);
    match max_len {
        None => Ok(lo),
        Some(n) if (lo..=hi).contains(&n) => Ok(n),
        Some(_) => Err(format!("maxAnnotationXfdfLength must be from {lo} to {hi}")),
    }
}

/// What one `exportXfdf` call may write in all (UTF-16 units) once the host raised the per-annotation limit: a PDF
/// can make thousands of annotations refer to one big picture, and the answer is one string. At the default limit
/// there is none (as before).
const RAISED_EXPORT_BUDGET: usize = 64_000_000;

fn export_budget(max_len: usize) -> usize {
    if max_len > pdfcraft_xfdf::MAX_XFDF_LEN { RAISED_EXPORT_BUDGET } else { usize::MAX }
}

/// What JavaScript passes for `maxAnnotationXfdfLength`: a whole number, or nothing.
fn max_len_from_js(n: Option<f64>) -> Result<Option<usize>, String> {
    match n {
        None => Ok(None),
        Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=1e9).contains(&n) => Ok(Some(n as usize)),
        Some(_) => Err("maxAnnotationXfdfLength must be a whole number from 200000 to 8000000".into()),
    }
}

/// 1-based page → zero-based; 0 stays out of range so it is reported as missing.
fn page0(page: usize) -> usize {
    page.wrapping_sub(1)
}

pub fn export_json(pdf: Vec<u8>, requests: &str, max_len: Option<usize>) -> Result<String, String> {
    export_json_within(pdf, requests, max_len, None)
}

/// [`export_json`] that refuses a stream decoding past `max_stream` bytes ([`STREAM_TOO_LARGE`]).
pub fn export_json_within(pdf: Vec<u8>, requests: &str, max_len: Option<usize>, max_stream: Option<usize>) -> Result<String, String> {
    let max_len = check_max_len(max_len)?;
    let max_stream = check_max_stream(max_stream)?;
    let input: Vec<ExportIn> = serde_json::from_str(requests).map_err(|e| format!("bad export request: {e}"))?;
    let doc = open_within(pdf, max_stream)?;
    let reqs: Vec<ExportRequest> =
        input.iter().map(|r| ExportRequest { page: page0(r.page), index: r.index, name: &r.name, in_reply_to: r.in_reply_to.as_deref() }).collect();
    let out: Vec<ExportOut> = export_positions_within(&doc, &reqs, max_len, export_budget(max_len))
        .into_iter()
        .zip(&input)
        .map(|(res, r)| match res {
            Ok(item) => ExportOut { name: r.name.clone(), xfdf: Some(item.xfdf), error: None },
            Err(e) => ExportOut { name: r.name.clone(), xfdf: None, error: Some(e.to_string()) },
        })
        .collect();
    limit_hit(&doc, max_stream)?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

#[derive(Serialize, Default)]
struct InfoOut {
    title: Option<String>,
    author: Option<String>,
    subject: Option<String>,
    keywords: Option<String>,
}

/// The document's Title, Author, Subject and Keywords (`/Info`): text strings only, padding
/// (`\0`s and whitespace) trimmed, and a value that is only padding absent, as the properties
/// list after an edit reads them. A password-protected file is an error, as for `list`.
pub fn info_json(pdf: Vec<u8>, max_stream: Option<usize>) -> Result<String, String> {
    let max_stream = check_max_stream(max_stream)?;
    let doc = open_within(pdf, max_stream)?;
    let mut out = InfoOut::default();
    if let Some(info) = doc.trailer().get(b"Info").map(|o| doc.resolve(o))
        && let Some(d) = info.as_dict()
    {
        let text = |key: &[u8]| {
            let text = doc.resolve(d.get(key)?).as_string()?.to_text();
            let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
            (!text.is_empty()).then(|| text.to_owned())
        };
        out = InfoOut { title: text(b"Title"), author: text(b"Author"), subject: text(b"Subject"), keywords: text(b"Keywords") };
    }
    limit_hit(&doc, max_stream)?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct StripIn {
    page: usize,
    index: usize,
}

pub fn strip_pdf(pdf: Vec<u8>, targets: &str) -> Result<Vec<u8>, String> {
    let input: Vec<StripIn> = serde_json::from_str(targets).map_err(|e| format!("bad strip request: {e}"))?;
    if input.is_empty() {
        return Ok(pdf);
    }
    let mut doc = open(pdf)?;
    let at: Vec<(usize, usize)> = input.iter().map(|t| (page0(t.page), t.index)).collect();
    strip_positions(&mut doc, &at).map_err(|e| e.to_string())?;
    save(&doc)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergeIn {
    annot_id: String,
    author_id: String,
    xfdf: String,
}

pub fn merge_pdf(pdf: Vec<u8>, items: &str) -> Result<Vec<u8>, String> {
    let input: Vec<MergeIn> = serde_json::from_str(items).map_err(|e| format!("bad merge request: {e}"))?;
    if input.is_empty() {
        return Ok(pdf);
    }
    let mut doc = open(pdf)?;
    let remote: Vec<RemoteItem> = input.iter().map(|i| RemoteItem { annot_id: &i.annot_id, author_id: &i.author_id, xfdf: &i.xfdf }).collect();
    let report = apply_remote(&mut doc, &remote, &[]);
    // Leaving an annotation out silently would lose it from the export: fail with every reason.
    if !report.failed.is_empty() {
        let why: Vec<String> = report.failed.iter().map(|(id, reason)| format!("{id}: {reason}")).collect();
        return Err(format!("annotations could not be merged: {}", why.join("; ")));
    }
    save(&doc)
}

/// Prefix of the error when flattening is refused because the document has too many annotations
/// (nothing is changed then); the caller tells this apart from a broken PDF by it.
pub const FLATTEN_REFUSED: &str = "flatten refused: ";

/// Bakes every comment and form field into the page content, as the /viewer export does with
/// `FlattenAnnotations` (NoView annotations and link borders included: `flatten_export`). This goes to the crate function, not through the engine: the engine's
/// ownership guard protects other people's comments from a user's edit, while this runs on the
/// server because the administrator set the integration to flatten its exports, whoever wrote them.
pub fn flatten_pdf(pdf: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut doc = open(pdf)?;
    let pages: Vec<usize> = (0..pdfcraft_model::pages(&doc).len()).collect();
    match flatten_export(&mut doc, &pages) {
        Ok(_) => {}
        // The crate refuses a document over its annotation limit before changing anything.
        Err(EditError::Invalid(why)) => return Err(format!("{FLATTEN_REFUSED}{why}")),
        Err(e) => return Err(format!("the PDF can't be flattened: {e}")),
    }
    save(&doc)
}

/// Default for `maxGlyphs`: bounds the memory of one call (a page of text is a few thousand glyphs).
pub const DEFAULT_MAX_GLYPHS: usize = 2_000_000;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExtractOptions {
    /// 1-based pages; all when absent.
    pages: Option<Vec<usize>>,
    /// `line` (default), `word` (lines with words) or `glyph` (lines with words and glyphs).
    granularity: Option<String>,
    max_glyphs: Option<usize>,
    /// Bytes one stream decode may produce ([`STREAM_TOO_LARGE`] past it); none: the work limits only.
    max_stream_bytes: Option<usize>,
}

#[derive(Serialize)]
struct TextBox {
    text: String,
    bbox: [f32; 4],
}

#[derive(Serialize)]
struct TextLine {
    text: String,
    bbox: [f32; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    words: Option<Vec<TextBox>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    glyphs: Option<Vec<TextBox>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PageTextOut {
    page: usize,
    width: f32,
    height: f32,
    rotation: u16,
    /// The effective crop box in PDF user space [x0, y0, x1, y1] (origin bottom-left, unrotated).
    crop_box: [f32; 4],
    lines: Vec<TextLine>,
}

fn union(boxes: impl Iterator<Item = [f32; 4]>) -> Option<[f32; 4]> {
    boxes.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// Lines of a page in reading order: a line is a run of glyphs with one `line_of`; lines with no
/// visible text (only blanks) are dropped. Words break at the layout's word gaps and at blanks.
fn lines_of(text: &PageText, words: bool, glyphs: bool) -> Vec<TextLine> {
    let n = text.glyphs.len();
    let blank = |i: usize| text.glyphs[i].text.trim().is_empty();
    let mut lines = Vec::new();
    let mut start = 0;
    while start < n {
        let mut end = start + 1;
        while end < n && text.line_of[end] == text.line_of[start] {
            end += 1;
        }
        let visible: Vec<usize> = (start..end).filter(|&i| !blank(i)).collect();
        if let Some(bbox) = union(visible.iter().map(|&i| text.glyphs[i].rect)) {
            let boxed = |i: usize| TextBox { text: text.glyphs[i].text.clone(), bbox: text.glyphs[i].rect };
            let word_boxes = words.then(|| {
                let mut out: Vec<TextBox> = Vec::new();
                let mut open: Vec<usize> = Vec::new();
                let mut flush = |open: &mut Vec<usize>| {
                    if let Some(bbox) = union(open.iter().map(|&i| text.glyphs[i].rect)) {
                        out.push(TextBox { text: open.iter().map(|&i| text.glyphs[i].text.as_str()).collect(), bbox });
                    }
                    open.clear();
                };
                for i in start..end {
                    if blank(i) {
                        flush(&mut open);
                        continue;
                    }
                    if i > start && text.space_before[i] {
                        flush(&mut open);
                    }
                    open.push(i);
                }
                flush(&mut open);
                out
            });
            lines.push(TextLine {
                text: text.text_of(start..end).trim().to_string(),
                bbox,
                words: word_boxes,
                glyphs: glyphs.then(|| visible.iter().map(|&i| boxed(i)).collect()),
            });
        }
        start = end;
    }
    lines
}

pub fn extract_text_json(pdf: Vec<u8>, options: &str) -> Result<String, String> {
    let opts: ExtractOptions = if options.trim().is_empty() {
        ExtractOptions::default()
    } else {
        serde_json::from_str(options).map_err(|e| format!("bad extract options: {e}"))?
    };
    let (words, glyphs) = match opts.granularity.as_deref() {
        None | Some("line") => (false, false),
        Some("word") => (true, false),
        Some("glyph") => (true, true),
        Some(other) => return Err(format!("bad extract options: granularity must be line, word or glyph, not {other:?}")),
    };
    // Pages are 1-based.
    if opts.pages.as_ref().is_some_and(|p| p.contains(&0)) {
        return Err("bad extract options: pages are numbered from 1".into());
    }
    let max_stream = check_max_stream(opts.max_stream_bytes)?;
    let pages: Option<Vec<usize>> = opts.pages.as_ref().map(|p| p.iter().map(|&n| page0(n)).collect());
    // Each page becomes its JSON right away and its text is dropped, so the peak is the output
    // plus one page instead of every page's glyphs and a second copy of them.
    let mut json = b"[".to_vec();
    let mut first = true;
    let max_glyphs = opts.max_glyphs.unwrap_or(DEFAULT_MAX_GLYPHS);
    let each = |p: pdfcraft_render::ExtractedPage| {
        let out = PageTextOut {
            page: p.index + 1,
            width: p.info.width,
            height: p.info.height,
            rotation: p.info.rotation,
            crop_box: p.info.crop,
            lines: lines_of(&p.text, words, glyphs),
        };
        if !first {
            json.push(b',');
        }
        first = false;
        serde_json::to_writer(&mut json, &out).map_err(|e| ExtractError::Page(p.index + 1, e.to_string()))
    };
    match max_stream {
        Some(cap) => extract_pages_each_capped(Arc::new(pdf), None, pages.as_deref(), max_glyphs, cap, each),
        None => extract_pages_each(Arc::new(pdf), None, pages.as_deref(), max_glyphs, each),
    }
    .map_err(|e| match e {
        ExtractError::Open(OpenError::NeedsPassword) => "the PDF is password-protected".to_string(),
        ExtractError::StreamTooLarge(_, cap) => too_large(cap),
        ExtractError::Open(e) => format!("the PDF can't be opened: {e}"),
        other => other.to_string(),
    })?;
    json.push(b']');
    String::from_utf8(json).map_err(|e| e.to_string())
}

/// Prefix of the error when `decrypt` needs a password the caller does not have (the user password
/// is not empty); the caller tells this apart from a broken PDF by it.
pub const DECRYPT_NEEDS_PASSWORD: &str = "password required: ";
/// Prefix of the error when `decrypt` meets a security handler it cannot open (public-key, unknown
/// versions, malformed `/Encrypt`).
pub const DECRYPT_UNSUPPORTED: &str = "unsupported security: ";

/// Removes the password protection of a PDF that opens with the empty user password (owner-password
/// only, any R2-R6 handler) and writes it back in full, so strings and streams are stored plain.
/// A PDF without `/Encrypt` comes back unchanged and is not rewritten. A PDF that needs a user
/// password fails with [`DECRYPT_NEEDS_PASSWORD`], an unsupported handler with [`DECRYPT_UNSUPPORTED`].
/// The permissions of the original (printing, editing limits) are gone from the result.
pub fn decrypt_pdf(pdf: Vec<u8>) -> Result<Vec<u8>, String> {
    // Share the input through an Arc so an unencrypted PDF can be handed back without copying it.
    let bytes = Arc::new(pdf);
    let mut doc = match Document::open(Arc::clone(&bytes)) {
        Ok(d) => d,
        Err(CosError::NeedsPassword | CosError::WrongPassword) => return Err(format!("{DECRYPT_NEEDS_PASSWORD}the PDF needs a user password")),
        Err(CosError::Security(why)) => return Err(format!("{DECRYPT_UNSUPPORTED}{why}")),
        Err(e) => return Err(format!("the PDF can't be opened: {e}")),
    };
    let Some(handler) = doc.security() else {
        drop(doc);
        return Ok(Arc::try_unwrap(bytes).unwrap_or_else(|shared| shared.to_vec()));
    };
    // The standard handler only has these versions; anything else would be read with a guessed
    // algorithm and come out as garbage without an error.
    let d = handler.dict();
    if !matches!(d.v, 1 | 2 | 4 | 5) || !(2..=6).contains(&d.r) {
        return Err(format!("{DECRYPT_UNSUPPORTED}version {} revision {}", d.v, d.r));
    }
    doc.remove_encryption();
    save(&doc)
}

/// What JavaScript passes for `maxStreamBytes`: a whole number, or nothing.
fn max_stream_from_js(n: Option<f64>) -> Result<Option<usize>, String> {
    match n {
        None => Ok(None),
        Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=MAX_STREAM as f64).contains(&n) => Ok(Some(n as usize)),
        Some(_) => Err(format!("maxStreamBytes must be a whole number from {MIN_STREAM} to {MAX_STREAM}")),
    }
}

#[wasm_bindgen]
pub fn list(pdf: Vec<u8>, max_len: Option<f64>, max_stream: Option<f64>) -> Result<String, JsError> {
    (|| list_json_within(pdf, max_len_from_js(max_len)?, max_stream_from_js(max_stream)?))().map_err(|e| JsError::new(&e))
}

#[wasm_bindgen(js_name = exportXfdf)]
pub fn export_xfdf(pdf: Vec<u8>, requests: &str, max_len: Option<f64>, max_stream: Option<f64>) -> Result<String, JsError> {
    (|| export_json_within(pdf, requests, max_len_from_js(max_len)?, max_stream_from_js(max_stream)?))().map_err(|e| JsError::new(&e))
}

#[wasm_bindgen]
pub fn info(pdf: Vec<u8>, max_stream: Option<f64>) -> Result<String, JsError> {
    max_stream_from_js(max_stream).and_then(|n| info_json(pdf, n)).map_err(|e| JsError::new(&e))
}

#[wasm_bindgen]
pub fn strip(pdf: Vec<u8>, targets: &str) -> Result<Vec<u8>, JsError> {
    strip_pdf(pdf, targets).map_err(|e| JsError::new(&e))
}

#[wasm_bindgen]
pub fn merge(pdf: Vec<u8>, items: &str) -> Result<Vec<u8>, JsError> {
    merge_pdf(pdf, items).map_err(|e| JsError::new(&e))
}

#[wasm_bindgen(js_name = flatten)]
pub fn flatten_bytes(pdf: Vec<u8>) -> Result<Vec<u8>, JsError> {
    flatten_pdf(pdf).map_err(|e| JsError::new(&e))
}

#[wasm_bindgen]
pub fn decrypt(pdf: Vec<u8>) -> Result<Vec<u8>, JsError> {
    decrypt_pdf(pdf).map_err(|e| JsError::new(&e))
}

#[wasm_bindgen(js_name = extractText)]
pub fn extract_text(pdf: Vec<u8>, options: &str) -> Result<String, JsError> {
    extract_text_json(pdf, options).map_err(|e| JsError::new(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(list_json(b"not a pdf".to_vec(), None).is_err());
        assert!(export_json(Vec::new(), "[]", None).is_err());
        assert!(strip_pdf(b"x".to_vec(), "not json").unwrap_err().contains("bad strip request"));
        assert!(merge_pdf(b"x".to_vec(), "{}").unwrap_err().contains("bad merge request"));
        assert!(flatten_pdf(b"not a pdf".to_vec()).is_err());
    }

    #[test]
    fn the_xfdf_length_option_is_held_to_its_range() {
        assert!(max_len_from_js(Some(250000.5)).is_err());
        assert!(max_len_from_js(Some(4294967296.0 + 200000.0)).is_err());
        assert!(max_len_from_js(Some(f64::NAN)).is_err() && max_len_from_js(Some(-1.0)).is_err());
        assert_eq!(max_len_from_js(Some(300000.0)), Ok(Some(300000)));
        assert_eq!(export_budget(200_000), usize::MAX);
        assert_eq!(export_budget(200_001), RAISED_EXPORT_BUDGET);
        assert_eq!(check_max_len(None), Ok(200_000));
        assert_eq!(check_max_len(Some(200_000)), Ok(200_000));
        assert_eq!(check_max_len(Some(8_000_000)), Ok(8_000_000));
        assert!(check_max_len(Some(199_999)).is_err() && check_max_len(Some(8_000_001)).is_err());
        assert!(list_json(sample(), Some(10)).unwrap_err().contains("maxAnnotationXfdfLength"));
        assert!(export_json(sample(), "[]", Some(9_000_000)).unwrap_err().contains("maxAnnotationXfdfLength"));
        assert!(list_json(sample(), Some(1_000_000)).is_ok());
    }

    #[test]
    fn nothing_to_do_returns_the_input() {
        assert_eq!(strip_pdf(b"anything".to_vec(), "[]").unwrap(), b"anything");
        assert_eq!(merge_pdf(b"anything".to_vec(), "[]").unwrap(), b"anything");
    }

    /// A one-page PDF whose /Annots hold a link and a square without an appearance.
    fn sample() -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Annots [4 0 R 5 0 R] >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 10 50 30] /Border [0 0 0] >>",
            "<< /Type /Annot /Subtype /Square /Rect [200 200 300 260] /C [1 0 0] /F 4 /BS << /W 2 >> >>",
        ];
        let mut out = String::from("%PDF-1.7\n");
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let xref = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
        for o in offs {
            out += &format!("{o:010} 00000 n \n");
        }
        out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1);
        out.into_bytes()
    }

    /// A one-page PDF with a cross-reference stream whose square annotation (object 7) lives in
    /// object stream 6. The object stream's data is padded to `objstm_bytes`, and the page content
    /// to `content_bytes`; both behind two Flates, so a few kilobytes of file decode to megabytes.
    fn packed(objstm_bytes: usize, content_bytes: usize) -> Vec<u8> {
        let flate2 = |d: &[u8]| pdfcraft_filters::encode_flate(&pdfcraft_filters::encode_flate(d));
        let mut objstm = b"7 0 << /Type /Annot /Subtype /Square /NM (sq) /Rect [10 10 50 50] >>".to_vec();
        objstm.resize(objstm_bytes.max(objstm.len()), b' ');
        let mut content = b"BT /F1 20 Tf 50 150 Td (Hello world) Tj ET".to_vec();
        content.resize(content_bytes.max(content.len()), b' ');
        let (objstm, content) = (flate2(&objstm), flate2(&content));
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        let mut obj = |out: &mut Vec<u8>, head: String, data: Option<&[u8]>| {
            offs.push(out.len() as u32);
            out.extend_from_slice(format!("{} 0 obj\n{head}", offs.len()).as_bytes());
            if let Some(d) = data {
                out.extend_from_slice(b"\nstream\n");
                out.extend_from_slice(d);
                out.extend_from_slice(b"\nendstream");
            }
            out.extend_from_slice(b"\nendobj\n");
        };
        obj(&mut out, "<< /Type /Catalog /Pages 2 0 R >>".into(), None);
        obj(&mut out, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(), None);
        obj(
            &mut out,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R /Annots [7 0 R] >>".into(),
            None,
        );
        obj(&mut out, format!("<< /Filter [/FlateDecode /FlateDecode] /Length {} >>", content.len()), Some(&content));
        obj(&mut out, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(), None);
        obj(&mut out, format!("<< /Type /ObjStm /N 1 /First 4 /Filter [/FlateDecode /FlateDecode] /Length {} >>", objstm.len()), Some(&objstm));
        let x = out.len() as u32;
        let mut rows = vec![0u8, 0, 0, 0, 0, 255];
        for o in &offs {
            rows.push(1);
            rows.extend_from_slice(&o.to_be_bytes());
            rows.push(0);
        }
        rows.extend_from_slice(&[2, 0, 0, 0, 6, 0, 1]);
        rows.extend_from_slice(&x.to_be_bytes());
        rows.push(0);
        out.extend_from_slice(format!("8 0 obj\n<< /Type /XRef /Size 9 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n", rows.len()).as_bytes());
        out.extend_from_slice(&rows);
        out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{x}\n%%EOF\n").as_bytes());
        out
    }

    const MIB: usize = 1 << 20;

    fn too_large(r: Result<String, String>) -> bool {
        r.is_err_and(|e| e.starts_with(STREAM_TOO_LARGE))
    }

    #[test]
    fn a_stream_limit_refuses_what_decodes_past_it() {
        // Under the limit everything reads as without one.
        let small = packed(64 << 10, 64 << 10);
        let list: Vec<serde_json::Value> = serde_json::from_str(&list_json_within(small.clone(), None, Some(MIB)).unwrap()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["nm"], "sq");
        let req = r#"[{"page":1,"index":0,"name":"sq"}]"#;
        assert!(export_json_within(small.clone(), req, None, Some(MIB)).unwrap().contains("<square"));
        let text = extract_text_json(small, r#"{"maxStreamBytes":1048576}"#).unwrap();
        assert!(text.contains("Hello world"), "{text}");

        // An object stream past the limit: listing and exporting refuse instead of reading the
        // page as having no annotations; extracting refuses while opening.
        let objstm = packed(8 * MIB, 64 << 10);
        assert_eq!(serde_json::from_str::<Vec<serde_json::Value>>(&list_json(objstm.clone(), None).unwrap()).unwrap().len(), 1);
        assert!(too_large(list_json_within(objstm.clone(), None, Some(MIB))));
        assert!(too_large(export_json_within(objstm.clone(), req, None, Some(MIB))));
        assert!(too_large(extract_text_json(objstm, r#"{"maxStreamBytes":1048576}"#)));

        // A page content past the limit: the text is refused, not cut short.
        let content = packed(64 << 10, 8 * MIB);
        assert!(extract_text_json(content.clone(), "").unwrap().contains("Hello world"));
        assert!(too_large(extract_text_json(content.clone(), r#"{"maxStreamBytes":1048576}"#)));
        // The cap is lifted after the call: the same thread reads it in full again.
        assert!(extract_text_json(content, "").unwrap().contains("Hello world"));
    }

    #[test]
    fn the_stream_limit_option_is_held_to_its_range() {
        for bad in [Some(MIB - 1), Some(MAX_STREAM + 1), Some(0)] {
            assert!(list_json_within(sample(), None, bad).unwrap_err().contains("maxStreamBytes"));
            assert!(info_json(sample(), bad).unwrap_err().contains("maxStreamBytes"));
        }
        assert!(extract_text_json(sample(), r#"{"maxStreamBytes":1}"#).unwrap_err().contains("maxStreamBytes"));
        assert!(max_stream_from_js(Some(1.5)).is_err());
        assert!(max_stream_from_js(Some(-1.0)).is_err());
        assert_eq!(max_stream_from_js(Some(MIB as f64)), Ok(Some(MIB)));
        assert_eq!(max_stream_from_js(None), Ok(None));
    }

    #[test]
    fn info_reads_the_four_described_properties() {
        let with_info = |info: &str| {
            let objs = ["<< /Type /Catalog /Pages 2 0 R >>".to_string(), "<< /Type /Pages /Kids [] /Count 0 >>".to_string(), info.to_string()];
            let mut out = String::from("%PDF-1.7\n");
            let mut offs = Vec::new();
            for (i, o) in objs.iter().enumerate() {
                offs.push(out.len());
                out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
            }
            let xref = out.len();
            out += "xref\n0 4\n0000000000 65535 f \n";
            for o in offs {
                out += &format!("{o:010} 00000 n \n");
            }
            out += &format!("trailer\n<< /Size 4 /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n");
            out.into_bytes()
        };
        // UTF-16 text, padding trimmed, a name is not text, a blank value is absent.
        let pdf = with_info("<< /Title <FEFF D55C AE00> /Author (  Kim\\000 ) /Subject /Name /Keywords ( ) /Creator (x) >>");
        let v: serde_json::Value = serde_json::from_str(&info_json(pdf.clone(), None).unwrap()).unwrap();
        assert_eq!(v, serde_json::json!({ "title": "한글", "author": "Kim", "subject": null, "keywords": null }));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&info_json(pdf, Some(MIB)).unwrap()).unwrap(), v);
        let none: serde_json::Value = serde_json::from_str(&info_json(sample(), None).unwrap()).unwrap();
        assert_eq!(none, serde_json::json!({ "title": null, "author": null, "subject": null, "keywords": null }));
        assert!(info_json(b"not a pdf".to_vec(), None).is_err());
    }

    #[test]
    fn flatten_bakes_comments_and_keeps_links() {
        let out = flatten_pdf(sample()).unwrap();
        let list: Vec<serde_json::Value> = serde_json::from_str(&list_json(out, None).unwrap()).unwrap();
        let kinds: Vec<&str> = list.iter().filter_map(|e| e["subtype"].as_str()).collect();
        assert_eq!(kinds, ["Link"]);
    }

    /// A one-page PDF drawing two lines (the second with a gap that makes two words).
    fn text_sample(rotate: i32) -> Vec<u8> {
        let content = "BT /F1 20 Tf 50 150 Td (Hello world) Tj 0 -30 Td (Second line) Tj ET";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Rotate {rotate} /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            ),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = String::from("%PDF-1.7\n");
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let xref = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
        for o in offs {
            out += &format!("{o:010} 00000 n \n");
        }
        out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1);
        out.into_bytes()
    }

    fn extract(options: &str, rotate: i32) -> serde_json::Value {
        serde_json::from_str(&extract_text_json(text_sample(rotate), options).unwrap()).unwrap()
    }

    #[test]
    fn extracts_lines_by_default() {
        let v = extract("", 0);
        let page = &v[0];
        assert_eq!((page["page"].as_u64(), page["width"].as_f64(), page["rotation"].as_u64()), (Some(1), Some(400.0), Some(0)));
        assert_eq!(page["cropBox"], serde_json::json!([0.0, 0.0, 400.0, 200.0]));
        let texts: Vec<&str> = page["lines"].as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["Hello world", "Second line"]);
        assert!(page["lines"][0].get("words").is_none() && page["lines"][0].get("glyphs").is_none());
        // y down: the first line (baseline user y = 150, 50 pt from the top) is above the second.
        let (a, b) = (page["lines"][0]["bbox"][3].as_f64().unwrap(), page["lines"][1]["bbox"][3].as_f64().unwrap());
        assert!(a < b && (a - 50.0).abs() < 6.0, "{a} {b}");
    }

    #[test]
    fn words_and_glyphs_are_opt_in() {
        let v = extract(r#"{"granularity":"word"}"#, 0);
        let words: Vec<&str> = v[0]["lines"][0]["words"].as_array().unwrap().iter().map(|w| w["text"].as_str().unwrap()).collect();
        assert_eq!(words, ["Hello", "world"]);
        assert!(v[0]["lines"][0].get("glyphs").is_none());
        let v = extract(r#"{"granularity":"glyph"}"#, 0);
        assert_eq!(v[0]["lines"][0]["glyphs"].as_array().unwrap().len(), "Helloworld".len());
    }

    #[test]
    fn rotated_pages_report_the_displayed_size() {
        let v = extract("", 90);
        assert_eq!((v[0]["width"].as_f64(), v[0]["height"].as_f64(), v[0]["rotation"].as_u64()), (Some(200.0), Some(400.0), Some(90)));
    }

    #[test]
    fn extract_options_are_checked() {
        let pdf = text_sample(0);
        assert!(extract_text_json(pdf.clone(), "{").unwrap_err().contains("bad extract options"));
        assert!(extract_text_json(pdf.clone(), r#"{"granularity":"x"}"#).unwrap_err().contains("granularity"));
        assert!(extract_text_json(pdf.clone(), r#"{"typo":1}"#).unwrap_err().contains("bad extract options"));
        assert!(extract_text_json(pdf.clone(), r#"{"pages":[2]}"#).unwrap_err().contains("page 2 does not exist"));
        assert!(extract_text_json(pdf.clone(), r#"{"pages":[0]}"#).is_err());
        assert!(extract_text_json(pdf.clone(), r#"{"maxGlyphs":5}"#).unwrap_err().contains("more than 5 glyphs"));
        assert_eq!(extract_text_json(pdf, r#"{"pages":[1,1]}"#).map(|s| s.len() > 2), Ok(true));
        assert!(extract_text_json(b"not a pdf".to_vec(), "").is_err());
    }

    /// `bytes` encrypted with `algorithm` (user password `user`, owner password `owner`).
    fn encrypted(bytes: Vec<u8>, algorithm: pdfcraft_cos::Algorithm, user: &str, owner: &str, encrypt_metadata: bool) -> Vec<u8> {
        let mut doc = Document::open(Arc::new(bytes)).unwrap();
        let params =
            pdfcraft_cos::NewEncryption { algorithm, user_password: user, owner_password: owner, permissions: 0, encrypt_metadata, seed: [7; 32] };
        doc.set_encryption(&params).unwrap();
        write_full(&doc, &SaveOptions::default()).unwrap()
    }

    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn decrypt_opens_owner_only_pdfs_for_every_handler() {
        use pdfcraft_cos::Algorithm::*;
        for alg in [Rc4_40, Rc4_128, Aes128, Aes256] {
            for encrypt_metadata in [true, false] {
                let enc = encrypted(text_sample(0), alg, "", "owner-pw", encrypt_metadata);
                assert!(has(&enc, b"/Encrypt"), "{alg:?}: sample is not encrypted");
                assert!(!has(&enc, b"Hello world"), "{alg:?}: content is not encrypted");
                let out = decrypt_pdf(enc).unwrap();
                assert!(!has(&out, b"/Encrypt"), "{alg:?}: /Encrypt left");
                let text = extract_text_json(out, "{}").unwrap();
                assert!(text.contains("Hello world") && text.contains("Second line"), "{alg:?}: {text}");
            }
        }
    }

    #[test]
    fn decrypt_keeps_annotations_of_an_encrypted_pdf() {
        let enc = encrypted(sample(), pdfcraft_cos::Algorithm::Aes128, "", "owner-pw", true);
        let list: Vec<serde_json::Value> = serde_json::from_str(&list_json(decrypt_pdf(enc).unwrap(), None).unwrap()).unwrap();
        let kinds: Vec<&str> = list.iter().filter_map(|e| e["subtype"].as_str()).collect();
        assert_eq!(kinds, ["Link", "Square"]);
    }

    #[test]
    fn decrypt_returns_a_plain_pdf_unchanged() {
        let plain = sample();
        assert_eq!(decrypt_pdf(plain.clone()).unwrap(), plain);
    }

    #[test]
    fn decrypt_refuses_a_pdf_that_needs_a_user_password() {
        use pdfcraft_cos::Algorithm::*;
        for alg in [Rc4_40, Rc4_128, Aes128, Aes256] {
            let enc = encrypted(sample(), alg, "secret", "owner-pw", true);
            let err = decrypt_pdf(enc).unwrap_err();
            assert!(err.starts_with(DECRYPT_NEEDS_PASSWORD), "{alg:?}: {err}");
        }
    }

    #[test]
    fn decrypt_fails_cleanly_on_bad_input() {
        assert!(decrypt_pdf(b"not a pdf".to_vec()).unwrap_err().starts_with("the PDF can't be opened"));
    }

    #[test]
    fn decrypt_refuses_handlers_it_cannot_open() {
        let enc = encrypted(sample(), pdfcraft_cos::Algorithm::Rc4_128, "", "o", false);
        // same-length edits on the bytes, so the xref offsets stay valid
        for (from, to) in [("/R 3", "/R 9"), ("/V 2", "/V 9"), ("/Filter /Standard", "/Filter /Standarx")] {
            let at = enc.windows(from.len()).position(|w| w == from.as_bytes()).unwrap_or_else(|| panic!("{from} not in the /Encrypt dictionary"));
            let mut bad = enc.clone();
            bad[at..at + to.len()].copy_from_slice(to.as_bytes());
            let err = decrypt_pdf(bad).err().unwrap_or_else(|| panic!("{from} -> {to} was accepted"));
            assert!(err.starts_with(DECRYPT_UNSUPPORTED), "{from} -> {to}: {err}");
        }
    }
}
