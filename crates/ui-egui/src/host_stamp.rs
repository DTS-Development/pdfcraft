//! A stamp the embedding page hands in for one placement (web `pdfcraft:stamp-add`).
//!
//! Unlike the stamp library, an armed stamp is never stored in the settings: it carries the host's
//! signed metadata, lives until one click, and is gone when the tool is left.

use std::sync::Arc;

use crate::{PdfCraftApp, QuickTool, stamps_ui::MAX_STAMP_BYTES};

/// Longest side of an armed stamp, in PDF points (a page is at most 14400 pt).
const MAX_SIDE_PT: f64 = 5000.0;
const MAX_META_BYTES: usize = 64 << 10;
const MAX_ID_BYTES: usize = 200;
/// Longest side of a stamp without a given size, in PDF points (the engine's natural size).
const NATURAL_MAX_PT: f64 = 200.0;
/// PNG pixel limits. The server draws at most 3 px per point, so a 14400 pt page side is 43200 px
/// at the very most, but a stamp is a signature or a label: 8192 px a side and 16 Mpx in all
/// (64 MB decoded as RGBA) stop a small file that expands to gigabytes without limiting real stamps.
const MAX_SIDE_PX: u32 = 8192;
const MAX_PIXELS: u64 = 16 << 20;

/// The most bytes a PNG may have; the bridge checks it before copying the bytes into memory.
pub const MAX_PNG_BYTES: usize = MAX_STAMP_BYTES;

/// The most pages one `pdfcraft:stamps-place` stamps (a list that long, or `all` on a longer document, is refused).
pub const MAX_BATCH_PAGES: usize = 5000;

/// The most bytes of picture and metadata one `pdfcraft:stamps-place` adds in all: pages x (PNG + meta).
/// The file holds the picture once, but every stamp goes to the host's `annots-changed` with its own
/// copy (base64, a third larger), all made in one frame: 64 MB keeps that near 90 MB of text, far
/// from the wasm32 4 GB, and still lets a 12 KB signature with a metadata text under 1 KB go on all 5000 pages (13,421
/// bytes a page).
pub const MAX_BATCH_BYTES: usize = 64 << 20;

/// What the host asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum StampCommand {
    Add {
        id: String,
        name: String,
        bytes: Vec<u8>,
        width: f64,
        height: f64,
        meta: String,
    },
    /// A sign box (`pdfcraft:sign-box-add`): a FreeText box of [`SIGN_BOX_SIZE`] carrying `role` (and the
    /// `signer` it is assigned to, if given), put at once in the middle of the page being read and left selected.
    AddSignBox {
        id: String,
        role: String,
        signer: Option<String>,
        label: String,
        /// Width and height together in points as shown, or `None` for [`SIGN_BOX_SIZE`].
        size: Option<(f64, f64)>,
        /// 0-based page, or `None` for the page being read.
        page: Option<usize>,
        /// Top-left corner in points on the page as shown (like `Place`), or `None` for the middle.
        at: Option<(f64, f64)>,
    },
    /// A stamp put at given coordinates at once (`pdfcraft:stamp-place`), with no click. `x`, `y`
    /// are the stamp's top-left corner in PDF points on page `page` (0-based) as shown; `size` is
    /// width and height together, or `None` for the PNG's natural size.
    Place {
        id: String,
        page: usize,
        x: f64,
        y: f64,
        size: Option<(f64, f64)>,
        name: String,
        bytes: Vec<u8>,
        meta: String,
    },
    /// The same stamp on many pages at once (`pdfcraft:stamps-place`), one undoable edit.
    PlaceMany(StampBatch),
    /// Sign in a sign box (`pdfcraft:sign-in-box`): like `Place`, but the sign box named `annot_id`
    /// (its `/NM`) is removed in the same edit and the stamp is sealed, so it can't be changed.
    SignIn {
        id: String,
        annot_id: String,
        page: usize,
        x: f64,
        y: f64,
        size: Option<(f64, f64)>,
        name: String,
        bytes: Vec<u8>,
        meta: String,
    },
    /// The screen watermark (`pdfcraft:watermark`): `None` or blank takes it away.
    Watermark {
        text: Option<String>,
        /// How it looks; `None` is the default look.
        style: Option<crate::watermark::WatermarkStyle>,
    },
    /// Show or hide the comments on the screen (`pdfcraft:annots-visible`), for every document, also those opened
    /// later. The document and what is synced to the server stay as they are.
    AnnotsVisible {
        visible: bool,
        keep_signatures: bool,
    },
    /// The key/value pairs (`customData` of `pdfcraft:annotation-defaults`) put on the comments and answers the user
    /// makes from now on, for every document; empty stops. Pairs the engine refuses clear the setting (never a stale one).
    AnnotationDefaults {
        custom_data: Vec<(String, String)>,
    },
    /// The buttons of `pdfcraft:annotation-popup-actions` for every document; empty (also a list the page can't use) takes them away.
    AnnotationPopupActions {
        actions: Vec<crate::host_popup::PopupAction>,
    },
    Cancel {
        id: String,
    },
}

/// A `pdfcraft:stamps-place` request: one picture put on `pages` with the same corner and size.
#[derive(Clone, Debug, PartialEq)]
pub struct StampBatch {
    pub id: String,
    /// 0-based pages, or `None` for every page of the document.
    pub pages: Option<Vec<usize>>,
    /// Top-left corner in PDF points on each page as shown, as in `Place`.
    pub x: f64,
    pub y: f64,
    /// Width and height together, or `None` for the PNG's natural size.
    pub size: Option<(f64, f64)>,
    /// Move the stamp (and shrink it, ratio kept, when it is larger than the page) to lie inside
    /// each page instead of refusing a page it doesn't start on.
    pub fit: bool,
    pub name: String,
    pub bytes: Vec<u8>,
    pub meta: String,
}

/// Width and height of a sign box on the page, in PDF points.
pub const SIGN_BOX_SIZE: (f64, f64) = (180.0, 60.0);

/// Where a stamp or sign box landed: its 0-based page and `[x, y, width, height]` in PDF points
/// on the page as shown (top-left origin, the page's `/Rotate` applied), the space `Place` takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StampPlacement {
    pub page: usize,
    pub rect: [f64; 4],
}

/// What the host is told.
#[derive(Clone, Debug, PartialEq)]
pub enum StampEvent {
    Armed {
        id: String,
    },
    Placed {
        id: String,
        at: StampPlacement,
    },
    /// Every stamp of a `PlaceMany`, in page order.
    PlacedMany {
        id: String,
        stamps: Vec<StampPlacement>,
    },
    Cancelled {
        id: String,
    },
    Failed {
        id: String,
        error: String,
    },
}

/// Requests from the host, drained every frame.
pub type StampInbox = Arc<std::sync::Mutex<Vec<StampCommand>>>;

/// Tells the embedding page how a stamp request went (web).
pub type HostStampFn = Box<dyn Fn(&StampEvent)>;

/// A validated request, waiting for the click that places it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ArmedStamp {
    pub id: String,
    pub name: String,
    pub png: Arc<Vec<u8>>,
    /// Size on the page, in PDF points.
    pub width: f64,
    pub height: f64,
    pub meta: String,
    /// The document that was showing when it was armed; another one cancels it.
    pub doc: Option<pdfcraft_engine::DocId>,
}

/// Check a sign box request: bounded text, nothing else to read.
pub(crate) fn validate_sign_box(id: &str, role: &str, signer: Option<&str>, label: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_BYTES {
        return Err("the request id is missing or too long".into());
    }
    if role.trim().is_empty() || role.len() > MAX_ID_BYTES || label.trim().is_empty() || label.len() > MAX_META_BYTES {
        return Err("the sign box needs a role and a label of reasonable length".into());
    }
    // The signer is kept and compared as given: 1 to 200 characters (UTF-16 units, as the page
    // counts), no space at either end, none of the characters a role may not have.
    if let Some(s) = signer
        && (s.is_empty() || s.encode_utf16().count() > MAX_ID_BYTES || s != s.trim() || s.chars().any(is_bad_signer_char))
    {
        return Err("the signer must be 1 to 200 characters, without spaces at either end or control, bidi or zero-width characters".into());
    }
    Ok(())
}

/// The control, bidi and zero-width characters the bridge refuses in a role or signer (its `ROLE_BAD_CHARS`).
fn is_bad_signer_char(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The sign box's rectangle in user space: [`SIGN_BOX_SIZE`] in the middle of the page as shown
/// (upright whatever the page's `/Rotate`), kept inside it when the page is smaller.
pub(crate) fn sign_box_rect(page: &pdfcraft_render::PageInfo) -> [f64; 4] {
    let (w, h) = SIGN_BOX_SIZE;
    let (x, y) = (((f64::from(page.width) - w) / 2.0).max(0.0), ((f64::from(page.height) - h) / 2.0).max(0.0));
    view_rect_to_user(page, x, y, w, h)
}

/// Smallest side of a sign box the host may ask for, in points.
pub const SIGN_BOX_MIN_SIDE: f64 = 10.0;

/// The sign box's rectangle when the host gave a size and/or a place. Without either this is
/// [`sign_box_rect`]. A given size or place must fit on the page as shown: a refusal says why.
pub(crate) fn sign_box_rect_for(page: &pdfcraft_render::PageInfo, size: Option<(f64, f64)>, at: Option<(f64, f64)>) -> Result<[f64; 4], String> {
    if size.is_none() && at.is_none() {
        return Ok(sign_box_rect(page));
    }
    let (w, h) = size.unwrap_or(SIGN_BOX_SIZE);
    let (pw, ph) = (f64::from(page.width), f64::from(page.height));
    if !(w.is_finite() && h.is_finite() && w >= SIGN_BOX_MIN_SIDE && h >= SIGN_BOX_MIN_SIDE) {
        return Err(format!("the sign box width and height must be numbers of at least {SIGN_BOX_MIN_SIDE} pt"));
    }
    if w > pw || h > ph {
        return Err("the sign box is larger than the page".into());
    }
    let (x, y) = match at {
        Some((x, y)) => {
            if !(x.is_finite() && y.is_finite()) {
                return Err("x and y must be finite numbers".into());
            }
            (x, y)
        }
        None => ((pw - w) / 2.0, (ph - h) / 2.0),
    };
    // A small tolerance keeps a box flush with the edge from failing on float rounding.
    if x < 0.0 || y < 0.0 || x + w > pw + 0.01 || y + h > ph + 0.01 {
        return Err("the sign box must lie inside the page".into());
    }
    Ok(view_rect_to_user(page, x, y, w, h))
}

/// A rectangle given by its top-left corner and size on the page as shown (upright whatever the
/// page's `/Rotate`) as `[x0, y0, x1, y1]` in user space.
pub(crate) fn view_rect_to_user(page: &pdfcraft_render::PageInfo, x: f64, y: f64, w: f64, h: f64) -> [f64; 4] {
    let corners = [(x, y), (x + w, y + h)].map(|(x, y)| page.view_to_user(x as f32, y as f32));
    [corners[0][0].min(corners[1][0]), corners[0][1].min(corners[1][1]), corners[0][0].max(corners[1][0]), corners[0][1].max(corners[1][1])]
        .map(f64::from)
}

/// A stamp's natural size: one PNG pixel is one point, the longer side kept to 200 pt (never enlarged).
pub(crate) fn natural_size(px_w: u32, px_h: u32) -> (f64, f64) {
    let (w, h) = (f64::from(px_w), f64::from(px_h));
    let scale = (NATURAL_MAX_PT / w.max(h)).min(1.0);
    (w * scale, h * scale)
}

/// A rectangle in user space as `[x, y, width, height]` on the page as shown (the inverse of [`view_rect_to_user`]).
pub(crate) fn user_rect_to_view(page: &pdfcraft_render::PageInfo, rect: [f32; 4]) -> [f64; 4] {
    let [a, b] = [(rect[0], rect[1]), (rect[2], rect[3])].map(|(x, y)| page.user_to_view(x, y).map(f64::from));
    let (x0, y0) = (a[0].min(b[0]), a[1].min(b[1]));
    [x0, y0, a[0].max(b[0]) - x0, a[1].max(b[1]) - y0]
}

/// Where one stamp of a batch goes on `page`: as asked (its corner must lie on the page, as for
/// `Place`), or with `fit` shrunk to the page if larger (ratio kept) and moved to lie inside it.
pub(crate) fn batch_place(page: &pdfcraft_render::PageInfo, x: f64, y: f64, (w, h): (f64, f64), fit: bool) -> Result<[f64; 4], String> {
    if !fit {
        validate_place(page, x, y, Some((w, h)))?;
        return Ok([x, y, w, h]);
    }
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err("x, y, width and height must be finite numbers".into());
    }
    let (pw, ph) = (f64::from(page.width), f64::from(page.height));
    let k = (pw / w).min(ph / h).min(1.0);
    let (w, h) = (w * k, h * k);
    // Not `clamp`: rounding may leave the far bound a hair below zero.
    Ok([x.min(pw - w).max(0.0), y.min(ph - h).max(0.0), w, h])
}

/// Check where a `pdfcraft:stamp-place` puts the stamp: finite numbers, the top-left corner on the page.
pub(crate) fn validate_place(page: &pdfcraft_render::PageInfo, x: f64, y: f64, size: Option<(f64, f64)>) -> Result<(), String> {
    let (w, h) = size.unwrap_or((1.0, 1.0));
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return Err("x, y, width and height must be finite numbers".into());
    }
    if x < 0.0 || y < 0.0 || x >= f64::from(page.width) || y >= f64::from(page.height) {
        return Err("the stamp must start inside the page".into());
    }
    Ok(())
}

/// Check a request before arming it: a readable PNG, a sane size, bounded text.
pub(crate) fn validate(id: &str, name: &str, bytes: Vec<u8>, width: f64, height: f64, meta: &str) -> Result<ArmedStamp, String> {
    if id.is_empty() || id.len() > MAX_ID_BYTES {
        return Err("the request id is missing or too long".into());
    }
    if bytes.len() > MAX_STAMP_BYTES {
        return Err(format!("the stamp is too large (at most {} MB)", MAX_STAMP_BYTES >> 20));
    }
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 && width <= MAX_SIDE_PT && height <= MAX_SIDE_PT) {
        return Err(format!("the stamp size must be between 0 and {MAX_SIDE_PT} pt"));
    }
    if meta.len() > MAX_META_BYTES {
        return Err("the stamp metadata is too large".into());
    }
    // Reads the header only; the engine decodes the picture when it is placed.
    let reader = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info().map_err(|e| format!("not a readable PNG: {e}"))?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w > MAX_SIDE_PX || h > MAX_SIDE_PX || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("the PNG is too large ({w} x {h} px)"));
    }
    let name = if name.trim().is_empty() { "Stamp".to_string() } else { name.trim().chars().take(200).collect() };
    Ok(ArmedStamp { id: id.into(), name, png: Arc::new(bytes), width, height, meta: meta.into(), doc: None })
}

impl PdfCraftApp {
    fn emit_stamp(&self, event: StampEvent) {
        if let Some(report) = &self.host_stamp {
            report(&event);
        }
    }

    /// Drop the armed stamp (if any), leave its tool and tell the host.
    pub(crate) fn disarm_stamp(&mut self) {
        if let Some(armed) = self.armed_stamp.take() {
            if self.quick_tool == QuickTool::HostStamp {
                self.quick_tool = QuickTool::Select;
            }
            self.emit_stamp(StampEvent::Cancelled { id: armed.id });
        }
    }

    /// Put a sign box in the middle of the page being read and select it (the same edit as any
    /// comment, so undo and saving are the usual). Returns the page, or why it was refused.
#[allow(clippy::too_many_arguments)]
    fn place_sign_box(
        &mut self,
        id: &str,
        role: String,
        signer: Option<String>,
        label: String,
        size: Option<(f64, f64)>,
        page: Option<usize>,
        at: Option<(f64, f64)>,
    ) -> Result<StampPlacement, String> {
        validate_sign_box(id, &role, signer.as_deref(), &label)?;
        let (index, doc) = self.active_ids().ok_or("no document is open")?;
        let state = self.session.get(doc).ok_or("no document is open")?;
        if !state.allows_annotation() {
            return Err("the document doesn't allow comments".into());
        }
        let page = match page {
            Some(p) if p >= state.info.pages.len() => return Err("the page is out of range".into()),
            Some(p) => p,
            None => self.views[index].current.min(state.info.pages.len().saturating_sub(1)),
        };
        let rect = sign_box_rect_for(state.info.pages.get(page).ok_or("the document has no pages")?, size, at)?;
        let author = self.comment_prefs.author.clone();
        let placed =
            self.apply_placing_one(pdfcraft_engine::Edit::AddSignBox { page, rect, role, signer, label, author }, "the sign box could not be placed")?;
        self.quick_tool = QuickTool::Select;
        // The new box is selected by this program, not by the user: the page is told so.
        self.api_selected = self.views[index].comments.selected.and_then(|(p, i)| self.annot_name(doc, p, i));
        Ok(placed)
    }

