use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_incremental};
use pdfcraft_fonts::subset::font_key;

use super::*;

/// Two pages. Page 1 has an inline Square annotation in a direct /Annots array; page 2 has an
/// indirect /Annots array holding a Stamp (a type we cannot redraw).
fn fixture() -> Document {
    let objs: Vec<&[u8]> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>",                                       // 1
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] >>", // 2
        b"<< /Type /Page /Parent 2 0 R /Annots [<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] /C [1 0 0] >>] >>", // 3
        b"<< /Type /Page /Parent 2 0 R /Annots 5 0 R >>",                           // 4
        b"[6 0 R]",                                                                 // 5
        b"<< /Type /Annot /Subtype /Stamp /Rect [100 100 200 150] /Name /Approved /Foo (kept) >>", // 6
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).expect("opens")
}

fn meta(id: &str) -> Meta {
    Meta { date: Some("D:20261001120000Z".into()), id: id.into() }
}

fn new(page: usize, shape: Shape) -> NewAnnotation {
    NewAnnotation {
        page,
        shape,
        style: Style { color: [0.0, 0.4, 1.0], opacity: 1.0, width: 2.0, fill: None },
        contents: "hello".into(),
        author: "Ada".into(),
    }
}

/// Save incrementally and reopen, so every check runs against what a reader would see.
fn reopen(doc: &Document) -> Document {
    let bytes = write_incremental(doc, &SaveOptions::default()).expect("writes");
    // A second, independent parser must accept the result too.
    hayro_syntax::Pdf::new(bytes.clone()).expect("hayro-syntax parses the output");
    Document::open(Arc::new(bytes)).expect("reopens")
}

fn list(doc: &Document, page: usize) -> Vec<Dict> {
    let p = page_refs(doc).unwrap()[page];
    annots(doc, p).iter().map(|o| doc.resolve(o).as_dict().cloned().unwrap()).collect()
}

fn ap_content(doc: &Document, d: &Dict) -> String {
    let n = d.get(b"AP").map(|a| doc.resolve(a)).and_then(|a| a.as_dict().and_then(|a| a.reference(b"N"))).expect("has /AP /N");
    let obj = doc.get(n);
    let Object::Stream(s) = &*obj else { panic!("AP is not a stream") };
    String::from_utf8_lossy(&s.decoded().unwrap()).into_owned()
}

fn text(d: &Dict, k: &[u8]) -> String {
    d.get(k).and_then(|o| o.as_string()).map(|s| s.to_text()).unwrap_or_default()
}

fn rect(d: &Dict) -> Vec<f64> {
    d.get(b"Rect").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect()
}

#[test]
fn every_tool_creates_a_drawable_comment() {
    let shapes = [
        Shape::Note { at: [100.0, 700.0], icon: NoteIcon::Comment },
        Shape::TextMarkup { kind: Markup::Highlight, quads: vec![[72.0, 712.0, 200.0, 712.0, 72.0, 700.0, 200.0, 700.0]] },
        Shape::TextMarkup { kind: Markup::Underline, quads: vec![[72.0, 612.0, 200.0, 612.0, 72.0, 600.0, 200.0, 600.0]] },
        Shape::TextMarkup { kind: Markup::StrikeOut, quads: vec![[72.0, 512.0, 200.0, 512.0, 72.0, 500.0, 200.0, 500.0]] },
        Shape::TextMarkup { kind: Markup::Squiggly, quads: vec![[72.0, 412.0, 200.0, 412.0, 72.0, 400.0, 200.0, 400.0]] },
        Shape::Rectangle { rect: [300.0, 300.0, 200.0, 200.0] },
        Shape::Oval { rect: [300.0, 300.0, 400.0, 350.0] },
        Shape::Line { from: [50.0, 50.0], to: [150.0, 100.0], start: LineEnding::None, end: LineEnding::OpenArrow },
        Shape::Ink { strokes: vec![vec![[10.0, 10.0], [20.0, 30.0], [30.0, 10.0]], vec![[40.0, 40.0]]] },
        Shape::TextBox { rect: [300.0, 600.0, 500.0, 650.0], font_size: 14.0 },
    ];
    let mut doc = fixture();
    for (i, s) in shapes.iter().enumerate() {
        let idx = add_annotation(&mut doc, &new(0, s.clone()), &meta(&format!("id-{i}"))).expect("adds");
        assert!(idx >= 1, "appended after the existing inline annotation");
    }
    let doc = reopen(&doc);
    let all = list(&doc, 0);
    // The inline square, 10 comments and the sticky note's pop-up.
    assert_eq!(all.len(), 12);
    let subtypes: Vec<&[u8]> = all.iter().map(|d| d.name(b"Subtype").unwrap()).collect();
    assert_eq!(
        subtypes,
        [
            &b"Square"[..],
            b"Text",
            b"Popup",
            b"Highlight",
            b"Underline",
            b"StrikeOut",
            b"Squiggly",
            b"Square",
            b"Circle",
            b"Line",
            b"Ink",
            b"FreeText"
        ]
    );
    for d in all.iter().filter(|d| d.contains(b"NM")) {
        assert_eq!(text(d, b"T"), "Ada");
        assert_eq!(text(d, b"Contents"), "hello");
        assert!(d.reference(b"P").is_some(), "/P points at the page");
        assert!(!ap_content(&doc, d).is_empty(), "{:?} has an appearance", d.name(b"Subtype"));
    }
    // Highlight multiplies; the rectangle was normalized.
    let hl = &all[3];
    let ap = hl.get(b"AP").unwrap().as_dict().unwrap().reference(b"N").unwrap();
    let res = doc.get(ap).as_dict().unwrap().get(b"Resources").cloned().unwrap();
    let gs = res.as_dict().unwrap().get(b"ExtGState").unwrap().as_dict().unwrap().get(b"GS0").unwrap().as_dict().unwrap().clone();
    assert_eq!(gs.name(b"BM"), Some(&b"Multiply"[..]));
    assert_eq!(rect(&all[7]), [200.0, 200.0, 300.0, 300.0]);
    // The arrow's rectangle includes the arrowhead and the stroke.
    let r = rect(&all[9]);
    assert!(r[0] < 50.0 && r[2] > 150.0 + 1.0);
    // The text box draws its contents in Helvetica.
    assert!(ap_content(&doc, &all[11]).contains("(hello) Tj"));
    assert!(ap_content(&doc, &all[11]).contains("/Helv 14 Tf"));
    // The note is a fixed-size icon with a closed pop-up.
    assert_eq!(all[1].int(b"F"), Some(28));
    let entries = annots(&doc, page_refs(&doc).unwrap()[0]);
    assert_eq!(all[2].reference(b"Parent"), entries[1].as_ref());
    assert_eq!(all[1].reference(b"Popup"), entries[2].as_ref());
}

/// #260 (page 7): Acrobat draws an Ink annotation as a smooth curve through its `/InkList`
/// points, where PdfCraft drew straight segments between them. Three or more points now make a
/// Catmull-Rom spline through every point (as cubic Béziers); two points stay a line, one a dot.
#[test]
fn ink_strokes_are_smooth_curves_through_their_points() {
    let mut doc = fixture();
    let strokes = vec![vec![[0.0, 0.0], [10.0, 10.0], [20.0, 0.0]], vec![[30.0, 0.0], [40.0, 10.0]], vec![[50.0, 50.0]]];
    let i = add_annotation(&mut doc, &new(0, Shape::Ink { strokes }), &meta("ink")).unwrap();
    let ap = ap_content(&doc, &list(&doc, 0)[i]);
    // Tangents at each point run parallel to the chord between its neighbours (the ends use
    // their own point): (0,0)→(10,10) leaves along (10,10) and arrives along (20,0).
    assert!(ap.contains("0 0 m\n1.667 1.667 6.667 10 10 10 c\n13.333 10 18.333 1.667 20 0 c\nS\n"), "{ap}");
    assert!(ap.contains("30 0 m\n40 10 l\nS\n"), "{ap}");
    assert!(ap.contains("50 50 m\n50.01 50 l\nS\n"), "{ap}");
    // /Rect holds the whole curve: rising to (20, 20) and dropping to (21, 0), it swings above
    // y 20 (its control point is at y 21.667), beyond the points' own bounds plus the margin.
    let rise = Shape::Ink { strokes: vec![vec![[0.0, 0.0], [10.0, 10.0], [20.0, 20.0], [21.0, 0.0]]] };
    let j = add_annotation(&mut doc, &new(0, rise), &meta("rise")).unwrap();
    let top = rect(&list(&doc, 0)[j])[3];
    assert!(top >= 21.667 + 2.0 - 0.01, "/Rect top {top}");
}

#[test]
fn indirect_annots_array_is_updated_in_place() {
    let mut doc = fixture();
    add_annotation(&mut doc, &new(1, Shape::Rectangle { rect: [0.0, 0.0, 10.0, 10.0] }), &meta("x")).unwrap();
    let doc = reopen(&doc);
    let page = doc.get(page_refs(&doc).unwrap()[1]);
    assert_eq!(page.as_dict().unwrap().reference(b"Annots"), Some(ObjRef::new(5, 0)));
    assert_eq!(doc.get(ObjRef::new(5, 0)).as_array().unwrap().len(), 2);
}

#[test]
fn invalid_geometry_is_rejected() {
    let mut doc = fixture();
    let bad = [
        Shape::TextMarkup { kind: Markup::Highlight, quads: vec![] },
        Shape::Rectangle { rect: [0.0, 0.0, 0.5, 10.0] },
        Shape::Line { from: [1.0, 1.0], to: [1.0, 1.0], start: LineEnding::None, end: LineEnding::None },
        Shape::Ink { strokes: vec![vec![]] },
        Shape::Note { at: [f64::NAN, 0.0], icon: NoteIcon::Note },
    ];
    for s in bad {
        assert!(matches!(add_annotation(&mut doc, &new(0, s.clone()), &meta("x")), Err(AnnotError::Invalid(_))), "{s:?}");
    }
    assert_eq!(add_annotation(&mut doc, &new(5, Shape::Rectangle { rect: [0.0, 0.0, 10.0, 10.0] }), &meta("x")), Err(AnnotError::NoSuchPage(5)));
    assert_eq!(AnnotError::NoSuchPage(5).to_string(), "page 6 does not exist", "the message counts pages from 1 (#1550)");
    assert!(!doc.is_modified(), "failed adds change nothing");
}

#[test]
fn replies_and_status_thread_onto_the_parent() {
    let mut doc = fixture();
    // Replying to the inline square promotes it to an indirect object.
    let r = add_reply(&mut doc, 0, 0, "Agreed", "Bob", &meta("r1")).unwrap();
    let s = set_review_state(&mut doc, 0, 0, ReviewState::Accepted, "Bob", &meta("r2")).unwrap();
    assert_eq!((r, s), (1, 2));
    let doc = reopen(&doc);
    let p = page_refs(&doc).unwrap()[0];
    let entries = annots(&doc, p);
    let parent = entries[0].as_ref().expect("promoted to an indirect object");
    let all = list(&doc, 0);
    assert_eq!(all[1].reference(b"IRT"), Some(parent));
    assert_eq!(text(&all[1], b"Contents"), "Agreed");
    assert_eq!(rect(&all[1]), [10.0, 10.0, 50.0, 50.0]);
    assert_eq!(ap_content(&doc, &all[1]), "", "replies draw nothing");
    assert_eq!(text(&all[2], b"State"), "Accepted");
    assert_eq!(text(&all[2], b"StateModel"), "Review");
    assert_eq!(text(&all[2], b"Contents"), "Accepted set by Bob");
}

#[test]
fn delete_takes_popup_and_reply_chain() {
    let mut doc = fixture();
    let note = add_annotation(&mut doc, &new(0, Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Comment }), &meta("n")).unwrap();
    let reply = add_reply(&mut doc, 0, note, "first", "Bob", &meta("r1")).unwrap();
    add_reply(&mut doc, 0, reply, "reply to reply", "Ada", &meta("r2")).unwrap();
    add_reply(&mut doc, 0, 0, "on the square", "Ada", &meta("r3")).unwrap();
    assert_eq!(list(&doc, 0).len(), 6);
    delete_annotation(&mut doc, 0, note).unwrap();
    let doc = reopen(&doc);
    let left: Vec<String> =
        list(&doc, 0).iter().map(|d| format!("{}:{}", String::from_utf8_lossy(d.name(b"Subtype").unwrap()), text(d, b"Contents"))).collect();
    assert_eq!(left, ["Square:", "Text:on the square"]);
    let mut doc = doc;
    assert_eq!(delete_annotation(&mut doc, 0, 9), Err(AnnotError::NoSuchAnnotation { page: 0, index: 9 }));
}

#[test]
fn deleting_the_last_comment_removes_annots() {
    let mut doc = fixture();
    delete_annotation(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    assert!(!doc.get(page_refs(&doc).unwrap()[0]).as_dict().unwrap().contains(b"Annots"));
}

#[test]
fn move_shifts_all_geometry_and_the_popup() {
    let mut doc = fixture();
    let q = [72.0, 712.0, 200.0, 712.0, 72.0, 700.0, 200.0, 700.0];
    let h = add_annotation(&mut doc, &new(0, Shape::TextMarkup { kind: Markup::Highlight, quads: vec![q] }), &meta("h")).unwrap();
    let i = add_annotation(&mut doc, &new(0, Shape::Ink { strokes: vec![vec![[10.0, 10.0], [20.0, 20.0]]] }), &meta("i")).unwrap();
    let n = add_annotation(&mut doc, &new(0, Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Note }), &meta("n")).unwrap();
    for idx in [h, i, n] {
        move_annotation(&mut doc, 0, idx, 10.0, -5.0, &meta("")).unwrap();
    }
    let doc = reopen(&doc);
    let all = list(&doc, 0);
    let qp: Vec<f64> = all[h].get(b"QuadPoints").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(qp, [82.0, 707.0, 210.0, 707.0, 82.0, 695.0, 210.0, 695.0]);
    let ink = all[i].get(b"InkList").unwrap().as_array().unwrap()[0].as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect::<Vec<_>>();
    assert_eq!(ink, [20.0, 5.0, 30.0, 15.0]);
    assert_eq!(rect(&all[n]), [110.0, 75.0, 130.0, 95.0]);
    let popup = &all[n + 1];
    assert_eq!(rect(popup)[0], 140.0);
}

#[test]
fn restyle_and_resize_redraw_the_appearance() {
    let mut doc = fixture();
    let r = add_annotation(&mut doc, &new(0, Shape::Rectangle { rect: [10.0, 10.0, 110.0, 60.0] }), &meta("r")).unwrap();
    set_style(&mut doc, 0, r, Some([1.0, 0.0, 0.0]), Some(0.5), Some(4.0), None, &meta("")).unwrap();
    set_rect(&mut doc, 0, r, [0.0, 0.0, 200.0, 100.0], &meta("")).unwrap();
    let doc2 = reopen(&doc);
    let d = &list(&doc2, 0)[r];
    let ap = ap_content(&doc2, d);
    assert!(ap.contains("1 0 0 RG") && ap.contains("4 w") && ap.contains("/GS0 gs"), "{ap}");
    assert!(ap.contains("2 2 196 96 re"), "inset by half the border: {ap}");
    assert_eq!(d.get(b"CA").and_then(|o| o.as_f64()), Some(0.5));
    // A stamp's appearance can't be regenerated, so restyling it changes nothing.
    let before = list(&doc, 1)[0].clone();
    assert_eq!(set_style(&mut doc, 1, 0, Some([0.0; 3]), None, None, None, &meta("")), Err(AnnotError::Unsupported("Stamp".into())));
    assert_eq!(list(&doc, 1)[0], before);
    // Lines can't be resized as rectangles.
    let l = add_annotation(
        &mut doc,
        &new(0, Shape::Line { from: [0.0, 0.0], to: [10.0, 10.0], start: LineEnding::None, end: LineEnding::None }),
        &meta("l"),
    )
    .unwrap();
    assert!(matches!(set_rect(&mut doc, 0, l, [0.0, 0.0, 5.0, 5.0], &meta("")), Err(AnnotError::Invalid(_))));
}

