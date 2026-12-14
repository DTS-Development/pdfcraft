//! Where the other people in a shared document are: the page each one has most in view, the line
//! they look at on it and the text or comment they have selected, as the parent page sends them
//! (`pdfcraft:collab-cursors`). This side also builds the same description of its own place for
//! `pdfcraft:collab-cursor`. Drawn on the pages (a coloured marker at the page edge, the selection
//! shaded, a name tag) and on the page thumbnails (a dot per person). Draw-only: nothing here takes
//! input.
//!
//! The parent supplies the name and colour (the same ones as its participant list); this side only
//! checks and draws them. A malformed entry is skipped, never an error.
//!
//! One room holds one document, so a person's place is a page of that document and nothing names
//! the document itself.
//!
//! While a paragraph (or added text) is being typed, the place is the caret on its line (the box,
//! for added text) and `pos.text` carries what the box holds so far: the others draw it in a bubble
//! under the name tag, which says "typing" (`pos.at`, the caret's index in the text, puts the caret and
//! the tag where it is typed at in this side's own wrap). It is never an edit (no change, no undo, no
//! `annotsChanged`); applying the paragraph sends the edit as usual and the place without the text,
//! Esc only the place. The parent sends the latest place at most every 100 ms and the server every
//! 50 ms, so each keystroke needs no spacing here.

use egui::{Align2, Color32, CornerRadius, Painter, Pos2, Rect, Stroke, pos2, vec2};
use pdfcraft_render::PageInfo;
use serde_json::{Value, json};

use crate::canvas::PageXform;
use crate::theme;

/// Most people drawn: a longer list is cut (a broken parent can't make a frame slow).
pub const MAX_CURSORS: usize = 200;
/// Most selection quadrilaterals taken from one person.
pub const MAX_QUADS: usize = 64;
/// Longest name drawn, in characters.
pub const MAX_NAME_CHARS: usize = 40;
/// The server drops a `pos` longer than 1024 UTF-16 units of JSON; the quads and typed text that
/// don't fit under this are left off.
const MAX_POS_CHARS: usize = 1000;
/// Longest typed text sent, in UTF-16 units of its JSON string (as in GridCraft). Text read from
/// the others is held to as many characters (a bound, not the server's measure).
pub const MAX_TYPING_UNITS: usize = 600;
/// The widest the bubble of typed text is drawn, and the tallest (in points of the screen).
const BUBBLE_WIDTH: f32 = 260.0;
const BUBBLE_HEIGHT: f32 = 120.0;
/// The sizes (pt) a typed text is drawn at from `pos.size`; another reads as none.
const MIN_SIZE: f64 = 1.0;
const MAX_SIZE: f64 = 500.0;
/// The most (pt) between the rows of a typed text from `pos.lead`; more, or less than [`MIN_SIZE`], reads as none.
const MAX_LEAD: f64 = 1000.0;
/// The size (pt) a text typed in a box is drawn at when none is sent (an older side).
const DEFAULT_SIZE: f64 = 12.0;
/// What the caret's index takes in the pos (`,"at":600`), held back from the text.
const AT_ROOM: usize = 10;
/// Name tags stacked on one spot before "+N".
const MAX_TAGS: usize = 4;
/// Grey for a colour that isn't `#rrggbb`.
const FALLBACK: [u8; 3] = [128, 128, 128];

/// One other connection's place in the document.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteCursor {
    pub conn: u64,
    pub name: String,
    pub color: [u8; 3],
    /// Only looking (role `view`): drawn with a dashed outline.
    pub view: bool,
    /// The page (0-based) the person has most in view.
    pub page: usize,
    /// The line looked at, from the top (0) to the bottom (1) of the page.
    pub y: Option<f32>,
    /// What is selected on that page, in user space (as `selection_quads` gives).
    pub quads: Vec<[f64; 8]>,
    /// What the person is typing (the whole box so far), while they type.
    pub typing: Option<String>,
    /// The box typed in (`[x0, y0, x1, y1]`, user space): the text is drawn over it.
    pub area: Option<[f64; 4]>,
    /// The size typed at (pt), with the box: the text is drawn at it at this side's zoom.
    pub size: Option<f64>,
    /// The distance (pt) between the rows typed in, with the box: the text's rows are drawn that far
    /// apart at this side's zoom (#190). None (an older side): egui's rows for the size.
    pub lead: Option<f64>,
    /// The caret's character index in `typing` (the end when not sent): where the text is typed at.
    pub at: Option<usize>,
}

/// This editor's own place, as it goes out in `collab-cursor`.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub page: usize,
    pub y: Option<f32>,
    pub quads: Vec<[f64; 8]>,
    /// What is typed so far, while a paragraph or added text is open.
    pub typing: Option<String>,
    /// The box typed in (`[x0, y0, x1, y1]`, user space), sent as `box`.
    pub area: Option<[f64; 4]>,
    /// The size typed at (pt), sent as `size` with the box.
    pub size: Option<f64>,
    /// The distance (pt) between the rows typed in, sent as `lead` with the box.
    pub lead: Option<f64>,
    /// The caret's character index in `typing`, sent as `at`: the others lay the text out in their own
    /// wrap, so where it is typed at is told by the text, not by where it stands on this side (#188).
    pub at: Option<usize>,
}

/// What is typed: the text, the caret's character index in it, the box it is typed in (user space), the
/// size it is typed at (pt) and the distance between its rows (pt).
pub type Typing<'a> = (&'a str, Option<usize>, Option<[f64; 4]>, Option<f64>, Option<f64>);

/// The length of `v` as the server measures it: UTF-16 units of its JSON.
fn units(v: &Value) -> usize {
    v.to_string().encode_utf16().count()
}

/// `s` without control characters other than line breaks and tabs, cut (at characters) so its JSON
/// string, without the quotes, is at most `room` UTF-16 units. A longer text keeps the part around
/// the caret `at` (a character index; the end when unknown), mostly what comes before it, with "…"
/// where it was cut: what is being typed is what the others see.
fn typing_text(s: &str, at: Option<usize>, room: usize) -> (String, Option<usize>) {
    let cost = |c: char| match c {
        '"' | '\\' | '\n' | '\t' => 2,
        c => c.len_utf16(),
    };
    let mut kept: Vec<char> = vec![];
    let mut caret = None;
    for (i, c) in s.chars().enumerate() {
        if at == Some(i) {
            caret = Some(kept.len());
        }
        if shown(c, true) {
            kept.push(c);
        }
    }
    if kept.iter().map(|c| cost(*c)).sum::<usize>() <= room {
        // An unknown caret stays unknown; one past the last character is the end.
        let at = at.map(|_| caret.unwrap_or(kept.len()));
        return (kept.into_iter().collect(), at);
    }
    let caret = caret.unwrap_or(kept.len());
    // Two "…". (`room` is far more than 2 here: the place has one quad at most while typing.)
    let room = room.saturating_sub(2);
    let (mut start, mut end, mut used) = (caret, caret, 0);
    // A little after the caret (the bubble shows its end), then before it, then after it again.
    for (limit, forward) in [(room / 10, true), (room, false), (room, true)] {
        loop {
            let next = if forward { kept.get(end) } else { start.checked_sub(1).map(|i| &kept[i]) };
            match next {
                Some(c) if used + cost(*c) <= limit => {
                    used += cost(*c);
                    if forward { end += 1 } else { start -= 1 }
                }
                _ => break,
            }
        }
    }
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&kept[start..end]);
    if end < kept.len() {
        out.push('…');
    }
    // The caret in what is kept, after the "…" that may come first.
    (out, Some(caret - start + usize::from(start > 0)))
}