    /// [`Self::apply_placing`] for an edit that adds one stamp or sign box. Accepted is placed: should
    /// the new annotation not be found, the rectangle asked for is reported rather than a failure.
    pub(crate) fn apply_placing_one(&mut self, edit: pdfcraft_engine::Edit, failed: &str) -> Result<StampPlacement, String> {
        use pdfcraft_engine::Edit;
        let asked = match &edit {
            Edit::AddCustomStamp { page, rect, .. } | Edit::AddSignBox { page, rect, .. } | Edit::SignInBox { page, rect, .. } => Some((*page, *rect)),
            _ => None,
        };
        let placed = self.apply_placing(edit, failed)?;
        placed
            .into_iter()
            .next()
            .or_else(|| {
                let (page, rect) = asked?;
                let info = self.active_ids().and_then(|(_, d)| self.session.get(d))?.info.pages.get(page)?;
                Some(StampPlacement { page, rect: user_rect_to_view(info, rect.map(|v| v as f32)) })
            })
            .ok_or_else(|| "the placed annotation was not found".to_string())
    }

    /// Apply an edit that adds stamps or sign boxes and read where they landed, in page order, from
    /// the document itself (natural sizes, turned pages and rounding included). `failed` is the
    /// reason when the edit is refused without a message of its own.
    pub(crate) fn apply_placing(&mut self, edit: pdfcraft_engine::Edit, failed: &str) -> Result<Vec<StampPlacement>, String> {
        let names = |app: &Self| -> std::collections::HashSet<String> {
            let doc = app.active_ids().and_then(|(_, d)| app.session.get(d));
            doc.map(|d| d.info.annotations.iter().filter_map(|a| a.name.clone()).collect()).unwrap_or_default()
        };
        let before = names(self);
        if !self.apply_edit(edit) {
            return Err(self.refusal_for_host.take().or_else(|| self.toast.as_ref().map(|(m, _)| m.clone())).unwrap_or_else(|| failed.to_string()));
        }
        let Some(doc) = self.active_ids().and_then(|(_, d)| self.session.get(d)) else { return Ok(Vec::new()) };
        let mut placed: Vec<StampPlacement> = doc
            .info
            .annotations
            .iter()
            .filter(|a| !a.is_reply() && a.subtype != "Popup" && a.name.as_ref().is_some_and(|n| !before.contains(n)))
            .filter_map(|a| Some(StampPlacement { page: a.page, rect: user_rect_to_view(doc.info.pages.get(a.page)?, a.rect) }))
            .collect();
        placed.sort_by_key(|p| p.page);
        Ok(placed)
    }

    /// Stamp a PNG at the given place at once (the same edit as a click, so undo and saving are
    /// the usual). Returns the page, or why it was refused.
    #[allow(clippy::too_many_arguments)]
    fn place_stamp(
        &mut self,
        id: &str,
        page: usize,
        x: f64,
        y: f64,
        size: Option<(f64, f64)>,
        name: &str,
        bytes: Vec<u8>,
        meta: &str,
        sign_box: Option<&str>,
    ) -> Result<StampPlacement, String> {
        let (_, doc) = self.active_ids().ok_or("no document is open")?;
        let state = self.session.get(doc).ok_or("no document is open")?;
        if !state.allows_annotation() {
            return Err("the document doesn't allow comments".into());
        }
        let info = state.info.pages.get(page).ok_or("the page is out of range")?;
        // The sign box to sign in: it must exist, be a sign box and lie on the page given.
        let box_index = match sign_box {
            None => None,
            Some(annot_id) => {
                let (box_page, index) = state.annot_position(annot_id).ok_or("there is no annotation with that annotId")?;
                if state.sign_box_at(box_page, index).is_none() {
                    return Err("the annotation is not a sign box".into());
                }
                if box_page != page {
                    return Err("the sign box is on another page".into());
                }
                Some(index)
            }
        };
        // Cheap checks first: the size and the place are known before the PNG is read.
        validate_place(info, x, y, size)?;
        let (w, h) = match size {
            Some(size) => size,
            None => {
                let reader = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info().map_err(|e| format!("not a readable PNG: {e}"))?;
                natural_size(reader.info().width, reader.info().height)
            }
        };
        let armed = validate(id, name, bytes, w, h, meta)?;
        let rect = view_rect_to_user(info, x, y, w, h);
        let author = self.comment_prefs.author.clone();
        let file = pdfcraft_engine::MarkFile { name: "stamp.png".into(), bytes: armed.png, page: 0 };
        let edit = match box_index {
            Some(index) => pdfcraft_engine::Edit::SignInBox { page, index, rect, name: armed.name, file, author, meta: armed.meta },
            None => pdfcraft_engine::Edit::AddCustomStamp { page, rect, name: armed.name, file, author, extra: Some(("PpmStamp".into(), armed.meta)) },
        };
        self.apply_placing_one(edit, "the stamp could not be placed")
    }

    /// Stamp one PNG on many pages at once (`pdfcraft:stamps-place`): the checks of `Place` for
    /// each page, then one edit, so one undo takes every stamp away and a page that fails stamps none.
    fn place_stamps(&mut self, batch: StampBatch) -> Result<Vec<StampPlacement>, String> {
        let StampBatch { id, pages, x, y, size, fit, name, bytes, meta } = batch;
        let (_, doc) = self.active_ids().ok_or("no document is open")?;
        let state = self.session.get(doc).ok_or("no document is open")?;
        if !state.allows_annotation() {
            return Err("the document doesn't allow comments".into());
        }
        let count = state.info.pages.len();
        let mut pages = match pages {
            None if count > MAX_BATCH_PAGES => return Err(format!("the document has more than {MAX_BATCH_PAGES} pages")),
            None => (0..count).collect(),
            Some(p) if p.is_empty() => return Err("pages must not be empty".into()),
            Some(p) if p.len() > MAX_BATCH_PAGES => return Err(format!("at most {MAX_BATCH_PAGES} pages at once")),
            Some(p) => p,
        };
        // Pages are named from 1 in reasons, as the host gives them.
        if let Some(p) = pages.iter().find(|&&p| p >= count) {
            return Err(format!("page {} is out of range", p + 1));
        }
        pages.sort_unstable();
        if pages.windows(2).any(|w| w[0] == w[1]) {
            return Err("a page is given twice".into());
        }
        let (w, h) = match size {
            Some(size) => size,
            None => {
                let reader = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info().map_err(|e| format!("not a readable PNG: {e}"))?;
                natural_size(reader.info().width, reader.info().height)
            }
        };
        let armed = validate(&id, &name, bytes, w, h, &meta)?;
        if pages.len().saturating_mul(armed.png.len() + armed.meta.len()) > MAX_BATCH_BYTES {
            return Err(format!("the stamps are too large together (pages x (picture + meta) at most {} MB)", MAX_BATCH_BYTES >> 20));
        }
        let author = self.comment_prefs.author.clone();
        let mut edits = Vec::with_capacity(pages.len());
        for page in pages {
            let info = &state.info.pages[page];
            let [x, y, w, h] = batch_place(info, x, y, (w, h), fit).map_err(|e| format!("page {}: {e}", page + 1))?;
            // Every stamp holds the same bytes (`Arc`): the engine embeds the picture once for all.
            let file = pdfcraft_engine::MarkFile { name: "stamp.png".into(), bytes: armed.png.clone(), page: 0 };
            let extra = Some(("PpmStamp".to_string(), armed.meta.clone()));
            edits.push(pdfcraft_engine::Edit::AddCustomStamp {
                page,
                rect: view_rect_to_user(info, x, y, w, h),
                name: armed.name.clone(),
                file,
                author: author.clone(),
                extra,
            });
        }
        self.apply_placing(pdfcraft_engine::Edit::Batch { label: "Add stamp".into(), edits }, "the stamps could not be placed")
    }

    /// Give every open document the watermark the host set (or none), redrawing those that differ.
    /// A document opened after the message gets it here, in the frame it appears.
    fn sync_watermark(&mut self) {
        let key = self.screen_watermark_outline.as_ref().map(|w| w.key.as_str());
        for index in 0..self.views.len() {
            let id = self.views[index].id;
            if self.session.watermark_key(id) != key && self.session.set_watermark(id, self.screen_watermark_outline.clone()) {
                self.views[index].invalidate_content();
            }
        }
        // The compare overlay is no tab but is drawn like one.
        if let Some(view) = self.compare.as_mut().and_then(|c| c.overlay_view.as_mut())
            && self.session.watermark_key(view.id) != key
            && self.session.set_watermark(view.id, self.screen_watermark_outline.clone())
        {
            view.invalidate_content();
        }
    }

    /// Bring every document to what the host last set for the comments (once per setting and document, so a
    /// document opened later gets it too and the menu's own "hide all comments" works afterwards).
    fn sync_comments_visibility(&mut self) {
        let Some((hide, keep, count)) = self.comments_host else { return };
        for index in 0..self.views.len() {
            let id = self.views[index].id;
            if self.comments_applied.get(&id) == Some(&count) {
                continue;
            }
            self.comments_applied.insert(id, count);
            if self.session.set_comments_visibility(id, hide, keep) {
                self.views[index].invalidate_content();
            }
        }
        let open: std::collections::HashSet<_> = self.views.iter().map(|v| v.id).collect();
        self.comments_applied.retain(|id, _| open.contains(id));
    }