#[test]
fn shapes_can_be_filled_and_unfilled() {
    let mut doc = fixture();
    let r = add_annotation(&mut doc, &new(0, Shape::Rectangle { rect: [10.0, 10.0, 110.0, 60.0] }), &meta("r")).unwrap();
    let p = props(&doc, 0, r).unwrap();
    assert!(p.fillable);
    assert_eq!(p.fill, None);
    set_fill(&mut doc, 0, r, Some([0.0, 0.5, 1.0]), &meta("")).unwrap();
    let doc2 = reopen(&doc);
    let d = &list(&doc2, 0)[r];
    let ap = ap_content(&doc2, d);
    assert!(ap.contains("0 0.5 1 rg") && ap.contains("\nB\n"), "filled and stroked: {ap}");
    assert_eq!(props(&doc2, 0, r).unwrap().fill, Some([0.0, 0.5, 1.0]));
    // No fill again: /IC goes and the appearance only strokes.
    set_fill(&mut doc, 0, r, None, &meta("")).unwrap();
    let doc2 = reopen(&doc);
    let d = &list(&doc2, 0)[r];
    assert!(d.get(b"IC").is_none());
    let ap = ap_content(&doc2, d);
    assert!(!ap.contains(" rg") && ap.contains("\nS\n"), "stroked only: {ap}");
    assert_eq!(props(&doc2, 0, r).unwrap().fill, None);
    // Ovals and polygons fill too.
    let o = add_annotation(&mut doc, &new(0, Shape::Oval { rect: [10.0, 10.0, 60.0, 60.0] }), &meta("o")).unwrap();
    set_fill(&mut doc, 0, o, Some([1.0, 1.0, 0.0]), &meta("")).unwrap();
    assert!(ap_content(&doc, &list(&doc, 0)[o]).contains("1 1 0 rg"));
    let vertices = vec![[0.0, 0.0], [50.0, 0.0], [25.0, 40.0]];
    let g = add_annotation(&mut doc, &new(0, Shape::Polygon { vertices, cloud: false }), &meta("g")).unwrap();
    set_fill(&mut doc, 0, g, Some([1.0, 0.0, 0.0]), &meta("")).unwrap();
    assert!(ap_content(&doc, &list(&doc, 0)[g]).contains("1 0 0 rg"));
    // Lines have no interior, and bad colours change nothing.
    let l = add_annotation(
        &mut doc,
        &new(0, Shape::Line { from: [0.0, 0.0], to: [10.0, 10.0], start: LineEnding::None, end: LineEnding::None }),
        &meta("l"),
    )
    .unwrap();
    assert!(!props(&doc, 0, l).unwrap().fillable);
    assert!(matches!(set_fill(&mut doc, 0, l, Some([1.0; 3]), &meta("")), Err(AnnotError::Invalid(_))));
    let before = list(&doc, 0)[r].clone();
    assert!(matches!(set_fill(&mut doc, 0, r, Some([f64::NAN, 0.0, 0.0]), &meta("")), Err(AnnotError::Invalid(_))));
    assert_eq!(list(&doc, 0)[r], before);
    assert!(set_fill(&mut doc, 0, 99, None, &meta("")).is_err());
}

#[test]
fn text_box_text_and_colour_changes_are_drawn() {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [0.0, 0.0, 300.0, 100.0], font_size: 12.0 }), &meta("t")).unwrap();
    set_contents(&mut doc, 0, t, "Caf\u{e9} (draft) \u{2014} 100%", &meta("")).unwrap();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    let doc = reopen(&doc);
    let d = &list(&doc, 0)[t];
    assert_eq!(text(d, b"Contents"), "Caf\u{e9} (draft) \u{2014} 100%");
    assert_eq!(text(d, b"DA"), "1 0 0 rg /Helv 12 Tf");
    let n = d.get(b"AP").unwrap().as_dict().unwrap().reference(b"N").unwrap();
    let Object::Stream(s) = &*doc.get(n) else { panic!() };
    let raw = s.decoded().unwrap();
    // WinAnsi bytes, with the parentheses escaped.
    let needle = b"(Caf\xe9 \\(draft\\) \x97 100%) Tj";
    assert!(raw.windows(needle.len()).any(|w| w == needle), "{}", String::from_utf8_lossy(&raw));
    assert!(String::from_utf8_lossy(&raw).contains("1 0 0 rg"));
    // Rich text follows the plain text and the style.
    assert_eq!(text(d, b"DS"), "font: Helvetica 12pt; text-align:left; color:#FF0000");
    let rc = text(d, b"RC");
    assert!(rc.starts_with("<?xml") && rc.contains("<p dir=\"ltr\">Caf\u{e9} (draft) \u{2014} 100%</p>") && rc.contains("color:#FF0000"), "{rc}");
}

/// The rectangle a text box needs for `text` (the appearance's padding plus the 2 pt slack):
/// the wrap width and top edge stay, the height fits the wrapped lines.
fn expected_box(top: f64, w: f64, text: &str, size: f64, border: f64) -> [f64; 4] {
    let pad = 2.0 + border;
    let lines = appearance::wrap(text, size, w - 2.0 * pad).len().max(1) as f64;
    [0.0, top - lines * size * 1.2 - 2.0 * pad - 2.0, w, 0.0]
}

#[test]
fn editing_a_text_box_refits_its_rectangle() {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [100.0, 680.0, 304.0, 692.0], font_size: 12.0 }), &meta("t")).unwrap();
    // The style's border is 2 pt wide, so the text is padded by 2 + 2.
    let long = "the quick brown fox jumps over the lazy dog and keeps going";
    set_contents(&mut doc, 0, t, long, &meta("")).unwrap();
    let d = &list(&doc, 0)[t];
    let r = rect(d);
    assert_eq!((r[0], r[2], r[3]), (100.0, 304.0, 692.0), "width and top edge stay");
    let want = expected_box(692.0, 204.0, long, 12.0, 2.0);
    assert_eq!(r[1], want[1], "the height fits the wrapped lines");
    // The appearance covers the new rectangle, and every wrapped line is drawn.
    let n = d.get(b"AP").unwrap().as_dict().unwrap().reference(b"N").unwrap();
    let bbox: Vec<f64> = doc.get(n).as_dict().unwrap().get(b"BBox").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(bbox, r);
    assert_eq!(ap_content(&doc, d).matches(" Tj").count(), appearance::wrap(long, 12.0, 204.0 - 2.0 * 4.0).len(), "nothing is clipped");
    // Shorter text shrinks the box back to one line.
    set_contents(&mut doc, 0, t, "Hi", &meta("")).unwrap();
    let r = rect(&list(&doc, 0)[t]);
    assert_eq!(r, [100.0, expected_box(692.0, 204.0, "Hi", 12.0, 2.0)[1], 304.0, 692.0]);
}

#[test]
fn editing_a_callout_refits_the_box_and_keeps_the_leader() {
    let mut doc = fixture();
    let c = add_annotation(
        &mut doc,
        &new(
            0,
            Shape::Callout {
                rect: [300.0, 600.0, 500.0, 612.0],
                knee: [260.0, 560.0],
                point: [200.0, 520.0],
                font_size: 12.0,
                ending: LineEnding::OpenArrow,
            },
        ),
        &meta("c"),
    )
    .unwrap();
    let long = "the quick brown fox jumps over the lazy dog and keeps going";
    set_contents(&mut doc, 0, c, long, &meta("")).unwrap();
    let d = &list(&doc, 0)[c];
    let outer = rect(d);
    let f = |k: &[u8]| -> Vec<f64> { d.get(k).unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect() };
    let cl = f(b"CL");
    // The leader line keeps its start and knee; the attach point follows the re-fitted box.
    assert_eq!(&cl[..4], &[200.0, 520.0, 260.0, 560.0]);
    let want = expected_box(612.0, 200.0, long, 12.0, 2.0);
    assert_eq!((cl[4], cl[5]), callout_attach([300.0, want[1], 500.0, 612.0], [260.0, 560.0]).into());
    // The text box (recovered from /Rect and /RD) keeps its width and top edge.
    let tb = [outer[0] + f(b"RD")[0], outer[1] + f(b"RD")[1], outer[2] - f(b"RD")[2], outer[3] - f(b"RD")[3]];
    assert_eq!((tb[0], tb[2], tb[3]), (300.0, 500.0, 612.0));
    assert_eq!(tb[1], want[1]);
    // /Rect still grows to hold the leader line: its padded bounds are [186, 506, 274, 574].
    assert_eq!((outer[0], outer[2], outer[3]), (186.0, 500.0, 612.0));
    assert_eq!(ap_content(&doc, d).matches(" Tj").count(), appearance::wrap(long, 12.0, 200.0 - 2.0 * 4.0).len(), "nothing is clipped");
}

#[test]
fn real_annotation_flags_do_not_lock_comments() {
    let mut doc = fixture();
    let page = page_refs(&doc).unwrap()[0];
    let mut entries = annots(&doc, page);
    let Object::Dict(annotation) = &mut entries[0] else { panic!("fixture annotation is inline") };
    annotation.set(b"F".to_vec(), Object::Real(128.5));
    set_annots(&mut doc, page, entries).unwrap();

    assert!(!summaries(&doc)[0].locked, "a non-integer /F is outside the annotation flag domain");
    assert!(!props(&doc, 0, 0).unwrap().locked);
    assert!(set_info(&mut doc, 0, 0, Some("Ada"), None, None, &meta("")).is_ok());
}

#[test]
fn carriage_returns_in_comment_text_become_line_breaks() {
    let mut doc = fixture();
    let page = page_refs(&doc).unwrap()[0];
    let mut entries = annots(&doc, page);
    let Object::Dict(annotation) = &mut entries[0] else { panic!("fixture annotation is inline") };
    // Acrobat ends lines in /Contents with CR; the interface only breaks lines at LF.
    annotation.set(b"Contents".to_vec(), PdfString::text("one\r\rtwo\r\nthree"));
    set_annots(&mut doc, page, entries).unwrap();

    assert_eq!(summaries(&doc)[0].contents.as_deref(), Some("one\n\ntwo\nthree"));
}

#[test]
fn only_a_sealed_comment_is_sealed_in_the_list() {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [100.0, 680.0, 304.0, 692.0], font_size: 12.0 }), &meta("t")).unwrap();
    let sealed = |doc: &Document| {
        let all = summaries(doc);
        let s = all.iter().find(|s| s.page == 0 && s.index == t).unwrap();
        (s.locked, s.sealed)
    };
    assert_eq!(sealed(&doc), (false, false));
    // The user's own lock (Locked only) is not a signature.
    set_locked(&mut doc, 0, t, true).unwrap();
    assert_eq!(sealed(&doc), (true, false));
    seal(&mut doc, 0, t).unwrap();
    assert_eq!(sealed(&doc), (true, true));
}

#[test]
fn a_locked_text_box_still_refits_its_text() {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [100.0, 680.0, 304.0, 692.0], font_size: 12.0 }), &meta("t")).unwrap();
    set_locked(&mut doc, 0, t, true).unwrap();
    // Resizing is refused, but the text (and its re-fit) stays editable, as in Acrobat.
    assert!(matches!(set_rect(&mut doc, 0, t, [0.0, 0.0, 50.0, 50.0], &meta("")), Err(AnnotError::Invalid(_))));
    let long = "the quick brown fox jumps over the lazy dog";
    set_contents(&mut doc, 0, t, long, &meta("")).unwrap();
    let r = rect(&list(&doc, 0)[t]);
    assert_eq!(r[3], 692.0);
    let want = expected_box(692.0, 204.0, long, 12.0, 2.0);
    assert_eq!(r[1], want[1], "the box grew to fit the wrapped lines");
}

#[test]
fn unknown_keys_survive_edits() {
    let mut doc = fixture();
    move_annotation(&mut doc, 1, 0, 1.0, 1.0, &meta("")).unwrap();
    set_contents(&mut doc, 1, 0, "note", &meta("")).unwrap();
    let doc = reopen(&doc);
    let d = &list(&doc, 1)[0];
    assert_eq!(text(d, b"Foo"), "kept");
    assert_eq!(d.name(b"Name"), Some(&b"Approved"[..]));
    assert_eq!(rect(d), [101.0, 101.0, 201.0, 151.0]);
}

#[test]
fn wrapping_and_widths() {
    assert!(appearance::text_width("MMMM", 10.0) > appearance::text_width("iiii", 10.0) * 2.0);
    let lines = appearance::wrap("the quick brown fox jumps over the lazy dog", 12.0, 80.0);
    assert!(lines.len() > 2);
    assert!(lines.iter().all(|l| appearance::text_width(l, 12.0) <= 80.0));
    assert_eq!(appearance::wrap("a\nb", 12.0, 100.0), ["a", "b"]);
    // A word longer than the line is broken.
    let long = appearance::wrap("Supercalifragilisticexpialidocious", 12.0, 40.0);
    assert!(long.len() > 3 && long.concat() == "Supercalifragilisticexpialidocious");
    assert_eq!(n(1.0), "1");
    assert_eq!(n(-0.0001), "0");
    assert_eq!(n(2.50), "2.5");
}

#[test]
fn fill_and_sign_items_are_drawn() {
    let mut doc = fixture();
    let add = |doc: &mut Document, shape: Shape, contents: &str| {
        let style = Style::default_for(&shape);
        add_annotation(doc, &NewAnnotation { page: 1, shape, style, contents: contents.into(), author: "Ada".into() }, &meta("x")).unwrap()
    };
    let t = add(&mut doc, Shape::Typewriter { rect: [100.0, 700.0, 200.0, 716.0], font_size: 11.0 }, "Ada Lovelace");
    let marks: Vec<usize> = [FillMark::Check, FillMark::Cross, FillMark::Dot, FillMark::Line]
        .into_iter()
        .enumerate()
        .map(|(k, m)| add(&mut doc, Shape::Mark { rect: [100.0 + 20.0 * k as f64, 600.0, 114.0 + 20.0 * k as f64, 614.0], mark: m }, ""))
        .collect();
    let s = add(&mut doc, Shape::Signature { strokes: vec![vec![[10.0, 10.0], [30.0, 20.0], [50.0, 10.0]]] }, "");
    let doc = reopen(&doc);
    let all = list(&doc, 1);
    assert_eq!(all[t].name(b"IT"), Some(&b"FreeTextTypeWriter"[..]));
    assert!(ap_content(&doc, &all[t]).contains("(Ada Lovelace) Tj"));
    for (k, m) in marks.iter().enumerate() {
        assert_eq!(all[*m].name(b"Subtype"), Some(&b"Stamp"[..]));
        let ap = ap_content(&doc, &all[*m]);
        assert!(ap.contains(if k == 2 { " c" } else { " l" }), "mark {k}: {ap}");
    }
    assert_eq!(text(&all[marks[0]], b"Subj"), "Checkmark");
    assert_eq!(text(&all[s], b"Subj"), "Signature");
    // Other stamps still can't be restyled; ours can.
    let mut doc = doc;
    set_style(&mut doc, 1, marks[0], Some([0.0, 0.0, 1.0]), None, None, None, &meta("")).unwrap();
    assert!(set_style(&mut doc, 1, 0, Some([0.0; 3]), None, None, None, &meta("")).is_err());
}

#[test]
fn author_subject_and_note_icon_change() {
    let mut doc = fixture();
    let n = add_annotation(&mut doc, &new(0, Shape::Note { at: [10.0, 100.0], icon: NoteIcon::Comment }), &meta("n")).unwrap();
    let before = ap_content(&doc, &list(&doc, 0)[n]);
    set_info(&mut doc, 0, n, Some("Grace"), Some("Question"), Some(NoteIcon::Help), &meta("")).unwrap();
    let d = &list(&doc, 0)[n];
    assert_eq!((text(d, b"T").as_str(), text(d, b"Subj").as_str()), ("Grace", "Question"));
    assert_eq!(d.name(b"Name"), Some(&b"Help"[..]));
    assert_ne!(ap_content(&doc, d), before, "the icon was redrawn");
    assert!(matches!(set_info(&mut doc, 0, 0, None, None, Some(NoteIcon::Key), &meta("")), Err(AnnotError::Invalid(_))));
}

#[test]
fn stamps_draw_their_label_and_by_line() {
    let mut doc = fixture();
    let shape =
        Shape::Stamp { rect: [100.0, 100.0, 260.0, 142.0], stamp: StampKind::DynApproved, by: Some("By Ada at 2:14 pm, Oct 02, 2026".into()) };
    let i = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() },
        &Meta::default(),
    )
    .unwrap();
    let s = &summaries(&doc)[0];
    assert_eq!((s.subtype.as_str(), s.index), ("Stamp", i));
    let ap = ap_content(&doc, &list(&doc, 0)[i]);
    assert!(ap.contains("(APPROVED) Tj") && ap.contains("(By Ada at 2:14 pm, Oct 02, 2026) Tj") && ap.contains("/HelvB"), "{ap}");
    let sign = Shape::Stamp { rect: [100.0, 300.0, 220.0, 330.0], stamp: StampKind::SignHere, by: None };
    let j = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, style: Style::default_for(&sign), shape: sign, contents: String::new(), author: "Ada".into() },
        &Meta::default(),
    )
    .unwrap();
    assert!(ap_content(&doc, &list(&doc, 0)[j]).contains("(SIGN HERE) Tj"));
    assert_eq!(StampKind::from_name(b"Approved"), Some(StampKind::Approved), "standard names");
    assert!(StampKind::ALL.iter().all(|k| k.size().0 >= 80.0));
}