fn round(v: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (v * k).round() / k
}

/// What the place last reported was made from (see `report_place`): a frame where none of it changed makes none.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlaceFrom {
    page: usize,
    y: Option<f32>,
    quads: Vec<[f64; 8]>,
    text: Option<String>,
    at: Option<usize>,
    area: Option<[f64; 4]>,
    size: Option<f64>,
    lead: Option<f64>,
}

/// Where a paragraph or added text was last typed in (page, line, caret) and how the view stood then
/// (`at`): after it closes this stays the place, without the text, until the view moves (#188).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    at: ViewAt,
    page: usize,
    y: Option<f32>,
    quads: Vec<[f64; 8]>,
}

/// The shown document, its page most in view and the line at the top (a fraction of the page).
type ViewAt = (pdfcraft_engine::DocId, usize, Option<f32>);

/// How far (a fraction of the page) the line at the top may move and the view still be where it was
/// typed in: the frame an editor closes on may move the layout by a hair, and a rounding edge must not
/// let that count as a scroll.
const HELD_SLACK: f32 = 0.01;

/// Whether the view stands at `b` as it did at `a` (see [`HELD_SLACK`]).
fn same_view(a: &ViewAt, b: &ViewAt) -> bool {
    a.0 == b.0
        && a.1 == b.1
        && match (a.2, b.2) {
            (Some(x), Some(y)) => (x - y).abs() <= HELD_SLACK,
            (x, y) => x == y,
        }
}

/// A frame's place as [`Held`] keeps it (page, line, quads) and whether it is typing.
type Snap = (usize, Option<f32>, Vec<[f64; 8]>, bool);

#[cfg(test)]
thread_local! {
    /// How many places [`Place::new`] made on this thread (to see a frame that changes nothing makes none).
    pub(crate) static PLACES_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Place {
    /// The place of the page `page` seen from `y` (a fraction of the page height, held to 0..=1 and
    /// to whole percents so a slow scroll doesn't make a message for every pixel) with `quads` selected
    /// and, while a box is typed in, its text, the caret's character index in it and the box.
    pub fn new(page: usize, y: Option<f32>, quads: &[[f64; 8]], typing: Option<Typing>) -> Self {
        #[cfg(test)]
        PLACES_MADE.with(|n| n.set(n.get() + 1));
        let y = y.filter(|y| y.is_finite()).map(|y| (f64::from(y).clamp(0.0, 1.0) * 100.0).round() as f32 / 100.0);
        let area = typing.and_then(|t| t.2).map(|b| b.map(|v| round(v, 1)));
        let size = typing.and_then(|t| t.3).filter(|_| area.is_some()).filter(|v| v.is_finite()).map(|v| round(v, 1));
        let lead = typing.and_then(|t| t.4).filter(|_| area.is_some()).filter(|v| v.is_finite()).map(|v| round(v, 1));
        let mut place = Place { page, y, quads: vec![], typing: None, area, size, lead, at: None };
        // What the server would drop is cut here instead: the quads that fit, from the front, counted
        // once (each one's own length and a comma) on top of the pos without any (the box included),
        // then as much of the text as the rest holds.
        let mut room = MAX_POS_CHARS.saturating_sub(units(&place.pos()) + "\"sel\":{\"quads\":[]},".len());
        for q in quads.iter().take(MAX_QUADS) {
            let q = q.map(|v| round(v, 1));
            let cost = units(&json!(q)) + 1;
            if cost > room {
                break;
            }
            room -= cost;
            place.quads.push(q);
        }
        if let Some((t, at, ..)) = typing {
            // `,"at":600` is held back for the caret's index, which goes with the text.
            let (text, caret) = typing_text(t, at, room.saturating_sub(",\"text\":\"\"".len() + AT_ROOM).min(MAX_TYPING_UNITS - 2));
            place.typing = Some(text);
            place.at = caret;
        }
        place
    }

    /// `page:<n>`, n from 1.
    pub fn region(&self) -> String {
        format!("page:{}", self.page + 1)
    }

    pub fn pos(&self) -> Value {
        let mut pos = serde_json::Map::new();
        if let Some(y) = self.y {
            pos.insert("y".into(), json!(round(f64::from(y), 2)));
        }
        if !self.quads.is_empty() {
            pos.insert("sel".into(), json!({ "quads": self.quads }));
        }
        if let Some(b) = self.area {
            pos.insert("box".into(), json!(b));
        }
        if let Some(v) = self.size {
            pos.insert("size".into(), json!(v));
        }
        if let Some(v) = self.lead {
            pos.insert("lead".into(), json!(v));
        }
        if let Some(t) = &self.typing {
            pos.insert("text".into(), json!(t));
            if let Some(a) = self.at {
                pos.insert("at".into(), json!(a));
            }
        }
        Value::Object(pos)
    }
}

/// A character drawn from a name or typed text: no control characters (line breaks and tabs are
/// kept in typed text) and none of the invisible format characters (Unicode Cf) that turn the
/// direction of the text around or take no room (bidi marks, embeddings, overrides and isolates,
/// zero-width spaces and joiners, soft hyphens, BOMs, tags).
fn shown(c: char, typed: bool) -> bool {
    let format = matches!(c as u32,
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F);
    !format && (!c.is_control() || typed && matches!(c, '\n' | '\t'))
}

/// `#rrggbb` as bytes.
fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// The people in a `collab-cursors` message that have a page position (`page:<n>`), in order.
/// Entries of another region or in a shape that can't be read are left out; the rest are kept.
pub fn parse(m: &Value) -> Vec<RemoteCursor> {
    let Some(list) = m.get("cursors").and_then(Value::as_array) else { return vec![] };
    list.iter().take(MAX_CURSORS).filter_map(parse_one).collect()
}

fn parse_one(c: &Value) -> Option<RemoteCursor> {
    let page = c.get("region")?.as_str()?.strip_prefix("page:")?.parse::<usize>().ok()?.checked_sub(1)?;
    let conn = c.get("conn")?.as_u64()?;
    let name: String =
        c.get("name").and_then(Value::as_str).unwrap_or_default().chars().filter(|ch| shown(*ch, false)).take(MAX_NAME_CHARS).collect();
    let color = c.get("color").and_then(Value::as_str).and_then(parse_color).unwrap_or(FALLBACK);
    let view = c.get("role").and_then(Value::as_str) == Some("view");
    let pos = c.get("pos");
    let y = pos.and_then(|p| p.get("y")).and_then(Value::as_f64).filter(|y| y.is_finite()).map(|y| y.clamp(0.0, 1.0) as f32);
    let quads = pos
        .and_then(|p| p.get("sel"))
        .and_then(|s| s.get("quads"))
        .and_then(Value::as_array)
        .map(|a| a.iter().take(MAX_QUADS).filter_map(parse_quad).collect())
        .unwrap_or_default();
    // Someone who may only look can't type: such a text comes only from a changed client, and is
    // not drawn on the others' pages.
    let typing: Option<String> = pos
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
        .filter(|_| !view)
        .map(|t| t.chars().filter(|ch| shown(*ch, true)).take(MAX_TYPING_UNITS).collect());
    let area = pos.and_then(|p| p.get("box")).and_then(parse_box).filter(|_| !view);
    // The size goes with the box; one that isn't a size a text is set at reads as none.
    let size = pos.and_then(|p| p.get("size")).and_then(Value::as_f64).filter(|v| (MIN_SIZE..=MAX_SIZE).contains(v) && area.is_some());
    // So does the rows' distance.
    let lead = pos.and_then(|p| p.get("lead")).and_then(Value::as_f64).filter(|v| (MIN_SIZE..=MAX_LEAD).contains(v) && area.is_some());
    // The caret's index goes with the text; one past it reads as the end (drawn so by the bubble).
    // Only with a text (a viewer's is left out with it); a whole number, held to the text's length.
    let at = typing.as_ref().and_then(|t| {
        let a = pos.and_then(|p| p.get("at")).and_then(Value::as_u64)?;
        Some(a.min(t.chars().count() as u64) as usize)
    });
    Some(RemoteCursor { conn, name, color, view, page, y, quads, typing, area, size, lead, at })
}

/// Four finite numbers (`[x0, y0, x1, y1]`), or nothing.
fn parse_box(v: &Value) -> Option<[f64; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    let mut b = [0.0; 4];
    for (slot, n) in b.iter_mut().zip(a) {
        *slot = n.as_f64().filter(|n| n.is_finite())?;
    }
    Some(b)
}

/// Eight finite numbers, or nothing.
fn parse_quad(v: &Value) -> Option<[f64; 8]> {
    let a = v.as_array().filter(|a| a.len() == 8)?;
    let mut q = [0.0; 8];
    for (slot, n) in q.iter_mut().zip(a) {
        *slot = n.as_f64().filter(|n| n.is_finite())?;
    }
    Some(q)
}

fn color(c: &RemoteCursor, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.color[0], c.color[1], c.color[2], alpha)
}