    /// Once a frame: take the host's requests, report placements, and notice when the user left.
    pub(crate) fn host_stamp_tick(&mut self, ctx: &egui::Context) {
        // First, how a click ended: a command that arrived since must not be taken for it.
        let outcome = self.views.iter_mut().find_map(|v| v.host_stamp_outcome.take());
        if let Some(outcome) = outcome
            && let Some(armed) = self.armed_stamp.take()
        {
            match outcome {
                Ok(at) => self.emit_stamp(StampEvent::Placed { id: armed.id, at }),
                Err(error) => self.emit_stamp(StampEvent::Failed { id: armed.id, error }),
            }
        }
        let commands: Vec<StampCommand> = self.stamp_inbox.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        // A placement the host withdrew before it was taken (the bridge cancels one that timed out,
        // as when the tab was hidden and no frame ran) is dropped, so a retry doesn't stamp twice.
        // Only a cancel that came after it counts: a request sent again after the cancel stays.
        let cancels: std::collections::HashMap<String, usize> =
            commands.iter().enumerate().filter_map(|(at, c)| if let StampCommand::Cancel { id } = c { Some((id.clone(), at)) } else { None }).collect();
        let withdrawn = |at: usize, id: &str| cancels.get(id).is_some_and(|&c| c > at);
        for (at, command) in commands.into_iter().enumerate() {
            match command {
                StampCommand::Place { id, .. } | StampCommand::SignIn { id, .. } if withdrawn(at, &id) => {
                    self.emit_stamp(StampEvent::Failed { id, error: "the request was cancelled".into() });
                }
                StampCommand::Add { id, name, bytes, width, height, meta } => {
                    // A new request replaces the one still waiting.
                    self.disarm_stamp();
                    let doc = self.active_ids().map(|(_, d)| d);
                    let allowed = doc.and_then(|d| self.session.get(d)).map(|d| d.allows_annotation());
                    let armed = match (doc, allowed, validate(&id, &name, bytes, width, height, &meta)) {
                        (None, _, _) => Err("no document is open".to_string()),
                        (_, Some(false), _) => Err("the document doesn't allow comments".to_string()),
                        (_, _, Err(e)) => Err(e),
                        (doc, _, Ok(a)) => Ok(ArmedStamp { doc, ..a }),
                    };
                    match armed {
                        Ok(a) => {
                            self.armed_stamp = Some(a);
                            self.quick_tool = QuickTool::HostStamp;
                            self.emit_stamp(StampEvent::Armed { id });
                        }
                        Err(error) => self.emit_stamp(StampEvent::Failed { id, error }),
                    }
                }
                StampCommand::AddSignBox { id, role, signer, label, size, page, at } => {
                    self.disarm_stamp();
                    match self.place_sign_box(&id, role, signer, label, size, page, at) {
                        Ok(at) => self.emit_stamp(StampEvent::Placed { id, at }),
                        Err(error) => self.emit_stamp(StampEvent::Failed { id, error }),
                    }
                }
                StampCommand::Place { id, page, x, y, size, name, bytes, meta } => {
                    self.disarm_stamp();
                    match self.place_stamp(&id, page, x, y, size, &name, bytes, &meta, None) {
                        Ok(at) => self.emit_stamp(StampEvent::Placed { id, at }),
                        Err(error) => self.emit_stamp(StampEvent::Failed { id, error }),
                    }
                }
                StampCommand::PlaceMany(batch) if withdrawn(at, &batch.id) => {
                    self.emit_stamp(StampEvent::Failed { id: batch.id, error: "the request was cancelled".into() });
                }
                StampCommand::PlaceMany(batch) => {
                    self.disarm_stamp();
                    let id = batch.id.clone();
                    match self.place_stamps(batch) {
                        Ok(stamps) => self.emit_stamp(StampEvent::PlacedMany { id, stamps }),
                        Err(error) => self.emit_stamp(StampEvent::Failed { id, error }),
                    }
                }
                StampCommand::SignIn { id, annot_id, page, x, y, size, name, bytes, meta } => {
                    self.disarm_stamp();
                    match self.place_stamp(&id, page, x, y, size, &name, bytes, &meta, Some(&annot_id)) {
                        Ok(at) => self.emit_stamp(StampEvent::Placed { id, at }),
                        Err(error) => self.emit_stamp(StampEvent::Failed { id, error }),
                    }
                }
                StampCommand::Watermark { text, style } => {
                    self.screen_watermark = crate::watermark::clean(text.as_deref());
                    let style = style.unwrap_or_default();
                    self.screen_watermark_outline = self.screen_watermark.as_deref().and_then(|t| crate::watermark::build(t, &style));
                }
                StampCommand::AnnotsVisible { visible, keep_signatures } => {
                    let count = self.comments_host.map_or(0, |(_, _, n)| n) + 1;
                    self.comments_host = Some((!visible, keep_signatures, count));
                }
                StampCommand::AnnotationDefaults { custom_data } => {
                    if let Err(error) = self.session.set_annotation_custom_data(custom_data) {
                        let _ = self.session.set_annotation_custom_data(Vec::new());
                        self.notify_error(error);
                    }
                }
                StampCommand::AnnotationPopupActions { actions } => {
                    self.popup_actions = Arc::new(actions);
                }
                StampCommand::Cancel { id } => {
                    if self.armed_stamp.as_ref().is_some_and(|a| a.id == id) {
                        self.disarm_stamp();
                    }
                }
            }
        }
        self.sync_watermark();
        self.sync_comments_visibility();
        // Every view draws the host's buttons from the same list, so a new list shows in an open bar at once.
        for view in &mut self.views {
            if !Arc::ptr_eq(&view.host_popup, &self.popup_actions) {
                view.host_popup = self.popup_actions.clone();
            }
        }
        let Some(armed) = self.armed_stamp.as_ref() else { return };
        // The click's edit may not have been applied yet: its outcome decides, not the tool.
        let placing = self.views.iter().any(|v| matches!(v.pending_edit, Some(pdfcraft_engine::Edit::AddCustomStamp { extra: Some(_), .. })));
        if placing {
            return;
        }
        if self.dialog.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.quick_tool = QuickTool::Select;
        }
        // Escape, another tool, another tab or another document all end it.
        let doc = self.active_ids().map(|(_, d)| d);
        if self.quick_tool != QuickTool::HostStamp || doc != armed.doc {
            self.disarm_stamp();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255u8; 16]).unwrap();
        drop(w);
        out
    }

    #[test]
    fn a_good_request_is_armed_with_its_point_size() {
        let a = validate("r1", " Approved ", png_bytes(), 120.0, 40.5, "{\"sig\":\"x\"}").unwrap();
        assert_eq!((a.id.as_str(), a.name.as_str(), a.width, a.height, a.meta.as_str()), ("r1", "Approved", 120.0, 40.5, "{\"sig\":\"x\"}"));
    }

    #[test]
    fn bad_sign_box_requests_are_refused() {
        assert!(validate_sign_box("s1", "reviewer", None, "reviewer 서명란").is_ok());
        assert!(validate_sign_box("", "reviewer", None, "x").is_err(), "empty id");
        assert!(validate_sign_box("s", " ", None, "x").is_err(), "empty role");
        assert!(validate_sign_box("s", "r", None, "").is_err(), "empty label");
        assert!(validate_sign_box("s", "r", None, &"x".repeat(MAX_META_BYTES + 1)).is_err(), "huge label");
        assert!(validate_sign_box("s", "r", Some("u-kim"), "x").is_ok());
        assert!(validate_sign_box("s", "r", Some(" "), "x").is_err(), "blank signer");
        assert!(validate_sign_box("s", "r", Some(""), "x").is_err(), "empty signer");
        assert!(validate_sign_box("s", "r", Some("kim "), "x").is_err(), "space at the end");
        assert!(validate_sign_box("s", "r", Some(" kim"), "x").is_err(), "space at the start");
        assert!(validate_sign_box("s", "r", Some("\u{202e}kim"), "x").is_err(), "bidi");
        assert!(validate_sign_box("s", "r", Some("kim\u{200b}"), "x").is_err(), "zero width");
        assert!(validate_sign_box("s", "r", Some("ki\tm"), "x").is_err(), "control");
        assert!(validate_sign_box("s", "r", Some("김 철수"), "x").is_ok(), "inner space is fine");
        assert!(validate_sign_box("s", "r", Some(&"x".repeat(MAX_ID_BYTES + 1)), "x").is_err(), "long signer");
    }

    fn page(width: f32, height: f32, rotation: u16, crop: [f32; 4]) -> pdfcraft_render::PageInfo {
        pdfcraft_render::PageInfo { width, height, label: "1".into(), crop, rotation }
    }

    #[test]
    fn fit_moves_a_stamp_inside_the_page_and_shrinks_one_too_large() {
        let p = page(200.0, 300.0, 0, [0.0, 0.0, 200.0, 300.0]);
        assert_eq!(batch_place(&p, 190.0, 290.0, (50.0, 30.0), true), Ok([150.0, 270.0, 50.0, 30.0]), "pulled back in");
        assert_eq!(batch_place(&p, -5.0, -1.0, (50.0, 30.0), true), Ok([0.0, 0.0, 50.0, 30.0]));
        assert_eq!(batch_place(&p, 10.0, 10.0, (400.0, 100.0), true), Ok([0.0, 10.0, 200.0, 50.0]), "shrunk, ratio kept");
        assert_eq!(batch_place(&p, 10.0, 20.0, (50.0, 30.0), true), Ok([10.0, 20.0, 50.0, 30.0]), "inside already: as asked");
        // Without fit, a corner off the page is refused and a stamp past the far edge is left as asked (like `Place`).
        assert!(batch_place(&p, 200.0, 0.0, (50.0, 30.0), false).is_err());
        assert_eq!(batch_place(&p, 190.0, 290.0, (50.0, 30.0), false), Ok([190.0, 290.0, 50.0, 30.0]));
        assert!(batch_place(&p, f64::INFINITY, 0.0, (50.0, 30.0), true).is_err());
        // A turned page: the bounds are the page as shown.
        let turned = page(200.0, 300.0, 90, [0.0, 0.0, 200.0, 300.0]);
        let [x, y, w, h] = batch_place(&turned, 290.0, 190.0, (50.0, 30.0), true).unwrap();
        assert!(
            x + w <= f64::from(turned.width) + 1e-9 && y + h <= f64::from(turned.height) + 1e-9,
            "{x} {y} {w} {h} in {}x{}",
            turned.width,
            turned.height
        );
    }

    #[test]
    fn a_user_rect_reads_back_as_shown() {
        for rotation in [0, 90, 180, 270] {
            let p = page(200.0, 300.0, rotation, [0.0, 0.0, 200.0, 300.0]);
            let back = user_rect_to_view(&p, view_rect_to_user(&p, 10.0, 20.0, 50.0, 30.0).map(|v| v as f32));
            assert!(back.iter().zip([10.0, 20.0, 50.0, 30.0]).all(|(g, w)| (g - w).abs() < 0.01), "{rotation}: {back:?}");
        }
    }

    #[test]
    fn the_sign_box_sits_in_the_middle_of_the_page_as_shown() {
        // 200 x 300 pt: 180 x 60 in the middle, like /viewer's placeSignField.
        assert_eq!(sign_box_rect(&page(200.0, 300.0, 0, [0.0, 0.0, 200.0, 300.0])), [10.0, 120.0, 190.0, 180.0]);
        // Shown turned 90 degrees (300 x 200): upright as shown, so 60 wide and 180 tall in the file.
        assert_eq!(sign_box_rect(&page(300.0, 200.0, 90, [0.0, 0.0, 200.0, 300.0])), [70.0, 60.0, 130.0, 240.0]);
        // A page narrower than the box: the box starts at the page's edge.
        assert_eq!(sign_box_rect(&page(100.0, 100.0, 0, [0.0, 0.0, 100.0, 100.0])), [0.0, 20.0, 180.0, 80.0]);
    }

    #[test]
    fn a_sign_box_size_and_place_are_in_points_as_shown() {
        let upright = page(200.0, 300.0, 0, [0.0, 0.0, 200.0, 300.0]);
        // Size alone: still centred.
        assert_eq!(sign_box_rect_for(&upright, Some((100.0, 40.0)), None), Ok([50.0, 130.0, 150.0, 170.0]));
        // Place alone keeps 180 x 60; (x, y) is the top-left corner, y down.
        assert_eq!(sign_box_rect_for(&upright, None, Some((5.0, 10.0))), Ok([5.0, 230.0, 185.0, 290.0]));
        // Neither: the old behaviour, also on a page narrower than the box.
        assert_eq!(sign_box_rect_for(&page(100.0, 100.0, 0, [0.0, 0.0, 100.0, 100.0]), None, None), Ok([0.0, 20.0, 180.0, 80.0]));
        // Shown turned 90 degrees (300 x 200): the corner is read on the page as shown.
        let turned = page(300.0, 200.0, 90, [0.0, 0.0, 200.0, 300.0]);
        let r = sign_box_rect_for(&turned, Some((60.0, 20.0)), Some((0.0, 0.0))).unwrap();
        assert_eq!(r, view_rect_to_user(&turned, 0.0, 0.0, 60.0, 20.0));
        // Refused: too small, not finite, larger than the page, outside the page.
        for (size, at) in [
            (Some((9.0, 40.0)), None),
            (Some((f64::NAN, 40.0)), None),
            (Some((250.0, 40.0)), None),
            (Some((100.0, 40.0)), Some((150.0, 10.0))),
            (None, Some((-1.0, 10.0))),
            (None, Some((f64::INFINITY, 10.0))),
        ] {
            assert!(sign_box_rect_for(&upright, size, at).is_err(), "{size:?} {at:?}");
        }
        // Flush with the far edge is fine.
        assert!(sign_box_rect_for(&upright, Some((100.0, 40.0)), Some((100.0, 260.0))).is_ok());
    }

    /// Page transforms run in f32, so rectangles match to a hundredth of a point.
    pub(super) fn assert_rect(got: [f64; 4], want: [f64; 4]) {
        assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01), "{got:?} != {want:?}");
    }

    #[test]
    fn a_placed_stamp_rect_is_its_top_left_corner_and_size_as_shown() {
        let p0 = page(200.0, 300.0, 0, [0.0, 0.0, 200.0, 300.0]);
        // Top-left (10, 20), 50 x 30 as shown: user space has y up from the bottom.
        assert_rect(view_rect_to_user(&p0, 10.0, 20.0, 50.0, 30.0), [10.0, 250.0, 60.0, 280.0]);
        // Shown turned 90 degrees (300 x 200): the same box is 30 wide and 50 tall in the file.
        let p90 = page(300.0, 200.0, 90, [0.0, 0.0, 200.0, 300.0]);
        let r = view_rect_to_user(&p90, 10.0, 20.0, 50.0, 30.0);
        assert_rect([r[2] - r[0], r[3] - r[1], 0.0, 0.0], [30.0, 50.0, 0.0, 0.0]);
        assert_rect(r, [20.0, 10.0, 50.0, 60.0]);
    }

    #[test]
    fn a_stamp_without_a_size_is_natural_and_at_most_200_pt() {
        assert_eq!(natural_size(120, 40), (120.0, 40.0), "small stays 1 px = 1 pt");
        assert_eq!(natural_size(400, 100), (200.0, 50.0), "long side cut to 200, ratio kept");
        assert_eq!(natural_size(100, 800), (25.0, 200.0));
        assert_eq!(natural_size(200, 200), (200.0, 200.0));
    }

    #[test]
    fn bad_places_are_refused() {
        let p = page(200.0, 300.0, 0, [0.0, 0.0, 200.0, 300.0]);
        assert!(validate_place(&p, 0.0, 0.0, None).is_ok());
        assert!(validate_place(&p, 199.9, 299.9, Some((50.0, 50.0))).is_ok(), "may reach past the far edge");
        assert!(validate_place(&p, -1.0, 0.0, None).is_err(), "left of the page");
        assert!(validate_place(&p, 0.0, -0.1, None).is_err(), "above the page");
        assert!(validate_place(&p, 200.0, 10.0, None).is_err(), "at the right edge");
        assert!(validate_place(&p, 10.0, 300.0, None).is_err(), "at the bottom edge");
        assert!(validate_place(&p, f64::NAN, 0.0, None).is_err());
        assert!(validate_place(&p, 0.0, f64::INFINITY, None).is_err());
        assert!(validate_place(&p, 0.0, 0.0, Some((f64::NAN, 5.0))).is_err());
        assert!(validate_place(&p, 0.0, 0.0, Some((5.0, f64::INFINITY))).is_err());
        // Turned pages are checked against the page as shown (300 wide, 200 tall).
        let turned = page(300.0, 200.0, 90, [0.0, 0.0, 200.0, 300.0]);
        assert!(validate_place(&turned, 250.0, 150.0, None).is_ok());
        assert!(validate_place(&turned, 150.0, 250.0, None).is_err());
    }

    #[test]
    fn bad_requests_are_refused() {
        let good = png_bytes();
        assert!(validate("", "n", good.clone(), 10.0, 10.0, "{}").is_err(), "empty id");
        assert!(validate("r", "n", b"not a png".to_vec(), 10.0, 10.0, "{}").is_err(), "not a PNG");
        assert!(validate("r", "n", good.clone(), 0.0, 10.0, "{}").is_err(), "zero width");
        assert!(validate("r", "n", good.clone(), f64::NAN, 10.0, "{}").is_err(), "NaN width");
        assert!(validate("r", "n", good.clone(), 10.0, MAX_SIDE_PT + 1.0, "{}").is_err(), "too tall");
        assert!(validate("r", "n", good.clone(), 10.0, 10.0, &"x".repeat(MAX_META_BYTES + 1)).is_err(), "huge meta");
        assert!(validate("r", "n", vec![0; MAX_STAMP_BYTES + 1], 10.0, 10.0, "{}").is_err(), "huge file");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod flow_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use egui_kittest::Harness;

    use super::tests::assert_rect;

    use super::*;

    fn pdf() -> Vec<u8> {
        pdf_pages(1)
    }

    fn pdf_pages(n: usize) -> Vec<u8> {
        pdf_sized(&vec![(200, 300); n])
    }

    /// A document whose pages have these sizes (width, height in points).
    fn pdf_sized(sizes: &[(u32, u32)]) -> Vec<u8> {
        let n = sizes.len();
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
        let mut objects = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" "))];
        objects.extend(sizes.iter().map(|(w, h)| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] >>")));
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    fn png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255u8; 16]).unwrap();
        drop(w);
        out
    }

    /// A placement whose rectangle is left out ([`kinds`]), or set by hand for a click's outcome.
    fn at(page: usize) -> StampPlacement {
        StampPlacement { page, rect: [0.0; 4] }
    }

    fn placed(id: &str, page: usize) -> StampEvent {
        StampEvent::Placed { id: id.into(), at: at(page) }
    }

    /// The events with each placement's rectangle left out, for tests about their order.
    fn kinds(ev: &Rc<RefCell<Vec<StampEvent>>>) -> Vec<StampEvent> {
        ev.borrow()
            .iter()
            .map(|e| match e {
                StampEvent::Placed { id, at: a } => placed(id, a.page),
                e => e.clone(),
            })
            .collect()
    }

    fn near(got: [f64; 4], want: [f64; 4]) -> bool {
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01)
    }

    fn add(id: &str, bytes: Vec<u8>) -> StampCommand {
        StampCommand::Add { id: id.into(), name: "Approved".into(), bytes, width: 90.0, height: 30.0, meta: "{}".into() }
    }

    fn app(with_doc: bool) -> (Harness<'static, PdfCraftApp>, Rc<RefCell<Vec<StampEvent>>>) {
        let events: Rc<RefCell<Vec<StampEvent>>> = Rc::default();
        let sink = events.clone();
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            if with_doc {
                app.open_bytes("a.pdf", None, pdf()).unwrap();
            }
            app.host_stamp = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
            // A host-lock build shows nothing and opens nothing until a host takes saves.
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app
        });
        harness.run_steps(3);
        (harness, events)
    }

    fn send(h: &mut Harness<'static, PdfCraftApp>, c: StampCommand) {
        h.state().stamp_inbox.lock().unwrap().push(c);
        h.run_steps(2);
    }

    #[test]
    fn arm_replace_cancel_and_place_are_reported() {
        let (mut h, ev) = app(true);
        send(&mut h, add("a", png()));
        assert_eq!(h.state().quick_tool, QuickTool::HostStamp);
        send(&mut h, add("b", png()));
        send(&mut h, StampCommand::Cancel { id: "a".into() });
        assert_eq!(h.state().quick_tool, QuickTool::HostStamp, "cancelling a replaced id changes nothing");
        // The edit was accepted: the view notes the page, and the canvas went back to selecting.
        h.state_mut().views[0].host_stamp_outcome = Some(Ok(at(0)));
        h.state_mut().quick_tool = QuickTool::Select;
        h.run_steps(2);
        assert!(h.state().armed_stamp.is_none());
        send(&mut h, add("c", png()));
        send(&mut h, StampCommand::Cancel { id: "c".into() });
        assert_eq!(h.state().quick_tool, QuickTool::Select);
        send(&mut h, add("d", png()));
        h.state_mut().quick_tool = QuickTool::Hand;
        h.run_steps(2);
        let want = vec![
            StampEvent::Armed { id: "a".into() },
            StampEvent::Cancelled { id: "a".into() },
            StampEvent::Armed { id: "b".into() },
            placed("b", 0),
            StampEvent::Armed { id: "c".into() },
            StampEvent::Cancelled { id: "c".into() },
            StampEvent::Armed { id: "d".into() },
            StampEvent::Cancelled { id: "d".into() },
        ];
        assert_eq!(*ev.borrow(), want);
    }

    #[test]
    fn bad_png_and_missing_document_fail_without_arming() {
        let (mut h, ev) = app(true);
        send(&mut h, add("x", b"nope".to_vec()));
        assert!(h.state().armed_stamp.is_none() && h.state().quick_tool != QuickTool::HostStamp);
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, .. }] if id == "x"));
        let (mut h, ev) = app(false);
        send(&mut h, add("y", png()));
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, error }] if id == "y" && error.contains("no document")));
    }

    /// A click edit for the armed stamp, as the canvas queues it.
    fn click_edit(bytes: Vec<u8>) -> pdfcraft_engine::Edit {
        pdfcraft_engine::Edit::AddCustomStamp {
            page: 0,
            rect: [10.0, 10.0, 60.0, 40.0],
            name: "Approved".into(),
            file: pdfcraft_engine::MarkFile { name: "stamp.png".into(), bytes: Arc::new(bytes), page: 0 },
            author: "Ada".into(),
            extra: Some(("PpmStamp".into(), "{}".into())),
        }
    }

    #[test]
    fn an_accepted_click_is_placed_and_a_refused_one_fails() {
        let (mut h, ev) = app(true);
        send(&mut h, add("ok", png()));
        h.state_mut().views[0].pending_edit = Some(click_edit(png()));
        h.state_mut().quick_tool = QuickTool::Select;
        h.run_steps(3);
        // The header is fine, the data is cut off: the armed check passes, the engine refuses.
        let mut broken = png();
        broken.truncate(broken.len() - 25);
        send(&mut h, add("broken", broken.clone()));
        h.state_mut().views[0].pending_edit = Some(click_edit(broken));
        h.state_mut().quick_tool = QuickTool::Select;
        h.run_steps(3);
        let events = kinds(&ev);
        assert_eq!(events[..3], [StampEvent::Armed { id: "ok".into() }, placed("ok", 0), StampEvent::Armed { id: "broken".into() }]);
        assert!(matches!(&events[3], StampEvent::Failed { id, .. } if id == "broken"), "{events:?}");
        assert_eq!(events.len(), 4, "no placed after a failure: {events:?}");
    }

    #[test]
    fn a_sign_box_request_is_placed_at_once_selected_and_reported() {
        let (mut h, ev) = app(true);
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "sb".into(),
                role: "reviewer".into(),
                signer: None,
                label: "reviewer 서명란".into(),
                size: None,
                page: None,
                at: None,
            },
        );
        // No arming and no click: placed on the page being read, which is left on the Select tool.
        assert_eq!(kinds(&ev), vec![placed("sb", 0)]);
        assert_eq!(h.state().quick_tool, QuickTool::Select);
        assert!(h.state().armed_stamp.is_none());
        let (i, doc) = h.state().active_ids().unwrap();
        let info = &h.state().session.get(doc).unwrap().info;
        let note = info.annotations.iter().find(|a| a.page == 0 && !a.is_reply()).expect("the sign box");
        assert_eq!(note.rect, [10.0, 120.0, 190.0, 180.0]);
        assert_eq!(h.state().views[i].comments.selected, Some((0, note.index)));
        // The box is in the file with its role, and undo takes it away again (the usual edit flow).
        let saved = h.state().session.save_bytes(doc).unwrap();
        assert!(saved.windows(11).any(|w| w == b"PpmSignRole"));
        assert!(h.state_mut().session.undo(doc).is_ok());
        let saved = h.state().session.save_bytes(doc).unwrap();
        assert!(!saved.windows(11).any(|w| w == b"PpmSignRole"));
    }

    #[test]
    fn the_host_hides_comments_on_the_screen_for_every_document_and_the_menu_still_works() {
        let (mut h, _) = app(true);
        let doc = h.state().active_ids().unwrap().1;
        let before = h.state().session.save_bytes(doc).unwrap();
        send(&mut h, StampCommand::AnnotsVisible { visible: false, keep_signatures: true });
        assert!(h.state().session.get(doc).unwrap().comments_hidden());
        assert!(h.state().session.keeps_signatures(doc));
        assert!(h.state().session.save_bytes(doc).unwrap() == before, "the document itself is untouched");
        // A document opened later is brought to it too.
        h.state_mut().open_bytes("b.pdf", None, pdf()).unwrap();
        h.run_steps(3);
        let second = h.state().views.iter().map(|v| v.id).find(|id| *id != doc).expect("a second document");
        assert!(h.state().session.get(second).unwrap().comments_hidden());
        // The menu's own toggle is not undone by the next frames.
        assert!(h.state_mut().session.set_hide_comments(second, false));
        h.run_steps(3);
        assert!(!h.state().session.get(second).unwrap().comments_hidden());
        assert!(h.state().session.get(doc).unwrap().comments_hidden());
        // Showing again reaches both.
        send(&mut h, StampCommand::AnnotsVisible { visible: true, keep_signatures: false });
        assert!(h.state().views.iter().all(|v| !h.state().session.get(v.id).unwrap().comments_hidden()));
        assert!(!h.state().session.keeps_signatures(doc));
    }

    /// With the comments hidden and the signatures kept, a sign box stays drawn and a click on it selects it
    /// (so `sign-box-selected` still reaches the host); without keeping it, and for a plain comment, nothing is picked.
    #[test]
    fn a_kept_sign_box_can_still_be_selected_while_comments_are_hidden() {
        let click_center = |h: &mut Harness<'static, PdfCraftApp>, keep: bool| -> Option<(usize, usize)> {
            let (i, doc) = h.state().active_ids().unwrap();
            h.state_mut().views[i].comments.selected = None;
            send(h, StampCommand::AnnotsVisible { visible: false, keep_signatures: keep });
            h.run_steps(3);
            let info = &h.state().session.get(doc).unwrap().info;
            let (w, hh) = (info.pages[0].width, info.pages[0].height);
            let r = h.state().views[i].page_screen_rect(0).expect("page on screen");
            // The box is [10, 120, 190, 180] in user space, y up.
            let at = egui::pos2(r.min.x + 100.0 / w * r.width(), r.min.y + (hh - 150.0) / hh * r.height());
            h.event(egui::Event::PointerMoved(at));
            h.run_steps(2);
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                h.run_steps(2);
            }
            h.state().views[i].comments.selected
        };
        let (mut h, _) = app(true);
        send(
            &mut h,
            StampCommand::AddSignBox { id: "sb".into(), role: "reviewer".into(), signer: None, label: "r".into(), size: None, page: None, at: None },
        );
        assert!(click_center(&mut h, true).is_some(), "kept: selectable");
        assert!(click_center(&mut h, false).is_none(), "not kept: hidden, nothing to pick");
    }

    /// The kept list is cached per document generation and annotation count; every change that can alter it
    /// (a move, a resize, a second box, an undo) must show up in the key, so the list is read again.
    #[test]
    fn the_kept_list_is_read_again_after_every_kind_of_change() {
        let add = |h: &mut Harness<'static, PdfCraftApp>, id: &str| {
            send(h, StampCommand::AddSignBox { id: id.into(), role: "r".into(), signer: None, label: "x".into(), size: None, page: None, at: None })
        };
        let (mut h, _) = app(true);
        add(&mut h, "a");
        send(&mut h, StampCommand::AnnotsVisible { visible: false, keep_signatures: true });
        h.run_steps(3);
        let (i, doc) = h.state().active_ids().unwrap();
        let key = |h: &Harness<'static, PdfCraftApp>| h.state().views[i].kept_cache.get(&0).cloned().expect("the page was read");
        let (k0, kept0) = key(&h);
        assert_eq!(kept0.len(), 1);
        assert_eq!(k0.0, h.state().session.get(doc).unwrap().edit_generation());
        // A move and a resize (what a drag does) keep the count but change the generation.
        let index = kept0[0];
        h.state_mut().session.apply(doc, pdfcraft_engine::Edit::MoveAnnotation { page: 0, index, dx: 5.0, dy: 5.0 }).unwrap();
        h.run_steps(3);
        let (k1, _) = key(&h);
        assert_ne!(k1, k0, "a move is a new generation");
        h.state_mut().session.apply(doc, pdfcraft_engine::Edit::ResizeAnnotation { page: 0, index, rect: [10.0, 10.0, 120.0, 60.0] }).unwrap();
        h.run_steps(3);
        let (k2, _) = key(&h);
        assert_ne!(k2, k1, "a resize is a new generation");
        // A second box adds to the list; undo takes it away again.
        add(&mut h, "b");
        h.run_steps(3);
        assert_eq!(key(&h).1.len(), 2);
        h.state_mut().session.undo(doc).unwrap();
        h.run_steps(3);
        assert_eq!(key(&h).1.len(), 1, "undo is seen");
    }

    #[test]
    fn a_sign_box_request_can_give_its_size_and_place() {
        let (mut h, ev) = app(true);
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "a".into(),
                role: "r".into(),
                signer: None,
                label: "x".into(),
                size: Some((100.0, 40.0)),
                page: Some(0),
                at: Some((5.0, 10.0)),
            },
        );
        assert_eq!(kinds(&ev), vec![placed("a", 0)]);
        let (_, doc) = h.state().active_ids().unwrap();
        let note = h.state().session.get(doc).unwrap().info.annotations.iter().find(|a| !a.is_reply()).cloned().expect("the sign box");
        let page = h.state().session.get(doc).unwrap().info.pages[0].clone();
        assert_rect(note.rect.map(f64::from), view_rect_to_user(&page, 5.0, 10.0, 100.0, 40.0));
        // A page past the end, and a box bigger than the page, are refused and add nothing.
        send(
            &mut h,
            StampCommand::AddSignBox { id: "b".into(), role: "r".into(), signer: None, label: "x".into(), size: None, page: Some(99), at: None },
        );
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "c".into(),
                role: "r".into(),
                signer: None,
                label: "x".into(),
                size: Some((9000.0, 40.0)),
                page: None,
                at: None,
            },
        );
        let events = ev.borrow();
        assert!(matches!(&events[1], StampEvent::Failed { id, .. } if id == "b"), "{events:?}");
        assert!(matches!(&events[2], StampEvent::Failed { id, .. } if id == "c"), "{events:?}");
        assert_eq!(h.state().session.get(doc).unwrap().info.annotations.iter().filter(|a| !a.is_reply()).count(), 1);
    }

    #[test]
    fn a_sign_box_request_with_a_signer_stores_it_and_one_without_does_not() {
        let (mut h, ev) = app(true);
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "s1".into(),
                role: "reviewer".into(),
                signer: Some("u-kim".into()),
                label: "x".into(),
                size: None,
                page: None,
                at: None,
            },
        );
        assert_eq!(kinds(&ev), vec![placed("s1", 0)]);
        let (_, doc) = h.state().active_ids().unwrap();
        let saved = h.state().session.save_bytes(doc).unwrap();
        assert!(saved.windows(9).any(|w| w == b"PpmSigner"));
        assert!(h.state_mut().session.undo(doc).is_ok());
        let saved = h.state().session.save_bytes(doc).unwrap();
        assert!(!saved.windows(9).any(|w| w == b"PpmSigner"));
    }

    fn place(id: &str, page: usize, x: f64, y: f64, size: Option<(f64, f64)>, bytes: Vec<u8>) -> StampCommand {
        StampCommand::Place { id: id.into(), page, x, y, size, name: "Approved".into(), bytes, meta: "{\"sig\":1}".into() }
    }

    #[test]
    fn a_place_request_stamps_at_once_without_arming_and_undo_takes_it_away() {
        let (mut h, ev) = app(true);
        send(&mut h, add("armed", png()));
        send(&mut h, place("p", 0, 10.0, 20.0, Some((50.0, 30.0)), png()));
        // The waiting armed stamp is cancelled first; then the stamp is placed with no click.
        assert_eq!(kinds(&ev), vec![StampEvent::Armed { id: "armed".into() }, StampEvent::Cancelled { id: "armed".into() }, placed("p", 0)]);
        assert!(h.state().armed_stamp.is_none());
        let (_, doc) = h.state().active_ids().unwrap();
        let note = h.state().session.get(doc).unwrap().info.annotations.iter().find(|a| a.page == 0).cloned().expect("the stamp");
        assert_rect(note.rect.map(f64::from), [10.0, 250.0, 60.0, 280.0]);
        // The host hears where it landed, in the space it asked in.
        assert!(
            matches!(ev.borrow().last(), Some(StampEvent::Placed { at, .. }) if at.page == 0 && near(at.rect, [10.0, 20.0, 50.0, 30.0])),
            "{:?}",
            ev.borrow()
        );
        let saved = h.state().session.save_bytes(doc).unwrap();
        assert!(saved.windows(8).any(|w| w == b"PpmStamp"));
        assert!(h.state_mut().session.undo(doc).is_ok());
        assert!(!h.state().session.save_bytes(doc).unwrap().windows(8).any(|w| w == b"PpmStamp"));
    }

    #[test]
    fn a_place_request_without_a_size_uses_the_natural_one() {
        let (mut h, ev) = app(true);
        send(&mut h, place("n", 0, 0.0, 0.0, None, png()));
        assert_eq!(kinds(&ev), vec![placed("n", 0)]);
        let (_, doc) = h.state().active_ids().unwrap();
        let note = h.state().session.get(doc).unwrap().info.annotations.iter().find(|a| a.page == 0).cloned().expect("the stamp");
        // The 2 x 2 px PNG is 2 x 2 pt, top-left at the page's top-left.
        assert_rect(note.rect.map(f64::from), [0.0, 298.0, 2.0, 300.0]);
    }

    #[test]
    fn a_bad_place_request_fails_and_adds_nothing() {
        let (mut h, ev) = app(true);
        send(&mut h, place("page", 1, 0.0, 0.0, None, png()));
        send(&mut h, place("out", 0, 200.0, 0.0, None, png()));
        send(&mut h, place("nan", 0, f64::NAN, 0.0, None, png()));
        send(&mut h, place("png", 0, 0.0, 0.0, None, b"nope".to_vec()));
        send(&mut h, place("size", 0, 0.0, 0.0, Some((0.0, 10.0)), png()));
        send(&mut h, place("", 0, 0.0, 0.0, None, png()));
        let events = ev.borrow();
        assert_eq!(events.len(), 6, "{events:?}");
        assert!(events.iter().all(|e| matches!(e, StampEvent::Failed { .. })), "{events:?}");
        let (_, doc) = h.state().active_ids().unwrap();
        assert!(h.state().session.get(doc).unwrap().info.annotations.is_empty());
        let (mut h, ev) = app(false);
        send(&mut h, place("x", 0, 0.0, 0.0, None, png()));
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { error, .. }] if error.contains("no document")));
    }

    #[test]
    fn a_place_request_is_refused_when_the_engine_refuses_the_picture() {
        let (mut h, ev) = app(true);
        // The header is fine, the data is cut off: the checks pass, the engine refuses.
        let mut broken = png();
        broken.truncate(broken.len() - 25);
        send(&mut h, place("broken", 0, 5.0, 5.0, Some((20.0, 20.0)), broken));
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, .. }] if id == "broken"), "{:?}", ev.borrow());
    }

    // ── many pages at once (`pdfcraft:stamps-place`) ────────────────────────────────────────────

    /// An app showing a plain `n`-page document (200 x 300 pt pages).
    fn app_pages(n: usize) -> (Harness<'static, PdfCraftApp>, Rc<RefCell<Vec<StampEvent>>>) {
        let (mut h, ev) = app(false);
        h.state_mut().open_bytes("many.pdf", None, pdf_pages(n)).unwrap();
        h.run_steps(3);
        (h, ev)
    }

    fn batch(id: &str, pages: Option<Vec<usize>>, x: f64, y: f64, size: Option<(f64, f64)>, fit: bool, bytes: Vec<u8>) -> StampCommand {
        StampCommand::PlaceMany(StampBatch { id: id.into(), pages, x, y, size, fit, name: "Approved".into(), bytes, meta: "{\"sig\":1}".into() })
    }

    fn stamps_on(h: &Harness<'static, PdfCraftApp>) -> Vec<usize> {
        let (_, doc) = h.state().active_ids().unwrap();
        h.state().session.get(doc).unwrap().info.annotations.iter().filter(|a| a.subtype == "Stamp").map(|a| a.page).collect()
    }

    /// A stamp put by the host reports where it landed: a click in the space `Place` takes, a sign box too.
    #[test]
    fn a_click_and_a_sign_box_report_where_they_landed() {
        let (mut h, ev) = app(true);
        send(&mut h, add("ok", png()));
        // The click's rectangle is [10, 10, 60, 40] in user space, y up, on a 200 x 300 pt page.
        h.state_mut().views[0].pending_edit = Some(click_edit(png()));
        h.state_mut().quick_tool = QuickTool::Select;
        h.run_steps(3);
        assert!(matches!(ev.borrow().last(), Some(StampEvent::Placed { at, .. }) if near(at.rect, [10.0, 260.0, 50.0, 30.0])), "{:?}", ev.borrow());
        send(
            &mut h,
            StampCommand::AddSignBox { id: "sb".into(), role: "r".into(), signer: None, label: "x".into(), size: None, page: None, at: None },
        );
        assert!(matches!(ev.borrow().last(), Some(StampEvent::Placed { at, .. }) if near(at.rect, [10.0, 120.0, 180.0, 60.0])), "{:?}", ev.borrow());
    }

    /// A stamp on a turned page is reported upright as shown, as it was asked for.
    #[test]
    fn a_placement_on_a_turned_page_is_reported_as_shown() {
        let (mut h, ev) = app(true);
        let (_, doc) = h.state().active_ids().unwrap();
        h.state_mut().session.apply(doc, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        h.run_steps(3);
        send(&mut h, place("t", 0, 10.0, 20.0, Some((50.0, 30.0)), png()));
        assert!(matches!(ev.borrow().last(), Some(StampEvent::Placed { at, .. }) if near(at.rect, [10.0, 20.0, 50.0, 30.0])), "{:?}", ev.borrow());
    }

    #[test]
    fn a_batch_stamps_its_pages_in_one_undo_and_reports_each() {
        let (mut h, ev) = app_pages(3);
        // Given out of order: placed and reported in page order.
        send(&mut h, batch("b", Some(vec![2, 0]), 10.0, 20.0, Some((50.0, 30.0)), false, png()));
        let StampEvent::PlacedMany { id, stamps } = ev.borrow().last().cloned().expect("reported") else { panic!("{:?}", ev.borrow()) };
        assert_eq!(id, "b");
        assert_eq!(stamps.iter().map(|s| s.page).collect::<Vec<_>>(), vec![0, 2]);
        assert!(stamps.iter().all(|s| near(s.rect, [10.0, 20.0, 50.0, 30.0])), "{stamps:?}");
        assert_eq!(stamps_on(&h), vec![0, 2]);
        // One undo takes both away.
        let (_, doc) = h.state().active_ids().unwrap();
        h.state_mut().session.undo(doc).unwrap();
        assert!(stamps_on(&h).is_empty());
        assert!(h.state_mut().session.undo(doc).is_err(), "nothing else to undo");
        // `all` is every page; without a size the PNG's natural one.
        send(&mut h, batch("all", None, 0.0, 0.0, None, false, png()));
        assert!(
            matches!(ev.borrow().last(), Some(StampEvent::PlacedMany { stamps, .. }) if stamps.len() == 3 && near(stamps[1].rect, [0.0, 0.0, 2.0, 2.0])),
            "{:?}",
            ev.borrow()
        );
        assert_eq!(stamps_on(&h), vec![0, 1, 2]);
    }

    /// Anything wrong refuses the whole batch with one `Failed`, and nothing is stamped.
    #[test]
    fn a_bad_batch_fails_and_stamps_nothing() {
        let (mut h, ev) = app_pages(3);
        let size = Some((50.0, 30.0));
        let bad = [
            batch("empty", Some(vec![]), 0.0, 0.0, size, false, png()),
            batch("range", Some(vec![0, 3]), 0.0, 0.0, size, false, png()),
            batch("twice", Some(vec![1, 1]), 0.0, 0.0, size, false, png()),
            batch("long", Some((0..=MAX_BATCH_PAGES).map(|p| p % 3).collect()), 0.0, 0.0, size, false, png()),
            batch("outside", Some(vec![0, 1]), 200.0, 0.0, size, false, png()),
            batch("nan", None, f64::NAN, 0.0, size, true, png()),
            batch("png", None, 0.0, 0.0, size, false, b"nope".to_vec()),
            batch("size", None, 0.0, 0.0, Some((0.0, 10.0)), false, png()),
            batch("", None, 0.0, 0.0, size, false, png()),
        ];
        let n = bad.len();
        for c in bad {
            send(&mut h, c);
        }
        let events = ev.borrow();
        assert_eq!(events.len(), n, "{events:?}");
        assert!(events.iter().all(|e| matches!(e, StampEvent::Failed { .. })), "{events:?}");
        // Pages are named from 1, as the host counts them.
        assert!(matches!(&events[1], StampEvent::Failed { error, .. } if error.contains("page 4 ")), "the page is named: {events:?}");
        assert!(matches!(&events[4], StampEvent::Failed { error, .. } if error.contains("page 1:")), "the page is named: {events:?}");
        drop(events);
        assert!(stamps_on(&h).is_empty());
        let (mut h, ev) = app(false);
        send(&mut h, batch("x", None, 0.0, 0.0, None, false, png()));
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { error, .. }] if error.contains("no document")));
    }

    /// With `fit`, each page of a mixed document gets the stamp moved and shrunk to its own size.
    #[test]
    fn fit_suits_each_page_of_a_mixed_document() {
        let (mut h, ev) = app(false);
        h.state_mut().open_bytes("mixed.pdf", None, pdf_sized(&[(200, 300), (600, 400), (100, 50)])).unwrap();
        h.run_steps(3);
        send(&mut h, batch("mixed", None, 180.0, 10.0, Some((150.0, 60.0)), true, png()));
        let StampEvent::PlacedMany { stamps, .. } = ev.borrow().last().cloned().expect("reported") else { panic!("{:?}", ev.borrow()) };
        assert!(near(stamps[0].rect, [50.0, 10.0, 150.0, 60.0]), "moved in: {stamps:?}");
        assert!(near(stamps[1].rect, [180.0, 10.0, 150.0, 60.0]), "fits as asked: {stamps:?}");
        // 150 x 60 on a 100 x 50 page: shrunk by 2/3 to 100 x 40, then moved in.
        assert!(near(stamps[2].rect, [0.0, 10.0, 100.0, 40.0]), "shrunk and moved in: {stamps:?}");
    }

    /// Pages x (picture + meta) over the budget is refused before anything is stamped.
    #[test]
    fn a_batch_over_the_byte_budget_is_refused() {
        // Metadata within the per-stamp limit, on just enough pages to pass the budget.
        let meta = "x".repeat(MAX_META_BYTES);
        let need = MAX_BATCH_BYTES / (MAX_META_BYTES + png().len()) + 1;
        let (mut h, ev) = app_pages(need);
        h.state().stamp_inbox.lock().unwrap().push(StampCommand::PlaceMany(StampBatch {
            id: "big".into(), pages: None, x: 0.0, y: 0.0, size: None, fit: false, name: "n".into(), bytes: png(), meta
        }));
        h.run_steps(2);
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { error, .. }] if error.contains("too large together")), "{:?}", ev.borrow());
        assert!(stamps_on(&h).is_empty());
    }

    /// The bridge cancels a batch that timed out: one still waiting (no frame ran, as in a hidden tab)
    /// is dropped instead of stamped late; one already placed stays.
    #[test]
    fn a_cancel_drops_a_batch_still_waiting() {
        let (mut h, ev) = app_pages(2);
        {
            let mut q = h.state().stamp_inbox.lock().unwrap();
            q.push(batch("late", None, 0.0, 0.0, None, false, png()));
            q.push(StampCommand::Cancel { id: "late".into() });
        }
        h.run_steps(2);
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, error }] if id == "late" && error.contains("cancelled")), "{:?}", ev.borrow());
        assert!(stamps_on(&h).is_empty());
        send(&mut h, batch("done", None, 0.0, 0.0, None, false, png()));
        send(&mut h, StampCommand::Cancel { id: "done".into() });
        assert_eq!(stamps_on(&h), vec![0, 1]);
    }

    /// A single stamp or a signing the host withdrew is dropped the same way, and only a cancel that came after
    /// a request withdraws it: the same request sent again after the cancel is stamped once.
    #[test]
    fn a_cancel_drops_only_what_came_before_it() {
        let (mut h, ev) = app_pages(2);
        {
            let mut q = h.state().stamp_inbox.lock().unwrap();
            q.push(place("one", 0, 10.0, 10.0, None, png()));
            q.push(sign_in("sign", "vb"));
            q.push(batch("many", None, 0.0, 0.0, None, false, png()));
            q.push(StampCommand::Cancel { id: "one".into() });
            q.push(StampCommand::Cancel { id: "sign".into() });
            q.push(StampCommand::Cancel { id: "many".into() });
            q.push(batch("many", Some(vec![1]), 0.0, 0.0, None, false, png()));
        }
        h.run_steps(2);
        let events = ev.borrow();
        assert!(matches!(&events[0], StampEvent::Failed { id, error } if id == "one" && error.contains("cancelled")), "{events:?}");
        assert!(matches!(&events[1], StampEvent::Failed { id, error } if id == "sign" && error.contains("cancelled")), "{events:?}");
        assert!(matches!(&events[2], StampEvent::Failed { id, error } if id == "many" && error.contains("cancelled")), "{events:?}");
        assert!(matches!(&events[3], StampEvent::PlacedMany { id, stamps } if id == "many" && stamps.len() == 1), "{events:?}");
        assert_eq!(events.len(), 4, "{events:?}");
        drop(events);
        assert_eq!(stamps_on(&h), vec![1]);
    }

    /// A viewer (comments only) stamps a batch as it stamps one: stamps are comments, and the
    /// engine judges each edit inside the batch (its own test refuses a page edit hidden in one).
    #[test]
    fn a_viewer_stamps_a_batch_as_it_stamps_one() {
        let (mut h, ev) = app(false);
        h.state()
            .ownership_inbox
            .lock()
            .unwrap()
            .push(pdfcraft_engine::Ownership { scope: pdfcraft_engine::EditScope::Viewer, ..Default::default() });
        h.state().startup_inbox.lock().unwrap().push(("v.pdf".into(), pdf_pages(2)));
        h.run_steps(4);
        send(&mut h, place("one", 0, 0.0, 0.0, None, png()));
        send(&mut h, batch("many", None, 0.0, 0.0, None, false, png()));
        assert!(
            matches!(ev.borrow().as_slice(), [StampEvent::Placed { .. }, StampEvent::PlacedMany { stamps, .. }] if stamps.len() == 2),
            "{:?}",
            ev.borrow()
        );
    }

    #[test]
    fn fit_moves_each_stamp_of_a_batch_inside_its_page() {
        // In a batch: a page the corner misses is moved in instead of refused.
        let (mut h, ev) = app_pages(2);
        send(&mut h, batch("fit", None, 250.0, 290.0, Some((50.0, 30.0)), true, png()));
        assert!(
            matches!(ev.borrow().last(), Some(StampEvent::PlacedMany { stamps, .. }) if stamps.iter().all(|s| near(s.rect, [150.0, 270.0, 50.0, 30.0]))),
            "{:?}",
            ev.borrow()
        );
    }

    /// The batch follows `Place`'s limits: a read-only document (a viewer, or the edit right held by
    /// someone else) and one whose permissions forbid comments are refused.
    #[test]
    fn a_batch_is_refused_where_a_single_stamp_is() {
        let (mut h, ev) = app(false);
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { read_only: true, ..Default::default() });
        h.state().startup_inbox.lock().unwrap().push(("ro.pdf".into(), pdf_pages(2)));
        h.run_steps(4);
        send(&mut h, place("one", 0, 0.0, 0.0, None, png()));
        send(&mut h, batch("many", None, 0.0, 0.0, None, false, png()));
        let events = ev.borrow();
        assert!(
            matches!(events.as_slice(), [StampEvent::Failed { id: a, error: e1 }, StampEvent::Failed { id: b, error: e2 }] if a == "one" && b == "many" && e1 == e2),
            "{events:?}"
        );
        drop(events);
        assert!(stamps_on(&h).is_empty());
    }

    /// The menu lock judges a batch stamp by stamp, as it judges one (it doesn't bar host stamps).
    #[test]
    fn under_the_menu_lock_a_batch_goes_as_a_single_stamp_does() {
        let (mut h, ev) = app_pages(2);
        h.state_mut().host_lock = true;
        send(&mut h, place("one", 0, 0.0, 0.0, None, png()));
        send(&mut h, batch("many", None, 0.0, 0.0, None, false, png()));
        let events = ev.borrow();
        assert!(matches!(events.as_slice(), [StampEvent::Placed { .. }, StampEvent::PlacedMany { stamps, .. }] if stamps.len() == 2), "{events:?}");
        drop(events);
        assert_eq!(stamps_on(&h), vec![0, 0, 1]);
    }

    /// 300 pages of a shared document: the picture and its kept file are written once for all,
    /// every stamp is the actor's and goes to the page as its own upsert, and one undo removes all.
    #[test]
    fn a_batch_on_300_shared_pages_embeds_the_picture_once() {
        // A picture that doesn't compress, so a copy per page would show in the file size.
        let mut picture = Vec::new();
        let mut enc = png::Encoder::new(&mut picture, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let mut seed = 0x2545_f491u32;
        let data: Vec<u8> = (0..64 * 64 * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        w.write_image_data(&data).unwrap();
        drop(w);
        assert!(picture.len() > 15_000, "{}", picture.len());
        let (mut h, ev, heard) = shared_app_pages(300);
        let (_, doc) = h.state().active_ids().unwrap();
        let before = h.state().session.save_bytes(doc).unwrap().len();
        heard.borrow_mut().clear();
        let started = std::time::Instant::now();
        send(&mut h, batch("all", None, 20.0, 40.0, Some((90.0, 30.0)), false, picture.clone()));
        let took = started.elapsed();
        eprintln!("300 pages stamped in {took:?}");
        assert!(matches!(ev.borrow().last(), Some(StampEvent::PlacedMany { stamps, .. }) if stamps.len() == 300), "{:?}", ev.borrow().last());
        let saved = h.state().session.save_bytes(doc).unwrap();
        let grown = saved.len() - before;
        assert!(grown < 2 * picture.len() + 300 * 2_000, "the picture is written once: {grown} bytes for {} byte PNG", picture.len());
        let upserts: usize =
            heard.borrow().iter().filter_map(|e| if let AnnotEvent::Changed { changes, .. } = e { Some(changes.upserts.len()) } else { None }).sum();
        assert_eq!(upserts, 300, "each stamp is the actor's and goes to the page");
        h.state_mut().session.undo(doc).unwrap();
        assert!(stamps_on(&h).is_empty());
    }

    #[test]
    fn a_sign_box_request_is_refused_without_a_document_or_with_a_bad_role() {
        let (mut h, ev) = app(false);
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "a".into(), role: "r".into(), signer: None, label: "r 서명란".into(), size: None, page: None, at: None
            },
        );
        let (mut h2, ev2) = app(true);
        send(
            &mut h2,
            StampCommand::AddSignBox { id: "b".into(), role: " ".into(), signer: None, label: "x".into(), size: None, page: None, at: None },
        );
        assert!(matches!(&ev.borrow()[..], [StampEvent::Failed { id, .. }] if id == "a"), "{:?}", ev.borrow());
        assert!(matches!(&ev2.borrow()[..], [StampEvent::Failed { id, .. }] if id == "b"), "{:?}", ev2.borrow());
    }

    #[test]
    fn the_watermark_follows_every_document_and_never_reaches_the_file() {
        let (mut h, _) = app(true);
        let (_, doc) = h.state().active_ids().unwrap();
        let before = h.state().session.save_bytes(doc).unwrap();
        send(&mut h, StampCommand::Watermark { text: Some("기밀 WATERMARK".into()), style: None });
        h.run_steps(3);
        assert_eq!(h.state().screen_watermark.as_deref(), Some("기밀 WATERMARK"));
        assert_eq!(h.state().session.save_bytes(doc).unwrap(), before);
        // The open document draws it, and so does one opened after the message.
        assert_eq!(h.state().session.watermark_key(doc), Some("기밀 WATERMARK"));
        let blank = h.state_mut().session.create_blank(200.0, 200.0, 1).unwrap();
        h.state_mut().open_bytes("later.pdf", None, blank.as_ref().clone()).unwrap();
        h.run_steps(3);
        let keys: Vec<_> = h.state().views.iter().map(|v| h.state().session.watermark_key(v.id).map(str::to_string)).collect();
        assert_eq!(keys.len(), 2);
        assert!(keys.iter().all(|k| k.as_deref() == Some("기밀 WATERMARK")), "{keys:?}");
        send(&mut h, StampCommand::Watermark { text: Some("  ".into()), style: None });
        h.run_steps(3);
        assert_eq!(h.state().screen_watermark, None);
        assert!(h.state().views.iter().all(|v| h.state().session.watermark_key(v.id).is_none()));
    }

    #[test]
    fn a_new_request_in_the_frame_after_a_click_does_not_steal_its_report() {
        let (mut h, ev) = app(true);
        send(&mut h, add("a", png()));
        // The click's outcome and the next request are both waiting when the tick runs.
        h.state_mut().views[0].host_stamp_outcome = Some(Ok(at(0)));
        h.state_mut().quick_tool = QuickTool::Select;
        h.state().stamp_inbox.lock().unwrap().push(add("b", png()));
        h.run_steps(2);
        assert_eq!(*ev.borrow(), vec![StampEvent::Armed { id: "a".into() }, placed("a", 0), StampEvent::Armed { id: "b".into() }]);
        assert_eq!(h.state().armed_stamp.as_ref().map(|a| a.id.as_str()), Some("b"));
    }

    #[test]
    fn a_document_that_forbids_comments_is_refused() {
        let mut session = pdfcraft_engine::Session::new();
        let id = session.open("p.pdf", None, Arc::new(pdf()), None).unwrap();
        let protection =
            pdfcraft_engine::Protection { permissions_password: Some("owner".into()), changes: pdfcraft_engine::Changes::None, ..Default::default() };
        session.apply(id, pdfcraft_engine::Edit::Protect(protection)).unwrap();
        let locked = session.save_bytes(id).unwrap().as_ref().clone();
        let events: Rc<RefCell<Vec<StampEvent>>> = Rc::default();
        let sink = events.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.open_bytes("locked.pdf", None, locked).unwrap();
            app.host_stamp = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
            app
        });
        h.run_steps(3);
        send(&mut h, add("z", png()));
        assert!(h.state().armed_stamp.is_none());
        send(&mut h, batch("zz", None, 0.0, 0.0, None, false, png()));
        assert!(
            matches!(events.borrow().as_slice(), [StampEvent::Failed { id, error }, StampEvent::Failed { id: id2, error: e2 }]
                if id == "z" && error.contains("comments") && id2 == "zz" && e2 == error),
            "{:?}",
            events.borrow()
        );
    }

    #[test]
    fn a_file_opened_by_the_host_ends_the_armed_stamp() {
        let (mut h, ev) = app(true);
        send(&mut h, add("a", png()));
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), pdf()));
        h.run_steps(3);
        assert_eq!(*ev.borrow(), vec![StampEvent::Armed { id: "a".into() }, StampEvent::Cancelled { id: "a".into() }]);
    }

    /// The names of the open documents, in tab order.
    fn tab_names(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
        let state = h.state();
        state.views.iter().filter_map(|v| state.session.get(v.id)).map(|d| d.name.clone()).collect()
    }

    #[test]
    fn an_open_without_replace_adds_a_tab_and_one_with_replace_closes_the_others() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), pdf()));
        h.run_steps(3);
        assert_eq!(tab_names(&h), vec!["a.pdf", "b.pdf"], "no replace: a tab is added as before");
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf()));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(3);
        assert_eq!(tab_names(&h), vec!["c.pdf"], "replace: the others are closed");
        assert_eq!(h.state().active, Some(0));
    }

    #[test]
    fn keep_view_with_replace_puts_the_page_zoom_and_layout_back() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(5)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(3);
        {
            let v = &mut h.state_mut().views[0];
            v.fit = crate::canvas::Fit::None;
            v.zoom = 1.75;
            v.rotation = 90;
            v.goto = Some((3, 0.0));
        }
        h.run_steps(4);
        assert_eq!(h.state().views[0].current, 3, "the view scrolled to page 4");
        // The same file again, replacing the shown one and asking to keep the view.
        h.state().startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, keep_view: true, ..Default::default() });
        h.run_steps(3);
        let v = &h.state().views[0];
        assert_eq!(h.state().views.len(), 1);
        assert_eq!((v.zoom, v.rotation), (1.75, 90));
        assert_eq!(v.current, 2, "the page is held to the shorter document");
        // Without keepView the replacing document starts as a new one (no rotation carried over).
        h.state().startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(3);
        assert_eq!(h.state().views[0].rotation, 0);
    }

    #[test]
    fn edited_is_heard_only_for_a_live_file_with_unsaved_work() {
        let (mut h, _) = app(true);
        let heard: Rc<RefCell<Vec<u64>>> = Rc::default();
        let sink = heard.clone();
        h.state_mut().host_edited = Some(Box::new(move |g| sink.borrow_mut().push(g)));
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), pdf_pages(2)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, live: true, ..Default::default() });
        h.run_steps(3);
        assert!(heard.borrow().is_empty(), "nothing unsaved yet");
        let id = h.state().views[0].id;
        assert!(h.state_mut().session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).is_ok());
        h.run_steps(3);
        assert_eq!(heard.borrow().len(), 1, "one report for this generation");
        h.run_steps(3);
        assert_eq!(heard.borrow().len(), 1, "no repeat while it holds");
        assert_eq!(heard.borrow()[0], h.state().session.get(id).unwrap().edit_generation());
    }