#[test]
fn links_are_added_edited_listed_and_removed() {
    use crate::links::{self, Highlight, LinkAction, LinkStyle};
    let mut doc = fixture();
    let before = links::list(&doc).len();
    let i = links::add(&mut doc, 0, [10.0, 10.0, 110.0, 30.0], &LinkAction::Uri("https://example.org".into()), &LinkStyle::default()).unwrap();
    let style = LinkStyle { visible: true, color: [1.0, 0.0, 0.0], width: 2.0, dashed: true, underline: false, highlight: Highlight::Outline };
    links::add(&mut doc, 1, [10.0, 10.0, 60.0, 30.0], &LinkAction::Page(0), &style).unwrap();
    let doc = reopen(&doc);
    let all = links::list(&doc);
    assert_eq!(all.len(), before + 2);
    let web = all.iter().find(|l| l.page == 0 && l.index == i).unwrap();
    assert_eq!(
        (web.action.clone(), web.style.visible, web.style.highlight),
        (LinkAction::Uri("https://example.org".into()), false, Highlight::Invert)
    );
    let page = all.iter().find(|l| l.page == 1 && l.action == LinkAction::Page(0)).unwrap().clone();
    assert_eq!(page.style, style);
    let mut doc = doc;
    links::set(&mut doc, 1, page.index, Some([0.0, 0.0, 50.0, 20.0]), Some(&LinkAction::Uri("mailto:ada@example.org".into())), None).unwrap();
    let changed = links::list(&doc).into_iter().find(|l| l.page == 1 && l.index == page.index).unwrap();
    assert_eq!((changed.rect, changed.action), ([0.0, 0.0, 50.0, 20.0], LinkAction::Uri("mailto:ada@example.org".into())));
    links::delete(&mut doc, 1, page.index).unwrap();
    assert!(links::delete(&mut doc, 0, 999).is_err(), "no such annotation");
    let n = links::remove_all(&mut doc, None).unwrap();
    assert!(n >= 1 && links::list(&doc).is_empty());
    assert!(links::add(&mut doc, 0, [0.0, 0.0, 1.0, 1.0], &LinkAction::Page(0), &LinkStyle::default()).is_err(), "too small");
}

#[test]
fn link_uri_is_percent_encoded_to_7_bit_ascii() {
    use crate::links::{self, LinkAction, LinkStyle};
    let mut doc = fixture();
    for url in ["https://example.com/ação", "https://example.com/a%20b"] {
        links::add(&mut doc, 0, [10.0, 10.0, 110.0, 30.0], &LinkAction::Uri(url.into()), &LinkStyle::default()).unwrap();
    }
    let doc = reopen(&doc);
    let urls: Vec<String> = links::list(&doc)
        .into_iter()
        .filter_map(|link| match link.action {
            LinkAction::Uri(url) => Some(url),
            _ => None,
        })
        .collect();
    assert_eq!(urls, ["https://example.com/a%C3%A7%C3%A3o", "https://example.com/a%20b"]);
    assert!(urls.iter().all(|url| url.is_ascii()));
}

#[test]
fn link_edit_rejects_non_finite_and_overflowed_rectangles_without_mutating_the_pdf() {
    use crate::links::{self, LinkAction, LinkStyle};
    let mut doc = fixture();
    let original_rect = [10.0, 20.0, 110.0, 70.0];
    let index = links::add(&mut doc, 0, original_rect, &LinkAction::Uri("https://example.org".into()), &LinkStyle::default()).unwrap();
    let before = links::list(&doc);
    let changed_action = LinkAction::Uri("https://other.example".into());
    for rect in [
        [f64::NAN, 0.0, 100.0, 30.0],
        [0.0, 0.0, f64::INFINITY, 30.0],
        [f64::NEG_INFINITY, 0.0, 100.0, 30.0],
        [-1e308, 0.0, 1e308, 30.0],
        [0.0, 0.0, 1.5, 30.0],
    ] {
        assert!(links::set(&mut doc, 0, index, Some(rect), Some(&changed_action), None).is_err(), "edit accepted {rect:?}");
        assert_eq!(links::list(&doc), before, "invalid edit changed an existing link");
        assert!(links::add(&mut doc, 0, rect, &changed_action, &LinkStyle::default()).is_err(), "add accepted {rect:?}");
    }
    // A reversed but otherwise valid rectangle is normalized on edit.
    links::set(&mut doc, 0, index, Some([110.0, 70.0, 10.0, 20.0]), None, None).unwrap();
    let edited = links::list(&doc).into_iter().find(|l| l.page == 0 && l.index == index).map(|l| l.rect);
    assert_eq!(edited, Some(original_rect));
}

#[test]
fn urls_are_found_in_text() {
    let t: Vec<char> = "See https://example.org/a?b=1, or www.rust-lang.org. Not a.b or http:/x.".chars().collect();
    let found: Vec<String> = crate::links::find_urls(&t).into_iter().map(|(_, u)| u).collect();
    assert_eq!(found, ["https://example.org/a?b=1", "http://www.rust-lang.org"]);
}

#[test]
fn common_email_addresses_become_mailto_links_with_source_character_ranges() {
    let source = "İ Contact ada.lovelace+forms@example.co.uk, browse HTTPS://EXAMPLE.ORG; or ask admin@example.org.";
    let chars: Vec<char> = source.chars().collect();
    let links = crate::links::find_urls(&chars);
    let found: Vec<(String, String)> = links.into_iter().map(|(range, url)| (chars.get(range).unwrap().iter().collect(), url)).collect();
    assert_eq!(
        found,
        [
            ("ada.lovelace+forms@example.co.uk".into(), "mailto:ada.lovelace+forms@example.co.uk".into()),
            ("HTTPS://EXAMPLE.ORG".into(), "HTTPS://EXAMPLE.ORG".into()),
            ("admin@example.org".into(), "mailto:admin@example.org".into()),
        ]
    );
}

#[test]
fn malformed_email_addresses_are_not_autolinked() {
    for invalid in ["a@b", "broken@localhost", "a..b@example.org", "foo@.example.org", "foo@example..org", "foo@example.com@x"] {
        let input: Vec<char> = invalid.chars().collect();
        assert!(crate::links::find_urls(&input).is_empty(), "{invalid:?} produced a link");
    }
}

#[test]
fn urls_are_found_after_length_changing_lowercase() {
    // U+0130 (İ) lowercases to "i" plus a combining dot above, so a case-folded copy is longer
    // than the source. The old matcher took the address offset from that copy and sliced the
    // source with it, panicking at `chars[i..j]` (#816).
    let mut text = "\u{130}".repeat(20);
    text.push_str(" http://example.com");
    let chars: Vec<char> = text.chars().collect();
    let found = crate::links::find_urls(&chars);
    assert_eq!(found.len(), 1, "{found:?}");
    let (range, uri) = found.into_iter().next().unwrap();
    assert_eq!(uri, "http://example.com");
    assert_eq!(range, 21..39, "range is in source-character indices");
}

#[test]
fn url_scheme_and_www_match_case_insensitively() {
    let t: Vec<char> = "HTTP://Example.COM".chars().collect();
    let found: Vec<String> = crate::links::find_urls(&t).into_iter().map(|(_, u)| u).collect();
    assert_eq!(found, ["HTTP://Example.COM"]);
    let t: Vec<char> = "\u{130} www.Example.org".chars().collect();
    let found: Vec<String> = crate::links::find_urls(&t).into_iter().map(|(_, u)| u).collect();
    assert_eq!(found, ["http://www.Example.org"]);
}

#[test]
fn polygons_clouds_connected_lines_callouts_and_carets_are_drawn() {
    let mut doc = fixture();
    let tri = vec![[100.0, 100.0], [200.0, 100.0], [150.0, 180.0]];
    let i = add_annotation(&mut doc, &new(0, Shape::Polygon { vertices: tri.clone(), cloud: false }), &meta("p")).unwrap();
    let c = add_annotation(&mut doc, &new(0, Shape::Polygon { vertices: tri.clone(), cloud: true }), &meta("c")).unwrap();
    let l = add_annotation(
        &mut doc,
        &new(0, Shape::PolyLine { vertices: vec![[300.0, 300.0], [350.0, 320.0], [400.0, 300.0]], start: LineEnding::None, end: LineEnding::None }),
        &meta("l"),
    )
    .unwrap();
    let co = add_annotation(
        &mut doc,
        &new(
            0,
            Shape::Callout {
                rect: [300.0, 500.0, 420.0, 540.0],
                knee: [260.0, 520.0],
                point: [220.0, 460.0],
                font_size: 10.0,
                ending: LineEnding::OpenArrow,
            },
        ),
        &meta("co"),
    )
    .unwrap();
    let k = add_annotation(&mut doc, &new(0, Shape::Caret { rect: [50.0, 600.0, 60.0, 612.0] }), &meta("k")).unwrap();
    let doc = reopen(&doc);
    let a = list(&doc, 0);

    let p = &a[i];
    assert_eq!(p.name(b"Subtype"), Some(&b"Polygon"[..]));
    assert_eq!(text(p, b"Subj"), "Polygon");
    let ap = ap_content(&doc, p);
    assert!(ap.contains("100 100 m") && ap.contains("150 180 l") && ap.contains("h\nS"), "{ap}");
    let r = rect(p);
    assert!(r[0] <= 99.0 && r[3] >= 181.0, "{r:?}");

    let cl = &a[c];
    assert_eq!((text(cl, b"Subj").as_str(), cl.name(b"IT")), ("Cloud", Some(&b"PolygonCloud"[..])));
    let ap = ap_content(&doc, cl);
    assert!(ap.matches(" c\n").count() >= 6, "bumps along every edge: {ap}");
    // Bumps bulge outwards: the outline reaches below the bottom edge.
    let r = rect(cl);
    assert!(r[1] < 100.0 - appearance::cloud_radius(2.0), "{r:?}");

    let pl = &a[l];
    assert_eq!((pl.name(b"Subtype"), text(pl, b"Subj").as_str()), (Some(&b"PolyLine"[..]), "Polygonal Line"));
    let ap = ap_content(&doc, pl);
    assert!(ap.contains("400 300 l") && !ap.contains("h\n"), "open path: {ap}");

    let callout = &a[co];
    assert_eq!(callout.name(b"IT"), Some(&b"FreeTextCallout"[..]));
    let line: Vec<f64> = callout.get(b"CL").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(line, vec![220.0, 460.0, 260.0, 520.0, 300.0, 520.0], "attached to the box's left side");
    let r = rect(callout);
    assert!(r[0] < 220.0 && r[1] < 460.0 && r[2] >= 420.0 && r[3] >= 540.0, "{r:?}");
    let ap = ap_content(&doc, callout);
    assert!(ap.contains("220 460 m") && ap.contains("(hello) Tj"), "{ap}");

    let caret = &a[k];
    assert_eq!((caret.name(b"Subtype"), text(caret, b"Subj").as_str()), (Some(&b"Caret"[..]), "Inserted Text"));
    assert!(ap_content(&doc, caret).contains(" c h f"));

    // Resizing a callout moves its text box; the leader re-attaches.
    let mut doc = doc;
    set_rect(&mut doc, 0, co, [100.0, 500.0, 200.0, 540.0], &meta("x")).unwrap();
    let callout = &list(&doc, 0)[co];
    let line: Vec<f64> = callout.get(b"CL").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(&line[4..], &[200.0, 520.0], "now the right side");
    assert!(ap_content(&doc, callout).contains("(hello) Tj"));

    // Moving shifts vertices.
    move_annotation(&mut doc, 0, i, 10.0, 0.0, &meta("m")).unwrap();
    let v: Vec<f64> = list(&doc, 0)[i].get(b"Vertices").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(v[0], 110.0);

    for bad in [
        Shape::Polygon { vertices: vec![[0.0, 0.0], [10.0, 10.0]], cloud: false },
        Shape::PolyLine { vertices: vec![[0.0, 0.0]], start: LineEnding::None, end: LineEnding::None },
        Shape::Caret { rect: [0.0, 0.0, 0.0, 10.0] },
    ] {
        assert!(add_annotation(&mut doc, &new(0, bad), &meta("b")).is_err());
    }
}

#[test]
fn cloud_paths_bulge_outwards_either_way_round() {
    let ccw = [(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)];
    let cw: Vec<(f64, f64)> = ccw.iter().rev().copied().collect();
    for pts in [ccw.to_vec(), cw] {
        let p = cloud_ys(&appearance::cloud_path(&pts, 5.0));
        assert!(p.iter().any(|y| *y < -3.0) && p.iter().any(|y| *y > 103.0), "{p:?}");
        assert!(p.iter().all(|y| *y > -10.0 && *y < 110.0));
    }
}

/// Every y coordinate of the curve control points in a cloud path.
fn cloud_ys(path: &str) -> Vec<f64> {
    path.lines()
        .filter(|l| l.ends_with(" c"))
        .flat_map(|l| {
            let v: Vec<f64> = l.split_whitespace().filter_map(|t| t.parse().ok()).collect();
            [v[1], v[3]]
        })
        .collect()
}

#[test]
fn replace_text_groups_a_strikeout_and_a_caret() {
    let mut doc = fixture();
    let quads = [[100.0, 720.0, 200.0, 720.0, 100.0, 706.0, 200.0, 706.0]];
    let red = Style { color: [0.89, 0.13, 0.13], opacity: 1.0, width: 1.0, fill: None };
    let blue = Style { color: [0.0, 0.47, 0.84], opacity: 1.0, width: 1.0, fill: None };
    let i = add_text_replacement(&mut doc, 0, &quads, "new words", "Ada", &red, &blue, &meta("r"), &meta("r-caret")).unwrap();
    let doc = reopen(&doc);
    let a = list(&doc, 0);
    let strike = &a[i];
    assert_eq!((strike.name(b"Subtype"), strike.name(b"IT")), (Some(&b"StrikeOut"[..]), Some(&b"StrikeOutTextEdit"[..])));
    let caret = a.iter().find(|d| d.name(b"Subtype") == Some(b"Caret")).unwrap();
    assert_eq!((text(caret, b"Contents").as_str(), caret.name(b"RT")), ("new words", Some(&b"Group"[..])));
    assert!(caret.reference(b"IRT").is_some());
    // #2666: the pair needs its own `/NM` each. XFDF names a reply by the `/NM` of what it
    // replies to, so sharing one id writes `inreplyto` equal to the caret's own `name` and the
    // pair does not survive an export and import.
    assert_eq!(text(caret, b"NM").as_str(), "r-caret");
    assert_eq!(text(strike, b"NM").as_str(), "r");
    assert_ne!(text(caret, b"NM"), text(strike, b"NM"), "the caret must not carry the strikeout's name");
    let irt = caret.reference(b"IRT").unwrap();
    assert_eq!(text(doc.get(irt).as_dict().unwrap(), b"NM").as_str(), "r", "the caret replies to the strikeout");
    let r = rect(caret);
    assert!(r[0] < 200.0 && r[2] > 200.0 && r[1] < 706.0, "at the end of the line, below its baseline: {r:?}");
    // Deleting the strikeout takes the caret with it (the group).
    let mut doc = doc;
    delete_annotation(&mut doc, 0, i).unwrap();
    assert!(!list(&doc, 0).iter().any(|d| d.name(b"Subtype") == Some(b"Caret")));
    assert!(add_text_replacement(&mut doc, 0, &[], "x", "Ada", &red, &blue, &meta("r"), &meta("r-caret")).is_err());
}

#[test]
fn files_attach_as_comments() {
    let mut doc = fixture();
    let data = b"col1,col2\n1,2\n".to_vec();
    let shape = Shape::Attachment { at: [300.0, 500.0], icon: AttachIcon::Paperclip, file: "data.csv".into(), data: data.clone() };
    let i = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, shape, style: Style::default(), contents: String::new(), author: "Ada".into() },
        &meta("f"),
    )
    .unwrap();
    let doc = reopen(&doc);
    let a = &list(&doc, 0)[i];
    assert_eq!((a.name(b"Subtype"), a.name(b"Name")), (Some(&b"FileAttachment"[..]), Some(&b"Paperclip"[..])));
    assert_eq!(text(a, b"Contents"), "data.csv", "the file name describes it");
    let fs = doc.resolve(a.get(b"FS").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(text(&fs, b"UF"), "data.csv");
    let ef = fs.get(b"EF").and_then(|e| e.as_dict()).and_then(|e| e.reference(b"F")).unwrap();
    let Object::Stream(s) = &*doc.get(ef) else { panic!() };
    assert_eq!(s.decoded().unwrap(), data);
    assert!(ap_content(&doc, a).contains(" c\n") || ap_content(&doc, a).contains(" c "), "a drawn paperclip");
    let mut doc = doc;
    let bad = Shape::Attachment { at: [0.0, 0.0], icon: AttachIcon::Tag, file: " ".into(), data: Vec::new() };
    assert!(
        add_annotation(
            &mut doc,
            &NewAnnotation { page: 0, shape: bad, style: Style::default(), contents: String::new(), author: String::new() },
            &meta("x")
        )
        .is_err()
    );
}