/// Black or white, whichever reads on `c`.
fn on(c: [u8; 3]) -> Color32 {
    let l = 0.299 * f32::from(c[0]) + 0.587 * f32::from(c[1]) + 0.114 * f32::from(c[2]);
    if l > 150.0 { Color32::BLACK } else { Color32::WHITE }
}

/// The people who have page `page` in view.
pub fn on_page(all: &[RemoteCursor], page: usize) -> impl Iterator<Item = &RemoteCursor> {
    all.iter().filter(move |c| c.page == page)
}

/// A quadrilateral in user space as the rectangle it covers in view space (points from the page's
/// top left), or `None` for one that isn't finite or lies off the page.
pub fn quad_view_rect(p: &PageInfo, q: &[f64; 8]) -> Option<[f32; 4]> {
    if q.iter().any(|v| !v.is_finite() || v.abs() > 1.0e7) {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for i in 0..4 {
        let [x, y] = p.user_to_view(q[2 * i] as f32, q[2 * i + 1] as f32);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    // Wholly outside the page: the other copy of the document is not this one (or this page moved).
    let off = x1 < 0.0 || y1 < 0.0 || x0 > p.width || y0 > p.height;
    (x1 > x0 && y1 > y0 && !off).then_some([x0, y0, x1, y1])
}

/// A name tag whose bottom-left corner is at `at`; `row` stacks tags that share a spot upward.
/// `typing` (the word, in the interface language) follows the name while the person types.
fn tag(p: &Painter, at: Pos2, c: &RemoteCursor, row: usize, typing: &str) {
    let label = c.typing.is_some().then_some(typing);
    tag_of(p, at, &c.name, c.color, c.view, label, row);
}

/// [`tag`] from the parts of a person it is made of; `typing` is the word after the name, while they type.
fn tag_of(p: &Painter, at: Pos2, name: &str, c: [u8; 3], view: bool, typing: Option<&str>, row: usize) {
    let name = if name.is_empty() { "?" } else { name };
    let text = match typing {
        Some(typing) => format!("{name} · {typing}"),
        None => name.to_string(),
    };
    let galley = p.layout_no_wrap(text, theme::medium(11.0), on(c));
    let size = galley.size() + vec2(8.0, 4.0);
    let r = Rect::from_min_size(pos2(at.x, at.y - size.y * (row as f32 + 1.0)), size);
    p.rect_filled(r, CornerRadius::same(3), Color32::from_rgb(c[0], c[1], c[2]));
    if view {
        // A viewer's tag has a dashed border (no icon): it is told apart from an editor's by shape.
        let b = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        p.extend(egui::Shape::dashed_line(&b, Stroke::new(1.0, on(c)), 3.0, 2.0));
    }
    p.galley(r.min + vec2(4.0, 2.0), galley, on(c));
}

/// The smallest a typed-in box is drawn over, on screen; a smaller one draws under the caret.
const MIN_BOX: f32 = 4.0;

/// What someone types, to be drawn once every page is (a bubble on a page's last line runs over the
/// next page, which would otherwise cover it).
#[derive(Clone, Debug, PartialEq)]
pub struct Bubble {
    /// Where the text starts, on screen (the bubble's frame is around it, or is the box).
    pub at: Pos2,
    /// The box typed in, on screen (its size): the bubble is the box, the text wrapped to it.
    /// `None`: a [`BUBBLE_WIDTH`] bubble under the caret.
    pub area: Option<egui::Vec2>,
    /// The text's size, on screen.
    pub font: f32,
    /// The distance between the text's rows, on screen; `None`: egui's for the size.
    pub line: Option<f32>,
    pub color: [u8; 3],
    pub text: String,
    /// Who types, for the caret and name tag drawn where the text is typed at: over a box this is the
    /// text as this side wraps it, which only the bubble knows (a place sent as a line's end on the
    /// other side would stand off the box once wrapped narrower). `None`: the tag is at the place.
    pub who: Option<Who>,
}

/// A person typing in a bubble over a box.
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    pub name: String,
    /// The word after the name ("typing").
    pub typing: String,
    /// The caret's character index in the text; `None` (an older side): the end.
    pub at: Option<usize>,
}

/// The typed text in `bubbles`, each on white in its person's colour's frame: over the box typed in,
/// wrapped to its width and as tall as the text (up to the box, or [`BUBBLE_HEIGHT`] for a small box:
/// a box sent page-sized with a short text covers only that text's lines), else under the caret, wrapped to
/// [`BUBBLE_WIDTH`]. A text taller than the bubble shows its end (the text sent is mostly what comes
/// before the caret). A draw, not an editor.
pub fn paint_bubbles(p: &Painter, bubbles: &[Bubble]) {
    // Tags per spot, as in `paint_on_page`: those that share a caret stack.
    let mut spots: Vec<((i32, i32), usize)> = vec![];
    for b in bubbles {
        let frame = Color32::from_rgb(b.color[0], b.color[1], b.color[2]);
        let (wrap, max_height, pad) = match b.area {
            Some(a) => (a.x.max(1.0), BUBBLE_HEIGHT.max(a.y), egui::Vec2::ZERO),
            None => (BUBBLE_WIDTH, BUBBLE_HEIGHT, vec2(4.0, 3.0)),
        };
        // The face the paragraph editor draws in (regular), not the interface's medium; its rows as far
        // apart as the sender's editor sets them, when sent.
        let mut job = egui::text::LayoutJob::simple(b.text.clone(), egui::FontId::proportional(b.font), Color32::BLACK, wrap);
        job.sections[0].format.line_height = b.line;
        let mut galley = p.layout_job(job);
        if let Some(line) = b.line {
            pitch_rows(&mut galley, line);
        }
        let mut size = galley.size().min(vec2(wrap, max_height));
        if let Some(a) = b.area {
            size.x = a.x;
        }
        let r = Rect::from_min_size(b.at - pad, size + 2.0 * pad);
        p.rect_filled(r, CornerRadius::same(4), Color32::WHITE);
        p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.5, frame), egui::StrokeKind::Inside);
        let hidden = (galley.size().y - size.y).max(0.0);
        let clip = if b.area.is_some() { r } else { r.shrink(2.0) };
        let origin = b.at - vec2(0.0, hidden);
        // Where the text is typed at, in this side's wrap: the caret and, above it, the name tag.
        let caret = b.who.as_ref().map(|w| {
            let chars = b.text.chars().count();
            let c = galley.pos_from_cursor(egui::text::CCursor::new(w.at.map_or(chars, |a| a.min(chars)))).translate(origin.to_vec2());
            // A caret that has scrolled out of a tall text's bubble stays at its top, as a tag.
            let shown = c.top() >= r.top() - 1.0 && c.bottom() <= r.bottom() + 1.0;
            (w, shown.then(|| Rect::from_min_max(pos2(c.left().min(r.right() - 2.0), c.top()), pos2(c.left().min(r.right() - 2.0) + 2.0, c.bottom()))))
        });
        p.with_clip_rect(clip.intersect(p.clip_rect())).galley(origin, galley, Color32::BLACK);
        if let Some((w, c)) = caret {
            if let Some(c) = c {
                p.rect_filled(c, CornerRadius::same(1), frame);
            }
            let at = c.map_or(r.left_top(), |c| c.left_top());
            let key = (at.x.round() as i32, at.y.round() as i32);
            let n = match spots.iter_mut().find(|(k, _)| *k == key) {
                Some(s) => {
                    s.1 += 1;
                    s.1 - 1
                }
                None => {
                    spots.push((key, 1));
                    0
                }
            };
            if n < MAX_TAGS {
                tag_of(p, at, &w.name, b.color, false, Some(&w.typing), n);
            } else if n == MAX_TAGS {
                p.text(pos2(at.x, at.y - 16.0 * (MAX_TAGS as f32 + 1.0)), Align2::LEFT_BOTTOM, "+", theme::medium(11.0), Color32::GRAY);
            }
        }
    }
}