#[allow(clippy::type_complexity)]
    fn cursor_log(h: &mut Harness<'_, PdfCraftApp>) -> Rc<RefCell<Vec<Option<(String, serde_json::Value)>>>> {
        let sent: Rc<RefCell<Vec<Option<(String, serde_json::Value)>>>> = Rc::default();
        let sink = sent.clone();
        h.state_mut().host_cursor = Some(Box::new(move |place| sink.borrow_mut().push(place.map(|(r, p)| (r.to_string(), p.clone())))));
        sent
    }

    fn others(h: &mut Harness<'_, PdfCraftApp>, name: &str) {
        let m = serde_json::json!({"cursors": [{"conn": 7, "name": name, "color": "#ff0000", "role": "edit", "region": "page:2"}]});
        *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
    }

    #[test]
    fn the_place_goes_out_once_and_only_for_a_cursors_file() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let (region, _) = sent.borrow().last().cloned().flatten().expect("a document is shown");
        assert_eq!(region, "page:1");
        let settled = sent.borrow().len();
        h.run_steps(3);
        assert_eq!(sent.borrow().len(), settled, "the same place isn't sent twice");
        h.state_mut().views[0].select_text(0, 0, 0);
        h.run_steps(3);
        let n = sent.borrow().len();
        h.state_mut().views[0].goto = Some((2, 0.0));
        h.run_steps(5);
        assert!(sent.borrow().len() > n || sent.borrow().last().and_then(|p| p.as_ref()).is_some_and(|(r, _)| r == "page:3"), "a new page is told");
        // The same file opened without the option sends nothing more and keeps no list.
        let before = sent.borrow().len();
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(4);
        others(&mut h, "Kim");
        h.run_steps(3);
        assert_eq!(sent.borrow().len(), before, "no place goes out without cursors");
        assert!(h.state().views[0].remote_cursors.is_empty(), "the others' places are ignored too");
    }

    #[test]
    fn the_others_places_reach_the_tabs_and_a_new_file_drops_them() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        others(&mut h, "Kim");
        h.run_steps(3);
        assert_eq!(h.state().views[0].remote_cursors.len(), 1);
        assert_eq!(h.state().views[0].remote_cursors[0].name, "Kim");
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        assert!(h.state().views[0].remote_cursors.is_empty(), "a new document starts without them");
    }

    /// The last place sent: its region and pos.
    #[allow(clippy::type_complexity)]
    fn last_place(sent: &Rc<RefCell<Vec<Option<(String, serde_json::Value)>>>>) -> (String, serde_json::Value) {
        sent.borrow().last().cloned().flatten().expect("a place was sent")
    }

    /// The user-space rectangle a sent quad covers.
    fn quad_box(q: &serde_json::Value) -> [f64; 4] {
        let v: Vec<f64> = q.as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
        let (xs, ys) = ([v[0], v[2], v[4], v[6]], [v[1], v[3], v[5], v[7]]);
        let lo = |a: [f64; 4]| a.into_iter().fold(f64::MAX, f64::min);
        let hi = |a: [f64; 4]| a.into_iter().fold(f64::MIN, f64::max);
        [lo(xs), lo(ys), hi(xs), hi(ys)]
    }

    /// #186: typing in a paragraph tells the others where the caret is (on the paragraph's line, not the
    /// page's top) and what the box holds so far, as the place and never as an edit; closing the
    /// paragraph (Esc) sends the place without the text.
    #[test]
    fn typing_in_a_paragraph_goes_out_at_the_caret_and_ends_with_the_editor() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        let bytes = h.state().session.create_from_text("T", "Hello world").unwrap();
        h.state().startup_inbox.lock().unwrap().push(("t.pdf".into(), bytes.as_ref().clone()));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        let (_, before) = last_place(&sent);
        assert!(before.get("text").is_none(), "nothing typed yet");
        h.state_mut().views[0].line_editor = Some(crate::edit_text_ui::LineEditor::for_test(0, &block.text, block.rect.map(|v| v as f32)));
        h.run_steps(4);
        let (region, pos) = last_place(&sent);
        assert_eq!(region, "page:1");
        assert_eq!(pos["text"], block.text.as_str(), "what the box holds goes with the place");
        // The paragraph's box goes too: the others draw the text over it, where it is being typed.
        let sent_box: Vec<f64> = pos["box"].as_array().expect("the box goes").iter().map(|v| v.as_f64().unwrap()).collect();
        for (got, want) in sent_box.iter().zip(block.rect) {
            assert!((got - want).abs() < 0.2, "{sent_box:?} for {:?}", block.rect);
        }
        let [x0, y0, x1, y1] = quad_box(&pos["sel"]["quads"][0]);
        let b = block.rect;
        // On the paragraph's line; the editor's face may run a little past the source box's right edge.
        let slack = (b[2] - b[0]) / 2.0;
        assert!(
            x0 >= b[0] - 2.0 && x1 <= b[2] + slack && y0 >= b[1] - 3.0 && y1 <= b[3] + 3.0,
            "the place is on the paragraph: {:?} in {b:?}",
            [x0, y0, x1, y1]
        );
        assert!(x1 - x0 < (b[2] - b[0]) / 2.0, "the place is the caret, not the whole box: {:?}", [x0, y0, x1, y1]);
        assert!(h.state().views[0].line_editor.as_ref().unwrap().caret.is_some());
        let y = pos["y"].as_f64().expect("the line goes too");
        assert!(y > 0.0, "the caret's line, not the page's top");
        // More typed: the new text goes out; nothing is applied to the document.
        let generation = h.state().session.get(id).unwrap().edit_generation();
        h.state_mut().views[0].line_editor.as_mut().unwrap().text = "Hello world, 안녕".into();
        h.run_steps(3);
        assert_eq!(last_place(&sent).1["text"], "Hello world, 안녕");
        assert_eq!(h.state().session.get(id).unwrap().edit_generation(), generation, "typing is not an edit");
        assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
        // Esc: the editor closes and the place goes without the text.
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.state().views[0].line_editor.is_none());
        assert!(last_place(&sent).1.get("text").is_none(), "the preview is cleared");
        assert_eq!(h.state().session.get(id).unwrap().edit_generation(), generation);
    }

    /// #188: a hair of movement as the editor closes (less than a hundredth of the page, even across a
    /// rounding edge) keeps the place where it was typed; a real scroll lets it go.
    #[test]
    fn the_place_typed_at_survives_a_hair_of_movement() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        let bytes = h.state().session.create_from_text("T", "Hello world").unwrap();
        h.state().startup_inbox.lock().unwrap().push(("t.pdf".into(), bytes.as_ref().clone()));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        h.state_mut().views[0].set_zoom(3.0);
        h.state_mut().views[0].goto = Some((0, 0.302));
        h.run_steps(6);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        h.state_mut().views[0].line_editor = Some(crate::edit_text_ui::LineEditor::for_test(0, &block.text, block.rect.map(|v| v as f32)));
        h.run_steps(4);
        let (_, typing) = last_place(&sent);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        // 0.006 of the page, toward the nearer rounding edge (one is always within 0.005).
        let at = h.state().views[0].view_y.expect("a line in view");
        let up = ((at * 100.0).round() + 0.5) / 100.0 - at <= 0.005;
        let nudged = if up { at + 0.006 } else { at - 0.006 };
        assert_ne!((at * 100.0).round(), (nudged * 100.0).round(), "the nudge crosses a rounding edge");
        // `goto` puts its fraction at the viewport's top, a little above the line `view_y` reads.
        let offset = 0.302 - at;
        h.state_mut().views[0].goto = Some((0, nudged + offset));
        h.run_steps(6);
        let moved = h.state().views[0].view_y.expect("a line in view");
        assert!((moved - at).abs() > 0.003 && (moved - at).abs() < 0.01, "a hair: {at} to {moved}");
        let (_, after) = last_place(&sent);
        assert_eq!((&after["y"], &after["sel"]), (&typing["y"], &typing["sel"]), "still where it was typed: {after}");
        h.state_mut().views[0].goto = Some((0, at + offset + 0.1));
        h.run_steps(6);
        assert!(last_place(&sent).1.get("sel").is_none(), "a scroll takes it back to the line in view");
    }

    /// #188: after Esc the place stays on the line typed in (no text) until the view moves; a scroll then
    /// takes it back to the line looked at.
    #[test]
    fn after_typing_the_place_stays_on_the_line_until_the_view_moves() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        let bytes = h.state().session.create_from_text("T", "Hello world").unwrap();
        h.state().startup_inbox.lock().unwrap().push(("t.pdf".into(), bytes.as_ref().clone()));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        let mut ed = crate::edit_text_ui::LineEditor::for_test(0, &block.text, block.rect.map(|v| v as f32));
        ed.look.size = 17.0;
        h.state_mut().views[0].line_editor = Some(ed);
        h.run_steps(4);
        let (region, typing) = last_place(&sent);
        assert_eq!(typing["size"], 17.0, "the size typed at goes with the box (pt): {typing}");
        // The line typed in is not the line in view (what the place went back to before #188).
        let view_y = f64::from(h.state().views[0].view_y.expect("a line in view"));
        assert!(typing["y"].as_f64().is_some_and(|y| (y - view_y).abs() > 0.02), "typing goes out at its line, not {view_y}: {typing}");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let (after_region, after) = last_place(&sent);
        assert!(after.get("text").is_none() && after.get("box").is_none(), "the preview is cleared: {after}");
        assert_eq!((after_region, &after["y"], &after["sel"]), (region, &typing["y"], &typing["sel"]), "still on the line typed in");
        h.run_steps(4);
        assert_eq!(last_place(&sent).1, after, "it holds while nothing moves");
        // The view moves: the line looked at again.
        h.state_mut().views[0].set_zoom(3.0);
        h.state_mut().views[0].goto = Some((0, 0.6));
        h.run_steps(6);
        let (_, moved) = last_place(&sent);
        let view_y = h.state().views[0].view_y.expect("a line in view");
        assert!(moved.get("sel").is_none(), "no caret once the view moved: {moved}");
        assert!((moved["y"].as_f64().unwrap() - f64::from(view_y)).abs() < 0.011, "{moved} for the view at {view_y}");
    }

    /// While typing, the place is made again (the text cut, its JSON measured) only when what it is made of
    /// changes, not on every frame.
    #[test]
    fn the_place_is_made_again_only_when_it_changes() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        let bytes = h.state().session.create_from_text("T", "Hello world").unwrap();
        h.state().startup_inbox.lock().unwrap().push(("t.pdf".into(), bytes.as_ref().clone()));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let id = h.state().views[0].id;
        let block = h.state().session.get(id).unwrap().text_blocks(0).remove(0);
        h.state_mut().views[0].line_editor = Some(crate::edit_text_ui::LineEditor::for_test(0, &block.text, block.rect.map(|v| v as f32)));
        h.run_steps(4);
        let made = || crate::remote_cursors::PLACES_MADE.with(std::cell::Cell::get);
        let before = made();
        h.run_steps(10);
        assert_eq!(made(), before, "nothing changed: no place made");
        h.state_mut().views[0].line_editor.as_mut().unwrap().text = "Hello again".into();
        h.run_steps(3);
        assert_eq!(last_place(&sent).1["text"], "Hello again");
        assert!(made() > before);
    }

    /// #186: the place is the editor's page even when another page has most of the view; added text
    /// being typed goes out the same way (at its box); a file opened without `cursors` sends nothing.
    #[test]
    fn typing_goes_out_from_the_editors_page_and_only_for_a_cursors_file() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        assert_eq!(h.state().views[0].current, 0);
        let ed = crate::edit_text_ui::LineEditor::for_test(1, "abc", [20.0, 100.0, 150.0, 130.0]);
        h.state_mut().views[0].line_editor = Some(ed.clone());
        let place = h.state().own_place().expect("a place");
        assert_eq!((place.region(), place.typing.as_deref()), ("page:2".to_string(), Some("abc")));
        assert!(!place.quads.is_empty(), "the editor's box (or caret) on its own page");
        // A long paragraph typed at its end: what is typed goes, the start is cut.
        let long = format!("{} and the new words", "body text ".repeat(150));
        let mut long_ed = crate::edit_text_ui::LineEditor::for_test(1, &long, [20.0, 100.0, 150.0, 130.0]);
        long_ed.caret_at = Some(long.chars().count());
        h.state_mut().views[0].line_editor = Some(long_ed);
        let place = h.state().own_place().expect("a place");
        let text = place.typing.clone().unwrap();
        assert!(text.starts_with('…') && text.ends_with("and the new words"), "{text}");
        assert!(place.pos().to_string().encode_utf16().count() <= 1000);
        h.state_mut().views[0].line_editor = None;
        // Added text being typed: its box and text.
        let mut style = crate::content_ui::default_style();
        style.rect = [30.0, 200.0, 180.0, 220.0];
        style.size = 9.5;
        h.state_mut().views[0].content.draft =
            Some(crate::content_ui::TextDraft { page: 2, index: None, rect: style.rect, text: "new note".into(), style, focus: false });
        let place = h.state().own_place().expect("a place");
        assert_eq!((place.region(), place.typing.as_deref()), ("page:3".to_string(), Some("new note")));
        assert_eq!(place.pos()["size"], 9.5, "added text's size goes with its box");
        assert!(place.pos().get("lead").is_none(), "added text sends no row pitch: the default row height");
        let [x0, y0, x1, y1] = quad_box(&serde_json::json!(place.quads[0]));
        assert!(
            (x0 - 30.0).abs() < 0.5 && (x1 - 180.0).abs() < 0.5 && (y0 - 200.0).abs() < 0.5 && (y1 - 220.0).abs() < 0.5,
            "{:?}",
            [x0, y0, x1, y1]
        );
        h.state_mut().views[0].content.draft = None;
        // Without cursors: nothing goes out, typing or not.
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(4);
        let before = sent.borrow().len();
        h.state_mut().views[0].line_editor = Some(ed);
        h.run_steps(4);
        assert_eq!(sent.borrow().len(), before, "no place and no text without cursors");
    }

    /// #186 with `annotSync` (the host keeps the comments): typing still goes out as the place, and
    /// what the others type is only drawn: no comment, no edit, no undo.
    #[test]
    fn typing_is_only_a_place_in_a_shared_comments_file() {
        let (mut h, _) = app(true);
        let sent = cursor_log(&mut h);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership {
            replace: true,
            cursors: true,
            annot_sync: true,
            actor: Some("alice".into()),
            ..Default::default()
        });
        h.run_steps(4);
        let id = h.state().views[0].id;
        let generation = h.state().session.get(id).unwrap().edit_generation();
        h.state_mut().views[0].line_editor = Some(crate::edit_text_ui::LineEditor::for_test(0, "memo", [20.0, 100.0, 150.0, 130.0]));
        h.run_steps(4);
        let (region, pos) = last_place(&sent);
        assert_eq!((region.as_str(), pos["text"].as_str()), ("page:1", Some("memo")));
        assert!(pos["sel"]["quads"].as_array().is_some_and(|q| !q.is_empty()));
        h.state_mut().views[0].line_editor = None;
        // Someone else types: drawn, never kept.
        let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1",
            "pos": {"y": 0.5, "sel": {"quads": [[40.0, 140.0, 41.5, 140.0, 40.0, 128.0, 41.5, 128.0]]}, "text": "그의 글"}}]});
        *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
        h.run_steps(3);
        assert_eq!(h.state().views[0].remote_cursors[0].typing.as_deref(), Some("그의 글"));
        let doc = h.state().session.get(id).unwrap();
        assert_eq!(doc.edit_generation(), generation, "the preview is not an edit");
        assert_eq!(doc.can_undo(), None);
        assert!(doc.info.annotations.is_empty(), "nor a comment");
    }

    /// #186: what someone types is drawn over the paragraph they type in (its text where the
    /// paragraph's text starts), not under their caret at the end of the line.
    #[test]
    fn the_typing_bubble_is_drawn_over_the_paragraph() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 800)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        // The paragraph [100, 700, 300, 720]; the caret at its line's end.
        let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1",
            "pos": {"sel": {"quads": [[250.0, 720.0, 251.5, 720.0, 250.0, 700.0, 251.5, 700.0]]}, "box": [100.0, 700.0, 300.0, 720.0], "text": "BUBBLE-TEXT"}}]});
        *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
        h.run_steps(4);
        let page = h.state().views[0].page_screen_rect(0).expect("the page is on screen");
        let (sx, sy) = (page.width() / 600.0, page.height() / 800.0);
        let want = egui::pos2(page.left() + 100.0 * sx, page.top() + (800.0 - 720.0) * sy);
        let at = h
            .output()
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == "BUBBLE-TEXT" => Some(t.pos),
                _ => None,
            })
            .expect("the bubble is drawn");
        assert!((at.x - want.x).abs() < 2.0 && (at.y - want.y).abs() < 2.0, "the text at {at:?}, the paragraph at {want:?}");
    }

    /// #188: the preview is the box typed in at this side's zoom, its text at the sent size at this
    /// zoom, whatever the sender's zoom (not a 260-pixel bubble with 12-pixel text).
    #[test]
    fn the_typing_bubble_follows_this_sides_zoom() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 800)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        h.state_mut().views[0].set_zoom(0.35);
        h.run_steps(4);
        // Long enough to wrap: a paragraph, not a word.
        const LONG: &str = "BUBBLE-TEXT and a sentence long enough to run past the width of the box on its line";
        let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1",
            "pos": {"sel": {"quads": [[250.0, 720.0, 251.5, 720.0, 250.0, 700.0, 251.5, 700.0]]}, "box": [100.0, 700.0, 300.0, 720.0], "size": 10.0, "text": LONG}}]});
        *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
        h.run_steps(4);
        let page = h.state().views[0].page_screen_rect(0).expect("the page is on screen");
        let scale = page.width() / 600.0;
        assert!(scale < 0.6, "zoomed out: {scale}");
        let shapes = &h.output().shapes;
        let (at, font) = shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == LONG => Some((t.pos, t.galley.job.sections[0].format.font_id.size)),
                _ => None,
            })
            .expect("the bubble is drawn");
        let frame = shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Rect(r) if r.stroke.color == egui::Color32::from_rgb(255, 0, 0) && r.rect.contains(at) => Some(r.rect),
                _ => None,
            })
            .expect("the bubble's frame");
        let want = 200.0 * scale;
        assert!((frame.width() - want).abs() < 2.0, "the bubble {} wide, the box {want} at this zoom", frame.width());
        assert!((font - 10.0 * scale).abs() < 0.2, "the text at {font}px, 10pt at this zoom is {}", 10.0 * scale);
        // An older side sends the box without the size: 12 pt at this zoom.
        let bubble = |h: &mut Harness<'_, PdfCraftApp>, pos: serde_json::Value| {
            let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1", "pos": pos}]});
            *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
            h.run_steps(4);
            let shapes = &h.output().shapes;
            let (at, font) = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with("BUBBLE") => Some((t.pos, t.galley.job.sections[0].format.font_id.size)),
                    _ => None,
                })
                .expect("the bubble is drawn");
            let frame = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.stroke.color == egui::Color32::from_rgb(255, 0, 0) && r.rect.contains(at) => Some(r.rect),
                    _ => None,
                })
                .expect("the bubble's frame");
            (frame, font)
        };
        let caret = serde_json::json!({"quads": [[250.0, 720.0, 251.5, 720.0, 250.0, 700.0, 251.5, 700.0]]});
        let (_, font) = bubble(&mut h, serde_json::json!({"sel": caret, "box": [100.0, 700.0, 300.0, 720.0], "text": "BUBBLE"}));
        assert!((font - 12.0 * scale).abs() < 0.2, "the text at {font}px, 12pt at this zoom is {}", 12.0 * scale);
        // A box sent page-sized with a short text covers that text's line, not the page.
        let (frame, _) = bubble(&mut h, serde_json::json!({"sel": caret, "box": [0.0, 0.0, 600.0, 800.0], "size": 10.0, "text": "BUBBLE"}));
        assert!(frame.height() < page.height() / 10.0, "the bubble {} tall on a page {} tall", frame.height(), page.height());
    }

    /// #190: the preview's rows are the sent pitch (`pos.lead`) apart at this side's zoom, as the
    /// sender's editor sets them over the source rows, so it covers the paragraph's height (12 body
    /// rows 22 pt apart, not egui's ~1.2 of the 12 pt text, which covered about half). Row `i` is set at
    /// `i` pitches, not at rows rounded to whole pixels one after another: at 25% a 7.5 px pitch drew
    /// 7 px rows, 16 px short by the 10th. The pitch is never less than the text's size, so the rows of
    /// a 28 pt title drawn at the body's 22 pt pitch do not overlap. Without a pitch (an older side)
    /// the rows are egui's, as before.
    #[test]
    fn the_typing_bubble_rows_are_the_sent_pitch_apart() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 800)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let page = h.state().views[0].page_screen_rect(0).expect("the page is on screen");
        let scale = page.width() / 600.0;
        let text = (1..=12).map(|i| format!("BUBBLE row {i}")).collect::<Vec<_>>().join("\n");
        let red = egui::Color32::from_rgb(255, 0, 0);
        // (the frame, row 0 to row 1, row 0 to row 11: the 12 lines fit the box's width at 12 pt)
        let mut bubble = |size: f64, lead: Option<f64>| {
            let mut pos = serde_json::json!({"sel": {"quads": [[250.0, 720.0, 251.5, 720.0, 250.0, 700.0, 251.5, 700.0]]},
                "box": [100.0, 400.0, 300.0, 720.0], "size": size, "text": text});
            if let Some(v) = lead {
                pos["lead"] = serde_json::json!(v);
            }
            let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1", "pos": pos}]});
            *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
            h.run_steps(4);
            let shapes = &h.output().shapes;
            let (at, galley) = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some((t.pos, t.galley.clone())),
                    _ => None,
                })
                .expect("the bubble is drawn");
            // A text taller than the box starts above it (its end shows): the frame is under its start.
            let frame = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.stroke.color == red && r.rect.x_range().contains(at.x) && r.rect.top() >= at.y - 0.01 => Some(r.rect),
                    _ => None,
                })
                .expect("the bubble's frame");
            assert!(galley.rows.len() >= 12);
            (frame, galley.rows[1].pos.y - galley.rows[0].pos.y, galley.rows[11].pos.y - galley.rows[0].pos.y)
        };
        let (frame, pitch, last) = bubble(12.0, Some(22.0));
        let want = 22.0 * scale;
        assert!((pitch - want).abs() < 0.01, "rows {pitch} apart, 22 pt at this zoom is {want}");
        assert!((last - 11.0 * want).abs() < 0.01, "the 12th row {last} down, 11 pitches are {}", 11.0 * want);
        assert!((frame.height() - 12.0 * want).abs() < 1.0, "the bubble {} tall, 12 rows of 22 pt are {}", frame.height(), 12.0 * want);
        // A pitch of 7.5 px (as at 25%) under a small text: the 12th row at 82.5 px, not 12 rounded rows.
        let (_, pitch, last) = bubble(f64::from(5.0 / scale), Some(f64::from(7.5 / scale)));
        assert!((pitch - 7.5).abs() < 0.01 && (last - 82.5).abs() < 0.01, "rows {pitch} apart, the 12th {last} down");
        // A 28 pt title at the body's 22 pt pitch: rows at least the text's size apart.
        let (_, pitch, _) = bubble(28.0, Some(22.0));
        assert!(pitch >= 28.0 * scale - 0.01, "rows {pitch} apart under {} px text", 28.0 * scale);
        // An older side sends no pitch: egui's rows, tighter than 22 pt.
        let (frame, pitch, _) = bubble(12.0, None);
        assert!(pitch < 18.0 * scale && frame.height() < 12.0 * 18.0 * scale, "rows {pitch} apart, the bubble {} tall", frame.height());
    }

    /// #188: over a box the caret and the name tag stand where the text is typed at in this side's wrap
    /// (the end of the last row, or where `at` says), not where the sender's caret was: its line ran
    /// past the box, which this side wraps narrower, and the tag stood off the box's right edge.
    #[test]
    fn the_typing_caret_follows_the_text_wrapped_on_this_side() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 800)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        const LONG: &str = "BUBBLE-TEXT and a sentence long enough to run past the width of the box on its line";
        let red = egui::Color32::from_rgb(255, 0, 0);
        // The sender's caret is far right of the box (its field grew past it), as one line.
        let mut send = |at: Option<usize>| {
            let mut pos = serde_json::json!({"sel": {"quads": [[560.0, 720.0, 561.5, 720.0, 560.0, 700.0, 561.5, 700.0]]},
                "box": [100.0, 700.0, 250.0, 720.0], "size": 10.0, "text": LONG});
            if let Some(a) = at {
                pos["at"] = serde_json::json!(a);
            }
            let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1", "pos": pos}]});
            *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
            h.run_steps(4);
            let shapes = &h.output().shapes;
            let text = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == LONG => Some((t.pos, t.galley.size())),
                    _ => None,
                })
                .expect("the bubble is drawn");
            let frame = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.stroke.color == red && r.rect.contains(text.0) => Some(r.rect),
                    _ => None,
                })
                .expect("the bubble's frame");
            // The caret: a filled rect of the colour, as tall as a row and thin.
            let caret = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.fill == red && r.rect.width() < 3.0 && r.rect.height() > 2.0 => Some(r.rect),
                    _ => None,
                })
                .expect("the caret is drawn");
            let tag = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with("Kim") => Some(t.pos),
                    _ => None,
                })
                .expect("the tag is drawn");
            (frame, text, caret, tag)
        };
        let (frame, (origin, galley), caret, tag) = send(None);
        assert!(galley.y > 2.0 * caret.height(), "wrapped to more than one row: {galley:?}, a row is {}", caret.height());
        assert!(caret.right() <= frame.right() + 0.5 && caret.left() >= frame.left(), "the caret {caret:?} in the bubble {frame:?}");
        assert!(tag.x <= frame.right(), "the tag at {tag:?} is off the box, whose right edge is {}", frame.right());
        let last_row_top = origin.y + galley.y - caret.height();
        assert!((caret.top() - last_row_top).abs() < 3.0, "the caret ends the text: at {} not {last_row_top}", caret.top());
        // `at` puts it in the text: the start is the first row.
        let (_, (origin, _), caret, _) = send(Some(0));
        assert!((caret.top() - origin.y).abs() < 3.0, "at 0 the caret is on the first row: {} from {}", caret.top(), origin.y);
    }

    /// A box sent too big is cut to its page (no white band across the view), and one cut to almost
    /// nothing falls back to the bubble under the caret.
    #[test]
    fn the_typing_bubble_stays_in_its_page() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 800)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        let page = h.state().views[0].page_screen_rect(0).expect("the page is on screen");
        let (sx, sy) = (page.width() / 600.0, page.height() / 800.0);
        let caret = serde_json::json!([[250.0, 720.0, 251.5, 720.0, 250.0, 700.0, 251.5, 700.0]]);
        let mut send = |b: serde_json::Value| {
            let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1",
                "pos": {"sel": {"quads": caret.clone()}, "box": b, "text": "BUBBLE-TEXT"}}]});
            *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
            h.run_steps(4);
            let shapes = &h.output().shapes;
            let at = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == "BUBBLE-TEXT" => Some(t.pos),
                    _ => None,
                })
                .expect("the bubble is drawn");
            let widest = shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.stroke.color == egui::Color32::from_rgb(255, 0, 0) && r.rect.contains(at) => Some(r.rect.width()),
                    _ => None,
                })
                .fold(0.0f32, f32::max);
            (at, widest)
        };
        let (at, widest) = send(serde_json::json!([-1.0e6, 700.0, 1.0e6, 720.0]));
        assert!(widest > 0.0 && widest <= page.width() + 8.5, "the bubble {widest} wide, the page {}", page.width());
        assert!((at.x - page.left()).abs() < 2.0, "the text at {at:?}, the page from {}", page.left());
        let (at, _) = send(serde_json::json!([100.0, 700.0, 100.2, 720.0]));
        let under = egui::pos2(page.left() + 250.0 * sx + 4.0, page.top() + (800.0 - 700.0) * sy + 6.0);
        assert!((at.x - under.x).abs() < 2.0 && (at.y - under.y).abs() < 2.0, "the text at {at:?}, under the caret {under:?}");
    }

    /// #186: the bubble of someone typing on a page's last line is drawn after every page, so the
    /// next page doesn't cover it.
    #[test]
    fn the_typing_bubble_is_drawn_over_the_next_page() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("c.pdf".into(), pdf_sized(&[(600, 120), (600, 120), (600, 120)])));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, cursors: true, ..Default::default() });
        h.run_steps(4);
        // A caret on the last line of page 1 (user space, from the bottom).
        let m = serde_json::json!({"cursors": [{"conn": 7, "name": "Kim", "color": "#ff0000", "role": "edit", "region": "page:1",
            "pos": {"sel": {"quads": [[100.0, 14.0, 101.5, 14.0, 100.0, 4.0, 101.5, 4.0]]}, "text": "BUBBLE-TEXT"}}]});
        *h.state().cursors_inbox.lock().unwrap() = Some(crate::remote_cursors::parse(&m));
        h.run_steps(4);
        let next = h.state().views[0].page_screen_rect(1).expect("the next page is on screen");
        let shapes = &h.output().shapes;
        let bubble =
            shapes.iter().position(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "BUBBLE-TEXT")).expect("the bubble is drawn");
        let covers_next = |c: &egui::epaint::ClippedShape| {
            let b = c.shape.visual_bounding_rect();
            b.is_finite() && b.contains_rect(next.shrink(1.0)) && b.area() < next.area() * 1.5
        };
        let last_next = shapes.iter().rposition(covers_next).expect("the next page is drawn");
        assert!(bubble > last_next, "bubble at {bubble}, the next page's last full shape at {last_next}");
    }

    #[test]
    fn keep_view_is_refused_while_a_document_has_unsaved_work() {
        let (mut h, _) = app(true);
        h.state().startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(3)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, ..Default::default() });
        h.run_steps(3);
        let id = h.state().views[0].id;
        assert!(h.state_mut().session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).is_ok());
        h.run_steps(2);
        let told: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = told.clone();
        h.state_mut().host_failed = Some(Box::new(move |e| sink.borrow_mut().push(e.to_string())));
        h.state().startup_inbox.lock().unwrap().push(("b.pdf".into(), pdf_pages(2)));
        h.state().ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { replace: true, keep_view: true, ..Default::default() });
        h.run_steps(3);
        assert_eq!(*told.borrow(), vec![crate::keep_view_refusal()], "the page hears the refusal once");
        assert_eq!(h.state().views.len(), 1);
        assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().info.pages.len(), 3, "the unsaved document is still there");
        assert!(h.state().first_dirty().is_some());
        assert!(crate::keep_view_refusal().starts_with("unsaved-changes: "), "the page matches on this lead");
    }

    #[test]
    fn huge_pixel_dimensions_are_refused_from_the_header_alone() {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, MAX_SIDE_PX + 1, 1);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::One);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![0u8; (MAX_SIDE_PX as usize + 1).div_ceil(8)]).unwrap();
        drop(w);
        assert!(validate("r", "n", out, 10.0, 10.0, "{}").unwrap_err().contains("too large"));
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 8192, 4096);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::One);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![0u8; 1024 * 4096]).unwrap();
        drop(w);
        assert!(validate("r", "n", out, 10.0, 10.0, "{}").unwrap_err().contains("too large"), "32 Mpx in all");
    }
    // ── signing in a sign box (`pdfcraft:sign-in-box`) ─────────────────────────────────────────

    use crate::host_annots::{AnnotCommand, AnnotEvent};

    type Heard = Rc<RefCell<Vec<AnnotEvent>>>;

    /// A document the page shares (`annotSync`, actor "alice"), with what both sides hear.
    fn shared_app() -> (Harness<'static, PdfCraftApp>, Rc<RefCell<Vec<StampEvent>>>, Heard) {
        shared_app_pages(1)
    }

    fn shared_app_pages(pages: usize) -> (Harness<'static, PdfCraftApp>, Rc<RefCell<Vec<StampEvent>>>, Heard) {
        let events: Rc<RefCell<Vec<StampEvent>>> = Rc::default();
        let heard: Heard = Rc::default();
        let (sink, listen) = (events.clone(), heard.clone());
        let mut app = PdfCraftApp::new();
        app.host_stamp = Some(Box::new(move |e| sink.borrow_mut().push(e.clone())));
        app.host_annots = Some(Box::new(move |e| listen.borrow_mut().push(e.clone())));
        app.ownership_inbox.lock().unwrap().push(pdfcraft_engine::Ownership { actor: Some("alice".into()), annot_sync: true, ..Default::default() });
        app.startup_inbox.lock().unwrap().push(("a.pdf".into(), pdf_pages(pages)));
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |_| app);
        harness.run_steps(4);
        (harness, events, heard)
    }

    /// A sign box another user (u-a) placed, as the server's list carries it.
    const REMOTE_BOX: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?><xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\"><fields /><annots><freetext page=\"0\" rect=\"20,200,200,260\" flags=\"print\" name=\"vb\" subject=\"reviewer\" date=\"D:20261026120000+09'00'\" creationdate=\"D:20261026120000+09'00'\" title=\"Ada\"><trn-custom-data bytes=\"{&quot;ppmSignRole&quot;:&quot;reviewer&quot;,&quot;authorId&quot;:&quot;u-a&quot;}\"/><contents>reviewer</contents><defaultappearance>0 0 0 rg /Helvetica 12 Tf</defaultappearance></freetext></annots></xfdf>";

    fn sign_in(id: &str, annot_id: &str) -> StampCommand {
        StampCommand::SignIn {
            id: id.into(),
            annot_id: annot_id.into(),
            page: 0,
            x: 20.0,
            y: 40.0,
            size: Some((90.0, 30.0)),
            name: "Signature".into(),
            bytes: png(),
            meta: "{\"signBoxId\":\"vb\"}".into(),
        }
    }

    /// The annotation count and the stamp's lock state on page 0.
    fn page_notes(h: &Harness<'static, PdfCraftApp>) -> Vec<(String, bool)> {
        let (_, doc) = h.state().active_ids().unwrap();
        h.state().session.get(doc).unwrap().info.annotations.iter().map(|a| (a.subtype.clone(), a.locked)).collect()
    }

    fn remote_box(h: &mut Harness<'static, PdfCraftApp>) {
        let item = pdfcraft_engine::RemoteAnnot { annot_id: "vb".into(), author_id: "u-a".into(), xfdf: REMOTE_BOX.into() };
        h.state().annot_inbox.lock().unwrap().push(AnnotCommand::Reset { items: vec![item], seq: 0 });
        h.run_steps(3);
    }

    /// Signing in someone else's sign box: the box goes, a sealed stamp takes its place, and the
    /// page hears both (the box's delete and the stamp's upsert) in `annots-changed`.
    #[test]
    fn signing_in_replaces_the_box_with_a_sealed_stamp_and_the_page_hears_both() {
        let (mut h, ev, heard) = shared_app();
        remote_box(&mut h);
        assert_eq!(page_notes(&h), vec![("FreeText".to_string(), false)]);
        heard.borrow_mut().clear();
        send(&mut h, sign_in("s1", "vb"));
        h.run_steps(3);
        assert_eq!(kinds(&ev), vec![placed("s1", 0)]);
        assert_eq!(page_notes(&h), vec![("Stamp".to_string(), true)], "the box is gone and the stamp is locked");
        let changes: Vec<_> = heard.borrow().iter().filter_map(|e| if let AnnotEvent::Changed { changes, .. } = e { Some(changes.clone()) } else { None }).collect();
        assert!(changes.iter().any(|c| c.deletes.contains(&"vb".to_string())), "the box's delete is sent: {changes:?}");
        assert!(changes.iter().any(|c| c.upserts.iter().any(|u| u.subtype.eq_ignore_ascii_case("stamp") && u.xfdf.contains("lockedcontents"))), "{changes:?}");
        assert!(
            !heard.borrow().iter().any(|e| matches!(e, AnnotEvent::SignBoxSelected { .. })),
            "nothing is selected, so no sign box is reported"
        );
        // The stamp is where it was asked, and it keeps the sign box's id in its metadata.
        let (_, doc) = h.state().active_ids().unwrap();
        let note = h.state().session.get(doc).unwrap().info.annotations[0].clone();
        assert_rect(note.rect.map(f64::from), [20.0, 230.0, 110.0, 260.0]);
    }

    /// Nothing is signed in a thing that is not a sign box, or not there; the document stays as it was.
    #[test]
    fn signing_in_something_else_is_refused() {
        let (mut h, ev, _) = shared_app();
        remote_box(&mut h);
        send(&mut h, sign_in("none", "nope"));
        // A stamp is not a sign box.
        send(&mut h, place("st", 0, 5.0, 5.0, Some((20.0, 20.0)), png()));
        let (_, doc) = h.state().active_ids().unwrap();
        let session = &h.state().session;
        let at = session.get(doc).unwrap().info.annotations.iter().find(|a| a.subtype == "Stamp").map(|a| (a.page, a.index)).expect("the stamp was placed");
        let stamp_id = session.get(doc).unwrap().annot_name_at(at.0, at.1).expect("the stamp has a name");
        send(&mut h, sign_in("stamp", &stamp_id));
        let events = ev.borrow();
        assert!(matches!(&events[0], StampEvent::Failed { id, .. } if id == "none"), "{events:?}");
        let for_stamp: Vec<_> = events.iter().filter(|e| matches!(e, StampEvent::Failed { id, .. } | StampEvent::Placed { id, .. } if id == "stamp")).collect();
        assert!(matches!(for_stamp.as_slice(), [StampEvent::Failed { .. }]), "exactly one failure for the stamp, no placement: {events:?}");
        drop(events);
        assert_eq!(page_notes(&h).iter().filter(|(t, _)| t == "Stamp").count(), 1, "no second stamp");
        assert!(page_notes(&h).iter().any(|(t, _)| t == "FreeText"), "the box is still there");
        // A box the user has locked is not signed in either.
        let locked = pdfcraft_engine::RemoteAnnot { annot_id: "vb".into(), author_id: "u-a".into(), xfdf: REMOTE_BOX.replace("flags=\"print\"", "flags=\"print,locked\"") };
        h.state().annot_inbox.lock().unwrap().push(AnnotCommand::Reset { items: vec![locked], seq: 0 });
        h.run_steps(3);
        assert!(page_notes(&h).iter().any(|(t, l)| t == "FreeText" && *l), "{:?}", page_notes(&h));
        ev.borrow_mut().clear();
        send(&mut h, sign_in("locked", "vb"));
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, .. }] if id == "locked"), "{:?}", ev.borrow());
    }

    /// A sign box on another page than the stamp is asked for is not signed in; the box stays.
    #[test]
    fn signing_in_a_box_on_another_page_is_refused() {
        let (mut h, ev, _) = shared_app_pages(2);
        remote_box(&mut h);
        ev.borrow_mut().clear();
        #[allow(clippy::unreachable)]
        let StampCommand::SignIn { id, annot_id, x, y, size, name, bytes, meta, .. } = sign_in("far", "vb") else { unreachable!() };
        send(&mut h, StampCommand::SignIn { id, annot_id, page: 1, x, y, size, name, bytes, meta });
        assert!(matches!(ev.borrow().as_slice(), [StampEvent::Failed { id, error }] if id == "far" && error.contains("another page")), "{:?}", ev.borrow());
        assert_eq!(page_notes(&h), vec![("FreeText".to_string(), false)], "the box is untouched");
    }

    /// The only deletion of someone else's annotation that reaches the page is a sign box a
    /// signature replaced: one the server itself takes away is not echoed back as a delete.
    #[test]
    fn another_users_annotation_taken_away_by_the_server_is_not_sent_as_a_delete() {
        let (mut h, _, heard) = shared_app();
        remote_box(&mut h);
        h.state().annot_inbox.lock().unwrap().push(AnnotCommand::Reset { items: vec![], seq: 1 });
        h.run_steps(3);
        assert!(page_notes(&h).is_empty(), "{:?}", page_notes(&h));
        let sent: Vec<_> = heard.borrow().iter().filter_map(|e| if let AnnotEvent::Changed { changes, .. } = e { Some(changes.deletes.clone()) } else { None }).flatten().collect();
        assert!(!sent.contains(&"vb".to_string()), "{sent:?}");
    }

    /// A sealed stamp: no move, resize, delete, unlock, text or status edit, from the user's side
    /// (`apply_edit`) or from the page's (`annots-apply`/`annots-reset`); undo and redo leave it.
    #[test]
    fn a_signature_cannot_be_changed_unlocked_deleted_or_undone() {
        use pdfcraft_engine::Edit;
        let (mut h, _, _) = shared_app();
        remote_box(&mut h);
        // An earlier edit that undo could otherwise reach back to.
        send(&mut h, place("st", 0, 150.0, 5.0, Some((20.0, 20.0)), png()));
        send(&mut h, sign_in("s1", "vb"));
        h.run_steps(3);
        let (_, doc) = h.state().active_ids().unwrap();
        let stamp = h
            .state()
            .session
            .get(doc)
            .unwrap()
            .info
            .annotations
            .iter()
            .find(|a| a.locked && a.subtype == "Stamp")
            .cloned()
            .expect("the signature");
        let (page, index) = (stamp.page, stamp.index);
        let nm = stamp.name.clone().expect("a name");
        let refused = [
            Edit::MoveAnnotation { page, index, dx: 5.0, dy: 5.0 },
            Edit::ResizeAnnotation { page, index, rect: [0.0, 0.0, 300.0, 300.0] },
            Edit::DeleteAnnotation { page, index },
            Edit::LockAnnotation { page, index, locked: false },
            Edit::SetAnnotationContents { page, index, text: "x".into() },
            Edit::ReplyToAnnotation { page, index, text: "hi".into(), author: "alice".into() },
            Edit::SetAnnotationStatus { page, index, state: pdfcraft_engine::ReviewState::Rejected, author: "alice".into() },
            Edit::MarkAnnotation { page, index, marked: true, author: "alice".into() },
        ];
        let before = h.state().session.save_bytes(doc).unwrap();
        for edit in refused {
            let label = format!("{edit:?}");
            assert!(h.state_mut().session.apply(doc, edit).is_err(), "{label} must be refused");
            assert!(!h.state_mut().apply_edit(Edit::DeleteAnnotation { page, index }));
        }
        assert_eq!(h.state().session.save_bytes(doc).unwrap(), before, "refused edits changed nothing");
        // The page's messages can neither replace it nor take it away (a reset without it included).
        let remote = pdfcraft_engine::RemoteAnnot { annot_id: nm.clone(), author_id: "u-a".into(), xfdf: REMOTE_BOX.replace("name=\"vb\"", &format!("name=\"{nm}\"")) };
        h.state_mut().session.annots_apply(doc, vec![remote], vec![nm.clone()]).unwrap();
        h.state_mut().session.annots_reset(doc, vec![]).unwrap();
        assert_eq!(page_notes(&h).iter().filter(|(t, l)| t == "Stamp" && *l).count(), 1, "the signature is still there");
        assert!(h.state().session.get(doc).unwrap().info.annotations.iter().all(|a| a.subtype == "Stamp"), "no box or copy came back");
        // History starts at the signature: undo and redo find nothing to undo.
        assert!(h.state_mut().session.undo(doc).is_err());
        assert!(h.state_mut().session.redo(doc).is_err());
        assert!(page_notes(&h).iter().any(|(t, l)| t == "Stamp" && *l));
    }

    /// A reply another user (u-b) put on the sign box `vb`, as the server's list could still carry it.
    const REMOTE_REPLY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?><xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\"><fields /><annots><text page=\"0\" rect=\"20,200,40,220\" flags=\"print,nozoom,norotate\" name=\"vr\" inreplyto=\"vb\" date=\"D:20261026120100+09'00'\" creationdate=\"D:20261026120100+09'00'\" title=\"Bob\"><contents>old reply</contents></text></annots></xfdf>";

    /// A sign box takes no reply, status or checkmark from this side (the server refuses them too).
    /// A reply that came from the server is shown all the same, and signing the box still works and
    /// leaves that reply exactly as it was: the server refuses deleting another user's reply.
    #[test]
    fn a_sign_box_refuses_replies_but_a_remote_one_does_not_block_signing() {
        use pdfcraft_engine::{Edit, ReviewState};
        let (mut h, ev, heard) = shared_app();
        remote_box(&mut h);
        let (_, doc) = h.state().active_ids().unwrap();
        let before = h.state().session.save_bytes(doc).unwrap();
        for edit in [
            Edit::ReplyToAnnotation { page: 0, index: 0, text: "hi".into(), author: "alice".into() },
            Edit::SetAnnotationStatus { page: 0, index: 0, state: ReviewState::Accepted, author: "alice".into() },
            Edit::MarkAnnotation { page: 0, index: 0, marked: true, author: "alice".into() },
        ] {
            let label = format!("{edit:?}");
            assert!(h.state_mut().session.apply(doc, edit).is_err(), "{label} must be refused on a sign box");
        }
        assert_eq!(h.state().session.save_bytes(doc).unwrap(), before, "refused edits changed nothing");
        // The server's list has a reply on the box: it is received and listed.
        let items = vec![
            pdfcraft_engine::RemoteAnnot { annot_id: "vb".into(), author_id: "u-a".into(), xfdf: REMOTE_BOX.into() },
            pdfcraft_engine::RemoteAnnot { annot_id: "vr".into(), author_id: "u-b".into(), xfdf: REMOTE_REPLY.into() },
        ];
        h.state().annot_inbox.lock().unwrap().push(AnnotCommand::Reset { items, seq: 1 });
        h.run_steps(3);
        assert_eq!(page_notes(&h).iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), vec!["FreeText", "Text"]);
        heard.borrow_mut().clear();
        send(&mut h, sign_in("s1", "vb"));
        h.run_steps(3);
        assert_eq!(kinds(&ev), vec![placed("s1", 0)], "signing is not blocked");
        // The box is gone, the reply stays untouched next to the sealed stamp.
        let notes = page_notes(&h);
        assert!(notes.iter().any(|(t, l)| t == "Stamp" && *l), "{notes:?}");
        assert!(notes.iter().any(|(t, _)| t == "Text"), "the old reply stays: {notes:?}");
        assert!(!notes.iter().any(|(t, _)| t == "FreeText"), "{notes:?}");
        let changes: Vec<_> = heard.borrow().iter().filter_map(|e| if let AnnotEvent::Changed { changes, .. } = e { Some(changes.clone()) } else { None }).collect();
        assert!(changes.iter().any(|c| c.deletes.contains(&"vb".to_string())), "{changes:?}");
        assert!(!changes.iter().any(|c| c.deletes.contains(&"vr".to_string())), "the other user's reply is never deleted: {changes:?}");
    }

    /// Saved and opened again, the signature is still locked and sealed; a locked copy keeps refusing.
    #[test]
    fn a_signature_stays_sealed_after_saving_and_reopening() {
        let (mut h, ev) = app(true);
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "b".into(), role: "r".into(), signer: None, label: "r 서명란".into(), size: None, page: None, at: None
            },
        );
        let (_, doc) = h.state().active_ids().unwrap();
        let index = h.state().session.get(doc).unwrap().info.annotations[0].index;
        let nm = h.state().session.get(doc).unwrap().annot_name_at(0, index).expect("the box has a name");
        send(&mut h, sign_in("s1", &nm));
        assert_eq!(kinds(&ev).last(), Some(&placed("s1", 0)), "{:?}", ev.borrow());
        let saved = h.state().session.save_bytes(doc).unwrap().as_ref().clone();
        assert!(saved.windows(8).any(|w| w == b"PpmStamp"), "stamp key");
        // The server reads the signature from this dictionary: /PpmStamp carries the meta JSON
        // (with signBoxId) and /F has Locked(128)|LockedContents(512), both in the same object.
        let text = String::from_utf8_lossy(&saved);
        let at = text.rfind("/PpmStamp").expect("stamp key in the saved file");
        let object_start = text[..at].rfind(" obj").expect("inside an object");
        let object_end = at + text[at..].find("endobj").expect("object end");
        let stamp = &text[object_start..object_end];
        assert!(stamp.contains("signBoxId") && stamp.contains("vb"), "meta JSON: {stamp}");
        let flags: i64 = stamp.split("/F ").nth(1).and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse().ok()).expect("/F");
        assert_eq!(flags & (128 | 512), 128 | 512, "Locked and LockedContents in /F={flags}");
        let reopened = h.state_mut().session.open_new("again.pdf", std::sync::Arc::new(saved)).unwrap_or_else(|e| panic!("{e}"));
        assert!(h.state().session.get(reopened).unwrap().info.annotations.iter().all(|a| a.subtype == "Stamp" && a.locked));
        let notes = h.state().session.get(reopened).unwrap().info.annotations.clone();
        assert_eq!(notes.len(), 1);
        let (page, index) = (notes[0].page, notes[0].index);
        use pdfcraft_engine::Edit;
        assert!(h.state_mut().session.apply(reopened, Edit::LockAnnotation { page, index, locked: false }).is_err());
        assert!(h.state_mut().session.apply(reopened, Edit::DeleteAnnotation { page, index }).is_err());
        assert!(h.state_mut().session.apply(reopened, Edit::MoveAnnotation { page, index, dx: 1.0, dy: 1.0 }).is_err());
    }

    /// `source`: a sign box the program adds (and selects) is reported as `api`; the user's own
    /// click on a box is `user`.
    #[test]
    fn a_sign_box_selection_is_api_when_the_program_chose_it_and_user_otherwise() {
        let (mut h, _, heard) = shared_app();
        send(
            &mut h,
            StampCommand::AddSignBox {
                id: "b1".into(), role: "r".into(), signer: None, label: "r 서명란".into(), size: None, page: None, at: None
            },
        );
        h.run_steps(3);
        let sources = |heard: &Heard| -> Vec<bool> {
            heard.borrow().iter().filter_map(|e| if let AnnotEvent::SignBoxSelected { from_api, .. } = e { Some(*from_api) } else { None }).collect()
        };
        assert_eq!(sources(&heard), vec![true], "added by the program");
        // The user picks something else, then the box again: those are theirs.
        let (i, doc) = h.state().active_ids().unwrap();
        let index = h.state().session.get(doc).unwrap().info.annotations[0].index;
        h.state_mut().views[i].comments.selected = None;
        h.run_steps(3);
        h.state_mut().views[i].comments.selected = Some((0, index));
        h.run_steps(3);
        assert_eq!(sources(&heard), vec![true, false]);
        // `annots-select` is the program's again.
        h.state_mut().views[i].comments.selected = None;
        h.run_steps(3);
        let nm = h.state().session.get(doc).unwrap().annot_name_at(0, index).unwrap();
        h.state().annot_inbox.lock().unwrap().push(AnnotCommand::Select { annot_id: nm, scroll: true, seq: Default::default() });
        h.run_steps(3);
        assert_eq!(sources(&heard), vec![true, false, true]);
    }

}