#[test]
fn the_eraser_cuts_strokes_and_removes_empty_drawings() {
    let mut doc = fixture();
    let line = |y: f64| (0..=10).map(|k| [100.0 + k as f64 * 20.0, y]).collect::<Vec<_>>();
    let shape = Shape::Ink { strokes: vec![line(500.0), line(400.0)] };
    let i = add_annotation(&mut doc, &new(0, shape), &meta("i")).unwrap();
    // A vertical swipe through the middle of both lines.
    assert!(erase_ink(&mut doc, 0, i, &[[200.0, 550.0], [200.0, 350.0]], 5.0, &meta("e")).unwrap());
    let d = &list(&doc, 0)[i];
    let strokes = d.get(b"InkList").unwrap().as_array().unwrap().len();
    assert_eq!(strokes, 4, "each line cut in two");
    assert!(!erase_ink(&mut doc, 0, i, &[[600.0, 100.0]], 5.0, &meta("e")).unwrap(), "nothing under the eraser");
    // Rubbing out everything deletes the drawing.
    let all: Vec<[f64; 2]> = (0..=20).map(|k| [100.0 + k as f64 * 10.0, 500.0]).chain((0..=20).map(|k| [100.0 + k as f64 * 10.0, 400.0])).collect();
    erase_ink(&mut doc, 0, i, &all[..21], 8.0, &meta("e")).unwrap();
    erase_ink(&mut doc, 0, i, &all[21..], 8.0, &meta("e")).unwrap();
    assert!(!list(&doc, 0).iter().any(|d| d.name(b"Subtype") == Some(b"Ink")));
}

/// A one-page document from object bodies (object 1 is the catalog, 3 the page).
fn document_of(objs: &[&[u8]]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).expect("opens")
}

#[test]
fn comments_without_appearances_get_one_for_display_only() {
    let doc = document_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R] >>",
        b"<< /Type /Annot /Subtype /FreeText /Rect [48 582 285 632] /Contents (FreeText annotation with valid /DA string.) /DA (/Helv 10 Tf 0 0 1 rg) /Border [0 0 1] /C [.85 .47 .02] >>",
        b"<< /Type /Annot /Subtype /Ink /Rect [70 392 275 472] /InkList [[80 402 120 452 160 412 210 462 260 417]] /Border [0 0 2] /C [.49 .18 .07] >>",
        b"<< /Type /Annot /Subtype /Text /Rect [400 717 420 737] /C [1 1 0] /Contents (A note) >>",
        b"<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] /C [1 0 0] /AP << /N 11 0 R >> >>",
        b"<< /Type /Annot /Subtype /Link /Rect [48 717 308 741] /Border [0 0 1] /C [0 0 1] >>",
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (f) /Rect [10 100 100 120] >>",
        b"<< /Type /Annot /Subtype /Sound /Rect [10 200 30 220] >>",
        b"<< /Type /XObject /Subtype /Form /BBox [10 10 50 50] /Length 0 >>\nstream\n\nendstream",
    ]);
    let display = with_missing_appearances(&doc).expect("three comments need an appearance");
    let has_ap = |doc: &Document| list(doc, 0).iter().map(|d| d.get(b"AP").is_some()).collect::<Vec<_>>();
    assert_eq!(has_ap(&doc), [false, false, false, true, false, false, false], "the document itself is untouched");
    assert_eq!(has_ap(&display), [true, true, true, true, false, false, false], "FreeText, Ink and Text get one; the rest don't");
    let shown = list(&display, 0);
    let free_text = ap_content(&display, &shown[0]);
    assert!(free_text.contains("re f") && free_text.contains("Tj"), "background box and text: {free_text}");
    assert_eq!(shown[3].get(b"AP"), list(&doc, 0)[3].get(b"AP"), "an existing appearance is kept");
    // The display copy survives a save and reopen (what the renderer reads).
    assert_eq!(has_ap(&reopen(&display)), [true, true, true, true, false, false, false]);
    // Nothing to add: no copy.
    let complete = document_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
        b"<< /Type /Annot /Subtype /Link /Rect [48 717 308 741] >>",
        b"<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] /C [1 0 0] /AP << /N 6 0 R >> >>",
        b"<< /Type /XObject /Subtype /Form /BBox [10 10 50 50] /Length 0 >>\nstream\n\nendstream",
    ]);
    assert!(with_missing_appearances(&complete).is_none());
}

fn line_dict(coords: [f64; 4], ending: &str) -> pdfcraft_cos::Dict {
    let mut d = pdfcraft_cos::Dict::new();
    d.set(b"Subtype".to_vec(), Object::name("Line"));
    d.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 300.0, 300.0].into_iter().map(Object::Real).collect()));
    d.set(b"C".to_vec(), Object::Array([1.0, 0.0, 0.0].into_iter().map(Object::Real).collect()));
    d.set(b"L".to_vec(), Object::Array(coords.into_iter().map(Object::Real).collect()));
    d.set(b"LE".to_vec(), Object::Array(vec![Object::name("None"), Object::name(ending)]));
    d
}

#[test]
fn malformed_optional_interior_color_does_not_hide_shape_strokes() {
    let mut square = pdfcraft_cos::Dict::new();
    square.set(b"Subtype".to_vec(), Object::name("Square"));
    square.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 40.0, 30.0].into_iter().map(Object::Real).collect()));
    square.set(b"C".to_vec(), Object::Array([1.0, 0.0, 0.0].into_iter().map(Object::Real).collect()));
    let malformed = Object::Array(vec![Object::Real(1.0), Object::Real(0.0)]);
    square.set(b"IC".to_vec(), malformed.clone());
    let mut circle = square.clone();
    circle.set(b"Subtype".to_vec(), Object::name("Circle"));

    let mut polygon = pdfcraft_cos::Dict::new();
    polygon.set(b"Subtype".to_vec(), Object::name("Polygon"));
    polygon.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 40.0, 30.0].into_iter().map(Object::Real).collect()));
    polygon.set(b"C".to_vec(), Object::Array([1.0, 0.0, 0.0].into_iter().map(Object::Real).collect()));
    polygon.set(b"Vertices".to_vec(), Object::Array([0.0, 0.0, 40.0, 0.0, 20.0, 30.0].into_iter().map(Object::Real).collect()));
    polygon.set(b"IC".to_vec(), malformed.clone());

    let mut line = line_dict([0.0, 0.0, 40.0, 30.0], "None");
    line.set(b"IC".to_vec(), malformed.clone());
    let mut polyline = pdfcraft_cos::Dict::new();
    polyline.set(b"Subtype".to_vec(), Object::name("PolyLine"));
    polyline.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 40.0, 30.0].into_iter().map(Object::Real).collect()));
    polyline.set(b"C".to_vec(), Object::Array([1.0, 0.0, 0.0].into_iter().map(Object::Real).collect()));
    polyline.set(b"Vertices".to_vec(), Object::Array([0.0, 0.0, 40.0, 0.0, 20.0, 30.0].into_iter().map(Object::Real).collect()));
    polyline.set(b"LE".to_vec(), Object::Array(vec![Object::name("None"), Object::name("None")]));
    polyline.set(b"IC".to_vec(), malformed);

    for (name, annotation) in [("Square", square), ("Circle", circle), ("Polygon", polygon), ("Line", line), ("PolyLine", polyline)] {
        assert!(appearance::build(&annotation).is_some(), "malformed optional /IC must not hide a valid {name} stroke");
    }

    let doc = document_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 50 40] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        b"<< /Type /Annot /Subtype /Square /Rect [5 5 45 35] /C [1 0 0] /IC [1 0] >>",
    ]);
    let display = with_missing_appearances(&doc).expect("the valid square gets a fallback appearance");
    let rendered = list(&display, 0).remove(0);
    let content = ap_content(&display, &rendered);
    assert!(content.contains("1 0 0 RG") && content.contains(" re\nS\n"), "the stroke remains drawable without a fill: {content}");
    assert!(list(&doc, 0)[0].get(b"AP").is_none(), "display generation leaves the source document unchanged");
}

#[test]
fn every_line_ending_is_drawn() {
    let filled = [LineEnding::Square, LineEnding::Circle, LineEnding::Diamond, LineEnding::ClosedArrow, LineEnding::RClosedArrow];
    let (mut open, mut reverse) = (String::new(), String::new());
    for ending in LineEnding::ALL {
        let mut doc = fixture();
        add_annotation(
            &mut doc,
            &new(0, Shape::Line { from: [80.0, 100.0], to: [200.0, 160.0], start: LineEnding::None, end: ending }),
            &meta("ending"),
        )
        .unwrap();
        let doc = reopen(&doc);
        let line = list(&doc, 0).into_iter().find(|d| d.name(b"Subtype") == Some(b"Line")).expect("line");
        let content = ap_content(&doc, &line);
        assert!(!content.is_empty(), "{ending:?}");
        let paints = content.contains("h B") || content.contains("B\n");
        assert_eq!(paints, filled.contains(&ending), "{ending:?} fill: {content}");
        if ending != LineEnding::None {
            let r = rect(&line);
            assert!(r[0] < 70.0 && r[2] > 210.0, "{ending:?} rectangle includes the ending: {r:?}");
        }
        if ending == LineEnding::OpenArrow {
            open = content.clone();
        }
        if ending == LineEnding::ROpenArrow {
            reverse = content;
        }
    }
    assert_ne!(open, reverse, "a reverse arrow points the other way");

    let mut doc = fixture();
    let index = add_annotation(
        &mut doc,
        &new(0, Shape::Line { from: [40.0, 40.0], to: [140.0, 40.0], start: LineEnding::None, end: LineEnding::None }),
        &meta("plain"),
    )
    .unwrap();
    let before = rect(&list(&doc, 0).into_iter().find(|d| d.name(b"Subtype") == Some(b"Line")).expect("line"));
    set_style(&mut doc, 0, index, None, None, None, Some(&[LineEnding::None, LineEnding::Square]), &meta("style")).unwrap();
    let mut doc = reopen(&doc);
    let line = list(&doc, 0).into_iter().find(|d| d.name(b"Subtype") == Some(b"Line")).expect("line");
    let after = rect(&line);
    assert!(after[1] < before[1] - 5.0 && after[3] > before[3] + 5.0, "the square is not clipped: {before:?} → {after:?}");
    assert!(ap_content(&doc, &line).contains("re h B"), "square ending");

    add_annotation(
        &mut doc,
        &new(0, Shape::PolyLine { vertices: vec![[40.0, 200.0], [90.0, 260.0], [150.0, 200.0]], start: LineEnding::Circle, end: LineEnding::Slash }),
        &meta("poly"),
    )
    .unwrap();
    add_annotation(
        &mut doc,
        &new(
            0,
            Shape::Callout {
                rect: [300.0, 500.0, 420.0, 540.0],
                knee: [260.0, 520.0],
                point: [220.0, 460.0],
                font_size: 10.0,
                ending: LineEnding::Diamond,
            },
        ),
        &meta("call"),
    )
    .unwrap();
    let doc = reopen(&doc);
    let all = list(&doc, 0);
    let poly = all.iter().find(|d| d.name(b"Subtype") == Some(b"PolyLine")).expect("polyline");
    let poly_ap = ap_content(&doc, poly);
    assert!(poly_ap.contains("B\n") && poly_ap.contains(" l S"), "circle fills and the slash only strokes: {poly_ap}");
    let call = all.iter().find(|d| d.name(b"IT") == Some(b"FreeTextCallout")).expect("callout");
    assert_eq!(call.name(b"LE"), Some(b"Diamond".as_slice()));
    assert!(ap_content(&doc, call).contains("h B"), "diamond callout");

    assert!(appearance::build(&line_dict([f64::NAN, 0.0, 10.0, 0.0], "OpenArrow")).is_none(), "a non-finite endpoint is rejected");
    assert!(appearance::build(&line_dict([0.0, 0.0, 10.0, 0.0], "Foo")).is_none(), "an unknown ending is not replaced");
}

#[test]
fn redraw_keeps_shared_annotation_appearances_and_drops_stale_alternates() {
    let alternates: [(&[u8], &[u8]); 2] = [(b"R", b"0 0 20 10 re f\n"), (b"D", b"1 1 18 8 re S\n")];
    for indirect in [false, true] {
        let mut doc = fixture();
        let first = add_annotation(&mut doc, &new(0, Shape::Rectangle { rect: [10.0, 10.0, 110.0, 60.0] }), &meta("first")).unwrap();
        let other = add_annotation(&mut doc, &new(0, Shape::Rectangle { rect: [120.0, 10.0, 220.0, 60.0] }), &meta("other")).unwrap();
        let (_, first_ref) = annot_ref(&mut doc, 0, first).unwrap();
        let (_, other_ref) = annot_ref(&mut doc, 0, other).unwrap();
        let mut entries = annot_dict(&doc, first_ref).get(b"AP").unwrap().as_dict().unwrap().clone();
        for (key, bytes) in alternates {
            let mut d = Dict::new();
            d.set(b"Type".to_vec(), Object::name("XObject"));
            d.set(b"Subtype".to_vec(), Object::name("Form"));
            d.set(b"BBox".to_vec(), num_array(&[0.0, 0.0, 20.0, 10.0]));
            let r = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(d, bytes.to_vec())));
            entries.set(key.to_vec(), Object::Ref(r));
        }
        entries.set(b"VendorState".to_vec(), Object::name("Retained"));
        let shared = if indirect { Object::Ref(doc.add(Object::Dict(entries))) } else { Object::Dict(entries) };
        for r in [first_ref, other_ref] {
            doc.update_dict(r, |d| d.set(b"AP".to_vec(), shared.clone())).unwrap();
        }
        let mut doc = reopen(&doc);
        let other_dict = list(&doc, 0)[other].clone();
        let source = other_dict.get(b"AP").unwrap();
        let before = doc.resolve(source);
        set_style(&mut doc, 0, first, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
        assert_eq!(doc.resolve(source), before, "a shared AP must not change");
        for full in [false, true] {
            let bytes = if full {
                pdfcraft_cos::write_full(&doc, &SaveOptions::default()).unwrap()
            } else {
                assert!(!doc.revisions().is_empty(), "incremental save needs an existing revision");
                assert!(!doc.encryption_changed() && !doc.full_save_required(), "this edit must not require a full rewrite");
                let original = doc.bytes();
                let bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
                assert!(bytes.len() > original.len(), "incremental save appends the changed appearance");
                assert!(bytes.starts_with(original.as_slice()), "incremental save preserves the complete original prefix");
                bytes
            };
            hayro_syntax::Pdf::new(bytes.clone()).unwrap();
            let doc = Document::open(Arc::new(bytes)).unwrap();
            let all = list(&doc, 0);
            let first_ap = doc.resolve(all[first].get(b"AP").unwrap());
            let other_ap = doc.resolve(all[other].get(b"AP").unwrap());
            let first_ap = first_ap.as_dict().unwrap();
            let other_ap = other_ap.as_dict().unwrap();
            assert_ne!(first_ap.get(b"N"), other_ap.get(b"N"));
            // The restyled annotation keeps unknown entries, but not down/rollover looks in its
            // old colour.
            assert_eq!(first_ap.len(), 2);
            assert_eq!(other_ap.len(), 4);
            for (key, bytes) in alternates {
                assert!(first_ap.get(key).is_none(), "stale /{}", String::from_utf8_lossy(key));
                let object = doc.resolve(other_ap.get(key).unwrap());
                let Object::Stream(stream) = &*object else { panic!("alternate appearance") };
                assert_eq!(stream.decoded().unwrap(), bytes);
            }
            assert_eq!(first_ap.name(b"VendorState"), Some(&b"Retained"[..]));
            assert_eq!(other_ap.name(b"VendorState"), Some(&b"Retained"[..]));
            assert!(ap_content(&doc, &all[first]).contains("1 0 0 RG"));
            assert!(ap_content(&doc, &all[other]).contains("0 0.4 1 RG"));
        }
    }
}

#[test]
fn non_markup_annotations_are_not_comments() {
    // #169: a LaTeX `animate` player's Screen annotation showed up in the Comments list.
    for s in ["Link", "Widget", "Popup", "Screen", "Movie", "RichMedia", "3D", "PrinterMark", "TrapNet", "Watermark"] {
        assert!(!is_comment_subtype(s), "{s}");
    }
    for s in ["Text", "FreeText", "Highlight", "Ink", "Stamp", "FileAttachment", "Redact", "Sound"] {
        assert!(is_comment_subtype(s), "{s}");
    }
}