/// Sets row `i` at `i` times `line` under the first: egui rounds each row's height to whole pixels and
/// stacks them, so a 7.5 px pitch (at 25%) made 7 px rows and the rows below fell further and further
/// from the source's (#190). Only the rows' places change: each row keeps egui's height (rounded), which
/// the caret's height is.
fn pitch_rows(galley: &mut std::sync::Arc<egui::Galley>, line: f32) {
    let g = std::sync::Arc::make_mut(galley);
    let Some(top) = g.rows.first().map(|r| r.pos.y) else { return };
    let mut meshes = Rect::NOTHING;
    for (i, placed) in g.rows.iter_mut().enumerate() {
        placed.pos.y = top + i as f32 * line;
        meshes = meshes.union(placed.row.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
    }
    g.rect.max.y = top + g.rows.len() as f32 * line;
    g.mesh_bounds = meshes;
}

/// The bubble for what `c` types, drawn over the box typed in, where its text is, cut to its page (a
/// box sent too big would cover the view). No box (an older side) or one cut to almost nothing: under
/// the caret (`r`, the place on screen).
fn typed_bubble(c: &RemoteCursor, text: &str, xf: &PageXform, info: &PageInfo, r: Rect, typing: &str) -> Bubble {
    let shown = c.area.and_then(|b @ [x0, y0, x1, y1]| {
        let whole = xf.view_rect(quad_view_rect(info, &[x0, y1, x1, y1, x0, y0, x1, y0])?);
        Some((b, whole, whole.intersect(xf.rect)))
    });
    match shown.filter(|(_, _, a)| a.width() >= MIN_BOX && a.height() >= MIN_BOX) {
        Some(([x0, _, x1, _], whole, a)) => {
            // This side's zoom, as its own paragraph editor finds it: the box on screen over the box in
            // user space. The sender's zoom plays no part.
            let scale = whole.width() / (x1 - x0).abs().max(0.01) as f32;
            let font = (c.size.unwrap_or(DEFAULT_SIZE) as f32 * scale).clamp(1.0, 300.0);
            // Never closer than the text's size: one size drawn for the whole text (a 28 pt title row
            // being typed) at the body rows' pitch (22 pt) would overlap its rows.
            let line = c.lead.map(|v| (v as f32 * scale).clamp(1.0, 600.0).max(font));
            let who = Who { name: c.name.clone(), typing: typing.to_string(), at: c.at };
            Bubble { at: a.left_top(), area: Some(a.size()), font, line, color: c.color, text: text.to_string(), who: Some(who) }
        }
        None => {
            Bubble { at: r.left_bottom() + vec2(4.0, 6.0), area: None, font: 12.0, line: None, color: c.color, text: text.to_string(), who: None }
        }
    }
}

/// What the other people have on page `page`: their selections shaded, a triangle at the page's left
/// edge on the line each looks at, and a name tag where each is (at the selection, else by the
/// triangle). Tags that share a spot stack, [`MAX_TAGS`] of them, then "+N". While someone types, the
/// place (their caret) is outlined, the tag says `typing` and what they type goes to `bubbles`, to be
/// drawn under it by [`paint_bubbles`] once every page is. Draws only inside `clip`.
#[allow(clippy::too_many_arguments)]
pub fn paint_on_page(
    p: &Painter,
    clip: Rect,
    xf: &PageXform,
    info: &PageInfo,
    page: usize,
    all: &[RemoteCursor],
    typing: &str,
    bubbles: &mut Vec<Bubble>,
) {
    // Tags per spot: (the spot's rounded corner, how many are there).
    let mut spots: Vec<((i32, i32), usize)> = vec![];
    let mut put = |p: &Painter, at: Pos2, c: &RemoteCursor| {
        let key = (at.x.round() as i32, at.y.round() as i32);
        let n = match spots.iter_mut().find(|(k, _)| *k == key) {
            Some(s) => {
                s.1 += 1;
                s.1 - 1
            }
            None => {
                spots.push((key, 1));
                0
            }
        };
        if n < MAX_TAGS {
            tag(p, at, c, n, typing);
        } else if n == MAX_TAGS {
            p.text(pos2(at.x, at.y - 16.0 * (MAX_TAGS as f32 + 1.0)), Align2::LEFT_BOTTOM, "+", theme::medium(11.0), Color32::GRAY);
        }
    };
    for c in on_page(all, page) {
        let mut anchored = false;
        for q in &c.quads {
            let Some(g) = quad_view_rect(info, q) else { continue };
            let r = xf.view_rect(g);
            if !r.intersects(clip) {
                continue;
            }
            let mut bubble =
                if anchored { None } else { c.typing.as_deref().filter(|t| !t.is_empty()).map(|t| typed_bubble(c, t, xf, info, r, typing)) };
            // Over a box the bubble draws the caret and the tag too, where the text is typed at in its own
            // wrap; the place on this side's page (a line's end on the other side's) isn't drawn (#188).
            if let Some(b) = bubble.take_if(|b| b.area.is_some()) {
                anchored = true;
                bubbles.push(b);
                continue;
            }
            p.rect_filled(r, CornerRadius::same(1), color(c, 56));
            if c.typing.is_some() {
                p.rect_stroke(r, CornerRadius::same(1), Stroke::new(1.5, color(c, 255)), egui::StrokeKind::Inside);
            } else if c.view {
                p.rect_stroke(r, CornerRadius::same(1), Stroke::new(1.0, color(c, 200)), egui::StrokeKind::Inside);
            }
            if !anchored {
                anchored = true;
                put(p, r.left_top(), c);
                bubbles.extend(bubble);
            }
        }
        // The line looked at: a triangle on the page's left edge (or at the top when no line is known).
        let at = pos2(xf.rect.left(), xf.rect.top() + c.y.unwrap_or(0.0) * xf.rect.height());
        if clip.expand2(vec2(12.0, 0.0)).contains(at) {
            let tri = vec![at, at + vec2(-9.0, -6.0), at + vec2(-9.0, 6.0)];
            p.add(egui::Shape::convex_polygon(tri, color(c, 255), Stroke::new(1.0, Color32::WHITE)));
            if !anchored {
                put(p, at + vec2(4.0, 0.0), c);
            }
        }
    }
}

/// A coloured dot per person on page `page` along the bottom-right edge of its thumbnail `img` (at
/// most [`MAX_TAGS`], then "+N"). The names, for the thumbnail's tooltip, come back.
pub fn paint_on_thumb(p: &Painter, img: Rect, all: &[RemoteCursor], page: usize) -> Option<String> {
    let here: Vec<&RemoteCursor> = on_page(all, page).collect();
    if here.is_empty() {
        return None;
    }
    for (i, c) in here.iter().take(MAX_TAGS).enumerate() {
        let at = pos2(img.right() - 8.0 - 12.0 * i as f32, img.bottom() - 8.0);
        p.circle(at, 5.0, color(c, 255), Stroke::new(1.5, Color32::WHITE));
        if c.view {
            p.circle_stroke(at, 7.0, Stroke::new(1.0, color(c, 255)));
        }
    }
    if here.len() > MAX_TAGS {
        p.text(pos2(img.right() - 8.0 - 12.0 * MAX_TAGS as f32, img.bottom() - 8.0), Align2::RIGHT_CENTER, format!("+{}", here.len() - MAX_TAGS), theme::medium(10.0), Color32::GRAY);
    }
    Some(here.iter().map(|c| if c.name.is_empty() { "?" } else { c.name.as_str() }).collect::<Vec<_>>().join(", "))
}

impl crate::PdfCraftApp {
    /// Once a frame: take the page's latest list of other people's places (kept only for a file opened
    /// with `cursors`), hand it to the tabs, and tell the page where this editor is if that changed.
    pub(crate) fn host_cursors_tick(&mut self) {
        let heard = self.cursors_inbox.lock().ok().and_then(|mut q| q.take());
        if self.host_cursors {
            if let Some(list) = heard {
                self.remote_cursors = std::sync::Arc::new(list);
            }
            for v in &mut self.views {
                if !std::sync::Arc::ptr_eq(&v.remote_cursors, &self.remote_cursors) {
                    v.remote_cursors = self.remote_cursors.clone();
                }
            }
        }
        if !self.host_cursors || self.host_cursor.is_none() {
            return;
        }
        // The place is made again (its text cut, its JSON measured) only when what it is made of changed.
        let from = self.place_from();
        // Only while typing or with a place held: what holding it needs, owned.
        let snap = (self.host_cursor_held.is_some() || from.as_ref().is_some_and(|f| f.3.is_some()))
            .then(|| from.as_ref().map(|(page, y, quads, typing)| (*page, *y, quads.clone(), typing.is_some())))
            .flatten();
        let same = match (&self.host_cursor_from, &from) {
            (Some(Some(k)), Some((page, y, quads, typing))) => {
                k.page == *page
                    && k.y == *y
                    && k.quads == *quads
                    && k.text.as_deref() == typing.map(|t| t.0)
                    && k.at == typing.and_then(|t| t.1)
                    && k.area == typing.and_then(|t| t.2)
                    && k.size == typing.and_then(|t| t.3)
                    && k.lead == typing.and_then(|t| t.4)
            }
            (Some(None), None) => true,
            _ => false,
        };
        if same {
            self.hold_place(snap);
            return;
        }
        let place = from.as_ref().map(|(page, y, quads, typing)| Place::new(*page, *y, quads, *typing));
        let key = from.map(|(page, y, quads, typing)| PlaceFrom {
            page,
            y,
            quads,
            text: typing.map(|t| t.0.to_string()),
            at: typing.and_then(|t| t.1),
            area: typing.and_then(|t| t.2),
            size: typing.and_then(|t| t.3),
            lead: typing.and_then(|t| t.4),
        });
        self.host_cursor_from = Some(key);
        self.hold_place(snap);
        if self.host_cursor_last.as_ref() == Some(&place) {
            return;
        }
        if let Some(report) = self.host_cursor.as_mut() {
            match &place {
                Some(p) => report(Some((&p.region(), &p.pos()))),
                None => report(None),
            }
        }
        self.host_cursor_last = Some(place);
    }

    /// The shown document and how its view stands, as [`Held`] keeps it.
    fn view_at(&self) -> Option<ViewAt> {
        let v = self.active.and_then(|i| self.views.get(i))?;
        Some((v.id, v.current, v.view_y))
    }

    /// Keep the place typed at (`snap` is this frame's, with whether it is typing) while typing; after,
    /// keep it while it is still the place (the view hasn't moved, nothing is selected), else let it go.
    fn hold_place(&mut self, snap: Option<Snap>) {
        let at = self.view_at();
        self.host_cursor_held = match (snap, at) {
            (Some((page, y, quads, true)), Some(at)) => Some(Held { at, page, y, quads }),
            (Some((page, y, quads, false)), _) => {
                self.host_cursor_held.take().filter(|h| at.is_some_and(|at| same_view(&h.at, &at)) && h.page == page && h.y == y && h.quads == quads)
            }
            _ => None,
        };
    }

    /// The page the shown document has most in view, the line at its top and the selected text or
    /// comment when that is on the same page. While a paragraph or added text is typed in, its page,
    /// the caret (the box, for added text) and what it holds instead; once it closes, the same page,
    /// line and caret without the text until the view moves or something is selected. `None` while no
    /// document is shown.
    #[cfg(test)]
    pub(crate) fn own_place(&self) -> Option<Place> {
        self.place_from().map(|(page, y, quads, typing)| Place::new(page, y, &quads, typing))
    }

    /// What [`Self::own_place`] is made from: the page, the line, the quads and the text typed with the caret.
    #[allow(clippy::type_complexity)]
    fn place_from(&self) -> Option<(usize, Option<f32>, Vec<[f64; 8]>, Option<Typing<'_>>)> {
        let view = self.active.and_then(|i| self.views.get(i))?;
        let info = &self.session.get(view.id)?.info;
        let last = info.pages.len().checked_sub(1)?;
        let typing = match (&view.line_editor, &view.content.draft) {
            (Some(ed), _) if ed.page <= last => {
                Some((ed.page, ed.place_box(), ed.text.as_str(), ed.caret_at, ed.source_box(), ed.caret_size(), ed.row_pitch()))
            }
            (None, Some(d)) if d.page <= last => {
                // Display space (from the page's bottom left, as shown) to user space.
                let p = &info.pages[d.page];
                let h = f64::from(p.height);
                let (a, b) = (p.view_to_user(d.rect[0] as f32, (h - d.rect[3]) as f32), p.view_to_user(d.rect[2] as f32, (h - d.rect[1]) as f32));
                let r = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])].map(f64::from);
                Some((d.page, r, d.text.as_str(), None, r, d.style.size, None))
            }
            _ => None,
        };
        if let Some((page, [x0, y0, x1, y1], text, at, area, size, lead)) = typing {
            let q = [x0, y1, x1, y1, x0, y0, x1, y0];
            let y = quad_view_rect(&info.pages[page], &q).map(|g| g[1] / info.pages[page].height.max(1.0));
            return Some((page, y, vec![q], Some((text, at, Some(area), Some(size), lead))));
        }
        // Just after typing: still where it was typed, until the view moves or something is selected.
        if let Some(h) = self.host_cursor_held.as_ref().filter(|h| h.page <= last && self.view_at().is_some_and(|at| same_view(&h.at, &at)))
            && view.selection_quads(info).is_none()
            && view.comments.selected.is_none()
        {
            return Some((h.page, h.y, h.quads.clone(), None));
        }
        let page = view.current.min(last);
        let mut quads: Vec<[f64; 8]> = vec![];
        if let Some((sel_page, q)) = view.selection_quads(info) {
            if sel_page == page {
                quads = q;
            }
        } else if let Some((ap, ai)) = view.comments.selected.filter(|(ap, _)| *ap == page)
            && let Some(a) = info.annotations.iter().find(|a| a.page == ap && a.index == ai)
        {
            quads = if a.quads.is_empty() {
                let [x0, y0, x1, y1] = a.rect;
                vec![[x0, y1, x1, y1, x0, y0, x1, y0].map(f64::from)]
            } else {
                a.quads.iter().map(|q| q.map(f64::from)).collect()
            };
        }
        Some((page, view.view_y, quads, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(conn: u64, region: &str, pos: Value) -> Value {
        json!({"conn": conn, "user": "u", "name": "Kim", "color": "#ff8800", "role": "edit", "region": region, "pos": pos})
    }

    fn page() -> PageInfo {
        PageInfo { width: 600.0, height: 800.0, label: "1".into(), crop: [0.0, 0.0, 600.0, 800.0], rotation: 0 }
    }

    #[test]
    fn reads_page_positions_and_skips_the_rest() {
        let q = [10.0, 700.0, 110.0, 700.0, 10.0, 680.0, 110.0, 680.0];
        let m = json!({"cursors": [
            entry(1, "page:3", json!({"y": 0.25, "sel": {"quads": [q]}})),
            entry(2, "doc", json!({})),
            entry(3, "page:x", json!({})),
            entry(4, "page:0", json!({})),
            json!({"conn": 5, "region": "page:1"}),
            json!("junk"),
        ]});
        let got = parse(&m);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].conn, got[0].page, got[0].y, got[0].quads.clone()), (1, 2, Some(0.25), vec![q]));
        assert_eq!(got[0].color, [255, 136, 0]);
        assert!(!got[0].view);
        // No position and no name: still marks the page, grey.
        assert_eq!((got[1].page, got[1].y, got[1].quads.len(), got[1].name.as_str(), got[1].color), (0, None, 0, "", FALLBACK));
    }

    #[test]
    fn guards_the_size_name_colour_and_quads() {
        let many: Vec<Value> = (0..300).map(|i| entry(i, "page:1", json!({}))).collect();
        assert_eq!(parse(&json!({"cursors": many})).len(), MAX_CURSORS);
        let quads: Vec<[f64; 8]> = (0..500).map(|i| [f64::from(i); 8]).collect();
        let long = json!({"conn": 1, "name": "x".repeat(500), "color": "red", "role": "view", "region": "page:2", "pos": {"y": 7.5, "sel": {"quads": quads}}});
        let got = parse(&json!({"cursors": [long]}));
        assert_eq!(got[0].name.chars().count(), MAX_NAME_CHARS);
        assert_eq!(got[0].color, FALLBACK);
        assert!(got[0].view);
        assert_eq!(got[0].quads.len(), MAX_QUADS);
        assert_eq!(got[0].y, Some(1.0), "a line past the page is held to its end");
        // Not a list, wrong shapes: nothing, never a panic.
        assert!(parse(&json!({"cursors": 5})).is_empty());
        assert!(parse(&json!({})).is_empty());
        let odd = json!({"conn": 1, "region": "page:2", "pos": {"y": "a", "sel": {"quads": [[1, 2], "x", [0, 0, 0, 0, 0, 0, 0, null], [1, 2, 3, 4, 5, 6, 7, 8]]}}});
        let got = parse(&json!({"cursors": [odd]}));
        assert_eq!((got[0].y, got[0].quads.clone()), (None, vec![[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]]));
        // Control characters can't ride in a name.
        let ctl = json!({"conn": 1, "name": "a\u{0}b\nc", "region": "page:2"});
        assert_eq!(parse(&json!({"cursors": [ctl]}))[0].name, "abc");
    }

    #[test]
    fn colours_parse_only_as_hex() {
        assert_eq!(parse_color("#00ff7F"), Some([0, 255, 127]));
        for bad in ["00ff7f", "#fff", "#gggggg", "#00ff7f00", ""] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_people_on_the_page_count() {
        let m = json!({"cursors": [entry(1, "page:1", json!({})), entry(2, "page:2", json!({})), entry(3, "page:1", json!({}))]});
        let all = parse(&m);
        assert_eq!(on_page(&all, 0).count(), 2);
        assert_eq!(on_page(&all, 8).count(), 0);
    }

    #[test]
    fn the_own_place_is_a_region_and_a_small_pos() {
        let q = [10.04, 700.0, 110.0, 700.0, 10.0, 680.0, 110.0, 680.0];
        let p = Place::new(4, Some(0.3333), &[q], None);
        assert_eq!(p.region(), "page:5");
        assert_eq!(p.pos(), json!({"y": 0.33, "sel": {"quads": [[10.0, 700.0, 110.0, 700.0, 10.0, 680.0, 110.0, 680.0]]}}));
        assert_eq!(Place::new(0, None, &[], None).pos(), json!({}), "nothing known: an empty object");
        assert_eq!(Place::new(0, Some(f32::NAN), &[], None).y, None);
        assert_eq!(Place::new(0, Some(9.0), &[], None).y, Some(1.0));
        // A long selection is cut to what the server keeps (1024 characters).
        let many: Vec<[f64; 8]> = (0..200).map(|i| [1234.5 + f64::from(i); 8]).collect();
        let big = Place::new(0, Some(0.5), &many, None);
        assert!(!big.quads.is_empty() && big.quads.len() < MAX_QUADS);
        assert!(big.pos().to_string().chars().count() <= 1024);
        // What was sent reads back as the same place.
        let back = parse(&json!({"cursors": [{"conn": 1, "region": big.region(), "pos": big.pos()}]}));
        assert_eq!((back[0].page, back[0].y, back[0].quads.clone()), (0, Some(0.5), big.quads.clone()));
    }

    /// What is typed rides in `pos.text` with the caret's place, under the server's limit (measured
    /// as it does, in UTF-16 units of the JSON), and reads back as the same text.
    #[test]
    fn typing_rides_in_the_place_and_reads_back() {
        let caret = [100.0, 712.0, 101.5, 700.0, 100.0, 700.0, 101.5, 712.0];
        let p =
            Place::new(0, Some(0.1), &[caret], Some(("가나\n다\t라\u{7}", Some(2), Some([90.04, 700.0, 300.0, 712.0]), Some(11.04), Some(14.04))));
        assert_eq!(p.pos()["text"], "가나\n다\t라", "control characters other than line breaks and tabs are left out");
        assert_eq!(p.pos()["sel"]["quads"][0], json!(caret));
        let back = parse(&json!({"cursors": [{"conn": 1, "region": p.region(), "pos": p.pos()}]}));
        assert_eq!(back[0].typing.as_deref(), Some("가나\n다\t라"));
        assert_eq!(back[0].quads, vec![caret]);
        assert_eq!(back[0].area, Some([90.0, 700.0, 300.0, 712.0]), "the box goes too, rounded");
        assert_eq!(back[0].size, Some(11.0), "and the size typed at (#188)");
        assert_eq!(back[0].lead, Some(14.0), "and the distance between its rows (#190)");
        assert_eq!((p.at, back[0].at), (Some(2), Some(2)), "and the caret's index in the text");
        // A caret at the end (past the last character) is the end; an unknown one is left out.
        assert_eq!(Place::new(0, None, &[], Some(("abc", Some(3), None, None, None))).at, Some(3));
        assert_eq!(Place::new(0, None, &[], Some(("abc", None, None, None, None))).at, None);
        assert!(Place::new(0, None, &[], Some(("abc", None, None, None, None))).pos().get("at").is_none());
        // Without text there is no caret index to read, and a wild one reads as the text's end (6 characters).
        let mut wild = p.pos();
        wild["at"] = json!(1_000_000_000_000u64);
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": wild}]}))[0].at, Some(6), "past the text: its end");
        // Held in characters, not bytes: three Hangul are 9 bytes.
        let hangul = json!({"y": 0.1, "text": "가나다", "at": 100});
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": hangul}]}))[0].at, Some(3));
        for odd in [json!(-1), json!(1.5), json!("2"), json!(null)] {
            let mut q = p.pos();
            q["at"] = odd.clone();
            assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": q}]}))[0].at, None, "{odd}");
        }
        // An older side sends none; a viewer's is dropped with its text.
        let mut old = p.pos();
        old.as_object_mut().unwrap().remove("at");
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": old}]}))[0].at, None);
        let mut v = p.pos();
        v["at"] = json!(1);
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "role": "view", "region": "page:1", "pos": v}]}))[0].at, None);
        let mut bare = p.pos();
        bare.as_object_mut().unwrap().remove("text");
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": bare}]}))[0].at, None);
        // No box, no size: it is the box's text size.
        assert!(Place::new(0, None, &[], Some(("a", None, None, Some(11.0), Some(13.0)))).pos().get("size").is_none());
        assert!(Place::new(0, None, &[], Some(("a", None, None, None, Some(13.0)))).pos().get("lead").is_none(), "nor the rows' distance");
        // A viewer's box is left out with its text; an odd one reads as none.
        let mut pos = p.pos();
        let view = parse(&json!({"cursors": [{"conn": 1, "role": "view", "region": "page:1", "pos": pos.clone()}]}));
        assert_eq!((view[0].area, view[0].size, view[0].lead), (None, None, None));
        for odd in [json!(0.0), json!(-3.0), json!(1.0e6), json!("14")] {
            let mut q = p.pos();
            q["lead"] = odd.clone();
            assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": q}]}))[0].lead, None, "{odd}");
        }
        for odd in [json!(0.0), json!(-3.0), json!(1.0e6), json!("12")] {
            let mut q = p.pos();
            q["size"] = odd.clone();
            assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": q}]}))[0].size, None, "{odd}");
        }
        let mut no_box = p.pos();
        no_box.as_object_mut().unwrap().remove("box");
        let no_box = parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": no_box}]}));
        assert_eq!((no_box[0].size, no_box[0].lead), (None, None), "a size and rows' distance without their box");
        pos["box"] = json!([1.0, 2.0, "x", 4.0]);
        assert_eq!(parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": pos}]}))[0].area, None);
        // A long paragraph is cut so the whole pos stays under 1024; the caret still goes, and so does
        // what is typed at the caret (the issue's case: the end of a long body paragraph).
        let long = format!("{}끝에 친 글", "한글\"\\".repeat(1000));
        let n = long.chars().count();
        let big = Place::new(3, Some(0.5), &[caret], Some((&long, Some(n), Some([-12345.6789; 4]), Some(-12345.6789), Some(-12345.6789))));
        let units = big.pos().to_string().encode_utf16().count();
        assert!(units <= 1000, "{units} units");
        assert_eq!(big.quads, vec![caret], "the caret is kept");
        let text = big.typing.clone().expect("cut, not dropped");
        assert!(text.starts_with('…') && text.ends_with("끝에 친 글"), "{text}");
        // The index points at the same place in the cut text: after the "…" and what comes before it.
        let end = big.at.expect("the caret is kept with the text");
        assert_eq!(text.chars().count(), end, "a caret at the end of the text is at the end of the cut one");
        assert!(text.chars().count() > 100, "as much as fits");
        // Unknown caret: the end. A caret in the middle: the text around it, cut on both sides.
        assert!(Place::new(0, None, &[], Some((&long, None, None, None, None))).typing.unwrap().ends_with("끝에 친 글"));
        let mid = format!("{}가운데{}", "a".repeat(2000), "b".repeat(2000));
        let cut = Place::new(0, None, &[], Some((&mid, Some(2003), None, None, None)));
        let around = cut.typing.clone().unwrap();
        assert_eq!(around.chars().nth(cut.at.unwrap() - 1), Some('데'), "the index follows the cut: just after what was typed");
        assert!(around.starts_with("…a") && around.contains("가운데") && around.ends_with("b…"), "{around}");
        assert!(around.find("가운데").unwrap() > around.len() / 2, "mostly what comes before the caret");
        // Not typing: no text at all, and nothing read from a missing or odd one.
        assert!(Place::new(0, None, &[], None).pos().get("text").is_none());
        let odd = parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": {"text": 5}}, {"conn": 2, "region": "page:1"}]}));
        assert_eq!((odd[0].typing.clone(), odd[1].typing.clone()), (None, None));
        let ctl = parse(&json!({"cursors": [{"conn": 1, "region": "page:1", "pos": {"text": "a\u{0}b\nc"}}]}));
        assert_eq!(ctl[0].typing.as_deref(), Some("ab\nc"));
    }

    /// Someone who may only look can't be typing: text from a `view` entry (only a changed client
    /// sends it) is not drawn; the place is.
    #[test]
    fn a_viewers_text_is_left_out() {
        let m = json!({"cursors": [
            {"conn": 1, "role": "view", "region": "page:1", "pos": {"y": 0.5, "text": "₩0"}},
            {"conn": 2, "role": "edit", "region": "page:1", "pos": {"text": "mine"}},
        ]});
        let got = parse(&m);
        assert_eq!((got[0].typing.clone(), got[0].y), (None, Some(0.5)));
        assert_eq!(got[1].typing.as_deref(), Some("mine"));
    }

    /// Direction overrides and invisible format characters (bidi, zero width, BOM) are left out of
    /// names and typed text, sent and read.
    #[test]
    fn format_characters_are_left_out() {
        let odd = "a\u{202E}b\u{200B}c\u{2066}d\u{FEFF}e\u{200D}f\u{AD}g\u{E0041}h";
        let m = json!({"cursors": [{"conn": 1, "name": odd, "region": "page:1", "pos": {"text": odd}}]});
        let got = parse(&m);
        assert_eq!(got[0].name, "abcdefgh");
        assert_eq!(got[0].typing.as_deref(), Some("abcdefgh"));
        assert_eq!(Place::new(0, None, &[], Some((odd, None, None, None, None))).typing.as_deref(), Some("abcdefgh"));
        assert_eq!(Place::new(0, None, &[], Some(("한\u{202E}글", Some(2), None, None, None))).typing.as_deref(), Some("한글"));
    }

    #[test]
    fn a_quad_becomes_a_view_rectangle_or_nothing() {
        let p = page();
        // The text layer's rectangle, to user space and back.
        let q = [10.0, 700.0, 110.0, 700.0, 10.0, 680.0, 110.0, 680.0];
        let got = quad_view_rect(&p, &q).expect("on the page");
        assert!([10.0, 100.0, 110.0, 120.0].iter().zip(got).all(|(a, b)| (a - b).abs() < 0.01), "{got:?}");
        let rotated = PageInfo { width: 800.0, height: 600.0, crop: [0.0, 0.0, 600.0, 800.0], rotation: 90, ..page() };
        assert!(quad_view_rect(&rotated, &q).is_some());
        assert_eq!(quad_view_rect(&p, &[9000.0; 8]), None, "a point is no area and is off the page");
        assert_eq!(quad_view_rect(&p, &[f64::NAN; 8]), None);
        assert_eq!(quad_view_rect(&p, &[0.0, 5000.0, 10.0, 5000.0, 0.0, 5100.0, 10.0, 5100.0]), None, "below the page");
        assert_eq!(quad_view_rect(&p, &[1.0e300; 8]), None);
    }
}