/// A drawing (a drawn Fill & Sign signature is one) resizes by scaling its strokes into the new
/// rectangle, keeping each side's stroke margin, and gets a fresh appearance.
#[test]
fn drawings_resize_by_scaling_their_strokes() {
    let mut doc = fixture();
    let strokes = vec![vec![[100.0, 400.0], [150.0, 460.0], [200.0, 410.0]], vec![[120.0, 420.0], [180.0, 430.0]]];
    let i = add_annotation(&mut doc, &new(0, Shape::Ink { strokes }), &meta("i")).unwrap();
    let nums = |o: &Object| -> Vec<f64> { o.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect() };
    let points = |doc: &Document| -> Vec<[f64; 2]> {
        let d = &list(doc, 0)[i];
        d.get(b"InkList").unwrap().as_array().unwrap().iter().flat_map(|s| nums(s).as_chunks::<2>().0.to_vec()).collect()
    };
    let before = points(&doc);
    let r0 = nums(list(&doc, 0)[i].get(b"Rect").unwrap());
    let lo = |k: usize| before.iter().map(|p| p[k]).fold(f64::MAX, f64::min);
    let hi = |k: usize| before.iter().map(|p| p[k]).fold(f64::MIN, f64::max);
    let margin = [lo(0) - r0[0], lo(1) - r0[1], r0[2] - hi(0), r0[3] - hi(1)];
    assert!(margin.iter().all(|m| *m > 0.0), "{margin:?}");
    // Twice the size, bottom-left corner fixed.
    let rect = [r0[0], r0[1], r0[0] + 2.0 * (r0[2] - r0[0]), r0[1] + 2.0 * (r0[3] - r0[1])];
    set_rect(&mut doc, 0, i, rect, &meta("r")).unwrap();
    let d = &list(&doc, 0)[i];
    let r1 = nums(d.get(b"Rect").unwrap());
    assert!(r1.iter().zip(rect).all(|(a, b)| (a - b).abs() < 1e-6), "{r1:?} != {rect:?}");
    // Each point keeps its place relative to the drawing's bounds, inside the same margin.
    let inner = |r: &[f64]| [r[0] + margin[0], r[1] + margin[1], r[2] - margin[2], r[3] - margin[3]];
    let (a, b) = (inner(&r0), inner(&r1));
    for (p, q) in before.iter().zip(points(&doc)) {
        let expected = [b[0] + (p[0] - a[0]) / (a[2] - a[0]) * (b[2] - b[0]), b[1] + (p[1] - a[1]) / (a[3] - a[1]) * (b[3] - b[1])];
        assert!((q[0] - expected[0]).abs() < 1e-6 && (q[1] - expected[1]).abs() < 1e-6, "{q:?} != {expected:?}");
    }
    let ap = ap_content(&doc, d);
    let first = points(&doc)[0];
    assert!(ap.contains(&format!("{} {} m", n(first[0]), n(first[1]))), "appearance redrawn at the new size: {ap}");
    // Too small to hold the stroke margin.
    assert!(matches!(set_rect(&mut doc, 0, i, [100.0, 400.0, 101.0, 401.0], &meta("")), Err(AnnotError::Invalid(_))));
}

/// Comment text the standard fonts can't draw is kept, as Acrobat keeps it: a text box, Fill & Sign
/// text or a dynamic stamp's by-line is added with its text as typed, its appearance draws `?` for
/// those characters, and the comment is marked with the first one (cleared once all of it can be
/// drawn). A comment another program drew with a font that has those characters keeps that
/// appearance: a restyle is refused rather than replace it with `?`, while new text is taken.
#[test]
fn comment_text_the_standard_fonts_cannot_draw_is_kept_and_marked() {
    let mut doc = fixture();
    let mark = |doc: &Document, i: usize| pdfcraft_fonts::undrawn_mark(&list(doc, 0)[i]);
    let mut boxed = new(0, Shape::TextBox { rect: [100.0, 600.0, 300.0, 650.0], font_size: 12.0 });
    boxed.contents = "签张 Ada".into();
    let t = add_annotation(&mut doc, &boxed, &meta("t")).unwrap();
    assert_eq!(text(&list(&doc, 0)[t], b"Contents"), "签张 Ada");
    assert!(ap_content(&doc, &list(&doc, 0)[t]).contains("(?? Ada)"), "{}", ap_content(&doc, &list(&doc, 0)[t]));
    assert_eq!(mark(&doc, t), Some('签'));
    let typed = Shape::Typewriter { rect: [100.0, 700.0, 200.0, 716.0], font_size: 11.0 };
    let f = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, style: Style::default_for(&typed), shape: typed, contents: "张三".into(), author: "Ada".into() },
        &meta("x"),
    )
    .unwrap();
    assert_eq!(mark(&doc, f), Some('张'));
    let stamp =
        Shape::Stamp { rect: [100.0, 100.0, 260.0, 142.0], stamp: StampKind::DynApproved, by: Some("By 张三 at 2:14 pm, Oct 02, 2026".into()) };
    let s = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, style: Style::default_for(&stamp), shape: stamp, contents: String::new(), author: "张三".into() },
        &meta("s"),
    )
    .unwrap();
    assert_eq!(mark(&doc, s), Some('张'));
    // Our own `?` appearance is redrawn on a restyle; Western European text clears the mark.
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    assert_eq!(mark(&doc, t), Some('签'));
    set_contents(&mut doc, 0, t, "Zürich —\nGenève", &meta("")).unwrap();
    assert_eq!(mark(&doc, t), None);
    set_contents(&mut doc, 0, t, "签名", &meta("")).unwrap();
    assert_eq!((text(&list(&doc, 0)[t], b"Contents").as_str(), mark(&doc, t)), ("签名", Some('签')));
    // A text box another program drew (with a font that has 欢): a restyle keeps that appearance.
    let mut foreign = Dict::new();
    foreign.set(b"Type".to_vec(), Object::name("Annot"));
    foreign.set(b"Subtype".to_vec(), Object::name("FreeText"));
    foreign.set(b"Rect".to_vec(), Object::Array([100.0, 400.0, 300.0, 430.0].iter().map(|v| Object::Real(*v)).collect()));
    foreign.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
    foreign.set(b"Contents".to_vec(), PdfString::text("欢迎"));
    let mut drawn = Dict::new();
    drawn.set(b"Type".to_vec(), Object::name("XObject"));
    drawn.set(b"Subtype".to_vec(), Object::name("Form"));
    drawn.set(b"BBox".to_vec(), Object::Array([0.0, 0.0, 200.0, 30.0].iter().map(|v| Object::Real(*v)).collect()));
    let drawn = doc.add(Object::Stream(pdfcraft_cos::Stream::from_raw(drawn, b"BT /F1 12 Tf (\x01\x02) Tj ET".to_vec())));
    let mut ap = Dict::new();
    ap.set(b"N".to_vec(), Object::Ref(drawn));
    foreign.set(b"AP".to_vec(), Object::Dict(ap));
    let r = doc.add(Object::Dict(foreign));
    let page = page_ref(&doc, 0).unwrap();
    let mut on_page = annots(&doc, page);
    on_page.push(Object::Ref(r));
    set_annots(&mut doc, page, on_page).unwrap();
    let k = list(&doc, 0).len() - 1;
    let before = list(&doc, 0)[k].clone();
    let err = set_style(&mut doc, 0, k, Some([1.0, 0.0, 0.0]), Some(0.4), Some(6.0), None, &meta("")).unwrap_err();
    assert!(matches!(&err, AnnotError::Undrawable(m) if m.contains("can't redraw") && m.contains("\"欢\" (U+6B22)")), "{err:?}");
    assert_eq!(list(&doc, 0)[k], before, "a refused restyle keeps the colour, opacity, width and appearance");
    let err = set_rect(&mut doc, 0, k, [40.0, 40.0, 180.0, 90.0], &meta("")).unwrap_err();
    assert!(matches!(&err, AnnotError::Undrawable(_)), "{err:?}");
    assert_eq!(list(&doc, 0)[k], before, "a refused resize keeps the rectangle");
    // New text from the user is taken (and marked), as for any comment.
    set_contents(&mut doc, 0, k, "欢迎光临", &meta("")).unwrap();
    assert_eq!(mark(&doc, k), Some('欢'));
    // One without an appearance is shown in the display copy only; drawing it marks it.
    let mut bare = Dict::new();
    bare.set(b"Type".to_vec(), Object::name("Annot"));
    bare.set(b"Subtype".to_vec(), Object::name("FreeText"));
    bare.set(b"Rect".to_vec(), Object::Array([100.0, 300.0, 300.0, 330.0].iter().map(|v| Object::Real(*v)).collect()));
    bare.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
    bare.set(b"Contents".to_vec(), PdfString::text("欢迎"));
    let b = doc.add(Object::Dict(bare));
    let mut on_page = annots(&doc, page);
    on_page.push(Object::Ref(b));
    set_annots(&mut doc, page, on_page).unwrap();
    let shown = with_missing_appearances(&doc).expect("a display copy");
    assert!(shown.get(b).as_dict().unwrap().contains(b"AP"), "displayed anyway");
    assert!(!doc.get(b).as_dict().unwrap().contains(b"AP"), "the document itself is unchanged");
    set_appearance(&mut doc, b).unwrap();
    assert_eq!(doc.get(b).as_dict().and_then(pdfcraft_fonts::undrawn_mark), Some('欢'));
    // Kept through a save.
    let doc = reopen(&doc);
    assert_eq!(text(&list(&doc, 0)[t], b"Contents"), "签名");
}

/// Content edits rebuild the display copy on every commit but leave annotations alone: the
/// cached appearance is drawn once and reused after that, byte-identical.
#[test]
fn cached_appearances_are_reused_while_annotations_are_unchanged() {
    let mut doc = fixture();
    let idx = add_annotation(&mut doc, &new(0, Shape::Note { at: [100.0, 700.0], icon: NoteIcon::Comment }), &meta("cache")).expect("adds");
    // Files carry comments without appearances; strip the created one to simulate that.
    let page = page_refs(&doc).unwrap()[0];
    let r = annots(&doc, page)[idx].as_ref().expect("indirect");
    doc.update_dict(r, |d| {
        d.remove(b"AP");
    })
    .expect("strips");
    let mut cache = AppearanceCache::default();
    let first = with_missing_appearances_cached(&doc, &mut cache).expect("builds");
    assert_eq!((cache.builds(), cache.hits()), (1, 0), "only the note needs an appearance");
    let second = with_missing_appearances_cached(&doc, &mut cache).expect("reuses");
    assert_eq!((cache.builds(), cache.hits()), (1, 1), "nothing is redrawn");
    let [a, b] = [&first, &second].map(|copy| ap_content(copy, &list(copy, 0)[idx]));
    assert!(!a.is_empty());
    assert_eq!(a, b, "the reused appearance is byte-identical");
}

/// #1908: a text box's font size changes in `/DA` (colour kept), the rich text follows, the box
/// grows to hold the bigger text but never shrinks, and bad sizes and other subtypes are refused.
#[test]
fn text_box_font_size_changes_the_da_and_grows_the_box() {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [100.0, 680.0, 220.0, 692.0], font_size: 12.0 }), &meta("t")).unwrap();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    set_contents(&mut doc, 0, t, "one two three four five six seven eight nine ten eleven twelve", &meta("")).unwrap();
    let height = |doc: &Document| {
        let rect: Vec<f64> = list(doc, 0)[t].get(b"Rect").unwrap().as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        rect[3] - rect[1]
    };
    let before = height(&doc);
    set_font_size(&mut doc, 0, t, 24.0, &meta("")).unwrap();
    let doc = reopen(&doc);
    let d = &list(&doc, 0)[t];
    assert_eq!(text(d, b"DA"), "1 0 0 rg /Helv 24 Tf");
    assert!(text(d, b"DS").contains("24pt") && text(d, b"RC").contains("font-size:24pt"));
    assert_eq!(props(&doc, 0, t).unwrap().font_size, Some(24.0));
    assert!(height(&doc) > before, "the box grows");
    let mut doc = doc;
    let grown = height(&doc);
    set_font_size(&mut doc, 0, t, 6.0, &meta("")).unwrap();
    assert!(height(&doc) >= grown, "the box never shrinks");
    for bad in [0.0, 0.5, 401.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(set_font_size(&mut doc, 0, t, bad, &meta("")), Err(AnnotError::Invalid(_))), "{bad}");
    }
    assert_eq!(props(&doc, 0, t).unwrap().font_size, Some(6.0));
    let note = add_annotation(&mut doc, &new(0, Shape::Note { at: [50.0, 50.0], icon: NoteIcon::Note }), &meta("t"));
    if let Ok(i) = note {
        assert!(set_font_size(&mut doc, 0, i, 12.0, &meta("")).is_err());
        assert_eq!(props(&doc, 0, i).unwrap().font_size, None);
    }
}

mod ownership_rules {
    use super::*;
    use crate::ownership::*;

    /// A note on page 0 owned by `owner` (none: ownerless); returns its index.
    fn note(doc: &mut Document, owner: Option<&str>, id: &str) -> usize {
        let i = add_annotation(doc, &new(0, Shape::Note { at: [100.0, 700.0], icon: NoteIcon::Comment }), &meta(id)).unwrap();
        if let Some(o) = owner {
            set_extra(doc, 0, i, OWNER_KEY, o).unwrap();
        }
        i
    }

    fn reply_by(doc: &mut Document, owner: &str, to: usize, id: &str) -> usize {
        let i = add_reply(doc, 0, to, "re", "R", &meta(id)).unwrap();
        set_extra(doc, 0, i, OWNER_KEY, owner).unwrap();
        i
    }

    #[test]
    fn only_the_owner_may_change_a_comment() {
        let mut doc = fixture();
        let (a, none) = (note(&mut doc, Some("u-a"), "a"), note(&mut doc, None, "n"));
        assert_eq!(check_target(&doc, 0, a, "u-a"), Ok(()));
        assert_eq!(check_target(&doc, 0, a, "u-b"), Err(AnnotError::NotOwner));
        assert_eq!(check_target(&doc, 0, none, "u-a"), Err(AnnotError::NotOwner), "ownerless is locked for everyone");
        // The fixture's own inline square (index 0) has no owner either.
        assert_eq!(check_target(&doc, 0, 0, "u-a"), Err(AnnotError::NotOwner));
        // A position that doesn't exist is the edit's own error to report.
        assert_eq!(check_target(&doc, 0, 99, "u-a"), Ok(()));
        assert!(matches!(check_target(&doc, 9, 0, "u-a"), Err(AnnotError::NoSuchPage(9))));
    }

    #[test]
    fn owners_in_non_ascii_survive_a_save() {
        let mut doc = fixture();
        let a = note(&mut doc, Some("사용자-가"), "a");
        let doc = reopen(&doc);
        assert_eq!(check_target(&doc, 0, a, "사용자-가"), Ok(()));
        assert_eq!(check_target(&doc, 0, a, "사용자-나"), Err(AnnotError::NotOwner));
        let d = &list(&doc, 0)[a];
        assert!(d.get(OWNER_KEY.as_bytes()).and_then(|o| o.as_string()).unwrap().bytes.starts_with(&[0xFE, 0xFF]), "UTF-16BE with a BOM");
    }

    #[test]
    fn links_and_widgets_belong_to_nobody_and_popups_follow_their_parent() {
        let mut doc = fixture();
        let a = note(&mut doc, Some("u-a"), "a");
        let p = page_refs(&doc).unwrap()[0];
        let parent = annots(&doc, p)[a].as_ref().unwrap();
        let popup = doc.add(Object::Dict({
            let mut d = Dict::new();
            d.set(b"Subtype".to_vec(), Object::name("Popup"));
            d.set(b"Parent".to_vec(), Object::Ref(parent));
            d
        }));
        let link = doc.add(Object::Dict({
            let mut d = Dict::new();
            d.set(b"Subtype".to_vec(), Object::name("Link"));
            d
        }));
        let mut list = annots(&doc, p);
        list.extend([Object::Ref(popup), Object::Ref(link)]);
        set_annots(&mut doc, p, list).unwrap();
        let (pi, li) = (annots(&doc, p).len() - 2, annots(&doc, p).len() - 1);
        assert_eq!(check_target(&doc, 0, pi, "u-a"), Ok(()));
        assert_eq!(check_target(&doc, 0, pi, "u-b"), Err(AnnotError::NotOwner));
        assert_eq!(check_target(&doc, 0, li, "u-b"), Ok(()));
        assert!(!is_protected(&annot_dict(&doc, popup)) && !is_protected(&annot_dict(&doc, link)));
        // A pop-up doesn't stop its parent from being deleted.
        assert_eq!(check_delete(&doc, 0, a, "u-a"), Ok(()));
    }

    #[test]
    fn deleting_needs_every_reply_to_be_the_owners() {
        let mut doc = fixture();
        let a = note(&mut doc, Some("u-a"), "a");
        let mine = reply_by(&mut doc, "u-a", a, "r1");
        assert_eq!(check_delete(&doc, 0, a, "u-a"), Ok(()), "own replies go with it");
        let theirs = reply_by(&mut doc, "u-b", mine, "r2");
        assert_eq!(check_delete(&doc, 0, a, "u-a"), Err(AnnotError::ForeignReplies), "a reply to a reply counts");
        assert_eq!(check_delete(&doc, 0, mine, "u-a"), Err(AnnotError::ForeignReplies));
        assert_eq!(check_delete(&doc, 0, theirs, "u-b"), Ok(()));
        assert_eq!(check_delete(&doc, 0, a, "u-b"), Err(AnnotError::NotOwner));
        // A state reply or a checkmark by someone else counts too.
        let mut doc = fixture();
        let a = note(&mut doc, Some("u-a"), "a");
        let s = set_review_state(&mut doc, 0, a, ReviewState::Accepted, "B", &meta("s")).unwrap();
        set_extra(&mut doc, 0, s, OWNER_KEY, "u-b").unwrap();
        assert_eq!(check_delete(&doc, 0, a, "u-a"), Err(AnnotError::ForeignReplies));
    }

    #[test]
    fn pages_with_a_sealed_comment_are_refused_whoever_asks() {
        let mut doc = fixture();
        let i = note(&mut doc, Some("u-a"), "a");
        assert_eq!(check_pages_unsigned(&doc, &[0, 1]), Ok(()), "a plain comment is no signature");
        assert_eq!(check_all_pages_unsigned(&doc), Ok(()));
        seal(&mut doc, 0, i).unwrap();
        assert_eq!(check_pages_unsigned(&doc, &[0]), Err(AnnotError::SignedPage));
        assert_eq!(check_pages_unsigned(&doc, &[1]), Ok(()), "only the page with the signature");
        assert_eq!(check_pages_unsigned(&doc, &[7]), Ok(()), "unknown pages are the edit's to report");
        assert_eq!(check_all_pages_unsigned(&doc), Err(AnnotError::SignedPage));
    }

    #[test]
    fn pages_with_comments_of_others_are_refused() {
        let mut doc = fixture();
        note(&mut doc, Some("u-a"), "a");
        // Page 0 also has the fixture's ownerless square; page 1 its ownerless stamp.
        assert_eq!(check_pages(&doc, &[0], "u-a"), Err(AnnotError::ForeignPage));
        assert_eq!(check_pages(&doc, &[1], "u-a"), Err(AnnotError::ForeignPage));
        assert_eq!(check_pages(&doc, &[7], "u-a"), Ok(()), "unknown pages are the edit's to report");
        assert_eq!(check_all_pages(&doc, "u-a"), Err(AnnotError::ForeignPage));
        let mut clean = fixture();
        let p = page_refs(&clean).unwrap();
        set_annots(&mut clean, p[0], vec![]).unwrap();
        set_annots(&mut clean, p[1], vec![]).unwrap();
        let i = note(&mut clean, Some("u-a"), "a");
        assert_eq!(check_all_pages(&clean, "u-a"), Ok(()));
        assert_eq!(check_all_pages(&clean, "u-b"), Err(AnnotError::ForeignPage));
        let _ = i;
    }

    #[test]
    fn the_snapshot_notices_what_happened_to_others_comments() {
        let mut doc = fixture();
        let a = note(&mut doc, Some("u-a"), "a");
        let b = note(&mut doc, Some("u-b"), "b");
        let before = foreign_snapshot(&doc, "u-a");
        // Untouched, and the actor's own comment changed freely.
        move_annotation(&mut doc, 0, a, 5.0, 5.0, &meta("")).unwrap();
        assert_eq!(check_foreign_kept(&doc, &before), Ok(()));
        // Others' comment moved, deleted, or its owner rewritten.
        let mut moved = doc.clone();
        move_annotation(&mut moved, 0, b, 5.0, 5.0, &meta("")).unwrap();
        assert_eq!(check_foreign_kept(&moved, &before), Err(AnnotError::ForeignPage));
        let mut gone = doc.clone();
        delete_annotation(&mut gone, 0, b).unwrap();
        assert_eq!(check_foreign_kept(&gone, &before), Err(AnnotError::ForeignPage));
        let mut taken = doc.clone();
        set_extra(&mut taken, 0, b, OWNER_KEY, "u-a").unwrap();
        assert_eq!(check_foreign_kept(&taken, &before), Err(AnnotError::ForeignPage));
        // The fixture's inline, ownerless square is held too (it has no reference to follow).
        let mut inline = doc.clone();
        let p = page_refs(&inline).unwrap()[0];
        set_annots(&mut inline, p, annots(&doc, p).into_iter().skip(1).collect()).unwrap();
        assert_eq!(check_foreign_kept(&inline, &before), Err(AnnotError::ForeignPage));
        // On another page counts as gone.
        let mut elsewhere = doc.clone();
        let pages = page_refs(&elsewhere).unwrap();
        let mut from = annots(&elsewhere, pages[0]);
        let entry = from.remove(b);
        set_annots(&mut elsewhere, pages[0], from).unwrap();
        let mut to = annots(&elsewhere, pages[1]);
        to.push(entry);
        set_annots(&mut elsewhere, pages[1], to).unwrap();
        assert_eq!(check_foreign_kept(&elsewhere, &before), Err(AnnotError::ForeignPage));
    }

    #[test]
    fn new_comments_are_claimed_and_given_their_own_names() {
        let mut doc = fixture();
        let a = note(&mut doc, Some("u-b"), "dup");
        let known_before = known(&doc, "u-a");
        // Two new ones: one with a taken /NM, one without any.
        let c = note(&mut doc, None, "dup");
        let d = add_annotation(&mut doc, &new(0, Shape::Note { at: [200.0, 700.0], icon: NoteIcon::Comment }), &meta("")).unwrap();
        let mut n = 0;
        let claimed = claim_new(&mut doc, &known_before, "u-a", &mut || {
            n += 1;
            format!("fresh-{n}")
        })
        .unwrap();
        assert_eq!(claimed, 2);
        let l = list(&doc, 0);
        assert_eq!(text(&l[c], b"PpmOwner"), "u-a");
        assert_eq!(text(&l[d], b"PpmOwner"), "u-a");
        assert_eq!(text(&l[c], b"NM"), "fresh-1");
        assert_eq!(text(&l[d], b"NM"), "fresh-2");
        // The older ones are left alone, including the inline square of the fixture.
        assert_eq!(text(&l[a], b"PpmOwner"), "u-b");
        assert_eq!(text(&l[a], b"NM"), "dup");
        assert_eq!(text(&l[0], b"PpmOwner"), "");
        // Nothing new, nothing claimed.
        let known_now = known(&doc, "u-a");
        assert_eq!(claim_new(&mut doc, &known_now, "u-a", &mut || "x".into()).unwrap(), 0);
    }

    #[test]
    fn a_whole_new_page_is_claimed_even_for_inline_comments() {
        let mut doc = fixture();
        let before = known(&doc, "u-a");
        // A page that was not there, its comment inline.
        let pages = page_refs(&doc).unwrap();
        let page = doc.add(Object::Dict({
            let mut d = Dict::new();
            d.set(b"Type".to_vec(), Object::name("Page"));
            d.set(b"Parent".to_vec(), Object::Ref(ObjRef { num: 2, generation: 0 }));
            let mut sq = Dict::new();
            sq.set(b"Subtype".to_vec(), Object::name("Square"));
            sq.set(b"Rect".to_vec(), Object::Array(vec![Object::Int(1), Object::Int(1), Object::Int(9), Object::Int(9)]));
            d.set(b"Annots".to_vec(), Object::Array(vec![Object::Dict(sq)]));
            d
        }));
        doc.update_dict(ObjRef { num: 2, generation: 0 }, |d| {
            d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(pages[0]), Object::Ref(pages[1]), Object::Ref(page)]));
            d.set(b"Count".to_vec(), Object::Int(3));
        })
        .unwrap();
        assert_eq!(claim_new(&mut doc, &before, "u-a", &mut || "fresh".into()).unwrap(), 1);
        let l = list(&doc, 2);
        assert_eq!(text(&l[0], b"PpmOwner"), "u-a");
        assert_eq!(text(&l[0], b"NM"), "fresh");
        // The old pages' comments were not touched.
        assert_eq!(text(&list(&doc, 0)[0], b"PpmOwner"), "");
    }
}

/// The text box appearance of `contents`: its content stream and /Resources /Font /Helv.
fn text_box_ap(contents: &str) -> (String, Dict, Document, usize) {
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
    set_contents(&mut doc, 0, t, contents, &meta("")).unwrap();
    let doc = reopen(&doc);
    let d = list(&doc, 0)[t].clone();
    let n = d.get(b"AP").unwrap().as_dict().unwrap().reference(b"N").unwrap();
    let Object::Stream(s) = &*doc.get(n) else { panic!() };
    let font =
        doc.resolve(s.dict.get(b"Resources").unwrap()).as_dict().unwrap().get(b"Font").map(|f| doc.resolve(f)).unwrap().as_dict().unwrap().clone();
    (ap_content(&doc, &d), font, doc, t)
}

#[test]
fn latin_text_box_appearance_keeps_helvetica_output() {
    let (content, fonts, ..) = text_box_ap("Hello (world)");
    let helv = fonts.get(b"Helv").and_then(Object::as_dict).expect("direct Helvetica");
    assert_eq!(helv.name(b"Subtype"), Some(&b"Type1"[..]));
    assert_eq!(helv.name(b"BaseFont"), Some(&b"Helvetica"[..]));
    assert_eq!(helv.name(b"Encoding"), Some(&b"WinAnsiEncoding"[..]));
    assert_eq!(content, LATIN_BOX_CONTENT, "{content}");
}

#[test]
fn korean_text_box_embeds_a_subset_font_and_draws_glyphs() {
    if pdfcraft_fonts::subset::face().is_none() {
        return; // this build has no bundled Korean face: the Helvetica `?` path applies
    }
    let (content, fonts, doc, t) = text_box_ap("안녕하세요 한글");
    let d = &list(&doc, 0)[t];
    assert_eq!(text(d, b"Contents"), "안녕하세요 한글", "the real text stays in /Contents");
    assert_eq!(pdfcraft_fonts::undrawn_mark(d), None, "drawn, not marked as `?`");
    assert!(!content.contains("(?"), "{content}");
    let font = doc.resolve(fonts.get(b"Helv").unwrap()).as_dict().unwrap().clone();
    assert_eq!(font.name(b"Subtype"), Some(&b"Type0"[..]));
    assert_eq!(font.name(b"Encoding"), Some(&b"Identity-H"[..]));
    let Object::Stream(tu) = &*doc.resolve(font.get(b"ToUnicode").expect("ToUnicode")) else { panic!("ToUnicode is a stream") };
    let tu = String::from_utf8_lossy(&tu.decoded().unwrap()).into_owned();
    // U+C548 (안) is mapped back for copy and search.
    assert!(tu.contains("<C548>"), "{tu}");
    let cid = doc.resolve(&font.get(b"DescendantFonts").unwrap().as_array().unwrap()[0]).as_dict().unwrap().clone();
    assert_eq!(cid.name(b"Subtype"), Some(&b"CIDFontType2"[..]));
    let desc = doc.resolve(cid.get(b"FontDescriptor").unwrap()).as_dict().unwrap().clone();
    let Object::Stream(program) = &*doc.resolve(desc.get(b"FontFile2").expect("embedded program")) else { panic!() };
    println!("korean subset font program: {} bytes (flate)", program.raw.len());
    assert!(program.raw.len() < 100_000, "a subset, not the 2 MB face: {}", program.raw.len());

    // Rasterized, the box has dark glyph pixels (the page is otherwise blank at that spot).
    let page_bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(Arc::new(page_bytes), pdfcraft_render::RenderConfig::default());
    let out = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 2.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    // The interior of the box, inside its 2 pt border (the text is blue on white).
    let (x0, x1, y0, y1) = (24 * 2, 216 * 2, (792 - 697) * 2, (792 - 678) * 2);
    let dark = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|(x, y)| out.rgba[((y * out.width as usize + x) * 4)..][..3].iter().any(|c| *c < 200))
        .count();
    assert!(dark > 100, "glyphs are drawn: {dark} inked pixels");
}

/// Captured from the Helvetica-only builder before Unicode text boxes existed.
const LATIN_BOX_CONTENT: &str = "0 0.4 1 RG\n2 w\n21 676.6 198 22.4 re S\n[] 0 d\n20 675.6 200 24.4 re W n\nBT\n/Helv 12 Tf\n0 0.4 1 rg\n1 0 0 1 24 685.2 Tm (Hello \\(world\\)) Tj\nET\n";

/// A FreeText dictionary without an appearance, for the display-copy tests.
fn bare_free_text(doc: &mut Document, contents: &str, y: f64) -> ObjRef {
    let mut bare = Dict::new();
    bare.set(b"Type".to_vec(), Object::name("Annot"));
    bare.set(b"Subtype".to_vec(), Object::name("FreeText"));
    bare.set(b"Rect".to_vec(), Object::Array([100.0, y, 300.0, y + 30.0].iter().map(|v| Object::Real(*v)).collect()));
    bare.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
    bare.set(b"Contents".to_vec(), PdfString::text(contents));
    let r = doc.add(Object::Dict(bare));
    let page = page_ref(doc, 0).unwrap();
    let mut on_page = annots(doc, page);
    on_page.push(Object::Ref(r));
    set_annots(doc, page, on_page).unwrap();
    r
}

/// The `/Helv` font entry of an annotation's normal appearance.
fn helv(doc: &Document, r: ObjRef) -> Object {
    ap_font(doc, r, b"Helv")
}

/// A font entry of an annotation's normal appearance.
fn ap_font(doc: &Document, r: ObjRef, name: &[u8]) -> Object {
    let d = doc.get(r).as_dict().cloned().unwrap();
    let n = d.get(b"AP").map(|a| doc.resolve(a)).unwrap().as_dict().unwrap().get(b"N").cloned().unwrap();
    let Object::Stream(s) = &*doc.resolve(&n) else { panic!() };
    let res = doc.resolve(s.dict.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap());
    fonts.as_dict().unwrap().get(name).cloned().unwrap()
}

/// Whether this build bundles a Korean and a Japanese face (the PPM build does).
fn korean_and_japanese_faces() -> bool {
    let faces = pdfcraft_fonts::subset::faces();
    faces.iter().any(|f| f.covers("Kore")) && faces.iter().any(|f| f.covers("Jpan"))
}

#[test]
fn japanese_text_box_is_drawn_in_the_japanese_face() {
    if !korean_and_japanese_faces() {
        return; // no bundled Japanese face: the Helvetica `?` path applies
    }
    let (content, fonts, doc, t) = text_box_ap("日本語のテキスト ℃ ㎜");
    let d = &list(&doc, 0)[t];
    assert_eq!(pdfcraft_fonts::undrawn_mark(d), None, "drawn, not marked as `?`");
    assert!(!content.contains("(?") && !content.contains("/Helv1"), "one face draws it all: {content}");
    let font = doc.resolve(fonts.get(b"Helv").unwrap()).as_dict().unwrap().clone();
    assert_eq!(font.name(b"Subtype"), Some(&b"Type0"[..]));
    let base = String::from_utf8_lossy(font.name(b"BaseFont").unwrap()).into_owned();
    assert!(base.ends_with("+BIZUDPGothic"), "{base}");
}

#[test]
fn korean_text_with_symbols_the_korean_face_lacks_switches_faces_within_the_line() {
    if !korean_and_japanese_faces() {
        return;
    }
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
    set_contents(&mut doc, 0, t, "온도 25℃ 배관 100㎜", &meta("")).unwrap();
    let d = list(&doc, 0)[t].clone();
    assert_eq!(pdfcraft_fonts::undrawn_mark(&d), None, "drawn, not marked as `?`");
    let content = ap_content(&doc, &d);
    // Korean in /Helv, ℃ and ㎜ in /Helv1 (the Japanese face), and back.
    assert!(content.contains("Tj /Helv1 12 Tf <") && content.contains("Tj /Helv 12 Tf <") && !content.contains("(?"), "{content}");
    let page = page_refs(&doc).unwrap()[0];
    let r = annots(&doc, page)[t].as_ref().unwrap();
    let before = [ap_font(&doc, r, b"Helv"), ap_font(&doc, r, b"Helv1")];
    for f in &before {
        assert!(matches!(f, Object::Ref(_)), "stored as indirect fonts");
        assert_eq!(doc.resolve(f).as_dict().unwrap().name(b"Subtype"), Some(&b"Type0"[..]));
    }
    // A restyle keeps both embedded font objects.
    let objects = doc.object_numbers().len();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    assert_eq!([ap_font(&doc, r, b"Helv"), ap_font(&doc, r, b"Helv1")], before);
    assert!(doc.object_numbers().len() <= objects + 1, "only the new appearance stream is added");

    // A dynamic stamp's "By" line with a Japanese name is drawn too.
    let shape = Shape::Stamp { rect: [100.0, 100.0, 260.0, 142.0], stamp: StampKind::DynApproved, by: Some("By 山田太郎 at 2:14 pm".into()) };
    let i = add_annotation(
        &mut doc,
        &NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() },
        &Meta::default(),
    )
    .unwrap();
    let s = list(&doc, 0)[i].clone();
    assert_eq!(pdfcraft_fonts::undrawn_mark(&s), None, "drawn, not marked as `?`");
    assert!(ap_content(&doc, &s).contains("(APPROVED) Tj"));
}

#[test]
fn a_sign_box_is_a_centred_dashed_text_box_with_its_role() {
    let mut doc = fixture();
    let label = "reviewer 서명란";
    let i = add_sign_box(&mut doc, 0, [20.0, 600.0, 200.0, 660.0], "reviewer", None, label, "Ada", &meta("sb")).unwrap();
    let doc = reopen(&doc);
    let d = list(&doc, 0)[i].clone();
    assert_eq!(d.name(b"Subtype"), Some(&b"FreeText"[..]));
    assert_eq!((text(&d, b"Contents"), text(&d, b"Subj"), text(&d, b"PpmSignRole")), (label.into(), label.into(), "reviewer".into()));
    assert!(d.get(SIGNER_KEY.as_bytes()).is_none(), "no signer key without a signer");
    assert_eq!(d.int(b"Q"), Some(1));
    let bs = d.get(b"BS").unwrap().as_dict().unwrap();
    assert_eq!((bs.name(b"S"), appearance::nums(bs, b"D")), (Some(&b"D"[..]), Some(vec![4.0, 3.0])));
    let content = ap_content(&doc, &d);
    // A new box is quiet: light gray (#9CA3AF) 1 pt dashes, mid gray (#6B7280) 10 pt text. Each
    // part on its own, so neither the operator order nor the font's resource name matters.
    for part in ["0.612 0.639 0.686 RG", "1 w", "[4 3] 0 d", " 10 Tf", "0.42 0.447 0.502 rg"] {
        assert!(content.contains(part), "gray dashed border, gray text: no `{part}` in {content}");
    }
    assert!(!content.contains("1 0 0 rg") && !content.contains("0 0 0 RG"), "no red text, no black border: {content}");
    assert!(d.get(b"C").is_none(), "no fill");
    // The Korean face (when this build bundles one) draws the label, in the screen and in the file.
    if pdfcraft_fonts::subset::face().is_some() {
        assert_eq!(pdfcraft_fonts::undrawn_mark(&d), None, "drawn, not marked as `?`");
        assert!(!content.contains("(?"), "{content}");
        let n = d.get(b"AP").unwrap().as_dict().unwrap().reference(b"N").unwrap();
        let Object::Stream(s) = &*doc.get(n) else { panic!() };
        let fonts = doc.resolve(s.dict.get(b"Resources").unwrap()).as_dict().unwrap().get(b"Font").map(|f| doc.resolve(f)).unwrap().as_dict().unwrap().clone();
        let font = doc.resolve(fonts.get(b"Helv").unwrap()).as_dict().unwrap().clone();
        assert_eq!(font.name(b"Subtype"), Some(&b"Type0"[..]));
    }
}

#[test]
fn korean_text_boxes_are_sized_with_the_font_they_are_drawn_in() {
    let Some(face) = pdfcraft_fonts::subset::face() else { return };
    let text = "한글 테스트";
    // Wider than Helvetica's `?` stand-ins would suggest, and the wrapped lines fit the width.
    assert!(appearance::widest_line(text, 12.0) > pdfcraft_fonts::helvetica_width(text, 12.0));
    let lines = appearance::wrap(text, 12.0, 40.0);
    assert!(lines.len() >= 2 && lines.iter().all(|l| pdfcraft_fonts::subset::width(face, l, 12.0) <= 40.0 || l.chars().count() == 1), "{lines:?}");
    // A box fitted to the text holds all the lines the appearance draws.
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 70.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
    set_contents(&mut doc, 0, t, text, &meta("")).unwrap();
    let d = &list(&doc, 0)[t];
    let r = rect(d);
    let drawn = appearance::wrap(text, 12.0, r[2] - r[0] - 2.0 * 4.0).len() as f64;
    assert!(r[3] - r[1] >= drawn * 12.0 * 1.2, "{r:?} for {drawn} lines");
    // Latin boxes are sized as before.
    assert_eq!(appearance::widest_line("Hello", 12.0), pdfcraft_fonts::helvetica_width("Hello", 12.0));
    assert_eq!(appearance::wrap("Hello world", 12.0, 40.0), pdfcraft_fonts::wrap("Hello world", 12.0, 40.0));
}

/// A character no bundled face has (㈜) is `?` in the faces the rest is drawn in, as if `?` had
/// been typed there: same lines, same widths, same glyphs, same font. The comment keeps the text
/// as typed and stays marked with that character until it is gone.
#[test]
fn a_character_no_bundled_face_has_leaves_the_rest_of_the_text_drawn() {
    if !korean_and_japanese_faces() {
        return;
    }
    let dict = |key: &[u8], text: &str, width: f64| {
        let mut d = Dict::new();
        d.set(b"Rect".to_vec(), Object::Array([10.0, 10.0, 10.0 + width, 110.0].iter().map(|v| Object::Real(*v)).collect()));
        d.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
        d.set(b"Subtype".to_vec(), Object::name(if key == b"Contents" { "FreeText" } else { "Stamp" }));
        d.set(b"PCStamp".to_vec(), Object::Bool(true));
        d.set(b"Name".to_vec(), Object::name(StampKind::DynApproved.name()));
        d.set(key.to_vec(), PdfString::text(text));
        d
    };
    for (typed, shown) in [("한글 ㈜ ABC", "한글 ? ABC"), ("㈜㈜㈜ 온도 25℃ ㈜ 배관", "??? 온도 25℃ ? 배관")] {
        for (key, width) in [(&b"Contents"[..], 300.0), (b"Contents", 50.0), (b"PCByLine", 300.0), (b"PCByLine", 60.0)] {
            let d = dict(key, typed, width);
            let drawn = appearance::build(&d).unwrap();
            assert_eq!(drawn, appearance::build(&dict(key, shown, width)).unwrap(), "{typed} at {width}");
            assert_eq!(appearance::drawn_as_question_mark(&d, &drawn), Some('㈜'));
            assert_eq!(appearance::undrawable_text(&d).map(|(_, c)| c), Some('㈜'));
            // Past the font budget all of it is `?`, marked with the first as before.
            let plain = appearance::build_with(&d, false).unwrap();
            assert_eq!(appearance::drawn_as_question_mark(&d, &plain), typed.chars().find(|c| !c.is_ascii()));
        }
        assert_eq!(appearance::widest_line(typed, 12.0), appearance::widest_line(shown, 12.0));
        let as_shown: Vec<String> = appearance::wrap(typed, 12.0, 40.0).iter().map(|l| l.replace('㈜', "?")).collect();
        assert_eq!(as_shown, appearance::wrap(shown, 12.0, 40.0));
    }

    let (content, _, doc, t) = text_box_ap("한글 ㈜ ABC");
    let mut doc = doc;
    let d = list(&doc, 0)[t].clone();
    assert_eq!(text(&d, b"Contents"), "한글 ㈜ ABC", "the text as typed, after a save");
    assert_eq!(pdfcraft_fonts::undrawn_mark(&d), Some('㈜'), "marked, after a save");
    // A restyle of the reopened file draws the same text and keeps the mark.
    let line = |c: &str| c.lines().find(|l| l.ends_with("Tj")).unwrap().to_string();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    let d = list(&doc, 0)[t].clone();
    assert_eq!(line(&ap_content(&doc, &d)), line(&content));
    assert_eq!(pdfcraft_fonts::undrawn_mark(&d), Some('㈜'));
    // Without ㈜ the mark goes.
    set_contents(&mut doc, 0, t, "한글 ABC", &meta("")).unwrap();
    assert_eq!(pdfcraft_fonts::undrawn_mark(&list(&doc, 0)[t]), None);

    // Another program's appearance of such text is still kept: a restyle is refused.
    set_contents(&mut doc, 0, t, "한글 ㈜", &meta("")).unwrap();
    let r = annots(&doc, page_ref(&doc, 0).unwrap())[t].as_ref().unwrap();
    doc.update_dict(r, |d| pdfcraft_fonts::set_undrawn_mark(d, None)).unwrap();
    let err = set_style(&mut doc, 0, t, Some([0.0, 1.0, 0.0]), None, None, None, &meta("")).unwrap_err();
    assert!(matches!(&err, AnnotError::Undrawable(m) if m.contains("\"㈜\" (U+321C)")), "{err:?}");
}

/// An invisible character no bundled face has (a zero-width space pasted from the web) is not
/// drawn, not measured and not reported; the comment keeps it. Without Korean the text is drawn in
/// the standard font as before, with `?`.
#[test]
fn invisible_characters_among_korean_are_left_out_of_the_drawing() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let dict = |text: &str, width: f64| {
        let mut d = Dict::new();
        d.set(b"Rect".to_vec(), Object::Array([10.0, 10.0, 10.0 + width, 110.0].iter().map(|v| Object::Real(*v)).collect()));
        d.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
        d.set(b"Subtype".to_vec(), Object::name("FreeText"));
        d.set(b"Contents".to_vec(), PdfString::text(text));
        d
    };
    let typed = "한글\u{200B} \u{FEFF}메모\u{200D} ABC\u{FE0F} 배관\u{E0100}";
    let shown = "한글 메모 ABC 배관";
    for width in [300.0, 60.0, 30.0] {
        let d = dict(typed, width);
        let drawn = appearance::build(&d).unwrap();
        assert_eq!(drawn, appearance::build(&dict(shown, width)).unwrap(), "at {width}");
        assert_eq!(appearance::drawn_as_question_mark(&d, &drawn), None);
        assert_eq!(appearance::undrawable_text(&d), None);
    }
    assert_eq!(appearance::widest_line(typed, 12.0), appearance::widest_line(shown, 12.0));

    let (_, _, doc, t) = text_box_ap(typed);
    let d = list(&doc, 0)[t].clone();
    assert_eq!(text(&d, b"Contents"), typed, "the text as typed, after a save");
    assert_eq!(pdfcraft_fonts::undrawn_mark(&d), None);

    for (typed, first) in [("ABC\u{200B}", '\u{200B}'), ("caf\u{E9} \u{E0100}", '\u{E0100}'), ("\u{2060}\u{200E}", '\u{2060}')] {
        let latin = dict(typed, 300.0);
        let drawn = appearance::build(&latin).unwrap();
        assert_eq!(drawn, appearance::build_with(&latin, false).unwrap());
        assert_eq!(appearance::drawn_as_question_mark(&latin, &drawn), Some(first));
    }
}

#[test]
fn a_question_mark_drawn_for_text_the_font_could_have_drawn_is_still_marked() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let mut d = Dict::new();
    d.set(b"Subtype".to_vec(), Object::name("FreeText"));
    d.set(b"Rect".to_vec(), Object::Array([0.0, 0.0, 100.0, 30.0].iter().map(|v| Object::Real(*v)).collect()));
    d.set(b"DA".to_vec(), PdfString::literal(b"0 g /Helv 12 Tf".to_vec()));
    d.set(b"Contents".to_vec(), PdfString::text("한글"));
    assert_eq!(appearance::undrawable_text(&d), None);
    let unicode = appearance::build(&d).unwrap();
    assert_eq!(appearance::drawn_as_question_mark(&d, &unicode), None);
    let plain = appearance::build_with(&d, false).unwrap();
    assert_eq!(appearance::drawn_as_question_mark(&d, &plain), Some('한'));
}

#[test]
fn display_copies_share_subset_fonts_and_stop_at_the_limit() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let mut doc = fixture();
    let same: Vec<ObjRef> = (0..5).map(|i| bare_free_text(&mut doc, "한글 한글", 100.0 + 40.0 * i as f64)).collect();
    let shown = with_missing_appearances(&doc).expect("a display copy");
    let fonts: Vec<Object> = same.iter().map(|r| helv(&shown, *r)).collect();
    assert!(matches!(fonts[0], Object::Ref(_)));
    assert!(fonts.iter().all(|f| *f == fonts[0]), "one font object for the same glyphs");
    let font = shown.resolve(&fonts[0]).as_dict().cloned().unwrap();
    let base = font.name(b"BaseFont").unwrap();
    assert!(base[..6].iter().all(u8::is_ascii_uppercase) && base[6] == b'+', "{}", String::from_utf8_lossy(base));

    // More distinct glyph sets than the pool allows: the rest are drawn with `?` and marked.
    let mut doc = fixture();
    let many: Vec<ObjRef> = (0..140u32).map(|i| bare_free_text(&mut doc, &format!("가{}", char::from_u32(0xAC00 + 1 + i).unwrap()), 100.0)).collect();
    let shown = with_missing_appearances(&doc).expect("a display copy");
    let marked = many.iter().filter(|r| shown.get(**r).as_dict().and_then(pdfcraft_fonts::undrawn_mark).is_some()).count();
    assert_eq!(marked, 140 - FontPool::MAX_FONTS);
    let mut cache = AppearanceCache::default();
    let _ = with_missing_appearances_cached(&doc, &mut cache);
    assert!(cache.bytes > 140 * 1000, "embedded font streams count against the cache budget: {}", cache.bytes);
}

/// What the text of a one-line annotation drawn in the bundled faces reads as: each code shown,
/// through the ToUnicode map of the font it is shown in.
fn drawn_text(doc: &Document, r: ObjRef) -> String {
    let content = ap_content(doc, doc.get(r).as_dict().unwrap());
    let tokens: Vec<&str> = content.split_whitespace().collect();
    let (mut map, mut out) = (std::collections::HashMap::new(), String::new());
    for (i, t) in tokens.iter().enumerate() {
        if *t == "Tf" {
            let font = ap_font(doc, r, tokens[i - 2].trim_start_matches('/').as_bytes());
            let Object::Stream(tu) = &*doc.resolve(doc.resolve(&font).as_dict().unwrap().get(b"ToUnicode").unwrap()) else { panic!() };
            let tu = String::from_utf8(tu.decoded().unwrap()).unwrap();
            map = tu
                .lines()
                .filter_map(|l| l.strip_prefix('<')?.strip_suffix('>')?.split_once("> <"))
                .map(|(code, c)| (code.to_string(), char::from_u32(u32::from_str_radix(c, 16).unwrap()).unwrap()))
                .collect();
        } else if *t == "Tj" {
            let codes = tokens[i - 1].trim_matches(['<', '>']);
            out.extend(codes.as_bytes().chunks(4).map(|c| map[std::str::from_utf8(c).unwrap()]));
        }
    }
    out
}

/// A subset font numbers its glyphs in the order of the text it was cut for, so a font of the
/// same characters in another order is another font: a reopened comment retyped with its own
/// characters in another order shows the new text, not the old font's.
#[test]
fn the_same_characters_in_another_order_are_drawn_as_typed_after_reopening() {
    if !korean_and_japanese_faces() {
        return;
    }
    for (first, then) in [("가나 다", "다 나가"), ("온도 25℃ 배관㎜", "㎜ 배관 ℃52 도온")] {
        let mut doc = fixture();
        let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
        set_contents(&mut doc, 0, t, first, &meta("")).unwrap();
        let r = annots(&doc, page_ref(&doc, 0).unwrap())[t].as_ref().unwrap();
        assert_eq!(drawn_text(&doc, r), first);
        let bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
        // Another run of the program: no subset cut before (the cache is per thread).
        std::thread::spawn(move || {
            let mut doc = Document::open(Arc::new(bytes)).unwrap();
            set_contents(&mut doc, 0, t, then, &meta("")).unwrap();
            assert_eq!(text(&list(&doc, 0)[t], b"Contents"), then);
            assert_eq!(drawn_text(&doc, r), then);
            // The new font is reused in turn.
            let (font, objects) = (helv(&doc, r), doc.object_numbers().len());
            set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
            assert_eq!((helv(&doc, r), drawn_text(&doc, r).as_str()), (font, then));
            assert!(doc.object_numbers().len() <= objects + 1, "only the new appearance stream is added");
        })
        .join()
        .unwrap();
    }
}

/// A font whose ToUnicode map is gone or can't be read is not reused: nothing says what its codes are.
#[test]
fn a_font_without_a_readable_map_is_not_reused() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    for map in [None, Some(Object::Int(1))] {
        let mut doc = fixture();
        let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
        set_contents(&mut doc, 0, t, "가나", &meta("")).unwrap();
        let r = annots(&doc, page_ref(&doc, 0).unwrap())[t].as_ref().unwrap();
        let old = helv(&doc, r);
        doc.update_dict(old.as_ref().unwrap(), |f| match map {
            Some(m) => f.set(b"ToUnicode".to_vec(), m),
            None => drop(f.remove(b"ToUnicode")),
        })
        .unwrap();
        set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
        assert_ne!(helv(&doc, r), old);
        assert_eq!(drawn_text(&doc, r), "가나");
    }
}

/// Another program's font may have a map of any size: one past the limit is not decoded in full.
#[test]
fn a_map_too_big_to_be_ours_is_not_read() {
    use pdfcraft_fonts::subset::MAX_TO_UNICODE;
    let doc = fixture();
    for (size, read) in [(MAX_TO_UNICODE, true), (MAX_TO_UNICODE + 1, false)] {
        let data = vec![b' '; size];
        for map in [Stream::flate(Dict::new(), &data), Stream { dict: Dict::new(), raw: data.clone().into() }] {
            let mut font = Dict::new();
            font.set(b"Subtype".to_vec(), Object::name("Type0"));
            font.set(b"BaseFont".to_vec(), Object::name("ABCDEF+NanumGothic"));
            font.set(b"ToUnicode".to_vec(), Object::Stream(map));
            assert_eq!(font_key(&doc, &font).is_some(), read, "{size}");
        }
    }
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    // A comment in such a font gets a new one when it is redrawn.
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
    set_contents(&mut doc, 0, t, "가나", &meta("")).unwrap();
    let r = annots(&doc, page_ref(&doc, 0).unwrap())[t].as_ref().unwrap();
    let old = helv(&doc, r);
    let big = doc.add(Object::Stream(Stream::flate(Dict::new(), &vec![b' '; MAX_TO_UNICODE + 1])));
    doc.update_dict(old.as_ref().unwrap(), |f| f.set(b"ToUnicode".to_vec(), Object::Ref(big))).unwrap();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    assert_ne!(helv(&doc, r), old);
    assert_eq!(drawn_text(&doc, r), "가나");
}

/// In one display copy: past the cache of cut subsets, one set of characters comes in two
/// orders. Each has its font, and both are shared from then on.
#[test]
fn a_display_copy_shares_a_font_for_each_order_of_the_same_characters() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let mut doc = fixture();
    // More sets than the subset cache holds between the two orders.
    let others = |from: u32| (0..40).map(move |i| format!("하{}", char::from_u32(0xAC10 + from + i).unwrap()));
    let texts: Vec<String> =
        ["가나".to_string()].into_iter().chain(others(0)).chain(["나가".into()]).chain(others(0)).chain(["가나".into(), "나가".into()]).collect();
    let all: Vec<ObjRef> = texts.iter().map(|t| bare_free_text(&mut doc, t, 100.0)).collect();
    let mut cache = AppearanceCache::default();
    for pass in 0..2 {
        let shown = with_missing_appearances_cached(&doc, &mut cache).expect("a display copy");
        for (r, t) in all.iter().zip(&texts) {
            assert_eq!(&drawn_text(&shown, *r), t, "pass {pass}");
        }
        let type0 = |o: &Object| o.as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Type0"));
        let stored = shown.object_numbers().into_iter().filter(|n| type0(&shown.get(ObjRef { num: *n, generation: 0 }))).count();
        assert_eq!(stored, 42, "40 sets once each, and one in its two orders");
    }
}

/// A text box in two faces is stored with both fonts or with neither: one that no longer fits
/// falls back to `?` (marked) and leaves the room to the boxes after it.
#[test]
fn a_text_box_that_needs_two_fonts_takes_both_or_no_room() {
    if !korean_and_japanese_faces() {
        return;
    }
    let faces = pdfcraft_fonts::subset::faces();
    let in_script = |c: char, script: &str| faces.iter().any(|f| f.covers(script) && pdfcraft_fonts::embedding::covers(f.bytes, &c.to_string()));
    let mut kanji = ('\u{4E00}'..='\u{9FFF}').filter(|c| in_script(*c, "Jpan") && !in_script(*c, "Kore"));
    let mut hangul = '\u{AC01}'..='\u{D7A3}';
    let mut doc = fixture();
    let mut add = |text: String| bare_free_text(&mut doc, &text, 100.0);
    let first = add(format!("가{}", hangul.next().unwrap()));
    // One font so far; these take two each and leave room for exactly one.
    let mixed: Vec<ObjRef> =
        (0..FontPool::MAX_FONTS / 2 - 1).map(|_| add(format!("가{}{} ㈜", hangul.next().unwrap(), kanji.next().unwrap()))).collect();
    let refused = add(format!("나{}{} ㈜", hangul.next().unwrap(), kanji.next().unwrap()));
    let last = add(format!("다{}", hangul.next().unwrap()));
    let over = add(format!("라{}", hangul.next().unwrap()));
    let shown = with_missing_appearances(&doc).expect("a display copy");
    let mark = |r: ObjRef| shown.get(r).as_dict().and_then(pdfcraft_fonts::undrawn_mark);
    let embedded = |r: ObjRef| matches!(helv(&shown, r), Object::Ref(_));
    assert!(embedded(first) && mark(first).is_none());
    assert!(mixed.iter().all(|r| embedded(*r) && mark(*r) == Some('㈜')), "only the character no face has is `?`");
    assert!(!embedded(refused) && mark(refused) == Some('나'), "past the limit all of it is `?`, marked with the first");
    assert!(embedded(last) && mark(last).is_none(), "the refused box took no room");
    assert!(!embedded(over) && mark(over) == Some('라'));
    let type0 = |o: &Object| o.as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Type0"));
    let stored = shown.object_numbers().into_iter().filter(|n| type0(&shown.get(ObjRef { num: *n, generation: 0 }))).count();
    assert_eq!(stored, FontPool::MAX_FONTS, "no font is stored without being used");
}

#[test]
fn editing_a_korean_comment_reuses_its_font_when_the_glyphs_stay() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let mut doc = fixture();
    let t = add_annotation(&mut doc, &new(0, Shape::TextBox { rect: [20.0, 600.0, 220.0, 700.0], font_size: 12.0 }), &meta("k")).unwrap();
    set_contents(&mut doc, 0, t, "한글", &meta("")).unwrap();
    let page = page_refs(&doc).unwrap()[0];
    let r = annots(&doc, page)[t].as_ref().unwrap();
    let before = helv(&doc, r);
    let objects = doc.object_numbers().len();
    set_style(&mut doc, 0, t, Some([1.0, 0.0, 0.0]), None, None, None, &meta("")).unwrap();
    assert_eq!(helv(&doc, r), before, "a restyle keeps the embedded font object");
    assert!(doc.object_numbers().len() <= objects + 1, "only the new appearance stream is added");
}

#[test]
fn a_sign_box_with_a_signer_keeps_it_in_ppm_signer() {
    let mut doc = fixture();
    let i = add_sign_box(&mut doc, 0, [20.0, 600.0, 200.0, 660.0], "reviewer", Some("u-kim"), "x", "Ada", &meta("sb")).unwrap();
    let doc = reopen(&doc);
    let d = list(&doc, 0)[i].clone();
    assert_eq!((text(&d, b"PpmSignRole"), text(&d, b"PpmSigner")), ("reviewer".into(), "u-kim".into()));
}

#[test]
fn a_sign_box_takes_no_reply_status_or_mark_and_a_plain_text_box_does() {
    let mut doc = fixture();
    let b = add_sign_box(&mut doc, 0, [20.0, 600.0, 200.0, 660.0], "reviewer", None, "sign", "Ada", &meta("sb")).unwrap();
    assert!(is_sign_box(&list(&doc, 0)[b]));
    let before = list(&doc, 0).len();
    assert!(add_reply(&mut doc, 0, b, "hi", "Bob", &meta("r1")).is_err());
    assert!(set_review_state(&mut doc, 0, b, ReviewState::Accepted, "Bob", &meta("r2")).is_err());
    assert!(set_marked(&mut doc, 0, b, true, "Bob", &meta("r3")).is_err());
    assert_eq!(list(&doc, 0).len(), before, "nothing was added");
    // An ordinary text box is not a sign box.
    let t = add_annotation(
        &mut doc,
        &NewAnnotation {
            page: 0,
            shape: Shape::TextBox { rect: [20.0, 500.0, 200.0, 540.0], font_size: 12.0 },
            style: Style { color: [0.0; 3], opacity: 1.0, width: 1.0, fill: None },
            contents: "note".into(),
            author: "Ada".into(),
        },
        &meta("tb"),
    )
    .unwrap();
    assert!(!is_sign_box(&list(&doc, 0)[t]));
    add_reply(&mut doc, 0, t, "hi", "Bob", &meta("r4")).unwrap();
}

#[test]
fn deleting_only_the_annotation_leaves_its_replies_in_the_file() {
    let mut doc = fixture();
    let n = list(&doc, 0).len();
    let r = add_reply(&mut doc, 0, 0, "keep me", "Bob", &meta("r1")).unwrap();
    assert_eq!(r, n);
    delete_annotation_only(&mut doc, 0, 0).unwrap();
    let after = list(&doc, 0);
    assert_eq!(after.len(), n, "only the parent went");
    assert!(after.iter().any(|d| d.get(b"IRT").is_some()), "the reply stays, as it was");
    assert!(delete_annotation_only(&mut doc, 0, 99).is_err());
}

/// Add a Fill & Sign mark (a plain stamp) and rewrite its dictionary into another kind of stamp.
fn stamp_like(doc: &mut Document, page: usize, edit: impl FnOnce(&mut Dict)) -> usize {
    let shape = Shape::Mark { rect: [20.0, 500.0, 60.0, 530.0], mark: FillMark::Dot };
    let style = Style::default_for(&shape);
    let i = add_annotation(doc, &NewAnnotation { page, shape, style, contents: String::new(), author: "Ada".into() }, &meta("st")).unwrap();
    let (_, r) = annot_ref(doc, page, i).unwrap();
    doc.update_dict(r, |d| {
        d.remove(b"PCFillSign");
        edit(d)
    })
    .unwrap();
    i
}

#[test]
fn every_kind_of_signature_takes_no_reply_status_or_mark_and_other_comments_do() {
    let mut doc = fixture();
    let add = |doc: &mut Document, shape: Shape| {
        let style = Style::default_for(&shape);
        add_annotation(doc, &NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Ada".into() }, &meta("x")).unwrap()
    };
    // Signatures: a drawn one, a typed one, a sealed host stamp, an unsealed host stamp, a picture one.
    let drawn = add(&mut doc, Shape::Signature { strokes: vec![vec![[10.0, 10.0], [30.0, 20.0], [50.0, 10.0]]] });
    let typed = add(&mut doc, Shape::TypedSignature { rect: [20.0, 400.0, 120.0, 430.0], contours: vec![vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]] });
    let sealed = stamp_like(&mut doc, 0, |_| {});
    set_extra(&mut doc, 0, sealed, "PpmStamp", r#"{"date":"2026-11-10","signBoxId":"b1"}"#).unwrap();
    seal(&mut doc, 0, sealed).unwrap();
    let host = stamp_like(&mut doc, 0, |_| {});
    set_extra(&mut doc, 0, host, "PpmStamp", r#"{"date":"2026-11-10"}"#).unwrap();
    let picture = stamp_like(&mut doc, 0, |d| {
        d.set(b"Name".to_vec(), Object::name("PCCustomSignature"));
        d.set(b"PCPictureImage".to_vec(), Object::Bool(true));
    });
    let initials = stamp_like(&mut doc, 0, |d| {
        d.set(b"Name".to_vec(), Object::name("PCCustomInitials"));
        d.set(b"PCPictureImage".to_vec(), Object::Bool(true));
    });
    // Not signatures: typed text, marks, a picture initials stamp without its picture flag, a plain ink, a template stamp, a stamp with no meta.
    let text_box = add(&mut doc, Shape::Typewriter { rect: [100.0, 700.0, 200.0, 716.0], font_size: 11.0 });
    let mark = add(&mut doc, Shape::Mark { rect: [100.0, 600.0, 114.0, 614.0], mark: FillMark::Check });
    let initials_no_image = stamp_like(&mut doc, 0, |d| d.set(b"Name".to_vec(), Object::name("PCCustomInitials")));
    let ink = add(&mut doc, Shape::Ink { strokes: vec![vec![[10.0, 10.0], [30.0, 20.0]]] });
    let template = stamp_like(&mut doc, 0, |_| {});
    set_extra(&mut doc, 0, template, "PpmStamp", r#"{"date":"2026-11-10","templateId":"t1"}"#).unwrap();
    let plain = stamp_like(&mut doc, 0, |_| {});
    let is = |doc: &Document, i: usize| is_signature(doc, &list(doc, 0)[i]);
    for (name, i) in [("drawn", drawn), ("typed", typed), ("sealed", sealed), ("host", host), ("picture", picture), ("initials", initials)] {
        assert!(is(&doc, i), "{name} is a signature");
        let before = list(&doc, 0).len();
        assert!(add_reply(&mut doc, 0, i, "hi", "Bob", &meta("r1")).is_err(), "{name}: reply");
        assert!(set_review_state(&mut doc, 0, i, ReviewState::Accepted, "Bob", &meta("r2")).is_err(), "{name}: status");
        assert!(set_marked(&mut doc, 0, i, true, "Bob", &meta("r3")).is_err(), "{name}: mark");
        assert_eq!(list(&doc, 0).len(), before, "{name}: nothing was added");
    }
    for (name, i) in [("text", text_box), ("mark", mark), ("initials without picture", initials_no_image), ("ink", ink), ("template", template), ("plain", plain)] {
        assert!(!is(&doc, i), "{name} is not a signature");
        add_reply(&mut doc, 0, i, "hi", "Bob", &meta(&format!("r{i}"))).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn a_thread_under_a_signature_takes_no_reply_status_or_mark_and_a_cycle_ends() {
    let mut doc = fixture();
    // A plain stamp with an older reply, made into a host signature afterwards (a file from before).
    let st = stamp_like(&mut doc, 0, |_| {});
    let r1 = add_reply(&mut doc, 0, st, "old", "Bob", &meta("r1")).unwrap();
    assert!(!takes_no_reply(&doc, 0, st) && !takes_no_reply(&doc, 0, r1));
    set_extra(&mut doc, 0, st, "PpmStamp", r#"{"date":"2026-11-10"}"#).unwrap();
    assert!(takes_no_reply(&doc, 0, st));
    assert!(takes_no_reply(&doc, 0, r1), "the reply sits under a signature");
    assert!(add_reply(&mut doc, 0, r1, "hi", "Bob", &meta("r2")).is_err());
    assert!(set_review_state(&mut doc, 0, r1, ReviewState::Accepted, "Bob", &meta("r3")).is_err());
    assert!(set_marked(&mut doc, 0, r1, true, "Bob", &meta("r4")).is_err());
    // A comment away from any signature still takes replies, and a loop in /IRT ends the walk.
    let plain = stamp_like(&mut doc, 0, |_| {});
    let c1 = add_reply(&mut doc, 0, plain, "a", "Bob", &meta("c1")).unwrap();
    let (_, c1_ref) = annot_ref(&mut doc, 0, c1).unwrap();
    doc.update_dict(c1_ref, |d| d.set(b"IRT".to_vec(), Object::Ref(c1_ref))).unwrap();
    assert!(!takes_no_reply(&doc, 0, c1));
    add_reply(&mut doc, 0, c1, "b", "Bob", &meta("c2")).unwrap();
}

/// Held pages answer for a file whose `/Count` is wrong (a common damage) without the debug check
/// taking them for another document's: it checks them against a walk of the page tree.
#[test]
fn held_pages_answer_for_a_file_with_a_wrong_page_count() {
    let doc = document_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 5 /MediaBox [0 0 612 792] >>",
        b"<< /Type /Page /Parent 2 0 R >>",
        b"<< /Type /Page /Parent 2 0 R >>",
    ]);
    let refs = page_refs(&doc).unwrap();
    assert_eq!(refs.len(), 2);
    let held = with_page_refs(refs.clone(), || (page_refs(&doc).unwrap(), page_ref(&doc, 1).unwrap()));
    assert_eq!(held, (refs.clone(), refs[1]));
}

/// Another document's pages held by mistake stop a debug build at the first lookup.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "held pages belong to another document")]
fn held_pages_of_another_document_stop_a_debug_build() {
    // Same page count as `fixture`, other page objects (5 and 6, not 3 and 4).
    let other = document_of(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [5 0 R 6 0 R] /Count 2 /MediaBox [0 0 612 792] >>",
        b"null",
        b"null",
        b"<< /Type /Page /Parent 2 0 R >>",
        b"<< /Type /Page /Parent 2 0 R >>",
    ]);
    let doc = fixture();
    let held = page_refs(&other).unwrap();
    with_page_refs(held, || page_ref(&doc, 0).ok());
}
