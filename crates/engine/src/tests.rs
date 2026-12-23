use std::sync::Arc;

use super::*;

/// A minimal `n`-page document; page `i` shows "Page i+1".
pub(crate) fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")).into_bytes());
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i).into_bytes());
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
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
    out
}

fn session_with(n: usize) -> (Session, DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(n)), None).expect("opens");
    (s, id)
}

#[test]
fn prepared_open_does_not_mutate_the_session_until_commit() {
    fn assert_send<T: Send>() {}
    assert_send::<crate::PreparedDocument>();

    let mut session = Session::new();
    let prepared = session.prepare_open("prepared.pdf", None, Arc::new(fixture(3)), None).expect("prepares");
    assert!(session.get(DocId(1)).is_none());

    let id = session.commit_open(prepared);
    assert_eq!(id, DocId(1));
    assert_eq!(session.get(id).expect("committed document").info.pages.len(), 3);
}

#[test]
fn custom_image_stamp_keeps_displayed_orientation_on_rotated_pages() {
    let colours = [[240, 20, 20, 255], [20, 180, 20, 255], [20, 20, 240, 255], [230, 180, 20, 255]];
    let image = image::RgbaImage::from_fn(80, 40, |x, y| image::Rgba(colours[usize::from(y >= 20) * 2 + usize::from(x >= 40)]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let bytes = Arc::new(png.into_inner());
    for degrees in [0, 90, 180, 270] {
        let (mut session, id) = session_with(1);
        session.apply(id, Edit::RotatePages { pages: vec![0], degrees }).unwrap();
        let at = session.get(id).unwrap().info.pages[0].view_to_user(100.0, 100.0).map(f64::from);
        session
            .apply(
                id,
                Edit::AddCustomStamp {
                    page: 0,
                    rect: [at[0], at[1], at[0], at[1]],
                    name: "Original quadrants".into(),
                    file: MarkFile { name: "quadrants.png".into(), bytes: bytes.clone(), page: 0 },
                    author: "Test".into(),
                    extra: None,
                },
            )
            .unwrap();
        let check = |session: &Session, points: [(u32, u32); 4]| {
            let doc = session.get(id).unwrap();
            let mut renderer = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
            let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
            assert!(rendered.error.is_none(), "{:?}", rendered.error);
            for ((x, y), colour) in points.into_iter().zip(colours) {
                let offset = ((y * rendered.width + x) * 4) as usize;
                assert_eq!(&rendered.rgba[offset..offset + 4], &colour, "page rotation {degrees}; displayed point ({x}, {y})");
            }
        };
        let points = [(80, 90), (120, 90), (80, 110), (120, 110)];
        check(&session, points);
        let info = session.get(id).unwrap().info.pages[0].clone();
        let rect = session.get(id).unwrap().info.annotations[0].rect;
        let a = info.user_to_view(rect[0], rect[1]);
        let b = info.user_to_view(rect[2], rect[3]);
        let bounds = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
        for (actual, expected) in bounds.into_iter().zip([60.0, 80.0, 140.0, 120.0]) {
            assert!((actual - expected).abs() < 0.0001, "displayed bounds {bounds:?}");
        }
        session.apply(id, Edit::StyleAnnotation { page: 0, index: 0, color: None, opacity: Some(1.0), width: None, endings: None }).unwrap();
        check(&session, points);
        let resized = info.view_rect_to_user([40.0, 70.0, 160.0, 130.0]).map(f64::from);
        session.apply(id, Edit::ResizeAnnotation { page: 0, index: 0, rect: resized }).unwrap();
        let resized_points = [(70, 85), (130, 85), (70, 115), (130, 115)];
        check(&session, resized_points);
        session.undo(id).unwrap();
        check(&session, points);
        session.redo(id).unwrap();
        check(&session, resized_points);
        let from = info.view_to_user(100.0, 100.0);
        let to = info.view_to_user(110.0, 115.0);
        session.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: f64::from(to[0] - from[0]), dy: f64::from(to[1] - from[1]) }).unwrap();
        check(&session, [(80, 100), (140, 100), (80, 130), (140, 130)]);
        session.undo(id).unwrap();
        check(&session, resized_points);
        session.redo(id).unwrap();
        check(&session, [(80, 100), (140, 100), (80, 130), (140, 130)]);
    }
}

/// A blank page turned `degrees`, with one annotation placed from displayed coordinates.
fn rotated_blank(degrees: i64) -> (Session, DocId) {
    let mut session = Session::new().with_clock(|| 1_700_000_000);
    let blank = session.create_blank(200.0, 300.0, 1).unwrap();
    let id = session.open_new("drawing.pdf", blank).unwrap();
    session.apply(id, Edit::RotatePages { pages: vec![0], degrees }).unwrap();
    (session, id)
}

/// The user-space box of a `w` by `h` point rectangle centred at a displayed point.
fn displayed_rect(info: &pdfcraft_render::PageInfo, vx: f64, vy: f64, w: f64, h: f64) -> [f64; 4] {
    let corners = [(vx - w / 2.0, vy - h / 2.0), (vx + w / 2.0, vy + h / 2.0)];
    let mapped: Vec<[f32; 2]> = corners.iter().map(|(x, y)| info.view_to_user(*x as f32, *y as f32)).collect();
    [
        f64::from(mapped[0][0].min(mapped[1][0])),
        f64::from(mapped[0][1].min(mapped[1][1])),
        f64::from(mapped[0][0].max(mapped[1][0])),
        f64::from(mapped[0][1].max(mapped[1][1])),
    ]
}

fn render_page(session: &Session, id: DocId) -> pdfcraft_render::RenderedPage {
    let doc = session.get(id).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 2.0, ..Default::default() });
    assert!(rendered.error.is_none(), "{:?}", rendered.error);
    rendered
}

fn stamp_pixel(rendered: &pdfcraft_render::RenderedPage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * rendered.width + x) * 4) as usize;
    rendered.rgba[offset..offset + 4].try_into().unwrap()
}

/// #1398: a Sign Here tag points left as displayed, on every page rotation, including after save.
#[test]
fn rubber_stamps_point_left_as_displayed_on_rotated_pages() {
    let (w, h) = StampKind::SignHere.size();
    for degrees in [0, 90, 180, 270] {
        let (mut session, id) = rotated_blank(degrees);
        let info = session.get(id).unwrap().info.pages[0].clone();
        let rect = displayed_rect(&info, 100.0, 40.0, w, h);
        let shape = Shape::Stamp { rect, stamp: StampKind::SignHere, by: None };
        session
            .apply(
                id,
                Edit::AddAnnotation(NewAnnotation {
                    page: 0,
                    style: Style::default_for(&shape),
                    shape,
                    contents: String::new(),
                    author: "Test".into(),
                }),
            )
            .unwrap();
        let check = |session: &Session, id: DocId| {
            let rendered = render_page(session, id);
            let doc = session.get(id).unwrap();
            let info = doc.info.pages[0].clone();
            let stamp = doc.info.annotations[0].rect;
            let a = info.user_to_view(stamp[0], stamp[1]);
            let b = info.user_to_view(stamp[2], stamp[3]);
            let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
            let (right, bottom) = (a[0].max(b[0]), a[1].max(b[1]));
            let scale = 2.0;
            let at = |x: f32, y: f32| stamp_pixel(&rendered, (x * scale) as u32, (y * scale) as u32);
            // The tag's point is the left edge. The flat end fills the right edge.
            let tip = at(left + 4.0, (top + bottom) / 2.0);
            let outside = at(left + 4.0, top + 4.0);
            let end = at(right - 4.0, top + 4.0);
            assert!(tip[0] > 180 && tip[2] < 80, "rotation {degrees}: tip {tip:?} should be the orange point");
            assert!(outside.iter().all(|c| *c > 240), "rotation {degrees}: above the point {outside:?} should be paper");
            assert!(end[0] > 180 && end[2] < 80, "rotation {degrees}: flat end {end:?} should be orange");
        };
        check(&session, id);
        let saved = session.save_bytes(id).unwrap();
        let mut reopened = Session::new().with_clock(|| 1_700_000_000);
        let again = reopened.open("drawing.pdf", None, saved, None).unwrap();
        check(&reopened, again);
    }
}

/// Fill & Sign text and text boxes read across as displayed on turned pages (scanned forms are
/// often stored sideways with `/Rotate`), including after save.
#[test]
fn typed_text_reads_across_as_displayed_on_rotated_pages() {
    for degrees in [0, 90, 180, 270] {
        let (mut session, id) = rotated_blank(degrees);
        let info = session.get(id).unwrap().info.pages[0].clone();
        // Displayed top-left of the text at (40, 60): a wide first line, then one letter below
        // its start.
        let at = info.view_to_user(40.0, 60.0);
        let at = [f64::from(at[0]), f64::from(at[1])];
        let rect = text_box_at(degrees, at, 120.0, 2.0 * 12.0 * 1.2 + 6.0).unwrap();
        let shape = Shape::Typewriter { rect, font_size: 12.0 };
        let style = Style::default_for(&shape);
        session
            .apply(
                id,
                Edit::AddAnnotation(NewAnnotation {
                    page: 0,
                    style,
                    shape,
                    contents: "MMMMMMMM
I"
                    .into(),
                    author: "Test".into(),
                }),
            )
            .unwrap();
        let check = |session: &Session, id: DocId| {
            let rendered = render_page(session, id);
            let dark = |x: u32, y: u32| stamp_pixel(&rendered, x, y)[..3].iter().all(|c| *c < 128);
            let ink: Vec<(u32, u32)> =
                (0..rendered.height).flat_map(|y| (0..rendered.width).map(move |x| (x, y))).filter(|&(x, y)| dark(x, y)).collect();
            assert!(!ink.is_empty(), "rotation {degrees}: no text drawn");
            let (x0, x1) = (ink.iter().map(|p| p.0).min().unwrap(), ink.iter().map(|p| p.0).max().unwrap());
            let (y0, y1) = (ink.iter().map(|p| p.1).min().unwrap(), ink.iter().map(|p| p.1).max().unwrap());
            // Rendered at scale 2: the text starts at the clicked point and runs to the right.
            assert!((x1 - x0) > 2 * (y1 - y0), "rotation {degrees}: ink {x0}..{x1} x {y0}..{y1} should be wide, not tall");
            assert!(x0.abs_diff(80) < 16 && y0.abs_diff(120) < 16, "rotation {degrees}: text starts at ({x0}, {y0}), not near (80, 120)");
            // The lone "I" is on the second line under the start of the first, not upside down
            // (above the end).
            let mid = (y0 + y1) / 2;
            let lower: Vec<u32> = ink.iter().filter(|p| p.1 > mid + 2).map(|p| p.0).collect();
            assert!(!lower.is_empty() && lower.iter().all(|x| *x < x0 + (x1 - x0) / 4), "rotation {degrees}: second line is not under the start");
        };
        check(&session, id);
        let saved = session.save_bytes(id).unwrap();
        let mut reopened = Session::new().with_clock(|| 1_700_000_000);
        let again = reopened.open("drawing.pdf", None, saved, None).unwrap();
        check(&reopened, again);
    }
}

/// A one-page PDF whose left half is red and whose right half is white, as displayed.
fn half_red_page() -> Vec<u8> {
    let content = "1 0 0 rg 0 0 40 40 re f";
    let objs = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 80 40] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /MediaBox [0 0 80 40] >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(obj);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn quadrant_png() -> Arc<Vec<u8>> {
    let colours = [[240, 20, 20, 255], [20, 180, 20, 255], [20, 20, 240, 255], [230, 180, 20, 255]];
    let image = image::RgbaImage::from_fn(80, 40, |x, y| image::Rgba(colours[usize::from(y >= 20) * 2 + usize::from(x >= 40)]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    Arc::new(png.into_inner())
}

fn assert_upright_quadrants(session: &Session, id: DocId, degrees: i64) {
    let doc = session.get(id).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(rendered.error.is_none(), "{:?}", rendered.error);
    let colours = [[240, 20, 20, 255], [20, 180, 20, 255], [20, 20, 240, 255], [230, 180, 20, 255]];
    for ((x, y), colour) in [(80, 90), (120, 90), (80, 110), (120, 110)].into_iter().zip(colours) {
        assert_eq!(stamp_pixel(&rendered, x, y), colour, "rotation {degrees}; displayed point ({x}, {y})");
    }
}

/// #1398: an explicit rectangle keeps the caller's box and turns the picture upright.
#[test]
fn explicit_image_stamps_keep_displayed_orientation_on_rotated_pages() {
    let bytes = quadrant_png();
    for degrees in [0, 90, 180, 270] {
        let (mut session, id) = rotated_blank(degrees);
        let info = session.get(id).unwrap().info.pages[0].clone();
        let rect = displayed_rect(&info, 100.0, 100.0, 80.0, 40.0);
        session
            .apply(
                id,
                Edit::AddCustomStamp {
                    page: 0,
                    rect,
                    name: "Original quadrants".into(),
                    file: MarkFile { name: "quadrants.png".into(), bytes: bytes.clone(), page: 0 },
                    author: "Test".into(),
                    extra: None,
                },
            )
            .unwrap();
        assert_upright_quadrants(&session, id, degrees);
        session.apply(id, Edit::StyleAnnotation { page: 0, index: 0, color: None, opacity: Some(1.0), width: None, endings: None }).unwrap();
        assert_upright_quadrants(&session, id, degrees);
    }
}

/// #1398: a PDF page used as a stamp stays upright, at its natural size and in an explicit box.
#[test]
fn pdf_page_stamps_keep_displayed_orientation_on_rotated_pages() {
    let bytes = Arc::new(half_red_page());
    for (natural, degrees) in [true, false].into_iter().flat_map(|natural| [0, 90, 180, 270].map(|degrees| (natural, degrees))) {
        let (mut session, id) = rotated_blank(degrees);
        let info = session.get(id).unwrap().info.pages[0].clone();
        let at = info.view_to_user(100.0, 100.0).map(f64::from);
        let rect = if natural { [at[0], at[1], at[0], at[1]] } else { displayed_rect(&info, 100.0, 100.0, 80.0, 40.0) };
        session
            .apply(
                id,
                Edit::AddCustomStamp {
                    page: 0,
                    rect,
                    name: "Half red".into(),
                    file: MarkFile { name: "half.pdf".into(), bytes: bytes.clone(), page: 0 },
                    author: "Test".into(),
                    extra: None,
                },
            )
            .unwrap();
        let doc = session.get(id).unwrap();
        let mut renderer = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
        let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
        assert!(rendered.error.is_none(), "{:?}", rendered.error);
        let left = stamp_pixel(&rendered, 80, 100);
        let right = stamp_pixel(&rendered, 120, 100);
        assert!(left[0] > 200 && left[1] < 40, "rotation {degrees}, natural {natural}: left {left:?} should be red");
        assert!(right.iter().all(|c| *c > 240), "rotation {degrees}, natural {natural}: right {right:?} should be paper");
    }
}

fn page_texts(s: &Session, id: DocId) -> Vec<String> {
    let doc = s.get(id).unwrap();
    let config = pdfcraft_render::RenderConfig { password: doc.password.as_deref().map(Arc::from), ..Default::default() };
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), config);
    (0..doc.info.pages.len())
        .map(|p| {
            let r = r.render(RenderRequestFor::text(p));
            r.text.map(|t| t.plain_text().trim().to_string()).unwrap_or_default()
        })
        .collect()
}

/// Shorthand for building text-extraction requests.
struct RenderRequestFor;
impl RenderRequestFor {
    fn text(page: usize) -> pdfcraft_render::RenderRequest {
        pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() }
    }
}

#[test]
fn edits_update_view_data_and_mark_dirty() {
    let (mut s, id) = session_with(3);
    assert!(s.get(id).unwrap().editable());
    assert!(!s.get(id).unwrap().dirty);
    s.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
    let doc = s.get(id).unwrap();
    assert!(doc.dirty);
    assert_eq!(doc.info.pages.len(), 2, "inspection refreshed");
    assert_eq!(doc.can_undo(), Some("Delete page"));
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 3"], "renderer refreshed");
}

#[test]
fn metadata_edit_keeps_the_renderer_without_changing_page_content() {
    let (mut s, id) = session_with(1);
    let request = pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() };
    let render = |session: &Session| {
        let doc = session.get(id).unwrap();
        doc.renderer.set_queue(vec![request]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Some(page) = doc.renderer.try_recv() {
                assert!(page.error.is_none(), "{:?}", page.error);
                return (doc.renderer.stats(), page.rgba);
            }
            assert!(std::time::Instant::now() < deadline, "page render did not finish");
            std::thread::yield_now();
        }
    };

    let (before, before_pixels) = render(&s);
    assert_eq!(before.page_interpretations, 1);
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Report".into() }).unwrap();
    assert_eq!(s.get(id).unwrap().info_value("Title").as_deref(), Some("Report"));
    assert_eq!(s.get(id).unwrap().renderer.stats().page_interpretations, 1, "a metadata edit keeps the renderer and its page interpretation");
    let (after, after_pixels) = render(&s);
    assert_eq!(after.page_interpretations, 2, "the same renderer serves the second request, so its count continues");
    assert_eq!(before_pixels, after_pixels, "document properties do not change page pixels");
}

#[test]
fn metadata_edits_and_history_reuse_the_render_pool() {
    let (mut s, id) = session_with(1);
    let pixels = shown(&s, id, 0).rgba;
    let doc = s.get(id).unwrap();
    let stats = doc.renderer.stats();
    let display = doc.display.clone();
    assert_eq!(stats.page_interpretations, 1);

    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Report".into() }).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.title.as_deref(), Some("Report"));
    assert_eq!(doc.renderer.stats(), stats);
    assert!(Arc::ptr_eq(&doc.display, &display));
    assert_eq!(pixels.as_ref().len(), 200 * 300 * 4);

    s.undo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.title, None);
    assert_eq!(doc.renderer.stats(), stats);
    assert!(Arc::ptr_eq(&doc.display, &display));

    s.redo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.title.as_deref(), Some("Report"));
    assert_eq!(doc.renderer.stats(), stats);
    assert!(Arc::ptr_eq(&doc.display, &display));
}

#[test]
fn field_and_comment_edits_still_rebuild_the_render_pool() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(scripted_form()), None).unwrap();
    let _ = shown(&s, id, 0);
    assert_eq!(s.get(id).unwrap().renderer.stats().page_interpretations, 1);

    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("4".into()) }).unwrap();
    assert_eq!(s.get(id).unwrap().renderer.stats().page_interpretations, 0);
    let _ = shown(&s, id, 0);
    assert_eq!(s.get(id).unwrap().renderer.stats().page_interpretations, 1);

    let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    s.apply(
        id,
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Test".into() }),
    )
    .unwrap();
    assert_eq!(s.get(id).unwrap().renderer.stats().page_interpretations, 0);
}

#[test]
fn undo_and_redo_restore_exact_states() {
    let (mut s, id) = session_with(3);
    let original = s.get(id).unwrap().bytes.clone();
    s.apply(id, Edit::MovePages { pages: vec![2], to: 0 }).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages[0].rotation, 90);
    assert_eq!(s.undo(id).unwrap().as_str(), "Rotate page");
    assert_eq!(s.get(id).unwrap().info.pages[0].rotation, 0);
    assert_eq!(s.undo(id).unwrap().as_str(), "Move page");
    assert_eq!(s.get(id).unwrap().bytes, original, "undoing everything returns the original bytes");
    assert_eq!(s.undo(id), Err(EditError::NothingToUndo));
    assert_eq!(s.redo(id).unwrap().as_str(), "Move page");
    assert_eq!(page_texts(&s, id), ["Page 3", "Page 1", "Page 2"]);
    // A new edit clears the redo stack.
    s.apply(id, Edit::InsertBlankPage { at: 0, width: 612.0, height: 792.0 }).unwrap();
    assert_eq!(s.redo(id), Err(EditError::NothingToRedo));
    assert_eq!(s.get(id).unwrap().info.pages.len(), 4);
}

#[test]
fn failed_edit_changes_nothing() {
    let (mut s, id) = session_with(2);
    let before = s.get(id).unwrap().bytes.clone();
    let err = s.apply(id, Edit::DeletePages { pages: vec![0, 1] }).unwrap_err();
    assert_eq!(err, EditError::Organize(pdfcraft_organize::OrganizeError::WouldRemoveAllPages));
    let doc = s.get(id).unwrap();
    assert!(!doc.dirty);
    assert_eq!(doc.can_undo(), None);
    assert_eq!(doc.bytes, before);
}

#[test]
fn save_is_incremental_stamps_mod_date_and_rebases() {
    let (mut s, id) = session_with(2);
    let original = s.get(id).unwrap().bytes.clone();
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Quarterly report".into() }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    assert_eq!(&saved[..original.len()], &original[..], "incremental save keeps the original bytes");
    let text = String::from_utf8_lossy(&saved[original.len()..]);
    assert!(text.contains("/ModDate (D:20231114221320Z)"), "mod date stamped: {text}");
    s.mark_saved(id, saved.clone(), Some("/tmp/out/report.pdf".into())).unwrap();
    let doc = s.get(id).unwrap();
    assert!(!doc.dirty);
    assert_eq!(doc.name, "report.pdf");
    assert_eq!(doc.info_value("Title").as_deref(), Some("Quarterly report"));
    assert_eq!(doc.info.title.as_deref(), Some("Quarterly report"));
    // Saving again without edits writes the same bytes; a later edit appends just one revision.
    assert_eq!(s.save_bytes(id).unwrap(), saved);
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: -90 }).unwrap();
    let second = s.save_bytes(id).unwrap();
    assert_eq!(&second[..saved.len()], &saved[..]);
    let reopened = pdfcraft_cos::Document::open(second).unwrap();
    assert_eq!(reopened.revisions().len(), 3);
}

/// #1937: a file whose cross-reference data had to be rebuilt saved as its original bytes when
/// nothing was edited, so the damage Document Properties reported as repaired was still in the
/// file. Save writes the rebuilt file in full; reopened, it needs no repair.
#[test]
fn a_repaired_file_is_rewritten_by_save_even_without_edits() {
    let good = fixture(2);
    // Every offset in the table is off by the inserted line: the chain reads but leads nowhere.
    let mut shifted = b"%PDF-1.7\n%shifted\n".to_vec();
    shifted.extend_from_slice(&good[b"%PDF-1.7\n".len()..]);
    // No cross-reference table at all.
    let mut lost = good.clone();
    lost.truncate(good.windows(9).rposition(|w| w == b"startxref").unwrap());
    lost.extend_from_slice(b"startxref\n999999\n%%EOF\n");
    for (name, damaged) in [("shifted", shifted), ("lost", lost)] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("broken.pdf", Some("/tmp/broken.pdf".into()), Arc::new(damaged.clone()), None).unwrap();
        let doc = s.get(id).unwrap();
        assert!(doc.repair_log().iter().any(|l| l.contains("rebuilt cross-reference index")), "{name}: {:?}", doc.repair_log());
        assert_eq!(doc.info.pages.len(), 2, "{name}");
        assert!(!doc.dirty, "{name}: a repair is not an edit");
        let saved = s.save_bytes(id).unwrap();
        assert_ne!(&saved[..], &damaged[..], "{name}: the damaged bytes are not what Save writes");
        let reopened = pdfcraft_cos::Document::open(saved.clone()).unwrap();
        assert!(reopened.repair_log().is_empty(), "{name}: {:?}", reopened.repair_log());
        assert_eq!(reopened.revisions().len(), 1, "{name}");
        s.mark_saved(id, saved.clone(), None).unwrap();
        let doc = s.get(id).unwrap();
        assert!(doc.repair_log().is_empty(), "{name}: {:?}", doc.repair_log());
        assert_eq!(doc.info.pages.len(), 2, "{name}");
        // Sound now: saving again without edits writes the same bytes.
        assert_eq!(s.save_bytes(id).unwrap(), saved, "{name}");
    }
}

/// A damaged file that is signed keeps its bytes on a Save without edits: rewriting it in full
/// to put the repair on disk would invalidate its signatures without a word.
#[test]
fn a_signed_repaired_file_keeps_its_bytes_when_saved_without_edits() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    // After the test certificate's start date (2026-10-02).
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let opts = SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    // A trailing `startxref` that points nowhere: the signed revision's bytes are untouched, but
    // the file's cross-reference data has to be rebuilt.
    let mut damaged = signed.to_vec();
    damaged.extend_from_slice(b"\nstartxref\n999999\n%%EOF\n");
    let mut t = Session::new().with_clock(|| 1_800_000_000);
    let tid = t.open("damaged.pdf", Some("/tmp/damaged.pdf".into()), Arc::new(damaged.clone()), None).unwrap();
    let doc = t.get(tid).unwrap();
    assert!(doc.repair_log().iter().any(|l| l.contains("rebuilt cross-reference index")), "{:?}", doc.repair_log());
    assert!(doc.is_signed());
    assert_eq!(&t.save_bytes(tid).unwrap()[..], &damaged[..], "a signed file is not rewritten without edits");
}

#[test]
fn undo_still_works_after_save() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.undo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert!(!doc.dirty, "undo back to the saved file is clean");
    assert_eq!(doc.info.pages.len(), 1);
    assert_eq!(doc.info.pages[0].rotation, 0);
    s.undo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert!(doc.dirty, "undoing past a save makes the document dirty again");
    assert_eq!(doc.info.pages.len(), 2);
}

#[test]
fn undo_to_the_opened_file_is_not_dirty() {
    let mut session = Session::new().with_clock(|| 1_700_000_000);
    let opened = Arc::new(fixture(2));
    let id = session.open("existing.pdf", None, opened.clone(), None).unwrap();
    assert!(!session.get(id).unwrap().dirty);
    assert!(session.autosave_snapshots().is_empty());

    session.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    assert_eq!(session.get(id).unwrap().info.pages.len(), 1);
    session.undo(id).unwrap();
    let document = session.get(id).unwrap();
    assert!(!document.dirty, "the opened bytes are the saved version");
    assert_eq!(document.bytes, opened);
    assert_eq!(document.info.pages.len(), 2);
    assert!(session.autosave_snapshots().is_empty(), "nothing unsaved to recover");

    session.redo(id).unwrap();
    assert!(session.get(id).unwrap().dirty);
    session.undo(id).unwrap();
    assert!(!session.get(id).unwrap().dirty);
}

#[test]
fn save_after_undo_retains_the_latest_saved_revision() {
    let (mut session, document) = session_with(3);
    session.apply(document, Edit::DeletePages { pages: vec![1] }).unwrap();
    let deleted = session.save_bytes(document).unwrap();
    session.mark_saved(document, deleted, None).unwrap();
    session.apply(document, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let rotated = session.save_bytes(document).unwrap();
    session.mark_saved(document, rotated.clone(), None).unwrap();
    let rotated_revisions = pdfcraft_cos::Document::open(rotated.clone()).unwrap().revisions().len();

    session.undo(document).unwrap();
    session.apply(document, Edit::SetInfo { key: "Title".into(), value: "Report".into() }).unwrap();
    let saved = session.save_bytes(document).unwrap();
    assert!(saved.starts_with(rotated.as_slice()), "the saved rotation stays in the file");
    let reopened = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    assert!(reopened.revisions().len() > rotated_revisions, "the title is a newer revision, not a rewrite of the earlier one");
    assert_eq!(pdfcraft_organize::info(&reopened, "Title").as_deref(), Some("Report"));

    session.mark_saved(document, saved, None).unwrap();
    let doc = session.get(document).unwrap();
    assert_eq!(page_texts(&session, document), ["Page 1", "Page 3"]);
    assert_eq!(doc.info.pages[0].rotation, 0, "the undone rotation is the current page");
    assert_eq!(doc.info_value("Title").as_deref(), Some("Report"));
}

#[test]
fn revert_preserves_the_saved_pages_after_undo() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let saved_bytes = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved_bytes, None).unwrap();
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().dirty);
    assert_eq!(s.get(id).unwrap().info.pages[0].rotation, 0);

    s.revert(id).unwrap();
    let d = s.get(id).unwrap();
    assert!(!d.dirty && d.can_undo().is_none() && d.can_redo().is_none());
    assert_eq!(page_texts(&s, id), ["Page 2"], "the last saved pages, not the file as opened");
    assert_eq!(d.info.pages[0].rotation, 90);
}

#[test]
fn full_save_is_readable_and_smaller_after_deletes() {
    let (mut s, id) = session_with(5);
    s.apply(id, Edit::DeletePages { pages: vec![0, 1, 2] }).unwrap();
    let full = s.save_full_bytes(id).unwrap();
    assert!(full.len() < s.save_bytes(id).unwrap().len());
    let mut s2 = Session::new();
    let id2 = s2.open("full.pdf", None, full, None).unwrap();
    assert_eq!(page_texts(&s2, id2), ["Page 4", "Page 5"]);
}

#[test]
fn layer_choices_survive_edits() {
    // No layers in the fixture: just make sure refresh keeps working with an empty list and
    // that unknown layers are rejected.
    let (mut s, id) = session_with(1);
    assert!(!s.set_layer_visible(id, 0, false));
    s.apply(id, Edit::InsertBlankPage { at: 1, width: 100.0, height: 100.0 }).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages.len(), 2);
}

#[test]
fn set_layer_actions_toggle_in_order_and_keep_radio_groups() {
    use pdfcraft_render::LayerOp::{Off, On, Toggle};
    let layer = |n: u32, visible: bool| Layer { id: (n, 0), name: format!("L{n}"), visible };
    let run = |changes: &[(LayerOp, u32)], preserve_rb: bool| {
        // L1 and L2 are a radio-button group; L3 is on its own.
        let mut layers = vec![layer(1, true), layer(2, false), layer(3, true)];
        let changes: Vec<_> = changes.iter().map(|&(op, n)| (op, (n, 0))).collect();
        let changed = apply_layer_state(&mut layers, &[vec![(1, 0), (2, 0)]], &changes, preserve_rb);
        (changed, layers.iter().map(|l| l.visible).collect::<Vec<_>>())
    };
    // Turning a layer on turns off the rest of its group, unless the action says not to.
    assert_eq!(run(&[(On, 2)], true), (true, vec![false, true, true]));
    assert_eq!(run(&[(On, 2)], false), (true, vec![true, true, true]));
    // A toggle that turns a layer on does the same.
    assert_eq!(run(&[(Toggle, 2)], true), (true, vec![false, true, true]));
    // Turning a layer off leaves its group alone.
    assert_eq!(run(&[(Off, 1)], true), (true, vec![false, false, true]));
    // Each toggle sees the state the changes before it left: twice is no change.
    assert_eq!(run(&[(Toggle, 3), (Toggle, 3)], true), (false, vec![true, false, true]));
    // Later changes win, and groups that aren't layers are skipped.
    assert_eq!(run(&[(On, 1), (On, 2), (Off, 99)], true), (true, vec![false, true, true]));
    // What counts is the end state: on and back off again is no change.
    assert_eq!(run(&[(On, 2), (On, 1), (Off, 99)], true), (false, vec![true, false, true]));
}

#[test]
fn set_layer_actions_change_what_renders() {
    // A red left half on layer Red (on) and a green right half on layer Green (off); the two
    // are a radio-button group.
    let content = "/OC /R BDC 1 0 0 rg 0 0 50 100 re f EMC /OC /G BDC 0 1 0 rg 50 0 50 100 re f EMC";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]] >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /Properties << /R 5 0 R /G 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /OCG /Name (Red) >>".into(),
        "<< /Type /OCG /Name (Green) >>".into(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new();
    let id = s.open("layers.pdf", None, Arc::new(pdf), None).unwrap();
    // The colours at the middle of the left and right halves, as the document draws now.
    let halves = |s: &Session| {
        let doc = s.get(id).unwrap();
        let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
        let p = r.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() });
        let at = |x: usize| {
            let i = (50 * p.width as usize + x) * 4;
            p.rgba[i..i + 3].to_vec()
        };
        (at(25), at(75))
    };
    let (red, green, white) = (vec![255, 0, 0], vec![0, 255, 0], vec![255, 255, 255]);
    assert_eq!(halves(&s), (red.clone(), white.clone()));
    // Showing Green hides Red, its radio-button partner.
    assert!(s.set_layer_state(id, &[(LayerOp::On, (6, 0))], true));
    let visible: Vec<_> = s.get(id).unwrap().info.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
    assert_eq!(visible, [("Red", false), ("Green", true)]);
    assert_eq!(halves(&s), (white.clone(), green));
    // Running it again changes nothing.
    assert!(!s.set_layer_state(id, &[(LayerOp::On, (6, 0))], true));
    // Turning Green off brings nothing back on.
    assert!(s.set_layer_state(id, &[(LayerOp::Off, (6, 0))], true));
    assert_eq!(halves(&s), (white.clone(), white));
    assert!(!s.set_layer_state(DocId(999), &[(LayerOp::On, (5, 0))], true));
}

#[test]
fn edits_to_unknown_documents_are_rejected() {
    let (mut s, _) = session_with(1);
    assert_eq!(s.apply(DocId(999), Edit::DeletePages { pages: vec![0] }), Err(EditError::NoDocument));
    assert_eq!(s.undo(DocId(999)), Err(EditError::NoDocument));
    assert!(s.save_bytes(DocId(999)).is_err());
}

#[test]
fn batch_is_one_undo_step_and_all_or_nothing() {
    let (mut s, id) = session_with(3);
    let batch = Edit::Batch {
        label: "Change properties".into(),
        edits: vec![Edit::SetInfo { key: "Title".into(), value: "T".into() }, Edit::SetInfo { key: "Author".into(), value: "A".into() }],
    };
    s.apply(id, batch).unwrap();
    assert_eq!(s.get(id).unwrap().info_value("Author").as_deref(), Some("A"));
    assert_eq!(s.undo(id).unwrap().as_str(), "Change properties");
    assert_eq!(s.get(id).unwrap().info_value("Title"), None);
    assert_eq!(s.get(id).unwrap().can_undo(), None, "one step");
    // A failing member rolls back the whole batch.
    let bad = Edit::Batch { label: "x".into(), edits: vec![Edit::RotatePages { pages: vec![0], degrees: 90 }, Edit::DeletePages { pages: vec![9] }] };
    assert!(s.apply(id, bad).is_err());
    assert_eq!(s.get(id).unwrap().info.pages[0].rotation, 0);
}

#[test]
fn insert_blank_between_pages_keeps_both_neighbours() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "", "Page 2"]);
}

#[test]
fn combine_extract_split_and_insert_from_file() {
    let (mut s, id) = session_with(3);
    let other = Arc::new(fixture(2));
    // Combine: the first file then the second.
    let combined = s.combine(&[("a.pdf".into(), Arc::new(fixture(3))), ("b.pdf".into(), other.clone())]).unwrap();
    let cid = s.open_new("Combined.pdf", combined).unwrap();
    assert_eq!(page_texts(&s, cid), ["Page 1", "Page 2", "Page 3", "Page 1", "Page 2"]);
    assert!(s.get(cid).unwrap().dirty, "a new document starts unsaved");
    assert_eq!(s.get(cid).unwrap().info.outline.len(), 2, "one bookmark per file");
    // Extract pages 3 and 1 into a new document.
    let ex = s.extract(id, &[2, 0]).unwrap();
    let eid = s.open_new("Extract.pdf", ex).unwrap();
    assert_eq!(page_texts(&s, eid), ["Page 3", "Page 1"]);
    // Split every 2 pages.
    let parts = s.split(id, &pdfcraft_organize::SplitBy::PageCount(2)).unwrap();
    assert_eq!(parts.iter().map(|(a, b, _)| (*a, *b)).collect::<Vec<_>>(), [(1, 2), (3, 3)]);
    // Insert pages from a file, undoably, into the open document.
    s.apply(
        id,
        Edit::InsertPagesFrom {
            name: "b.pdf".into(),
            bytes: other,
            pages: Some(vec![1]),
            at: 1,
            field_conflicts: pdfcraft_organize::FieldConflicts::Rename,
        },
    )
    .unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2", "Page 2", "Page 3"]);
    assert_eq!(s.undo(id).unwrap().as_str(), "Insert pages from b.pdf");
    assert_eq!(page_texts(&s, id).len(), 3);
    // Garbage sources fail cleanly.
    let bad = s.apply(
        id,
        Edit::InsertPagesFrom {
            name: "junk.pdf".into(),
            bytes: Arc::new(b"nope".to_vec()),
            pages: None,
            at: 0,
            field_conflicts: pdfcraft_organize::FieldConflicts::Rename,
        },
    );
    assert!(matches!(bad, Err(EditError::Source(_))));
}

/// A one-page PDF whose form holds one text field named `name` (a widget that is its own field).
fn form_with_field(name: &str) -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(), // 1
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(), // 2
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),                   // 3
        format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /V (x) /Rect [60 60 200 80] /P 3 0 R >>"), // 4
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

/// Inserting pages of a file whose form names a field as the open document's: the incoming
/// Duplicating a page copies the document's own field: the copy keeps its name (Duplicate is
/// not Combine), and nothing about renaming lands in the repair log.
#[test]
fn duplicating_a_page_with_a_field_keeps_the_field_name() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("a.pdf", None, Arc::new(form_with_field("Text1")), None).unwrap();
    s.apply(id, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 2);
    assert!(doc.form.iter().all(|f| f.name == "Text1"), "{:?}", doc.form.iter().map(|f| &f.name).collect::<Vec<_>>());
    assert!(!doc.repair_log().iter().any(|l| l.contains("Text1-1")), "{:?}", doc.repair_log());
}

/// field is renamed to keep the two separate, the repair log says so (warning that scripts
/// were not rewritten), the undo step's label counts the renames, and undo puts the names back.
#[test]
fn insert_from_file_renames_colliding_fields_and_notes_it() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("a.pdf", None, Arc::new(form_with_field("Text1")), None).unwrap();
    s.apply(
        id,
        Edit::InsertPagesFrom {
            name: "b.pdf".into(),
            bytes: Arc::new(form_with_field("Text1")),
            pages: None,
            at: 1,
            field_conflicts: pdfcraft_organize::FieldConflicts::Rename,
        },
    )
    .unwrap();
    let doc = s.get(id).unwrap();
    let names: Vec<&str> = doc.form.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Text1", "Text1-1"]);
    assert!(
        doc.repair_log().iter().any(|l| l.contains("Text1 → Text1-1") && l.contains("were not rewritten")),
        "the note names the rename and the scripts caveat: {:?}",
        doc.repair_log()
    );
    let label = s.undo(id).unwrap();
    assert_eq!(label.as_str(), "Insert pages from b.pdf — 1 field renamed");
    let doc = s.get(id).unwrap();
    let names: Vec<&str> = doc.form.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Text1"], "undo restores the single original field");
}

/// A combine reports the fields it renamed — the tool result tells callers what their scripts
/// must call the field now — and honours a caller's choice to merge instead.
#[test]
fn combine_reports_renamed_fields_and_can_merge() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let sources: Vec<CombineSource> =
        vec![("a.pdf".into(), Arc::new(form_with_field("Text1")), None), ("b.pdf".into(), Arc::new(form_with_field("Text1")), None)];
    let out = s.combine_unlocked_reporting(&sources, &[], pdfcraft_organize::FieldConflicts::Rename).unwrap();
    assert_eq!(out.renamed_fields, [("Text1".to_string(), "Text1-1".to_string())]);
    let cid = s.open_new("Combined.pdf", out.bytes).unwrap();
    let doc = s.get(cid).unwrap();
    let names: Vec<&str> = doc.form.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Text1", "Text1-1"]);
    let merged = s.combine_unlocked_reporting(&sources, &[], pdfcraft_organize::FieldConflicts::Merge).unwrap();
    assert!(merged.renamed_fields.is_empty(), "merge renames nothing");
}

/// The Combine tab's pre-flight over byte sources: what combining them, in order, would rename
/// in each. A file that cannot be opened previews as nothing (its row already shows the problem).
#[test]
fn combine_field_conflicts_previews_over_bytes() {
    let s = Session::new().with_clock(|| 1_700_000_000);
    let sources: Vec<CombineSource> = vec![
        ("a.pdf".into(), Arc::new(form_with_field("Text1")), None),
        ("b.pdf".into(), Arc::new(form_with_field("Text1")), None),
        ("junk.pdf".into(), Arc::new(b"nope".to_vec()), None),
    ];
    let preview = s.combine_field_conflicts(&sources, &[]);
    assert_eq!(preview, vec![vec![], vec![("Text1".to_string(), "Text1-1".to_string())], vec![]]);
}

/// A minimal baseline JPEG (headers only; the data is embedded as is).
fn jpeg_bytes() -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8];
    v.extend_from_slice(&[0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 1, 0x01, 0x2C, 0x01, 0x2C, 0, 0]);
    v.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8, 0, 2, 0, 3, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    v.extend_from_slice(&[0xFF, 0xD9]);
    v
}

#[test]
fn mixed_files_convert_and_combine_in_order() {
    let mut s = Session::new();
    let pdf = Arc::new(fixture(2));
    let (kind, same) = s.convert_to_pdf("a.pdf", &pdf).unwrap();
    assert_eq!(kind, SourceKind::Pdf);
    assert!(Arc::ptr_eq(&same, &pdf), "a PDF is passed through untouched");
    let (kind, image) = s.convert_to_pdf("scan.jpg", &Arc::new(jpeg_bytes())).unwrap();
    assert_eq!(kind, SourceKind::Image);
    let (kind, text) = s.convert_to_pdf("notes.txt", &Arc::new(b"hello".to_vec())).unwrap();
    assert_eq!(kind, SourceKind::Text);
    let combined = s.combine_ranges(&[("notes".into(), text, None), ("a".into(), pdf, Some("2".into())), ("scan".into(), image, None)]).unwrap();
    let id = s.open_new("Combined.pdf", combined).unwrap();
    assert_eq!(page_texts(&s, id), ["hello", "Page 2", ""]);
    assert_eq!(outline_titles(&s.get(id).unwrap().info.outline), ["notes→1", "a→2", "scan→3"]);
}

#[test]
fn utf16_and_code_page_text_files_convert_to_their_text() {
    let mut s = Session::new();
    // Notepad's "Unicode": UTF-16 little endian with a byte order mark.
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend("Grüße aus Köln".encode_utf16().flat_map(u16::to_le_bytes));
    let (_, pdf) = s.convert_to_pdf("notes.txt", &Arc::new(utf16)).unwrap();
    let id = s.open_new("notes.pdf", pdf).unwrap();
    assert_eq!(page_texts(&s, id), ["Grüße aus Köln"]);
    // A UTF-8 byte order mark is not text; Windows-1252 bytes are not replacement characters.
    let (_, pdf) = s.convert_to_pdf("menu.txt", &Arc::new(b"\xEF\xBB\xBFCaf\xC3\xA9".to_vec())).unwrap();
    let id = s.open_new("menu.pdf", pdf).unwrap();
    assert_eq!(page_texts(&s, id), ["Café"]);
    let (_, pdf) = s.convert_to_pdf("old.txt", &Arc::new(b"Cr\xE8me br\xFBl\xE9e".to_vec())).unwrap();
    let id = s.open_new("old.pdf", pdf).unwrap();
    assert_eq!(page_texts(&s, id), ["Crème brûlée"]);
}

#[test]
fn a_file_split_around_another_combines_in_order_with_one_bookmark() {
    let mut s = Session::new();
    let (a, b) = (Arc::new(fixture(3)), Arc::new(fixture(2)));
    // a's pages 1–2, then b, then a's page 3: one file (group 7) split around another.
    let sources: Vec<CombineSource> = vec![("a".into(), a.clone(), Some("1-2".into())), ("b".into(), b, None), ("a".into(), a, Some("3".into()))];
    let combined = s.combine_grouped(&sources, &[7, 9, 7], &[]).unwrap();
    let id = s.open_new("Combined.pdf", combined).unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2", "Page 1", "Page 2", "Page 3"]);
    assert_eq!(outline_titles(&s.get(id).unwrap().info.outline), ["a→1", "b→3"], "one bookmark for a, at its first page");
    // Without groups each source is a file of its own, as combine_ranges.
    let (a, b) = (Arc::new(fixture(3)), Arc::new(fixture(2)));
    let sources: Vec<CombineSource> = vec![("a".into(), a.clone(), Some("1".into())), ("b".into(), b, None), ("a".into(), a, Some("3".into()))];
    let combined = s.combine_grouped(&sources, &[], &[]).unwrap();
    let id = s.open_new("Combined 2.pdf", combined).unwrap();
    assert_eq!(outline_titles(&s.get(id).unwrap().info.outline), ["a→1", "b→2", "a→4"]);
    // A bad range is refused with the file's name.
    let bad: Vec<CombineSource> = vec![("a".into(), Arc::new(fixture(1)), Some("9".into()))];
    assert!(matches!(s.combine_grouped(&bad, &[1], &[]), Err(EditError::Print(e)) if e.starts_with("a:")));
}

#[test]
fn create_multiple_reads_each_source_only_after_the_previous_one_is_released() {
    let mut s = Session::new();
    let mut earlier: Vec<std::sync::Weak<Vec<u8>>> = Vec::new();
    let texts = ["Alpha", "Beta", "Gamma"];
    let sources = texts.iter().map(|text| {
        // The combine has finished with every earlier source, so their bytes are gone by now.
        assert!(earlier.iter().all(|w| w.upgrade().is_none()), "a source is released before the next is read");
        let (_, pdf) = s.convert_to_pdf(&format!("{text}.txt"), &Arc::new(text.as_bytes().to_vec())).unwrap();
        earlier.push(Arc::downgrade(&pdf));
        Ok::<CombineSource, EditError>((text.to_string(), pdf, None))
    });
    let combined = s.combine_each(sources).unwrap().unwrap();
    assert!(earlier.iter().all(|w| w.upgrade().is_none()));
    let id = s.open_new("Combined.pdf", combined).unwrap();
    assert_eq!(page_texts(&s, id), ["Alpha", "Beta", "Gamma"]);
    assert_eq!(outline_titles(&s.get(id).unwrap().info.outline), ["Alpha→1", "Beta→2", "Gamma→3"]);
}

#[test]
fn create_multiple_gives_the_bytes_of_combine_ranges_and_refuses_a_bad_source() {
    // The two combines are compared byte for byte, and each stamps the clock: pin it.
    let s = Session::new().with_clock(|| 1_700_000_000);
    let (a, b) = (Arc::new(fixture(3)), Arc::new(fixture(2)));
    let sources: Vec<CombineSource> =
        vec![("a".into(), a.clone(), Some("1-2".into())), ("b".into(), b, None), ("a".into(), a.clone(), Some("3".into()))];
    let by_ranges = s.combine_ranges(&sources).unwrap();
    let streamed = s.combine_each(sources.into_iter().map(Ok::<_, EditError>)).unwrap().unwrap();
    assert_eq!(*streamed, *by_ranges);
    // A bad range, or a file that isn't a PDF, stops the combine with an error naming that source.
    let bad_range: Vec<Result<CombineSource, EditError>> = vec![Ok(("a".into(), a.clone(), None)), Ok(("c".into(), a.clone(), Some("9".into())))];
    assert!(matches!(s.combine_each(bad_range), Err(EditError::Print(e)) if e.starts_with("c:")));
    let junk: Vec<Result<CombineSource, EditError>> = vec![Ok(("junk".into(), Arc::new(b"not a pdf".to_vec()), None))];
    assert!(matches!(s.combine_each(junk), Err(EditError::Source(m)) if m.starts_with("junk:")));
    // Nothing to combine is `None`, not an empty document.
    assert!(matches!(s.combine_each(Vec::<Result<CombineSource, EditError>>::new()), Ok(None)));
}

#[test]
fn a_page_with_a_form_field_shown_twice_keeps_one_field() {
    // Regression (found by review): the repeated page copied the whole field again, so the
    // result had two fields named "shared", filled in separately.
    use pdfcraft_cos::{Dict, Document, Object, PdfString};
    let mut doc = Document::open(Arc::new(fixture(2))).unwrap();
    let pages: Vec<_> = pdfcraft_organize::pages(&doc).unwrap().into_iter().map(|p| p.obj).collect();
    let field = doc.add(Object::Null);
    let widgets: Vec<_> = pages
        .iter()
        .map(|p| {
            let mut w = Dict::new();
            w.set(b"Type".to_vec(), Object::name("Annot"));
            w.set(b"Subtype".to_vec(), Object::name("Widget"));
            w.set(b"Rect".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(100), Object::Int(20)]));
            w.set(b"Parent".to_vec(), Object::Ref(field));
            w.set(b"P".to_vec(), Object::Ref(*p));
            doc.add(w)
        })
        .collect();
    let mut f = Dict::new();
    f.set(b"FT".to_vec(), Object::name("Tx"));
    f.set(b"T".to_vec(), Object::String(PdfString::text("shared")));
    f.set(b"V".to_vec(), Object::String(PdfString::text("Ada")));
    f.set(b"Kids".to_vec(), Object::Array(widgets.iter().copied().map(Object::Ref).collect()));
    doc.set(field, Object::Dict(f));
    for (p, w) in pages.iter().zip(&widgets) {
        doc.update_dict(*p, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(*w)]))).unwrap();
    }
    let mut form = Dict::new();
    form.set(b"Fields".to_vec(), Object::Array(vec![Object::Ref(field)]));
    doc.update_dict(doc.root().unwrap(), |d| d.set(b"AcroForm".to_vec(), Object::Dict(form))).unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
    // Pages 1, 2, then page 1 again: one file split around nothing but itself.
    let s = Session::new();
    let sources: Vec<CombineSource> = vec![("form".into(), bytes.clone(), Some("1-2".into())), ("form".into(), bytes, Some("1".into()))];
    let out = s.combine_grouped(&sources, &[1, 1], &[]).unwrap();
    let mut out = Document::open(out).unwrap();
    pdfcraft_forms::set_value(&mut out, "shared", &pdfcraft_forms::FieldValue::Text("Grace".into())).unwrap();
    let fields = pdfcraft_forms::fields(&out);
    assert!(
        !fields.is_empty() && fields.iter().all(|f| f.name == "shared" && f.value == ["Grace"]),
        "one field, one value: {:?}",
        fields.iter().map(|f| (&f.name, &f.value)).collect::<Vec<_>>()
    );
    let catalog = out.get(out.root().unwrap()).as_dict().cloned().unwrap();
    let form = out.resolve(catalog.get(b"AcroForm").unwrap()).as_dict().cloned().unwrap();
    let listed = form.get(b"Fields").and_then(|f| f.as_array()).cloned().unwrap();
    assert_eq!(listed.len(), 1, "the field isn't copied again for the repeated page");
    // Its widgets: one on each of the three pages, each belonging to its own page.
    let out_pages: Vec<_> = pdfcraft_organize::pages(&out).unwrap().into_iter().map(|p| p.obj).collect();
    let kids = out.resolve(&listed[0]).as_dict().and_then(|f| f.get(b"Kids").and_then(|k| k.as_array()).cloned()).unwrap();
    assert_eq!(kids.len(), 3);
    let mut on: Vec<_> = kids.iter().map(|k| out.resolve(k).as_dict().and_then(|w| w.reference(b"P")).unwrap()).collect();
    on.sort();
    let mut expected = out_pages.clone();
    expected.sort();
    assert_eq!(on, expected, "a widget per page, on its own page");
}

#[test]
fn files_that_cannot_be_converted_are_refused_clearly() {
    let s = Session::new();
    let err = s.convert_to_pdf("report.docx", &Arc::new(b"PK\x03\x04".to_vec())).unwrap_err();
    assert_eq!(err, EditError::Source("report.docx: this file type can't be converted; use a PDF, an image or a .txt file".into()));
    assert!(matches!(s.convert_to_pdf("empty", &Arc::new(Vec::new())), Err(EditError::Source(_))));
    // Damaged inputs of a known type fail with an error, not a panic.
    assert!(s.convert_to_pdf("bad.png", &Arc::new(b"\x89PNG\r\n\x1a\nnope".to_vec())).is_err());
    assert!(s.convert_to_pdf("bad.jpg", &Arc::new(vec![0xFF, 0xD8, 0xFF])).is_err());
    assert!(s.convert_to_pdf("bad.pdf", &Arc::new(b"%PDF-1.7 nope".to_vec())).is_err());
    let err = s.convert_to_pdf("locked.pdf", &protected("pw", "o", -1)).unwrap_err();
    assert_eq!(err, EditError::Source("locked.pdf: it is password-protected".into()));
}

/// Combine files (#569): images and text become PDFs; PDFs pass through unread, even protected
/// ones (Combine asks for their password) and ones named .pdf without a header.
#[test]
fn files_for_combine_are_made_into_pdfs_and_pdfs_pass_through() {
    let s = Session::new();
    let locked = protected("pw", "o", -1);
    assert!(Arc::ptr_eq(&s.as_pdf("locked.pdf", &locked).unwrap(), &locked));
    let headless = Arc::new(b"1 0 obj << >> endobj".to_vec());
    assert!(Arc::ptr_eq(&s.as_pdf("old.PDF", &headless).unwrap(), &headless));
    assert!(s.as_pdf("scan.jpg", &Arc::new(jpeg_bytes())).unwrap().starts_with(b"%PDF-"));
    assert!(s.as_pdf("notes.txt", &Arc::new(b"hello".to_vec())).unwrap().starts_with(b"%PDF-"));
    let err = s.as_pdf("report.docx", &Arc::new(b"PK\x03\x04".to_vec())).unwrap_err();
    assert!(matches!(err, EditError::Source(m) if m.starts_with("report.docx: this file type can't be converted")));
}

fn protected(user: &str, owner: &str, permissions: i32) -> Arc<Vec<u8>> {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(fixture(2))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: user,
        owner_password: owner,
        permissions,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap())
}

#[test]
fn encrypted_documents_open_edit_and_save_encrypted() {
    let bytes = protected("pw", "owner", -1);
    let mut s = Session::new();
    assert!(s.open("x.pdf", None, bytes.clone(), None).is_err(), "needs a password");
    let id = s.open("x.pdf", None, bytes.clone(), Some("pw")).unwrap();
    assert!(s.get(id).unwrap().editable(), "{:?}", s.get(id).unwrap().read_only_reason);
    assert_eq!(s.get(id).unwrap().security_summary().unwrap().method, "AES, 256-bit");
    assert!(s.get(id).unwrap().info.encrypted, "reported as encrypted");
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    assert_eq!(&saved[..bytes.len()], &bytes[..], "incremental");
    assert!(pdfcraft_cos::Document::open(saved.clone()).is_err(), "still protected after saving");
    let mut s2 = Session::new();
    let id2 = s2.open("x.pdf", None, saved, Some("pw")).unwrap();
    assert_eq!(s2.get(id2).unwrap().info.pages[0].rotation, 90);
}

#[test]
fn restricted_documents_refuse_changes_unless_opened_by_the_owner() {
    let bytes = protected("", "owner", 0b0100); // print only, no password to open
    let mut s = Session::new();
    let id = s.open("r.pdf", None, bytes.clone(), None).unwrap();
    let d = s.get(id).unwrap();
    assert!(!d.allows_assembly() && !d.allows_modification());
    let summary = d.security_summary().unwrap();
    assert!(!summary.owner && summary.permissions.print() && !summary.permissions.copy());
    assert_eq!(s.apply(id, Edit::DeletePages { pages: vec![0] }), Err(EditError::NotPermitted("page changes")));
    assert_eq!(s.apply(id, Edit::SetInfo { key: "Title".into(), value: "x".into() }), Err(EditError::NotPermitted("changes to the document")));
    assert!(matches!(s.extract(id, &[0]), Err(EditError::NotPermitted(_))));
    assert!(!s.get(id).unwrap().dirty);
    // The owner password lifts the restrictions.
    let oid = s.open("r.pdf", None, bytes, Some("owner")).unwrap();
    assert!(s.get(oid).unwrap().allows_assembly());
    s.apply(oid, Edit::DeletePages { pages: vec![0] }).unwrap();
}

/// Table 22, bit 5: "Copy or otherwise extract text and graphics" (#568). Snapshots, exports and
/// Save Image As are refused, other permissions are untouched, and the owner password lifts it.
#[test]
fn copy_restricted_documents_refuse_extraction_unless_opened_by_the_owner() {
    let bytes = protected("", "owner", -1 ^ 0b1_0000); // everything but copying, no password to open
    let mut s = Session::new();
    let id = s.open("r.pdf", None, bytes.clone(), None).unwrap();
    let d = s.get(id).unwrap();
    assert!(!d.allows_copying());
    assert!(d.allows_printing() && d.allows_modification() && d.allows_assembly(), "only copying is withheld");
    assert_eq!(d.check_copying(), Err(EditError::NotPermitted("copying text and images")));
    assert!(d.page_image_file(0, 0).unwrap_err().contains("don't allow copying"));
    let extracting = ["edit.snapshot", "export.image", "export.text", "export.docx", "export.pptx", "export.html", "export.rtf", "export.all_images"];
    let enabled = |s: &Session, id, c| commands::is_enabled(commands::command(c).unwrap(), s, Some(id));
    for c in extracting {
        assert!(!enabled(&s, id, c), "{c} is disabled");
    }
    assert!(enabled(&s, id, "edit.find") && enabled(&s, id, "a11y.check"), "searching and accessibility don't copy");
    assert!(s.get(id).unwrap().autotag_preview(0).is_ok(), "like a11y.check, the auto-tag preview is allowed");
    let oid = s.open("r.pdf", None, bytes, Some("owner")).unwrap();
    assert!(s.get(oid).unwrap().allows_copying());
    assert!(extracting.iter().all(|c| enabled(&s, oid, c)));
    // Unencrypted documents allow everything.
    let (s, plain) = session_with(1);
    assert!(s.get(plain).unwrap().check_copying().is_ok() && extracting.iter().all(|c| enabled(&s, plain, c)));
}

#[test]
fn the_permissions_password_unlocks_an_open_document() {
    // Only a permissions password (#995, #1077): opens without asking. Changes are allowed,
    // security changes aren't.
    let bytes = protected("", "owner", 0b1100);
    let mut s = Session::new();
    let id = s.open("r.pdf", None, bytes, None).unwrap();
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Before".into() }).unwrap();
    assert!(!s.get(id).unwrap().allows_security_change());
    assert!(matches!(s.apply(id, Edit::RemoveProtection), Err(EditError::NotPermitted(_))));
    for wrong in ["", "nope"] {
        assert_eq!(s.unlock(id, wrong), Err(EditError::WrongPassword), "{wrong:?}");
    }
    assert!(!s.get(id).unwrap().allows_security_change());
    s.unlock(id, "owner").unwrap();
    let d = s.get(id).unwrap();
    assert!(d.allows_security_change() && d.security_summary().unwrap().owner);
    assert!(d.dirty, "unlocking leaves the unsaved edit alone");
    assert_eq!(d.can_undo(), Some("Change Title"), "and adds no undo step");
    // Undo and redo don't bring the restrictions back.
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().allows_security_change(), "after undo");
    s.redo(id).unwrap();
    assert!(s.get(id).unwrap().allows_security_change(), "after redo");
    // Neither does saving.
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    assert!(s.get(id).unwrap().allows_security_change(), "after saving");
    s.apply(id, Edit::RemoveProtection).unwrap();
    let plain = s.save_bytes(id).unwrap();
    assert!(pdfcraft_cos::Document::open(plain).unwrap().security().is_none(), "security removed");
}

#[test]
fn remove_security_from_a_file_with_its_encrypt_dictionary_in_the_trailer() {
    // MuPDF writes /Encrypt inline in the trailer rather than as an object (#2661).
    let mut doc = pdfcraft_cos::Document::open_with_password(protected("user", "owner", -1), Some("owner")).unwrap();
    let r = doc.trailer().reference(b"Encrypt").unwrap();
    let dict = doc.get(r).as_dict().cloned().unwrap();
    doc.trailer_mut().set(b"Encrypt".to_vec(), pdfcraft_cos::Object::Dict(dict));
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
    let mut s = Session::new();
    let id = s.open("m.pdf", None, bytes, Some("owner")).unwrap();
    s.apply(id, Edit::RemoveProtection).unwrap();
    assert!(!s.get(id).unwrap().info.encrypted);
    let plain = s.save_bytes(id).unwrap();
    assert!(pdfcraft_cos::Document::open(plain).unwrap().security().is_none(), "security removed");
}

#[test]
fn unlocking_needs_the_permissions_password_not_the_open_password() {
    let mut s = Session::new();
    let id = s.open("r.pdf", None, protected("open", "perms", 0b0100), Some("open")).unwrap();
    assert_eq!(s.unlock(id, "open"), Err(EditError::WrongPassword));
    s.unlock(id, "perms").unwrap();
    assert!(s.get(id).unwrap().allows_security_change());
    // Nothing to unlock: opened by the owner already, or not encrypted.
    s.unlock(id, "anything").unwrap();
    let plain = s.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
    s.unlock(plain, "anything").unwrap();
}

#[test]
fn combining_protected_files_is_refused_clearly() {
    let s = Session::new();
    let err = s.combine(&[("a.pdf".into(), protected("pw", "o", -1)), ("b.pdf".into(), Arc::new(fixture(1)))]).unwrap_err();
    assert_eq!(err, EditError::Source("a.pdf: it is password-protected".into()));
    let err = s.combine(&[("c.pdf".into(), protected("", "o", 0b0100))]).unwrap_err();
    assert!(matches!(err, EditError::Source(m) if m.contains("don't allow copying pages")));
}

#[test]
fn owner_password_of_older_revisions_opens_the_viewer_too() {
    for alg in [pdfcraft_cos::Algorithm::Rc4_128, pdfcraft_cos::Algorithm::Aes128] {
        let mut doc = pdfcraft_cos::Document::open(Arc::new(fixture(1))).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: alg,
            user_password: "u",
            owner_password: "o",
            permissions: 0,
            encrypt_metadata: true,
            seed: [1; 32],
        })
        .unwrap();
        let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
        let mut s = Session::new();
        let id = s.open("x.pdf", None, bytes, Some("o")).unwrap_or_else(|e| panic!("{alg:?}: {e}"));
        let d = s.get(id).unwrap();
        assert!(d.security_summary().unwrap().owner && d.allows_modification(), "{alg:?}");
        assert_eq!(page_texts(&s, id), ["Page 1"], "{alg:?}: the renderer reads it");
    }
}

#[test]
fn autosave_snapshots_only_changed_documents() {
    let (mut s, id) = session_with(2);
    assert!(s.autosave_snapshots().is_empty(), "clean documents are not snapshotted");
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let snaps = s.autosave_snapshots();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].bytes, s.get(id).unwrap().bytes, "the working file");
    assert!(s.autosave_snapshots().is_empty(), "nothing new since the last snapshot");
    s.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
    assert_eq!(s.autosave_snapshots().len(), 1);
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().dirty, "the rotation is still unsaved");
    assert_eq!(s.autosave_snapshots().len(), 1, "undo that leaves unsaved work is a change");
    s.undo(id).unwrap();
    assert!(!s.get(id).unwrap().dirty, "undo back to the opened file is saved");
    assert!(s.autosave_snapshots().is_empty(), "a clean document needs no recovery");
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    assert!(s.autosave_snapshots().is_empty(), "saved documents need no recovery");
}

#[test]
fn autosave_snapshots_a_new_unsaved_document_once() {
    let (mut s, clean) = session_with(1);
    let id = s.open_new("Untitled.pdf", Arc::new(fixture(1))).unwrap();
    let snaps = s.autosave_snapshots();
    assert_eq!(snaps.len(), 1, "the new document is unsaved work");
    assert_eq!(snaps[0].doc, id);
    assert!(snaps.iter().all(|x| x.doc != clean), "the clean document stays out");
    assert!(s.autosave_snapshots().is_empty(), "nothing new since the last snapshot");
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    assert_eq!(s.autosave_snapshots().len(), 1, "a later edit is snapshotted again");
}

#[test]
fn recovered_documents_reopen_unsaved_at_their_original_path() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
    let snap = s.autosave_snapshots().remove(0);
    // A new session after a crash.
    let mut s2 = Session::new();
    let rid = s2.open(snap.name.clone(), None, snap.bytes.clone(), None).unwrap();
    s2.mark_recovered(rid, Some("/docs/report.pdf".into()));
    let d = s2.get(rid).unwrap();
    assert!(d.dirty);
    assert_eq!(d.path.as_deref(), Some("/docs/report.pdf"));
    assert_eq!(d.info.pages.len(), 1, "the edit survived");
    assert!(s2.autosave_snapshots().is_empty(), "already in the recovery store");
}

fn outline_titles(items: &[pdfcraft_render::OutlineItem]) -> Vec<String> {
    items
        .iter()
        .map(|o| {
            if o.children.is_empty() {
                format!("{}→{}", o.title, o.page.map_or(0, |p| p + 1))
            } else {
                format!("{}→{}[{}]", o.title, o.page.map_or(0, |p| p + 1), outline_titles(&o.children).join(","))
            }
        })
        .collect()
}

#[test]
fn bookmark_edits_show_in_the_viewer_undo_and_save() {
    let (mut s, id) = session_with(3);
    let titles = |s: &Session| outline_titles(&s.get(id).unwrap().info.outline);
    s.apply(id, Edit::AddBookmark { parent: vec![], index: 0, title: "Start".into(), page: 0 }).unwrap();
    s.apply(id, Edit::AddBookmark { parent: vec![], index: 1, title: "End".into(), page: 2 }).unwrap();
    s.apply(id, Edit::AddBookmark { parent: vec![1], index: 0, title: "Détail".into(), page: 1 }).unwrap();
    // The inspector (an independent parser) sees the same tree and destinations.
    assert_eq!(titles(&s), ["Start→1", "End→3[Détail→2]"]);
    s.apply(id, Edit::MoveBookmark { from: vec![1, 0], to_parent: vec![], index: 0 }).unwrap();
    s.apply(id, Edit::RenameBookmark { path: vec![2], title: "Finish".into() }).unwrap();
    s.apply(id, Edit::SetBookmarkPage { path: vec![1], page: 1 }).unwrap();
    assert_eq!(titles(&s), ["Détail→2", "Start→2", "Finish→3"]);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Set bookmark destination"));
    s.undo(id).unwrap();
    assert_eq!(titles(&s), ["Détail→2", "Start→1", "Finish→3"]);
    s.apply(id, Edit::DeleteBookmark { path: vec![0] }).unwrap();
    assert!(matches!(s.apply(id, Edit::DeleteBookmark { path: vec![7] }), Err(EditError::Bookmark(_))));

    let saved = s.save_bytes(id).unwrap();
    let mut again = Session::new();
    let id2 = again.open("again.pdf", None, saved, None).unwrap();
    assert_eq!(outline_titles(&again.get(id2).unwrap().info.outline), ["Start→1", "Finish→3"]);
}

/// Two pages tagged with an H1 on the first and an H2 on the second.
fn tagged_headings_fixture() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 7 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] /Resources << /Font << /F1 6 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Length 52 >>\nstream\n/H1 << /MCID 0 >> BDC BT /F1 12 Tf (Intro) Tj ET EMC\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "<< /Type /StructTreeRoot /K [8 0 R 9 0 R] >>",
        "<< /S /H1 /Pg 3 0 R /K 0 >>",
        "<< /S /H2 /Pg 4 0 R /ActualText (Details) >>",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn bookmarks_from_structure_nest_the_headings_and_undo() {
    let mut s = Session::new();
    let id = s.open("tagged.pdf", None, Arc::new(tagged_headings_fixture()), None).unwrap();
    s.apply(id, Edit::BookmarksFromStructure).unwrap();
    assert_eq!(outline_titles(&s.get(id).unwrap().info.outline), ["Untitled→0[Intro→1[Details→2]]"]);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("New bookmarks from structure"));
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().info.outline.is_empty());

    // Untagged: a clear error and nothing changes.
    let (mut s, id) = session_with(2);
    let err = s.apply(id, Edit::BookmarksFromStructure).unwrap_err();
    assert_eq!(err.to_string(), "this document has no tagged headings to make bookmarks from");
    assert!(s.get(id).unwrap().info.outline.is_empty());
}

#[test]
fn number_pages_shows_in_the_viewer_and_undoes() {
    let (mut s, id) = session_with(5);
    let labels = |s: &Session| s.get(id).unwrap().info.pages.iter().map(|p| p.label.clone()).collect::<Vec<_>>();
    use pdfcraft_organize::LabelStyle;
    s.apply(id, Edit::NumberPages { from: 0, to: 1, style: LabelStyle::LowerRoman, prefix: String::new(), first: 1 }).unwrap();
    s.apply(id, Edit::NumberPages { from: 2, to: 4, style: LabelStyle::Decimal, prefix: "§".into(), first: 10 }).unwrap();
    // The inspector (lopdf-based, independent) formats them the same way.
    assert_eq!(labels(&s), ["i", "ii", "§10", "§11", "§12"]);
    s.undo(id).unwrap();
    assert_eq!(labels(&s), ["i", "ii", "3", "4", "5"]);
    assert!(s.apply(id, Edit::NumberPages { from: 3, to: 9, style: LabelStyle::Decimal, prefix: String::new(), first: 1 }).is_err());
}

/// RGBA of the pixel at PDF point (x, y) on `page`, rendered at 1 px/pt (page height 300).
fn pixel(s: &Session, id: DocId, page: usize, x: u32, y: u32) -> [u8; 4] {
    let doc = s.get(id).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let out = r.render(pdfcraft_render::RenderRequest { page, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let i = (((300 - y) * out.width + x) * 4) as usize;
    out.rgba[i..i + 4].try_into().unwrap()
}

fn rect_comment(page: usize, rect: [f64; 4]) -> Edit {
    Edit::AddAnnotation(NewAnnotation {
        page,
        shape: Shape::Rectangle { rect },
        style: Style { color: [1.0, 0.0, 0.0], opacity: 1.0, width: 2.0, fill: Some([1.0, 0.0, 0.0]) },
        contents: "Look here".into(),
        author: "Reviewer".into(),
    })
}

#[test]
fn an_injected_wall_clock_dates_new_comments_and_replies() {
    // A wasm32 host has no system clock of its own; the web app injects the browser's.
    let mut s = Session::new().with_wall_clock(|| 1_792_024_200, || 9 * 3600);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(2)), None).expect("opens");
    s.apply(id, rect_comment(1, [80.0, 80.0, 120.0, 120.0])).unwrap();
    s.apply(id, Edit::ReplyToAnnotation { page: 1, index: 0, text: "Done".into(), author: "Ada".into() }).unwrap();
    let a = &s.get(id).unwrap().info.annotations;
    assert_eq!(a.len(), 2);
    assert!(a.iter().all(|c| c.modified.as_deref().is_some_and(|m| m.contains("2026") && !m.contains("1970"))), "{a:?}");
}

#[test]
fn comments_are_added_drawn_threaded_and_undone() {
    let (mut s, id) = session_with(2);
    assert_eq!(pixel(&s, id, 1, 100, 100), [255, 255, 255, 255]);
    s.apply(id, rect_comment(1, [80.0, 80.0, 120.0, 120.0])).unwrap();
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add rectangle"));
    let px = pixel(&s, id, 1, 100, 100);
    assert!(px[0] > 200 && px[1] < 40 && px[2] < 40, "the rectangle is drawn: {px:?}");
    let a = &s.get(id).unwrap().info.annotations;
    assert_eq!(a.len(), 1);
    assert_eq!((a[0].page, a[0].index, a[0].author.as_deref(), a[0].contents.as_deref()), (1, 0, Some("Reviewer"), Some("Look here")));
    assert_eq!(a[0].modified.as_deref().map(|m| m.contains("2023")), Some(true), "dated by the session clock");
    let nm = a[0].name.clone().expect("has an /NM");
    assert_eq!(nm.len(), 36);

    s.apply(id, Edit::ReplyToAnnotation { page: 1, index: 0, text: "Done".into(), author: "Ada".into() }).unwrap();
    s.apply(id, Edit::SetAnnotationStatus { page: 1, index: 0, state: ReviewState::Completed, author: "Ada".into() }).unwrap();
    let a = &s.get(id).unwrap().info.annotations;
    assert_eq!(a.len(), 3);
    assert!(a.iter().filter(|r| r.in_reply_to.as_deref() == Some(nm.as_str())).count() == 2);
    assert!(a.iter().any(|r| r.state.as_deref() == Some("Completed")));
    assert_ne!(a[1].name, a[2].name, "every comment gets its own id");

    s.apply(id, Edit::MoveAnnotation { page: 1, index: 0, dx: 50.0, dy: 0.0 }).unwrap();
    assert_eq!(pixel(&s, id, 1, 100, 100), [255, 255, 255, 255]);
    let px = pixel(&s, id, 1, 150, 100);
    assert!(px[0] > 200 && px[1] < 40, "moved: {px:?}");

    s.apply(id, Edit::DeleteAnnotation { page: 1, index: 0 }).unwrap();
    assert!(s.get(id).unwrap().info.annotations.is_empty(), "replies go with their parent");
    for _ in 0..4 {
        s.undo(id).unwrap();
    }
    assert_eq!(s.get(id).unwrap().info.annotations.len(), 1);
    let px = pixel(&s, id, 1, 100, 100);
    assert!(px[0] > 200 && px[1] < 40, "back where it was: {px:?}");
}

#[test]
fn highlight_multiplies_over_text() {
    let (mut s, id) = session_with(1);
    // "Page 1" is drawn at 20,150 in 24 pt Helvetica.
    let quad = [18.0, 172.0, 100.0, 172.0, 18.0, 145.0, 100.0, 145.0];
    s.apply(
        id,
        Edit::AddAnnotation(NewAnnotation {
            page: 0,
            shape: Shape::TextMarkup { kind: Markup::Highlight, quads: vec![quad] },
            style: Style { color: [1.0, 1.0, 0.0], ..Style::default() },
            contents: String::new(),
            author: String::new(),
        }),
    )
    .unwrap();
    let a = &s.get(id).unwrap().info.annotations[0];
    assert_eq!(a.subtype, "Highlight");
    assert_eq!(a.quads, vec![quad.map(|v| v as f32)]);
    // Background inside the quad turns yellow; text stays dark (multiply).
    let bg = pixel(&s, id, 0, 19, 170);
    assert!(bg[0] > 240 && bg[1] > 240 && bg[2] < 30, "{bg:?}");
}

#[test]
fn comment_permission_is_enforced() {
    let mut cos = pdfcraft_cos::Document::open(Arc::new(fixture(1))).unwrap();
    // Owner "own", empty user password, everything allowed except commenting (bit 6).
    let params = pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "own",
        permissions: !(1 << 5),
        encrypt_metadata: true,
        seed: [7; 32],
    };
    cos.set_encryption(&params).unwrap();
    let bytes = pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap();
    let mut s = Session::new();
    let id = s.open("locked.pdf", None, Arc::new(bytes), None).unwrap();
    let err = s.apply(id, rect_comment(0, [10.0, 10.0, 50.0, 50.0])).unwrap_err();
    assert_eq!(err, EditError::NotPermitted("comments"));
}

#[test]
fn saving_a_password_protected_document_rebases_on_it() {
    let bytes = protected("pw", "owner", -1);
    let mut s = Session::new();
    let id = s.open("x.pdf", None, bytes, Some("pw")).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved.clone(), None).expect("rebases on the encrypted file");
    assert!(!s.get(id).unwrap().dirty);
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    let again = s.save_bytes(id).unwrap();
    assert_eq!(&again[..saved.len()], &saved[..], "the next save appends");
}

fn protection(open: Option<&str>, perms: Option<&str>) -> Protection {
    Protection { open_password: open.map(Into::into), permissions_password: perms.map(Into::into), ..Protection::default() }
}

#[test]
fn protect_with_an_open_password_then_save_reopen_and_undo() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::Protect(protection(Some("secret"), None))).unwrap();
    let d = s.get(id).unwrap();
    assert!(d.info.encrypted, "the working file is encrypted: {:?}", d.info.warnings);
    assert_eq!(d.security_summary().unwrap().method, "AES, 256-bit");
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2"], "still viewable in this session");
    let saved = s.save_bytes(id).unwrap();
    assert!(pdfcraft_cos::Document::open(saved.clone()).is_err(), "needs the password");
    s.mark_saved(id, saved.clone(), None).unwrap();
    // Further edits keep working and saving stays encrypted.
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let again = s.save_bytes(id).unwrap();
    let mut s2 = Session::new();
    assert!(s2.open("p.pdf", None, again.clone(), None).is_err());
    let id2 = s2.open("p.pdf", None, again, Some("secret")).unwrap();
    assert_eq!(s2.get(id2).unwrap().info.pages[0].rotation, 90);
    // Nothing is restricted without a permissions password: the opener may remove security.
    assert!(s2.get(id2).unwrap().allows_security_change());
    s2.apply(id2, Edit::RemoveProtection).unwrap();
    let plain = s2.save_bytes(id2).unwrap();
    assert!(pdfcraft_cos::Document::open(plain).is_ok());
}

#[test]
fn permissions_password_restricts_others_but_not_this_session() {
    let (mut s, id) = session_with(1);
    let p = Protection { printing: Printing::Low, changes: Changes::CommentFillSign, copy: false, ..protection(None, Some("boss")) };
    s.apply(id, Edit::Protect(p.clone())).unwrap();
    assert!(s.get(id).unwrap().allows_modification(), "the author keeps full rights");
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved.clone(), None).unwrap();
    assert!(s.get(id).unwrap().allows_modification(), "…also after saving (re-opened as owner)");
    // Someone else opens it without a password: restricted as chosen.
    let mut s2 = Session::new();
    let id2 = s2.open("r.pdf", None, saved.clone(), None).unwrap();
    let perm = s2.get(id2).unwrap().permissions().unwrap();
    assert!(perm.print() && !perm.print_high_quality() && perm.annotate() && perm.fill_forms() && !perm.copy() && !perm.modify());
    assert!(perm.extract_for_accessibility());
    assert!(!s2.get(id2).unwrap().allows_security_change());
    assert_eq!(s2.apply(id2, Edit::RemoveProtection), Err(EditError::NotPermitted("changing security")));
    assert!(s2.get(id2).unwrap().allows_annotation(), "commenting was allowed");
    // The owner password lifts everything.
    let id3 = s2.open("r.pdf", None, saved, Some("boss")).unwrap();
    assert!(s2.get(id3).unwrap().allows_security_change());
}

#[test]
fn combine_source_check_says_why_a_file_cannot_be_combined() {
    let (mut s, id) = session_with(1);
    let plain = s.get(id).unwrap().bytes.clone();
    assert_eq!(crate::combine_source_check(&plain, None), Ok(()));
    // Page assembly withheld (Changes::None) without a password to open it.
    let p = Protection { changes: Changes::None, ..protection(None, Some("boss")) };
    s.apply(id, Edit::Protect(p)).unwrap();
    let locked = s.save_bytes(id).unwrap();
    assert_eq!(crate::combine_source_check(&locked, None), Err(crate::SourceProblem::NotPermitted));
    let (mut s, id) = session_with(1);
    s.apply(id, Edit::Protect(protection(Some("pw"), Some("owner")))).unwrap();
    let secret = s.save_bytes(id).unwrap();
    assert_eq!(crate::combine_source_check(&secret, None), Err(crate::SourceProblem::Password));
    assert_eq!(crate::combine_source_check(&secret, Some("nope")), Err(crate::SourceProblem::WrongPassword));
    // Its open password reads it, but its permissions withhold assembling pages: the owner's
    // password allows it.
    assert_eq!(crate::combine_source_check(&secret, Some("pw")), Err(crate::SourceProblem::NotPermitted));
    assert_eq!(crate::combine_source_check(&secret, Some("owner")), Ok(()));
    // The permissions password lifts the restriction on copying pages.
    assert_eq!(crate::combine_source_check(&locked, Some("boss")), Ok(()));
    // Combining with the passwords: the result opens without any.
    let s = Session::new();
    let sources = vec![("secret".to_string(), secret, None), ("locked".to_string(), locked, None)];
    assert!(s.combine_ranges(&sources).is_err(), "no passwords, no combining");
    let out = s.combine_unlocked(&sources, &[Some("owner"), Some("boss")]).unwrap();
    let combined = pdfcraft_cos::Document::open(out).unwrap();
    assert!(combined.permissions().is_none(), "the combined file is not encrypted");
    assert_eq!(pdfcraft_organize::page_count(&combined).unwrap(), 2);
    assert!(matches!(crate::combine_source_check(&Arc::new(b"not a pdf".to_vec()), None), Err(crate::SourceProblem::Unreadable(_))));
}

#[test]
fn protection_is_validated_undoable_and_never_logged() {
    let (mut s, id) = session_with(1);
    assert!(matches!(s.apply(id, Edit::Protect(protection(None, None))), Err(EditError::Protection(_))));
    assert!(matches!(s.apply(id, Edit::Protect(protection(Some("same"), Some("same")))), Err(EditError::Protection(_))));
    let rc4 = Protection { algorithm: pdfcraft_cos::Algorithm::Rc4_128, ..protection(Some("pässword"), None) };
    assert!(matches!(s.apply(id, Edit::Protect(rc4)), Err(EditError::Protection(_))));
    assert!(!format!("{:?}", Edit::Protect(protection(Some("hunter2"), Some("x")))).contains("hunter2"));
    s.apply(id, Edit::Protect(protection(Some("pw"), Some("owner")))).unwrap();
    assert!(s.get(id).unwrap().info.encrypted);
    s.undo(id).unwrap();
    assert!(!s.get(id).unwrap().info.encrypted, "undo removes the pending protection");
    assert!(s.get(id).unwrap().security_summary().is_none());
    s.redo(id).unwrap();
    assert!(s.get(id).unwrap().info.encrypted);
    assert_eq!(page_texts(&s, id), ["Page 1"]);
}

/// Protect a fresh document with `p` as the app does: the edit's result and, when it is
/// accepted, how the saved file authenticates with no password, the open password and the
/// permissions password (`None`: it doesn't open).
fn protect_and_reopen(p: &Protection) -> (Result<(), EditError>, Option<[Option<pdfcraft_cos::Auth>; 3]>) {
    let (mut s, id) = session_with(1);
    let result = s.apply(id, Edit::Protect(p.clone()));
    let reopened = result.is_ok().then(|| {
        let saved = s.save_bytes(id).unwrap();
        let auth = |pw: Option<&str>| pdfcraft_cos::Document::open_with_password(saved.clone(), pw).ok()?.security().map(|h| h.auth());
        [auth(None), auth(p.open_password.as_deref()), auth(p.permissions_password.as_deref())]
    });
    (result, reopened)
}

#[test]
fn passwords_that_encryption_would_make_empty_or_equal_are_refused() {
    use pdfcraft_cos::Algorithm::{Aes128, Rc4_128};
    use pdfcraft_cos::Auth::{Owner, User};
    let empty = "passwords can't be empty or made only of characters that passwords ignore, such as soft hyphens";
    let same = "the open password and the permissions password must be different (PDF readers treat these two as the same password)";
    // AES-256 keys on the SASLprep form of a password (soft hyphens dropped, then NFKC), RC4 and
    // AES-128 on its first 32 bytes. Written as typed, these would make a file that opens
    // without a password, or whose open password lifts the restrictions.
    let (a31, a32) = ("a".repeat(31), "a".repeat(32));
    let (long1, long2) = (format!("{a32}1"), format!("{a32}2"));
    // The 32-byte padding starts with "(": 31 characters and the same followed by "(" are one key.
    let padded = format!("{a31}(");
    let cases = [
        ("soft hyphen open password", protection(Some("\u{AD}"), None), empty),
        ("soft hyphen permissions password", protection(None, Some("\u{AD}")), empty),
        ("soft hyphen permissions password beside an open one", protection(Some("0"), Some("\u{AD}")), empty),
        ("fullwidth A, then A", protection(Some("\u{FF21}"), Some("A")), same),
        ("A, then fullwidth A", protection(Some("A"), Some("\u{FF21}")), same),
        ("fi ligature, then fi", protection(Some("\u{FB01}"), Some("fi")), same),
        ("fi, then fi ligature", protection(Some("fi"), Some("\u{FB01}")), same),
        ("RC4-128, same first 32 bytes", Protection { algorithm: Rc4_128, ..protection(Some(&long1), Some(&long2)) }, same),
        ("AES-128, same first 32 bytes", Protection { algorithm: Aes128, ..protection(Some(&long1), Some(&long2)) }, same),
        ("RC4-128, same once padded", Protection { algorithm: Rc4_128, ..protection(Some(&a31), Some(&padded)) }, same),
        ("AES-128, same once padded", Protection { algorithm: Aes128, ..protection(Some(&a31), Some(&padded)) }, same),
    ];
    let got: Vec<_> = cases.iter().map(|(case, p, _)| (*case, protect_and_reopen(p))).collect();
    let want: Vec<_> = cases.iter().map(|(case, _, message)| (*case, (Err(EditError::Protection(message.to_string())), None))).collect();
    assert_eq!(got, want, "each is refused, so no file is written");
    // Passwords that are empty or equal as typed keep their messages.
    let (mut s, id) = session_with(1);
    assert_eq!(s.apply(id, Edit::Protect(protection(Some(""), None))), Err(EditError::Protection("passwords can't be empty".into())));
    assert_eq!(
        s.apply(id, Edit::Protect(protection(Some("same"), Some("same")))),
        Err(EditError::Protection("the open password and the permissions password must be different".into()))
    );
    // Passwords that stay different are fine: only the permissions password gives owner rights.
    let distinct = [
        protection(Some("A"), Some("\u{FF21}\u{FF22}")),
        Protection { algorithm: Rc4_128, ..protection(Some(&format!("1{a32}")), Some(&format!("2{a32}"))) },
        Protection { algorithm: Aes128, ..protection(Some(&format!("1{a32}")), Some(&format!("2{a32}"))) },
    ];
    for p in &distinct {
        assert_eq!(protect_and_reopen(p), (Ok(()), Some([None, Some(User), Some(Owner)])), "{:?}", p.algorithm);
    }
}

/// A one-page form: a text field and a check box (with appearance states).
fn form_fixture() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 6 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 250 180 270] /P 3 0 R /MK << /BC [0 0 0] >> >>",
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (ok) /V /Off /AS /Off /Rect [20 200 35 215] /P 3 0 R /AP << /N << /Yes 7 0 R /Off 7 0 R >> >> >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "<< /Length 0 >>\nstream\n\nendstream",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A value its field's font can't draw is kept, and the edit that drew it reports it in
/// `edit_notices` (the interface shows it, tools return it): not a later unrelated edit, not a
/// failed one, and not a value that can be drawn. The form (an inline AcroForm here) asks other
/// viewers to redraw it.
#[test]
fn a_value_its_font_cannot_draw_is_reported_by_the_edit_that_drew_it() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    let fill = |s: &mut Session, name: &str, v: FieldValue| s.apply(id, Edit::SetFieldValue { name: name.into(), value: v });
    fill(&mut s, "name", FieldValue::Text("张三".into())).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.form[0].value, ["张三"]);
    let n = &d.edit_notices;
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!((n[0].field.as_deref(), n[0].page, n[0].ch, n[0].redrawn_elsewhere), (Some("name"), 0, '张', true));
    assert!(n[0].to_string().contains("\"张\" (U+5F20)") && n[0].to_string().contains("other PDF viewers redraw"), "{}", n[0]);
    fill(&mut s, "ok", FieldValue::Check(true)).unwrap();
    assert!(s.get(id).unwrap().edit_notices.is_empty(), "an unrelated edit reports nothing");
    fill(&mut s, "name", FieldValue::Text("李四".into())).unwrap();
    assert_eq!(s.get(id).unwrap().edit_notices.len(), 1, "a new value is reported again");
    assert!(fill(&mut s, "missing", FieldValue::Text("x".into())).is_err());
    assert!(s.get(id).unwrap().edit_notices.is_empty(), "no stale notice after a failed edit");
    fill(&mut s, "name", FieldValue::Text("Ada".into())).unwrap();
    assert!(s.get(id).unwrap().edit_notices.is_empty());
    let saved = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
    assert!(pdfcraft_forms::need_appearances(&saved));
}

/// A comment with one character no bundled face has is reported with that character, not with the
/// first Korean one (which is drawn), until the character is gone.
#[test]
fn a_comment_with_a_character_no_font_has_is_reported_with_that_character() {
    if pdfcraft_fonts::subset::face().is_none() {
        return;
    }
    let (mut s, id) = session_with(1);
    let shape = Shape::TextBox { rect: [10.0, 200.0, 150.0, 240.0], font_size: 11.0 };
    s.apply(
        id,
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: "한글 ㈜ ABC".into(), author: "Ada".into() }),
    )
    .unwrap();
    let n = &s.get(id).unwrap().edit_notices;
    assert_eq!(n.iter().map(|n| (n.page, n.ch)).collect::<Vec<_>>(), [(0, '㈜')]);
    let err = s.apply(id, Edit::Flatten { comments: true, fields: false }).unwrap_err().to_string();
    assert!(err.contains("\"㈜\" (U+321C)") && err.contains("nothing was flattened"), "{err}");
    s.apply(id, Edit::SetAnnotationContents { page: 0, index: 0, text: "한글 ABC".into() }).unwrap();
    assert!(s.get(id).unwrap().edit_notices.is_empty());
}

#[test]
fn filling_a_form_shows_saves_and_undoes() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    assert_eq!(s.get(id).unwrap().form.len(), 2);
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Ada Lovelace".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "ok".into(), value: FieldValue::Check(true) }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.can_undo(), Some("Fill in ok"));
    assert_eq!(d.form[0].value, ["Ada Lovelace"]);
    assert_eq!(d.form[1].value, ["Yes"]);
    assert_eq!(page_texts(&s, id), ["Ada Lovelace"], "the new appearance shows the text");
    let err = s.apply(id, Edit::SetFieldValue { name: "missing".into(), value: FieldValue::Text("x".into()) }).unwrap_err();
    assert_eq!(err.to_string(), "there is no field named \"missing\"");
    s.apply(id, Edit::ResetForm { names: None }).unwrap();
    assert!(s.get(id).unwrap().form.iter().all(|f| f.value.is_empty()));
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().form[0].value, ["Ada Lovelace"]);
    let saved = s.save_bytes(id).unwrap();
    let mut s2 = Session::new();
    let id2 = s2.open("f.pdf", None, saved, None).unwrap();
    assert_eq!(s2.get(id2).unwrap().form[1].value, ["Yes"]);
}

#[test]
fn comment_edits_refresh_the_list_exactly_as_a_full_inspection_would() {
    let (mut s, id) = session_with(3);
    let add = |page: usize, shape: Shape, contents: &str| {
        Edit::AddAnnotation(NewAnnotation {
            page,
            shape,
            style: Style::default_for(&Shape::Rectangle { rect: [0.0; 4] }),
            contents: contents.into(),
            author: "Ada".into(),
        })
    };
    s.apply(id, add(0, Shape::Rectangle { rect: [10.0, 10.0, 60.0, 60.0] }, "box")).unwrap();
    s.apply(id, add(1, Shape::TextMarkup { kind: Markup::Highlight, quads: vec![[20.0, 170.0, 90.0, 170.0, 20.0, 150.0, 90.0, 150.0]] }, ""))
        .unwrap();
    s.apply(id, add(1, Shape::TextBox { rect: [10.0, 200.0, 150.0, 240.0], font_size: 11.0 }, "Text box")).unwrap();
    s.apply(id, add(2, Shape::Note { at: [100.0, 280.0], icon: NoteIcon::Comment }, "Sticky")).unwrap();
    s.apply(id, Edit::ReplyToAnnotation { page: 2, index: 0, text: "Reply".into(), author: "Bob".into() }).unwrap();
    s.apply(id, Edit::SetAnnotationStatus { page: 2, index: 0, state: ReviewState::Accepted, author: "Bob".into() }).unwrap();
    s.apply(id, Edit::MarkAnnotation { page: 2, index: 0, marked: true, author: "Bob".into() }).unwrap();
    s.apply(id, Edit::LockAnnotation { page: 1, index: 1, locked: true }).unwrap();
    s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }).unwrap();
    s.apply(id, Edit::DeleteAnnotation { page: 1, index: 0 }).unwrap();
    s.undo(id).unwrap();
    let d = s.get(id).unwrap();
    let full = pdfcraft_render::inspect(d.bytes.clone(), None).unwrap();
    assert_eq!(format!("{:?}", d.info.annotations), format!("{:?}", full.annotations));
    assert_eq!(d.info.file_size, full.file_size);
    assert_eq!(d.info.annotations.len(), 7);
    assert!(d.info.annotations.iter().any(|a| a.locked));
}

#[test]
fn form_edits_refresh_field_values_without_a_full_inspection() {
    let mut s = Session::new();
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Ada".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "ok".into(), value: FieldValue::Check(true) }).unwrap();
    let d = s.get(id).unwrap();
    let full = pdfcraft_render::inspect(d.bytes.clone(), None).unwrap();
    let values = |fs: &[pdfcraft_render::Field]| fs.iter().map(|f| (f.name.clone(), f.value.clone())).collect::<Vec<_>>();
    assert_eq!(values(&d.info.fields), values(&full.fields));
    assert_eq!(values(&d.info.fields), [("name".to_string(), Some("Ada".to_string())), ("ok".to_string(), Some("Yes".to_string()))]);
}

#[test]
fn form_refresh_keeps_first_value_when_field_names_repeat() {
    // Two widgets share one name; the refresh reads the first.
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R 6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (dup) /V (first) /Rect [20 250 180 270] /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (dup) /V (second) /Rect [20 220 180 240] /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /Rect [20 190 180 210] /P 3 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new();
    let id = s.open("dup.pdf", None, Arc::new(bytes), None).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "other".into(), value: FieldValue::Text("x".into()) }).unwrap();
    let dup = s.get(id).unwrap().info.fields.iter().find(|f| f.name == "dup").unwrap().value.clone();
    assert_eq!(dup.as_deref(), Some("first"));
}

#[test]
fn multiselect_choice_indices_stay_sorted_through_engine_save_and_reopen() {
    let (mut s, id) = session_with(1);
    s.apply(
        id,
        Edit::AddField {
            page: 0,
            rect: [20.0, 180.0, 180.0, 240.0],
            kind: NewField::List { options: vec!["Cheese".into(), "Ham".into(), "Olives".into()], multi: true },
            name: Some("toppings".into()),
        },
    )
    .unwrap();
    let chosen = vec!["Olives".to_string(), "Ham".to_string()];
    s.apply(id, Edit::SetFieldValue { name: "toppings".into(), value: FieldValue::Choice(chosen.clone()) }).unwrap();
    assert_eq!(s.get(id).unwrap().form[0].value, chosen, "the live engine keeps selection order");
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let all = pdfcraft_forms::fields(&cos);
    let list = all.iter().find(|field| field.name == "toppings").unwrap();
    let object = cos.get(list.obj);
    let indices = object.as_dict().unwrap().get(b"I").unwrap().as_array().unwrap();
    assert_eq!(indices.iter().map(|index| index.as_int().unwrap()).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(list.value, chosen, "sorted /I does not reorder /V");
    let reopened = s.open("reopened.pdf", None, saved, None).unwrap();
    assert_eq!(s.get(reopened).unwrap().form[0].value, chosen, "reopening keeps selection order");
}

#[test]
fn preparing_a_form_adds_renames_and_deletes_fields() {
    let (mut s, id) = session_with(1);
    assert!(s.get(id).unwrap().form.is_empty());
    let add = |kind: NewField, y: f64| Edit::AddField { page: 0, rect: [20.0, y, 180.0, y + 22.0], kind, name: None };
    s.apply(id, add(NewField::Text { multiline: false }, 250.0)).unwrap();
    s.apply(id, add(NewField::CheckBox, 200.0)).unwrap();
    s.apply(id, add(NewField::Text { multiline: false }, 150.0)).unwrap();
    let names = |s: &Session| s.get(id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&s), ["Text1", "Check Box1", "Text2"]);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add field"));
    let props = FieldProps { name: Some("email".into()), tooltip: Some("Your e-mail".into()), required: Some(true), ..Default::default() };
    s.apply(id, Edit::SetFieldProps { name: "Text2".into(), props: Box::new(props) }).unwrap();
    s.apply(id, Edit::DeleteField { name: "Check Box1".into() }).unwrap();
    assert_eq!(names(&s), ["Text1", "email"]);
    s.apply(id, Edit::SetFieldValue { name: "email".into(), value: FieldValue::Text("ada@example.org".into()) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let mut s2 = Session::new();
    let id2 = s2.open("f.pdf", None, saved, None).unwrap();
    let d = s2.get(id2).unwrap();
    assert_eq!(d.form.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Text1", "email"]);
    assert_eq!(d.form[1].value, ["ada@example.org"]);
    assert!(page_texts(&s2, id2).iter().any(|t| t.contains("ada@example.org")));
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert_eq!(names(&s), ["Text1", "Check Box1", "email"]);
}

/// One 612×300 page with the content stream `body`. Object 4 is Helvetica; `resources` is what
/// the page's /Resources holds.
fn one_line_page(resources: &str, body: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 300] >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /Resources << {resources} >> /Contents 5 0 R >>"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// Put a redaction mark over `needle` where page 1 shows it, as Find text and redact does.
fn mark_shown_text(s: &mut Session, id: DocId, needle: &str) {
    let doc = s.get(id).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), pdfcraft_render::RenderConfig::default());
    let text = r.render(RenderRequestFor::text(0)).text.expect("the page has text");
    let range = text.find(needle).pop().expect("the page shows the text");
    let info = &doc.info.pages[0];
    let quads = text.line_rects(range).into_iter().map(|v| pdfcraft_annot::rect_quad(info.view_rect_to_user(v).map(f64::from))).collect();
    let shape = Shape::Redact { quads, overlay: String::new(), look: Default::default() };
    let mark =
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() });
    s.apply(id, mark).unwrap();
}

/// Redaction removes text by the positions its own interpreter works out. Here the font and size
/// come from an ExtGState /Font entry (`gs`), which the renderer honours and the interpreter does
/// not model, so it places no glyph under the mark the user drew over the word as displayed: it
/// used to report success and leave the word in the file. The renderer is asked now, and the edit
/// is refused.
#[test]
fn redaction_is_refused_when_the_page_still_shows_text_under_a_mark() {
    let line = "Public words then SECRET42 and more";
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let by_gs = one_line_page("/ExtGState << /GS1 << /Type /ExtGState /Font [4 0 R 16] >> >>", &format!("BT /GS1 gs 20 150 Td ({line}) Tj ET"));
    let id = s.open("gs.pdf", None, Arc::new(by_gs), None).unwrap();
    mark_shown_text(&mut s, id, "SECRET42");
    let refused = s.apply(id, Edit::ApplyRedactions { pages: None });
    assert!(matches!(refused, Err(EditError::Redact(pdfcraft_redact::RedactError::Residue(n))) if n > 0), "{refused:?}");
    // Nothing was changed: the mark is still pending and the page still shows the line.
    assert_eq!(s.get(id).unwrap().redaction_marks(), 1);
    assert_eq!(page_texts(&s, id), [line]);

    // The same line with its font set by `Tf`: the mark is applied and the word is gone.
    let by_tf = one_line_page("/Font << /F1 4 0 R >>", &format!("BT /F1 16 Tf 20 150 Td ({line}) Tj ET"));
    let id = s.open("tf.pdf", None, Arc::new(by_tf), None).unwrap();
    mark_shown_text(&mut s, id, "SECRET42");
    s.apply(id, Edit::ApplyRedactions { pages: None }).unwrap();
    let shown = page_texts(&s, id).swap_remove(0);
    assert!(shown.starts_with("Public words then") && shown.ends_with("and more") && !shown.contains("SECRET42"), "{shown}");
}

#[test]
fn redaction_marks_apply_for_good_and_undo() {
    let (mut s, id) = session_with(2);
    // "Page 1" at 24 pt from x 20: the "1" starts near x 82.7 (Helvetica widths).
    let shape =
        Shape::Redact { quads: vec![pdfcraft_annot::rect_quad([80.0, 140.0, 100.0, 180.0])], overlay: String::new(), look: Default::default() };
    let mark =
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() });
    s.apply(id, mark).unwrap();
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add redaction mark"));
    assert_eq!(s.get(id).unwrap().redaction_marks(), 1);
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2"], "marking alone changes nothing");
    s.apply(id, Edit::ApplyRedactions { pages: None }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.can_undo(), d.redaction_marks()), (Some("Apply redactions"), 0));
    // An independent extractor (the renderer's) no longer finds the "1".
    assert_eq!(page_texts(&s, id), ["Page", "Page 2"]);
    let saved = s.save_bytes(id).unwrap();
    assert!(!saved.windows(8).any(|w| w == b"(Page 1)"), "a full rewrite: the old revision is gone");
    assert!(saved.windows(8).any(|w| w == b"(Page 2)"));
    let mut s2 = Session::new();
    let id2 = s2.open("r.pdf", None, saved, None).unwrap();
    assert_eq!(page_texts(&s2, id2), ["Page", "Page 2"]);
    s.undo(id).unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2"]);
    assert_eq!(s.apply(id, Edit::ClearRedactions).map(|_| s.get(id).unwrap().redaction_marks()), Ok(0));
    assert!(matches!(s.apply(id, Edit::ApplyRedactions { pages: None }), Err(EditError::Redact(_))));
}

#[test]
fn oversized_redaction_overlay_preserves_the_document_and_undo() {
    let (mut s, id) = session_with(1);
    let shape = Shape::Redact {
        quads: vec![pdfcraft_annot::rect_quad([0.0, 0.0, 16000.0, 1600.0])],
        overlay: "X".into(),
        look: pdfcraft_annot::OverlayLook { size: 2.0, repeat: true, ..Default::default() },
    };
    s.apply(
        id,
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Tester".into() }),
    )
    .unwrap();
    let before = s.get(id).unwrap().bytes.clone();
    assert!(matches!(s.apply(id, Edit::ApplyRedactions { pages: None }), Err(EditError::Redact(pdfcraft_redact::RedactError::OverlayLimit))));
    let doc = s.get(id).unwrap();
    assert_eq!(doc.bytes, before);
    assert_eq!(doc.redaction_marks(), 1);
    assert_eq!(doc.can_undo(), Some("Add redaction mark"));
    assert_eq!(page_texts(&s, id), ["Page 1"]);
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().redaction_marks(), 0);
    assert_eq!(page_texts(&s, id), ["Page 1"]);
}

/// #3046: a layer hidden in the Layers panel stays off on paper, as it is on screen; with the
/// layers untouched, the document's own configuration prints.
#[test]
fn printing_keeps_hidden_layers_hidden() {
    let content = b"/OC /A BDC 1 0 0 rg 10 10 80 80 re f EMC /OC /B BDC 0 1 0 rg 110 10 80 80 re f EMC";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /Order [5 0 R 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Properties << /A 5 0 R /B 6 0 R >> >> >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        b"<< /Type /OCG /Name (Layer A) >>".to_vec(),
        b"<< /Type /OCG /Name (Layer B) >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());

    // Red and green pixels on the first printed sheet.
    let printed = |s: &Session, id: DocId| {
        let bytes = s.print_pdf(id, &print::Settings { pages: vec![0], ..Default::default() }).unwrap();
        let mut out = Session::new();
        let printed = out.open("print.pdf", None, Arc::new(bytes), None).unwrap();
        let page = render_page(&out, printed);
        let px = page.rgba.as_chunks::<4>().0;
        let red = px.iter().filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60).count();
        let green = px.iter().filter(|p| p[1] > 200 && p[0] < 60 && p[2] < 60).count();
        (red, green)
    };
    let mut s = Session::new();
    let id = s.open("layers.pdf", None, Arc::new(pdf), None).unwrap();
    let (red, green) = printed(&s, id);
    assert!(red > 100 && green > 100, "untouched layers both print: {red} red, {green} green");
    let a = s.get(id).unwrap().info.layers.iter().position(|l| l.name == "Layer A").unwrap();
    assert!(s.set_layer_visible(id, a, false));
    let (red, green) = printed(&s, id);
    assert_eq!(red, 0, "Layer A was hidden, so it doesn't print");
    assert!(green > 100, "Layer B still prints: {green} green");
    assert!(s.set_layer_visible(id, a, true));
    let (red, _) = printed(&s, id);
    assert!(red > 100, "shown again, Layer A prints again: {red} red");
}

#[test]
fn printing_lays_out_sheets_that_render() {
    let (s, id) = session_with(5);
    let settings = print::Settings {
        pages: print::select_pages(5, Some("2-5"), &[], print::Subset::All, false).unwrap(),
        layout: print::Layout::multiple(2),
        ..Default::default()
    };
    let bytes = s.print_pdf(id, &settings).unwrap();
    let mut s2 = Session::new();
    let id2 = s2.open("print.pdf", None, Arc::new(bytes), None).unwrap();
    assert_eq!(s2.get(id2).unwrap().info.pages.len(), 2, "four pages, two per sheet");
    let texts = page_texts(&s2, id2);
    assert!(texts[0].contains("Page 2") && texts[0].contains("Page 3") && texts[1].contains("Page 5"), "{texts:?}");
    // Printing honours the permissions.
    let p =
        Protection { open_password: Some("pw".into()), permissions_password: Some("owner".into()), printing: Printing::None, ..Default::default() };
    let (mut s3, id3) = session_with(1);
    s3.apply(id3, Edit::Protect(p)).unwrap();
    let saved = s3.save_bytes(id3).unwrap();
    let mut s4 = Session::new();
    let id4 = s4.open("locked.pdf", None, saved, Some("pw")).unwrap();
    assert_eq!(s4.print_pdf(id4, &print::Settings { pages: vec![0], ..Default::default() }), Err(EditError::NotPermitted("printing")));
}

/// A one-page document whose red square is in a layer; `off` switches the layer off by default.
fn red_layer_pdf(off: bool) -> Vec<u8> {
    let content = "/OC /L1 BDC 1 0 0 rg 0 0 100 100 re f EMC";
    let off = if off { "/OFF [5 0 R] " } else { "" };
    format!(
        "%PDF-1.7\n\
         1 0 obj << /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << {off}/Order [5 0 R] >> >> >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /Properties << /L1 5 0 R >> >> >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /OCG /Name (Red) >> endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

/// Does the first page of `pdf` show any red when drawn?
fn first_page_has_red(pdf: Vec<u8>) -> bool {
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(pdf), pdfcraft_render::RenderConfig::default());
    let page = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 0.5, ..Default::default() });
    page.rgba.as_chunks::<4>().0.iter().any(|p| p[0] > 200 && p[1] < 60 && p[2] < 60)
}

#[test]
fn a_layer_that_is_off_does_not_print_and_one_that_is_on_does() {
    for (off, prints) in [(true, false), (false, true)] {
        let source = red_layer_pdf(off);
        assert_eq!(first_page_has_red(source.clone()), prints, "on screen (off: {off})");
        let mut s = Session::new();
        let id = s.open("layers.pdf", None, Arc::new(source), None).unwrap();
        let sheet = s.print_pdf(id, &print::Settings { pages: vec![0], ..Default::default() }).unwrap();
        assert_eq!(first_page_has_red(sheet), prints, "printed (layer off by default: {off})");
    }
}

#[test]
fn crop_and_duplicate_pages_show_in_the_viewer() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.can_undo(), Some("Crop page"));
    assert_eq!(d.info.pages[0].crop, [10.0, 20.0, 170.0, 260.0]);
    assert_eq!((d.info.pages[0].width, d.info.pages[0].height), (160.0, 240.0), "the viewer shows the cropped size");
    assert_eq!(d.page_boxes()[1][1], [0.0, 0.0, 200.0, 300.0]);
    s.apply(id, Edit::DuplicatePages { pages: vec![1], at: None }).unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2", "Page 2"]);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Duplicate page"));
}

#[test]
fn headers_footers_watermarks_and_backgrounds_show_update_and_remove() {
    let (mut s, id) = session_with(2);
    let mut hf = HeaderFooter::default();
    hf.text[4] = "Page <<1>> of <<n>> · <<yyyy-mm-dd>>".into();
    s.apply(id, Edit::AddHeaderFooter { pages: vec![0, 1], settings: hf.clone(), replace: false }).unwrap();
    // The session clock is 2023-11-14.
    assert_eq!(page_texts(&s, id)[1], "Page 2\nPage 2 of 2 · 2023-11-14");
    assert_eq!(s.get(id).unwrap().marks(), [MarkKind::HeaderFooter]);
    hf.text[4] = "Draft".into();
    s.apply(id, Edit::AddHeaderFooter { pages: vec![0, 1], settings: hf, replace: true }).unwrap();
    assert_eq!(page_texts(&s, id)[0], "Page 1\nDraft");
    s.apply(
        id,
        Edit::AddWatermark { pages: vec![0], settings: Watermark { text: "SECRET".into(), ..Watermark::default() }, file: None, replace: false },
    )
    .unwrap();
    s.apply(
        id,
        Edit::AddBackground {
            pages: vec![1],
            settings: Background { color: [1.0, 0.9, 0.9], opacity: 1.0, ..Background::default() },
            replace: false,
            file: None,
        },
    )
    .unwrap();
    assert_eq!(s.get(id).unwrap().marks().len(), 3);
    assert!(page_texts(&s, id)[0].contains("SECRET"));
    s.apply(id, Edit::RemoveMarks { kind: MarkKind::HeaderFooter }).unwrap();
    s.apply(id, Edit::RemoveMarks { kind: MarkKind::Watermark }).unwrap();
    s.apply(id, Edit::RemoveMarks { kind: MarkKind::Background }).unwrap();
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2"]);
    assert!(s.get(id).unwrap().marks().is_empty());
    assert!(matches!(s.apply(id, Edit::RemoveMarks { kind: MarkKind::Watermark }), Err(EditError::Edit(_))));
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Remove background"));
}

#[test]
fn marker_indexes_match_after_open_and_save_when_requested() {
    let (mut source, source_id) = session_with(1);
    let mut header = HeaderFooter::default();
    header.text[0] = "Header".into();
    source.apply(source_id, Edit::AddHeaderFooter { pages: vec![0], settings: header, replace: false }).unwrap();
    source
        .apply(
            source_id,
            Edit::AddWatermark { pages: vec![0], settings: Watermark { text: "Draft".into(), ..Watermark::default() }, file: None, replace: false },
        )
        .unwrap();
    source
        .apply(
            source_id,
            Edit::AddBackground {
                pages: vec![0],
                settings: Background { color: [0.9, 0.9, 1.0], opacity: 1.0, ..Background::default() },
                replace: false,
                file: None,
            },
        )
        .unwrap();
    source
        .apply(
            source_id,
            Edit::AddText { page: 0, text: AddedText { rect: [20.0, 250.0, 180.0, 280.0], text: "Added note".into(), ..Default::default() } },
        )
        .unwrap();

    let bytes = source.save_bytes(source_id).unwrap();
    let reference = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
    let expected_marks = pdfcraft_edit::marks_present(&reference);
    let expected_added = pdfcraft_edit::list_added(&reference);
    source.mark_saved(source_id, bytes.clone(), None).unwrap();
    let refreshed = source.get(source_id).unwrap();
    assert_eq!(refreshed.marks(), expected_marks);
    assert_eq!(refreshed.added(), expected_added);
    let mut reopened = Session::new();
    let reopened_id = reopened.open("marked.pdf", None, bytes, None).unwrap();
    let opened = reopened.get(reopened_id).unwrap();
    assert_eq!(opened.marks(), expected_marks);
    assert_eq!(opened.added(), expected_added);
    assert_eq!(opened.marks().len(), 3);
    assert!(opened.marks().contains(&MarkKind::HeaderFooter));
    assert!(opened.marks().contains(&MarkKind::Watermark));
    assert!(opened.marks().contains(&MarkKind::Background));
    assert_eq!(opened.added().len(), 1);
}

#[test]
fn secondary_indexes_load_once_and_follow_edit_scopes() {
    reset_secondary_scan_counts();
    let (mut session, id) = session_with(1);
    assert_eq!(secondary_scan_counts(), (0, 0), "open does not scan markers or links");

    {
        let doc = session.get(id).unwrap();
        assert!(doc.marks().is_empty());
        assert!(doc.added().is_empty());
        assert!(doc.added().is_empty());
        assert_eq!(secondary_scan_counts(), (1, 0), "marks and added content share one scan");
        assert!(doc.links().is_empty());
        assert!(doc.links().is_empty());
        assert_eq!(secondary_scan_counts(), (1, 1), "repeated reads reuse the link list");
    }

    session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Changed".into() }).unwrap();
    assert!(session.get(id).unwrap().links().is_empty());
    assert!(session.get(id).unwrap().marks().is_empty());
    assert_eq!(secondary_scan_counts(), (1, 1), "metadata does not invalidate either index");

    session.apply(id, rect_comment(0, [20.0, 20.0, 60.0, 60.0])).unwrap();
    assert!(session.get(id).unwrap().links().is_empty());
    assert_eq!(secondary_scan_counts(), (1, 2), "comment edits invalidate the annotation-position link index");

    session
        .apply(
            id,
            Edit::AddLink {
                page: 0,
                rect: [10.0, 10.0, 80.0, 30.0],
                action: LinkAction::Uri("https://example.org".into()),
                style: LinkStyle::default(),
            },
        )
        .unwrap();
    assert_eq!(secondary_scan_counts(), (1, 2), "a link edit invalidates only the link list");
    assert_eq!(session.get(id).unwrap().links()[0].index, 1, "link indexes include earlier annotations");
    assert_eq!(secondary_scan_counts(), (1, 3));
    session.undo(id).unwrap();
    assert_eq!(session.get(id).unwrap().links().len(), 0);
    assert_eq!(secondary_scan_counts(), (1, 4), "undo rebuilds the link list once");
    session.redo(id).unwrap();
    assert_eq!(session.get(id).unwrap().links()[0].index, 1);
    assert_eq!(secondary_scan_counts(), (1, 5), "redo rebuilds the link list once");
    session.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    assert_eq!(session.get(id).unwrap().links()[0].index, 0, "deleting an earlier annotation shifts link indexes");
    assert_eq!(secondary_scan_counts(), (1, 6), "comment deletion rebuilds annotation-position indexes");

    session
        .apply(id, Edit::AddText { page: 0, text: AddedText { rect: [20.0, 250.0, 100.0, 280.0], text: "Added".into(), ..Default::default() } })
        .unwrap();
    assert_eq!(secondary_scan_counts(), (1, 6), "content edits defer rebuilding until a marker getter is used");
    assert_eq!(session.get(id).unwrap().added().len(), 1);
    assert_eq!(session.get(id).unwrap().links().len(), 1);
    assert_eq!(secondary_scan_counts(), (2, 6), "content edits preserve the link cache");

    let mut header = HeaderFooter::default();
    header.text[0] = "Header".into();
    session.apply(id, Edit::AddHeaderFooter { pages: vec![0], settings: header, replace: false }).unwrap();
    assert_eq!(session.get(id).unwrap().marks(), [MarkKind::HeaderFooter]);
    assert_eq!(secondary_scan_counts(), (3, 6));
    session.undo(id).unwrap();
    assert!(session.get(id).unwrap().marks().is_empty());
    assert_eq!(secondary_scan_counts(), (4, 6), "undo invalidates marker state");
    session.undo(id).unwrap();
    assert!(session.get(id).unwrap().added().is_empty());
    assert_eq!(secondary_scan_counts(), (5, 6), "undo of added content invalidates marker state");
    session.redo(id).unwrap();
    assert_eq!(session.get(id).unwrap().added().len(), 1);
    assert_eq!(secondary_scan_counts(), (6, 6), "redo of added content rebuilds once");
    session.redo(id).unwrap();
    assert_eq!(session.get(id).unwrap().marks(), [MarkKind::HeaderFooter]);
    assert_eq!(secondary_scan_counts(), (7, 6), "redo of marks rebuilds once");
}

#[test]
fn export_images_and_text_follow_the_working_file() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    let doc = s.get(id).unwrap();
    let mut ex = export::Exporter::new(doc);
    let png = ex.png(1, 144.0).unwrap();
    assert_eq!(&png[1..4], b"PNG");
    // 200×300 pt rotated → 300×200 pt at 2 px/pt.
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!((w, h), (600, 400));
    assert_eq!(ex.text_of(&[0, 1]).unwrap(), "Page 1\n\u{c}Page 2\n");
    assert!(ex.png(5, 72.0).is_err());
}

#[test]
fn create_and_reduce() {
    let mut s = Session::new();
    let blank = s.create_blank(612.0, 792.0, 2).unwrap();
    let id = s.open_new("Untitled.pdf", blank).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages.len(), 2);
    let text = s.create_from_text("notes", "hello\nworld").unwrap();
    let t = s.open_new("notes.pdf", text).unwrap();
    assert_eq!(page_texts(&s, t), ["hello\nworld"]);
    // A file with the same page imported twice shares nothing until reduced.
    let (mut s2, id2) = session_with(1);
    let src = Arc::new(fixture(1));
    s2.apply(
        id2,
        Edit::InsertPagesFrom {
            name: "x".into(),
            bytes: src.clone(),
            pages: None,
            at: 1,
            field_conflicts: pdfcraft_organize::FieldConflicts::Rename,
        },
    )
    .unwrap();
    let full = s2.save_full_bytes(id2).unwrap();
    let (reduced, _) = s2.reduced_bytes(id2).unwrap();
    assert!(reduced.len() <= full.len(), "{} > {}", reduced.len(), full.len());
    let mut s3 = Session::new();
    let r = s3.open("r.pdf", None, reduced, None).unwrap();
    assert_eq!(page_texts(&s3, r), ["Page 1", "Page 1"]);
}

#[test]
fn an_optimize_job_reports_its_stages_and_can_be_cancelled() {
    use crate::optimizer::OptimizeStage;
    let (s, id) = session_with(2);
    let settings = optimize::Settings::default();
    let mut stages = Vec::new();
    let (bytes, _) = s
        .optimize_job(id, &settings, &[])
        .unwrap()
        .run(|st| {
            stages.push(st);
            true
        })
        .unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert_eq!(stages.first(), Some(&OptimizeStage::Discarding));
    assert_eq!(&stages[stages.len() - 3..], [OptimizeStage::CleaningUp, OptimizeStage::Merging, OptimizeStage::Writing]);
    let fractions: Vec<f32> = stages.iter().map(|st| st.fraction()).collect();
    assert!(fractions.windows(2).all(|w| w[0] <= w[1]), "the bar never goes back: {fractions:?}");
    assert!(fractions.iter().all(|f| (0.0..=1.0).contains(f)));
    assert_eq!(
        OptimizeStage::Images { done: 0, total: 0 }.fraction(),
        OptimizeStage::Images { done: 5, total: 5 }.fraction(),
        "no images: no division by zero"
    );

    // Cancelled at the merge: nothing is written, the open document is untouched.
    let before = s.get(id).unwrap().bytes.clone();
    let r = s.optimize_job(id, &settings, &[]).unwrap().run(|st| st != OptimizeStage::Merging);
    assert!(matches!(r, Err(EditError::Cancelled)), "{r:?}");
    assert_eq!(s.get(id).unwrap().bytes, before);
}

#[test]
fn flattening_keeps_the_look_and_drops_the_objects() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Ada".into()) }).unwrap();
    s.apply(id, rect_comment(0, [80.0, 80.0, 120.0, 120.0])).unwrap();
    let red_before = pixel(&s, id, 0, 100, 100);
    s.apply(id, Edit::Flatten { comments: true, fields: true }).unwrap();
    let d = s.get(id).unwrap();
    assert!(d.info.annotations.is_empty() && d.form.is_empty(), "no comments or fields remain");
    assert_eq!(pixel(&s, id, 0, 100, 100), red_before, "the rectangle is now page content");
    assert_eq!(page_texts(&s, id), ["Ada"], "the field's text is now page content");
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().form.len(), 2);
}

fn fill_item(shape: Shape, contents: &str) -> Edit {
    let style = Style::default_for(&shape);
    Edit::AddAnnotation(NewAnnotation { page: 0, shape, style, contents: contents.into(), author: "Ada".into() })
}

fn comment_text(s: &Session, id: DocId) -> Vec<String> {
    let mut t: Vec<String> = s.get(id).unwrap().info.annotations.iter().map(|a| a.contents.clone().unwrap_or_default()).collect();
    t.sort();
    t
}

#[test]
fn flattening_fill_and_sign_keeps_other_comments_fields_and_undoes() {
    let (mut s, id) = session_with(1);
    s.apply(id, fill_item(Shape::Typewriter { rect: [20.0, 200.0, 120.0, 220.0], font_size: 10.0 }, "Hello")).unwrap();
    s.apply(id, fill_item(Shape::Mark { rect: [140.0, 200.0, 160.0, 220.0], mark: FillMark::Check }, "")).unwrap();
    s.apply(id, fill_item(Shape::Signature { strokes: vec![vec![[10.0, 40.0], [40.0, 70.0], [70.0, 40.0]]] }, "")).unwrap();
    s.apply(id, fill_item(Shape::TypedSignature { rect: [90.0, 40.0, 150.0, 70.0], contours: vec![vec![[0.1, 0.2], [0.5, 0.9], [0.9, 0.2]]] }, ""))
        .unwrap();
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 8, 8);
        enc.set_color(png::ColorType::Rgba);
        let pixel = [40u8, 60, 80, 200];
        enc.write_header().unwrap().write_image_data(&pixel.repeat(64)).unwrap();
    }
    let image = SignatureImage::from_bytes(&png).unwrap();
    let info = s.get(id).unwrap().info.pages[0].clone();
    s.apply(id, image.edit(0, &info, [20.0, 120.0], false, "Ada").unwrap()).unwrap();
    s.apply(id, fill_item(Shape::TextMarkup { kind: Markup::Highlight, quads: vec![[20.0, 280.0, 80.0, 280.0, 20.0, 270.0, 80.0, 270.0]] }, "keep"))
        .unwrap();
    s.apply(id, fill_item(Shape::TextBox { rect: [20.0, 150.0, 120.0, 180.0], font_size: 12.0 }, "Note")).unwrap();
    s.apply(id, Edit::AddField { page: 0, rect: [20.0, 230.0, 120.0, 250.0], kind: NewField::Text { multiline: false }, name: Some("email".into()) })
        .unwrap();

    s.apply(id, Edit::FlattenFillSign).unwrap();
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Flatten Fill & Sign"));
    assert_eq!(comment_text(&s, id), ["Note", "keep"]);
    assert_eq!(s.get(id).unwrap().form.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["email"]);
    s.undo(id).unwrap();
    assert!(comment_text(&s, id).contains(&"Hello".to_string()), "undo restores the typewriter");

    s.apply(id, Edit::FlattenFillSign).unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved.clone(), None).unwrap();
    let mut again = Session::new();
    let id2 = again.open("saved.pdf", None, saved, None).unwrap();
    assert_eq!(comment_text(&again, id2), ["Note", "keep"]);
    assert_eq!(again.get(id2).unwrap().form.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["email"]);
}

#[test]
fn flattening_fill_and_sign_does_nothing_when_there_are_none() {
    let (mut s, id) = session_with(1);
    s.apply(id, fill_item(Shape::TextMarkup { kind: Markup::Highlight, quads: vec![[20.0, 200.0, 80.0, 200.0, 20.0, 190.0, 80.0, 190.0]] }, "keep"))
        .unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    assert!(!s.get(id).unwrap().dirty);
    s.apply(id, Edit::FlattenFillSign).unwrap();
    assert!(!s.get(id).unwrap().dirty, "nothing was baked in, so the document stays saved");
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add highlight"), "no undo step for a flatten that changed nothing");
    assert_eq!(comment_text(&s, id), ["keep"]);
}

#[test]
fn flattening_fill_and_sign_is_refused_without_permission_to_change() {
    let (mut s, id) = session_with(1);
    s.apply(id, fill_item(Shape::Typewriter { rect: [20.0, 200.0, 120.0, 220.0], font_size: 10.0 }, "Hello")).unwrap();
    let p = Protection { printing: Printing::Low, changes: Changes::CommentFillSign, copy: false, ..protection(None, Some("boss")) };
    s.apply(id, Edit::Protect(p)).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let mut other = Session::new();
    let id2 = other.open("locked.pdf", None, saved, None).unwrap();
    let before = other.get(id2).unwrap().bytes.clone();
    assert_eq!(other.apply(id2, Edit::FlattenFillSign), Err(EditError::NotPermitted("changes to the document")));
    assert_eq!(other.get(id2).unwrap().bytes, before);
    assert!(!other.get(id2).unwrap().dirty);
    assert!(comment_text(&other, id2).contains(&"Hello".to_string()));
}

#[test]
fn flattening_fill_and_sign_on_a_signed_file_stays_incremental() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let opts = SignOptions { page: 0, rect: Some([20.0, 20.0, 160.0, 50.0]), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    s.mark_signed(id, signed.clone(), None).unwrap();
    s.apply(id, fill_item(Shape::Typewriter { rect: [20.0, 200.0, 120.0, 220.0], font_size: 10.0 }, "Hello")).unwrap();
    s.apply(id, Edit::FlattenFillSign).unwrap();
    let saved = s.save_bytes(id).unwrap();
    assert!(saved.starts_with(signed.as_ref()), "the signature's bytes stay an incremental update");
    assert!(!comment_text(&s, id).contains(&"Hello".to_string()));
}

#[test]
fn flattening_fill_and_sign_reopens_an_encrypted_file() {
    let (mut s, id) = session_with(1);
    s.apply(id, fill_item(Shape::Typewriter { rect: [20.0, 200.0, 120.0, 220.0], font_size: 10.0 }, "Hello")).unwrap();
    s.apply(id, Edit::Protect(protection(Some("secret"), None))).unwrap();
    s.apply(id, Edit::FlattenFillSign).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let mut again = Session::new();
    assert!(again.open("p.pdf", None, saved.clone(), None).is_err());
    let id2 = again.open("p.pdf", None, saved, Some("secret")).unwrap();
    assert!(!comment_text(&again, id2).contains(&"Hello".to_string()));
}

#[test]
fn pages_export_as_png_jpeg_and_tiff() {
    use crate::export::{Exporter, ImageFormat};
    let (s, id) = session_with(1);
    let mut ex = Exporter::new(s.get(id).unwrap());
    let png = ex.image(0, 72.0, ImageFormat::Png).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    let jpg = ex.image(0, 72.0, ImageFormat::Jpeg { quality: 85 }).unwrap();
    let decoded = image::load_from_memory_with_format(&jpg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (200, 300), "the page at 72 dpi");
    let corner = decoded.to_rgb8().get_pixel(2, 2).0;
    assert!(corner.iter().all(|c| *c > 240), "white paper, not black: {corner:?}");
    let tif = ex.image(0, 144.0, ImageFormat::Tiff).unwrap();
    let decoded = image::load_from_memory_with_format(&tif, image::ImageFormat::Tiff).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (400, 600));
    let mut tags = tiff::decoder::Decoder::new(std::io::Cursor::new(&tif)).unwrap();
    let compression = tags.get_tag_u32(tiff::tags::Tag::Compression).unwrap();
    let predictor = tags.get_tag_u32(tiff::tags::Tag::Predictor).unwrap();
    assert_eq!((compression, predictor), (5, 1), "LZW, without a predictor");
}

/// A TIFF's resolution unit (2 = inch) and its horizontal and vertical resolution.
fn tiff_resolution(bytes: &[u8]) -> (u32, f64, f64) {
    use tiff::{decoder::ifd::Value, tags::Tag};
    let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(bytes)).unwrap();
    let mut res = |tag| match d.get_tag(tag).unwrap() {
        Value::Rational(n, d) => f64::from(n) / f64::from(d),
        v => panic!("{tag:?} is {v:?}"),
    };
    let (x, y) = (res(Tag::XResolution), res(Tag::YResolution));
    (d.get_tag_u32(Tag::ResolutionUnit).unwrap(), x, y)
}

/// An exported TIFF or JPEG says the resolution it was drawn at, so other programs show and print it
/// at the page's size. A TIFF said 1 × 1 with no unit, and a JPEG said nothing.
#[test]
fn exported_pages_record_the_resolution_they_were_drawn_at() {
    use crate::export::{Exporter, ImageFormat};
    let (s, id) = session_with(1);
    let mut ex = Exporter::new(s.get(id).unwrap());
    assert_eq!(tiff_resolution(&ex.image(0, 144.0, ImageFormat::Tiff).unwrap()), (2, 144.0, 144.0));
    let jpg = ex.image(0, 144.0, ImageFormat::Jpeg { quality: 85 }).unwrap();
    assert_eq!(&jpg[6..11], b"JFIF\0");
    assert_eq!(jpg[13..18], [1, 0, 144, 0, 144], "JFIF density in dots per inch");
    // pHYs counts pixels per metre: 72 dpi would read back as 72.009, and a page made from the PNG
    // (doc_create from images) would come out 0.01% small.
    let png = ex.image(0, 72.0, ImageFormat::Png).unwrap();
    assert!(png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap().info().pixel_dims.is_none(), "a PNG states no resolution");

    // A page too large for the renderer at the asked resolution says the one it was drawn at.
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let bytes = s.create_blank(14_400.0, 792.0, 1).unwrap();
    let id = s.open("wide.pdf", None, bytes, None).unwrap();
    let mut ex = Exporter::new(s.get(id).unwrap());
    let used = ex.dpi_used(0, 600.0);
    let (unit, x, y) = tiff_resolution(&ex.image(0, 600.0, ImageFormat::Tiff).unwrap());
    assert!(unit == 2 && (x - used).abs() < 0.01 && (y - used).abs() < 0.01, "{x} × {y}, drawn at {used}");
}

#[test]
fn added_text_and_images_render_and_stay_editable() {
    let (mut s, id) = session_with(1);
    let text = AddedText { rect: [20.0, 250.0, 180.0, 280.0], text: "Added note".into(), size: 12.0, ..AddedText::default() };
    s.apply(id, Edit::AddText { page: 0, text: text.clone() }).unwrap();
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add text"));
    assert!(page_texts(&s, id)[0].contains("Added note"), "the renderer's extractor sees page content");
    // A PNG, centred at its natural size.
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 20, 10);
        enc.set_color(png::ColorType::Rgb);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[0u8; 600]).unwrap();
    }
    s.apply(id, Edit::AddImage { page: 0, rect: None, name: "dot.png".into(), bytes: Arc::new(png) }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.added().len(), 2);
    assert_eq!(d.added()[1].content.rect(), [90.0, 145.0, 110.0, 155.0], "20×10 px at 72 dpi, centred on 200×300");
    let moved = d.added()[0].content.with_rect([30.0, 100.0, 190.0, 130.0]);
    s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: moved }).unwrap();
    assert_eq!(s.get(id).unwrap().added()[0].content.rect()[3], 130.0);
    s.apply(id, Edit::DeleteContent { page: 0, index: 1 }).unwrap();
    assert_eq!(s.get(id).unwrap().added().len(), 1);
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().added().len(), 2);
}

#[test]
fn added_images_rotate_flip_and_crop_as_drawn() {
    // A 20×10 image: left half red, right half blue.
    let mut px = Vec::new();
    for _y in 0..10 {
        for x in 0..20 {
            px.extend_from_slice(if x < 10 { &[255, 0, 0] } else { &[0, 0, 255] });
        }
    }
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 20, 10);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&px).unwrap();
    }
    let (mut s, id) = session_with(1);
    // A 100×100 box at (50, 100) on the 200×300 page.
    s.apply(id, Edit::AddImage { page: 0, rect: Some([50.0, 100.0, 150.0, 200.0]), name: "rb.png".into(), bytes: Arc::new(png) }).unwrap();
    let colour_at = |s: &Session, x: u32, y_from_top: u32| -> [u8; 3] {
        let doc = s.get(id).unwrap();
        let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), Default::default());
        let out = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
        let i = ((y_from_top * out.width + x) * 4) as usize;
        [out.rgba[i], out.rgba[i + 1], out.rgba[i + 2]]
    };
    let red = |c: [u8; 3]| c[0] > 200 && c[2] < 60;
    let blue = |c: [u8; 3]| c[2] > 200 && c[0] < 60;
    // Display y 100–200 is rows 100–200 from the top on a 300 pt page.
    assert!(red(colour_at(&s, 70, 150)) && blue(colour_at(&s, 130, 150)), "as placed: red left, blue right");
    let item = |s: &Session| s.get(id).unwrap().added()[0].content.clone();
    let AddedContent::Image(mut img) = item(&s) else { panic!() };
    img.rotation = 1;
    s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Image(img.clone()) }).unwrap();
    assert!(red(colour_at(&s, 100, 180)) && blue(colour_at(&s, 100, 120)), "a quarter turn left: red at the bottom");
    img.rotation = 0;
    img.flip_h = true;
    s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Image(img.clone()) }).unwrap();
    assert!(blue(colour_at(&s, 70, 150)) && red(colour_at(&s, 130, 150)), "flipped");
    img.flip_h = false;
    img.crop = [0.0, 0.0, 0.5, 0.0];
    s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Image(img) }).unwrap();
    assert!(red(colour_at(&s, 130, 150)), "the right half cropped away: red fills the box");
}

#[test]
fn reload_reads_the_new_file_into_the_same_document() {
    let (mut s, id) = session_with(2);
    let other = s.open("other.pdf", None, Arc::new(fixture(1)), None).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let before = s.get(id).unwrap().edit_generation();
    s.reload(id, Arc::new(fixture(3))).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.id, d.name.as_str()), (id, "fixture.pdf"), "same document, same name");
    assert_eq!(page_texts(&s, id), ["Page 1", "Page 2", "Page 3"], "the new version");
    assert!(!d.dirty && d.can_undo().is_none(), "nothing unsaved, nothing to undo");
    assert!(d.edit_generation() > before, "caches keyed by the generation see a change");
    assert_eq!(s.docs().iter().map(|d| d.id).collect::<Vec<_>>(), [id, other], "no new tab, same order");
    // A file that isn't a PDF (yet) leaves the document as it was.
    assert!(s.reload(id, Arc::new(b"%PDF-1.7 half written".to_vec())).is_err());
    assert_eq!(page_texts(&s, id).len(), 3);
    assert_eq!(s.docs().len(), 2);
}

#[test]
fn revert_goes_back_to_the_saved_version() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.apply(id, Edit::InsertBlankPage { at: 0, width: 200.0, height: 300.0 }).unwrap();
    assert!(s.get(id).unwrap().dirty);
    s.revert(id).unwrap();
    let d = s.get(id).unwrap();
    assert!(!d.dirty && d.can_undo().is_none() && d.can_redo().is_none());
    assert_eq!(page_texts(&s, id), ["Page 2"], "the saved state, not the opened one");
    assert_eq!(d.info.pages[0].rotation, 0);
}

#[test]
fn split_by_size_and_bookmarks_and_page_filters() {
    let (mut s, id) = session_with(6);
    // Every page alone is a few hundred bytes: a limit of about two pages gives three parts.
    let one = s.split(id, &pdfcraft_organize::SplitBy::PageCount(1)).unwrap()[0].2.len();
    let parts = s.split_by_size(id, one * 2 + one / 2).unwrap();
    assert!(parts.len() >= 2 && parts.len() <= 6, "{}", parts.len());
    assert_eq!(parts.last().unwrap().1, 6, "every page is in a part");
    assert_eq!(s.split_by_size(id, 1).unwrap().len(), 6, "pages larger than the limit stand alone");
    // Top-level bookmarks name the parts.
    s.apply(id, Edit::AddBookmark { parent: vec![], index: 0, title: "Intro".into(), page: 0 }).unwrap();
    s.apply(id, Edit::AddBookmark { parent: vec![], index: 1, title: "Results".into(), page: 3 }).unwrap();
    assert_eq!(s.bookmark_splits(id), [(0, "Intro".to_string()), (3, "Results".to_string())]);
    // Filters: page numbers 2, 4, 6 are even.
    let info = &s.get(id).unwrap().info;
    let all: Vec<usize> = (0..6).collect();
    assert_eq!(filter_pages(info, &all, PageParity::Even, PageOrientation::Both), [1, 3, 5]);
    assert_eq!(filter_pages(info, &all, PageParity::Odd, PageOrientation::Landscape), Vec::<usize>::new());
    assert_eq!(filter_pages(info, &all, PageParity::Odd, PageOrientation::Portrait), [0, 2, 4]);
}

#[test]
fn links_from_urls_and_link_edits() {
    // One page whose text contains a web address.
    let mut objs: Vec<Vec<u8>> =
        vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), b"<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 300 200] >>".to_vec()];
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    objs.push(b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_vec());
    let body = b"BT /F1 12 Tf 20 100 Td (Visit www.example.org today) Tj ET";
    objs.push([format!("<< /Length {} >>\nstream\n", body.len()).into_bytes(), body.to_vec(), b"\nendstream".to_vec()].concat());
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new();
    let id = s.open("u.pdf", None, Arc::new(out), None).unwrap();
    let found = s.find_urls(id);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].2, "http://www.example.org");
    s.apply(id, Edit::AddLinks { links: found, style: LinkStyle::default() }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.links().len(), 1);
    assert_eq!(d.info.links.len(), 1, "the viewer follows it");
    assert!(s.find_urls(id).is_empty(), "already linked");
    // Remove all links and undo.
    s.apply(id, Edit::RemoveLinks { pages: None }).unwrap();
    assert!(s.get(id).unwrap().links().is_empty());
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Remove all links"));
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().links().len(), 1);
    // Link Properties and delete.
    let l = s.get(id).unwrap().links()[0].clone();
    s.apply(id, Edit::SetLink { page: 0, index: l.index, rect: None, action: Some(LinkAction::Page(0)), style: None }).unwrap();
    assert_eq!(s.get(id).unwrap().links()[0].action, LinkAction::Page(0));
    s.apply(id, Edit::DeleteLink { page: 0, index: l.index }).unwrap();
    assert!(s.get(id).unwrap().links().is_empty());
    assert!(s.apply(id, Edit::RemoveLinks { pages: None }).is_err(), "nothing left to remove");
}

#[test]
fn appearance_only_edit_preserves_gotor_action_semantics() {
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [10 10 80 30] /A << /S /GoToR /F (target.pdf) /D [2 /FitH 180] /NewWindow true >> >>".to_vec(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());

    let mut session = Session::new();
    let id = session.open("source.pdf", Some("/docs/source.pdf".into()), Arc::new(bytes), None).unwrap();
    let before = session.get(id).unwrap().info.links[0].target.clone();
    let mut style = session.get(id).unwrap().links()[0].style;
    style.visible = true;
    style.width = 2.0;
    session.apply(id, Edit::SetLink { page: 0, index: 0, rect: None, action: None, style: Some(style) }).unwrap();

    let after = &session.get(id).unwrap().info.links[0].target;
    assert_eq!(*after, before, "the GoToR file, destination and /NewWindow hint must remain unchanged");
    assert_eq!(session.get(id).unwrap().links()[0].style, style, "the appearance edit is applied");
}

#[test]
fn comments_lock_take_checkmarks_hide_and_summarize() {
    let (mut s, id) = session_with(2);
    s.apply(id, rect_comment(1, [80.0, 80.0, 120.0, 120.0])).unwrap();
    s.apply(id, Edit::ReplyToAnnotation { page: 1, index: 0, text: "Agreed".into(), author: "Ada".into() }).unwrap();
    s.apply(id, Edit::LockAnnotation { page: 1, index: 0, locked: true }).unwrap();
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Lock comment"));
    assert!(s.get(id).unwrap().info.annotations[0].locked);
    assert!(s.apply(id, Edit::MoveAnnotation { page: 1, index: 0, dx: 5.0, dy: 0.0 }).is_err(), "locked comments stay put");
    assert!(s.apply(id, Edit::DeleteAnnotation { page: 1, index: 0 }).is_err(), "and can't be deleted");
    s.apply(id, Edit::SetAnnotationContents { page: 1, index: 0, text: "Still editable".into() }).unwrap();
    s.apply(id, Edit::LockAnnotation { page: 1, index: 0, locked: false }).unwrap();
    s.apply(id, Edit::MoveAnnotation { page: 1, index: 0, dx: 5.0, dy: 0.0 }).unwrap();

    s.apply(id, Edit::MarkAnnotation { page: 1, index: 0, marked: true, author: "Ada".into() }).unwrap();
    let a = &s.get(id).unwrap().info.annotations;
    let mark = a.iter().find(|r| r.is_mark()).expect("a checkmark reply");
    assert_eq!(mark.state.as_deref(), Some("Marked"));

    // Hiding comments drops the rectangle but keeps the page.
    let px = pixel(&s, id, 1, 105, 100);
    assert!(px[0] > 200 && px[1] < 40, "drawn: {px:?}");
    assert!(s.set_hide_comments(id, true));
    assert!(!s.set_hide_comments(id, true));
    assert_eq!(pixel(&s, id, 1, 105, 100), [255, 255, 255, 255]);
    assert!(s.set_hide_comments(id, false));
    assert!(pixel(&s, id, 1, 105, 100)[1] < 40);

    let text = comment_summary("doc.pdf", &s.get(id).unwrap().info.annotations, SummarySort::Page);
    assert!(text.starts_with("Summary of Comments on doc.pdf"));
    assert!(text.contains("Page: 2\nNumber: 1  Author: Reviewer  Subject: Rectangle"), "{text}");
    assert!(text.contains("Still editable") && text.contains("    Agreed"), "{text}");
    assert!(!text.contains("Marked"), "checkmarks aren't listed: {text}");
    let pdf = s.summarize_comments(id, SummarySort::Author).unwrap();
    let n = s.open_new("summary.pdf", pdf).unwrap();
    assert!(!s.get(n).unwrap().info.pages.is_empty());
    assert_eq!(comment_summary("x", &[], SummarySort::Page), "Summary of Comments on x\n\nThis document has no comments.\n");
}

/// #820: the generated summary includes replies to replies, indented one level deeper.
#[test]
fn comment_summary_includes_replies_to_replies() {
    let (mut s, id) = session_with(1);
    s.apply(id, rect_comment(0, [40.0, 40.0, 90.0, 90.0])).unwrap();
    s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "FIRST_REPLY".into(), author: "A".into() }).unwrap();
    s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 1, text: "NESTED_REPLY".into(), author: "B".into() }).unwrap();
    let text = comment_summary("doc.pdf", &s.get(id).unwrap().info.annotations, SummarySort::Page);
    assert!(text.contains("FIRST_REPLY"), "{text}");
    assert!(text.contains("NESTED_REPLY"), "replies to replies are summarized: {text}");
    assert!(text.contains("        NESTED_REPLY"), "the nested reply is indented under its parent: {text}");
}

#[test]
fn reading_colors_set_and_invalidated() {
    let (mut s, id) = session_with(1);
    // Every open document holds a value; the default is Off.
    assert_eq!(s.reading_colors(id), Some(ReadingColors::default()));
    assert!(s.set_reading_colors(id, ReadingColors::WHITE_ON_BLACK));
    assert_eq!(s.reading_colors(id), Some(ReadingColors::WHITE_ON_BLACK));
    assert!(!s.set_reading_colors(id, ReadingColors::WHITE_ON_BLACK), "unchanged");
    assert!(s.set_reading_colors(id, ReadingColors::default()), "back to Off");
    assert_eq!(s.reading_colors(id), Some(ReadingColors::default()));
    // No such document.
    assert_eq!(s.reading_colors(DocId(u64::MAX)), None);
    assert!(!s.set_reading_colors(DocId(u64::MAX), ReadingColors::WHITE_ON_BLACK));
}

#[test]
fn signing_saving_trusting_and_commenting_afterwards() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    // After the test certificate's start date (2026-10-02).
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(2)), None).unwrap();
    assert!(s.get(id).unwrap().signatures.is_empty());
    let opts = SignOptions { page: 1, rect: Some([20.0, 20.0, 180.0, 60.0]), reason: Some("Approved".into()), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    s.mark_signed(id, signed, Some("/tmp/signed.pdf".into())).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.name, "signed.pdf");
    assert!(doc.is_signed() && !doc.dirty && doc.can_undo().is_none(), "signing can't be undone");
    let sig = &doc.signatures[0];
    assert_eq!((sig.status, sig.page, sig.date.as_deref()), (SignatureStatus::Unknown, Some(1), Some("D:20270115080000Z")));
    assert_eq!(s.save_full_bytes(id).unwrap_err(), EditError::Signed);
    // Trusting the signer makes it valid; a later comment is permitted.
    s.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    assert_eq!(s.get(id).unwrap().signatures[0].status, SignatureStatus::Valid);
    s.apply(id, rect_comment(0, [80.0, 80.0, 120.0, 120.0])).unwrap();
    let sig = &s.get(id).unwrap().signatures[0];
    let comments = sign::Modification::Allowed(vec![sign::kind::COMMENTS]);
    assert_eq!((sig.status, sig.modification.clone()), (SignatureStatus::Valid, comments));
    // Saving keeps the signature (incremental).
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    assert_eq!(s.get(id).unwrap().signatures[0].status, SignatureStatus::Valid);
    // Edits that would need a full rewrite are refused, and change nothing.
    let before = s.get(id).unwrap().can_undo().map(str::to_owned);
    assert!(matches!(s.apply(id, Edit::Sanitize), Err(EditError::SignedRewrite(_))));
    assert!(!s.get(id).unwrap().dirty && s.get(id).unwrap().can_undo().map(str::to_owned) == before);
}

#[test]
fn validated_signatures_without_layers_keep_their_appearance() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    // After the test certificate's start date (2026-10-02).
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let opts = SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    s.mark_signed(id, signed, None).unwrap();
    s.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    let doc = s.get(id).unwrap();
    let sig = &doc.signatures[0];
    assert_eq!(sig.status, SignatureStatus::Valid);
    // Our own flat appearance has no validation layers: nothing is substituted, and
    // the display copy carries no generated caption.
    let display = doc.display.clone();
    assert!(!display.windows(b"Signature valid".len()).any(|w| w == b"Signature valid"));
    // With nothing to draw, the display copy aliases the file exactly as before.
    assert!(Arc::ptr_eq(&doc.display, &doc.bytes));
}

#[test]
fn signed_pages_render_trust_save_and_reopen() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    // After the test certificate's start date (2026-10-02).
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let opts = SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    // The signed bytes open elsewhere too: validity is in the file, not the session.
    let mut t = Session::new().with_clock(|| 1_800_000_000);
    let tid = t.open("signed.pdf", None, signed.clone(), None).unwrap();
    assert!(t.get(tid).unwrap().signatures.iter().any(|x| x.signed && x.status == SignatureStatus::Unknown));
    s.mark_signed(id, signed, None).unwrap();
    // The signed page renders, from the file and from the display copy alike.
    for bytes in [s.get(id).unwrap().bytes.clone(), s.get(id).unwrap().display.clone()] {
        let mut renderer = pdfcraft_render::PageRenderer::new(bytes, s.get(id).unwrap().config.clone());
        let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
        assert!(rendered.error.is_none(), "{:?}", rendered.error);
        assert!(rendered.width > 0 && rendered.height > 0);
    }
    // Trusting the signer makes it valid; saving keeps it valid across sessions.
    s.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    assert_eq!(s.get(id).unwrap().signatures[0].status, SignatureStatus::Valid);
    let saved = s.save_bytes(id).unwrap();
    let mut u = Session::new().with_clock(|| 1_800_000_000);
    u.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    let uid = u.open("saved.pdf", None, saved.clone(), None).unwrap();
    assert_eq!(u.get(uid).unwrap().signatures[0].status, SignatureStatus::Valid);
}

#[test]
fn signed_documents_round_trip_behind_a_user_password() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    // After the test certificate's start date (2026-10-02).
    let mut doc = pdfcraft_cos::Document::open(Arc::new(fixture(1))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes128,
        user_password: "user",
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    let encrypted = Arc::new(pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());
    // Wrong passwords refuse; the right one signs, validates, saves and reopens.
    let mut e = Session::new().with_clock(|| 1_800_000_000);
    assert!(e.open("enc.pdf", None, encrypted.clone(), Some("wrong")).is_err(), "wrong passwords refuse");
    let eid = e.open("enc.pdf", None, encrypted, Some("user")).unwrap();
    let signed = e.sign(eid, &digital_id, SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() }).unwrap();
    e.mark_signed(eid, signed, None).unwrap();
    e.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    assert_eq!(e.get(eid).unwrap().signatures[0].status, SignatureStatus::Valid);
    let saved = e.save_bytes(eid).unwrap();
    let mut f = Session::new().with_clock(|| 1_800_000_000);
    f.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    assert!(f.open("enc-saved.pdf", None, saved.clone(), Some("wrong")).is_err());
    let fid = f.open("enc-saved.pdf", None, saved.clone(), Some("user")).unwrap();
    assert_eq!(f.get(fid).unwrap().signatures[0].status, SignatureStatus::Valid);
}

/// ByteRange placeholder values: fixed width, patched after writing.
const LAYERED_BR_MARK: [i64; 3] = [1_111_111_111, 2_222_222_222, 3_333_333_333];

/// A one-page file whose signature field carries a layered appearance on the
/// page (background, words, vector glyph, border, unverified caption): object
/// numbers 1 catalog, 2 pages, 3 page, 4 field, 5 AcroForm, 6 /N, 7 frame,
/// 8 background, 9 words, 10 glyph, 11 caption, 12 border, 13 Helvetica,
/// 14 page content. The field is unsigned: `sign_prepared` adds the value.
fn layered_signable_fixture() -> Vec<u8> {
    fn stream(bbox: &str, resources: &str, ops: &str) -> String {
        format!("<< /Type /XObject /Subtype /Form /BBox {bbox} /Length {} /Resources {resources} >>\nstream\n{ops}\nendstream", ops.len())
    }
    let helv = "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
    let objs = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 14 0 R /Resources << /Font << /F1 13 0 R >> >> /Annots [4 0 R] >>"
            .to_string(),
        "<< /FT /Sig /T (Signature1) /Subtype /Widget /Rect [10 10 110 60] /P 3 0 R /AP << /N 6 0 R >> >>".to_string(),
        "<< /Fields [4 0 R] /SigFlags 3 >>".to_string(),
        stream("[0 0 50 30]", "<< /XObject << /frame 7 0 R >> >>", "q /frame Do Q"),
        stream(
            "[0 0 50 30]",
            "<< /XObject << /bg 8 0 R /words 9 0 R /glyph 10 0 R /bd 12 0 R /cap 11 0 R >> >>",
            "q /bg Do /words Do /glyph Do /bd Do /cap Do Q",
        ),
        stream("[0 0 100 100]", "<< >>", "0 g 0 0 100 100 re f"),
        stream("[0 0 100 100]", helv, "BT /F1 10 Tf 5 50 Td (Signed by Test) Tj ET"),
        stream("[0 0 50 30]", "<< >>", "0.8 0.1 0.1 RG 3 w 5 5 m 20 5 l 12 22 l h S"),
        stream("[0 21 50 30]", helv, "BT /F1 9 Tf 2 22 Td (Signature Not Verified) Tj ET"),
        stream("[0 0 100 100]", "<< >>", "0 g 0 0 100 100 re f"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Length 44 >>\nstream\nBT /F1 14 Tf 20 150 Td (Contract text) Tj ET\nendstream".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (k, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", k + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objs.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for o in &offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", objs.len() + 1).as_bytes());
    out
}

/// Whether `haystack` holds `needle`.
fn bytes_has(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Sign `doc`, whose field already carries its layered appearance, without
/// touching that appearance: reserve `/ByteRange` and `/Contents`, hash the
/// ranges and embed a detached CMS over them. The signed bytes keep the
/// prepared appearance, so they validate exactly like a product signer's file.
fn sign_prepared(doc: &mut pdfcraft_cos::Document, id: &sign::pkcs12::DigitalId, date: &str) -> Vec<u8> {
    use pdfcraft_cos::{Dict, Object, PdfString};
    let reserve = 8192 + id.certificate.raw.len() + id.chain.iter().map(|c| c.raw.len()).sum::<usize>();
    let mut v = Dict::new();
    v.set(b"Type".to_vec(), Object::name("Sig"));
    v.set(b"Filter".to_vec(), Object::name("Adobe.PPKLite"));
    v.set(b"SubFilter".to_vec(), Object::name("ETSI.CAdES.detached"));
    v.set(b"ByteRange".to_vec(), Object::Array([0].iter().chain(LAYERED_BR_MARK.iter()).map(|n| Object::Int(*n)).collect()));
    v.set(b"Contents".to_vec(), Object::String(PdfString { bytes: vec![0; reserve], hex: true }));
    v.set(b"M".to_vec(), PdfString::literal(date.as_bytes().to_vec()));
    let sig = doc.add(Object::Dict(v));
    // The field by name, never by number: a full save (encryption, repairs) is
    // free to renumber objects, and a hardcoded reference would stamp the value
    // onto whatever moves into that slot.
    let root = doc.root().expect("catalog");
    let af = doc.get(root).as_dict().expect("catalog dict").get(b"AcroForm").cloned().expect("AcroForm");
    let fields = doc.resolve(&af).as_dict().expect("AcroForm dict").get(b"Fields").cloned().expect("Fields");
    let field = doc.resolve(&fields).as_array().expect("Fields array").iter().filter_map(|o| o.as_ref()).next().expect("signature field");
    doc.update_dict(field, |d| d.set(b"V".to_vec(), Object::Ref(sig))).unwrap();
    let save = pdfcraft_cos::SaveOptions { object_streams: false, ..pdfcraft_cos::SaveOptions::default() };
    let mut out = pdfcraft_cos::write_incremental(doc, &save).unwrap();
    let mark = format!("0 {} {} {}", LAYERED_BR_MARK[0], LAYERED_BR_MARK[1], LAYERED_BR_MARK[2]);
    let br = out.windows(mark.len()).position(|w| w == mark.as_bytes()).expect("ByteRange placeholder");
    let start = out[..br].windows(3).rposition(|w| w == b"obj").expect("signature object");
    let end = br + out[br..].windows(6).position(|w| w == b"endobj").expect("signature end");
    let mut zeros = vec![b'<'];
    zeros.extend(std::iter::repeat_n(b'0', reserve * 2));
    zeros.push(b'>');
    let region = &out[start..end];
    let c = region.windows(zeros.len()).position(|w| w == zeros.as_slice()).expect("Contents placeholder");
    let (cstart, cend) = (start + c, start + c + zeros.len());
    let mut br_text = format!("0 {cstart} {cend} {}", out.len() - cend).into_bytes();
    assert!(br_text.len() <= mark.len(), "ByteRange patch fits its placeholder");
    br_text.resize(mark.len(), b' ');
    out[br..br + mark.len()].copy_from_slice(&br_text);
    let alg = id.key.preferred_digest();
    let digest = alg.digest(&[&out[..cstart], &out[cend..]]);
    let cms = sign::cms::sign_detached(&id.key, &id.certificate, &id.chain, alg, &digest).unwrap();
    assert!(cms.len() <= reserve, "signature fits its placeholder");
    let hex: Vec<u8> = cms.iter().flat_map(|b| format!("{b:02X}").into_bytes()).collect();
    out[cstart + 1..cstart + 1 + hex.len()].copy_from_slice(&hex);
    out
}

/// Replace one synthetic appearance stream while retaining its resource dictionary.
fn signature_layer_ops(doc: &mut pdfcraft_cos::Document, number: u32, ops: &[u8]) {
    let r = pdfcraft_cos::ObjRef::new(number, 0);
    let dict = doc.resolve(&pdfcraft_cos::Object::Ref(r)).as_dict().unwrap().clone();
    doc.set(r, pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::from_raw(dict, ops.to_vec())));
}

fn printed_pixels(bytes: Vec<u8>) -> (u32, u32, Vec<u8>) {
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), Default::default());
    let r = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(r.error.is_none(), "{:?}", r.error);
    (r.width, r.height, r.rgba.to_vec())
}

/// Validation belongs to viewer chrome, not to document artwork or export sources.
fn assert_signature_artwork_survives_trust(mut cos: pdfcraft_cos::Document, expected_text: &[&str]) {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let identity = sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = identity.chain.first().cloned().unwrap_or_else(|| identity.certificate.clone());
    let signed = Arc::new(sign_prepared(&mut cos, &identity, "D:20261002120000+01'00'"));
    let mut session = Session::new().with_clock(|| 1_800_000_000);
    let id = session.open("artwork.pdf", None, signed.clone(), None).unwrap();
    let original_display = session.get(id).unwrap().display.clone();
    let mut exporter = export::Exporter::new(session.get(id).unwrap());
    let original_text = exporter.text_of(&[0]).unwrap();
    let original_png = exporter.png(0, 72.0).unwrap();
    for text in expected_text {
        assert!(original_text.contains(text), "fixture text {text:?} must be exported: {original_text:?}");
    }
    let mut settings = print::Settings { pages: vec![0], paper: (200.0, 200.0), ..Default::default() };
    let original_vector_print = printed_pixels(session.print_pdf(id, &settings).unwrap());
    settings.raster = Some(print::Raster { dpi: 72.0, grayscale: false });
    let original_raster_print = printed_pixels(session.print_pdf(id, &settings).unwrap());
    session.set_trusted_certificates(vec![anchor.clone()]);
    let doc = session.get(id).unwrap();
    assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
    assert!(doc.display == original_display, "trust must preserve all original appearance bytes");
    let mut exporter = export::Exporter::new(doc);
    assert_eq!(exporter.text_of(&[0]).unwrap(), original_text, "text exports retain signer details and baked caption");
    assert_eq!(exporter.png(0, 72.0).unwrap(), original_png, "image exports exclude the viewer overlay");
    assert_eq!(printed_pixels(session.print_pdf(id, &settings).unwrap()), original_raster_print, "Print as Image retains document artwork");
    settings.raster = None;
    assert_eq!(printed_pixels(session.print_pdf(id, &settings).unwrap()), original_vector_print);
    assert_eq!(session.save_bytes(id).unwrap(), signed, "unchanged saves retain the signed file exactly");
    session.apply(id, Edit::SetInfo { key: "Title".into(), value: "Preserved artwork".into() }).unwrap();
    let saved = session.save_bytes(id).unwrap();
    assert!(saved.starts_with(&signed), "a real save appends without replacing signed appearance streams");
    let mut reopened = Session::new().with_clock(|| 1_800_000_000);
    reopened.set_trusted_certificates(vec![anchor]);
    let id = reopened.open("saved.pdf", None, saved, None).unwrap();
    let doc = reopened.get(id).unwrap();
    assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
    let mut exporter = export::Exporter::new(doc);
    assert_eq!(exporter.text_of(&[0]).unwrap(), original_text);
    assert_eq!(exporter.png(0, 72.0).unwrap(), original_png);
}

#[test]
fn chamfered_signature_borders_survive_trust_exports_printing_and_save() {
    for raster_glyph in [false, true] {
        let mut doc = pdfcraft_cos::Document::open(Arc::new(layered_signable_fixture())).unwrap();
        signature_layer_ops(&mut doc, 12, b"0 G 1 w 10 1 m 90 1 l 99 10 l 99 90 l 90 99 l 10 99 l 1 90 l 1 10 l h S");
        signature_layer_ops(&mut doc, 10, b"0 G 2 w 0 0 50 30 re S");
        if raster_glyph {
            let mut image = pdfcraft_cos::Dict::new();
            image.set(b"Subtype", pdfcraft_cos::Object::name("Image"));
            image.set(b"Width", pdfcraft_cos::Object::Int(8));
            image.set(b"Height", pdfcraft_cos::Object::Int(8));
            image.set(b"ColorSpace", pdfcraft_cos::Object::name("DeviceRGB"));
            image.set(b"BitsPerComponent", pdfcraft_cos::Object::Int(8));
            let image = doc.add(pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::from_raw(image, vec![0; 8 * 8 * 3])));
            let mut xobjects = pdfcraft_cos::Dict::new();
            xobjects.set(b"im", pdfcraft_cos::Object::Ref(image));
            xobjects.set(b"unused", pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(8, 0)));
            let mut resources = pdfcraft_cos::Dict::new();
            resources.set(b"XObject", pdfcraft_cos::Object::Dict(xobjects));
            doc.update_dict(pdfcraft_cos::ObjRef::new(10, 0), |d| d.set(b"Resources", pdfcraft_cos::Object::Dict(resources))).unwrap();
            signature_layer_ops(&mut doc, 10, b"q 20 0 0 20 5 5 cm /im Do Q");
        }
        assert_signature_artwork_survives_trust(doc, &["Not Verified"]);
    }
}

#[test]
fn mixed_signature_caption_details_survive_trust_exports_printing_and_save() {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(layered_signable_fixture())).unwrap();
    signature_layer_ops(&mut doc, 11, b"BT /F1 5 Tf 2 27 Td (Alice Signer) Tj 0 -3 Td (alice@example.org) Tj 0 -3 Td (Signature Not Verified) Tj ET");
    assert_signature_artwork_survives_trust(doc, &["Alice Signer", "alice@example.org", "Not Verified"]);
}

/// A real layered signature through `Session`: validity, original artwork,
/// rendering, saving and reopening. `password` opens the signed bytes.
fn check_layered_round_trip(signed: Arc<Vec<u8>>, password: Option<&str>, anchor: &sign::x509::Certificate) {
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let vid = s.open("layered.pdf", None, signed.clone(), password).unwrap();
    let doc = s.get(vid).unwrap();
    let sig = &doc.signatures[0];
    assert!(sig.signed && sig.field == "Signature1" && sig.page == Some(0) && sig.visible);
    assert_eq!(sig.status, SignatureStatus::Unknown, "untrusted at first");
    // Trust changes the verdict while preserving every appearance byte. The page
    // overlay is UI chrome and is not part of the document's display/export source.
    s.set_trusted_certificates(vec![anchor.clone()]);
    let doc = s.get(vid).unwrap();
    assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
    assert!(Arc::ptr_eq(&doc.display, &doc.bytes), "trust does not build a signature display copy");
    assert!(bytes_has(&doc.display, b"Not Verified"));
    assert!(!bytes_has(&doc.display, b"Signature valid"));
    let mut renderer = pdfcraft_render::PageRenderer::new(doc.display.clone(), doc.config.clone());
    let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(rendered.error.is_none(), "{:?}", rendered.error);
    // Saving keeps the original appearance and the signature: the validated
    // state never reaches the file.
    let saved = s.save_bytes(vid).unwrap();
    assert!(bytes_has(&saved, b"Not Verified"), "saved bytes keep the baked appearance");
    assert!(!bytes_has(&saved, b"Signature valid"));
    let mut t = Session::new().with_clock(|| 1_800_000_000);
    t.set_trusted_certificates(vec![anchor.clone()]);
    let tid = t.open("layered-saved.pdf", None, saved.clone(), password).unwrap();
    let rsig = &t.get(tid).unwrap().signatures[0];
    assert_eq!(rsig.status, SignatureStatus::Valid);
}

/// A trusted layered signature whose original appearance remains document artwork.
fn trusted_layered_session() -> (Session, DocId) {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let mut doc = pdfcraft_cos::Document::open(Arc::new(layered_signable_fixture())).unwrap();
    let signed = Arc::new(sign_prepared(&mut doc, &id, "D:20261002120000+01'00'"));
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let vid = s.open("layered.pdf", None, signed, None).unwrap();
    s.set_trusted_certificates(vec![anchor]);
    assert_eq!(s.get(vid).unwrap().signatures[0].status, SignatureStatus::Valid);
    (s, vid)
}

/// Metadata edits retain the original caption; the UI can still show its verdict badge.
#[test]
fn a_metadata_edit_keeps_the_original_signature_appearance() {
    let (mut s, vid) = trusted_layered_session();
    s.apply(vid, Edit::SetInfo { key: "Title".into(), value: "Contract".into() }).unwrap();
    let doc = s.get(vid).unwrap();
    assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
    assert!(bytes_has(&doc.display, b"Not Verified"));
    assert!(!bytes_has(&doc.display, b"Signature valid"));
}

/// An unchanged document never reaches the writer, so the edit is what makes this the
/// place the display copy would leak if saving ever read it.
#[test]
fn saving_after_an_edit_keeps_the_baked_appearance() {
    let (mut s, vid) = trusted_layered_session();
    s.apply(vid, Edit::SetInfo { key: "Title".into(), value: "Contract".into() }).unwrap();
    let saved = s.save_bytes(vid).unwrap();
    assert!(bytes_has(&saved, b"Not Verified"), "the writer keeps the baked appearance: {saved:?}");
    assert!(!bytes_has(&saved, b"Signature valid"), "the validated state never reaches the file");
}

#[test]
fn real_layered_signatures_keep_their_original_appearance() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let date = "D:20261002120000+01'00'";
    let mut doc = pdfcraft_cos::Document::open(Arc::new(layered_signable_fixture())).unwrap();
    let signed = Arc::new(sign_prepared(&mut doc, &id, date));
    check_layered_round_trip(signed, None, &anchor);
}

#[test]
fn real_layered_signatures_round_trip_behind_a_user_password() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let date = "D:20261002120000+01'00'";
    let mut doc = pdfcraft_cos::Document::open(Arc::new(layered_signable_fixture())).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes128,
        user_password: "user",
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    let encrypted = Arc::new(pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap());
    let mut doc = pdfcraft_cos::Document::open_with_password(encrypted, Some("user")).unwrap();
    let signed = Arc::new(sign_prepared(&mut doc, &id, date));
    let mut probe = Session::new().with_clock(|| 1_800_000_000);
    assert!(probe.open("enc.pdf", None, signed.clone(), Some("wrong")).is_err(), "wrong passwords refuse");
    // Encrypted appearance bytes remain unchanged through trust and save/reopen.
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let vid = s.open("enc.pdf", None, signed.clone(), Some("user")).unwrap();
    assert_eq!(s.get(vid).unwrap().signatures[0].status, SignatureStatus::Unknown);
    s.set_trusted_certificates(vec![anchor.clone()]);
    let doc = s.get(vid).unwrap();
    assert_eq!(doc.signatures[0].status, SignatureStatus::Valid);
    assert!(Arc::ptr_eq(&doc.display, &doc.bytes), "encrypted signature artwork remains original");
    let saved = s.save_bytes(vid).unwrap();
    let mut t = Session::new().with_clock(|| 1_800_000_000);
    t.set_trusted_certificates(vec![anchor.clone()]);
    assert!(t.open("enc-saved.pdf", None, saved.clone(), Some("wrong")).is_err());
    let tid = t.open("enc-saved.pdf", None, saved.clone(), Some("user")).unwrap();
    assert_eq!(t.get(tid).unwrap().signatures[0].status, SignatureStatus::Valid);
}

#[test]
#[ignore = "timing probe"]
fn probe_edit_latency_on_a_large_signed_document() {
    // ~120 MB: one page whose content stream is large.
    let big: Vec<u8> = (0..120_000_000u32).map(|i| b"0123456789 "[(i % 11) as usize]).collect();
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offs = vec![];
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", big.len() + 3).into_bytes(), b"%  ".to_vec(), big, b"\nendstream".to_vec()].concat(),
    ];
    for (i, o) in objs.iter().enumerate() {
        offs.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", i + 1).bytes());
        pdf.extend(o);
        pdf.extend(b"\nendobj\n");
    }
    let x = pdf.len();
    pdf.extend(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offs {
        pdf.extend(format!("{o:010} 00000 n \n").bytes());
    }
    pdf.extend(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").bytes());
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let t = std::time::Instant::now();
    let id = s.open("big.pdf", None, Arc::new(pdf), None).unwrap();
    eprintln!("open: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    s.apply(id, rect_comment(0, [5.0, 10.0, 50.0, 50.0])).unwrap();
    eprintln!("comment edit before signing: {:?}", t.elapsed());
    s.undo(id).unwrap();
    let t = std::time::Instant::now();
    let signed = s.sign(id, &digital_id, SignOptions { rect: None, ..SignOptions::default() }).unwrap();
    eprintln!("sign: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    s.mark_signed(id, signed, None).unwrap();
    eprintln!("mark_signed (reopen + validate): {:?}", t.elapsed());
    for k in 0..3 {
        let t = std::time::Instant::now();
        s.apply(id, rect_comment(0, [10.0 + k as f64, 10.0, 50.0, 50.0])).unwrap();
        eprintln!("comment edit {k}: {:?}", t.elapsed());
    }
}

/// A tiny uncompressed BMP of one colour.
fn bmp(w: u32, h: u32, bgr: [u8; 3]) -> Vec<u8> {
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = b"BM".to_vec();
    b.extend(size.to_le_bytes());
    b.extend([0u8; 4]);
    b.extend(54u32.to_le_bytes());
    b.extend(40u32.to_le_bytes());
    b.extend((w as i32).to_le_bytes());
    b.extend((h as i32).to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(24u16.to_le_bytes());
    b.extend([0u8; 24]);
    for _ in 0..h {
        for _ in 0..w {
            b.extend(bgr);
        }
        b.extend(vec![0u8; (row - w * 3) as usize]);
    }
    b
}

#[test]
fn backgrounds_and_watermarks_from_files() {
    let (mut s, id) = session_with(1);
    // A source PDF whose second page is solid blue.
    let blue = {
        let mut src = Session::new();
        let sid = src.open("src.pdf", None, Arc::new(fixture(2)), None).unwrap();
        src.apply(
            sid,
            Edit::AddBackground {
                pages: vec![1],
                settings: Background { color: [0.0, 0.0, 1.0], ..Background::default() },
                replace: false,
                file: None,
            },
        )
        .unwrap();
        src.save_bytes(sid).unwrap()
    };
    let file = MarkFile { name: "src.pdf".into(), bytes: blue, page: 1 };
    s.apply(id, Edit::AddBackground { pages: vec![0], settings: Background::default(), replace: false, file: Some(file) }).unwrap();
    let corner = pixel(&s, id, 0, 3, 3);
    assert!(corner[2] > 200 && corner[0] < 40, "the blue page fills the background: {corner:?}");
    // The page's own text still draws on top (at "Page 1", 20,150).
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add background"));
    // A red image watermark at half the page, on top, unrotated.
    let red = MarkFile { name: "stamp.bmp".into(), bytes: Arc::new(bmp(4, 4, [0, 0, 255])), page: 0 };
    let wm = Watermark { rotation: 0.0, opacity: 1.0, scale: 0.5, ..Watermark::default() };
    s.apply(id, Edit::AddWatermark { pages: vec![0], settings: wm, replace: false, file: Some(red) }).unwrap();
    let centre = pixel(&s, id, 0, 100, 150);
    assert!(centre[0] > 200 && centre[2] < 40, "the red picture sits in the middle: {centre:?}");
    let edge = pixel(&s, id, 0, 10, 150);
    assert!(edge[2] > 200, "outside it the background shows: {edge:?}");
    // A bad file is refused clearly.
    let junk = MarkFile { name: "x.png".into(), bytes: Arc::new(b"not an image".to_vec()), page: 0 };
    assert!(s.apply(id, Edit::AddBackground { pages: vec![0], settings: Background::default(), replace: true, file: Some(junk) }).is_err());
}

/// Scan & OCR ▸ Recognize text on a page that is only a picture of text (needs the models:
/// `cargo xtask models`; skipped without them).
#[test]
fn recognize_text_reads_the_euro_sign() {
    if !ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let text = s.create_from_text("t", "Total amount due: €250 by Friday").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap();
    let scan = s.create_from_images(&[("scan.png".into(), png)]).unwrap();
    let id = s.open("scan.pdf", None, scan, None).unwrap();
    s.recognize_text(id, &[], ocr::OcrSettings::default()).unwrap();
    let text = page_texts(&s, id)[0].clone();
    // The model was trained with € where the ocrs crate's alphabet has a second E.
    assert!(text.contains("€250"), "{text}");
}

const SYNTHETIC_SCAN_DPI: f64 = 300.0;

/// A scan of the OCR sentence at the source page's physical size, without a text layer.
fn synthetic_ocr_scan(s: &mut Session) -> (DocId, [f32; 2]) {
    let text = s.create_from_text("t", "The quick brown fox jumps over the lazy dog.").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let original = &s.get(id).unwrap().info.pages[0];
    let size = [original.width, original.height];
    // A typical 300 DPI scan keeps the small leading glyph in "quick" legible to OCR.
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, SYNTHETIC_SCAN_DPI).unwrap();
    // Exported PNGs have no resolution metadata. The 72 DPI import default would enlarge
    // the page and change the PDF-point coordinates the placement assertions exercise.
    let scan = s.create_from_images_with_resolution(&[("scan.png".into(), png)], ImageResolution::Dpi(SYNTHETIC_SCAN_DPI)).unwrap();
    (s.open("scan.pdf", None, scan, None).unwrap(), size)
}

#[test]
fn synthetic_ocr_scan_keeps_the_original_page_size_without_models() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let (id, expected) = synthetic_ocr_scan(&mut s);
    let page = &s.get(id).unwrap().info.pages[0];
    // Rounding to whole raster pixels may change a page edge by at most one pixel.
    let tolerance = 72.0 / SYNTHETIC_SCAN_DPI;
    for (actual, expected) in [page.width, page.height].into_iter().zip(expected) {
        assert!(f64::from((actual - expected).abs()) <= tolerance, "page edge {actual} pt, expected {expected} pt");
    }
    assert_eq!(page_texts(&s, id), [""], "the scan has no text until OCR runs");
}

#[test]
fn recognize_text_makes_a_scanned_page_searchable() {
    if !ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let (id, _) = synthetic_ocr_scan(&mut s);
    assert_eq!(page_texts(&s, id), [""], "a picture has no text");

    let found = s.recognize_text(id, &[], ocr::OcrSettings::default()).unwrap();
    assert_eq!(found.len(), 1);
    let text = page_texts(&s, id)[0].to_lowercase();
    for w in ["quick", "brown", "fox", "lazy"] {
        assert!(text.contains(w), "{text}");
    }
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Recognize text"));
    // The text sits over the words: "quick" is left of "lazy" and on the same line.
    let words = &found[0].words;
    let q = words.iter().find(|w| w.text.to_lowercase().contains("quick")).unwrap();
    let l = words.iter().find(|w| w.text.to_lowercase().contains("lazy")).unwrap();
    let top = |w: &ocr::PlacedWord| w.origin[1] + w.up[1];
    // OCR boxes can differ by a few pixels at 300 DPI and still sit on the same line.
    let line_tolerance = q.up[1].abs().max(l.up[1].abs()) / 4.0;
    assert!(q.origin[0] < l.origin[0] && (top(q) - top(l)).abs() < line_tolerance, "{q:?} {l:?}");

    // A second pass skips the page: it has text now.
    let again = s.recognize_text(id, &[], ocr::OcrSettings::default()).unwrap();
    assert!(again[0].skipped.is_some());
}

/// #1028: a page with its own text and a picture of text. By default it is skipped, as before;
/// with `skip_text_pages: false` the picture is read and the page's own text is not added again.
#[test]
fn recognize_text_reads_a_picture_on_a_page_that_has_text() {
    if !ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let text = s.create_from_text("t", "The quick brown fox jumps over the lazy dog.").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap();
    let scan = s.create_from_images(&[("scan.png".into(), png)]).unwrap();
    let id = s.open("scan.pdf", None, scan, None).unwrap();
    // Real text in the empty lower part of the picture.
    let (w, h) = {
        let p = &s.get(id).unwrap().info.pages[0];
        (p.width as f64, p.height as f64)
    };
    let note = AddedText { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], text: "Invoice reference 4711".into(), size: 18.0, ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: note }).unwrap();
    let count = |s: &Session, word: &str| page_texts(s, id)[0].to_lowercase().matches(word).count();
    assert_eq!((count(&s, "invoice"), count(&s, "brown")), (1, 0));

    let skipped = s.recognize_text(id, &[], ocr::OcrSettings::default()).unwrap();
    assert!(skipped[0].skipped.is_some(), "pages with text are still skipped by default");
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add text"), "nothing was added");

    let hybrid = ocr::OcrSettings { skip_text_pages: false, ..Default::default() };
    let found = s.recognize_text(id, &[], hybrid.clone()).unwrap();
    assert_eq!(found[0].skipped, None);
    assert!(found[0].already_on_page >= 2, "the page's own words were recognised and left out: {:?}", found[0]);
    let added = found[0].text().to_lowercase();
    assert!(added.contains("brown") && added.contains("lazy") && !added.contains("invoice"), "{added}");
    assert_eq!((count(&s, "invoice"), count(&s, "brown")), (1, 1), "{:?}", page_texts(&s, id));
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Recognize text"));

    // Reading the page again adds nothing: every word is there now.
    let again = s.recognize_text(id, &[], hybrid).unwrap();
    assert!(again[0].words.is_empty(), "{:?}", again[0]);
    assert_eq!((count(&s, "invoice"), count(&s, "brown")), (1, 1));
}

/// A form whose scripts are custom JavaScript: total = price × qty (calculate, through a
/// document-level function), shown with a custom format; qty is validated; a button script.
fn scripted_form() -> Vec<u8> {
    let text = |name: &str, y: u32, aa: &str| {
        format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /Rect [20 {y} 180 {}] /P 3 0 R /F 4 {aa} >>", y + 20)
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript << /Names [(helpers) 10 0 R] >> >> /AcroForm << /Fields [4 0 R 5 0 R 6 0 R 7 0 R] /CO [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 8 0 R >> >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R 7 0 R] >>".to_string(),
        text("price", 250, "/V (2.5)"),
        text("qty", 220, "/AA << /V << /S /JavaScript /JS (if (event.value > 100) { app.alert('At most 100'); event.rc = false; }) >> >>"),
        text("total", 190, "/AA << /C << /S /JavaScript /JS (event.value = times\\(getField('price').value, getField('qty').value\\);) >> /F << /S /JavaScript /JS (event.value = 'USD ' + util.printf('%.2f', event.value);) >> >>"),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [20 150 80 170] /P 3 0 R /F 4 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< >>".to_string(),
        "<< /S /JavaScript /JS (function times\\(a, b\\) { console.println('times'); return a * b; }) >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn form_javascript_validates_calculates_and_formats() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("order.pdf", None, Arc::new(scripted_form()), None).unwrap();
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).unwrap().value.clone();
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("4".into()) }).unwrap();
    assert_eq!(value(&s, "total"), ["10"], "calculated by the script");
    assert!(page_texts(&s, id)[0].contains("USD 10.00"), "{:?}", page_texts(&s, id));
    let out = s.take_js_output(id);
    assert!(out.console.contains(&"times".to_string()), "{out:?}");

    let err = s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("500".into()) }).unwrap_err();
    assert_eq!(err.to_string(), "At most 100");
    assert_eq!(value(&s, "qty"), ["4"]);

    // A button script changes fields in one undoable step, and asks for a page.
    let o =
        s.run_javascript(id, "getField('price').value = 3; getField('total').readonly = true; app.alert('Done'); this.print();", Some("go")).unwrap();
    assert_eq!(o.alerts, ["Done"]);
    assert_eq!(o.requests, [js::Request::Print]);
    assert_eq!(value(&s, "total"), ["12"], "recalculated after the change");
    assert!(s.get(id).unwrap().form.iter().find(|f| f.name == "total").unwrap().read_only());
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Run JavaScript"));

    // JavaScript off: scripts don't run.
    s.set_javascript(false);
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("500".into()) }).unwrap();
    assert_eq!(value(&s, "total"), ["12"]);
    assert!(s.run_javascript(id, "1", None).is_err());
}

#[test]
fn edit_history_does_not_replay_field_script_side_effects() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("order.pdf", None, Arc::new(scripted_form()), None).unwrap();
    let value = |s: &Session, name: &str| s.get(id).unwrap().form.iter().find(|f| f.name == name).unwrap().value.clone();
    let initial_qty = value(&s, "qty");
    let initial_total = value(&s, "total");
    assert!(s.take_js_output(id).is_empty());

    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("4".into()) }).unwrap();
    assert_eq!(value(&s, "qty"), ["4"]);
    assert_eq!(value(&s, "total"), ["10"]);
    let output = s.take_js_output(id);
    assert!(output.console.contains(&"times".to_string()), "{output:?}");
    assert_eq!(output.console.iter().filter(|line| *line == "times").count(), 1, "{output:?}");

    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Report".into() }).unwrap();
    assert!(s.take_js_output(id).is_empty(), "a metadata edit does not rerun field scripts");

    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().info.title, None);
    assert_eq!(value(&s, "qty"), ["4"]);
    assert!(s.take_js_output(id).is_empty(), "undoing metadata does not rerun field scripts");

    s.redo(id).unwrap();
    assert_eq!(s.get(id).unwrap().info.title.as_deref(), Some("Report"));
    assert_eq!(value(&s, "qty"), ["4"]);
    assert!(s.take_js_output(id).is_empty(), "redoing metadata does not rerun field scripts");

    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert_eq!(value(&s, "qty"), initial_qty);
    assert_eq!(value(&s, "total"), initial_total);
    assert!(s.take_js_output(id).is_empty(), "undoing the scripted edit does not replay its side effect");

    s.redo(id).unwrap();
    assert_eq!(value(&s, "qty"), ["4"]);
    assert_eq!(value(&s, "total"), ["10"]);
    assert!(s.take_js_output(id).is_empty(), "redoing the scripted edit restores its snapshot without replay");
}

#[test]
fn detecting_fields_on_a_printed_form() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let text = s.create_from_text("t", "Name: ______________________\n\nEmail address: ____________________\n\nPlain text without blanks.").unwrap();
    let id = s.open("paper.pdf", None, text, None).unwrap();
    let found = s.detect_fields(id, &[]);
    let names: Vec<&str> = found.iter().map(|(_, c)| c.name.as_str()).collect();
    assert_eq!(names, ["Name", "Email address"], "{found:?}");
    let added = s.auto_detect_fields(id, &[]).unwrap();
    assert_eq!(added, ["Name", "Email address"]);
    let d = s.get(id).unwrap();
    assert_eq!(d.form.len(), 2);
    assert_eq!(d.can_undo(), Some("Detect form fields"));
    // The field sits on the blank: right of the label, at its height.
    let f = &d.form[0];
    assert!(f.widgets[0].rect[0] > 72.0 + 20.0, "{:?}", f.widgets[0].rect);
    assert!(s.detect_fields(id, &[]).is_empty(), "nothing left to detect");
}

/// A printed form, 420 × 300 pt: a title, a label with a rule to write on, a box with a small
/// label in its corner, an empty box with its label above, and two check boxes.
fn paper_form() -> Vec<u8> {
    let content = "BT /F1 14 Tf 30 270 Td (Gewerbe-Ummeldung) Tj ET \
        BT /F1 10 Tf 30 230 Td (Name:) Tj ET 0.75 w 80 228 m 380 228 l S \
        1 w 30 150 350 50 re S BT /F1 7 Tf 34 191 Td (Anschrift) Tj ET \
        BT /F1 8 Tf 30 124 Td (Telefon) Tj ET 30 90 350 30 re S \
        30 50 10 10 re S BT /F1 9 Tf 46 51 Td (Haupt) Tj ET 150 50 10 10 re S BT /F1 9 Tf 166 51 Td (Zweig) Tj ET";
    let objs = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 420 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(obj);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// How the paper form was scanned.
#[derive(Clone, Copy, Debug)]
enum Scan {
    Straight,
    /// Stored sideways and turned upright by `/Rotate 90`.
    Sideways,
    /// Speckled paper, uneven light and lines that lose some pixels.
    Noisy,
    /// Laid on the scanner a degree askew.
    Skewed,
}

/// The paper form as an image-only PDF at 150 dpi (the page keeps its 420 × 300 pt).
fn scanned_form(scan: Scan) -> Arc<Vec<u8>> {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("paper.pdf", None, Arc::new(paper_form()), None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap();
    let mut img = image::load_from_memory(&png).unwrap().to_rgba8();
    match scan {
        Scan::Straight => {}
        Scan::Sideways => img = image::imageops::rotate270(&img),
        Scan::Skewed => {
            // Turned a degree about the centre (nearest pixel; the corners stay paper).
            let (w, h) = (img.width() as f64, img.height() as f64);
            let (sin, cos) = 1f64.to_radians().sin_cos();
            let src = img.clone();
            for (x, y, p) in img.enumerate_pixels_mut() {
                let (dx, dy) = (x as f64 - w / 2.0, y as f64 - h / 2.0);
                let (sx, sy) = (cos * dx + sin * dy + w / 2.0, -sin * dx + cos * dy + h / 2.0);
                *p = if sx >= 0.0 && sy >= 0.0 && sx < w && sy < h { *src.get_pixel(sx as u32, sy as u32) } else { image::Rgba([255; 4]) };
            }
        }
        Scan::Noisy => {
            let (w, mut seed) = (img.width(), 7u32);
            for (x, _, p) in img.enumerate_pixels_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let noise = ((seed >> 16) % 48) as u8;
                let shade = (x * 50 / w) as u8;
                for c in &mut p.0[..3] {
                    *c = if *c < 128 && noise < 4 { 230 } else { c.saturating_sub(shade).saturating_sub(noise) };
                }
            }
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let pdf = s.create_from_images_with_resolution(&[("scan.png".into(), bytes.into_inner())], ImageResolution::Dpi(150.0)).unwrap();
    if !matches!(scan, Scan::Sideways) {
        return pdf;
    }
    let id = s.open("scan.pdf", None, pdf, None).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.save_bytes(id).unwrap()
}

/// Fields on a scanned paper form are found from its lines and boxes, wherever the page turns
/// them, and named from the labels when text recognition is installed.
#[test]
fn detecting_fields_on_a_scanned_form() {
    use pdfcraft_forms::detect::Kind::{CheckBox, Text};
    for scan in [Scan::Straight, Scan::Sideways, Scan::Noisy, Scan::Skewed] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("scan.pdf", None, scanned_form(scan), None).unwrap();
        assert_eq!(page_texts(&s, id), [""], "{scan:?}: a picture has no text");
        let info = s.get(id).unwrap().info.pages[0].clone();
        assert_eq!((info.width.round(), info.height.round()), (420.0, 300.0), "{scan:?}");
        // Where a field shows on the page, in points from the bottom-left as displayed.
        let shown = |r: [f64; 4]| {
            let a = info.user_to_view(r[0] as f32, r[1] as f32);
            let b = info.user_to_view(r[2] as f32, r[3] as f32);
            [a[0].min(b[0]), 300.0 - a[1].max(b[1]), a[0].max(b[0]), 300.0 - a[1].min(b[1])].map(f64::from)
        };
        let found = s.detect_fields(id, &[]);
        let got: Vec<(pdfcraft_forms::detect::Kind, [f64; 4])> = found.iter().map(|(_, c)| (c.kind.clone(), shown(c.rect))).collect();
        // In reading order: the rule after "Name:", the box below "Anschrift", the "Telefon"
        // box, two check boxes.
        let want = [
            (Text, [80.0, 229.0, 380.0, 245.0]),
            (Text, [31.0, 151.0, 379.0, 189.0]),
            (Text, [31.0, 91.0, 379.0, 119.0]),
            (CheckBox, [30.0, 50.0, 40.0, 60.0]),
            (CheckBox, [150.0, 50.0, 160.0, 60.0]),
        ];
        assert_eq!(got.len(), want.len(), "{scan:?}: {got:?}");
        for ((kind, r), (want_kind, w)) in got.iter().zip(&want) {
            assert_eq!(kind, want_kind, "{scan:?}: {got:?}");
            // The labelled box's top is wherever the label ends; everything else is close. A
            // degree askew, a 350 pt line climbs 6 pt, and the field stays inside the box.
            let tol = if matches!(scan, Scan::Skewed) { [6.5; 4] } else { [2.5, 2.5, 2.5, if w[3] == 189.0 { 6.0 } else { 2.5 }] };
            assert!(r.iter().zip(w).zip(tol).all(|((a, b), t)| (a - b).abs() <= t), "{scan:?}: {r:?}, want {w:?}");
        }
        let names: Vec<&str> = found.iter().map(|(_, c)| c.name.as_str()).collect();
        if ocr::available() {
            // (Askew, recognition may read "Haupt" and "Zweig" as one phrase.)
            assert!(names.contains(&"Name") && names.contains(&"Telefon") && names.iter().any(|n| n.starts_with("Haupt")), "{scan:?}: {names:?}");
        } else {
            // Without text recognition the fields get the default names.
            assert!(names.iter().all(|n| n.starts_with("Text") || n.starts_with("Check Box")), "{scan:?}: {names:?}");
        }

        // Added as one step, where they were found; on the turned page each field turns with
        // it, so typing reads upright.
        let added = s.auto_detect_fields(id, &[]).unwrap();
        assert_eq!(added.len(), want.len());
        let d = s.get(id).unwrap();
        assert_eq!(d.can_undo(), Some("Detect form fields"));
        let turn = if matches!(scan, Scan::Sideways) { 90 } else { 0 };
        for (_, c) in &found {
            let f = d.form.iter().find(|f| f.name == c.name).unwrap();
            assert_eq!(f.widgets[0].rotation, turn, "{scan:?}: {}", f.name);
            let r = f.widgets[0].rect;
            assert!(r.iter().zip(c.rect).all(|(a, b)| (a - b).abs() < 0.01), "{scan:?}: {r:?} moved from {:?}", c.rect);
        }
        assert!(s.detect_fields(id, &[]).is_empty(), "{scan:?}: nothing left to detect");
    }
}

#[test]
fn detecting_comb_boxes_adds_one_comb_field_per_row() {
    // The rows from #1887: five 18 x 22 cells and ten 16 x 20 cells, each a stroked `re`.
    let mut body = String::from("BT /F1 10 Tf 40 205 Td (Postcode A) Tj ET BT /F1 10 Tf 40 105 Td (Postcode B) Tj ET\n");
    for i in 0..5 {
        body.push_str(&format!("{} 200 18 22 re S\n", 120 + i * 18));
    }
    for i in 0..10 {
        body.push_str(&format!("{} 100 16 20 re S\n", 120 + i * 16));
    }
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("comb.pdf", None, Arc::new(one_line_page("/Font << /F1 4 0 R >>", &body)), None).unwrap();
    let found: Vec<(String, pdfcraft_forms::detect::Kind)> = s.detect_fields(id, &[]).into_iter().map(|(_, c)| (c.name, c.kind)).collect();
    assert_eq!(
        found,
        [
            ("Postcode A".to_string(), pdfcraft_forms::detect::Kind::Comb { cells: 5 }),
            ("Postcode B".to_string(), pdfcraft_forms::detect::Kind::Comb { cells: 10 })
        ]
    );
    s.auto_detect_fields(id, &[]).unwrap();
    let d = s.get(id).unwrap();
    let combs: Vec<(&str, FormFieldKind, bool, Option<usize>)> =
        d.form.iter().map(|f| (f.name.as_str(), f.kind, f.has(pdfcraft_forms::flags::COMB), f.max_len)).collect();
    assert_eq!(combs, [("Postcode A", FormFieldKind::Text, true, Some(5)), ("Postcode B", FormFieldKind::Text, true, Some(10))]);
    assert_eq!(d.can_undo(), Some("Detect form fields"));
}

#[test]
fn comparing_two_versions_of_a_document() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let v1 = s.create_from_text("t", "The contract starts on Monday.\n\nPayment is due within thirty days.\n\nSigned by both parties.").unwrap();
    let v2 = s
        .create_from_text("t", "The contract starts on Tuesday.\n\nPayment is due within thirty days of invoice.\n\nSigned by both parties.")
        .unwrap();
    let old = s.open("v1.pdf", None, v1, None).unwrap();
    let new = s.open("v2.pdf", None, v2, None).unwrap();
    let c = s.compare(old, new).unwrap();
    let got: Vec<(compare::Kind, &str, &str)> = c.changes.iter().map(|x| (x.kind, x.old.text.as_str(), x.new.text.as_str())).collect();
    assert_eq!(got, [(compare::Kind::Replaced, "Monday.", "Tuesday."), (compare::Kind::Replaced, "days.", "days of invoice.")], "{got:?}");
    assert!(s.compare(old, old).unwrap().identical());

    let report = s.compare_report(old, new).unwrap();
    let rid = s.open("report.pdf", None, report, None).unwrap();
    let text = page_texts(&s, rid).join(" ");
    assert!(text.contains("2 changes: 2 replaced") && text.contains("Tuesday."), "{text}");

    // Visually, only the changed words' places differ (and the page is otherwise the same).
    let vis = s.compare_visual(old, new, 72.0).unwrap();
    assert!(!vis.is_empty() && vis.iter().all(|(p, r)| *p == 0 && r[3] > 600.0), "{vis:?}");
    assert!(s.compare_visual(old, old, 72.0).unwrap().is_empty());

    assert_eq!(s.mark_differences(old, new).unwrap(), 2);
    let d = s.get(new).unwrap();
    assert_eq!(d.can_undo(), Some("Mark differences"));
    let marks: Vec<_> = d.info.annotations.iter().filter(|a| a.author.as_deref() == Some("Compare")).collect();
    assert_eq!(marks.len(), 2);
    assert!(marks[0].contents.as_deref().unwrap().starts_with("Replaced: \"Monday.\""));
}

#[test]
fn actions_run_their_steps_on_files() {
    let s = Session::new();
    let src = s.create_from_text("t", "Quarterly numbers").unwrap();
    let built = actions::builtin();
    let numbers = built.iter().find(|a| a.name == "Add Page Numbers").unwrap();
    let r = actions::run_on(numbers, "q.pdf", src.clone(), |_, _| {}).unwrap();
    let mut s2 = Session::new();
    let id = s2.open("out.pdf", None, r.bytes, None).unwrap();
    assert!(page_texts(&s2, id)[0].contains("Page 1 of 1"), "{:?}", page_texts(&s2, id));
    assert_eq!(r.log, ["Add footer"]);

    let custom = actions::Action {
        name: "Mine".into(),
        description: String::new(),
        steps: vec![
            actions::Step::from_id("set_title", "Q3").unwrap(),
            actions::Step::AddWatermark("DRAFT".into()),
            actions::Step::ReduceFileSize,
            actions::Step::FlattenComments,
        ],
        builtin: false,
    };
    let mut steps = Vec::new();
    let r = actions::run_on(&custom, "q.pdf", src, |i, n| steps.push((i, n))).unwrap();
    assert_eq!(steps, [(0, 4), (1, 4), (2, 4), (3, 4)]);
    assert_eq!(r.log.len(), 4, "{:?}", r.log);
    let id = s2.open("out2.pdf", None, r.bytes, None).unwrap();
    let d = s2.get(id).unwrap();
    assert_eq!(d.info.title.as_deref(), Some("Q3"));
    assert!(page_texts(&s2, id)[0].contains("DRAFT"));
    assert!(actions::run_on(&custom, "bad.pdf", Arc::new(b"nope".to_vec()), |_, _| {}).is_err());
}

#[test]
fn exporting_office_files_keeps_images() {
    let mut s = Session::new();
    let text = s.create_from_text("t", "Picture page").unwrap();
    let id = s.open("t.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 20.0).unwrap();
    let pic = s.create_from_images(&[("p.png".into(), png)]).unwrap();
    let pid = s.open("p.pdf", None, pic, None).unwrap();
    let d = s.get(pid).unwrap();
    assert_eq!(d.export_pages()[0].images.len(), 1);
    let docx = d.export_office(compare::OfficeFormat::Docx);
    assert!(docx.windows(16).any(|w| w == b"word/media/image"));
    let pptx = d.export_office(compare::OfficeFormat::Pptx);
    assert!(pptx.windows(15).any(|w| w == b"ppt/media/image"));
    if let Ok(dir) = std::env::var("PDFCRAFT_EXPORT_DIR") {
        std::fs::write(format!("{dir}/pic.docx"), &docx).unwrap();
    }
    assert!(String::from_utf8(d.export_office(compare::OfficeFormat::Html)).unwrap().contains("data:image/png;base64,"));
}

/// #314: a page whose content is drawn through a form XObject exports its text (the file from
/// the report: no xref table, wrong stream lengths).
#[test]
fn exporting_office_files_reads_form_xobjects() {
    let pdf = b"%PDF-1.4
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R]/Count 1>> endobj
3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Resources<</XObject<</Fm1 7 0 R>>>>/Contents 5 0 R>> endobj
4 0 obj <</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>> endobj
5 0 obj <</Length 22>> stream
q 1 0 0 1 0 0 cm /Fm1 Do Q
endstream endobj
7 0 obj <</Type/XObject/Subtype/Form/BBox[0 0 595 842]/Resources<</Font<</F1 4 0 R>>>>/Length 60>> stream
BT /F1 18 Tf 72 760 Td (Hello from a test invoice) Tj ET
endstream endobj
trailer <</Root 1 0 R>>
%%EOF
";
    let mut s = Session::new();
    let id = s.open("form.pdf", None, Arc::new(pdf.to_vec()), None).unwrap();
    let d = s.get(id).unwrap();
    let blocks: Vec<String> = d.export_pages()[0].blocks.iter().map(|b| b.text.clone()).collect();
    assert_eq!(blocks, ["Hello from a test invoice"]);
    assert!(String::from_utf8(d.export_office(compare::OfficeFormat::Html)).unwrap().contains("Hello from a test invoice"));
    // Edit text still offers only what the page's own streams show.
    assert!(d.text_blocks(0).is_empty());
}

#[test]
fn exporting_office_files_keeps_text_colour() {
    // #526: a dark green heading came out black in Word.
    let content = "BT /F1 24 Tf 0.05 0.23 0.18 rg 72 700 Td (Annual Report) Tj ET \
BT /F1 11 Tf 0 g 72 650 Td (Black body text that is long enough to be the body size.) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".into(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new();
    let id = s.open("c.pdf", None, Arc::new(pdf), None).unwrap();
    let d = s.get(id).unwrap();
    let html = String::from_utf8(d.export_office(compare::OfficeFormat::Html)).unwrap();
    assert!(html.contains("style=\"color:#0D3B2E\">Annual Report"), "{html}");
    let pptx = d.export_office(compare::OfficeFormat::Pptx);
    assert!(pptx.starts_with(b"PK"));
    assert!(pptx.windows(b"ppt/slides/slide1.xml".len()).any(|w| w == b"ppt/slides/slide1.xml"));
    let blocks = &d.export_pages()[0].blocks;
    assert!(blocks.iter().any(|b| b.text == "Annual Report" && b.color == [0.05, 0.23, 0.18]), "{blocks:?}");
}

#[test]
fn office_export_positions_follow_the_displayed_crop_rotation_and_units() {
    use pdfcraft_cos::{Document as CosDocument, ObjRef, Object, SaveOptions, write_full};
    let mut pdf = CosDocument::open(Arc::new(fixture(1))).unwrap();
    let mut page = pdf.get(ObjRef::new(4, 0)).as_dict().unwrap().clone();
    page.set("CropBox", Object::Array([10, 20, 190, 280].map(Object::Int).to_vec()));
    page.set("Rotate", Object::Int(90));
    page.set("UserUnit", Object::Int(2));
    pdf.set(ObjRef::new(4, 0), page);
    let mut session = Session::new();
    let id = session.open("turned.pdf", None, Arc::new(write_full(&pdf, &SaveOptions::default()).unwrap()), None).unwrap();
    let doc = session.get(id).unwrap();
    let pages = doc.export_pages();
    let b = &pages[0].blocks[0];
    assert!((b.rotation + 90.0).abs() < 0.01, "clockwise page rotation: {b:?}");
    assert!((b.rect[0] - 248.0).abs() < 0.01, "crop and UserUnit applied: {b:?}");
    assert_eq!(b.size, 48.0);
    assert_eq!((pages[0].width, pages[0].height), (520.0, 360.0));
}

#[test]
fn guard_turns_a_panic_into_an_error() {
    assert_eq!(guard(|| 7), Ok(7));
    assert_eq!(guard(|| -> u8 { panic!("boom") }), Err("boom".to_string()));
    let n = 3;
    assert_eq!(guard(|| -> u8 { panic!("page {n} is bad") }), Err("page 3 is bad".to_string()));
}

#[test]
fn measurement_edits_are_transactional_and_honour_annotation_permissions() {
    let mut session = Session::default();
    let id = session.open("plan.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let m = measure::NewMeasurement {
        page: 0,
        kind: measure::Kind::Distance,
        points: vec![[10.0, 20.0], [40.0, 60.0]],
        scale: measure::Scale::new(0.1, "m", 2).unwrap(),
        style: Style::default(),
        label: "Wall".into(),
        author: "Tester".into(),
    };
    session.apply(id, Edit::AddMeasurement(m.clone())).unwrap();
    let before = session.get(id).unwrap().bytes.clone();
    assert_eq!(session.get(id).unwrap().measurements().unwrap().measurements[0].reading.label, "5.00 m");
    let mut invalid = m.clone();
    invalid.points[1][0] = f64::INFINITY;
    assert!(session.apply(id, Edit::AddMeasurement(invalid)).is_err());
    assert_eq!(session.get(id).unwrap().bytes, before);
    session.undo(id).unwrap();
    assert!(session.get(id).unwrap().measurements().unwrap().measurements.is_empty());
    session.redo(id).unwrap();
    assert_eq!(session.get(id).unwrap().bytes, before);
    let p = pdfcraft_cos::Permissions { bits: 0, owner: false };
    assert_eq!(check_permission(&Edit::AddMeasurement(m), &p), Err(EditError::NotPermitted("comments")));
    assert_eq!(
        check_permission(
            &Edit::SetMeasurementScale { page: 0, bbox: [0.0, 0.0, 100.0, 100.0], name: "Detail".into(), scale: measure::Scale::default() },
            &p
        ),
        Err(EditError::NotPermitted("comments"))
    );
}

#[test]
fn dynamic_xfa_forms_are_laid_out_on_open_filled_and_saved_incrementally() {
    let original = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(3)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, original.clone(), None).expect("opens");
    let doc = s.get(id).unwrap();
    let x = doc.xfa.as_ref().expect("laid out from the template");
    assert_eq!((x.pages, x.fields), (2, 14), "{x:?}");
    assert!(x.warnings.is_empty(), "{:?}", x.warnings);
    assert_eq!(doc.info.pages.len(), 2, "the placeholder page is gone");
    assert_eq!(doc.info.xfa, Some(pdfcraft_render::Xfa::Dynamic), "still an XFA form for Adobe's viewers");
    assert!(!doc.dirty, "laying out is not an edit");
    assert!(doc.bytes.starts_with(&original[..]), "the layout is an appended revision; the original bytes stay");
    let names: Vec<&str> = doc.form.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"familyName") && names.contains(&"answer") && names.contains(&"what2"), "{names:?}");
    let family = doc.form.iter().find(|f| f.name == "familyName").unwrap();
    assert_eq!((family.tooltip.as_deref(), family.max_len), (Some("Your family name"), Some(30)));
    let answer = doc.form.iter().find(|f| f.name == "answer").unwrap();
    assert_eq!(answer.widgets.iter().filter_map(|w| w.on_state.clone()).collect::<Vec<_>>(), ["Y", "N"]);
    assert!(page_texts(&s, id)[0].contains("Sample Form"), "{:?}", page_texts(&s, id));
    // Fill it in and save: one more incremental revision on top.
    s.apply(id, Edit::SetFieldValue { name: "familyName".into(), value: FieldValue::Text("Singh".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "answer".into(), value: FieldValue::Radio(Some("N".into())) }).unwrap();
    assert!(s.get(id).unwrap().dirty);
    let saved = s.save_bytes(id).unwrap();
    assert!(saved.starts_with(&original[..]));
    // The datasets packet carries the values too, for Adobe's viewers.
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let data = pdfcraft_xfa::parse_datasets(&pdfcraft_xfa::read_packets(&cos).unwrap().unwrap().xdp).expect("a datasets packet");
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form[0].head[0].familyName[0]")), Some("Singh"));
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form[0].head[0].answer[0]")), Some("N"));
    let id2 = s.open("saved.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!(d2.info.pages.len(), 2, "a saved form is not laid out a second time");
    assert_eq!(d2.xfa.as_ref().map(|x| (x.pages, x.fields)), Some((2, 14)), "the layout is remembered");
    assert_eq!(d2.form.iter().find(|f| f.name == "familyName").unwrap().value, vec!["Singh".to_string()]);
    assert_eq!(d2.form.iter().find(|f| f.name == "answer").unwrap().value, vec!["N".to_string()]);
}

#[test]
fn a_signed_xfa_signature_box_shows_the_picture_the_file_holds() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("signed.pdf", None, Arc::new(pdfcraft_xfa::fixtures::signed_shell()), None).expect("opens");
    let doc = s.get(id).unwrap();
    assert_eq!(doc.xfa.as_ref().map(|x| (x.pages, x.fields)), Some((1, 2)));
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let out = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    let at = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * out.width + x) * 4) as usize;
        out.rgba[i..i + 4].try_into().unwrap()
    };
    // The signed box (3in by 1in from half an inch in) is filled with the signature's blue
    // picture; the unsigned one below it is not.
    assert_eq!(at(36 + 108, 36 + 36), [0, 0, 255, 255]);
    assert_ne!(at(36 + 108, 36 + 72 + 36), [0, 0, 255, 255]);
}

#[test]
fn an_xfa_form_without_a_template_opens_with_its_placeholder_and_a_warning() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell("<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"></xdp:xdp>"));
    let mut s = Session::new();
    let id = s.open("form.pdf", None, bytes, None).expect("opens");
    let doc = s.get(id).unwrap();
    assert!(doc.xfa.is_none());
    assert_eq!(doc.info.pages.len(), 1);
    assert!(doc.info.warnings.iter().any(|w| w.contains("could not be laid out") && w.contains("no template")), "{:?}", doc.info.warnings);
}

#[test]
fn dynamic_xfa_forms_open_with_the_values_and_rows_of_their_data() {
    let data = "<form><head><familyName>Kaur</familyName><born>2001-02-03</born><answer>Y</answer></head><table><row><what0>a</what0></row><row><what0>b</what0></row><row><what0>c</what0></row></table></form>";
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template_with_data(1, data)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, bytes, None).expect("opens");
    let doc = s.get(id).unwrap();
    let value = |n: &str| doc.form.iter().find(|f| f.name == n).unwrap_or_else(|| panic!("no field {n}")).value.clone();
    assert_eq!(value("familyName"), vec!["Kaur".to_string()]);
    assert_eq!(value("born"), vec!["2001-02-03".to_string()]);
    assert_eq!(value("answer"), vec!["Y".to_string()]);
    assert_eq!(value("what0_3"), vec!["c".to_string()], "three rows from the data: {:?}", doc.form.iter().map(|f| &f.name).collect::<Vec<_>>());
    assert!(!doc.dirty);
}

#[test]
fn static_xfa_forms_take_their_values_from_the_datasets_and_write_them_back() {
    let original = Arc::new(pdfcraft_xfa::fixtures::static_shell("<form1><page1><name>Ada</name><agree>1</agree></page1></form1>"));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("static.pdf", None, original.clone(), None).expect("opens");
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.xfa, Some(pdfcraft_render::Xfa::Static));
    assert!(doc.xfa.is_none(), "nothing was laid out");
    assert_eq!(doc.form.iter().find(|f| f.name == "form1[0].page1[0].name[0]").unwrap().value, vec!["Ada".to_string()]);
    assert_eq!(doc.form.iter().find(|f| f.name == "form1[0].page1[0].agree[0]").unwrap().value, vec!["1".to_string()]);
    assert!(!doc.dirty && doc.bytes.starts_with(&original[..]), "the values are an appended revision");
    // Rewriting the fields from the XFA data is recorded, not silent.
    let note = doc.info.warnings.iter().find(|w| w.contains("taken from this form's XFA data")).expect("a warning");
    assert!(note.starts_with("2 form field values") && note.contains("form1[0].page1[0].name[0]"), "{note}");
    s.apply(id, Edit::SetFieldValue { name: "form1[0].page1[0].name[0]".into(), value: FieldValue::Text("Grace".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "form1[0].page1[0].agree[0]".into(), value: FieldValue::Check(false) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let data = pdfcraft_xfa::parse_datasets(&pdfcraft_xfa::read_packets(&cos).unwrap().unwrap().xdp).unwrap();
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].name[0]")), Some("Grace"));
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].agree[0]")), Some(""), "unchecked, with no off value");
    // Reopening agrees with itself: nothing to apply, nothing dirty.
    let id2 = s.open("again.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!(d2.form.iter().find(|f| f.name == "form1[0].page1[0].name[0]").unwrap().value, vec!["Grace".to_string()]);
    assert!(!d2.dirty);
    assert!(!d2.info.warnings.iter().any(|w| w.contains("taken from this form's XFA data")), "nothing was rewritten");
}

#[test]
fn xfa_data_no_field_binds_to_survives_an_edit_and_save() {
    // Regression: editing a field replaced the whole data element with the fields' values.
    let data = concat!(
        "<form1><page1><name>Ada</name><agree>1</agree><extra xmlns:my=\"urn:my\"><my:note id=\"7\">keep</my:note></extra></page1>",
        "<history><entry><when>2020</when></entry></history></form1><my:other xmlns:my=\"urn:my\"><my:x>unbound</my:x></my:other>"
    );
    let original = Arc::new(pdfcraft_xfa::fixtures::static_shell(data));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("static.pdf", None, original, None).expect("opens");
    s.apply(id, Edit::SetFieldValue { name: "form1[0].page1[0].name[0]".into(), value: FieldValue::Text("Grace".into()) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let xdp = pdfcraft_xfa::read_packets(&cos).unwrap().unwrap().xdp;
    for kept in [
        "<extra xmlns:my=\"urn:my\"><my:note id=\"7\">keep</my:note></extra>",
        "<history><entry><when>2020</when></entry></history>",
        "<my:other xmlns:my=\"urn:my\"><my:x>unbound</my:x></my:other>",
    ] {
        assert!(xdp.contains(kept), "lost {kept:?}: {xdp}");
    }
    let data = pdfcraft_xfa::parse_datasets(&xdp).unwrap();
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].name[0]")), Some("Grace"));
    assert_eq!(data.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].agree[0]")), Some("1"));
    // A value that can't be written is reported on the document.
    let original = Arc::new(pdfcraft_xfa::fixtures::static_shell("<form1><page1><name><b>rich</b></name></page1></form1>"));
    let id = s.open("rich.pdf", None, original, None).expect("opens");
    s.apply(id, Edit::SetFieldValue { name: "form1[0].page1[0].name[0]".into(), value: FieldValue::Text("plain".into()) }).unwrap();
    let doc = s.get(id).unwrap();
    assert!(doc.info.warnings.iter().any(|w| w.contains("structured content")), "{:?}", doc.info.warnings);
    assert!(doc.xfa_warnings.iter().any(|w| w.contains("structured content")));
}

#[test]
fn xfa_choice_lists_signature_and_picture_fields_open_fill_script_and_save() {
    let data = "<form><page1><country>Japan</country><langs>English\nSpanish</langs></page1></form>";
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("fields.pdf", None, bytes, None).expect("opens");
    let field = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).cloned().unwrap_or_else(|| panic!("no field {n}"));
    use pdfcraft_forms::FieldKind as K;
    // The forms layer sees a combo box with its options and the data's saved value, a
    // multi-select list with both picks, an editable combo, a password field and a signature.
    let country = field(&s, "country");
    assert_eq!((country.kind, country.value.clone()), (K::Combo, vec!["JP".to_string()]));
    assert_eq!(country.options, vec![("CA".into(), "Canada".into()), ("FR".into(), "France".into()), ("JP".into(), "Japan".into())]);
    let langs = field(&s, "langs");
    assert_eq!(langs.kind, K::List);
    assert!(langs.has(pdfcraft_forms::flags::MULTI_SELECT));
    assert_eq!(langs.value, vec!["English".to_string(), "Spanish".to_string()]);
    assert!(field(&s, "other").has(pdfcraft_forms::flags::EDIT));
    assert!(field(&s, "pin").has(pdfcraft_forms::flags::PASSWORD));
    assert_eq!(field(&s, "sign").kind, K::Signature);
    // Scripts read a choice list's saved value.
    assert_eq!(field(&s, "summary").value, vec!["Country: JP".to_string()], "{:?}", s.take_js_output(id));
    // Choosing another item recalculates; the list takes several values; a typed value is kept
    // in the editable list and refused in the fixed one.
    s.apply(id, Edit::SetFieldValue { name: "country".into(), value: FieldValue::Choice(vec!["CA".into()]) }).unwrap();
    assert_eq!(field(&s, "summary").value, vec!["Country: CA".to_string()]);
    s.apply(id, Edit::SetFieldValue { name: "langs".into(), value: FieldValue::Choice(vec!["French".into(), "Spanish".into()]) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "other".into(), value: FieldValue::Text("typed".into()) }).unwrap();
    assert!(s.apply(id, Edit::SetFieldValue { name: "country".into(), value: FieldValue::Choice(vec!["Mars".into()]) }).is_err());
    // Saved: the datasets hold the saved values, several on separate lines; reopened, the
    // fields and the calculation are what they were.
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let d = pdfcraft_xfa::data_of(&cos).unwrap();
    assert_eq!(d.text_at(&pdfcraft_xfa::som_to_path("form[0].page1[0].country[0]")), Some("CA"));
    assert_eq!(d.text_at(&pdfcraft_xfa::som_to_path("form[0].page1[0].langs[0]")), Some("French\nSpanish"));
    assert_eq!(d.text_at(&pdfcraft_xfa::som_to_path("form[0].page1[0].other[0]")), Some("typed"));
    let id2 = s.open("again.pdf", None, saved.clone(), None).unwrap();
    let d2 = s.get(id2).unwrap();
    let f2 = |n: &str| d2.form.iter().find(|f| f.name == n).unwrap().value.clone();
    assert_eq!(f2("country"), vec!["CA".to_string()]);
    assert_eq!(f2("langs"), vec!["French".to_string(), "Spanish".to_string()]);
    assert_eq!(f2("summary"), vec!["Country: CA".to_string()]);
    // The PNG of the image field and the GIF of the draw are pictures on the page.
    assert_eq!(s.get(id).unwrap().page_images(0).len(), 2);
    // Filled in by another viewer since: saved values, several on separate lines, and shown
    // text (an older viewer's), are taken on reopen; shown text that means the current value
    // is not a change.
    let mut cos = pdfcraft_cos::Document::open(saved).unwrap();
    pdfcraft_xfa::write_data_value(&mut cos, &pdfcraft_xfa::som_to_path("form[0].page1[0].langs[0]"), "English\nSpanish").unwrap();
    pdfcraft_xfa::write_data_value(&mut cos, &pdfcraft_xfa::som_to_path("form[0].page1[0].country[0]"), "Canada").unwrap();
    let edited = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap());
    let id3 = s.open("elsewhere.pdf", None, edited, None).unwrap();
    let d3 = s.get(id3).unwrap();
    let f3 = |n: &str| d3.form.iter().find(|f| f.name == n).unwrap().value.clone();
    assert_eq!(f3("langs"), vec!["English".to_string(), "Spanish".to_string()]);
    assert_eq!(f3("country"), vec!["CA".to_string()]);
    let taken: Vec<&String> = d3.info.warnings.iter().filter(|w| w.contains("another viewer")).collect();
    assert_eq!(taken.len(), 1, "{:?}", d3.info.warnings);
    assert!(taken[0].contains("langs") && !taken[0].contains("country"), "{}", taken[0]);
}

#[test]
fn xfa_data_exports_imports_and_pictures_round_trip_through_the_session() {
    use pdfcraft_xfa::som_to_path;
    let data = "<form><page1><country>JP</country><langs>English\nSpanish</langs></page1></form>";
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("fields.pdf", None, bytes, None).expect("opens");
    let field = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).cloned().unwrap_or_else(|| panic!("no field {n}"));
    // Export: XML is the datasets document, XDP wraps it; the fields' current values are in it.
    s.apply(id, Edit::SetFieldValue { name: "country".into(), value: FieldValue::Choice(vec!["CA".into()]) }).unwrap();
    let xml = String::from_utf8(s.export_data(id, DataFormat::Xml, false, true).unwrap()).unwrap();
    assert!(xml.starts_with("<?xml") && xml.contains("<form") && xml.contains("<country>CA</country>") && !xml.contains("<xfa:datasets"), "{xml}");
    let xdp = String::from_utf8(s.export_data(id, DataFormat::Xdp, false, true).unwrap()).unwrap();
    assert!(xdp.contains("<xdp:xdp") && xdp.contains("<country>CA</country>") && xdp.contains("href=\"fields.pdf\""), "{xdp}");
    // Import: the data file's values replace the form's; the calculation runs; undo brings
    // the old values back.
    let file = "<form><page1><country>FR</country><langs>French</langs><pin>1234</pin></page1></form>";
    s.apply(id, Edit::ImportData { name: "data.xml".into(), bytes: Arc::new(file.as_bytes().to_vec()) }).unwrap();
    assert_eq!(field(&s, "country").value, vec!["FR".to_string()]);
    assert_eq!(field(&s, "langs").value, vec!["French".to_string()]);
    assert_eq!(field(&s, "pin").value, vec!["1234".to_string()]);
    assert_eq!(field(&s, "summary").value, vec!["Country: FR".to_string()], "{:?}", s.take_js_output(id));
    s.undo(id).unwrap();
    assert_eq!(field(&s, "country").value, vec!["CA".to_string()]);
    s.redo(id).unwrap();
    assert_eq!(field(&s, "country").value, vec!["FR".to_string()]);
    // A file in another encoding, and one with a long comment before its root, import too.
    let latin1: Vec<u8> =
        "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><form><page1><other>Société</other></page1></form>".chars().map(|c| c as u32 as u8).collect();
    s.apply(id, Edit::ImportData { name: "l1.xml".into(), bytes: Arc::new(latin1) }).unwrap();
    assert_eq!(field(&s, "other").value, vec!["Société".to_string()]);
    let commented = format!("<!-- {} --><form><page1><other>after</other></page1></form>", "x".repeat(5000));
    s.apply(id, Edit::ImportData { name: "c.xml".into(), bytes: Arc::new(commented.into_bytes()) }).unwrap();
    assert_eq!(field(&s, "other").value, vec!["after".to_string()]);
    let utf16: Vec<u8> = "<form><page1><other>wide</other></page1></form>".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    s.apply(id, Edit::ImportData { name: "w.xml".into(), bytes: Arc::new([&[0xFF, 0xFE][..], &utf16].concat()) }).unwrap();
    assert_eq!(field(&s, "other").value, vec!["wide".to_string()]);
    let shift_jis = b"<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><form/>".to_vec();
    assert!(s.apply(id, Edit::ImportData { name: "sj.xml".into(), bytes: Arc::new(shift_jis) }).is_err());
    // A data file for another form is refused.
    assert!(s.apply(id, Edit::ImportData { name: "o.xml".into(), bytes: Arc::new(b"<other><x>1</x></other>".to_vec()) }).is_err());
    assert_eq!(field(&s, "other").value, vec!["wide".to_string()]);
    // XFDF still goes the usual way on an XFA form.
    let xfdf =
        "<?xml version=\"1.0\"?><xfdf xmlns=\"http://ns.adobe.com/xfdf/\"><fields><field name=\"pin\"><value>9999</value></field></fields></xfdf>";
    s.apply(id, Edit::ImportData { name: "d.xfdf".into(), bytes: Arc::new(xfdf.as_bytes().to_vec()) }).unwrap();
    assert_eq!(field(&s, "pin").value, vec!["9999".to_string()]);
    assert_eq!(field(&s, "country").value, vec!["FR".to_string()]);
    // A picture chosen for the image field goes into the data and onto the page.
    let png = pdfcraft_xfa::fixtures::tiny_png();
    assert_eq!(field(&s, "photo").button, Some(pdfcraft_forms::af::ButtonAction::ImportIcon), "clicking it picks a picture");
    s.apply(id, Edit::SetFieldImage { name: "photo".into(), image: Arc::new(pdfcraft_xfa::fixtures::TINY_GIF.to_vec()) }).unwrap();
    let cos = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
    let d = pdfcraft_xfa::data_of(&cos).unwrap();
    assert!(d.text_at(&som_to_path("form[0].page1[0].photo[0]")).unwrap().starts_with("R0lGODlh"));
    assert!(pdfcraft_xfa::read_packets(&cos).unwrap().unwrap().xdp.contains("xfa:contentType=\"image/gif\""));
    assert_eq!(s.get(id).unwrap().page_images(0).len(), 2, "the field's picture (now the GIF) and the logo");
    // Only pictures the form can show; only image fields.
    assert!(s.apply(id, Edit::SetFieldImage { name: "photo".into(), image: Arc::new(b"BM\0\0\0\0".to_vec()) }).is_err());
    assert!(s.apply(id, Edit::SetFieldImage { name: "country".into(), image: Arc::new(pdfcraft_xfa::fixtures::TINY_GIF.to_vec()) }).is_err());
    // One datasets stream per edit, however many steps it took.
    let before = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap().object_numbers().len();
    s.apply(id, Edit::SetFieldImage { name: "photo".into(), image: Arc::new(pdfcraft_xfa::fixtures::TINY_GIF.to_vec()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "pin".into(), value: FieldValue::Text("1".into()) }).unwrap();
    let after = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
    let datasets = after
        .object_numbers()
        .into_iter()
        .filter(|n| matches!(&*after.get(pdfcraft_cos::ObjRef { num: *n, generation: 0 }), pdfcraft_cos::Object::Stream(st) if st.decoded().is_ok_and(|b| b.starts_with(b"<xfa:datasets"))))
        .count();
    assert!(datasets <= 3, "{datasets} datasets streams (one per edit at most), {before} objects before");
    s.apply(id, Edit::SetFieldImage { name: "photo".into(), image: Arc::new(png) }).unwrap();
    let cos = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
    assert!(pdfcraft_xfa::data_of(&cos).unwrap().text_at(&som_to_path("form[0].page1[0].photo[0]")).unwrap().starts_with("iVBOR"));
    // Reopened: the picture and the imported values are what they were.
    let id2 = s.open("again.pdf", None, s.save_bytes(id).unwrap(), None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!(d2.form.iter().find(|f| f.name == "country").unwrap().value, vec!["FR".to_string()]);
    assert_eq!(d2.page_images(0).len(), 2);
}

#[test]
fn xfa_data_import_on_a_static_form_replaces_every_value_and_pictures_reach_its_data() {
    let original = Arc::new(pdfcraft_xfa::fixtures::static_shell("<form1><page1><name>Ada</name><agree>1</agree></page1></form1>"));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("static.pdf", None, original, None).expect("opens");
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name.ends_with(n)).map(|f| f.value.clone()).unwrap_or_default();
    assert_eq!(value(&s, "name[0]"), vec!["Ada".to_string()]);
    assert_eq!(value(&s, "agree[0]"), vec!["1".to_string()]);
    // The file names only `name`: `agree` is emptied too, since the data was replaced.
    s.apply(id, Edit::ImportData { name: "d.xml".into(), bytes: Arc::new(b"<form1><page1><name>Bob</name></page1></form1>".to_vec()) }).unwrap();
    assert_eq!(value(&s, "name[0]"), vec!["Bob".to_string()]);
    assert!(value(&s, "agree[0]").is_empty(), "{:?}", value(&s, "agree[0]"));
    let cos = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
    let d = pdfcraft_xfa::data_of(&cos).unwrap();
    assert_eq!(d.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].name[0]")), Some("Bob"));
    assert!(d.text_at(&pdfcraft_xfa::som_to_path("form1[0].page1[0].agree[0]")).is_none_or(str::is_empty));
    let xml = String::from_utf8(s.export_data(id, DataFormat::Xml, false, true).unwrap()).unwrap();
    assert!(xml.contains("<name>Bob</name>") && !xml.contains("<agree>1</agree>"), "{xml}");
}

#[test]
fn xfa_data_import_adds_and_removes_rows_of_a_dynamic_form() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("rows.pdf", None, bytes, None).expect("opens");
    let names = |s: &Session| s.get(id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).map(|f| f.value.clone()).unwrap_or_default();
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("amount")).count(), 1);
    let file = "<form><page1><qty>3</qty><table><row><item>a</item><amount>10</amount></row><row><item>b</item><amount>32</amount></row><row><item>c</item><amount>0.5</amount></row></table></page1></form>";
    s.apply(id, Edit::ImportData { name: "rows.xml".into(), bytes: Arc::new(file.as_bytes().to_vec()) }).unwrap();
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("amount")).count(), 3, "{:?}", names(&s));
    assert_eq!(value(&s, "total"), vec!["15".to_string()], "qty 3 × price 5, calculated after the import: {:?}", s.take_js_output(id));
    assert_eq!(value(&s, "grand"), vec!["42.5".to_string()]);
    // More rows than the layout shows: the document says so.
    let rows: String = (0..60).map(|i| format!("<row><item>r{i}</item><amount>1</amount></row>")).collect();
    let file = format!("<form><page1><qty>1</qty><table>{rows}</table></page1></form>");
    s.apply(id, Edit::ImportData { name: "many.xml".into(), bytes: Arc::new(file.into_bytes()) }).unwrap();
    let out = s.take_js_output(id);
    assert!(out.errors.iter().chain(out.console.iter()).any(|l| l.contains("60 rows")), "{out:?}");
    // A file with one row takes the others away.
    let file = "<form><page1><qty>1</qty><table><row><item>only</item><amount>7</amount></row></table></page1></form>";
    s.apply(id, Edit::ImportData { name: "one.xml".into(), bytes: Arc::new(file.as_bytes().to_vec()) }).unwrap();
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("amount")).count(), 1, "{:?}", names(&s));
    assert_eq!(value(&s, "grand"), vec!["7".to_string()]);
    // Not an XFA data file on an XFA form: refused with the usual message, nothing changed.
    assert!(s.apply(id, Edit::ImportData { name: "junk.xml".into(), bytes: Arc::new(b"<a><b></a>".to_vec()) }).is_err());
    assert_eq!(value(&s, "grand"), vec!["7".to_string()]);
    // The automation tool's view: export then import through a file round-trips the rows.
    let out = s.export_data(id, DataFormat::Xdp, false, true).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("<item>only</item>"));
}

#[test]
fn hundreds_of_xfa_calculations_run_in_one_engine_within_the_open_budget() {
    let (sections, rows) = (10, 20);
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::many_calculations_template(sections, rows)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let started = std::time::Instant::now();
    let id = s.open("many.pdf", None, bytes, None).expect("opens");
    let elapsed = started.elapsed();
    let out = s.take_js_output(id);
    assert!(!out.errors.iter().any(|e| e.contains("were skipped") || e.contains("stopped")), "{:?}", out.errors);
    let form = &s.get(id).unwrap().form;
    let totals: Vec<&pdfcraft_forms::Field> = form.iter().filter(|f| f.name.starts_with("total")).collect();
    assert_eq!(totals.len(), sections * rows);
    assert!(totals.iter().all(|f| !f.value.is_empty()), "every row's total was calculated");
    let sums: Vec<&pdfcraft_forms::Field> = form.iter().filter(|f| f.name.starts_with("sum")).collect();
    assert_eq!(sums.len(), sections);
    // 2 × (1 + 2 + … + rows)
    let expect = (rows * (rows + 1)).to_string();
    assert!(sums.iter().all(|f| f.value == vec![expect.clone()]), "{:?}", sums.iter().map(|f| f.value.clone()).collect::<Vec<_>>());
    eprintln!("{} calculate scripts on open in {elapsed:?}", sections * rows + sections);
    // A change recalculates them all again, well within the event budget.
    let started = std::time::Instant::now();
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("100".into()) }).unwrap();
    let out = s.take_js_output(id);
    assert!(!out.errors.iter().any(|e| e.contains("were skipped")), "{:?}", out.errors);
    assert_eq!(s.get(id).unwrap().form.iter().find(|f| f.name == "total").unwrap().value, vec!["200".to_string()]);
    assert_eq!(s.get(id).unwrap().form.iter().find(|f| f.name == "sum").unwrap().value, vec![(rows * (rows + 1) - 2 + 200).to_string()]);
    eprintln!("recalculated after a change in {:?}", started.elapsed());
}

#[test]
fn xfa_scripts_of_one_event_see_the_form_as_the_engine_holds_it() {
    // In document order: `a` holds 1; `b`'s calculate writes `a` then fails; `c`'s calculate
    // reads `a`. A failed script's half-done changes reach nobody. And `d` sets a choice list
    // by its shown text: the next script reads the saved value the engine kept.
    let tpl = pdfcraft_xfa::fixtures::fields_template("<form><page1><country>JP</country></page1></form>").replace(
        r#"<field name="summary" w="3in" h="0.3in" access="readOnly"><ui><textEdit/></ui>"#,
        r#"<field name="a" w="1in" h="0.3in"><ui><numericEdit/></ui><value><integer>1</integer></value></field>
  <field name="b" w="1in" h="0.3in"><ui><numericEdit/></ui><calculate><script contentType="application/x-javascript">a.rawValue = 99; throw new Error("boom");</script></calculate></field>
  <field name="c" w="1in" h="0.3in"><ui><numericEdit/></ui><calculate><script contentType="application/x-javascript">a.rawValue + 1</script></calculate></field>
  <field name="d" w="1in" h="0.3in"><ui><textEdit/></ui><calculate><script contentType="application/x-javascript">country.rawValue = "Canada"; "set"</script></calculate></field>
  <field name="e" w="1in" h="0.3in"><ui><textEdit/></ui><calculate><script>country</script></calculate></field>
  <field name="summary" w="3in" h="0.3in" access="readOnly"><ui><textEdit/></ui>"#,
    );
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("iso.pdf", None, bytes, None).expect("opens");
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).map(|f| f.value.clone()).unwrap_or_default();
    let out = s.take_js_output(id);
    assert!(out.errors.iter().any(|e| e.contains("boom")), "{out:?}");
    assert_eq!(value(&s, "a"), vec!["1".to_string()], "the failed script's write reached nothing");
    assert_eq!(value(&s, "c"), vec!["2".to_string()]);
    assert_eq!(value(&s, "country"), vec!["CA".to_string()], "shown text mapped to the saved value");
    assert_eq!(value(&s, "e"), vec!["CA".to_string()], "the next script reads the saved value");
    assert_eq!(value(&s, "summary"), vec!["Country: CA".to_string()]);
}

#[test]
fn xfa_scripts_initialize_calculate_validate_toggle_and_add_rows() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("scripted.pdf", None, bytes, None).expect("opens");
    let add_row = s.get(id).unwrap().form.iter().find(|f| f.name == "addRow").expect("the XFA button is in the form snapshot");
    assert!(matches!(add_row.button.as_ref(), Some(pdfcraft_forms::af::ButtonAction::Script(_))));
    let value = |s: &Session, n: &str| {
        s.get(id).unwrap().form.iter().find(|f| f.name == n).map(|f| f.value.clone()).unwrap_or_else(|| panic!("no field {n}"))
    };
    let names = |s: &Session| s.get(id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    // On open: the initialize script set qty, the calculations ran, nothing is dirty.
    assert_eq!(value(&s, "qty"), vec!["2".to_string()]);
    assert_eq!(value(&s, "total"), vec!["10".to_string()], "{:?}", s.take_js_output(id));
    assert_eq!(value(&s, "grand"), vec!["0".to_string()]);
    assert!(!s.get(id).unwrap().xfa_scripts_off());
    assert!(!s.get(id).unwrap().dirty);
    assert!(!names(&s).iter().any(|n| n == "note"), "details is hidden");
    // A change recalculates.
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("3".into()) }).unwrap();
    assert_eq!(value(&s, "total"), vec!["15".to_string()], "{:?}", s.take_js_output(id));
    // A failing validate script shows its message; the value stays, as in Acrobat.
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("500".into()) }).unwrap();
    let out = s.take_js_output(id);
    assert!(out.alerts.iter().any(|a| a == "Quantity must be 100 or less"), "{out:?}");
    assert_eq!(value(&s, "total"), vec!["2500".to_string()]);
    // A button adds a row: new fields, same page, one undo step.
    let before = names(&s).len();
    let o = s.run_javascript(id, "", Some("addRow")).unwrap();
    assert_eq!(o.error, None);
    let after = names(&s);
    assert_eq!(after.len(), before + 2, "{after:?}");
    assert!(after.iter().any(|n| n == "amount_2"));
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Run form script"));
    s.apply(id, Edit::SetFieldValue { name: "amount".into(), value: FieldValue::Text("10".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "amount_2".into(), value: FieldValue::Text("32".into()) }).unwrap();
    assert_eq!(value(&s, "grand"), vec!["42".to_string()], "{:?}", s.take_js_output(id));
    // Message boxes reach the viewer.
    let o = s.run_javascript(id, "", Some("hello")).unwrap();
    assert_eq!(o.alerts, vec!["Hello 500".to_string()]);
    // The check box shows the hidden subform; undo hides it again.
    s.apply(id, Edit::SetFieldValue { name: "more".into(), value: FieldValue::Check(true) }).unwrap();
    assert!(names(&s).iter().any(|n| n == "note"), "{:?} {:?}", names(&s), s.take_js_output(id));
    s.undo(id).unwrap();
    assert!(!names(&s).iter().any(|n| n == "note"));
    s.redo(id).unwrap();
    assert!(names(&s).iter().any(|n| n == "note"));
    // Removing the row takes its amount out of the sum.
    s.run_javascript(id, "", Some("removeRow")).unwrap();
    assert!(!names(&s).iter().any(|n| n == "amount_2"));
    assert_eq!(value(&s, "grand"), vec!["10".to_string()]);
    // FormCalc scripts run too.
    let o = s.run_javascript(id, "", Some("legacy")).unwrap();
    assert_eq!(o.error, None);
    assert_eq!(o.alerts, vec!["FormCalc".to_string()]);
    // Saved and reopened: the visible subform, the values and the rows are what they were.
    let saved = s.save_bytes(id).unwrap();
    let id2 = s.open("again.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    let n2: Vec<&str> = d2.form.iter().map(|f| f.name.as_str()).collect();
    assert!(n2.contains(&"note") && !n2.contains(&"amount_2"), "{n2:?}");
    assert_eq!(d2.form.iter().find(|f| f.name == "grand").unwrap().value, vec!["10".to_string()]);
    assert_eq!(d2.form.iter().find(|f| f.name == "qty").unwrap().value, vec!["500".to_string()]);
    assert!(!d2.dirty);
}

/// A repeating table inside an area of a positioned page (as in real Designer forms): every
/// row is laid out, the values Adobe wrote (under the area's parent: areas are
/// not data scopes) are read, a FormCalc total over all rows computes, and what is filled here
/// is written back where Adobe's viewers read it, with no element for the area.
#[test]
fn xfa_rows_in_areas_are_laid_out_read_calculated_and_written_where_adobe_binds_them() {
    let data = "<form><page><table><row><reason>Regular</reason><days>4</days></row><row><reason/><days/></row><row><reason/><days/></row></table><carried>5</carried></page></form>";
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::leave_template(data)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("leave.pdf", None, bytes, None).expect("opens");
    let value = |s: &Session, n: &str| {
        s.get(id).unwrap().form.iter().find(|f| f.name == n).unwrap_or_else(|| panic!("no field {n}")).value.first().cloned().unwrap_or_default()
    };
    let names = |s: &Session| s.get(id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    // Three rows (occur min="3"), not one.
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("reason")).count(), 3, "{:?}", names(&s));
    // Adobe's data, bound past the area.
    assert_eq!((value(&s, "reason"), value(&s, "days"), value(&s, "carried")), ("Regular".into(), "4".into(), "5".into()));
    // The total walks rows 0 to 2: 5 + 30 - 4.
    assert_eq!(value(&s, "rest"), "31", "{:?}", s.take_js_output(id));
    // A second regular row recalculates it.
    s.apply(id, Edit::SetFieldValue { name: "reason_2".into(), value: FieldValue::Text("Regular".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "days_2".into(), value: FieldValue::Text("2".into()) }).unwrap();
    assert_eq!(value(&s, "rest"), "29", "{:?}", s.take_js_output(id));
    assert!(s.take_js_output(id).errors.is_empty());
    // Written where Adobe reads it: no element for the area, the rows under the table.
    let cos = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
    let d = pdfcraft_xfa::data_of(&cos).unwrap();
    let path = |som: &str| pdfcraft_xfa::som_to_path(som);
    assert_eq!(d.count(&path("form[0].page[0]"), "box"), 0, "an element for the area was written");
    assert_eq!(d.count(&path("form[0].page[0].table[0]"), "row"), 3);
    assert_eq!(d.text_at(&path("form[0].page[0].table[0].row[1].days[0]")), Some("2"));
    assert_eq!(d.text_at(&path("form[0].page[0].rest[0]")), Some("29"));
    // Reopened, the values come back from that data.
    let mut s2 = Session::new().with_clock(|| 1_700_000_000);
    let id2 = s2.open("again.pdf", None, s.get(id).unwrap().bytes.clone(), None).expect("reopens");
    let v2 = |n: &str| s2.get(id2).unwrap().form.iter().find(|f| f.name == n).unwrap().value.first().cloned().unwrap_or_default();
    assert_eq!((v2("days_2"), v2("rest")), ("2".into(), "29".into()));
}

#[test]
fn a_value_a_script_sets_reaches_every_field_bound_to_the_same_data_node() {
    // `carried` inside the area and a second `carried` outside it bind to one data node (areas
    // are not data scopes). In document order: `setter` writes the inner one, `echo` reads the
    // outer one in the same event, and the saved data holds the one value.
    let tpl = pdfcraft_xfa::fixtures::leave_template("<form><page><carried>5</carried></page></form>")
        .replace(
            r#"    <field name="rest" y="2.5in" w="2in" h="0.3in" access="readOnly">"#,
            r#"    <field name="setter" y="3in" w="2in" h="0.3in"><ui><numericEdit/></ui><calculate><script>carried = 9
9</script></calculate></field>
    <field name="rest" y="2.5in" w="2in" h="0.3in" access="readOnly">"#,
        )
        .replace(
            "  </subform>\n </subform>\n</subform>",
            r#"  </subform>
  <field name="carried" y="8.2in" w="2in" h="0.3in"><ui><numericEdit/></ui></field>
  <field name="echo" y="8.5in" w="2in" h="0.3in"><ui><numericEdit/></ui><calculate><script>carried + 0</script></calculate></field>
 </subform>
</subform>"#,
        );
    assert!(tpl.contains("name=\"echo\"") && tpl.contains("name=\"setter\""), "the fixture was reshaped");
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("shared.pdf", None, bytes, None).expect("opens");
    let out = s.take_js_output(id);
    assert!(out.errors.is_empty(), "{out:?}");
    let values = |s: &Session, id: DocId, n: &str| {
        s.get(id).unwrap().form.iter().filter(|f| f.name.starts_with(n)).map(|f| f.value.join("")).collect::<Vec<_>>()
    };
    assert_eq!(values(&s, id, "carried"), vec!["9".to_string(), "9".to_string()], "both fields show the node's value");
    assert_eq!(values(&s, id, "echo"), vec!["9".to_string()], "read in the same event the setter ran in");
    let cos = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
    let d = pdfcraft_xfa::data_of(&cos).unwrap();
    assert_eq!(d.text_at(&pdfcraft_xfa::som_to_path("form[0].page[0].carried[0]")), Some("9"));
    assert_eq!(d.count(&pdfcraft_xfa::som_to_path("form[0].page[0]"), "carried"), 1, "one data node");
    // The inner field hidden (no widget): the outer widget still takes the node's value, and
    // an unrelated edit does not write the old value back over it.
    let hidden = Arc::new(pdfcraft_xfa::fixtures::shell(
        &tpl.replace(r#"<field name="carried" y="1.5in""#, r#"<field name="carried" presence="hidden" y="1.5in""#),
    ));
    let id = s.open("hidden.pdf", None, hidden, None).expect("opens");
    assert_eq!(values(&s, id, "carried"), vec!["9".to_string()]);
    assert_eq!(values(&s, id, "echo"), vec!["9".to_string()]);
    s.apply(id, Edit::SetFieldValue { name: "allowance".into(), value: FieldValue::Text("31".into()) }).unwrap();
    assert_eq!(values(&s, id, "carried"), vec!["9".to_string()]);
    let cos = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
    assert_eq!(pdfcraft_xfa::data_of(&cos).unwrap().text_at(&pdfcraft_xfa::som_to_path("form[0].page[0].carried[0]")), Some("9"));
    // A check box bound to the node a text field sets: checked by its own on state.
    let checkbox = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl.replace(
        r#"<field name="carried" y="1.5in" w="2in" h="0.3in"><ui><numericEdit/></ui></field>"#,
        r#"<field name="carried" y="1.5in" w="2in" h="0.3in"><ui><checkButton/></ui><items><integer>9</integer><integer>0</integer></items></field>"#,
    )));
    let id = s.open("check.pdf", None, checkbox, None).expect("opens");
    let carried: Vec<(pdfcraft_forms::FieldKind, Vec<String>)> =
        s.get(id).unwrap().form.iter().filter(|f| f.name.starts_with("carried")).map(|f| (f.kind, f.value.clone())).collect();
    assert_eq!(
        carried,
        vec![(pdfcraft_forms::FieldKind::CheckBox, vec!["9".to_string()]), (pdfcraft_forms::FieldKind::Text, vec!["9".to_string()])],
        "{carried:?}"
    );
}

#[test]
fn flattening_an_xfa_form_bakes_its_pages_and_takes_the_xfa_out() {
    let data = "<form><page1><country>JP</country><langs>English\nSpanish</langs></page1></form>";
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data)));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("fields.pdf", None, bytes, None).expect("opens");
    assert_eq!(s.get(id).unwrap().info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
    s.apply(id, Edit::SetFieldValue { name: "other".into(), value: FieldValue::Text("typed here".into()) }).unwrap();
    s.apply(id, Edit::Flatten { comments: false, fields: true }).unwrap();
    let d = s.get(id).unwrap();
    assert!(d.form.is_empty(), "no fields remain");
    assert_eq!(d.info.xfa, None, "no longer an XFA form: Adobe's viewers show the baked pages");
    assert!(d.xfa.is_none());
    let texts = page_texts(&s, id).join("\n");
    for want in ["Japan", "typed here", "Country: JP", "12345"] {
        assert!(texts.contains(want), "{want} is page content now: {texts}");
    }
    // Saved and reopened: a plain PDF, the same page content, nothing of the XFA left.
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    assert!(pdfcraft_xfa::read_packets(&cos).unwrap().is_none());
    let id2 = s.open("flat.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!((d2.info.xfa, d2.form.len()), (None, 0));
    assert!(page_texts(&s, id2).join("\n").contains("typed here"));
    // Undone, the form is a laid-out XFA form again.
    s.undo(id).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
    assert_eq!(d.form.iter().find(|f| f.name == "other").unwrap().value, vec!["typed here".to_string()]);
    // Flattening comments alone leaves the XFA form as it is.
    s.apply(id, Edit::Flatten { comments: true, fields: false }).unwrap();
    assert_eq!(s.get(id).unwrap().info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
}

#[test]
fn a_dynamic_xfa_form_that_was_never_laid_out_keeps_its_xfa_and_the_user_is_told_what_went() {
    // A template that can't be read: the form keeps its placeholder page and its XFA.
    let broken = "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form\"</template></xdp:xdp>";
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("broken.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(broken)), None).expect("opens");
    assert_eq!(s.get(id).unwrap().info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
    assert!(s.get(id).unwrap().xfa.is_none(), "not laid out");
    assert!(s.apply(id, Edit::XfaToStatic).is_err(), "nothing to keep");
    s.apply(id, Edit::Flatten { comments: false, fields: true }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.info.xfa, Some(pdfcraft_render::Xfa::Dynamic), "the XFA stays: Adobe can still render the form");
    assert!(d.info.warnings.iter().any(|w| w.contains("The XFA was kept")), "{:?}", d.info.warnings);
    // A laid-out form with data no field holds: converting says what went with the XFA, and
    // the note stays on the document, while the XFA's own warnings go; undo brings those back.
    let data = "<form><page1><country>JP</country><nobody>holds this</nobody></page1></form>";
    let id = s.open("fields.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data))), None).unwrap();
    let before: Vec<String> = s.get(id).unwrap().info.warnings.clone();
    assert!(before.iter().any(|w| w.contains("scripts changed it on opening")), "an XFA-only warning: {before:?}");
    s.apply(id, Edit::XfaToStatic).unwrap();
    let w = s.get(id).unwrap().info.warnings.clone();
    assert!(w.iter().any(|n| n.starts_with("XFA removed: The XFA was taken out") && n.contains("template, datasets")), "{w:?}");
    assert!(w.iter().any(|n| n.contains("1 value(s) the form's XFA data held that no field showed")), "{w:?}");
    assert!(w.iter().any(|n| n.contains("1 image field(s) do nothing now")), "{w:?}");
    assert!(!w.iter().any(|n| n.contains("scripts changed it on opening")), "the XFA's own warning is gone: {w:?}");
    let js = s.take_js_output(id);
    assert!(js.errors.is_empty(), "{js:?}");
    s.undo(id).unwrap();
    let w = s.get(id).unwrap().info.warnings.clone();
    assert!(!w.iter().any(|n| n.starts_with("XFA removed")), "{w:?}");
    assert_eq!(s.get(id).unwrap().info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
}

#[test]
fn an_xfa_form_converts_to_a_static_form_that_keeps_its_fields() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("scripted.pdf", None, bytes, None).expect("opens");
    let value = |s: &Session, id: DocId, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).map(|f| f.value.clone()).unwrap_or_default();
    assert_eq!(value(&s, id, "total"), vec!["10".to_string()], "the scripts ran on open");
    let fields_before = s.get(id).unwrap().form.len();
    s.apply(id, Edit::XfaToStatic).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.info.xfa, None);
    assert_eq!(d.form.len(), fields_before, "the fields stay");
    assert_eq!(value(&s, id, "qty"), vec!["2".to_string()]);
    assert_eq!(value(&s, id, "total"), vec!["10".to_string()]);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Convert to a static form"));
    // The form is an ordinary one now: a change no longer runs the XFA calculation.
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("7".into()) }).unwrap();
    assert_eq!(value(&s, id, "total"), vec!["10".to_string()]);
    assert!(s.take_js_output(id).is_empty());
    // Saved: no XFA, no private keys on the fields, the pages as laid out.
    let saved = s.save_bytes(id).unwrap();
    let cos = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    assert!(pdfcraft_xfa::read_packets(&cos).unwrap().is_none());
    assert!(pdfcraft_xfa::fields_by_som(&cos).is_empty(), "no /PCSom left");
    let id2 = s.open("static.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!(d2.info.xfa, None);
    assert_eq!(value(&s, id2, "qty"), vec!["7".to_string()]);
    assert_eq!(d2.info.pages.len(), 1);
    // Not an XFA form: refused.
    assert!(s.apply(id2, Edit::XfaToStatic).is_err());
    // Undone, the XFA form is back and its scripts run again.
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().info.xfa, Some(pdfcraft_render::Xfa::Dynamic));
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("3".into()) }).unwrap();
    assert_eq!(value(&s, id, "total"), vec!["15".to_string()]);
}

#[test]
fn dynamic_xfa_forms_run_formcalc_scripts() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::formcalc_template()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("formcalc.pdf", None, bytes, None).expect("opens");
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).unwrap().value.clone();
    let names = |s: &Session| s.get(id).unwrap().form.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    // Initialize set qty; the calculates ran from it, including the English words.
    assert_eq!(value(&s, "qty"), vec!["2".to_string()], "{:?}", s.take_js_output(id));
    assert_eq!(value(&s, "total"), vec!["10".to_string()]);
    assert_eq!(value(&s, "words"), vec!["Ten".to_string()]);
    assert!(s.take_js_output(id).is_empty());
    // Editing recalculates and validates.
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("7".into()) }).unwrap();
    assert_eq!(value(&s, "total"), vec!["35".to_string()]);
    assert_eq!(value(&s, "words"), vec!["Thirty-Five".to_string()]);
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("500".into()) }).unwrap();
    let out = s.take_js_output(id);
    assert!(out.alerts.iter().any(|a| a == "Quantity must be 100 or less"), "{out:?}");
    assert_eq!(value(&s, "qty"), vec!["500".to_string()]);
    // Buttons: a row is added, summed and removed; the message box reaches the viewer.
    let before = names(&s).len();
    let o = s.run_javascript(id, "", Some("addRow")).unwrap();
    assert_eq!(o.error, None, "{o:?}");
    assert_eq!(names(&s).len(), before + 2, "{:?}", names(&s));
    s.apply(id, Edit::SetFieldValue { name: "amount".into(), value: FieldValue::Text("10".into()) }).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "amount_2".into(), value: FieldValue::Text("32".into()) }).unwrap();
    assert_eq!(value(&s, "grand"), vec!["42".to_string()], "{:?}", s.take_js_output(id));
    let o = s.run_javascript(id, "", Some("hello")).unwrap();
    assert_eq!(o.alerts, vec!["Hello 500".to_string()]);
    s.apply(id, Edit::SetFieldValue { name: "more".into(), value: FieldValue::Check(true) }).unwrap();
    assert!(names(&s).iter().any(|n| n == "note"), "{:?} {:?}", names(&s), s.take_js_output(id));
    s.run_javascript(id, "", Some("removeRow")).unwrap();
    assert!(!names(&s).iter().any(|n| n == "amount_2"));
    assert_eq!(value(&s, "grand"), vec!["10".to_string()]);
    // Saved and reopened, the form is what it was.
    let saved = s.save_bytes(id).unwrap();
    let id2 = s.open("again.pdf", None, saved, None).unwrap();
    let d2 = s.get(id2).unwrap();
    assert_eq!(d2.form.iter().find(|f| f.name == "words").unwrap().value, vec!["Two Thousand Five Hundred".to_string()]);
    assert!(d2.form.iter().any(|f| f.name == "note"));
}

#[test]
fn hostile_formcalc_scripts_cannot_hang_or_bloat_the_document() {
    let tpl = pdfcraft_xfa::fixtures::formcalc_template()
        .replace(
            "<calculate><script>qty * price</script></calculate>",
            "<calculate><script>table._row.addInstance(1)
table._row.count</script></calculate>",
        )
        .replace("<script>table._row.addInstance(1)</script>", "<script>while (1) do table._row.addInstance(1) endwhile</script>")
        .replace(
            "<script>WordNum(total)</script>",
            "<script>func f(n) do f(n + 1) endfunc
f(1)</script>",
        );
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let started = std::time::Instant::now();
    let id = s.open("hostile.pdf", None, bytes, None).expect("opens");
    let rows = |s: &Session| s.get(id).unwrap().form.iter().filter(|f| f.name.starts_with("amount")).count();
    assert!(rows(&s) <= 50, "{} rows", rows(&s));
    let out = s.take_js_output(id);
    assert!(out.errors.iter().any(|l| l.contains("nested")), "{out:?}");
    let o = s.run_javascript(id, "", Some("addRow")).unwrap();
    assert!(o.error.is_some() || rows(&s) <= 50, "{o:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
}

#[test]
fn a_formcalc_calculate_result_is_cut_before_it_is_saved() {
    let tpl = pdfcraft_xfa::fixtures::formcalc_template()
        .replace("<script>WordNum(total)</script>", "<script>Replace(Space(100000), \" \", \"x\")</script>");
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("long.pdf", None, bytes, None).expect("opens");
    let words = |s: &Session, id| s.get(id).unwrap().form.iter().find(|f| f.name == "words").unwrap().value.concat();
    assert_eq!(words(&s, id).chars().count(), 65_536);
    let out = s.take_js_output(id);
    assert!(out.errors.iter().any(|e| e.contains("cut")), "{out:?}");
    let saved = s.save_bytes(id).unwrap();
    let id2 = s.open("again.pdf", None, saved, None).unwrap();
    assert!(words(&s, id2).chars().count() <= 65_536);
}

#[test]
fn xfa_scripts_stay_off_with_javascript_off() {
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    s.set_javascript(false);
    let id = s.open("scripted.pdf", None, bytes, None).expect("opens");
    let qty = s.get(id).unwrap().form.iter().find(|f| f.name == "qty").unwrap().value.clone();
    assert!(qty.is_empty(), "no initialize script ran");
    assert!(s.run_javascript(id, "", Some("addRow")).is_err());
    assert!(!s.get(id).unwrap().xfa_scripts_off(), "the preference, not a script that ran away");
}

#[test]
fn hostile_xfa_scripts_cannot_hang_or_bloat_the_document() {
    // A calculate script that adds a row every time it runs, a click script that loops on
    // addInstance, and one that nests setInstances: each ends quickly with a bounded form.
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace(
            r#"<calculate><script contentType="application/x-javascript">qty.rawValue * price.rawValue</script></calculate>"#,
            r#"<calculate><script contentType="application/x-javascript">table._row.addInstance(1); table._row.count</script></calculate>"#,
        )
        .replace(
            r#"table._row.addInstance(1);</script>"#,
            r#"for (var i = 0; i < 100000; i++) { table._row.addInstance(1); table._row.setInstances(0); }</script>"#,
        );
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let started = std::time::Instant::now();
    let id = s.open("hostile.pdf", None, bytes, None).expect("opens");
    let rows = |s: &Session| s.get(id).unwrap().form.iter().filter(|f| f.name.starts_with("amount")).count();
    assert!(rows(&s) <= 50, "{} rows", rows(&s));
    let o = s.run_javascript(id, "", Some("addRow")).unwrap();
    assert!(o.error.is_some() || rows(&s) <= 50, "{o:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
}

#[test]
fn xfa_scripts_can_remove_rows_twice_and_reset_fields_by_name() {
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace(r#"if (table._row.count > 1) { table._row.removeInstance(table._row.count - 1); }"#, r#"table._row.setInstances(1);"#)
        .replace(r#"xfa.host.messageBox("Hello " + qty.rawValue);"#, r#"xfa.host.resetData("qty, table");"#);
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("rows.pdf", None, bytes, None).expect("opens");
    let rows = |s: &Session| s.get(id).unwrap().form.iter().filter(|f| f.name.starts_with("amount")).count();
    s.run_javascript(id, "", Some("addRow")).unwrap();
    s.run_javascript(id, "", Some("addRow")).unwrap();
    assert_eq!(rows(&s), 3);
    s.apply(id, Edit::SetFieldValue { name: "amount".into(), value: FieldValue::Text("7".into()) }).unwrap();
    // setInstances(1) removes two rows in one script: both go, nothing comes back.
    s.run_javascript(id, "", Some("removeRow")).unwrap();
    assert_eq!(rows(&s), 1, "{:?}", s.get(id).unwrap().form.iter().map(|f| &f.name).collect::<Vec<_>>());
    let cos = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
    let data = pdfcraft_xfa::data_of(&cos).unwrap();
    assert_eq!(data.count(&pdfcraft_xfa::som_to_path("form[0].page1[0].table[0]"), "row"), 1);
    // resetData with names clears those fields (the row's amount too) and nothing else.
    s.apply(id, Edit::SetFieldValue { name: "price".into(), value: FieldValue::Text("9".into()) }).unwrap();
    let o = s.run_javascript(id, "", Some("hello")).unwrap();
    let value = |s: &Session, n: &str| s.get(id).unwrap().form.iter().find(|f| f.name == n).unwrap().value.clone();
    assert!(value(&s, "qty").is_empty(), "{:?} {o:?}", value(&s, "qty"));
    assert!(value(&s, "amount").is_empty());
    assert_eq!(value(&s, "price"), vec!["9".to_string()]);
}

/// Streams in `bytes` (every revision) that hold an XFA datasets packet.
fn datasets_streams(bytes: &Arc<Vec<u8>>) -> usize {
    let cos = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
    cos.object_numbers()
        .into_iter()
        .filter(|&n| {
            cos.try_get(n).ok().is_some_and(|o| match &*o {
                pdfcraft_cos::Object::Stream(s) => s.decoded_within(1 << 24).is_ok_and(|b| b.windows(9).any(|w| w == b"datasets>")),
                _ => false,
            })
        })
        .count()
}

#[test]
fn hostile_xfa_open_scripts_are_merged_capped_kept_from_printing_and_noted() {
    // On open: a calculate setting its own value 50 000 times, an initialize script showing a
    // thousand messages and asking to print, open a link and save.
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace(
            r#"<calculate><script contentType="application/x-javascript">qty.rawValue * price.rawValue</script></calculate>"#,
            r#"<calculate><script contentType="application/x-javascript">for (var i = 0; i &lt; 50000; i++) this.rawValue = i;</script></calculate>"#,
        )
        .replace(
            r#"if (qty.rawValue === null) qty.rawValue = 2;"#,
            r#"for (var i = 0; i &lt; 1000; i++) xfa.host.messageBox("m" + i); xfa.host.print(); xfa.host.gotoURL("https://example.com/"); app.execMenuItem("SaveAs"); if (qty.rawValue === null) qty.rawValue = 2;"#,
        );
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let started = std::time::Instant::now();
    let id = s.open("hostile.pdf", None, bytes, None).expect("opens");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    let doc = s.get(id).unwrap();
    assert_eq!(doc.form.iter().find(|f| f.name == "total").unwrap().value, vec!["49999".to_string()]);
    // One datasets stream for the scripts' revision, not one per value set.
    assert!(datasets_streams(&doc.bytes) <= 3, "{} datasets streams", datasets_streams(&doc.bytes));
    // What opening changed is noted with the form's other XFA notes.
    assert!(doc.xfa_warnings.iter().any(|w| w.contains("scripts changed it on opening")), "{:?}", doc.xfa_warnings);
    let out = s.take_js_output(id);
    assert_eq!(out.alerts.len(), 100, "message boxes are capped");
    assert!(out.errors.iter().any(|e| e.contains("more than 100 messages")), "{:?}", out.errors);
    assert!(out.requests.is_empty(), "only a click may print, save or open links: {:?}", out.requests);
    assert!(out.console.iter().any(|c| c.contains("only print when a button is clicked")), "{:?}", out.console);
}

#[test]
fn runaway_xfa_calculations_at_open_end_quickly_with_a_report() {
    // Nested loops in one frame stop at the loop limit; loops in nested calls (that limit is per
    // call) are abandoned at the time limit and turn the form's scripts off.
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace(
            r#"<calculate><script contentType="application/x-javascript">qty.rawValue * price.rawValue</script></calculate>"#,
            r#"<calculate><script contentType="application/x-javascript">for (var i = 0; i &lt; 1e9; i++) { for (var j = 0; j &lt; 1e9; j++) {} }</script></calculate>"#,
        )
        .replace(
            r#"var t = 0; var rows"#,
            r#"function f() { for (var j = 0; j &lt; 99999; j++) {} } for (var k = 0; k &lt; 5000; k++) f(); var t = 0; var rows"#,
        );
    let bytes = Arc::new(pdfcraft_xfa::fixtures::shell(&tpl));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let started = std::time::Instant::now();
    let id = s.open("runaway.pdf", None, bytes, None).expect("opens");
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "{:?}", started.elapsed());
    let out = s.take_js_output(id);
    assert!(out.errors.iter().any(|e| e.contains("total") && e.contains("maximum number of iteration")), "{:?}", out.errors);
    assert!(out.errors.iter().any(|e| e.contains("abandoned")), "{:?}", out.errors);
    assert!(out.errors.iter().any(|e| e.contains("scripts are off")), "{:?}", out.errors);
    assert!(s.get(id).unwrap().xfa_scripts_off());
    // The scripts stay off: a change runs nothing more.
    let started = std::time::Instant::now();
    s.apply(id, Edit::SetFieldValue { name: "qty".into(), value: FieldValue::Text("3".into()) }).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(s.take_js_output(id).errors.is_empty());
    assert!(s.get(id).unwrap().xfa_scripts_off());
}

/// The page view's raster of `page` at 1 px/pt (the document's own render pool).
fn shown(s: &Session, id: DocId, page: usize) -> pdfcraft_render::RenderedPage {
    let doc = s.get(id).unwrap();
    doc.renderer.set_queue(vec![pdfcraft_render::RenderRequest { page, scale: 1.0, ..Default::default() }]);
    let start = std::time::Instant::now();
    loop {
        if let Some(p) = doc.renderer.try_recv() {
            assert!(p.error.is_none(), "{:?}", p.error);
            return p;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "no render");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// #260 (page 7): comments without an appearance stream, here a FreeText box (`/C` background,
/// blue `/DA` text) and an Ink stroke, weren't drawn. The page view now draws them from
/// appearances made for display only; the working file and what Save writes stay as they were.
#[test]
fn comments_without_appearances_are_drawn_but_not_saved() {
    let objs: Vec<&[u8]> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
        b"<< /Type /Annot /Subtype /FreeText /Rect [20 200 180 260] /Contents (Box) /DA (/Helv 10 Tf 0 0 1 rg) /Border [0 0 1] /C [.85 .47 .02] >>",
        b"<< /Type /Annot /Subtype /Ink /Rect [20 20 180 120] /InkList [[30 30 100 110 170 30]] /Border [0 0 4] /C [0 .6 0] >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(o);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let original = Arc::new(bytes);
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("comments.pdf", None, original.clone(), None).expect("opens");
    let check = |s: &Session| {
        let p = shown(s, id, 0);
        let px = |x: u32, y: u32| p.rgba[((y * p.width + x) * 4) as usize..][..4].to_vec();
        // y down: the FreeText box spans rows 40..100, the Ink apex is at (100, 190).
        assert_eq!(px(100, 90), vec![217, 120, 5, 255], "the FreeText background");
        // On the apex row: Ink is drawn as a curve through its points (#374), level at the apex.
        assert_eq!(px(100, 190), vec![0, 153, 0, 255], "the Ink stroke");
    };
    check(&s);
    let doc = s.get(id).unwrap();
    assert!(Arc::ptr_eq(&doc.bytes, &original), "the working file is the file as opened");
    assert!(!Arc::ptr_eq(&doc.display, &doc.bytes) && Arc::ptr_eq(&doc.export_source().bytes, &doc.display), "page images show it too");
    // After an edit (a scoped refresh) they are still drawn, and Save writes no appearances.
    s.apply(id, rect_comment(0, [150.0, 270.0, 190.0, 290.0])).unwrap();
    check(&s);
    let saved = s.save_bytes(id).unwrap();
    let reopened = pdfcraft_cos::Document::open(saved).unwrap();
    for r in [pdfcraft_cos::ObjRef::new(4, 0), pdfcraft_cos::ObjRef::new(5, 0)] {
        assert!(reopened.get(r).as_dict().is_some_and(|d| !d.contains(b"AP")), "{r:?} is saved without /AP");
    }
}

/// A page with a FreeText comment that has no `/AP` stream: the smallest case behind #2371.
fn free_text_without_appearance() -> Arc<Vec<u8>> {
    let objs: Vec<&[u8]> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        b"<< /Type /Annot /Subtype /FreeText /Rect [20 200 180 260] /Contents (Box) /DA (/Helv 10 Tf 0 0 1 rg) /Border [0 0 1] /C [.85 .47 .02] >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(o);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Arc::new(bytes)
}

/// #2371: a comment without an appearance stream is displayed by the app, so the CLI's page image
/// must show it too. The helper's copy is for rendering only; documents that need no copy, and
/// files it can't display, keep exactly the original source bytes.
#[test]
fn cli_display_adds_missing_appearances_without_changing_the_source() {
    let original = free_text_without_appearance();
    let display = display_bytes_for(original.clone(), None);
    assert_ne!(display.as_slice(), original.as_slice(), "the display copy draws the missing comment appearance");

    let doc = pdfcraft_cos::Document::open(display).unwrap();
    let object = doc.get(pdfcraft_cos::ObjRef::new(4, 0));
    let annot = object.as_dict().unwrap();
    assert!(annot.contains(b"AP"), "the display copy has an appearance stream");

    let plain = Arc::new(fixture(1));
    assert!(Arc::ptr_eq(&display_bytes_for(plain.clone(), None), &plain), "a complete document needs no copy");
    let damaged = Arc::new(b"not a PDF".to_vec());
    assert!(Arc::ptr_eq(&display_bytes_for(damaged.clone(), None), &damaged), "an unreadable file falls back to its source");
}

/// Titles a browser writes for a blank page or a pop-up name no document; real titles stay.
#[test]
fn placeholder_titles_are_recognised() {
    for t in ["about:blank", "About:Blank", " about:srcdoc ", "blob:https://bank.example/3f2a", "data:text/html,x", "Untitled", "untitled"] {
        assert!(is_placeholder_title(t), "{t:?}");
    }
    for t in ["Quarterly report", "Untitled report", "About: our company", "Statement", "blank"] {
        assert!(!is_placeholder_title(t), "{t:?}");
    }
}

/// A form whose fields are only page widgets (the `/Fields` list is empty): they are adopted, and
/// the leniency is recorded in the repair log rather than applied silently.
#[test]
fn adopting_page_only_fields_is_noted_as_a_repair() {
    let objs: Vec<&str> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",                                     // 1
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",                     // 2
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R] >>",                                 // 3
        "<< /Fields [] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",               // 4
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (alpha) /Rect [10 200 90 220] /P 3 0 R >>", // 5
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (beta) /Rect [10 150 90 170] /P 3 0 R >>",  // 6
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",                                // 7
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("orphan.pdf", None, Arc::new(bytes), None).expect("opens");
    let doc = s.get(id).unwrap();
    let names: Vec<&str> = doc.form.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert_eq!(doc.repair_log(), vec!["the form's /Fields list omits 2 fields; they were read from the page annotations".to_string()]);
}

/// A page too large for the renderer at the asked resolution exports at the most it allows (and
/// says at what), as File ▸ Export does; a source that asks for strictness refuses it instead.
#[test]
fn oversized_exports_clamp_and_report_their_dpi_unless_strict() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    // 14,400 pt (200 in) wide: 600 dpi would be 120,000 px.
    let bytes = s.create_blank(14_400.0, 792.0, 1).unwrap();
    let id = s.open("wide.pdf", None, bytes, None).unwrap();
    let src = s.get(id).unwrap().export_source();
    let mut ex = export::Exporter::from_source(src.clone());
    let used = ex.dpi_used(0, 600.0);
    assert!(used < 600.0 && used > 0.0, "{used}");
    let png = ex.png(0, 600.0).expect("clamped, not refused");
    assert!(png.starts_with(b"\x89PNG"));
    assert!((ex.dpi_used(0, 18.0) - 18.0).abs() < 0.01, "a small enough request (3,600 px) is drawn as asked");
    let mut strict = src;
    strict.config.reject_oversize = true;
    let err = export::Exporter::from_source(strict).png(0, 600.0).unwrap_err();
    assert!(err.contains("exceeds renderer limits"), "{err}");
}

#[test]
fn mixed_object_moves_are_one_undo_step_and_survive_save_reopen() {
    let (mut s, id) = session_with(1);
    let text = AddedText { text: "Added label".into(), rect: [20.0, 240.0, 140.0, 265.0], ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text }).unwrap();
    let image = image::RgbImage::from_pixel(12, 8, image::Rgb([240, 20, 20]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    s.apply(id, Edit::AddImage { page: 0, rect: Some([40.0, 40.0, 80.0, 70.0]), name: "red.png".into(), bytes: Arc::new(png.into_inner()) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved.clone(), None).unwrap();
    let before = s.get(id).unwrap().editable_objects(0).unwrap();
    assert_eq!(before.len(), 3, "one native paragraph, one added label and one added image");
    let generation = s.get(id).unwrap().edit_generation();
    let targets = before.iter().map(|o| o.target).collect();
    s.apply(id, Edit::MoveObjects { page: 0, objects: targets, offset: [24.0, -24.0] }).unwrap();
    let doc = s.get(id).unwrap();
    assert!(doc.dirty && doc.edit_generation() > generation);
    assert_eq!(doc.can_undo(), Some("Move objects"));
    let after = doc.editable_objects(0).unwrap();
    for (a, b) in before.iter().zip(&after) {
        assert_eq!(a.text, b.text);
        for (i, (x, y)) in a.rect.iter().zip(b.rect).enumerate() {
            assert!((y - x - if i % 2 == 0 { 24.0 } else { -24.0 }).abs() < 0.001);
        }
    }
    let moved = s.save_bytes(id).unwrap();
    assert!(moved.starts_with(saved.as_ref()), "an incremental update preserves the original revision");
    let mut again = Session::new();
    let other = again.open("moved.pdf", None, moved.clone(), None).unwrap();
    assert_eq!(again.get(other).unwrap().editable_objects(0).unwrap(), after);
    assert_eq!(s.undo(id).unwrap().as_str(), "Move objects");
    assert_eq!(s.get(id).unwrap().editable_objects(0).unwrap(), before);
    assert_eq!(s.get(id).unwrap().can_undo(), Some("Add image"), "one undo restores all three objects");
    s.redo(id).unwrap();
    assert_eq!(s.get(id).unwrap().editable_objects(0).unwrap(), after);
    let mut renderer = pdfcraft_render::PageRenderer::new(moved, Default::default());
    let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    let pixel = |x: usize, y: usize| &rendered.rgba[(y * rendered.width as usize + x) * 4..][..3];
    assert!(pixel(84, 269)[0] > 200 && pixel(84, 269)[1] < 50, "the added image renders at its new position");
    assert!(pixel(45, 240).iter().all(|v| *v > 240), "the old image position is clear");
}

#[test]
fn failed_group_moves_preserve_generation_dirty_state_and_redo_history() {
    let (mut s, id) = session_with(1);
    let objects: Vec<_> = s.get(id).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).collect();
    s.apply(id, Edit::MoveObjects { page: 0, objects: objects.clone(), offset: [10.0, 0.0] }).unwrap();
    s.undo(id).unwrap();
    let before = s.save_bytes(id).unwrap();
    let generation = s.get(id).unwrap().edit_generation();
    let dirty = s.get(id).unwrap().dirty;
    let mut bad = objects;
    bad.push(ObjectTarget { kind: ObjectKind::Image, index: 999 });
    assert!(s.apply(id, Edit::MoveObjects { page: 0, objects: bad, offset: [10.0, 0.0] }).is_err());
    let doc = s.get(id).unwrap();
    assert_eq!(doc.edit_generation(), generation);
    assert_eq!(doc.dirty, dirty);
    assert!(doc.can_undo().is_none());
    assert_eq!(doc.can_redo(), Some("Move object"));
    assert_eq!(s.save_bytes(id).unwrap(), before);
    s.redo(id).unwrap();
    assert!(s.get(id).unwrap().dirty);
}

#[test]
fn group_move_respects_modify_permission_and_display_coordinate_rotation() {
    for rotation in [0, 90, 180, 270] {
        let (mut s, id) = session_with(1);
        s.apply(id, Edit::RotatePages { pages: vec![0], degrees: rotation }).unwrap();
        let doc = s.get(id).unwrap();
        let delta = doc.object_move_offset(0, [17.0, 23.0]).unwrap();
        let info = &doc.info.pages[0];
        let a = info.user_to_view(30.0, 70.0);
        let b = info.user_to_view(30.0 + delta[0] as f32, 70.0 + delta[1] as f32);
        assert!((b[0] - a[0] - 17.0).abs() < 0.001 && (b[1] - a[1] - 23.0).abs() < 0.001);
    }
    let (mut s, id) = session_with(1);
    let mut p = protection(None, Some("owner"));
    p.changes = Changes::None;
    s.apply(id, Edit::Protect(p)).unwrap();
    let bytes = s.save_bytes(id).unwrap();
    let mut reader = Session::new();
    let id = reader.open("restricted.pdf", None, bytes, None).unwrap();
    let objects = reader.get(id).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).collect();
    let generation = reader.get(id).unwrap().edit_generation();
    assert!(reader.apply(id, Edit::MoveObjects { page: 0, objects, offset: [10.0, 0.0] }).is_err());
    let doc = reader.get(id).unwrap();
    assert!(!doc.dirty && doc.can_undo().is_none() && doc.edit_generation() == generation);
}

#[test]
fn group_moves_preserve_rotated_added_content_raster_geometry() {
    let (mut s, id) = session_with(1);
    s.apply(id, Edit::AddText { page: 0, text: AddedText { text: "Added label".into(), rect: [20.0, 240.0, 140.0, 265.0], ..Default::default() } })
        .unwrap();
    let image = image::RgbImage::from_fn(20, 10, |x, _| image::Rgb(if x < 10 { [240, 20, 20] } else { [20, 20, 240] }));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    s.apply(id, Edit::AddImage { page: 0, rect: Some([40.0, 40.0, 80.0, 70.0]), name: "quadrants.png".into(), bytes: Arc::new(png.into_inner()) })
        .unwrap();
    let AddedContent::Image(mut image) = s.get(id).unwrap().added()[1].content.clone() else { panic!() };
    image.flip_h = true;
    image.crop = [0.1, 0.0, 0.2, 0.0];
    s.apply(id, Edit::UpdateContent { page: 0, index: 1, content: AddedContent::Image(image) }).unwrap();
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let render = |bytes| {
        let mut r = pdfcraft_render::PageRenderer::new(bytes, Default::default());
        r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() })
    };
    let before = render(s.get(id).unwrap().bytes.clone());
    let doc = s.get(id).unwrap();
    let offset = doc.object_move_offset(0, [24.0, 36.0]).unwrap();
    let objects = doc.editable_objects(0).unwrap().iter().map(|o| o.target).collect();
    s.apply(id, Edit::MoveObjects { page: 0, objects, offset }).unwrap();
    let after = render(s.get(id).unwrap().bytes.clone());
    assert_eq!((before.width, before.height), (after.width, after.height));
    let mut painted = 0;
    for y in 0..before.height as usize {
        for x in 0..before.width as usize {
            let pos = (y * before.width as usize + x) * 4;
            let expected = if x >= 24 && y >= 36 {
                let old = ((y - 36) * before.width as usize + x - 24) * 4;
                &before.rgba[old..old + 4]
            } else {
                &[255, 255, 255, 255]
            };
            // Raster coverage can round by one intensity level when equivalent placements
            // reach the renderer through different text operators. Geometry and image colours
            // must still agree across every pixel of the translated page.
            assert!(after.rgba[pos..pos + 4].iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 2), "pixel {x},{y}");
            painted += usize::from(expected[..3].iter().any(|c| *c < 240));
        }
    }
    assert!(painted > 500, "the comparison contains real rendered text and image pixels");
}

#[test]
fn legacy_passwords_with_turkish_characters_open() {
    // RC4-128 (R3): user "ılık€" in PDFDocEncoding (ı = 0x9A, € = 0xA0), owner "Çağlar"
    // (PDFDocEncoding has no ğ: written without it, as pdfcraft-crypt writes R2–R4 passwords).
    let mut cos = pdfcraft_cos::Document::open(Arc::new(fixture(1))).unwrap();
    let params = pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Rc4_128,
        user_password: "ılık€",
        owner_password: "Çağlar",
        permissions: -1,
        encrypt_metadata: true,
        seed: [7; 32],
    };
    cos.set_encryption(&params).unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap());
    let mut s = Session::new();
    // The renderer used to try only the UTF-8 bytes, and the owner fallback handed it the
    // recovered user password as Latin-1: both came back as a wrong password.
    for pw in ["ılık€", "Çağlar"] {
        let id = s.open("x.pdf", None, bytes.clone(), Some(pw)).unwrap_or_else(|e| panic!("{pw}: {e:?}"));
        assert_eq!(page_texts(&s, id), ["Page 1"], "{pw}");
        assert!(s.get(id).unwrap().info.encrypted, "{pw}");
    }
    assert!(matches!(s.open("x.pdf", None, bytes, Some("ilik€")), Err(OpenError::WrongPassword)));
}

#[test]
fn recovered_user_passwords_reach_the_renderer_byte_for_byte() {
    assert_eq!(crate::renderer_password(b"pw"), "pw");
    // UTF-8 bytes (qpdf writes "şifre" so; its \xC5\x9F has no PDFDocEncoding reading).
    assert_eq!(crate::renderer_password("şifre".as_bytes()), "şifre");
    // PDFDocEncoding bytes: ı = 0x9A, € = 0xA0, Ç = 0xC7.
    assert_eq!(crate::renderer_password(&[0x9A, b'l', 0x9A, b'k', 0xA0]), "ılık€");
    assert_eq!(crate::renderer_password(&[0xC7, b'o', b'k']), "Çok");
}

/// AES-256 passwords as typed, each with its SASLprep form, which ISO 32000-2 keys the file on:
/// a decomposed é (NFKC composes it), a no-break space (mapped to a space) and fullwidth letters
/// (what a Japanese IME types in full-width mode; NFKC narrows them). Precomposed "café" is the
/// control: SASLprep leaves it as it is.
const SASLPREP_CHANGES: [(&str, &str); 4] =
    [("cafe\u{301}", "caf\u{E9}"), ("a\u{A0}b", "a b"), ("\u{FF41}\u{FF42}", "ab"), ("caf\u{E9}", "caf\u{E9}")];

#[test]
fn aes256_open_passwords_that_saslprep_changes_protect_and_reopen_as_typed() {
    for (typed, prepared) in SASLPREP_CHANGES {
        let (mut s, id) = session_with(1);
        // The renderer used to take the password as typed, so the protected file didn't reopen
        // and the edit was rolled back: "the password is incorrect".
        s.apply(id, Edit::Protect(protection(Some(typed), None))).unwrap_or_else(|e| panic!("{typed:?}: {e:?}"));
        assert!(s.get(id).unwrap().info.encrypted, "{typed:?}");
        assert_eq!(page_texts(&s, id), ["Page 1"], "{typed:?}");
        let saved = s.save_bytes(id).unwrap();
        for pw in [typed, prepared] {
            let mut again = Session::new();
            let reopened = again.open("x.pdf", None, saved.clone(), Some(pw)).unwrap_or_else(|e| panic!("{typed:?} as {pw:?}: {e:?}"));
            assert_eq!(page_texts(&again, reopened), ["Page 1"], "{typed:?} as {pw:?}");
        }
        assert!(matches!(Session::new().open("x.pdf", None, saved, Some("cafe")), Err(OpenError::WrongPassword)), "{typed:?}");
    }
}

#[test]
fn aes256_files_whose_passwords_saslprep_changes_open_as_typed() {
    // A fullwidth Ｏ: SASLprep makes the owner password "Owner".
    let (owner, owner_prepared) = ("\u{FF2F}wner", "Owner");
    for (typed, prepared) in SASLPREP_CHANGES {
        // pdfcraft-cos keys the file on the SASLprep forms, as ISO 32000-2 asks.
        let mut cos = pdfcraft_cos::Document::open(Arc::new(fixture(1))).unwrap();
        let params = pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: typed,
            owner_password: owner,
            permissions: -1,
            encrypt_metadata: true,
            seed: [7; 32],
        };
        cos.set_encryption(&params).unwrap();
        let bytes = Arc::new(pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap());
        let mut s = Session::new();
        // pdfcraft-cos accepts the password as typed (it applies SASLprep); the renderer used to
        // refuse it, so the session called it a wrong password.
        for pw in [typed, prepared, owner, owner_prepared] {
            let id = s.open("x.pdf", None, bytes.clone(), Some(pw)).unwrap_or_else(|e| panic!("{typed:?} as {pw:?}: {e:?}"));
            assert_eq!(page_texts(&s, id), ["Page 1"], "{typed:?} as {pw:?}");
            assert!(s.get(id).unwrap().info.encrypted, "{typed:?} as {pw:?}");
        }
        assert!(matches!(s.open("x.pdf", None, bytes, Some("cafe")), Err(OpenError::WrongPassword)), "{typed:?}");
    }
}

/// A synthetic phone photo, 400 × 300 px: a white sheet, tilted, on a grey table, with a black
/// mark in the sheet's top-left corner. Returns the PNG and the sheet's corners in pixels.
fn camera_photo() -> (Vec<u8>, [[f64; 2]; 4]) {
    let sheet = [[60.0, 40.0], [330.0, 20.0], [350.0, 270.0], [40.0, 250.0]];
    let inside = |x: f64, y: f64| {
        (0..4).all(|i| {
            let (a, b) = (sheet[i], sheet[(i + 1) % 4]);
            (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]) >= 0.0
        })
    };
    let img = image::RgbImage::from_fn(400, 300, |x, y| {
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        if (75.0..95.0).contains(&fx) && (55.0..75.0).contains(&fy) {
            image::Rgb([0, 0, 0])
        } else if inside(fx, fy) {
            image::Rgb([255, 255, 255])
        } else {
            image::Rgb([110, 110, 110])
        }
    });
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    (png, sheet)
}

#[test]
fn enhance_camera_page_straightens_the_sheet() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let (png, sheet) = camera_photo();
    // 72 dpi: one point per pixel, so the page is 400 × 300 pt and y flips to user space.
    let bytes = s.create_from_images_with_resolution(&[("photo.png".into(), png)], ImageResolution::Dpi(72.0)).unwrap();
    let id = s.open("photo.pdf", None, bytes, None).unwrap();
    let corners = sheet.map(|[x, y]| [x, 300.0 - y]);
    // Corners in any order.
    s.enhance_camera_page(id, 0, [corners[2], corners[0], corners[3], corners[1]]).unwrap();

    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 1);
    assert_eq!(doc.can_undo(), Some("Enhance camera image"));
    // The longer of each pair of opposite sides: 310 × 250 pt at the photo's own resolution.
    let p = &doc.info.pages[0];
    assert!((p.width - 310.0).abs() <= 1.0 && (p.height - 250.0).abs() <= 1.0, "{} × {}", p.width, p.height);

    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let shot = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(shot.error.is_none(), "{:?}", shot.error);
    let at = |x: u32, y: u32| {
        let i = ((y * shot.width + x) * 4) as usize;
        shot.rgba[i..i + 3].to_vec()
    };
    // No table left in the corners: the sheet fills the page, and its mark is top left.
    for (x, y) in [(4, 4), (shot.width - 5, 4), (shot.width - 5, shot.height - 5), (4, shot.height - 5), (shot.width / 2, shot.height / 2)] {
        assert!(at(x, y).iter().all(|&v| v > 235), "({x}, {y}) = {:?}", at(x, y));
    }
    assert!(at(30, 30).iter().all(|&v| v < 40), "the mark: {:?}", at(30, 30));

    s.undo(id).unwrap();
    let p = &s.get(id).unwrap().info.pages[0];
    assert_eq!((p.width, p.height), (400.0, 300.0));
}

#[test]
fn detect_camera_corners_finds_the_sheet_in_user_space() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let (png, sheet) = camera_photo();
    let bytes = s.create_from_images_with_resolution(&[("photo.png".into(), png)], ImageResolution::Dpi(72.0)).unwrap();
    let id = s.open("photo.pdf", None, bytes, None).unwrap();
    let found = s.detect_camera_corners(id, 0).expect("the sheet's edges");
    // One point per pixel, y flipped: the sheet's corners in reading order.
    for (f, p) in found.iter().zip(sheet.iter()) {
        let want = [p[0], 300.0 - p[1]];
        assert!((f[0] - want[0]).hypot(f[1] - want[1]) < 4.0, "{found:?} vs {sheet:?}");
    }
    // A page with no photo on it: nothing to find.
    let id = s.open("doc.pdf", None, Arc::new(fixture(1)), None).unwrap();
    assert_eq!(s.detect_camera_corners(id, 0), None);
    assert_eq!(s.detect_camera_corners(id, 7), None);
}

#[test]
fn enhance_camera_page_at_a_level_whitens_a_shadowed_sheet() {
    // A sheet lit unevenly: full light at the left, a third of it at the right.
    let img = image::RgbImage::from_fn(400, 300, |x, y| {
        let light = 1.0 - 0.66 * x as f32 / 400.0;
        let ink = if (y / 10) % 3 == 1 && (40..360).contains(&x) { 0.12 } else { 0.96 };
        let v = (ink * light * 255.0) as u8;
        image::Rgb([v, v, (v as f32 * 0.85) as u8])
    });
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let whole = [[0.0, 0.0], [400.0, 0.0], [400.0, 300.0], [0.0, 300.0]];
    let paper_at_right = |level: u8| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let bytes = s.create_from_images_with_resolution(&[("photo.png".into(), png.clone())], ImageResolution::Dpi(72.0)).unwrap();
        let id = s.open("photo.pdf", None, bytes, None).unwrap();
        s.enhance_camera_page_at(id, 0, whole, camera_clean::Look::Colour, level).unwrap();
        assert_eq!(s.get(id).unwrap().can_undo(), Some("Enhance camera image"), "one step at level {level}");
        let doc = s.get(id).unwrap();
        let shot = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone()).render(pdfcraft_render::RenderRequest {
            page: 0,
            scale: 1.0,
            ..Default::default()
        });
        // A paper pixel near the right edge, between text rows.
        let i = ((5 * shot.width + shot.width - 12) * 4) as usize;
        shot.rgba[i..i + 3].to_vec()
    };
    let (before, after) = (paper_at_right(0), paper_at_right(80));
    assert!(before.iter().all(|&v| v < 140), "the shadow: {before:?}");
    assert!(after.iter().all(|&v| v > 235), "white paper: {after:?}");
}

#[test]
fn enhance_camera_page_refuses_bad_corners_and_pages() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("doc.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let line = [[0.0, 0.0], [50.0, 50.0], [100.0, 100.0], [150.0, 150.0]];
    let e = s.enhance_camera_page(id, 0, line).unwrap_err().to_string();
    assert!(e.contains("corners"), "{e}");
    let ok = [[0.0, 0.0], [200.0, 0.0], [200.0, 300.0], [0.0, 300.0]];
    assert!(s.enhance_camera_page(id, 5, ok).unwrap_err().to_string().contains("no page 6"));
    assert!(matches!(s.enhance_camera_page(DocId(999), 0, ok), Err(EditError::NoDocument)));
    assert_eq!(s.get(id).unwrap().can_undo(), None, "nothing changed");
}

/// A content-only edit must not disturb the inspection results: pages, annotations, fields,
/// links and marks are unchanged, only the working bytes, the added-content list and the
/// display copy move.
#[test]
fn content_edit_keeps_pages_annotations_fields_and_links() {
    let (mut session, id) = session_with(2);
    let before = session.get(id).unwrap();
    let pages = format!("{:?}", before.info.pages);
    let annotations = format!("{:?}", before.info.annotations);
    let links = format!("{:?}", before.links);
    let form = before.form.clone();
    let marks = before.marks().to_vec();
    let bytes = before.bytes.clone();
    let text = AddedText {
        rect: [20.0, 20.0, 200.0, 60.0],
        text: "hello".into(),
        family: FontFamily::Helvetica,
        bold: false,
        italic: false,
        size: 12.0,
        color: [0.0, 0.0, 0.0],
        align: TextAlign::Left,
    };
    session.apply(id, Edit::AddText { page: 1, text }).unwrap();
    let after = session.get(id).unwrap();
    assert_eq!(format!("{:?}", after.info.pages), pages, "page geometry is untouched");
    assert_eq!(format!("{:?}", after.info.annotations), annotations);
    assert_eq!(format!("{:?}", after.links), links);
    assert_eq!(after.form, form, "no field was touched");
    assert_eq!(after.marks(), marks, "no mark was touched");
    assert!(after.added().iter().any(|a| a.page == 1), "the added text is listed");
    assert_ne!(after.bytes, bytes, "the working file carries the edit");
    assert_ne!(after.display, bytes, "the display copy carries the edit too");
    // The display bytes still open and render the edited page.
    let mut renderer = pdfcraft_render::PageRenderer::new(after.display.clone(), after.config.clone());
    let rendered = renderer.render(pdfcraft_render::RenderRequest { page: 1, scale: 1.0, ..Default::default() });
    assert!(rendered.error.is_none(), "{:?}", rendered.error);
    // Undo goes through the same narrow refresh without the edit at hand.
    session.undo(id).unwrap();
    let undone = session.get(id).unwrap();
    assert!(undone.added().is_empty(), "undo drops the added text");
    assert_eq!(format!("{:?}", undone.info.pages), pages);
}

/// `refresh_content` re-reads only the derived lists the edit can change (undo/redo, with no
/// edit at hand, re-read both).
#[test]
fn content_refresh_lists_match_the_storages_an_edit_touches() {
    let target = |kind| ObjectTarget { kind, index: 0 };
    let added = [
        Edit::AddText {
            page: 0,
            text: AddedText {
                rect: [0.0, 0.0, 10.0, 10.0],
                text: String::new(),
                family: FontFamily::Helvetica,
                bold: false,
                italic: false,
                size: 12.0,
                color: [0.0, 0.0, 0.0],
                align: TextAlign::Left,
            },
        },
        Edit::MoveObjects { page: 0, objects: vec![target(crate::ObjectKind::Added)], offset: [1.0, 0.0] },
    ];
    for edit in &added {
        assert_eq!(Session::content_refresh_lists(Some(edit)), (true, false), "{}", edit.label());
    }
    let plain = [
        Edit::MoveObjects { page: 0, objects: vec![target(crate::ObjectKind::Text)], offset: [1.0, 0.0] },
        Edit::EditTextBlock { page: 0, block: 0, text: String::new(), style: pdfcraft_edit::BlockStyle::default() },
    ];
    for edit in &plain {
        assert_eq!(Session::content_refresh_lists(Some(edit)), (false, false), "{}", edit.label());
    }
    let marks = [Edit::AddWatermark { pages: vec![0], settings: Watermark::default(), replace: false, file: None }];
    for edit in &marks {
        assert_eq!(Session::content_refresh_lists(Some(edit)), (false, true), "{}", edit.label());
    }
    assert_eq!(Session::content_refresh_lists(None), (true, true), "undo/redo re-read both");
}

/// A content edit can add a font (Add text in Times); the narrow refresh leaves the font list
/// as it was, and `refresh_fonts` reads it again before Properties ▸ Fonts or `doc_info` show it.
#[test]
fn fonts_added_by_a_content_edit_show_after_refresh_fonts() {
    let (mut session, id) = session_with(1);
    let has_times = |s: &Session| s.get(id).unwrap().info.fonts.iter().any(|f| f.name.contains("Times"));
    assert!(!has_times(&session));
    let text = AddedText { text: "serif".into(), rect: [20.0, 20.0, 200.0, 60.0], family: FontFamily::Times, ..Default::default() };
    session.apply(id, Edit::AddText { page: 0, text }).unwrap();
    assert!(!has_times(&session), "the narrow refresh doesn't re-inspect");
    session.refresh_fonts(id);
    assert!(has_times(&session), "{:?}", session.get(id).unwrap().info.fonts);
    // Nothing changed since: a second call is a no-op.
    let fonts = format!("{:?}", session.get(id).unwrap().info.fonts);
    session.refresh_fonts(id);
    assert_eq!(format!("{:?}", session.get(id).unwrap().info.fonts), fonts);
}

/// Gap 13: every edit writes a new working file (the original plus one revision). Before the
/// next one is written, the current one is let go of by the working bytes, the display bytes and
/// the renderer: on a 1 GiB file, keeping it is a whole extra gigabyte at the peak of each edit.
#[test]
fn the_working_file_is_let_go_of_before_the_next_is_written() {
    let (mut s, id) = session_with(2);
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    let doc = s.doc_mut(id).unwrap();
    let (working, original) = (Arc::downgrade(&doc.bytes), doc.editor.as_ref().unwrap().cos.bytes().clone());
    assert!(!Arc::ptr_eq(&doc.bytes, &original), "an edited working file is a buffer of its own");
    Session::release_working(doc);
    assert!(Arc::ptr_eq(&doc.bytes, &original) && Arc::ptr_eq(&doc.display, &original));
    // The old renderer's workers let go of the file when they exit, just after.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while working.upgrade().is_some() {
        assert!(std::time::Instant::now() < deadline, "the working file is still held");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // The refresh that follows brings everything back.
    Session::refresh(doc).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages[1].rotation, 90);
    let _ = shown(&s, id, 1);
}

/// Every refresh path (full, comments, content, undo, redo) lets go of the previous working file
/// and still shows the current state.
#[test]
fn edits_let_go_of_the_previous_working_file() {
    let (mut s, id) = session_with(2);
    let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    let comment = || {
        Edit::AddAnnotation(NewAnnotation {
            page: 0,
            style: Style::default_for(&shape),
            shape: shape.clone(),
            contents: String::new(),
            author: "Test".into(),
        })
    };
    let watermark =
        || Edit::AddWatermark { pages: vec![0], settings: Watermark { text: "Draft".into(), ..Watermark::default() }, file: None, replace: false };
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    // A full refresh, a comment refresh, a content refresh, then undo and redo.
    type Step<'a> = Box<dyn Fn(&mut Session) + 'a>;
    let steps: [(&str, Step<'_>); 5] = [
        ("rotate", Box::new(|s: &mut Session| s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap())),
        ("comment", Box::new(move |s: &mut Session| s.apply(id, comment()).unwrap())),
        ("watermark", Box::new(move |s: &mut Session| s.apply(id, watermark()).unwrap())),
        ("undo", Box::new(|s: &mut Session| drop(s.undo(id).unwrap()))),
        ("redo", Box::new(|s: &mut Session| drop(s.redo(id).unwrap()))),
    ];
    for (name, step) in steps {
        let (bytes, display) = {
            let doc = s.get(id).unwrap();
            (Arc::downgrade(&doc.bytes), Arc::downgrade(&doc.display))
        };
        step(&mut s);
        // The old renderer's workers let go of the file when they exit, just after.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while bytes.upgrade().is_some() || display.upgrade().is_some() {
            assert!(std::time::Instant::now() < deadline, "{name}: the previous working file is still held");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    // What is shown is still the current state.
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.annotations.len(), 1);
    let _ = shown(&s, id, 0);
}

#[test]
fn copy_image_finds_the_image_under_a_point_and_decodes_it_at_full_size() {
    let mut s = Session::new();
    let mut px = image::RgbaImage::new(3, 2);
    px.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
    px.put_pixel(2, 1, image::Rgba([0, 0, 255, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(px.clone()).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let pic = s.create_from_images(&[("p.png".into(), png.into_inner())]).unwrap();
    let id = s.open("p.pdf", None, pic, None).unwrap();
    let d = s.get(id).unwrap();
    let r = d.page_images(0)[0].rect;
    assert_eq!(d.page_image_at(0, [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0]), Some(0));
    assert_eq!(d.page_image_at(0, [r[2] + 10.0, r[3] + 10.0]), None);
    assert_eq!(d.page_image_at(7, [0.0, 0.0]), None);
    let (w, h, rgba) = d.page_image_rgba(0, 0).unwrap();
    assert_eq!((w, h), (3, 2));
    assert_eq!(rgba, px.into_raw());
    assert!(d.page_image_rgba(0, 1).is_err());
}

/// Copy Image: a JPEG drawn through grouped Form artwork (as Word, InDesign and scanners write
/// them), with a caption over it and an empty full-page Form on top.
#[test]
fn copy_image_finds_a_picture_inside_form_artwork_under_text() {
    let jpeg = jpeg_bytes();
    let content = b"q 100 0 0 100 50 50 cm /Fm1 Do Q BT /F1 12 Tf 60 100 Td (Caption over the picture) Tj ET /Fm2 Do".to_vec();
    let form = b"/Im1 Do".to_vec();
    let stream = |dict: &str, data: &[u8]| {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> /XObject << /Fm1 6 0 R /Fm2 9 0 R >> >> >>".to_vec(),
        stream("", &content),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Im1 7 0 R /Tiny 8 0 R >> >>", &form),
        stream("/Type /XObject /Subtype /Image /Width 3 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", &jpeg),
        stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", &[255, 0, 0]),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 200 300]", b""),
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
    let mut s = Session::new();
    let id = s.open("form.pdf", None, Arc::new(out), None).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.page_images(0).len(), 2, "{:?}", d.page_images(0));
    // Under the caption, inside the picture: the Form holding it, not the empty Form on top.
    assert_eq!(d.page_image_at(0, [100.0, 100.0]), Some(0));
    assert_eq!(d.page_image_at(0, [10.0, 10.0]), None, "the empty full-page Form holds no picture");
    // The largest picture in the group, as the JPEG stored in the PDF.
    assert_eq!(d.page_image_copy_file(0, 0).unwrap(), ("jpg", jpeg));
    assert!(d.page_image_copy_file(0, 1).is_err());
}

/// `fixture(2)` with the catalog pointing at a page tree object the file does not have (#1656).
fn fixture_without_page_tree() -> Vec<u8> {
    let bytes = fixture(2);
    let catalog = b"<< /Type /Catalog /Pages 2 0 R >>";
    let at = bytes.windows(catalog.len()).position(|w| w == catalog).unwrap();
    let mut out = bytes.clone();
    out[at..at + catalog.len()].copy_from_slice(b"<< /Type /Catalog /Pages 9 0 R >>");
    out
}

#[test]
fn a_recovered_page_tree_opens_unmodified_and_edits_the_pages_shown() {
    let mut s = Session::new();
    let id = s.open("damaged.pdf", None, Arc::new(fixture_without_page_tree()), None).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 2);
    assert!(!doc.editor.as_ref().unwrap().cos.is_modified(), "the repair is a revision of the opened file, not an unsaved edit");
    assert!(doc.repair_log().iter().any(|l| l.contains("page tree is missing")), "{:?}", doc.repair_log());
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages.iter().map(|p| p.rotation).collect::<Vec<_>>(), [0, 90]);
}

#[test]
fn a_signed_document_rebuilt_from_object_headers_refuses_edits() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(fixture(2)), None).unwrap();
    let opts = SignOptions { page: 1, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() };
    let signed = s.sign(id, &digital_id, opts).unwrap();
    s.mark_signed(id, signed, None).unwrap();
    // A broken startxref: the file opens only by rebuilding from object headers, and any save
    // of it is a full rewrite.
    let mut bytes = s.get(id).unwrap().bytes.as_ref().clone();
    let sx = bytes.windows(10).rposition(|w| w == b"startxref\n").unwrap() + 10;
    let end = sx + bytes[sx..].iter().position(|b| !b.is_ascii_digit()).unwrap();
    bytes.splice(sx..end, b"1".iter().copied());
    let id = s.open("damaged.pdf", None, Arc::new(bytes), None).unwrap();
    assert!(s.get(id).unwrap().is_signed());
    assert!(s.get(id).unwrap().editor.as_ref().unwrap().cos.revisions().is_empty(), "the fixture must be rebuilt");
    assert!(matches!(s.apply(id, rect_comment(0, [80.0, 80.0, 120.0, 120.0])), Err(EditError::SignedRewrite(_))));
    assert!(!s.get(id).unwrap().dirty);
}

/// #1324: marking a figure decorative rewrites that figure only. The header, added text and an
/// unknown entry on the original stream stay attached to the page. This lives in the engine tests
/// because edit and a11y are the same layer and cannot depend on each other.
#[test]
fn marking_a_figure_decorative_keeps_other_page_streams() {
    let figure = "/Figure << /MCID 0 >> BDC 10 10 50 50 re f EMC";
    let header = "BT (HeaderSample) Tj ET";
    let added = "BT (AddedSample) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 7 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Contents [4 0 R 5 0 R 6 0 R] /StructParents 0 >>".into(),
        format!("<< /VendorKey 7 /Length {} >>\nstream\n{figure}\nendstream", figure.len()),
        format!("<< /PCMark /HeaderFooter /Length {} >>\nstream\n{header}\nendstream", header.len()),
        format!(
            "<< /PCMark /Added /PCAdded << /Kind /Text /Rect [70 70 150 100] /Text (AddedSample) /Size 12 >> /Length {} >>\nstream\n{added}\nendstream",
            added.len()
        ),
        "<< /Type /StructTreeRoot /K 8 0 R /ParentTree 10 0 R >>".into(),
        "<< /Type /StructElem /S /Document /P 7 0 R /K [9 0 R] >>".into(),
        "<< /Type /StructElem /S /Figure /P 8 0 R /Pg 3 0 R /K 0 >>".into(),
        "<< /Nums [0 [9 0 R]] >>".into(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(pdfcraft_edit::scan_markers(&doc).marks, vec![MarkKind::HeaderFooter]);
    let before = pdfcraft_edit::scan_markers(&doc);
    assert_eq!(before.added.len(), 1);
    a11y::mark_decorative(&mut doc, pdfcraft_cos::ObjRef::new(9, 0)).unwrap();
    assert!(a11y::figures(&doc).is_empty());
    let page = &pdfcraft_model::pages(&doc)[0];
    let contents = page.dict.get(b"Contents").and_then(|c| c.as_array()).unwrap();
    assert_eq!(contents.len(), 3, "the other streams stay in the page's content list");
    let stream = |doc: &pdfcraft_cos::Document, n: u32| match &*doc.get(pdfcraft_cos::ObjRef::new(n, 0)) {
        pdfcraft_cos::Object::Stream(s) => s.clone(),
        other => panic!("object {n} is {other:?}"),
    };
    let figure = stream(&doc, 4);
    assert_eq!(figure.dict.get(b"VendorKey").and_then(pdfcraft_cos::Object::as_int), Some(7));
    let drawn = String::from_utf8(figure.decoded().unwrap()).unwrap();
    assert!(drawn.contains("/Artifact BMC") && !drawn.contains("/MCID 0"), "{drawn}");
    let header = stream(&doc, 5);
    assert_eq!(header.dict.name(b"PCMark"), Some(&b"HeaderFooter"[..]));
    assert!(String::from_utf8(header.decoded().unwrap()).unwrap().contains("HeaderSample"));
    assert!(stream(&doc, 6).dict.get(b"PCAdded").is_some());
    let after = pdfcraft_edit::scan_markers(&doc);
    assert_eq!(after.marks, vec![MarkKind::HeaderFooter]);
    assert_eq!(after.added.len(), 1);
    assert_eq!(after.added[0].content, before.added[0].content);
    assert_eq!(pdfcraft_edit::remove_marks(&mut doc, &[0], MarkKind::HeaderFooter).unwrap(), 1);
    let left = pdfcraft_model::pages(&doc)[0].dict.get(b"Contents").and_then(|c| c.as_array()).cloned().unwrap();
    let text: String = left
        .iter()
        .filter_map(|o| match &*doc.resolve(o) {
            pdfcraft_cos::Object::Stream(s) => String::from_utf8(s.decoded().unwrap()).ok(),
            _ => None,
        })
        .collect();
    assert!(!text.contains("HeaderSample"));
    assert_eq!(pdfcraft_edit::scan_markers(&doc).added[0].content, before.added[0].content);
    assert_eq!(stream(&doc, 4).dict.get(b"VendorKey").and_then(pdfcraft_cos::Object::as_int), Some(7));
}

/// Print as image (Acrobat's Advanced Print Setup): the print-ready PDF carries each page as a
/// picture, the size of the page, with no text left to search; in grayscale the pictures are
/// grey. A page used on several sheets is rendered once.
#[test]
fn printing_as_image_sends_pictures_instead_of_pages() {
    let (s, id) = session_with(3);
    let page_size = (s.get(id).unwrap().info.pages[1].width as f64, s.get(id).unwrap().info.pages[1].height as f64);
    let settings = print::Settings {
        pages: vec![1, 2, 1],
        layout: print::Layout::Size(print::SizeMode::Actual),
        raster: Some(print::Raster { dpi: 100.0, grayscale: false }),
        ..Default::default()
    };
    let bytes = s.print_pdf(id, &settings).unwrap();
    let mut s2 = Session::new();
    let id2 = s2.open("print.pdf", None, Arc::new(bytes.clone()), None).unwrap();
    assert_eq!(s2.get(id2).unwrap().info.pages.len(), 3, "three sheets, one page each");
    assert!(page_texts(&s2, id2).iter().all(|t| t.trim().is_empty()), "pictures carry no text");
    let doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    let images: Vec<pdfcraft_cos::Dict> = doc
        .scan_objects()
        .filter_map(|(_, o)| match &*o {
            pdfcraft_cos::Object::Stream(st) if st.dict.name(b"Subtype") == Some(b"Image") => Some(st.dict.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 2, "two distinct pages, each rendered once: {images:?}");
    // 100 dpi: the picture's pixels match the page size.
    let w = images.iter().map(|d| d.int(b"Width").unwrap_or(0)).max().unwrap();
    assert!((w as f64 - page_size.0 * 100.0 / 72.0).abs() <= 1.0, "{w} px for {} pt", page_size.0);
    assert!(images.iter().all(|d| d.name(b"ColorSpace") == Some(b"DeviceRGB")), "{images:?}");
    // Grayscale renders the pictures grey (the printer is not merely asked for monochrome).
    let grey = s.print_pdf(id, &print::Settings { raster: Some(print::Raster { dpi: 72.0, grayscale: true }), ..settings.clone() }).unwrap();
    let mut s3 = Session::new();
    let id3 = s3.open("grey.pdf", None, Arc::new(grey), None).unwrap();
    let mut ex = crate::export::Exporter::new(s3.get(id3).unwrap());
    let png = ex.png(0, 36.0).unwrap();
    let img = image::load_from_memory(&png).unwrap().to_rgba8();
    assert!(img.pixels().all(|p| p[0] == p[1] && p[1] == p[2]), "every pixel grey");
}

/// A one-page PDF: a JPEG logo (DCTDecode) at the top and a big text title below it.
fn jpeg_cover_pdf(logo_y: i32) -> Vec<u8> {
    let mut jpeg = Vec::new();
    let img = image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([(x * 6) as u8, (y * 12) as u8, 90]));
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&img).unwrap();
    let content = format!(
        "q 200 0 0 100 72 {logo_y} cm /Im1 Do Q BT /F1 30 Tf 72 580 Td (Annual Report) Tj ET \
BT /F1 11 Tf 72 500 Td (Body text that is long enough to count as the body size of this page.) Tj ET"
    );
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let mut add = |pdf: &mut Vec<u8>, n: usize, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    add(&mut pdf, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    add(&mut pdf, 2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    add(
        &mut pdf,
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> >> >>",
    );
    add(&mut pdf, 4, format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).as_bytes());
    add(&mut pdf, 5, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let mut obj = format!("<< /Type /XObject /Subtype /Image /Width 40 /Height 20 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", jpeg.len()).into_bytes();
    obj.extend_from_slice(&jpeg);
    obj.extend_from_slice(b"\nendstream");
    add(&mut pdf, 6, &obj);
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes());
    pdf
}

/// #1936: a JPEG logo on a cover page reaches the Word file as the unchanged JPEG, both where it
/// sits clear of the title (inline) and where it overlaps it (a positioned page).
#[test]
fn exporting_a_jpeg_logo_to_word_keeps_the_image() {
    for (logo_y, overlaps) in [(650, false), (560, true)] {
        let pdf = jpeg_cover_pdf(logo_y);
        let mut s = Session::new();
        let id = s.open("c.pdf", None, Arc::new(pdf), None).unwrap();
        let d = s.get(id).unwrap();
        let pages = d.export_pages();
        assert_eq!((pages[0].images.len(), pages[0].images[0].ext), (1, "jpg"), "overlap {overlaps}");
        let jpeg = pages[0].images[0].bytes.clone();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let docx = d.export_office(compare::OfficeFormat::Docx);
        assert!(docx.windows(21).any(|w| w == b"word/media/image1.jpg"), "overlap {overlaps}");
        assert!(docx.windows(jpeg.len()).any(|w| w == jpeg.as_slice()), "the JPEG is stored unchanged (overlap {overlaps})");
    }
}

/// Cropping an existing page image (Acrobat's crop handles on a picture) shows only the chosen
/// box, the pixels staying where they are: `visible_rect` says what shows, the full placement is
/// unchanged, and a later move carries the crop along.
#[test]
fn cropping_an_existing_image_clips_it_and_moves_with_it() {
    let mut s = Session::new();
    let mut px = image::RgbaImage::new(40, 40);
    for (x, y, p) in px.enumerate_pixels_mut() {
        *p = if x < 20 {
            image::Rgba([255, 0, 0, 255])
        } else if y < 20 {
            image::Rgba([0, 255, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        };
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(px).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let pic = s.create_from_images(&[("p.png".into(), png.into_inner())]).unwrap();
    let id = s.open("p.pdf", None, pic, None).unwrap();
    let full = s.get(id).unwrap().page_images(0)[0].rect;
    let (w, h) = (full[2] - full[0], full[3] - full[1]);
    // Keep the right half, upper part.
    let keep = [full[0] + w / 2.0, full[1] + h / 2.0, full[2], full[3]];
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Crop(keep) }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!(d.can_undo(), Some("Crop image"));
    let im = &d.page_images(0)[0];
    assert_eq!(im.rect, full, "the placement is not scaled");
    let v = im.visible_rect.expect("clipped");
    assert!(v.iter().zip(keep.iter()).all(|(a, b)| (a - b).abs() < 0.01), "{v:?} vs {keep:?}");
    // What shows: the kept quarter is green, the cropped-away quarters are paper.
    let (pw, ph, rgba) = {
        let mut ex = crate::export::Exporter::new(d);
        let png = ex.png(0, 72.0).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        (img.width(), img.height(), img)
    };
    let at = |fx: f64, fy: f64| rgba.get_pixel((pw as f64 * fx) as u32, (ph as f64 * fy) as u32).0;
    let page_h = d.info.pages[0].height as f64;
    let page_w = d.info.pages[0].width as f64;
    // Fractions of the page from the top-left: the kept box is the top-right quarter of the image.
    let fx = |x: f64| x / page_w;
    let fy = |y: f64| 1.0 - y / page_h;
    assert_eq!(at(fx(full[0] + 0.75 * w), fy(full[1] + 0.75 * h))[1], 255, "kept green");
    assert_eq!(at(fx(full[0] + 0.25 * w), fy(full[1] + 0.25 * h)), [255, 255, 255, 255], "cropped-away red is gone");
    // A move takes the crop along (down and left, so the kept part stays on the page).
    let to = [full[0] - 10.0, full[1] - 10.0, full[2] - 10.0, full[3] - 10.0];
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Move(to) }).unwrap();
    let im = &s.get(id).unwrap().page_images(0)[0];
    let v = im.visible_rect.expect("still clipped");
    let moved_keep = [keep[0] - 10.0, keep[1] - 10.0, keep[2] - 10.0, keep[3] - 10.0];
    assert!(v.iter().zip(moved_keep.iter()).all(|(a, b)| (a - b).abs() < 0.01), "{v:?} vs {moved_keep:?}");
    // Cropping again replaces the earlier crop, so the picture can grow back (Remove crop).
    let full_now = s.get(id).unwrap().page_images(0)[0].rect;
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Crop(full_now) }).unwrap();
    let im = &s.get(id).unwrap().page_images(0)[0];
    let v = im.visible_rect.expect("visible");
    let page = [0.0, 0.0, page_w, page_h];
    let shown = [full_now[0].max(page[0]), full_now[1].max(page[1]), full_now[2].min(page[2]), full_now[3].min(page[3])];
    assert!(v.iter().zip(shown.iter()).all(|(a, b)| (a - b).abs() < 0.01), "{v:?} vs {shown:?}");
    // No area, or a box off the image, is refused.
    assert!(s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Crop([10.0, 10.0, 10.0, 50.0]) }).is_err());
}

/// A 60 x 20 JPEG at 144 x 72 dpi, tagged with EXIF Orientation 6 (shown turned 90 degrees clockwise).
fn phone_jpeg() -> Vec<u8> {
    use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    encoder.set_pixel_density(PixelDensity { density: (144, 72), unit: PixelDensityUnit::Inches });
    encoder.encode_image(&image::RgbImage::from_pixel(60, 20, image::Rgb([20, 20, 20]))).unwrap();
    let mut exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend_from_slice(&[6, 0, 0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn a_phone_photo_used_as_a_custom_stamp_is_embedded_upright() {
    let mut session = Session::new();
    let blank = session.create_blank(300.0, 400.0, 1).unwrap();
    let id = session.open_new("form.pdf", blank).unwrap();
    // A click places the stamp at its natural size: 30 x 20 pt as stored, 20 x 30 pt upright.
    // Named "Signature" so `signature_image` finds its picture.
    let file = MarkFile { name: "photo.jpg".into(), bytes: Arc::new(phone_jpeg()), page: 0 };
    let stamp =
        Edit::AddCustomStamp { page: 0, rect: [100.0, 100.0, 100.0, 100.0], name: "Signature".into(), file, author: "Ada".into(), extra: None };
    session.apply(id, stamp).unwrap();
    let cos = &session.get(id).unwrap().editor.as_ref().unwrap().cos;
    let picture = pdfcraft_annot::signature_image(cos, 0, 0).unwrap().unwrap();
    let obj = cos.get(picture);
    let pdfcraft_cos::Object::Stream(s) = &*obj else { panic!() };
    assert_eq!((s.dict.int(b"Width"), s.dict.int(b"Height")), (Some(20), Some(60)));
    let rect = pdfcraft_annot::summaries(cos)[0].rect;
    assert!(((rect[2] - rect[0]) - 20.0).abs() < 0.01 && ((rect[3] - rect[1]) - 30.0).abs() < 0.01, "{rect:?}");
}

/// Opening a paragraph and applying its edit read the page's text blocks; after an edit they are
/// still read once per document state, and undo and redo never get another state's blocks.
#[test]
fn text_blocks_stay_cached_after_an_edit_and_follow_undo_and_redo() {
    let (mut session, id) = session_with(1);
    let blocks = |s: &Session| s.get(id).unwrap().editor.as_ref().unwrap().text_blocks(0).unwrap();
    let before = blocks(&session);
    assert_eq!(before[0].editor_text, "Page 1");
    let edit = Edit::EditTextBlock { page: 0, block: 0, text: "Edited".into(), style: pdfcraft_edit::BlockStyle::default() };
    session.apply(id, edit).unwrap();
    let edited = blocks(&session);
    assert_eq!(edited[0].editor_text, "Edited");
    assert!(Arc::ptr_eq(&edited, &blocks(&session)), "the edited page is grouped once");
    session.undo(id).unwrap();
    assert_eq!(blocks(&session)[0].editor_text, "Page 1");
    session.redo(id).unwrap();
    let redone = blocks(&session);
    assert_eq!(redone[0].editor_text, "Edited");
    assert!(Arc::ptr_eq(&redone, &blocks(&session)));
}

/// A new document, or one restored from recovery, has never been written where it belongs: undo
/// back to the bytes it was opened from must not make it clean, or closing it would discard the
/// whole document without asking. Saving makes it clean; Revert of a saved one too.
#[test]
fn undo_never_makes_an_unsaved_document_clean() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let new = s.open_new("Combined.pdf", Arc::new(fixture(2))).unwrap();
    s.apply(new, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.undo(new).unwrap();
    assert!(s.get(new).unwrap().dirty, "a new document is unsaved until it is saved");
    assert_eq!(s.autosave_snapshots().len(), 1, "and still needs recovery");
    s.revert(new).unwrap();
    assert!(s.get(new).unwrap().dirty, "Revert goes back to the created bytes, which aren't saved anywhere");

    let recovered = s.open("Report.pdf", None, Arc::new(fixture(2)), None).unwrap();
    s.mark_recovered(recovered, Some("Report.pdf".into()));
    s.apply(recovered, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.undo(recovered).unwrap();
    assert!(s.get(recovered).unwrap().dirty, "the recovered work was never saved");

    let saved = s.save_bytes(new).unwrap();
    s.mark_saved(new, saved, Some("Combined.pdf".into())).unwrap();
    assert!(!s.get(new).unwrap().dirty);
    s.apply(new, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s.undo(new).unwrap();
    assert!(!s.get(new).unwrap().dirty, "once saved, undo back to the saved state is clean");
}

/// The `/PpmStamp` texts found in the objects of `bytes`.
fn ppm_stamp_keys(bytes: &Arc<Vec<u8>>) -> Vec<String> {
    let doc = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
    doc.scan_objects().filter_map(|(_, o)| o.as_dict().and_then(|d| d.get(b"PpmStamp").and_then(|v| v.as_string().map(|s| s.to_text())))).collect()
}

const PPM_JSON: &str = r#"{"kind":"ppm-stamp","templateId":"t-1","version":2,"values":{"이름":"홍길동","n":3},"sig":"abc123"}"#;

fn add_ppm_stamp(page: usize) -> Edit {
    Edit::AddCustomStamp {
        page,
        rect: [20.0, 200.0, 100.0, 240.0],
        name: "PPM stamp".into(),
        file: MarkFile { name: "q.png".into(), bytes: quadrant_png(), page: 0 },
        author: "Ada".into(),
        extra: Some(("PpmStamp".into(), PPM_JSON.into())),
    }
}

/// A host-placed stamp keeps its name out of `/Contents` (viewers show it as a note); one placed
/// without `extra` keeps the name there.
#[test]
fn host_placed_stamp_has_no_contents_but_others_keep_the_name() {
    let (mut s, id) = session_with(1);
    s.apply(id, add_ppm_stamp(0)).unwrap();
    let mut plain = add_ppm_stamp(0);
    if let Edit::AddCustomStamp { extra, .. } = &mut plain {
        *extra = None;
    }
    s.apply(id, plain).unwrap();
    let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
    let all = pdfcraft_annot::summaries(cos);
    assert_eq!(all.len(), 2);
    assert!(all[0].contents.as_deref().unwrap_or("").is_empty(), "{:?}", all[0].contents);
    assert_eq!(all[1].contents.as_deref(), Some("PPM stamp"));
}

/// The host's `/PpmStamp` text goes in with the stamp as one undo step and survives the saves the
/// web build makes (`Session::save_bytes`, incremental), a full rewrite, and later edits.
#[test]
fn custom_stamp_extra_survives_edits_and_every_save() {
    let (mut s, id) = session_with(2);
    s.apply(id, add_ppm_stamp(0)).unwrap();
    let saved = s.save_bytes(id).unwrap();
    assert_eq!(ppm_stamp_keys(&saved), vec![PPM_JSON.to_string()], "incremental save");
    assert_eq!(ppm_stamp_keys(&s.save_full_bytes(id).unwrap()), vec![PPM_JSON.to_string()], "full rewrite");

    // Reopened: move, resize, another comment on another page, style, rotate, delete the other.
    let mut s2 = Session::new().with_clock(|| 1_700_000_000);
    let id2 = s2.open("stamped.pdf", None, saved, None).unwrap();
    s2.apply(id2, Edit::MoveAnnotation { page: 0, index: 0, dx: 15.0, dy: -10.0 }).unwrap();
    s2.apply(id2, Edit::ResizeAnnotation { page: 0, index: 0, rect: [30.0, 190.0, 150.0, 250.0] }).unwrap();
    let rect = Shape::Rectangle { rect: [10.0, 10.0, 50.0, 50.0] };
    let other = NewAnnotation { page: 1, style: Style::default_for(&rect), shape: rect, contents: "other".into(), author: "Ada".into() };
    s2.apply(id2, Edit::AddAnnotation(other)).unwrap();
    assert_eq!(ppm_stamp_keys(&s2.save_bytes(id2).unwrap()), vec![PPM_JSON.to_string()], "after move, resize, other comment");
    s2.apply(id2, Edit::StyleAnnotation { page: 0, index: 0, color: None, opacity: Some(0.5), width: None, endings: None }).unwrap();
    s2.apply(id2, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    s2.apply(id2, Edit::DeleteAnnotation { page: 1, index: 0 }).unwrap();
    assert_eq!(ppm_stamp_keys(&s2.save_bytes(id2).unwrap()), vec![PPM_JSON.to_string()], "after style, rotate, delete other");
    assert_eq!(ppm_stamp_keys(&s2.save_full_bytes(id2).unwrap()), vec![PPM_JSON.to_string()], "full rewrite after edits");
}

#[test]
fn custom_stamp_extra_is_one_undo_step() {
    let (mut s, id) = session_with(1);
    s.apply(id, add_ppm_stamp(0)).unwrap();
    s.undo(id).unwrap();
    assert!(pdfcraft_annot::summaries(&s.get(id).unwrap().editor.as_ref().unwrap().cos).is_empty(), "one undo removes the whole stamp");
    s.redo(id).unwrap();
    assert_eq!(ppm_stamp_keys(&s.save_bytes(id).unwrap()), vec![PPM_JSON.to_string()], "redo brings the key back");
}

/// A file whose cross-reference table is damaged is rebuilt on open and saved by rewriting it:
/// the key still survives.
#[test]
fn custom_stamp_extra_survives_saving_a_repaired_file() {
    let mut damaged = fixture(1);
    let at = damaged.windows(9).rposition(|w| w == b"startxref").unwrap();
    damaged.truncate(at);
    damaged.extend_from_slice(b"startxref\n999999\n%%EOF\n");
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("damaged.pdf", None, Arc::new(damaged), None).unwrap();
    assert!(s.get(id).unwrap().editor.as_ref().unwrap().cos.reconstructed(), "the fixture must need repair");
    s.apply(id, add_ppm_stamp(0)).unwrap();
    assert_eq!(ppm_stamp_keys(&s.save_bytes(id).unwrap()), vec![PPM_JSON.to_string()]);
}

// ---- comment ownership (`actor`, `readOnly`) ----

mod ownership {
    use super::*;

    fn act(s: &mut Session, actor: Option<&str>, read_only: bool) {
        s.set_ownership(Ownership { actor: actor.map(str::to_string), read_only, ..Default::default() });
    }

    fn rect_at(page: usize, x: f64) -> Edit {
        rect_comment(page, [x, 20.0, x + 40.0, 60.0])
    }

    /// Every annotation dictionary of the page, as the working document holds them.
    fn page_annots(s: &Session, id: DocId, page: usize) -> Vec<pdfcraft_cos::Dict> {
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let p = &pdfcraft_model::pages(cos)[page];
        let list = p.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        list.iter().filter_map(|e| cos.resolve(e).as_dict().cloned()).collect()
    }

    fn owner_text(d: &pdfcraft_cos::Dict) -> Option<String> {
        d.get(b"PpmOwner").and_then(|o| o.as_string()).map(|s| s.to_text())
    }

    /// What an edit that was refused must not touch: the file, the flags and the history.
    fn snapshot_state(s: &Session, id: DocId) -> (Arc<Vec<u8>>, bool, u64, Option<String>) {
        let d = s.get(id).unwrap();
        (d.bytes.clone(), d.dirty, d.generation, d.can_undo().map(str::to_string))
    }

    fn refused(s: &mut Session, id: DocId, edit: Edit, message: &str) {
        let all = |s: &Session| (0..s.get(id).unwrap().info.pages.len()).map(|p| page_annots(s, id, p)).collect::<Vec<_>>();
        let (before, comments) = (snapshot_state(s, id), all(s));
        let err = s.apply(id, edit).expect_err("the edit is refused");
        assert_eq!(err.to_string(), message);
        assert_eq!(snapshot_state(s, id), before, "a refused edit changes nothing, not even the dirty flag");
        assert_eq!(all(s), comments, "the comments are as they were");
    }

    const OTHERS: &str = "this comment belongs to someone else";
    const REPLIES: &str = "the comment has replies from someone else";
    const PAGE: &str = "this page has comments from someone else";
    const READ_ONLY: &str = "the document is read-only";

    /// u-a's rectangle at page 0 index 0, u-b's at index 1.
    fn two_owners() -> (Session, DocId) {
        let (mut s, id) = session_with(2);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        act(&mut s, Some("u-b"), false);
        s.apply(id, rect_at(0, 100.0)).unwrap();
        act(&mut s, Some("u-a"), false);
        (s, id)
    }

    const SIGNED: &str = "this page has a signature";

    /// Two pages; page 0 holds a signature (a sign box signed in), page 1 a plain comment.
    fn signed_page(actor: Option<&str>) -> (Session, DocId) {
        let (mut s, id) = session_with(2);
        act(&mut s, actor, false);
        let add = Edit::AddSignBox {
            page: 0,
            rect: [20.0, 200.0, 100.0, 240.0],
            role: "reviewer".into(),
            signer: None,
            label: "sign".into(),
            author: "Ada".into(),
        };
        s.apply(id, add).unwrap();
        let file = MarkFile { name: "q.png".into(), bytes: quadrant_png(), page: 0 };
        let sign = Edit::SignInBox {
            page: 0,
            index: 0,
            rect: [20.0, 200.0, 100.0, 240.0],
            name: "sig".into(),
            file,
            author: "Ada".into(),
            meta: PPM_JSON.into(),
        };
        s.apply(id, sign).unwrap();
        s.apply(id, rect_at(1, 10.0)).unwrap();
        (s, id)
    }

    #[test]
    fn a_page_with_a_signature_is_not_deleted_moved_or_flattened() {
        // With an actor and without: the signature holds either way.
        for actor in [Some("u-a"), None] {
            let (mut s, id) = signed_page(actor);
            refused(&mut s, id, Edit::DeletePages { pages: vec![0] }, SIGNED);
            refused(&mut s, id, Edit::MovePages { pages: vec![0], to: 1 }, SIGNED);
            refused(&mut s, id, Edit::Flatten { comments: true, fields: false }, SIGNED);
            refused(&mut s, id, Edit::Batch { label: "batch".into(), edits: vec![Edit::DeletePages { pages: vec![0] }] }, SIGNED);
            // Pages without a signature, and flattening form fields only, are untouched.
            s.apply(id, Edit::Flatten { comments: false, fields: true }).unwrap();
            s.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
        }
    }

    /// Other page edits can't get around the signature either: reordering, rotating, cropping,
    /// copying, putting a page in front of it, redacting or sanitizing. The sealed comments are
    /// compared before and after, so none of them has to be named.
    #[test]
    fn page_edits_cannot_get_around_a_signature() {
        for actor in [Some("u-a"), None] {
            let (mut s, id) = signed_page(actor);
            refused(&mut s, id, Edit::ReversePages { pages: vec![0, 1] }, SIGNED);
            refused(&mut s, id, Edit::RotatePages { pages: vec![0], degrees: 90 }, SIGNED);
            refused(&mut s, id, Edit::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) }, SIGNED);
            refused(&mut s, id, Edit::DuplicatePages { pages: vec![0], at: None }, SIGNED);
            refused(&mut s, id, Edit::InsertBlankPage { at: 0, width: 200.0, height: 200.0 }, SIGNED);
            refused(&mut s, id, Edit::Sanitize, SIGNED);
            // Pages after the signed one, and the unsigned page's own rotation, are untouched.
            s.apply(id, Edit::InsertBlankPage { at: 2, width: 200.0, height: 200.0 }).unwrap();
            s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
        }
    }

    /// Without a signature the same edits run as before.
    #[test]
    fn page_edits_run_in_a_document_without_a_signature() {
        let (mut s, id) = session_with(2);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        s.apply(id, Edit::ReversePages { pages: vec![0, 1] }).unwrap();
        s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        s.apply(id, Edit::InsertBlankPage { at: 0, width: 200.0, height: 200.0 }).unwrap();
        s.apply(id, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
        s.apply(id, Edit::Sanitize).unwrap();
    }

    /// A signature stamp named like a Fill & Sign one would be baked in by Fill & Sign flattening; it is refused.
    #[test]
    fn fill_sign_flattening_keeps_a_signature_stamp() {
        let (mut s, id) = session_with(1);
        let add = Edit::AddSignBox {
            page: 0,
            rect: [20.0, 200.0, 100.0, 240.0],
            role: "reviewer".into(),
            signer: None,
            label: "sign".into(),
            author: "Ada".into(),
        };
        s.apply(id, add).unwrap();
        let file = MarkFile { name: "q.png".into(), bytes: quadrant_png(), page: 0 };
        let sign = Edit::SignInBox {
            page: 0,
            index: 0,
            rect: [20.0, 200.0, 100.0, 240.0],
            name: "Signature".into(),
            file,
            author: "Ada".into(),
            meta: PPM_JSON.into(),
        };
        s.apply(id, sign).unwrap();
        refused(&mut s, id, Edit::FlattenFillSign, SIGNED);
    }

    #[test]
    fn every_creation_path_marks_the_owner_and_names_the_comment() {
        let (mut s, id) = session_with(2);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }).unwrap();
        s.apply(id, Edit::SetAnnotationStatus { page: 0, index: 0, state: ReviewState::Accepted, author: "A".into() }).unwrap();
        s.apply(id, Edit::MarkAnnotation { page: 0, index: 0, marked: true, author: "A".into() }).unwrap();
        let quad = pdfcraft_annot::rect_quad([20.0, 140.0, 80.0, 160.0]);
        let strike = Style::default_for(&Shape::TextMarkup { kind: Markup::StrikeOut, quads: vec![] });
        let caret = Style::default_for(&Shape::Caret { rect: [0.0; 4] });
        s.apply(id, Edit::ReplaceText { page: 0, quads: vec![quad], text: "new".into(), author: "A".into(), strike, caret }).unwrap();
        s.apply(id, add_ppm_stamp(0)).unwrap();
        let ink = Shape::Ink { strokes: vec![vec![[10.0, 100.0], [50.0, 120.0], [90.0, 100.0]]] };
        s.apply(id, fill_item(ink, "ink")).unwrap();
        s.apply(
            id,
            Edit::AddMeasurement(measure::NewMeasurement {
                page: 1,
                kind: measure::Kind::Distance,
                points: vec![[10.0, 20.0], [40.0, 60.0]],
                scale: measure::Scale::new(0.1, "m", 2).unwrap(),
                style: Style::default(),
                label: "Wall".into(),
                author: "A".into(),
            }),
        )
        .unwrap();
        // A comment file read in (XFDF exported from another document).
        let (mut other, oid) = session_with(2);
        other.apply(oid, rect_at(1, 30.0)).unwrap();
        let xfdf = other.export_data(oid, DataFormat::Xfdf, true, false).unwrap();
        s.apply(id, Edit::ImportData { name: "c.xfdf".into(), bytes: Arc::new(xfdf) }).unwrap();

        let mut names = std::collections::HashSet::new();
        let mut count = 0;
        for page in 0..2 {
            for d in page_annots(&s, id, page) {
                if matches!(d.name(b"Subtype"), Some(b"Popup" | b"Widget" | b"Link")) {
                    continue;
                }
                count += 1;
                assert_eq!(owner_text(&d).as_deref(), Some("u-a"), "{:?}", d.name(b"Subtype"));
                let nm = d.get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text()).unwrap_or_default();
                assert!(!nm.is_empty() && names.insert(nm), "every comment has its own /NM");
            }
        }
        // rectangle, 3 replies, strikeout + caret, stamp, ink, measurement, imported rectangle.
        assert!(count >= 10, "{count} comments");
    }

    #[test]
    fn nothing_is_written_without_an_actor() {
        let (mut s, id) = session_with(1);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        assert_eq!(owner_text(&page_annots(&s, id, 0)[0]), None);
        // And nothing is checked: anyone changes it.
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }).unwrap();
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    }

    #[test]
    fn the_owner_changes_and_deletes_their_own_comment() {
        let (mut s, id) = two_owners();
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }).unwrap();
        s.apply(id, Edit::ResizeAnnotation { page: 0, index: 0, rect: [10.0, 20.0, 90.0, 60.0] }).unwrap();
        s.apply(id, Edit::SetAnnotationContents { page: 0, index: 0, text: "x".into() }).unwrap();
        s.apply(id, Edit::StyleAnnotation { page: 0, index: 0, color: None, opacity: Some(0.5), width: None, endings: None }).unwrap();
        s.apply(id, Edit::FillAnnotation { page: 0, index: 0, fill: None }).unwrap();
        s.apply(id, Edit::SetAnnotationInfo { page: 0, index: 0, author: Some("Ann".into()), subject: None, icon: None }).unwrap();
        s.apply(id, Edit::LockAnnotation { page: 0, index: 0, locked: true }).unwrap();
        s.apply(id, Edit::LockAnnotation { page: 0, index: 0, locked: false }).unwrap();
        s.apply(id, Edit::SetAnnotationStatus { page: 0, index: 0, state: ReviewState::Accepted, author: "A".into() }).unwrap();
        s.apply(id, Edit::MarkAnnotation { page: 0, index: 0, marked: true, author: "A".into() }).unwrap();
        // The owner is untouched by all of it.
        assert_eq!(owner_text(&page_annots(&s, id, 0)[0]).as_deref(), Some("u-a"));
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    }

    #[test]
    fn someone_elses_comment_only_takes_replies() {
        let (mut s, id) = two_owners();
        let a = |page, index| (page, index);
        let (page, index) = a(0, 1);
        refused(&mut s, id, Edit::DeleteAnnotation { page, index }, OTHERS);
        refused(&mut s, id, Edit::MoveAnnotation { page, index, dx: 5.0, dy: 5.0 }, OTHERS);
        refused(&mut s, id, Edit::ResizeAnnotation { page, index, rect: [100.0, 20.0, 190.0, 60.0] }, OTHERS);
        refused(&mut s, id, Edit::SetAnnotationContents { page, index, text: "x".into() }, OTHERS);
        refused(&mut s, id, Edit::StyleAnnotation { page, index, color: None, opacity: Some(0.5), width: None, endings: None }, OTHERS);
        refused(&mut s, id, Edit::FillAnnotation { page, index, fill: None }, OTHERS);
        refused(&mut s, id, Edit::FontSizeAnnotation { page, index, size: 14.0 }, OTHERS);
        refused(&mut s, id, Edit::SetAnnotationInfo { page, index, author: Some("Mallory".into()), subject: None, icon: None }, OTHERS);
        refused(&mut s, id, Edit::LockAnnotation { page, index, locked: true }, OTHERS);
        refused(&mut s, id, Edit::SetAnnotationStatus { page, index, state: ReviewState::Rejected, author: "A".into() }, OTHERS);
        refused(&mut s, id, Edit::MarkAnnotation { page, index, marked: true, author: "A".into() }, OTHERS);
        refused(&mut s, id, Edit::EraseInk { page, index, path: vec![[100.0, 20.0], [140.0, 60.0]], radius: 5.0 }, OTHERS);
        // A reply is how others take part; it is theirs.
        s.apply(id, Edit::ReplyToAnnotation { page, index, text: "agreed".into(), author: "A".into() }).unwrap();
        let reply = page_annots(&s, id, 0).pop().unwrap();
        assert_eq!(owner_text(&reply).as_deref(), Some("u-a"));
        // The reply is u-a's, so u-b can't delete or edit it, while u-a can delete it.
        act(&mut s, Some("u-b"), false);
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 2 }, OTHERS);
        refused(&mut s, id, Edit::SetAnnotationContents { page: 0, index: 2, text: "x".into() }, OTHERS);
        act(&mut s, Some("u-a"), false);
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 2 }).unwrap();
    }

    #[test]
    fn a_comment_without_an_owner_is_locked_for_everyone_but_takes_replies() {
        let (mut s, id) = session_with(1);
        // Made with no actor (an original PDF's comment looks the same).
        s.apply(id, rect_at(0, 10.0)).unwrap();
        act(&mut s, Some("u-a"), false);
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, OTHERS);
        refused(&mut s, id, Edit::MoveAnnotation { page: 0, index: 0, dx: 1.0, dy: 1.0 }, OTHERS);
        refused(&mut s, id, Edit::SetAnnotationContents { page: 0, index: 0, text: "x".into() }, OTHERS);
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }).unwrap();
        // The reply is u-a's, but the parent still can't go: its reply is theirs, the comment not.
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, OTHERS);
    }

    #[test]
    fn deleting_your_comment_is_refused_while_it_has_replies_from_others() {
        let (mut s, id) = two_owners();
        act(&mut s, Some("u-b"), false);
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "hm".into(), author: "B".into() }).unwrap();
        act(&mut s, Some("u-a"), false);
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, REPLIES);
        // Even inside a batch, and a batch that fails leaves nothing behind.
        refused(
            &mut s,
            id,
            Edit::Batch {
                label: "b".into(),
                edits: vec![Edit::MoveAnnotation { page: 0, index: 0, dx: 1.0, dy: 1.0 }, Edit::DeleteAnnotation { page: 0, index: 0 }],
            },
            REPLIES,
        );
        // Moving it is fine, and u-b withdraws their reply, then it can go.
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 1.0, dy: 1.0 }).unwrap();
        act(&mut s, Some("u-b"), false);
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 2 }).unwrap();
        act(&mut s, Some("u-a"), false);
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    }

    #[test]
    fn your_own_replies_go_with_your_comment() {
        let (mut s, id) = two_owners();
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "mine".into(), author: "A".into() }).unwrap();
        s.apply(id, Edit::SetAnnotationStatus { page: 0, index: 0, state: ReviewState::Accepted, author: "A".into() }).unwrap();
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
        assert_eq!(page_annots(&s, id, 0).len(), 1, "only u-b's comment is left");
    }

    #[test]
    fn a_batch_sees_the_comments_made_earlier_in_it() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), false);
        let edits = vec![
            rect_at(0, 10.0),
            Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 },
            Edit::SetAnnotationContents { page: 0, index: 0, text: "x".into() },
        ];
        s.apply(id, Edit::Batch { label: "add and edit".into(), edits }).unwrap();
        assert_eq!(owner_text(&page_annots(&s, id, 0)[0]).as_deref(), Some("u-a"));
        // One foreign edit anywhere in a batch refuses the whole batch.
        act(&mut s, Some("u-b"), false);
        let edits = vec![rect_at(0, 100.0), Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }];
        refused(&mut s, id, Edit::Batch { label: "b".into(), edits }, OTHERS);
        assert_eq!(page_annots(&s, id, 0).len(), 1);
    }

    #[test]
    fn page_operations_that_drop_or_move_others_comments_are_refused() {
        let (mut s, id) = two_owners();
        refused(&mut s, id, Edit::DeletePages { pages: vec![0] }, PAGE);
        refused(&mut s, id, Edit::Flatten { comments: true, fields: false }, PAGE);
        refused(&mut s, id, Edit::DuplicatePages { pages: vec![0], at: None }, PAGE);
        refused(&mut s, id, Edit::MovePages { pages: vec![0], to: 2 }, PAGE);
        refused(&mut s, id, Edit::InsertBlankPage { at: 0, width: 200.0, height: 300.0 }, PAGE);
        refused(&mut s, id, Edit::Sanitize, PAGE);
        refused(&mut s, id, Edit::RemoveHidden { which: vec![Hidden::Comments] }, PAGE);
        // Rotating changes where a comment sits, which the save check compares too.
        refused(&mut s, id, Edit::RotatePages { pages: vec![0], degrees: 90 }, PAGE);
        // Pages without comments of others' are free: page 1 has none.
        s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
        s.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
        // Redaction marks of others are not applied or cleared by you.
        act(&mut s, Some("u-b"), false);
        let shape =
            Shape::Redact { quads: vec![pdfcraft_annot::rect_quad([80.0, 140.0, 100.0, 180.0])], overlay: String::new(), look: Default::default() };
        s.apply(
            id,
            Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "B".into() }),
        )
        .unwrap();
        act(&mut s, Some("u-a"), false);
        refused(&mut s, id, Edit::ApplyRedactions { pages: None }, PAGE);
        refused(&mut s, id, Edit::ClearRedactions, PAGE);
    }

    #[test]
    fn page_operations_on_your_own_comments_still_work() {
        let (mut s, id) = session_with(2);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        s.apply(id, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
        // The copy's comment is its own comment: its own /NM, still u-a's.
        let (first, copy) = (page_annots(&s, id, 0), page_annots(&s, id, 1));
        let nm = |d: &pdfcraft_cos::Dict| d.get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text());
        assert_ne!(nm(&first[0]), nm(&copy[0]));
        assert_eq!(owner_text(&copy[0]).as_deref(), Some("u-a"));
        s.apply(id, Edit::Flatten { comments: true, fields: false }).unwrap();
        assert!(page_annots(&s, id, 0).is_empty());
    }

    #[test]
    fn fill_and_sign_flattening_is_refused_for_someone_elses_marks() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-b"), false);
        s.apply(id, fill_item(Shape::Typewriter { rect: [20.0, 200.0, 120.0, 220.0], font_size: 10.0 }, "Hello")).unwrap();
        act(&mut s, Some("u-a"), false);
        refused(&mut s, id, Edit::FlattenFillSign, PAGE);
        act(&mut s, Some("u-b"), false);
        s.apply(id, Edit::FlattenFillSign).unwrap();
    }

    #[test]
    fn a_read_only_session_refuses_every_document_changing_edit() {
        let (mut s, id) = session_with(2);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        s.mark_saved(id, s.save_bytes(id).unwrap(), None).unwrap();
        assert!(!s.get(id).unwrap().dirty);
        act(&mut s, Some("u-a"), true);
        assert!(!s.get(id).unwrap().allows_annotation() && !s.get(id).unwrap().allows_modification() && !s.get(id).unwrap().allows_form_filling());
        assert!(!s.get(id).unwrap().can_edit_comment(0, 0) && !s.get(id).unwrap().can_delete_comment(0, 0));
        refused(&mut s, id, rect_at(1, 10.0), READ_ONLY);
        refused(&mut s, id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }, READ_ONLY);
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, READ_ONLY);
        refused(&mut s, id, Edit::RotatePages { pages: vec![0], degrees: 90 }, READ_ONLY);
        refused(&mut s, id, Edit::SetInfo { key: "Title".into(), value: "x".into() }, READ_ONLY);
        refused(&mut s, id, Edit::FlattenFillSign, READ_ONLY);
        refused(&mut s, id, Edit::Batch { label: "b".into(), edits: vec![] }, READ_ONLY);
        refused(&mut s, id, Edit::Batch { label: "b".into(), edits: vec![rect_at(1, 10.0)] }, READ_ONLY);
        // Read-only without an actor is the same, and turning it off brings editing back.
        act(&mut s, None, true);
        refused(&mut s, id, rect_at(1, 10.0), READ_ONLY);
        act(&mut s, None, false);
        s.apply(id, rect_at(1, 10.0)).unwrap();
    }

    const VIEWER_ONLY: &str = "this change isn't available here: only comments can be made in this view";

    fn viewer(s: &mut Session) {
        s.set_ownership(Ownership { scope: EditScope::Viewer, ..Default::default() });
    }

    /// A viewer takes part in comments, not in the document's own links; a builder still can.
    #[test]
    fn a_viewer_cannot_delete_or_change_a_link_annotation() {
        let (mut s, id) = session_with(1);
        s.apply(
            id,
            Edit::AddLink {
                page: 0,
                rect: [10.0, 10.0, 80.0, 30.0],
                action: LinkAction::Uri("https://example.org".into()),
                style: LinkStyle::default(),
            },
        )
        .unwrap();
        viewer(&mut s);
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, VIEWER_ONLY);
        refused(&mut s, id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 5.0 }, VIEWER_ONLY);
        s.set_ownership(Ownership { scope: EditScope::Viewer, actor: Some("u-a".into()), ..Default::default() });
        refused(&mut s, id, Edit::DeleteAnnotation { page: 0, index: 0 }, VIEWER_ONLY);
        s.set_ownership(Ownership { scope: EditScope::All, ..Default::default() });
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    }

    /// A viewer comments but changes neither pages nor content, alone or inside a `Batch`; the
    /// default scope (and `builder`) still does everything.
    #[test]
    fn a_viewer_scope_refuses_page_and_content_edits_but_not_comments() {
        let (mut s, id) = session_with(2);
        viewer(&mut s);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }).unwrap();
        s.apply(id, Edit::Batch { label: "b".into(), edits: vec![rect_at(1, 10.0)] }).unwrap();
        refused(&mut s, id, Edit::RotatePages { pages: vec![0], degrees: 90 }, VIEWER_ONLY);
        refused(&mut s, id, Edit::DeletePages { pages: vec![1] }, VIEWER_ONLY);
        refused(&mut s, id, Edit::SetInfo { key: "Title".into(), value: "x".into() }, VIEWER_ONLY);
        refused(&mut s, id, Edit::FlattenFillSign, VIEWER_ONLY);
        refused(&mut s, id, Edit::Batch { label: "b".into(), edits: vec![rect_at(1, 30.0), Edit::ReversePages { pages: vec![0, 1] }] }, VIEWER_ONLY);
        s.set_ownership(Ownership { scope: EditScope::All, ..Default::default() });
        s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    }

    fn measurement_for_test() -> measure::NewMeasurement {
        measure::NewMeasurement {
            page: 0,
            kind: measure::Kind::Distance,
            points: vec![[10.0, 20.0], [40.0, 60.0]],
            scale: measure::Scale::new(0.1, "m", 2).unwrap(),
            style: Style::default(),
            label: "Wall".into(),
            author: "A".into(),
        }
    }

    /// The host's policy opens a viewer to one kind of edit at a time, and no further.
    #[test]
    fn a_policy_group_opens_a_viewer_to_its_own_kind_of_edit_only() {
        let rotate = || Edit::RotatePages { pages: vec![0], degrees: 90 };
        let (mut s, id) = session_with(2);
        let on = |c: &[EditClass]| Ownership {
            scope: EditScope::Viewer,
            allow: c.iter().fold(EditClasses::default(), |a, c| a.with(*c)),
            ..Default::default()
        };
        s.set_ownership(on(&[EditClass::Page]));
        s.apply(id, rotate()).unwrap();
        refused(&mut s, id, Edit::SetInfo { key: "Title".into(), value: "x".into() }, VIEWER_ONLY);
        refused(&mut s, id, Edit::DeleteContent { page: 0, index: 0 }, VIEWER_ONLY);
        s.set_ownership(on(&[EditClass::Content]));
        refused(&mut s, id, rotate(), VIEWER_ONLY);
        refused(&mut s, id, Edit::AddMeasurement(measurement_for_test()), VIEWER_ONLY);
        s.set_ownership(on(&[EditClass::Measure]));
        s.apply(id, Edit::AddMeasurement(measurement_for_test())).unwrap();
        s.set_ownership(on(&[]));
        refused(&mut s, id, rotate(), VIEWER_ONLY);
        assert!(EditClasses::default().is_empty() && !EditClasses::default().with(EditClass::Page).has(EditClass::Content));
    }

    /// A signature is a change to the document too.
    #[test]
    fn a_viewer_scope_also_refuses_digital_signing() {
        let (mut s, id) = session_with(1);
        viewer(&mut s);
        let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
        let me = sign::pkcs12::open(&p12, "test").unwrap();
        let err = s.sign(id, &me, SignOptions::default()).expect_err("a viewer doesn't sign");
        assert_eq!(err.to_string(), VIEWER_ONLY);
    }

    #[test]
    fn a_read_only_document_opened_later_is_read_only_too() {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        act(&mut s, Some("u-a"), true);
        let id = s.open("later.pdf", None, Arc::new(fixture(1)), None).unwrap();
        refused(&mut s, id, rect_at(0, 10.0), READ_ONLY);
        assert_eq!(s.get(id).unwrap().ownership(), &Ownership { actor: Some("u-a".into()), read_only: true, ..Default::default() });
    }

    #[test]
    fn the_block_reason_names_the_cause() {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("a.pdf", None, Arc::new(fixture(1)), None).unwrap();
        assert_eq!(s.get(id).unwrap().change_block(), ChangeBlock::Permissions, "editable: only the PDF's own flags could be left");
        // The structure couldn't be read: no editor.
        s.docs.iter_mut().find(|d| d.id == id).unwrap().editor = None;
        assert_eq!(s.get(id).unwrap().change_block(), ChangeBlock::Unreadable);
        // The host's read-only setting wins whatever else is the case.
        act(&mut s, None, true);
        let ro = s.open("b.pdf", None, Arc::new(fixture(1)), None).unwrap();
        assert_eq!(s.get(ro).unwrap().change_block(), ChangeBlock::HostReadOnly);
        s.docs.iter_mut().find(|d| d.id == ro).unwrap().editor = None;
        assert_eq!(s.get(ro).unwrap().change_block(), ChangeBlock::HostReadOnly);
    }

    #[test]
    fn what_the_interface_asks_agrees_with_the_engine() {
        let (mut s, id) = two_owners();
        let d = s.get(id).unwrap();
        assert!(d.can_edit_comment(0, 0) && d.can_delete_comment(0, 0));
        assert!(!d.can_edit_comment(0, 1) && !d.can_delete_comment(0, 1));
        act(&mut s, Some("u-b"), false);
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "B".into() }).unwrap();
        act(&mut s, Some("u-a"), false);
        let d = s.get(id).unwrap();
        assert!(d.can_edit_comment(0, 0) && !d.can_delete_comment(0, 0), "u-b's reply keeps it");
    }

    #[test]
    fn owners_survive_a_save_and_a_reopen() {
        let (s, id) = two_owners();
        let bytes = s.save_bytes(id).unwrap();
        let mut again = Session::new().with_clock(|| 1_700_000_000);
        let id2 = again.open("again.pdf", None, bytes, None).unwrap();
        act(&mut again, Some("u-b"), false);
        refused(&mut again, id2, Edit::DeleteAnnotation { page: 0, index: 0 }, OTHERS);
        again.apply(id2, Edit::DeleteAnnotation { page: 0, index: 1 }).unwrap();
    }

    /// Export the comments (all of them) in `format`, as a comment file to read back in.
    fn comment_file(s: &Session, id: DocId, format: DataFormat) -> Arc<Vec<u8>> {
        Arc::new(s.export_data(id, format, true, false).unwrap())
    }

    #[test]
    fn reading_back_a_comment_file_keeps_the_owners() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        let xfdf = comment_file(&s, id, DataFormat::Xfdf);
        s.apply(id, Edit::ImportData { name: "c.xfdf".into(), bytes: xfdf }).unwrap();
        let l = page_annots(&s, id, 0);
        assert_eq!(l.len(), 1, "the same /NM overwrites in place");
        assert_eq!(owner_text(&l[0]).as_deref(), Some("u-a"), "and the owner stays");
        assert!(s.get(id).unwrap().can_edit_comment(0, 0));
    }

    #[test]
    fn reading_back_a_comment_file_over_someone_elses_comment_is_refused() {
        let (mut s, id) = two_owners();
        let xfdf = comment_file(&s, id, DataFormat::Xfdf);
        refused(&mut s, id, Edit::ImportData { name: "c.xfdf".into(), bytes: xfdf }, PAGE);
    }

    #[test]
    fn a_comment_file_cannot_hand_my_comment_to_someone_else() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        let fdf = comment_file(&s, id, DataFormat::Fdf);
        let text = String::from_utf8_lossy(&fdf).replace("(u-a)", "(u-z)");
        assert_ne!(text.as_bytes(), &fdf[..], "the file names the owner");
        s.apply(id, Edit::ImportData { name: "c.fdf".into(), bytes: Arc::new(text.into_bytes()) }).unwrap();
        assert_eq!(owner_text(&page_annots(&s, id, 0)[0]).as_deref(), Some("u-a"));
        assert!(s.get(id).unwrap().can_edit_comment(0, 0));
    }

    #[test]
    fn read_only_also_stops_undo_and_redo() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        act(&mut s, Some("u-a"), true);
        assert_eq!(s.undo(id).unwrap_err().to_string(), READ_ONLY);
        assert_eq!(s.redo(id).unwrap_err().to_string(), READ_ONLY);
        assert_eq!(page_annots(&s, id, 0).len(), 1);
    }

    #[test]
    fn a_new_actor_cannot_undo_the_old_ones_work() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 10.0)).unwrap();
        act(&mut s, Some("u-b"), false);
        assert!(s.get(id).unwrap().can_undo().is_none());
        assert_eq!(page_annots(&s, id, 0).len(), 1);
    }

    #[test]
    fn rules_for_the_next_open_leave_the_open_documents_alone() {
        let (mut s, id) = session_with(1);
        act(&mut s, Some("u-a"), true);
        s.set_open_ownership(Ownership::default());
        let second = s.open("two.pdf", None, Arc::new(fixture(1)), None).unwrap();
        assert!(s.get(second).unwrap().editable());
        assert!(!s.get(id).unwrap().editable(), "the first document stays read-only");
        assert_eq!(s.get(id).unwrap().ownership().actor.as_deref(), Some("u-a"));
    }

    #[test]
    fn any_change_to_a_foreign_comments_object_graph_is_refused() {
        let (mut s, id) = two_owners();
        let snap = |s: &Session| pdfcraft_annot::ownership::foreign_snapshot(&s.get(id).unwrap().editor.as_ref().unwrap().cos, "u-a");
        let kept = |s: &Session, before: &pdfcraft_annot::ownership::Foreign| {
            pdfcraft_annot::ownership::check_foreign_kept(&s.get(id).unwrap().editor.as_ref().unwrap().cos, before).is_ok()
        };
        let before = snap(&s);
        assert!(kept(&s, &before));
        // Even what the save check's field list doesn't name: flags (what a PDF/A conversion writes), dates, colour.
        for change in [("F", pdfcraft_cos::Object::Int(77)), ("C", pdfcraft_cos::Object::Array(vec![pdfcraft_cos::Object::Real(0.5); 3]))] {
            let before = snap(&s);
            raw(&mut s, id, 0, 1, |d| d.set(change.0.as_bytes().to_vec(), change.1.clone()));
            assert!(!kept(&s, &before), "{} changed", change.0);
        }
        raw(&mut s, id, 0, 1, |d| d.set(b"M".to_vec(), pdfcraft_cos::PdfString::text("D:20260101000000Z")));
        assert!(!kept(&s, &before));
    }

    /// Hang a chain of `n` arrays under u-b's comment (index 1), each pointing twice at the next
    /// when `shared`, once when not.
    fn hang_chain(s: &mut Session, id: DocId, n: usize, shared: bool) {
        let cos = &mut s.doc_mut(id).unwrap().editor.as_mut().unwrap().cos;
        let mut next = cos.add(pdfcraft_cos::Object::Int(1));
        for _ in 0..n {
            let item = pdfcraft_cos::Object::Ref(next);
            next = cos.add(pdfcraft_cos::Object::Array(if shared { vec![item.clone(), item] } else { vec![item] }));
        }
        raw(s, id, 0, 1, |d| d.set(b"X".to_vec(), pdfcraft_cos::Object::Ref(next)));
    }

    #[test]
    fn a_comment_with_a_shared_object_chain_does_not_stall_editing() {
        let (mut s, id) = two_owners();
        // [2 0 R 2 0 R] forty levels deep: 2^40 paths, 40 objects.
        hang_chain(&mut s, id, 40, true);
        let started = std::time::Instant::now();
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 1.0, dy: 1.0 }).unwrap();
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 1, text: "r".into(), author: "A".into() }).unwrap();
        assert!(started.elapsed().as_secs() < 1, "walking the shared chain took {:?}", started.elapsed());
    }

    #[test]
    fn a_comment_reaching_too_deep_makes_edits_fail_closed() {
        let (mut s, id) = two_owners();
        // A single line of 5000 objects: far past the depth limit, and no stack to spare for it.
        hang_chain(&mut s, id, 5000, false);
        let started = std::time::Instant::now();
        refused(&mut s, id, Edit::MoveAnnotation { page: 0, index: 0, dx: 1.0, dy: 1.0 }, PAGE);
        assert!(started.elapsed().as_secs() < 1);
    }

    #[test]
    fn rotating_a_page_with_someone_elses_comment_is_refused() {
        let (mut s, id) = two_owners();
        refused(&mut s, id, Edit::RotatePages { pages: vec![0], degrees: 90 }, PAGE);
        s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    }

    // ---- fixtures for the server-side save check ----

    fn nm_of(s: &Session, id: DocId, page: usize, index: usize) -> String {
        page_annots(s, id, page)[index].get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text()).unwrap_or_default()
    }

    /// Change the working document behind the engine's back, as a client that skips the checks would.
    fn raw(s: &mut Session, id: DocId, page: usize, index: usize, change: impl FnOnce(&mut pdfcraft_cos::Dict)) {
        let cos = &mut s.doc_mut(id).unwrap().editor.as_mut().unwrap().cos;
        let list = pdfcraft_model::pages(cos)[page].dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap();
        let r = list[index].as_ref().unwrap();
        cos.update_dict(r, change).unwrap();
    }

    fn reopened(bytes: &Arc<Vec<u8>>, actor: Option<&str>) -> (Session, DocId) {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("fixture.pdf", None, bytes.clone(), None).unwrap();
        act(&mut s, actor, false);
        (s, id)
    }

    /// `PPM_OWN_FIXTURES_DIR=<dir> PPM_OWN_OUTSIDE_PDF=<pdf-lib file> cargo test -p pdfcraft-engine --lib write_outside_tool_fixtures -- --ignored`
    /// runs a PDF whose annotations an outside tool wrote (no /PpmOwner) through the engine. Run it
    /// after `write_ownership_fixtures`: it adds files 13 to 16 and a section to the README.
    #[test]
    #[ignore = "writes files; set PPM_OWN_FIXTURES_DIR and PPM_OWN_OUTSIDE_PDF"]
    fn write_outside_tool_fixtures() {
        let dir = std::path::PathBuf::from(std::env::var_os("PPM_OWN_FIXTURES_DIR").expect("set PPM_OWN_FIXTURES_DIR"));
        let source = std::fs::read(std::env::var_os("PPM_OWN_OUTSIDE_PDF").expect("set PPM_OWN_OUTSIDE_PDF")).unwrap();
        let put = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
        put("13_outside_base.pdf", &source);

        let (s, id) = reopened(&Arc::new(source.clone()), Some("u-a"));
        let list = page_annots(&s, id, 0);
        assert!(list.iter().all(|d| d.get(b"PpmOwner").is_none()), "the outside annotations have no owner");
        put("14_outside_untouched_full_rewrite.pdf", &s.save_full_bytes(id).unwrap());
        put("15_outside_untouched_incremental.pdf", &s.save_bytes(id).unwrap());

        // u-a answers the Square (index 0). Replies are allowed on comments nobody owns.
        let (mut s2, id2) = reopened(&Arc::new(source), Some("u-a"));
        s2.apply(id2, Edit::ReplyToAnnotation { page: 0, index: 0, text: "a replies".into(), author: "A".into() }).unwrap();
        put("16_outside_ua_reply.pdf", &s2.save_bytes(id2).unwrap());
        put("16_outside_ua_reply_full_rewrite.pdf", &s2.save_full_bytes(id2).unwrap());

        let readme = dir.join("README.md");
        let mut text = std::fs::read_to_string(&readme).unwrap_or_default();
        text.push_str(
            "\n## Annotations from an outside tool (pdf-lib), all without /PpmOwner\n\n\
`13_outside_base.pdf` holds, on page 0: Square (which has a Popup), FreeText with /DA, Highlight, Ink, and a Stamp whose /AP draws an image XObject. Each has /NM `ext-<Subtype>`, /T `Outside Tool`, /F 4. Written by `outside.cjs` next to this README (pdf-lib, no object streams). They are all ownerless, so locked for everyone.\n\n\
Must pass for actor u-a (reference: `13_outside_base.pdf`):\n\
- `14_outside_untouched_full_rewrite.pdf`: opened with u-a and saved as a full rewrite, nothing changed.\n\
- `15_outside_untouched_incremental.pdf`: the same as an incremental save (no change, so it may equal the base byte for byte).\n\
- `16_outside_ua_reply.pdf` and `16_outside_ua_reply_full_rewrite.pdf`: u-a replied to the Square; the reply is u-a's, the outside annotations stay as they were.\n",
        );
        std::fs::write(&readme, text).unwrap();
    }

    /// `PPM_OWN_FIXTURES_DIR=<dir> cargo test -p pdfcraft-engine --lib write_ownership_fixtures -- --ignored`
    /// writes the PDFs the server's save check is tested with, and a README that names each comment.
    #[test]
    #[ignore = "writes files; set PPM_OWN_FIXTURES_DIR"]
    fn write_ownership_fixtures() {
        let dir = std::path::PathBuf::from(std::env::var_os("PPM_OWN_FIXTURES_DIR").expect("set PPM_OWN_FIXTURES_DIR to an empty directory"));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();

        // ---- 01: the base file. Page 0: ownerless (with and without /NM), u-a, u-b, u-b's reply to u-a's.
        let (mut s, id) = session_with(2);
        act(&mut s, None, false);
        s.apply(id, rect_at(0, 10.0)).unwrap(); // 0 ownerless, has /NM
        s.apply(id, rect_at(0, 60.0)).unwrap(); // 1 ownerless, /NM removed below
        raw(&mut s, id, 0, 1, |d| {
            d.remove(b"NM");
        });
        act(&mut s, Some("u-a"), false);
        s.apply(id, rect_at(0, 110.0)).unwrap(); // 2 u-a
        act(&mut s, Some("u-b"), false);
        s.apply(id, rect_at(0, 150.0)).unwrap(); // 3 u-b
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 2, text: "b replies to a".into(), author: "B".into() }).unwrap(); // 4 u-b reply to #2
        act(&mut s, Some("u-a"), false);
        s.apply(id, add_ppm_stamp(1)).unwrap(); // page 1 / 0 u-a stamp
        act(&mut s, Some("u-b"), false);
        s.apply(id, rect_at(1, 150.0)).unwrap(); // page 1 / 1 u-b
        let base = s.save_bytes(id).unwrap(); // incremental on the built file, so a full rewrite differs
        put("01_base.pdf", &base);
        let nm = |page, index| nm_of(&s, id, page, index);
        let names = [nm(0, 0), nm(0, 1), nm(0, 2), nm(0, 3), nm(0, 4), nm(1, 0), nm(1, 1)];

        // ---- 02: opened with u-a and saved without any change (a re-serialization).
        let (s2, id2) = reopened(&base, Some("u-a"));
        let incremental = s2.save_bytes(id2).unwrap();
        let full = s2.save_full_bytes(id2).unwrap();
        put("02_untouched_incremental.pdf", &incremental);
        put("02_untouched_full_rewrite.pdf", &full);
        assert_ne!(full, base, "a full rewrite is a different file");

        // ---- 03: u-a edits only their own comment (move, new text), adds one, replies to u-b's.
        let (mut s3, id3) = reopened(&base, Some("u-a"));
        s3.apply(id3, Edit::MoveAnnotation { page: 0, index: 2, dx: 7.0, dy: 7.0 }).unwrap();
        s3.apply(id3, Edit::SetAnnotationContents { page: 0, index: 2, text: "a edited".into() }).unwrap();
        s3.apply(id3, rect_at(0, 20.0)).unwrap();
        s3.apply(id3, Edit::ReplyToAnnotation { page: 0, index: 3, text: "a replies to b".into(), author: "A".into() }).unwrap();
        put("03_ua_edits_own.pdf", &s3.save_bytes(id3).unwrap());
        put("03_ua_edits_own_full_rewrite.pdf", &s3.save_full_bytes(id3).unwrap());

        // ---- 04..: saves that got around the engine's guard (no actor, or raw changes).
        let bypass = |name: &str, f: &dyn Fn(&mut Session, DocId)| {
            let (mut sx, idx) = reopened(&base, None);
            f(&mut sx, idx);
            put(name, &sx.save_bytes(idx).unwrap());
        };
        bypass("04_ub_comment_moved.pdf", &|s, id| s.apply(id, Edit::MoveAnnotation { page: 0, index: 3, dx: 9.0, dy: 9.0 }).unwrap());
        bypass("05_ub_comment_deleted.pdf", &|s, id| s.apply(id, Edit::DeleteAnnotation { page: 1, index: 1 }).unwrap());
        bypass("06_ownerless_comment_moved.pdf", &|s, id| s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 9.0, dy: 9.0 }).unwrap());
        bypass("07_ownerless_without_nm_moved.pdf", &|s, id| s.apply(id, Edit::MoveAnnotation { page: 0, index: 1, dx: 9.0, dy: 9.0 }).unwrap());
        bypass("08_ua_comment_deleted_with_ub_reply.pdf", &|s, id| s.apply(id, Edit::DeleteAnnotation { page: 0, index: 2 }).unwrap());
        bypass("09_ub_comment_taken_over.pdf", &|s, id| {
            raw(s, id, 0, 3, |d| {
                d.set(b"PpmOwner".to_vec(), pdfcraft_cos::PdfString::text("u-a"));
            })
        });
        bypass("10_page_inserted_before.pdf", &|s, id| s.apply(id, Edit::InsertBlankPage { at: 0, width: 200.0, height: 300.0 }).unwrap());
        bypass("11_new_comment_in_ub_name.pdf", &|s, id| {
            s.apply(id, rect_at(0, 20.0)).unwrap();
            raw(s, id, 0, 5, |d| {
                d.set(b"PpmOwner".to_vec(), pdfcraft_cos::PdfString::text("u-b"));
            });
        });
        bypass("12_new_comment_without_owner.pdf", &|s, id| s.apply(id, rect_at(0, 20.0)).unwrap());

        let readme = format!(
            "# Ownership fixtures for the server-side save check\n\n\
Written by the fork's engine tests (`write_ownership_fixtures`, `crates/engine/src/tests.rs`, branch ppm/ownership). \
Each file is a whole PDF; the check compares it with `01_base.pdf` for actor `u-a`. The /NM values change with every \
run, so read them from the file or from the table below (this README is written with the files).\n\n\
## Base comments (`01_base.pdf`, written by an incremental save of the built file; the full rewrites below differ from it as bytes)\n\n\
| page / index | owner (/PpmOwner) | /NM |\n|---|---|---|\n\
| 0 / 0 | none (comment from before owners) | {} |\n\
| 0 / 1 | none, and no /NM at all (server rule 3) | (none) |\n\
| 0 / 2 | u-a | {} |\n\
| 0 / 3 | u-b | {} |\n\
| 0 / 4 | u-b, a reply (/IRT) to 0 / 2 (server rule 4) | {} |\n\
| 1 / 0 | u-a, a PPM stamp with /PpmStamp | {} |\n\
| 1 / 1 | u-b | {} |\n\n\
## Must pass for actor u-a\n\n\
- `02_untouched_incremental.pdf`: `01_base.pdf` opened with actor u-a and saved with no change (incremental save, the web host's normal save).\n\
- `02_untouched_full_rewrite.pdf`: the same, saved as a full rewrite: every object renumbered or rewritten, /M and appearances may differ.\n\
- `03_ua_edits_own.pdf` and `03_ua_edits_own_full_rewrite.pdf`: u-a moved and re-worded their comment 0 / 2, added a new comment on page 0, and replied to u-b's 0 / 3 (the reply is u-a's).\n\n\
## Must be refused for actor u-a (403 annotated_ownership), made by an edit without the guard\n\n\
- `04_ub_comment_moved.pdf`: u-b's 0 / 3 moved (Rect changed). Rule 1; blocked: its /NM.\n\
- `05_ub_comment_deleted.pdf`: u-b's 1 / 1 deleted. Rule 1.\n\
- `06_ownerless_comment_moved.pdf`: the ownerless 0 / 0 moved. Rule 1.\n\
- `07_ownerless_without_nm_moved.pdf`: the ownerless 0 / 1 without /NM moved. Rule 3 (its page's fingerprints no longer match).\n\
- `08_ua_comment_deleted_with_ub_reply.pdf`: u-a's 0 / 2 deleted, which took u-b's reply 0 / 4 with it. Rule 1 for the reply; rule 4 for the pair.\n\
- `09_ub_comment_taken_over.pdf`: u-b's 0 / 3 now says /PpmOwner u-a. Rule 1 (the owner is part of what must stay).\n\
- `10_page_inserted_before.pdf`: a blank page inserted first, so every comment is on a different page. Rule 1 (page number is compared).\n\
- `11_new_comment_in_ub_name.pdf`: a new comment whose /PpmOwner is u-b. Rule 2.\n\
- `12_new_comment_without_owner.pdf`: a new comment with no /PpmOwner. Rule 2.\n\n\
Files 04 to 12 are incremental saves of `01_base.pdf` after the edit (`Session::save_bytes`).\n",
            names[0], names[2], names[3], names[4], names[5], names[6]
        );
        put("README.md", readme.as_bytes());
    }
}

// ---- annotation sharing with the host (`annotSync`) ----

mod annot_sync {
    use super::*;

    fn sharing(actor: &str) -> (Session, DocId) {
        let (mut s, id) = session_with(2);
        s.set_ownership(Ownership { actor: Some(actor.into()), annot_sync: true, ..Default::default() });
        (s, id)
    }

    fn rect(page: usize, x: f64) -> Edit {
        rect_comment(page, [x, 20.0, x + 40.0, 60.0])
    }

    /// The `/NM`s of the annotations on the page, in `/Annots` order (pop-ups included).
    fn names(s: &Session, id: DocId, page: usize) -> Vec<String> {
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let p = &pdfcraft_model::pages(cos)[page];
        let list = p.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        list.iter().filter_map(|e| cos.resolve(e).as_dict().and_then(|d| d.get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text()))).collect()
    }

    fn owner_of(s: &Session, id: DocId, nm: &str) -> Option<String> {
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let mut found = None;
        for p in pdfcraft_model::pages(cos) {
            let list = p.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
            for e in list {
                if let Some(d) = cos.resolve(&e).as_dict()
                    && d.get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text()).as_deref() == Some(nm)
                {
                    found = d.get(b"PpmOwner").and_then(|o| o.as_string()).map(|s| s.to_text());
                }
            }
        }
        found
    }

    fn remote(u: &AnnotUpsert, author: &str) -> RemoteAnnot {
        RemoteAnnot { annot_id: u.annot_id.clone(), author_id: author.into(), xfdf: u.xfdf.clone() }
    }

    fn only(changes: Option<AnnotChanges>) -> AnnotUpsert {
        let c = changes.expect("a change");
        assert!(c.deletes.is_empty(), "{c:?}");
        assert_eq!(c.upserts.len(), 1, "{c:?}");
        c.upserts.into_iter().next().unwrap()
    }

    fn history(s: &Session, id: DocId) -> usize {
        let e = s.get(id).unwrap().editor.as_ref().unwrap();
        e.undo.len() + e.redo.len()
    }

    /// Every state undo and redo hold, then the working one, as the `/NM`s they have on page 0.
    fn all_states(s: &Session, id: DocId) -> Vec<Vec<String>> {
        let e = s.get(id).unwrap().editor.as_ref().unwrap();
        let of = |cos: &pdfcraft_cos::Document| {
            let p = &pdfcraft_model::pages(cos)[0];
            let list = p.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
            let mut v: Vec<String> = list
                .iter()
                .filter_map(|x| cos.resolve(x).as_dict().and_then(|d| d.get(b"NM").and_then(|o| o.as_string()).map(|s| s.to_text())))
                .collect();
            v.sort();
            v
        };
        e.undo.iter().map(|x| of(&x.cos)).chain(e.redo.iter().map(|x| of(&x.cos))).chain(std::iter::once(of(&e.cos))).collect()
    }

    /// A host stamp is an ordinary annotation to the diff: it goes out once, owned by the actor,
    /// with the host's metadata inside, and never marks the file dirty.
    /// A review state is a reply of the actor: it goes out as one `text` element that carries the
    /// state and its model, which the server accepts as a text reply.
    #[test]
    fn a_status_reply_goes_out_as_a_text_with_state() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let parent = only(s.take_annot_changes(id));
        let nm = parent.annot_id.clone();
        let (page, index) = s.get(id).unwrap().annot_position(&nm).unwrap();
        s.apply(id, Edit::SetAnnotationStatus { page, index, state: ReviewState::Accepted, author: "alice".into() }).unwrap();
        let reply = only(s.take_annot_changes(id));
        assert_ne!(reply.annot_id, nm);
        assert!(reply.xfdf.contains("<text ") && reply.xfdf.contains("state=") && reply.xfdf.contains("statemodel="), "{}", reply.xfdf);
        assert!(!s.get(id).unwrap().dirty);
    }

    fn host_pairs() -> Vec<(String, String)> {
        vec![("commentId".into(), "c-1".into()), ("iframeComment".into(), "true".into()), ("tagNo".into(), "T-100".into())]
    }

    #[test]
    fn host_custom_data_goes_on_new_comments_and_replies_until_it_is_stopped() {
        let (mut s, id) = sharing("alice");
        s.set_annotation_custom_data(host_pairs()).unwrap();
        let has = |xfdf: &str| {
            xfdf.contains("trn-custom-data") && ["commentId", "c-1", "iframeComment", "true", "tagNo", "T-100"].iter().all(|t| xfdf.contains(t))
        };
        // Two comments and two answers (a reply and a status), all with the same values.
        s.apply(id, rect(0, 10.0)).unwrap();
        let first = only(s.take_annot_changes(id));
        s.apply(id, rect(0, 40.0)).unwrap();
        let second = only(s.take_annot_changes(id));
        let (page, index) = s.get(id).unwrap().annot_position(&first.annot_id).unwrap();
        s.apply(id, Edit::ReplyToAnnotation { page, index, text: "Agreed".into(), author: "alice".into() }).unwrap();
        let reply = only(s.take_annot_changes(id));
        s.apply(id, Edit::SetAnnotationStatus { page, index, state: ReviewState::Accepted, author: "alice".into() }).unwrap();
        let status = only(s.take_annot_changes(id));
        for up in [&first, &second, &reply, &status] {
            assert!(has(&up.xfdf), "{}", up.xfdf);
        }
        // The values are in the file too, so a saved copy sends them again.
        let saved = s.save_bytes(id).unwrap();
        assert!(saved.windows(13).any(|w| w == b"PpmCustomData"));
        // Stopped: the next comment has none, and the earlier ones keep theirs.
        s.set_annotation_custom_data(Vec::new()).unwrap();
        s.apply(id, rect(0, 70.0)).unwrap();
        let later = only(s.take_annot_changes(id));
        assert!(!later.xfdf.contains("commentId") && !later.xfdf.contains("tagNo"), "{}", later.xfdf);
        // Sign boxes and the page operations' copies never take them.
        s.set_annotation_custom_data(host_pairs()).unwrap();
        s.apply(
            id,
            Edit::AddSignBox {
                page: 0,
                rect: [20.0, 200.0, 100.0, 240.0],
                role: "reviewer".into(),
                signer: None,
                label: "sign".into(),
                author: "alice".into(),
            },
        )
        .unwrap();
        let sign_box = only(s.take_annot_changes(id));
        assert!(!sign_box.xfdf.contains("commentId"), "{}", sign_box.xfdf);
    }

    /// A batch of stamps reads the pages once for the whole batch and claims its stamps in one
    /// pass: what it leaves is what the same stamps placed one by one leave (place, turn on a
    /// rotated page, owner, host values), in one undo step.
    #[test]
    fn a_batch_of_stamps_leaves_what_single_stamps_leave() {
        let stamps = || {
            let mut natural = add_ppm_stamp(1);
            if let Edit::AddCustomStamp { rect, .. } = &mut natural {
                *rect = [60.0, 150.0, 60.0, 150.0];
            }
            vec![add_ppm_stamp(0), natural, add_ppm_stamp(1)]
        };
        let ready = || {
            let (mut s, id) = sharing("alice");
            s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
            s.take_annot_changes(id);
            s.set_annotation_custom_data(host_pairs()).unwrap();
            (s, id)
        };
        let (mut one, a) = ready();
        let steps = history(&one, a);
        for edit in stamps() {
            one.apply(a, edit).unwrap();
        }
        let (mut many, b) = ready();
        many.apply(b, Edit::Batch { label: "Add stamp".into(), edits: stamps() }).unwrap();
        assert_eq!(history(&many, b), steps + 1, "one undo step");

        let laid = |s: &Session, id| {
            let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
            pdfcraft_annot::summaries(cos).into_iter().map(|x| (x.page, x.index, x.subtype, x.author, x.rect)).collect::<Vec<_>>()
        };
        assert_eq!(laid(&many, b), laid(&one, a));
        let changes = many.take_annot_changes(b).expect("a change");
        assert_eq!(changes.upserts.len(), 3, "{changes:?}");
        let mut names: Vec<_> = changes.upserts.iter().map(|u| u.annot_id.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 3, "each stamp its own /NM");
        for up in &changes.upserts {
            assert!(up.xfdf.contains("commentId") && up.xfdf.contains("T-100"), "{}", up.xfdf);
            assert_eq!(owner_of(&many, b, &up.annot_id).as_deref(), Some("alice"));
        }
    }

    #[test]
    fn host_custom_data_also_goes_on_replace_text() {
        let (mut s, id) = sharing("alice");
        s.set_annotation_custom_data(host_pairs()).unwrap();
        let quad = pdfcraft_annot::rect_quad([20.0, 140.0, 80.0, 160.0]);
        let strike = Style::default_for(&Shape::TextMarkup { kind: Markup::StrikeOut, quads: vec![] });
        let caret = Style::default_for(&Shape::Caret { rect: [0.0; 4] });
        s.apply(id, Edit::ReplaceText { page: 0, quads: vec![quad], text: "new".into(), author: "alice".into(), strike, caret }).unwrap();
        let changes = s.take_annot_changes(id).expect("a change");
        assert!(!changes.upserts.is_empty());
        for up in &changes.upserts {
            assert!(up.xfdf.contains("commentId") && up.xfdf.contains("T-100"), "{}", up.xfdf);
        }
    }

    #[test]
    fn host_custom_data_is_checked() {
        let mut s = Session::new();
        let pairs = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        assert!(s.set_annotation_custom_data(pairs("ppmSigner", "x")).is_err(), "PdfCraft's own keys");
        assert!(s.set_annotation_custom_data(pairs("PPM-stamp", "x")).is_err(), "any case");
        assert!(s.set_annotation_custom_data(pairs("", "x")).is_err());
        assert!(s.set_annotation_custom_data(pairs(&"k".repeat(101), "x")).is_err());
        assert!(s.set_annotation_custom_data(pairs("k", &"v".repeat(2001))).is_err());
        assert!(s.set_annotation_custom_data((0..65).map(|i| (format!("k{i}"), "v".into())).collect()).is_err());
        assert!(s.set_annotation_custom_data(vec![("a".into(), "1".into()), ("a".into(), "2".into())]).is_err());
        assert!(s.set_annotation_custom_data((0..6).map(|i| (format!("k{i}"), "v".repeat(2000))).collect()).is_err(), "too much in all");
        assert!(s.set_annotation_custom_data(host_pairs()).is_ok());
    }

    /// The most customData allows still goes out: the worst characters (`\"`) escape to the longest XFDF.
    #[test]
    fn the_biggest_host_custom_data_still_goes_out() {
        let (mut s, id) = sharing("alice");
        let pairs: Vec<(String, String)> = (0..5).map(|i| (format!("k{i}"), "\"".repeat(1990))).collect();
        s.set_annotation_custom_data(pairs).unwrap();
        s.apply(id, rect(0, 10.0)).unwrap();
        let up = only(s.take_annot_changes(id));
        assert!(up.xfdf.contains("trn-custom-data") && up.xfdf.len() < 200_000, "{}", up.xfdf.len());
        assert!(s.take_annot_problems(id).is_empty());
    }

    /// An annotation of the actor's carrying `n` characters of PDFTron `trn-attachments` (as the page's `annotations.reset` stores it).
    fn with_attachment(max: usize, n: usize) -> (Session, DocId) {
        let (mut s, id) = session_with(2);
        s.set_ownership(Ownership { actor: Some("u-a".into()), annot_sync: true, max_xfdf_len: max, ..Default::default() });
        s.apply(id, rect(0, 10.0)).unwrap();
        only(s.take_annot_changes(id));
        let cos = &mut s.doc_mut(id).unwrap().editor.as_mut().unwrap().cos;
        // The attachment list is a JSON string inside the JSON map: its quotes are escaped.
        let custom = format!(r#"{{"trn-attachments":"[\"{}\"]","commentId":"c-1"}}"#, "A".repeat(n));
        let idx = pdfcraft_annot::summaries(cos).iter().position(|a| a.page == 0).unwrap();
        pdfcraft_annot::set_extra(cos, 0, idx, "PpmCustomData", &custom).unwrap();
        (s, id)
    }

    /// `maxAnnotationXfdfLength`: an annotation with a 300 KB or 1.5 MB attachment goes out to the host once the limit is raised,
    /// and is told as not saved (a problem) at the default.
    #[test]
    fn a_raised_xfdf_limit_lets_a_big_attachment_go_out() {
        for n in [300_000, 1_500_000] {
            let (mut s, id) = with_attachment(0, n);
            s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 0.0 }).unwrap();
            assert_eq!(s.take_annot_changes(id), None, "{n}: over the default limit nothing goes out");
            assert_eq!(s.take_annot_problems(id).len(), 1, "{n}: and the user is told");

            let (mut s, id) = with_attachment(8_000_000, n);
            s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 0.0 }).unwrap();
            let up = only(s.take_annot_changes(id));
            assert!(up.xfdf.contains("&quot;trn-attachments&quot;") && up.xfdf.len() > n, "{n}: {}", up.xfdf.len());
            assert!(s.take_annot_problems(id).is_empty(), "{n}");
        }
    }

    #[test]
    fn a_placed_stamp_goes_out_through_the_diff() {
        let (mut s, id) = sharing("alice");
        let file = MarkFile { name: "stamp.png".into(), bytes: quadrant_png(), page: 0 };
        s.apply(
            id,
            Edit::AddCustomStamp {
                page: 0,
                rect: [50.0, 50.0, 130.0, 90.0],
                name: "Approved".into(),
                file,
                author: "alice".into(),
                extra: Some(("PpmStamp".into(), "meta-1".into())),
            },
        )
        .unwrap();
        let up = only(s.take_annot_changes(id));
        assert_eq!((up.page, up.xfdf.contains("meta-1")), (0, true), "{up:?}");
        // The picture file as it came is kept with the stamp, so it isn't re-encoded to be sent.
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let page = &pdfcraft_model::pages(cos)[0];
        let list = page.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        let dict = list.iter().filter_map(|e| cos.resolve(e).as_dict().cloned()).next().unwrap();
        assert!(dict.get(b"PpmImageSrc").is_some());
        // What goes out is those very bytes, not a re-encoded picture.
        let data = up.xfdf.split("<imagedata>").nth(1).and_then(|t| t.split("</imagedata>").next()).expect("imagedata");
        let encoded = data.split("base64,").nth(1).expect("a data url");
        let sent = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).unwrap();
        assert_eq!(&sent, &*quadrant_png());
        assert!(!s.get(id).unwrap().dirty);
        assert!(s.take_annot_changes(id).is_none());
    }

    #[test]
    fn edits_undo_and_redo_are_handed_out_once_and_never_dirty() {
        let (mut s, id) = sharing("u-a");
        assert_eq!(s.take_annot_changes(id), None, "nothing yet");
        s.apply(id, rect(0, 10.0)).unwrap();
        let first = only(s.take_annot_changes(id));
        assert_eq!((first.page, first.annot_id.len()), (0, 36), "a fork-made UUID name");
        assert!(first.xfdf.contains(&format!("name=\"{}\"", first.annot_id)), "{}", first.xfdf);
        assert_eq!(s.take_annot_changes(id), None, "taken once");
        assert!(!s.get(id).unwrap().dirty, "an annotation is the host's to keep, not a file to save");

        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 30.0, dy: 0.0 }).unwrap();
        let moved = only(s.take_annot_changes(id));
        assert_eq!(moved.annot_id, first.annot_id);
        assert_ne!(moved.xfdf, first.xfdf);

        s.undo(id).unwrap();
        assert_eq!(only(s.take_annot_changes(id)).xfdf, first.xfdf, "undo hands out the earlier version");
        s.undo(id).unwrap();
        let gone = s.take_annot_changes(id).unwrap();
        assert_eq!((gone.upserts.len(), gone.deletes), (0, vec![first.annot_id.clone()]));
        s.redo(id).unwrap();
        assert_eq!(only(s.take_annot_changes(id)).xfdf, first.xfdf);
        assert!(!s.get(id).unwrap().dirty, "also after undo and redo");

        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
        assert_eq!(s.take_annot_changes(id).unwrap().deletes, vec![first.annot_id]);
    }

    #[test]
    fn a_batch_and_an_xfdf_import_are_handed_out_too() {
        let (mut s, id) = sharing("u-a");
        s.apply(id, Edit::Batch { label: "two".into(), edits: vec![rect(0, 10.0), rect(1, 10.0)] }).unwrap();
        let c = s.take_annot_changes(id).unwrap();
        assert_eq!(c.upserts.len(), 2);
        assert!(!s.get(id).unwrap().dirty);

        let (mut other, oid) = session_with(2);
        other.apply(oid, rect(1, 80.0)).unwrap();
        let xfdf = other.export_data(oid, DataFormat::Xfdf, true, false).unwrap();
        s.apply(id, Edit::ImportData { name: "c.xfdf".into(), bytes: Arc::new(xfdf) }).unwrap();
        let c = s.take_annot_changes(id).unwrap();
        assert_eq!(c.upserts.len(), 1, "{c:?}");
        assert_eq!(owner_of(&s, id, &c.upserts[0].annot_id).as_deref(), Some("u-a"));
        assert!(!s.get(id).unwrap().dirty, "an import of comments is annotation work too");
    }

    #[test]
    fn annotations_in_the_file_are_not_news() {
        let (mut s, id) = sharing("u-a");
        s.apply(id, rect(0, 10.0)).unwrap();
        let bytes = s.save_bytes(id).unwrap();
        let mut again = Session::new().with_clock(|| 1_700_000_000);
        again.set_open_ownership(Ownership { actor: Some("u-a".into()), annot_sync: true, ..Default::default() });
        let id2 = again.open("again.pdf", None, bytes, None).unwrap();
        assert_eq!(again.take_annot_changes(id2), None, "what the file had is not handed out");
        again.apply(id2, Edit::MoveAnnotation { page: 0, index: 0, dx: 5.0, dy: 0.0 }).unwrap();
        only(again.take_annot_changes(id2));
    }

    #[test]
    fn a_document_that_doesnt_share_is_as_before() {
        let (mut s, id) = session_with(1);
        s.set_ownership(Ownership { actor: Some("u-a".into()), ..Default::default() });
        s.apply(id, rect(0, 10.0)).unwrap();
        assert_eq!(s.take_annot_changes(id), None);
        assert!(s.get(id).unwrap().dirty);
        assert!(s.annots_reset(id, vec![]).is_err(), "the page never asked for sharing");
    }

    #[test]
    fn a_form_edit_still_makes_the_document_dirty() {
        let (mut s, id) = sharing("u-a");
        s.apply(id, Edit::SetInfo { key: "Title".into(), value: "x".into() }).unwrap();
        assert!(s.get(id).unwrap().dirty);
    }

    /// B makes two annotations and A receives them.
    fn with_remote() -> (Session, DocId, Vec<AnnotUpsert>) {
        let (mut b, bid) = sharing("u-b");
        b.apply(bid, rect(0, 100.0)).unwrap();
        b.apply(bid, rect(0, 150.0)).unwrap();
        let ups = b.take_annot_changes(bid).unwrap().upserts;
        assert_eq!(ups.len(), 2);
        let (mut a, aid) = sharing("u-a");
        let items = ups.iter().map(|u| remote(u, "u-b")).collect();
        let report = a.annots_apply(aid, items, vec![]).unwrap();
        assert_eq!((report.applied, report.failed.len()), (2, 0), "{report:?}");
        (a, aid, ups)
    }

    #[test]
    fn remote_annotations_take_the_servers_author_and_are_not_handed_back() {
        let (mut a, id, ups) = with_remote();
        for u in &ups {
            assert_eq!(owner_of(&a, id, &u.annot_id).as_deref(), Some("u-b"));
        }
        assert_eq!(a.take_annot_changes(id), None, "no echo");
        let d = a.get(id).unwrap();
        assert!(!d.dirty);
        assert_eq!(d.can_undo(), None, "no undo step");
        assert!(!d.can_edit_comment(0, 0), "someone else's");
    }

    #[test]
    fn undo_and_redo_never_remove_or_bring_back_remote_annotations() {
        let (mut a, id, ups) = with_remote();
        let (r1, r2) = (ups[0].annot_id.clone(), ups[1].annot_id.clone());
        a.apply(id, rect(1, 10.0)).unwrap();
        let m1 = only(a.take_annot_changes(id)).annot_id;
        // A remote annotation arrives after A's edit: the stored state before it gets it too.
        let (mut b, bid) = sharing("u-b");
        b.apply(bid, rect(0, 20.0)).unwrap();
        let late = b.take_annot_changes(bid).unwrap().upserts.remove(0);
        a.annots_apply(id, vec![remote(&late, "u-b")], vec![]).unwrap();
        assert_eq!(a.take_annot_changes(id), None);
        a.apply(id, rect(1, 80.0)).unwrap();
        let m2 = only(a.take_annot_changes(id)).annot_id;

        a.undo(id).unwrap();
        let c = a.take_annot_changes(id).unwrap();
        assert_eq!((c.upserts.len(), c.deletes), (0, vec![m2.clone()]), "only my annotation goes");
        a.undo(id).unwrap();
        assert_eq!(a.take_annot_changes(id).unwrap().deletes, vec![m1.clone()]);
        let present = names(&a, id, 0);
        for nm in [&r1, &r2, &late.annot_id] {
            assert!(present.contains(nm), "{nm} survives undo: {present:?}");
        }
        a.redo(id).unwrap();
        a.redo(id).unwrap();
        let c = a.take_annot_changes(id).unwrap();
        assert_eq!(c.upserts.iter().map(|u| u.annot_id.clone()).collect::<Vec<_>>().len(), 2, "{c:?}");
        for state in all_states(&a, id) {
            for nm in [&r1, &r2, &late.annot_id] {
                assert!(state.contains(nm), "every stored state has {nm}: {state:?}");
            }
        }
        assert!(!a.get(id).unwrap().dirty);
    }

    #[test]
    fn a_remote_delete_stays_deleted_through_redo_and_undo() {
        let (mut a, id, ups) = with_remote();
        let r1 = ups[0].annot_id.clone();
        a.apply(id, rect(1, 10.0)).unwrap();
        a.take_annot_changes(id);
        a.undo(id).unwrap();
        a.take_annot_changes(id);
        // The server deletes r1 while a redo is waiting.
        let done = a.annots_apply(id, vec![], vec![r1.clone()]).unwrap();
        assert_eq!(done.applied, 1);
        assert!(!names(&a, id, 0).contains(&r1));
        a.redo(id).unwrap();
        assert!(!names(&a, id, 0).contains(&r1), "redo doesn't resurrect it");
        a.undo(id).unwrap();
        assert!(!names(&a, id, 0).contains(&r1), "nor does undo");
        assert!(all_states(&a, id).iter().all(|s| !s.contains(&r1)));
        // My own annotation went through redo and undo and is back where it was handed out: no news.
        assert_eq!(a.take_annot_changes(id), None);
    }

    #[test]
    fn a_reject_puts_the_servers_state_back() {
        let (mut a, id) = sharing("u-a");
        a.apply(id, rect(0, 10.0)).unwrap();
        let original = only(a.take_annot_changes(id));
        a.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 40.0, dy: 0.0 }).unwrap();
        let moved = only(a.take_annot_changes(id));
        assert_ne!(moved.xfdf, original.xfdf);
        // The server refused the move: it still has the original.
        let item = RejectedAnnot { annot_id: original.annot_id.clone(), server: Some(remote(&original, "u-a")) };
        a.annots_reject(id, vec![item]).unwrap();
        assert_eq!(a.take_annot_changes(id), None, "the server's state isn't sent back");
        // Undoing the refused move changes nothing visible any more, and creates no news.
        a.undo(id).unwrap();
        let c = a.take_annot_changes(id);
        assert!(c.is_none() || c.as_ref().is_some_and(|c| c.upserts.iter().all(|u| u.xfdf == original.xfdf)), "{c:?}");
        // A refused new annotation (the server has none) is gone.
        a.redo(id).unwrap();
        a.take_annot_changes(id);
        a.apply(id, rect(1, 10.0)).unwrap();
        let fresh = only(a.take_annot_changes(id));
        a.annots_reject(id, vec![RejectedAnnot { annot_id: fresh.annot_id.clone(), server: None }]).unwrap();
        assert!(!names(&a, id, 1).contains(&fresh.annot_id));
        assert_eq!(a.take_annot_changes(id), None);
    }

    #[test]
    fn a_reject_brings_back_a_deleted_annotation_for_good() {
        let (mut a, id) = sharing("u-a");
        a.apply(id, rect(0, 10.0)).unwrap();
        let original = only(a.take_annot_changes(id));
        a.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
        assert_eq!(a.take_annot_changes(id).unwrap().deletes, vec![original.annot_id.clone()]);
        a.annots_reject(id, vec![RejectedAnnot { annot_id: original.annot_id.clone(), server: Some(remote(&original, "u-a")) }]).unwrap();
        assert!(names(&a, id, 0).contains(&original.annot_id));
        assert_eq!(a.take_annot_changes(id), None);
        assert_eq!(owner_of(&a, id, &original.annot_id).as_deref(), Some("u-a"));
        // The deletion is still in the history, and undoing it doesn't lose the annotation.
        a.undo(id).unwrap();
        assert!(names(&a, id, 0).contains(&original.annot_id));
    }

    #[test]
    fn a_reset_with_history_replaces_the_servers_annotations_in_every_state() {
        let (mut a, id, ups) = with_remote();
        let (r1, r2) = (ups[0].annot_id.clone(), ups[1].annot_id.clone());
        a.apply(id, rect(1, 10.0)).unwrap();
        a.apply(id, rect(1, 60.0)).unwrap();
        let mine = a.take_annot_changes(id).unwrap().upserts;
        assert_eq!(mine.len(), 2);
        // The server's list now: r1 changed (moved), r2 gone, a new r3.
        let (mut b, bid) = sharing("u-b");
        b.apply(bid, rect(0, 120.0)).unwrap();
        let r3 = b.take_annot_changes(bid).unwrap().upserts.remove(0);
        let r1_new = AnnotUpsert { xfdf: ups[0].xfdf.replacen("rect=\"", "rect=\"1", 1), ..ups[0].clone() };
        let report = a.annots_reset(id, vec![remote(&r1_new, "u-b"), remote(&r3, "u-b"), remote(&mine[0], "u-a"), remote(&mine[1], "u-a")]).unwrap();
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(a.take_annot_changes(id), None, "a reset isn't the user's change");
        for state in all_states(&a, id) {
            assert!(state.contains(&r1) && state.contains(&r3.annot_id), "{state:?}");
            assert!(!state.contains(&r2), "{state:?}");
        }
        assert!(!a.get(id).unwrap().dirty);
        // Undo twice and redo twice: the servers annotations are steady.
        a.undo(id).unwrap();
        a.undo(id).unwrap();
        a.redo(id).unwrap();
        a.redo(id).unwrap();
        let present = names(&a, id, 0);
        assert!(present.contains(&r1) && present.contains(&r3.annot_id) && !present.contains(&r2), "{present:?}");
    }

    #[test]
    fn a_reset_leaves_what_came_with_the_file_and_what_is_not_sent_yet() {
        let (mut a, id) = sharing("u-a");
        a.apply(id, rect(0, 10.0)).unwrap();
        // Not handed out yet: the reset must not take it away.
        let report = a.annots_reset(id, vec![]).unwrap();
        assert_eq!(report.failed.len(), 0);
        assert_eq!(names(&a, id, 0).len(), 1);
        assert_eq!(a.take_annot_changes(id).map(|c| c.upserts.len()), Some(1));
    }

    #[test]
    fn a_reset_keeps_my_reply_linked_to_the_remote_annotation() {
        let (mut a, id, ups) = with_remote();
        let parent = ups[0].annot_id.clone();
        let index = {
            let d = a.get(id).unwrap();
            (0..2).find(|i| d.annot_name_at(0, *i).as_deref() == Some(parent.as_str())).unwrap()
        };
        a.apply(id, Edit::ReplyToAnnotation { page: 0, index, text: "me too".into(), author: "A".into() }).unwrap();
        let reply = only(a.take_annot_changes(id));
        assert!(reply.xfdf.contains(&parent), "{}", reply.xfdf);
        // A reset with the same parent (and my reply, as the server has it) arrives.
        let items = vec![remote(&ups[0], "u-b"), remote(&ups[1], "u-b"), remote(&reply, "u-a")];
        let report = a.annots_reset(id, items).unwrap();
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(a.take_annot_changes(id), None);
        let d = a.get(id).unwrap();
        let cos = &d.editor.as_ref().unwrap().cos;
        let linked = pdfcraft_annot::summaries(cos)
            .into_iter()
            .find(|s| s.name.as_deref() == Some(reply.annot_id.as_str()))
            .expect("the reply is still there");
        assert!(linked.in_reply_to.is_some() || linked.parent.is_some(), "{linked:?}");
        // And the reply goes with a deleted parent only when the server says so.
        assert!(names(&a, id, 0).contains(&parent));
    }

    #[test]
    fn a_read_only_session_still_shows_what_the_server_sends() {
        let (mut b, bid) = sharing("u-b");
        b.apply(bid, rect(0, 100.0)).unwrap();
        let u = b.take_annot_changes(bid).unwrap().upserts.remove(0);
        let (mut a, id) = session_with(1);
        a.set_ownership(Ownership { actor: Some("u-a".into()), read_only: true, annot_sync: true, ..Default::default() });
        assert!(a.apply(id, rect(0, 10.0)).is_err());
        let report = a.annots_apply(id, vec![remote(&u, "u-b")], vec![]).unwrap();
        assert_eq!(report.applied, 1);
        assert!(names(&a, id, 0).contains(&u.annot_id));
        a.annots_apply(id, vec![], vec![u.annot_id.clone()]).unwrap();
        assert!(names(&a, id, 0).is_empty());
    }

    #[test]
    fn an_applied_item_that_is_already_here_is_skipped_and_a_bad_one_is_reported() {
        let (mut a, id, ups) = with_remote();
        let again = a.annots_apply(id, vec![remote(&ups[0], "u-b")], vec![]).unwrap();
        assert_eq!((again.applied, again.skipped), (0, 1));
        let mut bad = remote(&ups[0], "u-b");
        bad.annot_id = "other-name".into();
        let report = a.annots_apply(id, vec![bad, remote(&ups[1], "u-c")], vec![]).unwrap();
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert_eq!(report.applied, 1, "the good one still went in");
        assert_eq!(owner_of(&a, id, &ups[1].annot_id).as_deref(), Some("u-c"), "the server's author wins");
    }

    #[test]
    fn undo_that_would_take_away_a_comment_someone_replied_to_is_refused() {
        let (mut a, id) = sharing("u-a");
        a.apply(id, rect(0, 10.0)).unwrap();
        let parent = only(a.take_annot_changes(id));
        // B gets it and replies.
        let (mut b, bid) = sharing("u-b");
        b.annots_apply(bid, vec![remote(&parent, "u-a")], vec![]).unwrap();
        b.apply(bid, Edit::ReplyToAnnotation { page: 0, index: 0, text: "hi".into(), author: "B".into() }).unwrap();
        let reply = only(b.take_annot_changes(bid));
        a.annots_apply(id, vec![remote(&reply, "u-b")], vec![]).unwrap();
        let err = a.undo(id).expect_err("refused");
        assert_eq!(err.to_string(), "the comment has replies from someone else");
        assert!(names(&a, id, 0).contains(&parent.annot_id));
        assert_eq!(a.take_annot_changes(id), None);
        // Once the reply is gone the undo goes through.
        a.annots_apply(id, vec![], vec![reply.annot_id]).unwrap();
        a.undo(id).unwrap();
        assert_eq!(a.take_annot_changes(id).unwrap().deletes, vec![parent.annot_id]);
    }

    #[test]
    fn a_reply_to_a_reply_is_refused() {
        let (mut a, id) = sharing("u-a");
        a.apply(id, rect(0, 10.0)).unwrap();
        a.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }).unwrap();
        let reply_index = (0..3).find(|i| a.get(id).unwrap().annot_is_reply(0, *i)).expect("the reply");
        let before = history(&a, id);
        for edit in [
            Edit::ReplyToAnnotation { page: 0, index: reply_index, text: "rr".into(), author: "A".into() },
            Edit::SetAnnotationStatus { page: 0, index: reply_index, state: ReviewState::Accepted, author: "A".into() },
        ] {
            assert!(a.apply(id, edit).is_err());
        }
        assert_eq!(history(&a, id), before);
        // Without the sharing the old behaviour stays.
        let (mut plain, pid) = session_with(1);
        plain.apply(pid, rect(0, 10.0)).unwrap();
        plain.apply(pid, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "A".into() }).unwrap();
        assert!(plain.apply(pid, Edit::ReplyToAnnotation { page: 0, index: 1, text: "rr".into(), author: "A".into() }).is_ok());
    }

    #[test]
    fn positions_and_names_go_both_ways() {
        let (a, id, ups) = with_remote();
        let d = a.get(id).unwrap();
        let nm = &ups[1].annot_id;
        let (page, index) = d.annot_position(nm).unwrap();
        assert_eq!(d.annot_name_at(page, index).as_deref(), Some(nm.as_str()));
        assert_eq!(d.annot_position("nobody"), None);
        assert_eq!(a.annot_sync_doc(), Some(id));
    }

    /// A reset that lists what the actor already made (a reconnect) puts nothing back, so an undo
    /// of that edit still finds it undone.
    #[test]
    fn a_reset_does_not_put_the_actors_own_annotation_back() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let up = only(s.take_annot_changes(id));
        let report = s.annots_reset(id, vec![remote(&up, "alice")]).unwrap();
        assert_eq!((report.applied, report.skipped), (0, 1), "{report:?}");
        s.undo(id).unwrap();
        assert!(names(&s, id, 0).is_empty(), "the undo state did not get it back");
        assert_eq!(s.take_annot_changes(id).unwrap().deletes, vec![up.annot_id]);
    }

    /// An edit not yet handed out is neither removed nor replaced by a reset that arrives first.
    #[test]
    fn an_edit_waiting_to_go_out_survives_a_reset() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let first = only(s.take_annot_changes(id));
        s.apply(id, rect(0, 80.0)).unwrap();
        s.annots_reset(id, vec![remote(&first, "alice")]).unwrap();
        assert_eq!(names(&s, id, 0).len(), 2);
        let second = only(s.take_annot_changes(id));
        assert_ne!(second.annot_id, first.annot_id);
    }

    /// The host panel changes an annotation of the actor's: that one is applied, since it differs.
    #[test]
    fn a_panel_edit_of_the_actors_own_annotation_is_applied() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let up = only(s.take_annot_changes(id));
        let mut changed = remote(&up, "alice");
        changed.xfdf = changed.xfdf.replace("<square ", "<square opacity=\"0.5\" ").replace(" opacity=\"1\"", "");
        assert_ne!(changed.xfdf, up.xfdf);
        let report = s.annots_apply(id, vec![changed], vec![]).unwrap();
        assert_eq!((report.applied, report.skipped), (1, 0), "{report:?}");
        assert!(s.take_annot_changes(id).is_none(), "not handed back");
    }

    #[test]
    fn a_check_mark_stays_private() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        only(s.take_annot_changes(id));
        s.apply(id, Edit::MarkAnnotation { page: 0, index: 0, marked: true, author: "alice".into() }).unwrap();
        assert_eq!(s.take_annot_changes(id), None);
        assert!(!s.get(id).unwrap().dirty);
    }

    #[test]
    fn a_picture_is_kept_only_in_a_shared_document() {
        let (mut s, id) = session_with(1);
        let file = MarkFile { name: "stamp.png".into(), bytes: quadrant_png(), page: 0 };
        s.apply(id, Edit::AddCustomStamp { page: 0, rect: [50.0, 50.0, 130.0, 90.0], name: "A".into(), file, author: "a".into(), extra: None })
            .unwrap();
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let page = &pdfcraft_model::pages(cos)[0];
        let list = page.dict.get(b"Annots").map(|a| cos.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        let dict = list.iter().filter_map(|e| cos.resolve(e).as_dict().cloned()).next().unwrap();
        assert!(dict.get(b"PpmImageSrc").is_none());
    }

    /// A reply goes out after the annotation it replies to, whatever their names sort like.
    #[test]
    fn replies_go_out_after_their_parent() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        only(s.take_annot_changes(id));
        s.apply(id, Edit::ReplyToAnnotation { page: 0, index: 0, text: "r".into(), author: "alice".into() }).unwrap();
        s.apply(id, rect(0, 90.0)).unwrap();
        let c = s.take_annot_changes(id).unwrap();
        assert_eq!(c.upserts.len(), 2);
        assert!(!c.upserts[0].xfdf.contains("inreplyto"), "{:?}", c.upserts[0].xfdf);
        assert!(c.upserts[1].xfdf.contains("inreplyto"), "{:?}", c.upserts[1].xfdf);
    }

    /// The server writes an annotation out differently from the way it came in. A reset that lists
    /// the actor's own annotation in that form still leaves the actor's history alone.
    #[test]
    fn a_reset_with_the_servers_own_wording_leaves_the_actors_history_alone() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let first = only(s.take_annot_changes(id));
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 30.0, dy: 0.0 }).unwrap();
        let moved = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 1, vec![first.annot_id.clone()]);
        // The server's copy, as it wrote it out (the moved one with another opacity).
        let mut theirs = remote(&moved, "alice");
        theirs.xfdf = theirs.xfdf.replace("<square ", "<square opacity=\"0.5\" ");
        let report = s.annots_reset_at(id, vec![theirs], 1).unwrap();
        assert_eq!(report.skipped, 0, "{report:?}");
        assert_eq!(s.take_annot_changes(id), None, "what the server sent is not handed back");
        // The undo states were not touched: the move is undone to the first version.
        s.undo(id).unwrap();
        assert_eq!(only(s.take_annot_changes(id)).xfdf, first.xfdf);
    }

    /// A reset made before the page had the actor's delete does not bring the annotation back, now
    /// or at the next reset.
    #[test]
    fn a_late_reset_does_not_bring_back_what_the_actor_deleted() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let up = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 1, vec![up.annot_id.clone()]);
        s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
        assert_eq!(s.take_annot_changes(id).unwrap().deletes, vec![up.annot_id.clone()]);
        s.record_annot_sent(id, 2, vec![up.annot_id.clone()]);
        let report = s.annots_reset_at(id, vec![remote(&up, "alice")], 1).unwrap();
        assert_eq!((report.applied, names(&s, id, 0).len()), (0, 0), "{report:?}");
        // The next list was fetched after the page had the delete: it lacks the annotation.
        s.annots_reset_at(id, vec![], 2).unwrap();
        assert!(names(&s, id, 0).is_empty());
    }

    /// What was missed while disconnected (an administrator's delete or edit of the actor's own
    /// annotation) is brought in by the next reset, in the working document only.
    #[test]
    fn a_reset_catches_up_with_what_was_missed() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let a = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 1, vec![a.annot_id.clone()]);
        s.apply(id, rect(0, 90.0)).unwrap();
        let b = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 2, vec![b.annot_id.clone()]);
        // The page's list lacks `a` (deleted by an administrator) and has `b` changed.
        let mut edited = remote(&b, "alice");
        edited.xfdf = edited.xfdf.replace("<square ", "<square opacity=\"0.5\" ");
        let report = s.annots_reset_at(id, vec![edited], 2).unwrap();
        assert_eq!((report.applied, names(&s, id, 0).len()), (2, 1), "{report:?}");
        assert_eq!(s.take_annot_changes(id), None, "the server's state is not handed back");
        // The states that held the version the administrator deleted do not bring it back.
        assert!(all_states(&s, id).iter().all(|st| !st.contains(&a.annot_id)));
    }

    /// A delete by an administrator holds against an undo of something else, and an undo of the
    /// actor's own edit of that annotation still works.
    #[test]
    fn an_administrators_delete_survives_an_unrelated_undo_but_not_the_actors_own_edit_history() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let a = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 1, vec![a.annot_id.clone()]);
        s.apply(id, Edit::MoveAnnotation { page: 0, index: 0, dx: 30.0, dy: 0.0 }).unwrap();
        let moved = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 2, vec![moved.annot_id.clone()]);
        s.apply(id, rect(0, 90.0)).unwrap();
        let b = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 3, vec![b.annot_id.clone()]);
        // The administrator deleted `a`; the list the page fetched after message 3 has only `b`.
        s.annots_reset_at(id, vec![remote(&b, "alice")], 3).unwrap();
        assert_eq!(names(&s, id, 0), vec![b.annot_id.clone()]);
        // Undoing the unrelated `b` does not bring `a` back.
        s.undo(id).unwrap();
        assert!(names(&s, id, 0).is_empty(), "{:?}", names(&s, id, 0));
        assert_eq!(s.take_annot_changes(id).unwrap().deletes, vec![b.annot_id.clone()]);
        // The state before the move holds another version than the one the administrator deleted:
        // it stays, so undoing the actor's own move still works.
        s.undo(id).unwrap();
        assert_eq!(names(&s, id, 0), vec![a.annot_id.clone()], "the actor's own history still undoes");
    }

    /// An annotation the working document can't export has no known version: a state that lacks it
    /// does not get it from a reset.
    #[test]
    fn a_reset_does_not_put_an_unexportable_annotation_into_a_state_without_it() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let a = only(s.take_annot_changes(id));
        s.apply(id, rect(0, 90.0)).unwrap();
        let b = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 1, vec![a.annot_id.clone(), b.annot_id.clone()]);
        s.apply(id, Edit::SetAnnotationContents { page: 0, index: 0, text: "x".repeat(250_000) }).unwrap();
        // Too big for the server: nothing goes out and the working copy of `a` has no exportable version.
        assert_eq!(s.take_annot_changes(id), None);
        let wording = |u: &AnnotUpsert| {
            let mut r = remote(u, "alice");
            r.xfdf = r.xfdf.replace("<square ", "<square opacity=\"0.5\" ");
            r
        };
        s.annots_reset_at(id, vec![wording(&a), wording(&b)], 1).unwrap();
        let states = all_states(&s, id);
        assert!(states[0].is_empty(), "the state from before they were made stays without them: {states:?}");
    }

    /// What came with the file is not known to the server; the first list does not remove it.
    #[test]
    fn an_annotation_that_came_with_the_file_stays_after_the_first_reset() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let own = only(s.take_annot_changes(id));
        let bytes = s.save_bytes(id).unwrap();
        let mut t = Session::new();
        t.set_ownership(Ownership { actor: Some("alice".into()), annot_sync: true, ..Default::default() });
        let id2 = t.open("f.pdf", None, bytes, None).unwrap();
        assert_eq!(names(&t, id2, 0), vec![own.annot_id.clone()]);
        t.annots_reset_at(id2, vec![], 0).unwrap();
        assert_eq!(names(&t, id2, 0), vec![own.annot_id.clone()]);
    }

    /// An annotation made after the page fetched the list, handed out or not, is not touched by it.
    #[test]
    fn a_reset_leaves_what_the_actor_did_after_the_list_was_fetched() {
        let (mut s, id) = sharing("alice");
        s.apply(id, rect(0, 10.0)).unwrap();
        let sent = only(s.take_annot_changes(id));
        s.record_annot_sent(id, 5, vec![sent.annot_id.clone()]);
        s.apply(id, rect(0, 90.0)).unwrap();
        let report = s.annots_reset_at(id, vec![], 4).unwrap();
        assert_eq!((report.applied, names(&s, id, 0).len()), (0, 2), "{report:?}");
        assert_eq!(only(s.take_annot_changes(id)).page, 0, "the unsent one still goes out");
        // A list the page fetched after message 5 is the truth: it lacks them, so they go.
        s.annots_reset_at(id, vec![], 5).unwrap();
        assert!(names(&s, id, 0).is_empty());
    }

    /// A shared document draws no replies on the page (they are in the comments list), as the
    /// host's own viewer; any other document draws what it always did. The reply stays in the file.
    #[test]
    fn a_shared_document_leaves_replies_out_of_the_page_picture() {
        let (s, id) = sharing("u-a");
        assert!(s.get(id).unwrap().config.hide_replies);
        let (s2, id2) = session_with(1);
        assert!(!s2.get(id2).unwrap().config.hide_replies);
        // Turning the sharing off (a new ownership) draws them again, and on hides them.
        let (mut s3, id3) = session_with(1);
        s3.set_ownership(Ownership { actor: Some("u-a".into()), annot_sync: true, ..Default::default() });
        assert!(s3.get(id3).unwrap().config.hide_replies);
        s3.set_ownership(Ownership::default());
        assert!(!s3.get(id3).unwrap().config.hide_replies);
    }
}

#[test]
fn the_screen_watermark_is_not_in_image_exports_or_raster_prints() {
    use kurbo::Shape;
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let bytes = s.create_blank(200.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, bytes, None).unwrap();
    let plain = export::Exporter::from_source(s.get(id).unwrap().export_source()).png(0, 72.0).unwrap();
    let mark = Arc::new(pdfcraft_render::ScreenWatermark {
        key: "m".into(),
        outline: kurbo::Rect::new(-60.0, -60.0, 60.0, 60.0).to_path(0.1),
        rgb: [0.0; 3],
        alpha: 1.0,
        rotation: None,
    });
    assert!(s.set_watermark(id, Some(mark)));
    assert_eq!(s.watermark_key(id), Some("m"));
    // The screen takes it, the export source does not.
    let on_screen = pixel(&s, id, 0, 100, 200);
    assert_eq!(on_screen[..3], [0, 0, 0], "drawn on the screen: {on_screen:?}");
    let src = s.get(id).unwrap().export_source();
    assert!(src.config.watermark.is_none());
    assert_eq!(export::Exporter::from_source(src).png(0, 72.0).unwrap(), plain);
    assert!(s.set_watermark(id, None));
    assert_eq!(s.watermark_key(id), None);
}

fn sync_field(s: &mut Session, id: DocId, name: &str) -> FieldValue {
    let cos = &s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos;
    let f = pdfcraft_forms::fields(cos).into_iter().find(|f| f.name == name).unwrap();
    match f.kind {
        pdfcraft_forms::FieldKind::CheckBox => FieldValue::Check(!f.value.is_empty()),
        _ => FieldValue::Text(f.value.first().cloned().unwrap_or_default()),
    }
}

#[test]
fn sync_registers_follow_edits_undo_and_remote_changes_without_echo() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    assert!(s.take_sync_ops(id).is_empty(), "nothing is handed out at the start");

    // A local edit goes out as one register; asking again gives nothing.
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Ada".into()) }).unwrap();
    assert_eq!(s.take_sync_ops(id), vec![SyncOp::Reg(SyncReg::set("field:name", serde_json::json!("tAda")))]);
    assert!(s.take_sync_ops(id).is_empty());

    // Someone else checks the box: applied, no undo step, no dirty change, no echo.
    let undo_before = s.get(id).unwrap().can_undo().map(str::to_owned);
    let n = s.sync_apply(id, &[SyncOp::Reg(SyncReg::set("field:ok", serde_json::json!("c1")))]).unwrap();
    assert_eq!(n, 1);
    assert_eq!(sync_field(&mut s, id, "ok"), FieldValue::Check(true));
    assert_eq!(s.get(id).unwrap().can_undo().map(str::to_owned), undo_before);
    assert!(s.take_sync_ops(id).is_empty());

    // Undo takes back my own edit only: "name" is empty again, the other person's box stays.
    s.undo(id).unwrap();
    assert_eq!(sync_field(&mut s, id, "name"), FieldValue::Text(String::new()));
    assert_eq!(sync_field(&mut s, id, "ok"), FieldValue::Check(true));
    assert_eq!(s.take_sync_ops(id), vec![SyncOp::Reg(SyncReg::set("field:name", serde_json::json!("t")))]);

    // A change not taken yet would be in the wrong coordinates: applying refuses, and the change stays for the next take.
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Mine".into()) }).unwrap();
    assert!(s.sync_apply(id, &[SyncOp::Reg(SyncReg::set("field:name", serde_json::json!("tTheirs")))]).is_err());
    assert_eq!(s.take_sync_ops(id), vec![SyncOp::Reg(SyncReg::set("field:name", serde_json::json!("tMine")))]);
}

/// A received field value that an undo state has the field for but cannot take (read-only there): that state is
/// no longer gone back to, as it would take the value back.
#[test]
fn a_received_field_value_an_undo_state_cannot_take_drops_that_state() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("form.pdf", None, Arc::new(form_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Ada".into()) }).unwrap();
    let _ = s.take_sync_ops(id);
    {
        let d = s.docs.iter_mut().find(|d| d.id == id).unwrap();
        let state = &mut d.editor.as_mut().unwrap().undo.last_mut().unwrap().cos;
        let f = pdfcraft_forms::fields(state).into_iter().find(|f| f.name == "ok").unwrap();
        state.update_dict(f.obj, |d| d.set(b"Ff".to_vec(), pdfcraft_cos::Object::Int(1))).unwrap();
    }
    assert!(s.get(id).unwrap().can_undo().is_some());
    s.sync_apply(id, &[SyncOp::Reg(SyncReg::set("field:ok", serde_json::json!("c1")))]).unwrap();
    assert_eq!(sync_field(&mut s, id, "ok"), FieldValue::Check(true));
    assert!(s.get(id).unwrap().can_undo().is_none(), "the state that would take their box back is dropped");
}

/// What the host does for one editor: the client state machine, the session, a place in the server's log.
struct Peer {
    s: Session,
    id: DocId,
    client: craft_collab_ot::client::SyncClient<SyncOp>,
    cursor: usize,
    /// The page ids as the ops describe them; must always equal the document's.
    model: Vec<u64>,
}

/// A server that orders batches by arrival, and keeps the blobs.
struct Rig {
    peers: Vec<Peer>,
    log: Vec<(usize, u64, Vec<SyncOp>)>,
    blobs: std::collections::HashMap<String, Arc<Vec<u8>>>,
    /// How many remote batches left a stand-in page in a document (two people deleted the last pages).
    stand_ins: usize,
    /// An editor was told to open the room's saved copy again (a step did not fit, or its text change could not
    /// be told): the round is not compared.
    broken: bool,
    /// Why (the last time).
    why: String,
    /// Confirmed copies as the host keeps them, taking the server's order as peer 0 receives it: one change at a
    /// time, and in batches ([`Session::sync_mirror_apply`], at [`Rig::settle`]). They must end the same.
    one: (Session, DocId),
    many: (Session, DocId),
    queued: Vec<Vec<SyncOp>>,
    /// The copy taking one change at a time was told to resync: the copies are not compared.
    mirror_broken: bool,
}

impl Rig {
    fn new(n: usize, bytes: &[u8]) -> Rig {
        let peers = (0..n)
            .map(|k| {
                let mut s = Session::new().with_clock(|| 1_700_000_000);
                let id = s.open("p.pdf", None, Arc::new(bytes.to_vec()), None).unwrap();
                // Each editor leases its own ids.
                s.sync_keys_start_at(id, FIRST_LEASED_ID + (k as u64) * 1000).unwrap();
                let model: Vec<u64> = s.sync_page_ids(id).into_iter().flatten().collect();
                Peer { s, id, client: craft_collab_ot::client::SyncClient::new(0, 0), cursor: 0, model }
            })
            .collect();
        let mirror = || {
            let mut s = Session::new().with_clock(|| 1_700_000_000);
            let id = s.open("p.pdf", None, Arc::new(bytes.to_vec()), None).unwrap();
            s.sync_keys_open(id, None).unwrap();
            s.sync_mirror(id);
            (s, id)
        };
        Rig {
            peers,
            log: Vec::new(),
            blobs: Default::default(),
            stand_ins: 0,
            broken: false,
            why: String::new(),
            one: mirror(),
            many: mirror(),
            queued: Vec::new(),
            mirror_broken: false,
        }
    }
    /// A confirmed change for the copies: one goes in now, the other waits for the batch.
    fn confirmed(&mut self, ops: &[SyncOp]) {
        for (s, id) in [&mut self.one, &mut self.many] {
            for h in s.sync_missing_blobs(*id, ops) {
                s.sync_blob_put(*id, &h, self.blobs[&h].to_vec()).unwrap();
            }
        }
        if !self.mirror_broken {
            let (s, id) = &mut self.one;
            let _ = s.take_sync_ops(*id);
            if s.sync_apply(*id, ops).is_err() {
                self.mirror_broken = true;
            }
        }
        self.queued.push(ops.to_vec());
    }
    /// The batch goes in; both copies hold the same file.
    fn mirrors_agree(&mut self) {
        let queued = std::mem::take(&mut self.queued);
        let (s, id) = &mut self.many;
        let batched = s.sync_mirror_apply(*id, &queued);
        if self.broken || self.mirror_broken {
            return;
        }
        batched.unwrap();
        let (a, ai) = &mut self.one;
        let (b, bi) = &mut self.many;
        assert!(a.sync_save_bytes_without(*ai, &Default::default()).unwrap() == b.sync_save_bytes_without(*bi, &Default::default()).unwrap(), "the batched copy differs");
    }
    /// The page ids the document holds, without the stand-in page that keeps a document from being empty.
    fn tables_match(&self, who: usize, what: &str) {
        let p = &self.peers[who];
        let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
        let first = Self::real_ids(p).first().copied();
        if let Some(t) = first.and_then(|pid| d.keysync.as_ref().unwrap().lines.get(&pid)) {
            // The lines followed on the first page: its own, without the text of added items.
            let cos = &d.editor.as_ref().unwrap().cos;
            let lines = pdfcraft_edit::text_lines(cos, 0).unwrap();
            let item = pdfcraft_edit::item_lines(cos, 0, &lines);
            let now: Vec<String> = lines.into_iter().zip(item).filter(|(_, i)| !i).map(|(l, _)| l.text).collect();
            assert!(t.texts == now && t.ids.len() == now.len(), "{what} at {who}: table {t:?} text {now:?}");
        }
    }
    fn real_ids(p: &Peer) -> Vec<u64> {
        p.s.sync_page_ids(p.id).into_iter().flatten().filter(|i| *i != 1 << 62).collect()
    }
    /// What the user did since the last look goes to the client's buffer (always before anything is received).
    fn local(&mut self, who: usize) {
        if self.broken {
            return;
        }
        let p = &mut self.peers[who];
        let ops = p.s.take_sync_ops(p.id);
        if let Some(why) = p.s.sync_take_gap(p.id).or_else(|| p.s.sync_take_rewrite(p.id)) {
            self.why = why;
            self.broken = true;
            return;
        }
        Rig::model_apply(&mut p.model, &ops, &format!("local of {who}"));
        assert_eq!(p.model, Rig::real_ids(p), "local of {who}: ops {ops:?}");
        for (h, b) in p.s.take_sync_blobs(p.id) {
            self.blobs.insert(h, b);
        }
        p.client.local_edit(ops);
        self.tables_match(who, "after local");
    }
    /// The list the page steps describe: every step must fit it.
    fn model_apply(model: &mut Vec<u64>, ops: &[SyncOp], what: &str) {
        use craft_collab_ot::seq::SeqOp;
        for o in ops {
            if let SyncOp::Pages(p) = o {
                match p {
                    SeqOp::Del { i, id } => {
                        assert_eq!(model.get(*i), Some(id), "{what}: {p:?} on {model:?}");
                        model.remove(*i);
                    }
                    SeqOp::Ins { i, id, .. } => {
                        assert!(*i <= model.len(), "{what}: {p:?} on {model:?}");
                        if !model.contains(id) {
                            model.insert(*i, *id);
                        }
                    }
                    SeqOp::Mov { id, from, to } => {
                        assert_eq!(model.get(*from), Some(id), "{what}: {p:?} on {model:?}");
                        let e = model.remove(*from);
                        model.insert(*to, e);
                    }
                }
            }
        }
    }
    fn send(&mut self, who: usize) {
        self.local(who);
        if self.broken {
            return;
        }
        if let Some(b) = self.peers[who].client.next_send() {
            self.log.push((who, b.base, b.ops));
        }
    }
    fn deliver(&mut self, who: usize) {
        self.local(who);
        // The last editor takes what it receives at once ([`Session::sync_apply_many`], as the host does), the others
        // change by change: both must end the same.
        if who + 1 == self.peers.len() && who > 0 {
            return self.deliver_batched(who);
        }
        while !self.broken && self.peers[who].cursor < self.log.len() {
            let rev = self.peers[who].cursor as u64 + 1;
            let (from, base, ops) = self.log[self.peers[who].cursor].clone();
            self.peers[who].cursor += 1;
            let p = &mut self.peers[who];
            let entry = craft_collab_ot::client::Entry { rev, base, own: from == who, ops };
            let r = p.client.receive(&entry).unwrap();
            if who == 0 && !r.old {
                let confirmed = r.confirmed.clone();
                self.confirmed(&confirmed);
            }
            let p = &mut self.peers[who];
            if r.old || r.own {
                continue;
            }
            for h in p.s.sync_missing_blobs(p.id, &r.local) {
                p.s.sync_blob_put(p.id, &h, self.blobs[&h].to_vec()).unwrap();
            }
            Rig::model_apply(&mut p.model, &r.local, &format!("remote at {who} rev {rev}"));
            if let Err(e) = p.s.sync_apply(p.id, &r.local) {
                assert!(e.to_string().contains("resync"), "remote at {who} rev {rev}: {e}");
                self.why = e.to_string();
                self.broken = true;
                return;
            }
            assert_eq!(p.model, Rig::real_ids(p), "after remote at {who} rev {rev}: {:?}", r.local);
            let stand = p.s.sync_page_ids(p.id).contains(&Some(1 << 62));
            let local = r.local.clone();
            if stand {
                self.stand_ins += 1;
            }
            self.tables_match(who, &format!("after remote rev {rev} {local:?}"));
        }
    }
    fn deliver_batched(&mut self, who: usize) {
        let mut locals = Vec::new();
        while self.peers[who].cursor < self.log.len() {
            let rev = self.peers[who].cursor as u64 + 1;
            let (from, base, ops) = self.log[self.peers[who].cursor].clone();
            self.peers[who].cursor += 1;
            let p = &mut self.peers[who];
            let r = p.client.receive(&craft_collab_ot::client::Entry { rev, base, own: from == who, ops }).unwrap();
            if r.old || r.own {
                continue;
            }
            for h in p.s.sync_missing_blobs(p.id, &r.local) {
                p.s.sync_blob_put(p.id, &h, self.blobs[&h].to_vec()).unwrap();
            }
            Rig::model_apply(&mut p.model, &r.local, &format!("remote at {who} rev {rev}"));
            locals.push(r.local);
        }
        if locals.is_empty() {
            return;
        }
        let p = &mut self.peers[who];
        if let Err(e) = p.s.sync_apply_many(p.id, &locals) {
            assert!(e.to_string().contains("resync"), "remote batch at {who}: {e}");
            self.why = e.to_string();
            self.broken = true;
            return;
        }
        assert_eq!(p.model, Rig::real_ids(p), "after remote batch at {who}: {locals:?}");
        if p.s.sync_page_ids(p.id).contains(&Some(1 << 62)) {
            self.stand_ins += 1;
        }
        self.tables_match(who, &format!("after remote batch {locals:?}"));
    }
    /// Everything sent and delivered until nothing is left.
    fn settle(&mut self) {
        for _ in 0..4 {
            for who in 0..self.peers.len() {
                self.send(who);
            }
            for who in 0..self.peers.len() {
                self.deliver(who);
            }
        }
        self.mirrors_agree();
    }
}

fn rnd_with(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut seed = seed;
    move |n| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    }
}

/// Two editors change the same form at random (edits, undos) while a server orders their batches. Whatever
/// the interleaving, both end with the same values.
#[test]
fn sync_registers_converge_under_random_concurrent_edits() {
    let mut rnd = rnd_with(0x2545_f491_4f6c_dd1d);
    for round in 0..60 {
        let mut rig = Rig::new(2, &form_fixture());
        for _step in 0..40 {
            let who = rnd(2) as usize;
            let id = rig.peers[who].id;
            let s = &mut rig.peers[who].s;
            match rnd(6) {
                0 => {
                    let _ = s.apply(id, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text(format!("v{}", rnd(4))) });
                }
                1 => {
                    let _ = s.apply(id, Edit::SetFieldValue { name: "ok".into(), value: FieldValue::Check(rnd(2) == 1) });
                }
                2 => {
                    let _ = s.undo(id);
                }
                3 => rig.send(who),
                _ => rig.deliver(who),
            }
        }
        rig.settle();
        for name in ["name", "ok"] {
            let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
            let a = format!("{:?}", sync_field(&mut rig.peers[0].s, i0, name));
            let b = format!("{:?}", sync_field(&mut rig.peers[1].s, i1, name));
            assert_eq!(a, b, "round {round}: {name} differs");
        }
    }
}

/// The same with pages: moves, deletes, copies, turns and undos from three editors.
#[test]
fn sync_pages_converge_under_random_concurrent_edits() {
    let _ = pages_fuzz(4, 150, 0x9e37_79b9_7f4a_7c15);
}

/// Two pages and many deletes: the editors often delete the last pages between them. All must end with the
/// same document (one blank page stands in until a page comes).
#[test]
fn sync_pages_converge_when_everyone_deletes_the_last_pages() {
    let hit = pages_fuzz(2, 150, 0x1234_5678_9abc_def1);
    eprintln!("stand-in page in {hit} of 150 rounds");
    assert!(hit > 0, "the fuzz never reached the case");
}

fn pages_fuzz(pages: usize, rounds: usize, seed: u64) -> usize {
    let mut rnd = rnd_with(seed);
    let mut hit_rounds = 0;
    for round in 0..rounds {
        let mut rig = Rig::new(3, &fixture(pages));
        for _step in 0..40 {
            let who = rnd(3) as usize;
            let id = rig.peers[who].id;
            let s = &mut rig.peers[who].s;
            let n = s.get(id).unwrap().info.pages.len() as u64;
            match rnd(9) {
                0 => {
                    let _ = s.apply(id, Edit::MovePages { pages: vec![rnd(n) as usize], to: rnd(n) as usize });
                }
                1 if n > 1 => {
                    let _ = s.apply(id, Edit::DeletePages { pages: vec![rnd(n) as usize] });
                }
                2 => {
                    let _ = s.apply(id, Edit::RotatePages { pages: vec![rnd(n) as usize], degrees: 90 });
                }
                3 if n < 8 => {
                    let _ = s.apply(id, Edit::DuplicatePages { pages: vec![rnd(n) as usize], at: None });
                }
                4 => {
                    let _ = s.undo(id);
                }
                5 => {
                    let _ = s.redo(id);
                }
                6 => rig.send(who),
                _ => rig.deliver(who),
            }
        }
        rig.settle();
        if rig.stand_ins > 0 {
            hit_rounds += 1;
        }
        let view = |p: &Peer| {
            let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
            let cos = &d.editor.as_ref().unwrap().cos;
            let ids = p.s.sync_page_ids(p.id);
            let turns: Vec<i64> =
                pdfcraft_model::pages(cos).iter().map(|pg| pg.dict.get(b"Rotate").and_then(|r| cos.resolve(r).as_int()).unwrap_or(0)).collect();
            (ids, turns)
        };
        let first = view(&rig.peers[0]);
        for k in 1..3 {
            assert_eq!(first, view(&rig.peers[k]), "round {round}: editor {k} differs");
        }
    }
    hit_rounds
}

/// Two people delete different pages of a two-page document at the same time: both end with the same blank page.
#[test]
fn two_people_deleting_the_last_pages_between_them_end_with_the_same_document() {
    let mut rig = Rig::new(2, &fixture(2));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::DeletePages { pages: vec![0] }).unwrap();
    rig.peers[1].s.apply(i1, Edit::DeletePages { pages: vec![1] }).unwrap();
    rig.settle();
    let a = rig.peers[0].s.sync_page_ids(i0);
    let b = rig.peers[1].s.sync_page_ids(i1);
    assert_eq!(a, vec![Some(1 << 62)]);
    assert_eq!(a, b);
    // A page that comes in later replaces the blank one, on both sides.
    rig.peers[0].s.apply(i0, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
    rig.settle();
    let a = rig.peers[0].s.sync_page_ids(i0);
    let b = rig.peers[1].s.sync_page_ids(i1);
    assert_eq!(a, b);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_ne!(a[0], Some(1 << 62));
}

#[test]
fn order_ops_turn_one_page_order_into_another() {
    use craft_collab_ot::core::Doc;
    use craft_collab_ot::seq::SeqDoc;
    let mut seed = 7_u64;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..500 {
        let old: Vec<u64> = (1..=rnd(7) as u64 + 1).collect();
        let mut new: Vec<u64> = old.iter().copied().filter(|_| rnd(4) != 0).collect();
        for k in 0..rnd(3) {
            let at = rnd(new.len() + 1);
            new.insert(at, 100 + k as u64);
        }
        for i in (1..new.len()).rev() {
            if rnd(3) == 0 {
                new.swap(i, rnd(i + 1));
            }
        }
        let mut doc = SeqDoc(old.iter().map(|&i| (i, serde_json::Value::Null)).collect());
        for op in crate::sync_keys::order_ops(&old, &new) {
            doc.apply(&op).unwrap();
        }
        assert_eq!(doc.0.iter().map(|e| e.0).collect::<Vec<_>>(), new, "from {old:?}");
    }
}

fn page_nums(s: &Session, id: DocId) -> Vec<u64> {
    let cos = &s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos;
    pdfcraft_model::pages(cos).iter().map(|p| p.obj.num as u64).collect()
}

#[test]
fn page_order_goes_out_and_in_and_undo_leaves_the_others_changes() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(4)), None).unwrap();
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(4)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    b.sync_keys_start(ib).unwrap();

    // A moves page 4 to the front; B gets the same steps.
    a.apply(ia, Edit::MovePages { pages: vec![3], to: 0 }).unwrap();
    let ops = a.take_sync_ops(ia);
    assert_eq!(ops, vec![SyncOp::Pages(craft_collab_ot::seq::SeqOp::Mov { id: 4, from: 3, to: 0 })]);
    assert_eq!(b.sync_apply(ib, &ops).unwrap(), 1);
    assert_eq!(page_nums(&a, ia), page_nums(&b, ib));
    assert!(b.take_sync_ops(ib).is_empty(), "applying is not echoed");

    // B deletes a page; A applies it. Then B undoes its own delete only.
    b.apply(ib, Edit::DeletePages { pages: vec![1] }).unwrap();
    let ops = b.take_sync_ops(ib);
    a.sync_apply(ia, &ops).unwrap();
    assert_eq!(page_nums(&a, ia), page_nums(&b, ib));
    assert_eq!(page_nums(&a, ia).len(), 3);
    b.undo(ib).unwrap();
    let back = b.take_sync_ops(ib);
    assert_eq!(page_nums(&b, ib).len(), 4);
    assert!(back.iter().any(|o| matches!(o, SyncOp::Pages(craft_collab_ot::seq::SeqOp::Ins { id: FIRST_LEASED_ID, .. }))), "{back:?}");
    // A takes the page back with its content, in the same place, and nothing echoes.
    // The step names the page by hash; A has to fetch the bytes first (B's host uploads them).
    assert!(a.sync_apply(ia, &back).is_err(), "no page without its blob");
    assert_eq!(page_nums(&a, ia).len(), 3);
    let missing = a.sync_missing_blobs(ia, &back);
    assert_eq!(missing.len(), 1);
    let blobs = b.take_sync_blobs(ib);
    assert_eq!(blobs.len(), 1);
    assert_eq!(blobs[0].0, missing[0]);
    assert!(a.sync_blob_put(ia, &missing[0], b"wrong".to_vec()).is_err());
    a.sync_blob_put(ia, &blobs[0].0, blobs[0].1.to_vec()).unwrap();
    a.sync_apply(ia, &back).unwrap();
    assert_eq!(page_nums(&a, ia).len(), 4);
    let ids = |s: &Session, id: DocId| {
        let cos = &s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos;
        pdfcraft_model::pages(cos).iter().map(|p| p.dict.get(b"PpmPid").and_then(|r| cos.resolve(r).as_int())).collect::<Vec<_>>()
    };
    // The page is back as a new element: a new id, so that no id comes into the list twice.
    assert_eq!(ids(&a, ia)[1], Some(FIRST_LEASED_ID as i64));
    assert!(a.take_sync_ops(ia).is_empty());
    // The page A just got can be undone away on A and the undo list stays usable.
    a.apply(ia, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    a.undo(ia).unwrap();
}

#[test]
fn my_undo_of_a_new_page_leaves_a_move_someone_made_next_to_it() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(4)), None).unwrap();
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(4)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    b.sync_keys_start_at(ib, FIRST_LEASED_ID + 1000).unwrap();
    let ids = |s: &Session, id: DocId| s.sync_page_ids(id).into_iter().flatten().collect::<Vec<u64>>();
    // A makes a page after the first; B gets it.
    a.apply(ia, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
    let ops = a.take_sync_ops(ia);
    for (h, bytes) in a.take_sync_blobs(ia) {
        b.sync_blob_put(ib, &h, bytes.to_vec()).unwrap();
    }
    b.sync_apply(ib, &ops).unwrap();
    let made = ids(&b, ib)[1];
    assert_eq!(ids(&a, ia), vec![1, made, 2, 3, 4]);
    // B moves the last page right after it; A gets that.
    b.apply(ib, Edit::MovePages { pages: vec![4], to: 2 }).unwrap();
    let ops = b.take_sync_ops(ib);
    a.sync_apply(ia, &ops).unwrap();
    assert_eq!(ids(&a, ia), vec![1, made, 4, 2, 3]);
    // A takes its page back: B's move stays (after the page before the one taken away), and only the delete goes out.
    a.undo(ia).unwrap();
    assert_eq!(ids(&a, ia), vec![1, 4, 2, 3]);
    let back = a.take_sync_ops(ia);
    assert!(back.iter().all(|o| !matches!(o, SyncOp::Pages(craft_collab_ot::seq::SeqOp::Mov { .. }))), "the undo moves B's page back: {back:?}");
    b.sync_apply(ib, &back).unwrap();
    assert_eq!(ids(&b, ib), vec![1, 4, 2, 3]);
}

#[test]
fn a_page_turn_is_a_register_keyed_by_the_page_id() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    b.sync_keys_start(ib).unwrap();
    // B moves the last page up front while A turns it: the turn follows the page, not the position.
    b.apply(ib, Edit::MovePages { pages: vec![2], to: 0 }).unwrap();
    a.apply(ia, Edit::RotatePages { pages: vec![2], degrees: 90 }).unwrap();
    let from_a = a.take_sync_ops(ia);
    assert_eq!(from_a, vec![SyncOp::Reg(SyncReg::set("page:3:rot", serde_json::json!("90")))]);
    let from_b = b.take_sync_ops(ib);
    b.sync_apply(ib, &from_a).unwrap();
    a.sync_apply(ia, &from_b).unwrap();
    let turns = |s: &Session, id: DocId| {
        let cos = &s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos;
        pdfcraft_model::pages(cos)
            .iter()
            .map(|p| (p.obj.num, p.dict.get(b"Rotate").and_then(|r| cos.resolve(r).as_int()).unwrap_or(0)))
            .collect::<Vec<_>>()
    };
    assert_eq!(turns(&a, ia), turns(&b, ib));
    assert_eq!(turns(&b, ib)[0].1, 90);
}

#[test]
fn a_big_page_goes_by_hash_not_inside_the_steps() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    b.sync_keys_start(ib).unwrap();
    // Page 1 on A gets 2 MiB of content (past the 1 MiB a batch may hold), then is duplicated.
    {
        let cos = &mut a.docs.iter_mut().find(|d| d.id == ia).unwrap().editor.as_mut().unwrap().cos;
        let noise: Vec<u8> = (0..2_000_000u32).map(|i| b'0' + ((i.wrapping_mul(2654435761) >> 13) % 10) as u8).collect();
        let mut body = b"% ".to_vec();
        body.extend(noise);
        body.push(b'\n');
        let st = cos.add(pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::from_raw(pdfcraft_cos::Dict::new(), body)));
        let page = pdfcraft_model::pages(cos)[0].obj;
        cos.update_dict(page, |d| d.set(b"Contents".to_vec(), pdfcraft_cos::Object::Ref(st))).unwrap();
    }
    a.apply(ia, Edit::DuplicatePages { pages: vec![0], at: Some(1) }).unwrap();
    assert_eq!(page_nums(&a, ia).len(), 3);
    let ops = a.take_sync_ops(ia);
    let wire = serde_json::to_vec(&ops).unwrap();
    assert!(wire.len() < 4096, "the steps carry only a hash ({} bytes)", wire.len());
    let blobs = a.take_sync_blobs(ia);
    assert_eq!(blobs.len(), 1);
    assert!(blobs[0].1.len() > 1_048_576, "the page is bigger than a batch");
    assert_eq!(crate::blob_hash(&blobs[0].1), blobs[0].0);
    assert_eq!(crate::blob_refs(&ops), vec![blobs[0].0.clone()]);
    assert!(a.take_sync_blobs(ia).is_empty());
    b.sync_blob_put(ib, &blobs[0].0, blobs[0].1.to_vec()).unwrap();
    b.sync_apply(ib, &ops).unwrap();
    assert_eq!(page_nums(&b, ib).len(), 3);
}

#[test]
fn annotations_merge_by_property_and_the_later_write_wins_on_one_property() {
    use pdfcraft_annot::{NewAnnotation, Shape, Style};
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    b.sync_keys_start(ib).unwrap();
    let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    a.apply(
        ia,
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: "hi".into(), author: "Ada".into() }),
    )
    .unwrap();
    let made = a.take_sync_ops(ia);
    assert!(made.iter().any(|o| matches!(o, SyncOp::Reg(r) if r.key.matches(':').count() == 1 && r.key.starts_with("annot:"))), "{made:?}");
    b.sync_apply(ib, &made).unwrap();
    let notes = |s: &Session, id: DocId| s.get(id).unwrap().info.annotations.len();
    assert_eq!(notes(&b, ib), 1);
    assert!(b.take_sync_ops(ib).is_empty(), "applying is not echoed");

    // A changes the colour and B changes the text at the same time: both stay.
    a.apply(ia, Edit::StyleAnnotation { page: 0, index: 0, color: Some([1.0, 0.0, 0.0]), opacity: None, width: None, endings: None }).unwrap();
    b.apply(ib, Edit::SetAnnotationContents { page: 0, index: 0, text: "later".into() }).unwrap();
    let from_a = a.take_sync_ops(ia);
    let from_b = b.take_sync_ops(ib);
    assert!(!from_a.is_empty() && !from_b.is_empty(), "{from_a:?} {from_b:?}");
    b.sync_apply(ib, &from_a).unwrap();
    a.sync_apply(ia, &from_b).unwrap();
    let state = |s: &mut Session, id: DocId| {
        let doc = s.get(id).unwrap();
        let an = &doc.info.annotations[0];
        (format!("{:?}", an.color), an.contents.clone())
    };
    assert_eq!(state(&mut a, ia), state(&mut b, ib));
    assert_eq!(state(&mut a, ia).1.as_deref(), Some("later"));
    assert!(a.take_sync_ops(ia).is_empty() && b.take_sync_ops(ib).is_empty(), "no echo after merging");

    // B deletes it; A gets it gone.
    b.apply(ib, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    let gone = b.take_sync_ops(ib);
    a.sync_apply(ia, &gone).unwrap();
    assert_eq!(notes(&a, ia), 0);
}

#[test]
fn annotations_stay_out_of_the_room_when_annot_sync_is_on() {
    use pdfcraft_annot::{NewAnnotation, Shape, Style};
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
    a.set_ownership(Ownership { actor: Some("u1".into()), annot_sync: true, ..Default::default() });
    a.sync_keys_start(ia).unwrap();
    let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    a.apply(
        ia,
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() }),
    )
    .unwrap();
    assert!(a.take_sync_ops(ia).iter().all(|o| !matches!(o, SyncOp::Reg(r) if r.key.starts_with("annot:"))));
}

#[test]
fn after_a_reset_the_dropped_edits_go_back_on_the_new_document() {
    use craft_collab_ot::client::SyncClient;
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    let mut client = SyncClient::<SyncOp>::new(0, 0);
    a.apply(ia, Edit::MovePages { pages: vec![2], to: 0 }).unwrap();
    a.apply(ia, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    client.local_edit(a.take_sync_ops(ia));
    // The room's saved copy is opened again (here: the same bytes); the unconfirmed edits come back from the client.
    let dropped = client.reset(5);
    assert!(!dropped.is_empty());
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ib = b.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    b.sync_keys_start(ib).unwrap();
    assert!(b.sync_reapply(ib, &dropped).unwrap() >= 2);
    assert_eq!(b.sync_page_ids(ib), vec![Some(3), Some(1), Some(2)]);
    // They are the user's own changes again: handed out by the next take.
    let again = b.take_sync_ops(ib);
    assert_eq!(again, dropped);
}

#[test]
fn a_step_that_does_not_fit_is_skipped_and_the_rest_of_the_batch_goes_in() {
    use craft_collab_ot::seq::SeqOp;
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    let batch = vec![
        SyncOp::Pages(SeqOp::Del { i: 1, id: 99 }), // no such page here
        SyncOp::Pages(SeqOp::Mov { id: 3, from: 2, to: 0 }),
        SyncOp::Reg(SyncReg::set("page:1:rot".to_string(), serde_json::Value::String("90".into()))),
    ];
    let err = a.sync_apply(ia, &batch).unwrap_err();
    assert!(format!("{err:?}").contains("resync"), "{err:?}");
    // The steps that fit were applied, and nothing comes back as the user's own change.
    assert_eq!(a.sync_page_ids(ia), vec![Some(3), Some(1), Some(2)]);
    assert!(a.take_sync_ops(ia).is_empty());
    // The error is reported once.
    assert!(a.sync_apply(ia, &[]).is_ok());
}

#[test]
fn an_empty_meta_opens_like_none() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
    // The host stores `{}` beside a copy whose meta is empty: opening it again must not ask for a resync.
    a.sync_keys_open(ia, Some("{}")).unwrap();
    assert_eq!(a.sync_take_gap(ia), None);
}

#[test]
fn a_turn_from_the_room_shows_in_the_page_list() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    assert!(a.take_sync_ops(ia).is_empty());
    a.sync_apply(ia, &[SyncOp::Reg(SyncReg::set("page:2:rot".to_string(), serde_json::Value::String("270".into())))]).unwrap();
    // The view reads the turn from the page list, so it must be read again.
    assert_eq!(a.get(ia).unwrap().info.pages.iter().map(|p| p.rotation).collect::<Vec<_>>(), [0, 270]);
}

/// One page with two paragraphs of two lines each.
fn text_fixture() -> Vec<u8> {
    text_fixture_body(
        "BT /F1 12 Tf 20 250 Td (alpha one two) Tj 0 -14 Td (three four five) Tj ET BT /F1 12 Tf 20 150 Td (beta six) Tj 0 -14 Td (seven eight) Tj ET",
    )
}

fn text_fixture_body(body: &str) -> Vec<u8> {
    text_fixture_with("/F1 3 0 R", body, &[])
}

/// A one-page file: `fonts` is the page's font dictionary (F1 is object 3, Helvetica), `extra` the objects 6 and on.
fn text_fixture_with(fonts: &str, body: &str, extra: &[&str]) -> Vec<u8> {
    text_fixture_res(fonts, "", body, extra)
}

/// [`text_fixture_with`] with more entries (`more`, e.g. `/ExtGState << ... >>`) in the page's resources.
fn text_fixture_res(fonts: &str, more: &str, body: &str, extra: &[&str]) -> Vec<u8> {
    let height = if extra.is_empty() { 300 } else { 1000 };
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    objs.push(format!("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 400 {height}] >>").into_bytes());
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << {fonts} >> {more} >> >>").into_bytes());
    objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    objs.extend(extra.iter().map(|o| o.as_bytes().to_vec()));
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
    out
}

fn page_text(p: &Peer) -> Vec<String> {
    let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
    pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect()
}

/// What a reader of the page sees of each line: text, font, size, colour and box (to 0.01).
fn page_look(p: &Peer) -> Vec<String> {
    let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0)
        .unwrap()
        .into_iter()
        .map(|l| format!("{} | {} {} b{} i{} {:?} | {:?}", l.text, l.base_font, r2(l.size), l.bold, l.italic, l.color.map(r2), l.rect.map(r2)))
        .collect()
}

#[test]
fn text_edits_of_different_lines_both_stay_and_the_same_line_goes_to_the_later_write() {
    let mut rig = Rig::new(2, &text_fixture());
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one two", "three four five", "beta six", "seven eight"]);
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA".into() }).unwrap();
    rig.settle();
    let want = vec!["ALPHA", "three four five", "BETA", "seven eight"];
    assert_eq!(page_text(&rig.peers[0]), want);
    assert_eq!(page_text(&rig.peers[1]), want);
    // The same line: peer 0's write reaches the server first, peer 1's is later and wins.
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 3, text: "first".into() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "second".into() }).unwrap();
    rig.send(0);
    rig.send(1);
    rig.settle();
    assert_eq!(page_text(&rig.peers[0])[3], "second");
    assert_eq!(page_text(&rig.peers[1])[3], "second");
}

/// The lines a take hands out, by page id and line id.
fn line_steps(ops: &[SyncOp]) -> Vec<(u64, String)> {
    ops.iter()
        .filter_map(|o| match o {
            SyncOp::Text(crate::sync_lines::TextOp::Line { id, text, .. }) => Some((*id, text.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn my_undo_on_a_page_someone_else_edited_takes_back_only_my_line() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    rig.settle();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA".into() }).unwrap();
    rig.settle();
    let want = vec!["ALPHA", "three four five", "BETA", "seven eight"];
    assert_eq!(page_text(&rig.peers[0]), want);
    // Peer 0 takes back its own edit: peer 1's line stays, and nothing of it goes out as peer 0's.
    rig.peers[0].s.undo(i0).unwrap();
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one two", "three four five", "BETA", "seven eight"]);
    let ops = rig.peers[0].s.take_sync_ops(i0);
    let steps = line_steps(&ops);
    assert!(steps.iter().all(|(_, t)| t != "beta six"), "the undo hands out peer 1's old line: {ops:?}");
    assert!(steps.iter().any(|(_, t)| t == "alpha one two"), "the undo hands out its own line: {ops:?}");
    rig.peers[0].client.local_edit(ops);
    rig.settle();
    let after = vec!["alpha one two", "three four five", "BETA", "seven eight"];
    assert_eq!(page_text(&rig.peers[0]), after);
    assert_eq!(page_text(&rig.peers[1]), after);
    let (m, mi) = &rig.one;
    let d = m.docs.iter().find(|d| d.id == *mi).unwrap();
    let mirror: Vec<String> = pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect();
    assert_eq!(mirror, after);
    // And redo puts peer 0's line back, still beside peer 1's.
    rig.peers[0].s.redo(i0).unwrap();
    assert_eq!(page_text(&rig.peers[0]), want);
}

fn all_texts(rig: &Rig) -> Vec<Vec<String>> {
    let (m, mi) = &rig.one;
    let d = m.docs.iter().find(|d| d.id == *mi).unwrap();
    let mirror: Vec<String> = pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect();
    vec![page_text(&rig.peers[0]), page_text(&rig.peers[1]), mirror]
}

#[test]
fn my_undo_of_a_line_someone_wrote_over_later_leaves_their_text() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    rig.settle();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 0, text: "theirs".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.undo(i0).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    assert!(line_steps(&ops).is_empty(), "the undo of a line written over hands out a line: {ops:?}");
    rig.peers[0].client.local_edit(ops);
    rig.settle();
    let want: Vec<String> = ["theirs", "three four five", "beta six", "seven eight"].map(String::from).to_vec();
    assert_eq!(all_texts(&rig), vec![want.clone(), want.clone(), want]);
}

#[test]
fn a_received_line_is_written_into_undo_states_of_an_untouched_page_without_reading_them() {
    let mut rig = Rig::new(2, &big_text_fixture(2, 4));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    // Peer 0's undo holds twenty states, all with page 1 as it is now.
    for k in 0..20 {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 1, line: 0, text: format!("mine {k}") }).unwrap();
        rig.settle();
    }
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 0, text: "theirs".into() }).unwrap();
    let ops = rig.peers[1].s.take_sync_ops(i1);
    let before = crate::sync_lines::READS.with(|c| c.get());
    let _ = rig.peers[0].s.take_sync_ops(i0);
    rig.peers[0].s.sync_apply(i0, &ops).unwrap();
    let reads = crate::sync_lines::READS.with(|c| c.get()) - before;
    assert!(reads < 5, "page 0 was read {reads} times for twenty states that have it as it was");
    // And the states took the line: undoing everything leaves it.
    for _ in 0..20 {
        rig.peers[0].s.undo(i0).unwrap();
    }
    let texts = |p: usize| pdfcraft_edit::text_lines(&rig.peers[0].s.docs.iter().find(|d| d.id == i0).unwrap().editor.as_ref().unwrap().cos, p).unwrap();
    assert_eq!(texts(0)[0].text, "theirs");
    assert!(texts(1)[0].text.starts_with("page 1 line 0"), "{:?}", texts(1)[0].text);
}

/// Steps received one after another, on a page this side has not touched since its twenty undo states, go into the
/// states without being written there again: they take what was written (and keep it shared with the document).
#[test]
fn received_lines_go_into_undo_states_that_hold_the_page_without_being_written_again() {
    let mut rig = Rig::new(2, &big_text_fixture(2, 4));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    for k in 0..20 {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 1, line: 0, text: format!("mine {k}") }).unwrap();
        rig.settle();
    }
    for r in 0..3 {
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: r % 2, text: format!("theirs {r}") }).unwrap();
        let ops = rig.peers[1].s.take_sync_ops(i1);
        let _ = rig.peers[0].s.take_sync_ops(i0);
        let (puts, reads) = (crate::sync_lines::STATE_PUTS.with(|c| c.get()), crate::sync_lines::READS.with(|c| c.get()));
        rig.peers[0].s.sync_apply(i0, &ops).unwrap();
        let puts = crate::sync_lines::STATE_PUTS.with(|c| c.get()) - puts;
        let reads = crate::sync_lines::READS.with(|c| c.get()) - reads;
        assert_eq!(puts, 0, "step {r}: the line was written again into {puts} of twenty states that hold the page");
        assert!(reads < 3, "step {r}: page read {reads} times");
    }
    for _ in 0..20 {
        rig.peers[0].s.undo(i0).unwrap();
    }
    let texts = |p: usize| pdfcraft_edit::text_lines(&rig.peers[0].s.docs.iter().find(|d| d.id == i0).unwrap().editor.as_ref().unwrap().cos, p).unwrap();
    assert_eq!(texts(0)[0].text, "theirs 2");
    assert_eq!(texts(0)[1].text, "theirs 1");
    assert!(texts(1)[0].text.starts_with("page 1 line 0"), "{:?}", texts(1)[0].text);
}

/// Copies removed on a page whose lines this side's undo states hold otherwise: each state pairs its lines with the
/// baseline once, not once per line removed.
#[test]
fn removed_copies_pair_a_states_lines_once() {
    let body = "BT /F1 12 Tf 20 250 Td (alpha one two) Tj 0 -14 Td (three four five) Tj 0 -14 Td (six seven) Tj ET \
                BT /F1 12 Tf 20 250 Td (alpha one two) Tj 0 -14 Td (three four five) Tj 0 -14 Td (six seven) Tj ET \
                BT /F1 12 Tf 20 100 Td (beta six) Tj ET";
    let mut rig = Rig::new(2, &text_fixture_body(body));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let at = page_text(&rig.peers[0]).iter().position(|t| t == "beta six").unwrap();
    for k in 0..5 {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: at, text: format!("mine {k}") }).unwrap();
        rig.settle();
    }
    rig.peers[1].s.apply(i1, Edit::EditTextBlock { page: 0, block: 0, text: "ONE\nTWO\nTHREE".into(), style: Default::default() }).unwrap();
    let ops = rig.peers[1].s.take_sync_ops(i1);
    let drops = ops.iter().find_map(|o| if let SyncOp::Text(crate::sync_lines::TextOp::Drop { ids, .. }) = o { Some(ids.len()) } else { None });
    assert!(drops.is_some_and(|n| n >= 2), "{ops:?}");
    let _ = rig.peers[0].s.take_sync_ops(i0);
    let drop: Vec<SyncOp> = ops.iter().filter(|o| matches!(o, SyncOp::Text(crate::sync_lines::TextOp::Drop { .. }))).cloned().collect();
    let before = crate::sync_lines::MATCHES.with(|c| c.get());
    rig.peers[0].s.sync_apply(i0, &drop).unwrap();
    let matches = crate::sync_lines::MATCHES.with(|c| c.get()) - before;
    assert!(matches <= 5, "{matches} pairings for five states");
}

/// Font hashes are kept for as many living font streams as there are: past 256 none is worked out again.
#[test]
fn font_hashes_of_many_living_streams_are_kept() {
    let fonts: Vec<std::sync::Arc<pdfcraft_cos::Object>> = (0..300).map(|k| std::sync::Arc::new(pdfcraft_cos::Object::Int(k))).collect();
    for f in &fonts {
        crate::sync_fonts::raw_hash(f, b"font");
    }
    let before = crate::sync_fonts::RAW_HASHED.with(|c| c.get());
    for f in &fonts {
        crate::sync_fonts::raw_hash(f, b"font");
    }
    assert_eq!(crate::sync_fonts::RAW_HASHED.with(|c| c.get()) - before, 0);
}

/// A received step on a page with a long history of my edits writes the nearest states within its budget and drops
/// the older ones (told once): what undo is left takes back my newest edits only, never the other person's line.
#[test]
fn a_received_step_past_the_undo_budget_drops_only_the_oldest_states() {
    let mut rig = Rig::new(2, &big_text_fixture(1, 45));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let original = page_text(&rig.peers[0]);
    let n = 60;
    for i in 0..n {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: i % 40, text: format!("mine {i}") }).unwrap();
    }
    rig.settle();
    let _ = rig.peers[0].s.sync_take_notices(i0);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 44, text: "theirs".into() }).unwrap();
    rig.settle();
    assert_eq!(rig.peers[0].s.sync_take_notices(i0), [crate::UNDO_DROPPED]);
    assert!(rig.peers[0].s.sync_take_notices(i0).is_empty(), "told once");
    let mut kept = 0;
    while rig.peers[0].s.undo(i0).is_ok() {
        kept += 1;
    }
    rig.settle();
    assert!(kept > 1 && kept < n, "the nearest states are kept, the oldest dropped: {kept}");
    // My edits before the kept ones stay; the kept ones are taken back; their line stays.
    let mut want = original.clone();
    for i in 0..n - kept {
        want[i % 40] = format!("mine {i}");
    }
    want[44] = "theirs".into();
    for t in all_texts(&rig) {
        assert_eq!(t, want);
    }
}

/// The nearest redo state is kept like the nearest undo one when the undo list takes the whole budget: what I just
/// undid can still be redone, and the redo leaves the other person's line.
#[test]
fn a_received_step_past_the_undo_budget_keeps_the_nearest_redo_state() {
    let mut rig = Rig::new(2, &big_text_fixture(1, 45));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    for i in 0..60 {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: i % 40, text: format!("mine {i}") }).unwrap();
    }
    rig.settle();
    for _ in 0..5 {
        rig.peers[0].s.undo(i0).unwrap();
    }
    rig.settle();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 44, text: "theirs".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.redo(i0).expect("the nearest redo state is kept");
    rig.settle();
    let t = all_texts(&rig);
    assert_eq!(t[0][55 % 40], "mine 55");
    assert_eq!(t[0][44], "theirs");
    assert!(t.iter().all(|x| *x == t[0]), "{t:?}");
}

/// A state older than the page a received step edits has nothing to write and costs none of the budget: my long
/// history from before the page was made is all kept.
#[test]
fn undo_states_without_the_page_take_none_of_the_budget() {
    let mut rig = Rig::new(2, &big_text_fixture(1, 45));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let n = 60;
    for i in 0..n {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: i % 40, text: format!("mine {i}") }).unwrap();
    }
    rig.peers[0].s.apply(i0, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
    rig.settle();
    let _ = rig.peers[0].s.sync_take_notices(i0);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 1, line: 44, text: "theirs".into() }).unwrap();
    rig.settle();
    assert!(rig.peers[0].s.sync_take_notices(i0).is_empty(), "nothing dropped");
    let mut kept = 0;
    while rig.peers[0].s.undo(i0).is_ok() {
        kept += 1;
    }
    assert_eq!(kept, n + 1);
}

/// A word pushed to the next line of a paragraph (as many lines as before), and someone then edits that next line:
/// my undo does not put the word in twice (the state before has no line that is theirs, so it is not gone back to).
#[test]
fn my_undo_of_a_word_pushed_to_the_next_line_does_not_write_it_twice() {
    let body = "BT /F1 12 Tf 20 250 Td (one two three four) Tj 0 -14 Td (five six) Tj ET BT /F1 12 Tf 20 150 Td (other) Tj ET";
    let mut rig = Rig::new(2, &text_fixture_body(body));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: "zero one two three four five six".into(), style: Default::default() }).unwrap();
    rig.settle();
    assert_eq!(page_text(&rig.peers[1])[..2], ["zero one two", "three four five six"]);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 1, text: "three four five six end".into() }).unwrap();
    rig.settle();
    if rig.peers[0].s.undo(i0).is_ok() {
        rig.settle();
    }
    for t in all_texts(&rig) {
        let words: Vec<&str> = t.iter().flat_map(|l| l.split(' ')).collect();
        assert_eq!(words.iter().filter(|w| **w == "three").count(), 1, "{t:?}");
        assert!(t.iter().any(|l| l.ends_with("end")), "their edit stays: {t:?}");
    }
}

#[test]
fn my_undo_of_a_rewrap_leaves_a_line_someone_edited_in_another_paragraph() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.settle();
    let wrapped = page_text(&rig.peers[1]);
    assert_ne!(wrapped.len(), 4, "the rewrap changes the number of lines: {wrapped:?}");
    let at = wrapped.iter().position(|t| t == "beta six").unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: at, text: "BETA".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.undo(i0).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    assert!(line_steps(&ops).iter().all(|(_, t)| t != "beta six"), "the undo hands out peer 1's old line: {ops:?}");
    rig.peers[0].client.local_edit(ops);
    rig.settle();
    let want: Vec<String> = ["alpha one two", "three four five", "BETA", "seven eight"].map(String::from).to_vec();
    assert_eq!(all_texts(&rig), vec![want.clone(), want.clone(), want]);
}

#[test]
fn my_undo_of_a_rewrap_whose_line_someone_edited_does_not_take_their_edit_back() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 3, text: "mine".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.settle();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 0, text: "theirs".into() }).unwrap();
    rig.settle();
    // The state before the rewrap has no place for a line the rewrap made: it cannot be gone back to without
    // taking peer 1's edit back, so it is no longer offered (nor any older one).
    assert!(rig.peers[0].s.undo(i0).is_err(), "an undo past the rewrap would take peer 1's line back");
    rig.settle();
    for t in all_texts(&rig) {
        assert_eq!(t[0], "theirs");
        assert_eq!(t.last().unwrap(), "mine");
    }
}

#[test]
fn a_line_edit_after_a_rewrap_of_its_paragraph_is_not_lost_and_before_it_the_rewrap_wins() {
    let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";
    for line_edit_last in [true, false] {
        let mut rig = Rig::new(2, &text_fixture());
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: long.into(), style: Default::default() }).unwrap();
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 1, text: "LINE".into() }).unwrap();
        if line_edit_last {
            rig.send(0);
            rig.send(1);
        } else {
            rig.send(1);
            rig.send(0);
        }
        rig.settle();
        let (a, b) = (page_text(&rig.peers[0]), page_text(&rig.peers[1]));
        assert_eq!(a, b, "line edit last: {line_edit_last}");
        let joined = a.join(" ");
        if line_edit_last {
            assert!(joined.starts_with("alpha one two LINE"), "{a:?}");
            assert!(!joined.contains("thirteen"), "{a:?}");
        } else {
            assert!(joined.contains("thirteen") && !joined.contains("LINE"), "{a:?}");
        }
        // The other paragraph is untouched.
        assert!(joined.ends_with("beta six seven eight"), "{a:?}");
    }
}

/// A line drawn twice on the same baseline (fake bold) goes with an edit of that line, the same as in a
/// document nobody else edits: the author's edit names the copy it removed, and every side removes exactly
/// that one, whatever else was edited at the same time and in which order it arrived.
#[test]
fn an_edit_that_removes_a_copy_line_gives_every_side_the_same_page_whatever_the_order() {
    let body = "BT /F1 12 Tf 20 250 Td (alpha one two) Tj ET BT /F1 12 Tf 20 250 Td (alpha one two) Tj ET \
                BT /F1 12 Tf 20 236 Td (three four five) Tj ET BT /F1 12 Tf 20 150 Td (beta six) Tj 0 -14 Td (seven eight) Tj ET";
    // Alone: the edited line is all that shows of it.
    let mut alone = Session::new().with_clock(|| 1_700_000_000);
    let aid = alone.open("p.pdf", None, Arc::new(text_fixture_body(body)), None).unwrap();
    assert_eq!(look_at(&alone, aid).len(), 5);
    alone.apply(aid, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    let want_alone = look_at(&alone, aid);
    assert_eq!(want_alone, ["ALPHA", "three four five", "beta six", "seven eight"]);
    for order in 0..6 {
        let mut rig = Rig::new(3, &text_fixture_body(body));
        let (i0, i1, i2) = (rig.peers[0].id, rig.peers[1].id, rig.peers[2].id);
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "BETA".into() }).unwrap();
        // The third edits the copy itself, and a line next to it.
        rig.peers[2].s.apply(i2, Edit::EditTextLine { page: 0, line: 1, text: "COPY".into() }).unwrap();
        let sends: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        for who in sends[order] {
            rig.send(who);
        }
        rig.settle();
        assert!(!rig.broken, "order {order}: a side was told to open the room's copy again");
        let looks: Vec<Vec<String>> = rig.peers.iter().map(page_look).collect();
        assert_eq!(looks[0], looks[1], "order {order}");
        assert_eq!(looks[0], looks[2], "order {order}");
    }
    // The edit is told as that line's new text and the deletion of exactly the copy, not as a run of lines.
    let mut told = Rig::new(1, &text_fixture_body(body));
    let ti = told.peers[0].id;
    told.peers[0].s.apply(ti, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    let ops = told.peers[0].s.take_sync_ops(ti);
    let texts: Vec<&crate::sync_lines::TextOp> = ops.iter().filter_map(|o| if let SyncOp::Text(t) = o { Some(t) } else { None }).collect();
    assert_eq!(texts.len(), 2, "{ops:?}");
    assert!(texts.iter().any(|t| matches!(t, crate::sync_lines::TextOp::Drop { ids, .. } if ids == &[2])), "{ops:?}");
    assert!(texts.iter().any(|t| matches!(t, crate::sync_lines::TextOp::Para { old, lines, .. } if old == &[1] && lines == &["ALPHA"])), "{ops:?}");
    // One edit, no concurrent one: the other side's page is the page of a document nobody else edits.
    let mut rig = Rig::new(2, &text_fixture_body(body));
    let (i0, _) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken);
    assert_eq!(page_text(&rig.peers[0]), want_alone);
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn look_at(s: &Session, id: DocId) -> Vec<String> {
    let d = s.docs.iter().find(|d| d.id == id).unwrap();
    pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect()
}

const LONG_PARA: &str = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen";

/// The first page's content, decoded (its one stream).
fn page0_content(s: &Session, id: DocId) -> String {
    let ed = s.get(id).unwrap().editor.as_ref().unwrap();
    let pg = &pdfcraft_model::pages(&ed.cos)[0];
    let Some(pdfcraft_cos::Object::Ref(r)) = pg.dict.get(b"Contents") else { panic!("one stream") };
    let pdfcraft_cos::Object::Stream(st) = &*ed.cos.get(*r) else { panic!("a stream") };
    String::from_utf8_lossy(&st.decoded().unwrap()).into_owned()
}

/// A paragraph written again and again takes the place of what it was each time: the page's content does not grow,
/// graphics states do not nest deeper, and no emptied text object is left (text read from the page got slower with
/// every write of the same paragraph before).
#[test]
fn a_paragraph_written_again_and_again_takes_its_own_place() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    let shape = |c: &str| {
        let (mut depth, mut deepest, mut shown, mut empty) = (0, 0, false, 0);
        for tok in c.split_whitespace() {
            match tok {
                "q" => {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                "Q" => depth -= 1,
                "BT" => shown = false,
                "Tj" | "TJ" => shown = true,
                "ET" if !shown => empty += 1,
                _ => {}
            }
        }
        (deepest, empty, c.len())
    };
    let mut seen = Vec::new();
    for k in 0..8 {
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: format!("{LONG_PARA} {}", k % 2), style: Default::default() }).unwrap();
        seen.push(shape(&page0_content(&s, id)));
    }
    let lines: Vec<String> = pdfcraft_edit::text_lines(&s.get(id).unwrap().editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect();
    assert_eq!(lines.join(" "), format!("{LONG_PARA} 1"), "the page reads as the last write");
    assert!(seen.iter().all(|(deepest, _, _)| *deepest <= 1), "graphics states nest deeper with each write: {seen:?}");
    assert_eq!(seen[1].1, seen[7].1, "emptied text objects are left: {seen:?}");
    assert_eq!(seen[1].2, seen[7].2, "the content grows with each write: {seen:?}");
}

/// The meta that goes with the room's saved copy names the lines, so a copy opened with it names them as the
/// room does; the file itself has nothing of it, and without the meta the copy counts from 1.
#[test]
fn a_copy_opened_with_the_rooms_meta_names_its_lines_as_the_room_does() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.send(0);
    rig.settle();
    let copy = rig.peers[1].s.save_bytes(i1).unwrap();
    assert!(!contains(&copy, b"PpmLines"), "the file carries no line ids");
    let meta = rig.peers[1].s.sync_meta(i1).expect("the page's lines are not named by place any more");
    assert!(rig.peers[0].s.sync_meta(i0).is_some());
    // A late joiner opens the copy with the meta and follows the lines by the same ids.
    let mut late = Session::new().with_clock(|| 1_700_000_000);
    let lid = late.open("p.pdf", None, copy.clone(), None).unwrap();
    late.sync_keys_start_meta(lid, FIRST_LEASED_ID + 9000, Some(&meta)).unwrap();
    assert!(late.sync_take_gap(lid).is_none(), "a meta that fits is not reported");
    assert_eq!(look_at(&late, lid), page_text(&rig.peers[0]));
    // Another one without it names them by place: a step aimed at the room's id finds nothing.
    let mut blind = Session::new().with_clock(|| 1_700_000_000);
    let bid = blind.open("p.pdf", None, copy.clone(), None).unwrap();
    blind.sync_keys_start_at(bid, FIRST_LEASED_ID + 9500).unwrap();
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 2, text: "EDITED".into() }).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    assert!(!ops.is_empty());
    assert!(blind.sync_apply(bid, &ops).is_err());
    late.sync_apply(lid, &ops).unwrap();
    assert_eq!(look_at(&late, lid), page_text(&rig.peers[0]));
    // What the joiner saves has none of it either.
    assert!(!contains(&late.save_bytes(lid).unwrap(), b"PpmLines"));
    // A meta made for other text is left out: the page counts from 1.
    let mut other = Session::new().with_clock(|| 1_700_000_000);
    let oid = other.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    other.sync_keys_start_meta(oid, FIRST_LEASED_ID + 9700, Some(&meta)).unwrap();
    assert!(other.sync_meta(oid).is_none());
    // ... and that is not left quiet: ids that differ from the room's would split this side from the others.
    let why = other.sync_take_gap(oid).expect("a meta for other text is reported");
    assert!(why.starts_with("meta-mismatch"), "{why}");
    assert!(other.sync_take_gap(oid).is_none(), "once");
    other.sync_keys_start_meta(oid, FIRST_LEASED_ID + 9700, Some("not json")).unwrap();
    assert!(other.sync_take_gap(oid).is_some_and(|w| w.starts_with("meta-mismatch")));
    // A matching meta, and no meta at all (the first document), are not.
    other.sync_keys_start_meta(oid, FIRST_LEASED_ID + 9700, None).unwrap();
    assert!(other.sync_take_gap(oid).is_none());
}

/// A page deleted while the room edits leaves nothing of it in the meta: the meta tells the pages the saved copy
/// has, so whoever opens that copy with it follows the lines as the room does (12-03: the deleted page's lines
/// stayed in the meta, and every copy opened with it asked for a resync).
#[test]
fn a_deleted_page_leaves_nothing_in_the_meta_and_the_copy_opens_with_it() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    for _ in 0..3 {
        rig.peers[0].s.apply(i0, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
        rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 1, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
        // The copy's lines are renamed (told) before it goes.
        rig.send(0);
        rig.peers[0].s.apply(i0, Edit::DeletePages { pages: vec![1] }).unwrap();
        rig.send(0);
        rig.settle();
    }
    // The page that stays has its own lines renamed, so the meta is not empty.
    rig.peers[1].s.apply(i1, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.send(1);
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let want = page_text(&rig.peers[0]);
    // The side that deleted, the side that was told, and the host's confirmed copies (one change at a time, batched).
    let (p0, rest) = rig.peers.split_first_mut().unwrap();
    let sides: Vec<(&mut Session, DocId)> = vec![(&mut p0.s, i0), (&mut rest[0].s, i1), (&mut rig.one.0, rig.one.1), (&mut rig.many.0, rig.many.1)];
    for (k, (s, id)) in sides.into_iter().enumerate() {
        assert_eq!(s.sync_page_ids(id).len(), 1, "side {k}");
        let meta = s.sync_meta(id).expect("the page's lines are renamed");
        let v: serde_json::Value = serde_json::from_str(&meta).unwrap();
        let named: Vec<&String> = v["lines"].as_object().unwrap().keys().collect();
        assert_eq!(named, vec!["1"], "side {k}: only the page the copy has ({meta})");
        let copy = s.save_bytes(id).unwrap();
        let mut late = Session::new().with_clock(|| 1_700_000_000);
        let lid = late.open("p.pdf", None, copy, None).unwrap();
        late.sync_keys_start_meta(lid, FIRST_LEASED_ID + 9000, Some(&meta)).unwrap();
        assert_eq!(late.sync_take_gap(lid), None, "side {k}");
        assert_eq!(late.sync_meta(lid).as_deref(), Some(meta.as_str()), "side {k}");
        assert_eq!(look_at(&late, lid), want, "side {k}");
    }
}

/// One side deletes a page while another edits a line on it, in either order at the server: the edit finds no page
/// and is passed over, nothing asks for a resync, and the meta of every side tells only the page that stays.
#[test]
fn a_line_edit_on_a_page_deleted_at_the_same_time_is_passed_over() {
    for deleter_first in [true, false] {
        let mut rig = Rig::new(2, &text_fixture());
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[0].s.apply(i0, Edit::DuplicatePages { pages: vec![0], at: None }).unwrap();
        rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 1, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
        rig.send(0);
        rig.settle();
        rig.peers[0].s.apply(i0, Edit::DeletePages { pages: vec![1] }).unwrap();
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 1, line: 2, text: "EDITED".into() }).unwrap();
        let order = if deleter_first { [0, 1] } else { [1, 0] };
        for who in order {
            rig.send(who);
        }
        rig.settle();
        assert!(!rig.broken, "deleter first {deleter_first}: {}", rig.why);
        for (s, id) in [(&mut rig.peers[0].s, i0), (&mut rig.many.0, rig.many.1)] {
            assert_eq!(s.sync_page_ids(id).len(), 1);
            let meta = s.sync_meta(id).unwrap_or_else(|| "{}".into());
            let v: serde_json::Value = serde_json::from_str(&meta).unwrap();
            let named: Vec<&String> = v["lines"].as_object().map(|l| l.keys().collect()).unwrap_or_default();
            assert!(named.iter().all(|k| *k == "1"), "deleter first {deleter_first}: {meta}");
        }
    }
}

/// A meta saved before the fix above still names the deleted pages: a page the copy does not have is passed over
/// (a deleted page's id is never given again, so nothing can follow it), and the pages the copy has are read
/// as the room names them.
#[test]
fn an_old_meta_that_still_names_a_deleted_page_opens_without_a_resync() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.send(0);
    rig.settle();
    let meta = rig.peers[1].s.sync_meta(i1).unwrap();
    let copy = rig.peers[1].s.save_bytes(i1).unwrap();
    // What the old meta held: the deleted duplicate's lines under its leased id.
    let mut v: serde_json::Value = serde_json::from_str(&meta).unwrap();
    let dead = (FIRST_LEASED_ID + 4).to_string();
    v["lines"][&dead] = serde_json::json!({ "sum": "0".repeat(32), "ids": [(FIRST_LEASED_ID + 5).to_string()] });
    let old = v.to_string();
    let mut late = Session::new().with_clock(|| 1_700_000_000);
    let lid = late.open("p.pdf", None, copy, None).unwrap();
    late.sync_keys_start_meta(lid, FIRST_LEASED_ID + 9000, Some(&old)).unwrap();
    assert_eq!(late.sync_take_gap(lid), None);
    assert_eq!(late.sync_meta(lid).as_deref(), Some(meta.as_str()), "what it saves next names only the page it has");
    // The lines follow the room's ids.
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 2, text: "EDITED".into() }).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    late.sync_apply(lid, &ops).unwrap();
    assert_eq!(look_at(&late, lid), page_text(&rig.peers[0]));
}

/// A copy saved while the side holds edits not yet handed out still comes with the meta that fits its bytes:
/// whoever opens the two together names the lines as this side does, and no mismatch is reported.
#[test]
fn a_saved_copy_and_its_meta_agree_while_edits_are_still_unsent() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    // Nothing was taken: the paragraph write is still pending when the copy is made.
    let bytes = s.save_bytes(id).unwrap();
    let meta = s.sync_meta(id).expect("the paragraph's lines have new ids");
    let mut u = Session::new().with_clock(|| 1_700_000_000);
    let uid = u.open("room.pdf", None, bytes, None).unwrap();
    u.sync_keys_start_meta(uid, FIRST_LEASED_ID + 9000, Some(&meta)).unwrap();
    assert!(u.sync_take_gap(uid).is_none(), "the meta fits the bytes");
    assert_eq!(look_at(&u, uid), look_at(&s, id));
    // The pending steps still go out afterwards, and the other side follows them by the same ids.
    let ops = s.take_sync_ops(id);
    assert!(ops.iter().any(|o| matches!(o, SyncOp::Text(_))));
    s.apply(id, Edit::EditTextLine { page: 0, line: 2, text: "EDITED".into() }).unwrap();
    let more = s.take_sync_ops(id);
    u.sync_apply(uid, &more).unwrap();
    assert_eq!(look_at(&u, uid), look_at(&s, id));
}

/// A signed file's lines are named by the meta, not by anything in the file: the file stays valid and a late
/// joiner still follows a remote line edit.
#[test]
fn a_signed_file_and_its_meta_let_a_late_joiner_follow_a_line_edit() {
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let digital_id = sign::pkcs12::open(&p12, "test").unwrap();
    let mut s = Session::new().with_clock(|| 1_800_000_000);
    let id = s.open("fixture.pdf", None, Arc::new(text_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    let ops = s.take_sync_ops(id);
    assert!(ops.iter().any(|o| matches!(o, SyncOp::Text(_))));
    let signed = s.sign(id, &digital_id, SignOptions { page: 0, rect: Some([20.0, 20.0, 180.0, 60.0]), ..SignOptions::default() }).unwrap();
    s.mark_signed(id, signed.clone(), None).unwrap();
    s.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    assert!(s.sync_take_rewrite(id).is_some());
    // The host saves the file as it is and the meta, and every side (this one too) tracks the copy again.
    let meta = s.sync_meta(id).expect("the lines have new ids");
    s.sync_keys_start_meta(id, FIRST_LEASED_ID + 500, Some(&meta)).unwrap();
    let mut u = Session::new().with_clock(|| 1_800_000_000);
    u.set_trusted_certificates(vec![digital_id.certificate.clone()]);
    let uid = u.open("room.pdf", None, signed.clone(), None).unwrap();
    assert_eq!(u.get(uid).unwrap().signatures[0].status, SignatureStatus::Valid);
    u.sync_keys_start_meta(uid, FIRST_LEASED_ID + 9000, Some(&meta)).unwrap();
    assert_eq!(u.get(uid).unwrap().signatures[0].status, SignatureStatus::Valid, "tracking changes nothing in the file");
    assert_eq!(look_at(&u, uid), look_at(&s, id));
    // A line edit on a line the room named after the paragraph write reaches the late joiner by its id.
    s.apply(id, Edit::EditTextLine { page: 0, line: 2, text: "EDITED".into() }).unwrap();
    let ops = s.take_sync_ops(id);
    assert!(!ops.is_empty());
    u.sync_apply(uid, &ops).unwrap();
    assert_eq!(look_at(&u, uid), look_at(&s, id));
}

/// An edit that rewrites the whole document is not told as steps: it is reported once, nothing more is handed
/// out, and the copy the host saves (and the others open) holds the edits made before it.
#[test]
fn a_document_rewriting_edit_is_reported_once_and_the_rooms_copy_holds_the_result() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "BEFORE".into() }).unwrap();
    let before = rig.peers[0].s.take_sync_ops(i0);
    assert!(!before.is_empty());
    rig.peers[0].s.apply(i0, Edit::Sanitize).unwrap();
    assert!(rig.peers[0].s.take_sync_ops(i0).is_empty(), "a rewrite is not told as steps");
    assert!(rig.peers[0].s.sync_take_rewrite(i0).is_some());
    assert!(rig.peers[0].s.sync_take_rewrite(i0).is_none(), "reported once");
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 1, text: "AFTER".into() }).unwrap();
    assert!(rig.peers[0].s.take_sync_ops(i0).is_empty(), "nothing is handed out until the copy is tracked again");
    // The others open the saved copy and carry on from it.
    let copy = rig.peers[0].s.save_bytes(i0).unwrap();
    let meta = rig.peers[0].s.sync_meta(i0);
    rig.peers[1].s.reload(i1, copy).unwrap();
    rig.peers[1].s.sync_keys_start_meta(i1, FIRST_LEASED_ID + 1000, meta.as_deref()).unwrap();
    assert_eq!(page_text(&rig.peers[1])[..2], ["BEFORE".to_string(), "AFTER".to_string()]);
    assert!(rig.peers[1].s.sync_take_rewrite(i1).is_none());
    // Undoing the rewrite is a rewrite too.
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    s.apply(id, Edit::Sanitize).unwrap();
    assert!(s.sync_take_rewrite(id).is_some());
    s.sync_keys_start(id).unwrap();
    assert!(s.sync_take_rewrite(id).is_none());
    s.undo(id).unwrap();
    let _ = s.take_sync_ops(id);
    assert!(s.sync_take_rewrite(id).is_some(), "the undo of a rewrite is a rewrite");
}

/// Someone rewrites the whole document while another side holds an edit the room has not confirmed: that side
/// opens the new saved copy, and putting its dropped edit back keeps it (the edit is handed out again).
#[test]
fn an_edit_not_yet_confirmed_survives_the_reset_that_a_document_rewrite_causes() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ai = a.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    let bi = b.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    a.sync_keys_start_at(ai, FIRST_LEASED_ID).unwrap();
    b.sync_keys_start_at(bi, FIRST_LEASED_ID + 1000).unwrap();
    let last = look_at(&b, bi).len() - 1;
    // B's edit is out but not confirmed when A's rewrite is.
    b.apply(bi, Edit::EditTextLine { page: 0, line: last, text: "BMINE".into() }).unwrap();
    let pending = b.take_sync_ops(bi);
    assert!(!pending.is_empty());
    a.apply(ai, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    let _ = a.take_sync_ops(ai);
    a.apply(ai, Edit::Sanitize).unwrap();
    assert!(a.sync_take_rewrite(ai).is_some());
    let copy = a.save_bytes(ai).unwrap();
    let meta = a.sync_meta(ai);
    // Every side opens the copy; B puts its dropped edit back.
    a.sync_keys_start_meta(ai, FIRST_LEASED_ID + 100, meta.as_deref()).unwrap();
    b.reload(bi, copy).unwrap();
    b.sync_keys_start_meta(bi, FIRST_LEASED_ID + 1100, meta.as_deref()).unwrap();
    assert!(b.sync_take_gap(bi).is_none());
    assert_eq!(b.sync_reapply(bi, &pending).unwrap(), pending.len());
    assert_eq!(look_at(&b, bi).last().map(String::as_str), Some("BMINE"));
    assert_eq!(look_at(&b, bi).len() - 1, last + look_at(&a, ai).len() - 1 - last, "the rewrite's text is kept");
    // It goes out again, and A follows it to the same page.
    let again = b.take_sync_ops(bi);
    assert!(!again.is_empty());
    a.sync_apply(ai, &again).unwrap();
    assert_eq!(look_at(&a, ai), look_at(&b, bi));
}

/// A rewrite that adds lines to a page (a header) keeps the ids of the lines that were there: the copy's meta names
/// them, so an edit someone made before the rewrite (confirmed after it, or not confirmed yet) lands on the line it
/// was made on, not on the header that now stands in its place.
#[test]
fn a_rewrite_that_adds_lines_keeps_the_ids_of_the_lines_that_were_there() {
    let open = |k: u64| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let i = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
        s.sync_keys_start_at(i, FIRST_LEASED_ID + k * 1000).unwrap();
        (s, i)
    };
    let ((mut a, ai), (mut b, bi), (mut c, ci)) = (open(0), open(1), open(2));
    let before = look_at(&a, ai);
    // B's edit is out but not confirmed; C's is confirmed after the rewrite's copy (A had not seen it).
    b.apply(bi, Edit::EditTextLine { page: 0, line: 3, text: "BMINE".into() }).unwrap();
    let pending = b.take_sync_ops(bi);
    c.apply(ci, Edit::EditTextLine { page: 0, line: 0, text: "CFIRST".into() }).unwrap();
    let later = c.take_sync_ops(ci);
    let header = pdfcraft_edit::HeaderFooter { text: ["".into(), "HEAD".into(), "".into(), "".into(), "FOOT".into(), "".into()], ..Default::default() };
    a.apply(ai, Edit::AddHeaderFooter { pages: vec![0], settings: header, replace: false }).unwrap();
    // A mark behind the page comes first in its content: every line after it moves down one place.
    let mark = pdfcraft_edit::Watermark { text: "WMARK".into(), font_size: 20.0, rotation: 0.0, behind: true, ..Default::default() };
    a.apply(ai, Edit::AddWatermark { pages: vec![0], settings: mark, replace: false, file: None }).unwrap();
    assert!(a.sync_take_rewrite(ai).is_some());
    let copy = a.save_bytes(ai).unwrap();
    let meta = a.sync_meta(ai);
    a.sync_keys_start_meta(ai, FIRST_LEASED_ID + 100, meta.as_deref()).unwrap();
    assert!(look_at(&a, ai).len() > before.len(), "the header and footer are lines: {:?}", look_at(&a, ai));
    for (s, i, k) in [(&mut b, bi, 1100), (&mut c, ci, 2100)] {
        s.reload(i, copy.clone()).unwrap();
        s.sync_keys_start_meta(i, FIRST_LEASED_ID + k, meta.as_deref()).unwrap();
        assert!(s.sync_take_gap(i).is_none(), "the copy's meta fits it");
    }
    assert!(a.sync_take_gap(ai).is_none());
    // C's confirmed edit reaches everyone (C too: its unconfirmed copy of it was dropped by the reset).
    for (s, i) in [(&mut a, ai), (&mut b, bi), (&mut c, ci)] {
        s.sync_apply(i, &later).unwrap();
    }
    assert_eq!(b.sync_reapply(bi, &pending).unwrap(), pending.len());
    let again = b.take_sync_ops(bi);
    a.sync_apply(ai, &again).unwrap();
    c.sync_apply(ci, &again).unwrap();
    let now = look_at(&a, ai);
    assert_eq!(now, look_at(&b, bi));
    assert_eq!(now, look_at(&c, ci));
    for t in ["WMARK", "HEAD", "FOOT", "CFIRST", "BMINE", "three four five", "beta six"] {
        assert!(now.iter().any(|l| l == t), "{t} missing from {now:?}");
    }
    for t in ["alpha one two", "seven eight"] {
        assert!(!now.iter().any(|l| l == t), "{t} should be written over: {now:?}");
    }
}

/// A paragraph written in another style (family, weight, size, colour, alignment, spacing) looks the same on every
/// side, while someone edits the other paragraph; nobody opens the room again. (An underline is drawn as a path
/// beside the text, which the steps do not carry yet.)
#[test]
fn a_restyled_paragraph_looks_the_same_everywhere() {
    use crate::{BlockStyle, FontFamily, TextAlign};
    let styles = [
        BlockStyle { family: Some((FontFamily::Times, true, false)), size: Some(16.0), ..Default::default() },
        BlockStyle { color: Some([0.8, 0.1, 0.1]), align: Some(TextAlign::Center), ..Default::default() },
        BlockStyle { line_spacing: Some(1.8), char_spacing: Some(1.5), scale: Some(90.0), ..Default::default() },
    ];
    for (k, style) in styles.into_iter().enumerate() {
        let mut rig = Rig::new(3, &text_fixture());
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style }).unwrap();
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "other side".into() }).unwrap();
        rig.settle();
        assert!(!rig.broken, "style {k}: {}", rig.why);
        let first = page_look(&rig.peers[0]);
        assert!(first.iter().any(|l| l.starts_with("other side")), "style {k}: {first:?}");
        for p in 1..3 {
            assert_eq!(first, page_look(&rig.peers[p]), "style {k}: editor {p} differs");
        }
    }
}

/// A paragraph that grows into the next one (the page then reads them as one) is still told as a write of
/// lines, and an edit in the other paragraph at the same time is kept; nobody has to open the room again.
#[test]
fn a_paragraph_that_runs_into_the_next_does_not_need_a_reset_and_keeps_edits_beside_it() {
    let long = (0..14).map(|i| format!("w{}x{i}", i % 9)).collect::<Vec<_>>().join(" ");
    let before = crate::sync_lines::SPLICES.with(|c| c.get());
    for first_is_grower in [true, false] {
        let mut rig = Rig::new(2, &text_fixture());
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: long.clone(), style: Default::default() }).unwrap();
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "LINE".into() }).unwrap();
        if first_is_grower {
            rig.send(0);
            rig.send(1);
        } else {
            rig.send(1);
            rig.send(0);
        }
        rig.settle();
        assert!(!rig.broken, "a reset was needed (grower first: {first_is_grower})");
        let (a, b) = (page_text(&rig.peers[0]), page_text(&rig.peers[1]));
        assert_eq!(a, b, "grower first: {first_is_grower}");
        assert!(a.join(" ").contains("w4x13") && a.contains(&"LINE".to_string()), "{a:?}");
    }
    assert!(crate::sync_lines::SPLICES.with(|c| c.get()) > before, "the grown paragraph never went as a run of lines");
}

/// Text edits of lines and paragraphs, undos and redos from three editors: all end with the same text.
#[test]
fn sync_text_converges_under_random_concurrent_edits() {
    text_fuzz(false);
}

/// The same, comparing also what each line looks like (font, size, colour, box): a write of lines carries
/// where the author's rows are, so every copy puts them on the same places.
#[test]
fn sync_text_looks_converge_under_random_concurrent_edits() {
    text_fuzz(true);
}

/// A page of the kinds of text a real file has: lines drawn twice (fake bold), turned text, one line in two
/// fonts, a font that is not in the file, a Type3 font and Korean text in a font the file does not hold.
/// `mask` picks the groups of lines on the page (bit k = group k, see the list).
fn rich_fixture(mask: usize) -> Vec<u8> {
    let parts = [
        "BT /F1 12 Tf 20 950 Td (alpha one two) Tj ET BT /F1 12 Tf 20 950 Td (alpha one two) Tj ET BT /F1 12 Tf 20 900 Td (three four five) Tj ET",
        "BT /F1 12 Tf 20 830 Td (plain ) Tj /F2 12 Tf (bold part) Tj ET",
        "BT /F1 12 Tf 0 1 -1 0 380 640 Tm (turned up) Tj 0 -14 Td (turned two) Tj ET",
        "BT /F5 11 Tf 20 600 Td (not embedded) Tj 0 -13 Td (second not) Tj ET",
        "BT /F3 12 Tf 20 480 Td (abc) Tj 0 -14 Td (cab) Tj ET",
        "BT /F4 12 Tf 20 360 Td <0001000200030001> Tj 0 -14 Td <0002000100030002> Tj ET",
        "BT /F1 12 Tf 20 240 Td (beta six) Tj 0 -14 Td (seven eight) Tj ET",
    ];
    let body = parts.iter().enumerate().filter(|(i, _)| mask >> i & 1 == 1).map(|(_, p)| *p).collect::<Vec<_>>().join(" ");
    let body = body.as_str();
    let extra = [
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>",
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.1 0 0 0.1 0 0] /CharProcs << /a 9 0 R /b 9 0 R /c 9 0 R >> /Encoding << /Type /Encoding /Differences [97 /a /b /c] >> /FirstChar 97 /LastChar 99 /Widths [10 10 10] >>",
        "<< /Type /Font /Subtype /Type0 /BaseFont /MalgunGothic /Encoding /Identity-H /DescendantFonts [10 0 R] /ToUnicode 11 0 R >>",
        "<< /Length 31 >>\nstream\n10 0 0 0 10 10 d1 0 0 10 10 re f\nendstream",
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /MalgunGothic /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>",
        "<< /Length 160 >>\nstream\n/CIDInit /ProcSet findresource begin 12 dict begin begincmap 3 beginbfchar <0001> <D55C> <0002> <AE00> <0003> <0020> endbfchar endcmap end end\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Garamond >>",
    ];
    // Objects: 6 Times-Bold, 7 Type3, 8 CJK, 9 glyph, 10 descendant, 11 ToUnicode, 12 Garamond.
    text_fixture_with("/F1 3 0 R /F2 6 0 R /F3 7 0 R /F4 8 0 R /F5 12 0 R", body, &extra)
}

fn text_fuzz(look: bool) {
    text_fuzz_on(look, &text_fixture, 600);
}

/// Text that is not in the file's fonts and a page of plain lines.
#[test]
fn sync_text_looks_converge_with_a_font_the_file_does_not_hold() {
    text_fuzz_on(true, &|| rich_fixture(8 | 64), 400);
}

// What follows are the kinds of text whose looks the steps carry as the author's page has them (the runs of each
// row: font, size, colour, spacing, place). Each is a page of that kind and plain lines.

/// A line drawn twice on one baseline (fake bold) goes with the edit of the line, and the removal is told.
#[test]
fn sync_text_looks_converge_with_copies_of_lines() {
    text_fuzz_on(true, &|| rich_fixture(1 | 64), 400);
}

/// Copies and a font the file does not hold on one page: lines told back through a write of rows keep the font they had.
#[test]
fn sync_text_looks_converge_with_copies_and_a_font_the_file_does_not_hold() {
    text_fuzz_on(true, &|| rich_fixture(1 | 8 | 64), 400);
}

/// One line made of two fonts: each row carries its own font, and what is written over the line before it keeps its place.
#[test]
fn sync_text_looks_converge_with_a_line_in_two_fonts() {
    text_fuzz_on(true, &|| rich_fixture(2 | 64), 400);
}

#[test]
fn sync_text_looks_converge_with_turned_text() {
    text_fuzz_on(true, &|| rich_fixture(4 | 64), 400);
}

#[test]
fn sync_text_looks_converge_with_type3_text() {
    text_fuzz_on(true, &|| rich_fixture(16 | 64), 400);
}

#[test]
fn sync_text_looks_converge_with_korean_text_in_a_font_the_file_does_not_hold() {
    text_fuzz_on(true, &|| rich_fixture(32 | 64), 400);
}

fn text_fuzz_on(look: bool, fixture: &dyn Fn() -> Vec<u8>, rounds: usize) {
    text_fuzz_words(look, fixture, rounds, false)
}

/// [`text_fuzz_on`]; `korean`: half of the texts the editors write are Hangul (needs a build with the fallback font).
fn text_fuzz_words(look: bool, fixture: &dyn Fn() -> Vec<u8>, rounds: usize, korean: bool) {
    let mut rnd = rnd_with(0x3c6e_f372_fe94_f82b);
    let mut broken = 0;
    for round in 0..rounds {
        let mut rig = Rig::new(3, &fixture());
        let mut trace: Vec<String> = Vec::new();
        for _step in 0..40 {
            let who = rnd(3) as usize;
            let id = rig.peers[who].id;
            let n = (page_text(&rig.peers[who]).len() as u64).max(1);
            let s = &mut rig.peers[who].s;
            match rnd(9) {
                0 | 1 => {
                    let (line, text) = (rnd(n) as usize, if korean && rnd(2) == 0 { format!("한글{}", rnd(50)) } else { format!("l{}", rnd(50)) });
                    trace.push(format!("{who} line {line} {text}"));
                    let _ = s.apply(id, Edit::EditTextLine { page: 0, line, text });
                }
                2 => {
                    let words = 1 + rnd(16);
                    let text = (0..words).map(|k| if korean && rnd(2) == 0 { format!("한글{}", rnd(9)) } else { format!("w{}x{}", rnd(9), k) }).collect::<Vec<_>>().join(" ");
                    let blocks = pdfcraft_edit::text_blocks(&s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos, 0).map(|b| b.len()).unwrap_or(1).max(1);
                    let block = rnd(blocks as u64) as usize;
                    trace.push(format!("{who} block {block} {text}"));
                    let _ = s.apply(id, Edit::EditTextBlock { page: 0, block, text, style: Default::default() });
                }
                3 => {
                    trace.push(format!("{who} undo"));
                    let _ = s.undo(id);
                }
                4 => {
                    trace.push(format!("{who} redo"));
                    let _ = s.redo(id);
                }
                5 | 6 => {
                    trace.push(format!("{who} send"));
                    rig.send(who)
                }
                _ => {
                    trace.push(format!("{who} deliver"));
                    rig.deliver(who)
                }
            }
        }
        rig.settle();
        if rig.broken {
            broken += 1;
            if std::env::var("WHY").is_ok() {
                eprintln!("round {round} reset: {}", rig.why.chars().take(700).collect::<String>());
                if std::env::var("WHY").as_deref() == Ok("2") {
                    eprintln!("{trace:#?}");
                }
            }
            continue;
        }
        let view = |p: &Peer| if look { page_look(p) } else { page_text(p) };
        let first = view(&rig.peers[0]);
        for k in 1..3 {
            assert_eq!(first, view(&rig.peers[k]), "round {round}: editor {k} differs after {trace:#?}");
        }
    }
    eprintln!("text fuzz: {broken} of {rounds} rounds needed a reset, {} runs of lines", crate::sync_lines::SPLICES.with(|c| c.get()));
    assert_eq!(broken, 0, "rounds that needed a reset");
}

/// The author's choice of a font travels with the lines: a font the editor made for text (a stand-in for a font the file
/// does not hold) goes as a blob, and a side that has none of it draws the same lines.
#[test]
fn a_font_the_editor_made_for_a_line_reaches_the_others_as_a_blob_and_the_lines_look_the_same() {
    let mut rig = Rig::new(2, &rich_fixture(8 | 64));
    let id = rig.peers[0].id;
    let line = page_look(&rig.peers[0]).iter().position(|l| l.contains("Garamond")).expect("a line in a font the file does not hold");
    rig.peers[0].s.apply(id, Edit::EditTextLine { page: 0, line, text: "Ünïcödé wörds".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    assert!(page_text(&rig.peers[1]).contains(&"Ünïcödé wörds".to_string()), "{:?}", page_text(&rig.peers[1]));
    assert!(!rig.blobs.is_empty(), "the font the editor made did not travel");
}

#[test]
fn a_font_the_editor_made_goes_out_once_however_often_its_line_is_edited() {
    let mut rig = Rig::new(2, &rich_fixture(8 | 64));
    let id = rig.peers[0].id;
    let line = page_look(&rig.peers[0]).iter().position(|l| l.contains("Garamond")).expect("a line in a font the file does not hold");
    let before = crate::sync_fonts::EXPORTS.with(|c| c.get());
    for k in 0..4 {
        rig.peers[0].s.apply(id, Edit::EditTextLine { page: 0, line, text: format!("Ünïcödé wörds {k}") }).unwrap();
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
    }
    assert_eq!(crate::sync_fonts::EXPORTS.with(|c| c.get()) - before, 1, "the same font was exported again");
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    assert!(page_text(&rig.peers[1]).contains(&"Ünïcödé wörds 3".to_string()), "{:?}", page_text(&rig.peers[1]));
}

/// What a page draws besides its text cannot go as steps: the change is reported as a gap rather than left unsent,
/// and the text edits that rewrite the page's content (the lines' own operators, the state they set) are not.
#[test]
fn a_change_of_what_a_page_draws_besides_its_text_is_a_gap_and_a_text_edit_is_not() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    s.sync_keys_start_at(id, FIRST_LEASED_ID).unwrap();
    s.apply(id, Edit::EditTextLine { page: 0, line: 1, text: "EDITED".into() }).unwrap();
    let _ = s.take_sync_ops(id);
    assert!(s.sync_take_gap(id).is_none(), "a text edit is told as steps");
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    let _ = s.take_sync_ops(id);
    assert!(s.sync_take_gap(id).is_none(), "a paragraph write is told as steps");
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 20, 10);
        enc.set_color(png::ColorType::Rgb);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[0u8; 600]).unwrap();
    }
    s.apply(id, Edit::AddImage { page: 0, rect: None, name: "dot.png".into(), bytes: Arc::new(png.clone()) }).unwrap();
    let ops = s.take_sync_ops(id);
    assert!(s.sync_take_gap(id).is_none(), "an added picture is an item of its own: {ops:?}");
    assert!(ops.iter().any(|o| matches!(o, SyncOp::Reg(r) if r.key.starts_with("item:"))), "{ops:?}");
    // A picture the page itself draws, moved: a register of its own, not a gap.
    let pic = s.create_from_images(&[("p.png".into(), png)]).unwrap();
    let id = s.open("q.pdf", None, pic, None).unwrap();
    s.sync_keys_start_at(id, FIRST_LEASED_ID).unwrap();
    let r = s.get(id).unwrap().page_images(0)[0].rect;
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Move([r[0] - 5.0, r[1] - 5.0, r[2] - 5.0, r[3] - 5.0]) }).unwrap();
    let ops = s.take_sync_ops(id);
    assert!(s.sync_take_gap(id).is_none(), "a moved picture of the page is told as a step: {ops:?}");
    assert!(ops.iter().any(|o| matches!(o, SyncOp::Reg(r) if r.key.starts_with("obj:"))), "{ops:?}");
    // Deleted, it is told; brought back by undo, the others have no place for it: the undo rewrites the document.
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Delete }).unwrap();
    let ops = s.take_sync_ops(id);
    assert!(s.sync_take_gap(id).is_none(), "{ops:?}");
    assert!(s.sync_take_rewrite(id).is_none(), "the delete itself is a step");
    assert!(ops.iter().any(|o| matches!(o, SyncOp::Reg(r) if r.key.ends_with(":gone"))), "{ops:?}");
    // Not while something is unconfirmed.
    s.sync_hold(id, SyncHold::Rewrites("unconfirmed".into()));
    assert!(matches!(s.undo(id), Err(EditError::Invalid(w)) if w == "unconfirmed"));
    assert_eq!(s.get(id).unwrap().page_images(0).len(), 0, "the undo did not happen");
    s.sync_hold(id, SyncHold::Nothing);
    s.undo(id).unwrap();
    assert!(s.take_sync_ops(id).is_empty());
    assert!(s.sync_take_gap(id).is_none());
    let why = s.sync_take_rewrite(id).expect("a picture that came back goes as a rewrite");
    assert!(why.ends_with(HISTORY_REWRITE), "{why}");
}

/// The decorations of page 1 (an underline), as their values in order.
fn page_decos(p: &Peer) -> Vec<String> {
    let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
    let mut v: Vec<String> = pdfcraft_edit::decos(&d.editor.as_ref().unwrap().cos, 0).iter().map(|d| d.value()).collect();
    v.sort();
    v
}

/// A page with text and three pictures of its own (two draw the same image object).
fn picture_fixture() -> Vec<u8> {
    text_fixture_res(
        "/F1 3 0 R",
        "/XObject << /Im1 6 0 R /Im2 7 0 R >>",
        "BT /F1 12 Tf 20 250 Td (alpha one two) Tj 0 -14 Td (three four five) Tj ET BT /F1 12 Tf 20 150 Td (beta six) Tj 0 -14 Td (seven eight) Tj ET \
         q 40 0 0 30 20 20 cm /Im1 Do Q q 40 0 0 30 100 20 cm /Im2 Do Q q 30 0 0 30 200 60 cm /Im1 Do Q",
        &[
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 12 >>\nstream\nAAAAAAzzzzzz\nendstream",
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 12 >>\nstream\nzzzzzzAAAAAA\nendstream",
        ],
    )
}

/// What page 1's own pictures look like: where each is drawn (its matrix, then the part that shows) and what it
/// draws, in order.
fn page_pictures(p: &Peer) -> Vec<(Vec<f64>, String)> {
    let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
    Peer::pictures_of(&d.editor.as_ref().unwrap().cos)
}

impl Peer {
    /// Page 1's own pictures in `cos` (see [`page_pictures`]).
    fn pictures_of(cos: &pdfcraft_cos::Document) -> Vec<(Vec<f64>, String)> {
    pdfcraft_edit::own_images(cos, 0)
        .unwrap()
        .into_iter()
        .map(|(_, i)| {
            let what = i.object.map(|o| crate::sync_fonts::font_hash(cos, &pdfcraft_cos::Object::Ref(o))).unwrap_or_default();
            let mut at = i.matrix.to_vec();
            at.extend(i.clip_rect.unwrap_or_default());
            (at.into_iter().map(|v| (v * 1e6).round() / 1e6).collect(), what[..12.min(what.len())].to_string())
        })
        .collect()
    }
}

/// Two pages' pictures are the same: the same ones, placed within a thousandth of a point.
fn same_pictures(a: &[(Vec<f64>, String)], b: &[(Vec<f64>, String)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.1 == y.1 && x.0.iter().zip(&y.0).all(|(u, v)| (u - v).abs() < 1e-3))
}

/// The page's own pictures, moved, cropped, turned and replaced by two editors at once, end the same everywhere, with
/// undo too; a picture deleted on one side goes everywhere, and the others keep their names.
#[test]
fn page_pictures_reach_everyone_as_registers_of_their_own() {
    let mut rig = Rig::new(2, &picture_fixture());
    let (a, b) = (rig.peers[0].id, rig.peers[1].id);
    let r1 = pdfcraft_edit::own_images(&rig.peers[0].s.get(a).unwrap().editor.as_ref().unwrap().cos, 0).unwrap()[1].1.visible_rect.unwrap();
    rig.peers[0].s.apply(a, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Move([50.0, 60.0, 130.0, 100.0]) }).unwrap();
    rig.peers[1].s.apply(b, Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Crop([r1[0], r1[1], r1[0] + 20.0, r1[3]]) }).unwrap();
    rig.peers[1].s.apply(b, Edit::EditPageImage { page: 0, index: 2, change: ImageEdit::Replace { name: "q.png".into(), bytes: quadrant_png() } }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let pics = page_pictures(&rig.peers[0]);
    assert!(same_pictures(&pics, &page_pictures(&rig.peers[1])), "{pics:?}");
    assert_eq!(pics[0].0[..6], [80.0, 0.0, 0.0, 40.0, 50.0, 60.0], "{pics:?}");
    assert_eq!(pics[1].0[6..], [r1[0], r1[1], r1[0] + 20.0, r1[3]], "cropped: {pics:?}");
    // Undo of the replace on its side puts the old picture back everywhere.
    rig.peers[1].s.undo(b).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert!(same_pictures(&page_pictures(&rig.peers[0]), &page_pictures(&rig.peers[1])));
    assert_eq!(page_pictures(&rig.peers[0])[2], page_pictures(&Rig::new(1, &picture_fixture()).peers[0])[2], "the old picture again");
    // A delete on one side while the other moves the next picture: both changes everywhere.
    rig.peers[0].s.apply(a, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Delete }).unwrap();
    rig.peers[1].s.apply(b, Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Move([10.0, 200.0, 50.0, 230.0]) }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let pics = page_pictures(&rig.peers[0]);
    assert_eq!(pics.len(), 2, "{pics:?}");
    assert!(same_pictures(&pics, &page_pictures(&rig.peers[1])), "{pics:?}");
    assert_eq!(pics[0].0[..6], [40.0, 0.0, 0.0, 30.0, 10.0, 200.0], "the moved one is the first now: {pics:?}");
    // After the delete the names hold: a move of the last picture on one side is the last one on the other.
    rig.peers[1].s.apply(b, Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Move([300.0, 300.0, 330.0, 330.0]) }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let pics = page_pictures(&rig.peers[0]);
    assert!(same_pictures(&pics, &page_pictures(&rig.peers[1])), "{pics:?}");
    assert_eq!(pics[1].0[4..6], [300.0, 300.0], "{pics:?}");
    // A copy saved now names them the same for whoever opens it.
    let saved = rig.peers[0].s.save_bytes(a).unwrap();
    let mut late = Session::new().with_clock(|| 1_700_000_000);
    let l = late.open("p.pdf", None, saved, None).unwrap();
    late.sync_keys_start_at(l, FIRST_LEASED_ID + 5000).unwrap();
    let names = |s: &Session, id: DocId| -> Vec<String> {
        s.get(id).unwrap().keysync.as_ref().unwrap().last.keys().filter(|k| k.starts_with("obj:")).cloned().collect()
    };
    assert_eq!(names(&late, l), names(&rig.peers[1].s, b));
    // Undo of the delete brings a picture back that the others have no place for: a rewrite of the whole document.
    rig.peers[0].s.undo(a).unwrap();
    rig.peers[0].s.undo(a).unwrap();
    let _ = rig.peers[0].s.take_sync_ops(a);
    assert!(rig.peers[0].s.sync_take_gap(a).is_none());
    assert!(rig.peers[0].s.sync_take_rewrite(a).is_some_and(|w| w.ends_with(HISTORY_REWRITE)));
}

/// Undo of a replace on one side reaches someone who opened the room's copy after the replace (that copy no longer has
/// the old picture): the old picture goes with its blob.
#[test]
fn undo_of_a_replaced_picture_reaches_whoever_opened_a_later_copy() {
    let mut rig = Rig::new(1, &picture_fixture());
    let a = rig.peers[0].id;
    rig.peers[0].s.apply(a, Edit::EditPageImage { page: 0, index: 2, change: ImageEdit::Replace { name: "q.png".into(), bytes: quadrant_png() } }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    // Someone opens the room's copy as it is now, with its meta.
    let meta = rig.peers[0].s.sync_meta(a);
    let copy = rig.peers[0].s.sync_save_bytes(a).unwrap();
    let mut late = Session::new().with_clock(|| 1_700_000_000);
    let l = late.open("p.pdf", None, copy, None).unwrap();
    late.sync_keys_open(l, meta.as_deref()).unwrap();
    let late_pics = |s: &Session| {
        let d = s.docs.iter().find(|d| d.id == l).unwrap();
        Peer::pictures_of(&d.editor.as_ref().unwrap().cos)
    };
    assert!(same_pictures(&late_pics(&late), &page_pictures(&rig.peers[0])));
    // a undoes the replace: the old picture comes to the late one too.
    rig.peers[0].s.undo(a).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(a);
    assert!(rig.peers[0].s.sync_take_gap(a).is_none());
    for (h, b) in rig.peers[0].s.take_sync_blobs(a) {
        rig.blobs.insert(h, b);
    }
    let missing = late.sync_missing_blobs(l, &ops);
    assert!(!missing.is_empty(), "the old picture goes with its blob: {ops:?}");
    for h in missing {
        late.sync_blob_put(l, &h, rig.blobs[&h].as_ref().clone()).unwrap();
    }
    late.sync_apply(l, &ops).unwrap();
    assert!(late.docs.iter().find(|d| d.id == l).unwrap().keysync.as_ref().unwrap().desync.is_none());
    assert!(same_pictures(&late_pics(&late), &page_pictures(&rig.peers[0])));
    assert_eq!(page_pictures(&rig.peers[0])[2], page_pictures(&Rig::new(1, &picture_fixture()).peers[0])[2], "the old picture again");
}

/// A picture deleted on one side and moved on the other at the same time ends the same everywhere, either order.
#[test]
fn a_picture_deleted_and_moved_at_once_ends_the_same_everywhere() {
    for first in 0..2 {
        let mut rig = Rig::new(2, &picture_fixture());
        let (a, b) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[0].s.apply(a, Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Delete }).unwrap();
        rig.peers[1].s.apply(b, Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Move([10.0, 200.0, 50.0, 230.0]) }).unwrap();
        rig.send(first);
        rig.send(1 - first);
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        let pics = page_pictures(&rig.peers[0]);
        assert!(same_pictures(&pics, &page_pictures(&rig.peers[1])), "{first} first: {pics:?}");
        assert_eq!(pics.len(), 2, "the delete wins: {pics:?}");
    }
}

/// An underlined paragraph reaches the others with its underline, as a decoration of its own (not a gap); a line edit
/// of the paragraph made at the same time stays, and undo takes the underline away everywhere.
#[test]
fn an_underline_reaches_everyone_as_a_decoration_and_goes_with_undo() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let style = crate::BlockStyle { underline: Some(true), ..Default::default() };
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: "under lined words".into(), style }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "OTHER".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_decos(&rig.peers[0]).len(), 1);
    assert_eq!(page_decos(&rig.peers[0]), page_decos(&rig.peers[1]));
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    assert!(page_text(&rig.peers[1]).contains(&"OTHER".to_string()), "{:?}", page_text(&rig.peers[1]));
    // The other side underlines too, then the first takes its own back.
    let style = crate::BlockStyle { underline: Some(true), ..Default::default() };
    let last = pdfcraft_edit::text_blocks(&rig.peers[1].s.docs.iter().find(|d| d.id == i1).unwrap().editor.as_ref().unwrap().cos, 0).unwrap().len() - 1;
    rig.peers[1].s.apply(i1, Edit::EditTextBlock { page: 0, block: last, text: "second under".into(), style }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_decos(&rig.peers[0]).len(), 2);
    assert_eq!(page_decos(&rig.peers[0]), page_decos(&rig.peers[1]));
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_decos(&rig.peers[1]).len(), 1, "{:?}", page_decos(&rig.peers[1]));
    assert_eq!(page_decos(&rig.peers[0]), page_decos(&rig.peers[1]));
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
}

/// Changes that each touch the same decoration key go in the confirmed copy as they would one at a time, also when the
/// copy takes them together: two equal decorations, then the first of them removed, leave one.
#[test]
fn a_batch_that_takes_up_a_decoration_key_again_ends_as_one_at_a_time() {
    let mut rig = Rig::new(1, &text_fixture());
    let i0 = rig.peers[0].id;
    let style = crate::BlockStyle { underline: Some(true), ..Default::default() };
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: "under lined words".into(), style }).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    let (key, value) = ops
        .iter()
        .find_map(|o| match o {
            SyncOp::Reg(r) if r.key.starts_with(crate::sync_deco::PREFIX) => Some((r.key.clone(), r.value.clone())),
            _ => None,
        })
        .expect("an underline goes as a decoration");
    let other = format!("{}1", key.strip_suffix('0').unwrap());
    let set = |k: &str| vec![SyncOp::Reg(SyncReg::set(k.to_string(), value.clone().unwrap()))];
    let changes = vec![set(&key), set(&other), vec![SyncOp::Reg(SyncReg::del(key.clone()))]];
    let (one, one_id) = &mut rig.one;
    for c in &changes {
        let _ = one.take_sync_ops(*one_id);
        one.sync_apply(*one_id, c).unwrap();
    }
    let (many, many_id) = &mut rig.many;
    many.sync_mirror_apply(*many_id, &changes).unwrap();
    let count = |s: &Session, id: DocId| pdfcraft_edit::decos(&s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos, 0).len();
    assert_eq!(count(&rig.one.0, rig.one.1), 1, "one at a time leaves one");
    assert_eq!(count(&rig.many.0, rig.many.1), 1, "and so does the batch");
}

/// A line of a run that a multi-paragraph write made is edited by one side while another side edits another line of
/// the same run: both edits stay and every side draws the same page, with no reset.
#[test]
fn lines_of_a_run_a_multi_paragraph_write_made_are_edited_by_two_sides_at_once() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let runs_before = crate::sync_lines::SPLICES.with(|c| c.get());
    // One write over the paragraphs: the first block takes a long text that wraps to several lines.
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert!(crate::sync_lines::SPLICES.with(|c| c.get()) > runs_before, "the write went as a run of lines");
    let before = page_text(&rig.peers[1]);
    assert!(before.len() >= 4, "{before:?}");
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 1, text: "MIDDLE".into() }).unwrap();
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 2, text: "OTHER".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let (a, b) = (page_text(&rig.peers[0]), page_text(&rig.peers[1]));
    assert_eq!(a, b);
    assert_eq!(a[1], "MIDDLE", "{a:?}");
    assert_eq!(a[2], "OTHER", "{a:?}");
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
}

/// Whether this build can set Korean text in a file that has no Korean font (the official builds carry a fallback font;
/// one built without says so). The synced editor must behave as the single editor does.
fn korean_can_be_set() -> bool {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(rich_fixture(32 | 64)), None).unwrap();
    let line = page_look_of(&s, id).iter().position(|l| l.starts_with("beta six")).unwrap();
    s.apply(id, Edit::EditTextLine { page: 0, line, text: "한글 편집".into() }).is_ok()
}

fn page_look_of(s: &Session, id: DocId) -> Vec<String> {
    let d = s.docs.iter().find(|d| d.id == id).unwrap();
    pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| format!("{} | {}", l.text, l.base_font)).collect()
}

/// Korean text set in a file that has no Korean font: with the fallback font, every side draws the same lines
/// with no reset (the fallback travels as the author's choice); without it, the synced editor refuses as the single one does.
#[test]
fn sync_text_looks_converge_while_korean_is_set_with_the_fallback_font() {
    if korean_can_be_set() {
        text_fuzz_words(true, &|| rich_fixture(32 | 64), 300, true);
    } else {
        let mut rig = Rig::new(2, &rich_fixture(32 | 64));
        let id = rig.peers[0].id;
        let line = page_look(&rig.peers[0]).iter().position(|l| l.starts_with("beta six")).unwrap();
        let before = page_look(&rig.peers[0]);
        let err = rig.peers[0].s.apply(id, Edit::EditTextLine { page: 0, line, text: "한글 편집".into() }).unwrap_err().to_string();
        let mut single = Session::new().with_clock(|| 1_700_000_000);
        let sid = single.open("p.pdf", None, Arc::new(rich_fixture(32 | 64)), None).unwrap();
        let alone = single.apply(sid, Edit::EditTextLine { page: 0, line, text: "한글 편집".into() }).unwrap_err().to_string();
        assert_eq!(err, alone, "the synced editor refuses as the single one does");
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        assert_eq!(page_look(&rig.peers[0]), before, "a refused edit changes nothing");
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    }
}

/// A page whose second line is drawn half transparent (`gs`) with a stroke colour set right before it, outside any `q`/`Q`.
fn transparent_fixture() -> Vec<u8> {
    let body = "BT /F1 12 Tf 20 250 Td (plain line) Tj ET /GS1 gs 0 0 1 RG BT /F1 12 Tf 20 120 Td (faded line) Tj ET /GS0 gs 0 0 0 RG BT /F1 12 Tf 20 20 Td (tail line) Tj ET";
    text_fixture_res("/F1 3 0 R", "/ExtGState << /GS1 << /ca 0.5 /CA 0.5 >> /GS0 << /ca 1 /CA 1 >> >>", body, &[])
}

/// What the page's streams hold, joined (to see which graphics state the lines are drawn under).
fn page_ops(s: &Session, id: DocId) -> String {
    let d = s.docs.iter().find(|d| d.id == id).unwrap();
    let cos = &d.editor.as_ref().unwrap().cos;
    let page = &pdfcraft_model::pages(cos)[0];
    let list: Vec<pdfcraft_cos::Object> = match page.dict.get(b"Contents").map(|c| cos.resolve(c)) {
        Some(c) => match &*c {
            pdfcraft_cos::Object::Array(a) => a.clone(),
            _ => vec![page.dict.get(b"Contents").unwrap().clone()],
        },
        None => Vec::new(),
    };
    list.iter()
        .filter_map(|o| match &*cos.resolve(o) {
            pdfcraft_cos::Object::Stream(st) => st.decoded().ok(),
            _ => None,
        })
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A line drawn under transparency, a clip and a stroke colour keeps them when it is edited and when the edit is undone,
/// on the side that edits and on the side that receives, exactly as the single editor leaves it.
#[test]
fn sync_keeps_the_graphics_state_of_a_line_through_edit_and_undo() {
    let bytes = transparent_fixture();
    let mut alone = Session::new().with_clock(|| 1_700_000_000);
    let sid = alone.open("p.pdf", None, Arc::new(bytes.clone()), None).unwrap();
    let line = page_look_of(&alone, sid).iter().position(|l| l.starts_with("faded line")).unwrap();
    alone.apply(sid, Edit::EditTextLine { page: 0, line, text: "changed".into() }).unwrap();
    let alone_edited = (page_look_of(&alone, sid), page_ops(&alone, sid), shown(&alone, sid, 0).rgba);
    assert!(alone_edited.1.contains("/GS1 gs"), "the single editor keeps the state: {}", alone_edited.1);
    alone.undo(sid).unwrap();
    let alone_undone = (page_look_of(&alone, sid), shown(&alone, sid, 0).rgba);
    assert_ne!(alone_edited.2, alone_undone.1, "the edit changes the picture");
    // The picture tells transparency from none: the same page with the `gs` left out draws the faded line darker.
    let opaque = String::from_utf8(bytes.clone()).unwrap().replace("/GS1 gs 0 0 1 RG", "0 0 1 RG");
    let mut plain = Session::new().with_clock(|| 1_700_000_000);
    let pid = plain.open("p.pdf", None, Arc::new(opaque.into_bytes()), None).unwrap();
    assert!(shown(&plain, pid, 0).rgba != alone_undone.1, "the fixture's transparency is visible");

    let mut rig = Rig::new(2, &bytes);
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    // First the line is emptied and brought back by undo, so the receiver holds it as written from the run, not as the file had it.
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line, text: String::new() }).unwrap();
    rig.settle();
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line, text: "changed".into() }).unwrap();
    rig.settle();
    for (who, p) in rig.peers.iter().enumerate() {
        assert_eq!(page_look_of(&p.s, p.id), alone_edited.0, "peer {who} after the edit");
        assert!(shown(&p.s, p.id, 0).rgba == alone_edited.2, "peer {who}: the edited page is not drawn as the single editor draws it");
        let ops = page_ops(&p.s, p.id);
        assert!(ops.contains("/GS1 gs") && ops.contains("0 0 1 RG"), "peer {who} lost the state: {ops}");
    }
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    for (who, p) in rig.peers.iter().enumerate() {
        assert_eq!(page_look_of(&p.s, p.id), alone_undone.0, "peer {who} after the undo");
        assert!(shown(&p.s, p.id, 0).rgba == alone_undone.1, "peer {who}: the undone page is not drawn as the single editor draws it: {}", page_ops(&p.s, p.id));
    }
    assert!(!rig.broken, "{}", rig.why);
    let _ = i1;
}

/// A paragraph under transparency that is set again, longer (more rows than it had), and then undone: same drawing as alone.
#[test]
fn sync_keeps_the_graphics_state_of_a_paragraph_that_grows_and_is_undone() {
    let bytes = transparent_fixture();
    let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen";
    let mut alone = Session::new().with_clock(|| 1_700_000_000);
    let sid = alone.open("p.pdf", None, Arc::new(bytes.clone()), None).unwrap();
    let block = alone.get(sid).unwrap().text_blocks(0).iter().position(|b| b.text.starts_with("faded")).unwrap();
    alone.apply(sid, Edit::EditTextBlock { page: 0, block, text: long.into(), style: Default::default() }).unwrap();
    let grown = (page_look_of(&alone, sid), shown(&alone, sid, 0).rgba);
    alone.undo(sid).unwrap();
    let undone = shown(&alone, sid, 0).rgba;

    let mut rig = Rig::new(2, &bytes);
    let i0 = rig.peers[0].id;
    // As above: the receiver first holds the paragraph as rewritten from the run.
    let line = page_look_of(&rig.peers[0].s, i0).iter().position(|l| l.starts_with("faded line")).unwrap();
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line, text: String::new() }).unwrap();
    rig.settle();
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block, text: long.into(), style: Default::default() }).unwrap();
    rig.settle();
    for (who, p) in rig.peers.iter().enumerate() {
        assert_eq!(page_look_of(&p.s, p.id), grown.0, "peer {who} after the edit");
        assert!(shown(&p.s, p.id, 0).rgba == grown.1, "peer {who}: the grown paragraph is not drawn as alone: {}", page_ops(&p.s, p.id));
    }
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    for (who, p) in rig.peers.iter().enumerate() {
        assert!(shown(&p.s, p.id, 0).rgba == undone, "peer {who}: the undone paragraph is not drawn as alone: {}", page_ops(&p.s, p.id));
    }
    assert!(!rig.broken, "{}", rig.why);
}

/// A line under transparency that is emptied and then brought back by undo: drawn as alone, on the receiving side too.
#[test]
fn sync_keeps_the_graphics_state_of_a_line_that_is_emptied_and_undone() {
    let bytes = transparent_fixture();
    let mut alone = Session::new().with_clock(|| 1_700_000_000);
    let sid = alone.open("p.pdf", None, Arc::new(bytes.clone()), None).unwrap();
    let line = page_look_of(&alone, sid).iter().position(|l| l.starts_with("faded line")).unwrap();
    let start = shown(&alone, sid, 0).rgba;
    let mut rig = Rig::new(2, &bytes);
    let i0 = rig.peers[0].id;
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line, text: String::new() }).unwrap();
    rig.settle();
    let emptied = page_look_of(&rig.peers[1].s, rig.peers[1].id);
    assert_eq!(emptied, page_look_of(&rig.peers[0].s, i0));
    rig.peers[0].s.undo(i0).unwrap();
    rig.settle();
    for (who, p) in rig.peers.iter().enumerate() {
        assert_eq!(page_look_of(&p.s, p.id), page_look_of(&alone, sid), "peer {who} after the undo");
        assert!(shown(&p.s, p.id, 0).rgba == start, "peer {who}: the brought-back line is not drawn as the file draws it: {}", page_ops(&p.s, p.id));
    }
    assert!(!rig.broken, "{}", rig.why);
}

/// A document of `pages` text pages with `lines` lines each (to time what a request-time shadow copy costs).
fn big_text_fixture(pages: usize, lines: usize) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 4 + i * 2)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 600 800] >>").into_bytes());
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    for p in 0..pages {
        let body: String = (0..lines).map(|l| format!("BT /F1 11 Tf 40 {} Td (page {p} line {l} the quick brown fox jumps over the lazy dog) Tj ET\n", 780 - l * 17)).collect();
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + p * 2).into_bytes());
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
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
    out
}

/// Timing, not a check: what building the confirmed copy for a save request costs on a large document
/// (open the last saved copy with its ids, apply one confirmed change, write the bytes). Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn time_the_request_time_shadow_copy_on_a_large_document() {
    for (pages, lines) in [(100, 40), (400, 40), (1000, 40)] {
        let bytes = big_text_fixture(pages, lines);
        let t = std::time::Instant::now();
        let mut rig = Rig::new(2, &bytes);
        let open = t.elapsed();
        let i0 = rig.peers[0].id;
        let t = std::time::Instant::now();
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 3, text: "changed".into() }).unwrap();
        let edit = t.elapsed();
        let t = std::time::Instant::now();
        rig.settle();
        let settle = t.elapsed();
        let t = std::time::Instant::now();
        let saved = rig.peers[1].s.save_bytes(rig.peers[1].id).unwrap();
        let save = t.elapsed();
        eprintln!("TIMING {pages} pages x {lines} lines ({} KB): open+sync-start x2 {open:?}, one edit {edit:?}, delivered {settle:?}, save_bytes {save:?}", saved.len() / 1024);
    }
}

/// The added items of page 1 as a reader sees them: kind, place and look, and for a picture its pixels (by hash).
fn items_of(p: &Peer) -> Vec<String> {
    let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
    let cos = &d.editor.as_ref().unwrap().cos;
    pdfcraft_edit::list_added(cos)
        .into_iter()
        .filter(|a| a.page == 0)
        .map(|a| match a.content {
            AddedContent::Text(t) => format!("{t:?}"),
            AddedContent::Image(i) => {
                let pixels = match &*cos.get(i.image) {
                    pdfcraft_cos::Object::Stream(s) => crate::sync_keys::blob_hash(&s.decoded().unwrap_or_default()),
                    _ => String::new(),
                };
                format!("image {:?} {} {} {} {:?} {pixels}", i.rect, i.rotation, i.flip_h, i.flip_v, i.crop)
            }
        })
        .collect()
}

/// Text boxes and pictures added to a page go to everyone: added, moved, retyped, deleted and undone, also at
/// the same time, and two added at once stack the same way everywhere; nobody opens the room again.
#[test]
fn added_text_and_pictures_reach_everyone() {
    let mut rig = Rig::new(3, &text_fixture());
    let ids: Vec<DocId> = rig.peers.iter().map(|p| p.id).collect();
    let same = |rig: &Rig, what: &str| {
        assert!(!rig.broken, "{what}: {}", rig.why);
        let first = items_of(&rig.peers[0]);
        for p in 1..rig.peers.len() {
            assert_eq!(first, items_of(&rig.peers[p]), "{what}: editor {p}'s items differ");
            assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[p]), "{what}: editor {p}'s page differs");
        }
        first
    };
    let note = AddedText { rect: [20.0, 250.0, 180.0, 280.0], text: "Added note".into(), ..Default::default() };
    rig.peers[0].s.apply(ids[0], Edit::AddText { page: 0, text: note }).unwrap();
    rig.peers[0].s.apply(ids[0], Edit::AddImage { page: 0, rect: Some([50.0, 50.0, 100.0, 100.0]), name: "q.png".into(), bytes: quadrant_png() }).unwrap();
    rig.settle();
    assert_eq!(same(&rig, "added").len(), 2);
    // One moves and retypes the note while another deletes the picture.
    let moved = AddedContent::Text(AddedText { rect: [40.0, 200.0, 200.0, 230.0], text: "Moved note".into(), size: 14.0, ..Default::default() });
    rig.peers[1].s.apply(ids[1], Edit::UpdateContent { page: 0, index: 0, content: moved }).unwrap();
    rig.peers[2].s.apply(ids[2], Edit::DeleteContent { page: 0, index: 1 }).unwrap();
    rig.settle();
    let now = same(&rig, "moved and deleted");
    assert_eq!(now.len(), 1);
    assert!(now[0].contains("Moved note"), "{now:?}");
    // Two added at the same time, over each other.
    let a = AddedText { rect: [30.0, 30.0, 150.0, 60.0], text: "from A".into(), ..Default::default() };
    let b = AddedText { rect: [30.0, 30.0, 150.0, 60.0], text: "from B".into(), ..Default::default() };
    rig.peers[0].s.apply(ids[0], Edit::AddText { page: 0, text: a }).unwrap();
    rig.peers[1].s.apply(ids[1], Edit::AddText { page: 0, text: b }).unwrap();
    rig.settle();
    assert_eq!(same(&rig, "added at once").len(), 3);
    // A later one goes on top for everyone.
    let c = AddedText { rect: [30.0, 30.0, 150.0, 60.0], text: "later".into(), ..Default::default() };
    rig.peers[2].s.apply(ids[2], Edit::AddText { page: 0, text: c }).unwrap();
    rig.settle();
    let now = same(&rig, "added later");
    assert!(now.last().unwrap().contains("later"), "{now:?}");
    // Undo of an add takes it away everywhere.
    rig.peers[2].s.undo(ids[2]).unwrap();
    rig.settle();
    assert_eq!(same(&rig, "undone").len(), 3);
}

/// Lines of the page are edited while it has added text boxes (whose lines the page also reads): the steps name
/// only the page's own lines, the boxes stay as they are, and a box added from a file that came with one goes on
/// top of it everywhere.
#[test]
fn line_edits_on_a_page_with_added_text_leave_the_boxes_alone() {
    // A file that came with a box: it is named by its place, the same on every side.
    let mut s = Session::new();
    let id = s.open("f.pdf", None, Arc::new(text_fixture()), None).unwrap();
    let boxed = AddedText { rect: [20.0, 180.0, 180.0, 200.0], text: "Old box".into(), ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: boxed }).unwrap();
    let bytes = s.save_bytes(id).unwrap();
    let mut rig = Rig::new(3, bytes.as_slice());
    let ids: Vec<DocId> = rig.peers.iter().map(|p| p.id).collect();
    let note = AddedText { rect: [20.0, 60.0, 180.0, 90.0], text: "New box".into(), ..Default::default() };
    rig.peers[0].s.apply(ids[0], Edit::AddText { page: 0, text: note }).unwrap();
    rig.peers[1].s.apply(ids[1], Edit::EditTextLine { page: 0, line: 3, text: "line by B".into() }).unwrap();
    rig.peers[2].s.apply(ids[2], Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let items = items_of(&rig.peers[0]);
    assert_eq!(items.len(), 2, "{items:?}");
    assert!(items[0].contains("Old box") && items[1].contains("New box"), "{items:?}");
    let look = page_look(&rig.peers[0]);
    assert!(look.iter().any(|l| l.starts_with("line by B")), "{look:?}");
    for p in 1..3 {
        assert_eq!(items, items_of(&rig.peers[p]), "editor {p}'s items differ");
        assert_eq!(look, page_look(&rig.peers[p]), "editor {p}'s page differs");
    }
    // The old box is changed by one side and its text reaches the others; the page's lines are still followed.
    let moved = AddedContent::Text(AddedText { rect: [20.0, 170.0, 180.0, 200.0], text: "Old box, moved".into(), ..Default::default() });
    rig.peers[2].s.apply(ids[2], Edit::UpdateContent { page: 0, index: 0, content: moved }).unwrap();
    rig.peers[0].s.apply(ids[0], Edit::EditTextLine { page: 0, line: 0, text: "first by A".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let items = items_of(&rig.peers[0]);
    assert!(items[0].contains("Old box, moved"), "{items:?}");
    for p in 1..3 {
        assert_eq!(items, items_of(&rig.peers[p]), "editor {p}'s items differ");
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[p]), "editor {p}'s page differs");
    }
}

/// One step of a fuzz round, as it was taken (so a failing round can be replayed and cut down).
#[derive(Clone, Debug)]
enum Step {
    Apply(usize, Box<Edit>),
    Undo(usize),
    Redo(usize),
    Send(usize),
    Deliver(usize),
}

/// Take `step` on the rig; whether an edit was refused does not matter (the fuzz picks some that are).
fn take(rig: &mut Rig, step: &Step) {
    match step {
        Step::Apply(w, e) => {
            let id = rig.peers[*w].id;
            let _ = rig.peers[*w].s.apply(id, (**e).clone());
        }
        Step::Undo(w) => {
            let id = rig.peers[*w].id;
            let _ = rig.peers[*w].s.undo(id);
        }
        Step::Redo(w) => {
            let id = rig.peers[*w].id;
            let _ = rig.peers[*w].s.redo(id);
        }
        Step::Send(w) => rig.send(*w),
        Step::Deliver(w) => rig.deliver(*w),
    }
}

/// What is wrong after `steps` and a settle, if anything: a reset, or a side whose items or page differ.
fn items_round(steps: &[Step]) -> Option<String> {
    let mut rig = Rig::new(3, &picture_fixture());
    // A check inside the rig that fails (the confirmed copies differ) is a failing round too, so it can be cut down.
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for st in steps {
            take(&mut rig, st);
        }
        rig.settle();
    }));
    if let Err(e) = ran {
        let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
        return Some(format!("panic: {}", why.unwrap_or_default()));
    }
    if rig.broken {
        return Some(format!("reset: {}", rig.why.chars().take(700).collect::<String>()));
    }
    let (items, look, decos, pics) = (items_of(&rig.peers[0]), page_look(&rig.peers[0]), page_decos(&rig.peers[0]), page_pictures(&rig.peers[0]));
    (1..3).find_map(|k| {
        let (i, l, d, p) = (items_of(&rig.peers[k]), page_look(&rig.peers[k]), page_decos(&rig.peers[k]), page_pictures(&rig.peers[k]));
        (i != items || !same_looks(&l, &look) || d != decos || !same_pictures(&p, &pics)).then(|| {
            format!(
                "editor {k} differs:\n items {items:?}\n vs    {i:?}\n page {look:?}\n vs   {l:?}\n decos {decos:?}\n vs    {d:?}\n pictures {pics:?}\n vs       {p:?}"
            )
        })
    })
}

/// The host's confirmed copy that takes the room's changes in batches ends as the one that takes them one at a
/// time (items fuzz rounds 562 and 2017, cut down): an item deleted and another added in one batch landed in a
/// different place among the page's streams.
#[test]
fn a_batched_confirmed_copy_ends_as_the_one_taking_changes_one_at_a_time() {
    let style = crate::BlockStyle { color: Some([0.0, 0.0, 0.0]), underline: Some(true), ..Default::default() };
    let steps = vec![
        Step::Apply(1, Box::new(Edit::EditPageImage { page: 0, index: 1, change: ImageEdit::Rotate(2) })),
        Step::Apply(
            2,
            Box::new(Edit::AddText { page: 0, text: AddedText { rect: [23.0, 75.0, 116.0, 95.0], text: "box44".into(), size: 10.0, ..Default::default() } }),
        ),
        Step::Send(1),
        Step::Apply(0, Box::new(Edit::EditTextBlock { page: 0, block: 0, text: "s7x0".into(), style })),
        Step::Send(2),
        Step::Apply(2, Box::new(Edit::DeleteContent { page: 0, index: 0 })),
        Step::Apply(1, Box::new(Edit::AddImage { page: 0, rect: Some([75.0, 104.0, 167.0, 124.0]), name: "q.png".into(), bytes: quadrant_png() })),
    ];
    assert_eq!(items_round(&steps), None);
    // Round 2017: a text box added, sent and undone (an item deleted), then another added.
    let style = crate::BlockStyle { color: Some([0.0, 0.0, 0.0]), underline: Some(true), ..Default::default() };
    let boxed = |rect: [f64; 4], text: &str| Edit::AddText { page: 0, text: AddedText { rect, text: text.into(), size: 10.0, ..Default::default() } };
    let steps = vec![
        Step::Apply(0, Box::new(Edit::EditTextBlock { page: 0, block: 0, text: "s7x0s8x1s8x2s8x3s2x4s8x5s0x6".into(), style })),
        Step::Apply(2, Box::new(boxed([37.0, 230.0, 108.0, 250.0], "box17"))),
        Step::Send(2),
        Step::Undo(2),
        Step::Apply(
            2,
            Box::new(Edit::MoveObjects {
                page: 0,
                objects: vec![pdfcraft_edit::ObjectTarget { kind: pdfcraft_edit::ObjectKind::Image, index: 2 }],
                offset: [5.0, 5.0],
            }),
        ),
        Step::Apply(1, Box::new(boxed([53.0, 155.0, 137.0, 175.0], "box42"))),
    ];
    assert_eq!(items_round(&steps), None);
}

/// Edits leave nothing behind (an old content stream per edit): the document's changes and its save stay the
/// same size however many edits were made, undo still brings back what the steps held, and the save opens
/// with what was shown.
#[test]
fn edits_leave_no_old_streams_behind_in_the_document_or_its_save() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
    s.sync_keys_start(id).unwrap();
    let cos = |s: &Session| s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos.clone();
    let lines = |c: &pdfcraft_cos::Document| pdfcraft_edit::text_lines(c, 0).unwrap().into_iter().map(|l| l.text).collect::<Vec<_>>();
    let mut sizes = Vec::new();
    for k in 0..300usize {
        s.apply(id, Edit::EditTextLine { page: 0, line: k % 3, text: format!("edit {k}") }).unwrap();
        let _ = s.take_sync_ops(id);
        if k == 29 || k == 299 {
            sizes.push((cos(&s).modified_objects().len(), s.save_bytes(id).unwrap().len()));
        }
    }
    let [(changed_30, saved_30), (changed_300, saved_300)] = sizes[..] else { panic!("two looks") };
    assert_eq!(changed_300, changed_30, "objects changed after 30 and 300 edits");
    assert!(saved_300 < saved_30 + 200, "save after 30 edits {saved_30} bytes, after 300 {saved_300}");
    assert_eq!(lines(&cos(&s))[..3], ["edit 297", "edit 298", "edit 299"]);
    for _ in 0..3 {
        s.undo(id).unwrap();
    }
    assert_eq!(lines(&cos(&s))[..3], ["edit 294", "edit 295", "edit 296"]);
    let saved = s.save_bytes(id).unwrap();
    let reopened = pdfcraft_cos::Document::open(saved).unwrap();
    assert_eq!(lines(&reopened), lines(&cos(&s)));
}

/// The confirmed copy that takes everyone's changes (and is what the room saves) does not grow with them either.
#[test]
fn the_confirmed_copy_keeps_no_old_streams_of_the_changes_it_took() {
    let mut rig = Rig::new(2, &text_fixture());
    let i0 = rig.peers[0].id;
    let mut sizes = Vec::new();
    for k in 0..120usize {
        rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: k % 3, text: format!("edit {k}") }).unwrap();
        rig.settle();
        if k == 19 || k == 119 {
            let (s, id) = &rig.one;
            sizes.push(s.sync_save_bytes_without(*id, &Default::default()).unwrap().len());
        }
    }
    assert!(sizes[1] < sizes[0] + 200, "the copy saved after 20 changes {} bytes, after 120 {}", sizes[0], sizes[1]);
    assert_eq!(page_text(&rig.peers[1])[..3], ["edit 117", "edit 118", "edit 119"]);
}

/// Two pages' lines look the same: the same text, font and colour, and boxes within a hundredth of a point
/// (a line's matrix is written with a few decimals; a centred line's place may round the other way).
fn same_looks(a: &[String], b: &[String]) -> bool {
    let split = |l: &String| -> (String, Vec<f64>) {
        let (head, rect) = l.rsplit_once(" | ").unwrap_or((l, ""));
        (head.to_string(), rect.trim_matches(['[', ']']).split(", ").filter_map(|v| v.parse().ok()).collect())
    };
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            let ((hx, rx), (hy, ry)) = (split(x), split(y));
            hx == hy && rx.len() == ry.len() && rx.iter().zip(&ry).all(|(p, q)| (p - q).abs() <= 0.011)
        })
}

/// Added text boxes and pictures (added, moved, retyped, deleted), restyled paragraphs, line edits, undos and redos
/// from three editors: every side ends with the same items stacked the same way and the same page, with no reset.
/// `ONLY=<round>` runs one round; `MIN=1` cuts a failing round down to the steps that still fail.
#[test]
fn sync_items_and_styles_converge_under_random_concurrent_edits() {
    use crate::{BlockStyle, FontFamily, TextAlign};
    let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(120);
    let only: Option<u64> = std::env::var("ONLY").ok().and_then(|r| r.parse().ok());
    for round in 0..rounds {
        if only.is_some_and(|o| o != round) {
            continue;
        }
        // Each round has its own seed, so one can be run alone.
        let mut rnd = rnd_with(0x9e37_79b9_7f4a_7c15 ^ (round + 1).wrapping_mul(0x0100_0000_01b3));
        let mut rig = Rig::new(3, &picture_fixture());
        let mut steps: Vec<Step> = Vec::new();
        // An editor that deleted a picture does not undo or redo any more this round (an undone delete is a gap).
        let mut deleted = [false; 3];
        for _ in 0..40 {
            let who = rnd(3) as usize;
            let id = rig.peers[who].id;
            let s = &rig.peers[who].s;
            let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
            let n = (pdfcraft_edit::text_lines(cos, 0).map(|l| l.len()).unwrap_or(0) as u64).max(1);
            let items: Vec<AddedContent> = pdfcraft_edit::list_added(cos).into_iter().filter(|a| a.page == 0).map(|a| a.content).collect();
            let rect = |r: &mut dyn FnMut(u64) -> u64| {
                let (x, y) = (r(120) as f64, r(260) as f64);
                [x, y, x + 60.0 + r(40) as f64, y + 20.0]
            };
            // The page's own pictures, by their index among everything the page draws.
            let pics: Vec<(usize, [f64; 4])> =
                pdfcraft_edit::own_images(cos, 0).unwrap_or_default().into_iter().filter_map(|(i, p)| Some((i, p.visible_rect?))).collect();
            let step = match rnd(17) {
                12..=16 if !pics.is_empty() => {
                    let (index, r) = pics[rnd(pics.len() as u64) as usize];
                    let change = match rnd(6) {
                        0 => ImageEdit::Move(rect(&mut rnd)),
                        5 => {
                            deleted[who] = true;
                            ImageEdit::Delete
                        }
                        1 => {
                            let (dx, dy) = ((r[2] - r[0]) / 4.0, (r[3] - r[1]) / 4.0);
                            ImageEdit::Crop([r[0] + dx * rnd(2) as f64, r[1] + dy * rnd(2) as f64, r[2] - dx * rnd(2) as f64, r[3] - dy])
                        }
                        2 => ImageEdit::Rotate(1 + rnd(3) as i32),
                        3 => ImageEdit::Replace { name: "q.png".into(), bytes: quadrant_png() },
                        _ => {
                            // Moved as a selected object (the same picture change underneath).
                            let objects = vec![pdfcraft_edit::ObjectTarget { kind: pdfcraft_edit::ObjectKind::Image, index }];
                            let step = Step::Apply(who, Box::new(Edit::MoveObjects { page: 0, objects, offset: [rnd(20) as f64 - 10.0, 5.0] }));
                            take(&mut rig, &step);
                            steps.push(step);
                            continue;
                        }
                    };
                    Step::Apply(who, Box::new(Edit::EditPageImage { page: 0, index, change }))
                }
                // The page's own lines and paragraphs (an added box is edited as a box; a line edit of one is refused).
                0 => Step::Apply(who, Box::new(Edit::EditTextLine { page: 0, line: rnd(n) as usize, text: format!("l{}", rnd(50)) })),
                1 => {
                    let own = own_blocks(s, id);
                    if own.is_empty() {
                        continue;
                    }
                    let block = own[rnd(own.len() as u64) as usize];
                    let style = match rnd(4) {
                        0 => BlockStyle { family: Some((FontFamily::Times, rnd(2) == 0, false)), size: Some(10.0 + rnd(8) as f64), ..Default::default() },
                        1 => BlockStyle { color: Some([0.1 * rnd(10) as f64, 0.2, 0.3]), align: Some(TextAlign::Center), ..Default::default() },
                        2 => BlockStyle { underline: Some(true), color: Some([0.1 * rnd(10) as f64, 0.0, 0.0]), ..Default::default() },
                        _ => BlockStyle { char_spacing: Some(rnd(3) as f64), ..Default::default() },
                    };
                    let text = (0..1 + rnd(8)).map(|k| format!("s{}x{k}", rnd(9))).collect::<Vec<_>>().join(" ");
                    Step::Apply(who, Box::new(Edit::EditTextBlock { page: 0, block, text, style }))
                }
                2 => Step::Apply(
                    who,
                    Box::new(Edit::AddText { page: 0, text: AddedText { rect: rect(&mut rnd), text: format!("box{}", rnd(50)), size: 8.0 + rnd(6) as f64, ..Default::default() } }),
                ),
                3 => Step::Apply(who, Box::new(Edit::AddImage { page: 0, rect: Some(rect(&mut rnd)), name: "q.png".into(), bytes: quadrant_png() })),
                4 if !items.is_empty() => {
                    let index = rnd(items.len() as u64) as usize;
                    let content = match &items[index] {
                        AddedContent::Text(t) => AddedContent::Text(AddedText { text: format!("moved{}", rnd(50)), ..t.clone() }).with_rect(rect(&mut rnd)),
                        image => image.with_rect(rect(&mut rnd)),
                    };
                    Step::Apply(who, Box::new(Edit::UpdateContent { page: 0, index, content }))
                }
                5 if !items.is_empty() => Step::Apply(who, Box::new(Edit::DeleteContent { page: 0, index: rnd(items.len() as u64) as usize })),
                6 | 7 if deleted[who] => Step::Send(who),
                6 => Step::Undo(who),
                7 => Step::Redo(who),
                8 | 9 => Step::Send(who),
                _ => Step::Deliver(who),
            };
            take(&mut rig, &step);
            steps.push(step);
        }
        let Some(why) = items_round(&steps) else { continue };
        if std::env::var("MIN").is_ok() {
            // Drop steps one at a time while the round still fails.
            let mut k = 0;
            while k < steps.len() {
                let mut fewer = steps.clone();
                fewer.remove(k);
                if items_round(&fewer).is_some() {
                    steps = fewer;
                } else {
                    k += 1;
                }
            }
            panic!("round {round}, cut down to {} steps: {}\n{steps:#?}", steps.len(), items_round(&steps).unwrap_or_default());
        }
        panic!("round {round}: {why}");
    }
}

/// The lines of page 1 that are the page's own (not an added box's), by index among all of its lines.
fn own_lines(s: &Session, id: DocId) -> Vec<usize> {
    let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
    let lines = pdfcraft_edit::text_lines(cos, 0).unwrap();
    pdfcraft_edit::item_lines(cos, 0, &lines).iter().enumerate().filter(|(_, i)| !**i).map(|(k, _)| k).collect()
}

/// The paragraphs of page 1 that hold none of an added box's lines.
fn own_blocks(s: &Session, id: DocId) -> Vec<usize> {
    let own = own_lines(s, id);
    let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
    pdfcraft_edit::text_blocks(cos, 0).unwrap().iter().enumerate().filter(|(_, b)| b.lines.iter().all(|l| own.contains(l))).map(|(k, _)| k).collect()
}

/// An added item keeps its name through an undo and a redo: the others see it go and come back, not a new one.
#[test]
fn an_added_item_keeps_its_name_through_undo_and_redo() {
    let mut rig = Rig::new(2, &text_fixture());
    let id = rig.peers[0].id;
    let keys = |rig: &Rig, p: usize| -> Vec<String> {
        let d = rig.peers[p].s.get(rig.peers[p].id).unwrap();
        d.keysync.as_ref().unwrap().last.keys().filter(|k| k.starts_with("item:")).cloned().collect()
    };
    rig.peers[0].s.apply(id, Edit::AddText { page: 0, text: AddedText { rect: [20.0, 60.0, 180.0, 90.0], text: "Note".into(), ..Default::default() } }).unwrap();
    rig.settle();
    let first = keys(&rig, 0);
    assert_eq!(first.len(), 1, "{first:?}");
    rig.peers[0].s.undo(id).unwrap();
    rig.settle();
    assert!(keys(&rig, 1).is_empty());
    rig.peers[0].s.redo(id).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(keys(&rig, 0), first);
    assert_eq!(keys(&rig, 1), first);
    // A sentence of the box is refused as a line edit of the page.
    let lines = pdfcraft_edit::text_lines(&rig.peers[0].s.get(id).unwrap().editor.as_ref().unwrap().cos, 0).unwrap();
    let boxed = lines.iter().position(|l| l.text == "Note").unwrap();
    assert!(rig.peers[0].s.apply(id, Edit::EditTextLine { page: 0, line: boxed, text: "x".into() }).is_err());
}

/// A page in a room names what it makes from the ranges the server leased: two sides that add a page at once give
/// them different ids. With no leased id left nothing is told quietly under an id another side may use too.
#[test]
fn pages_made_at_once_take_ids_from_each_sides_lease() {
    let open = || {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
        s.sync_keys_open(id, None).unwrap();
        (s, id)
    };
    let ((mut a, ia), (mut b, ib)) = (open(), open());
    assert_eq!(a.sync_ids_left(ia), 0);
    assert_eq!(a.sync_max_id(ia), 2, "the pages the file came with");
    a.sync_add_ids(ia, 100, 10);
    b.sync_add_ids(ib, 110, 10);
    assert_eq!(a.sync_ids_left(ia), 10);
    a.apply(ia, Edit::DeletePages { pages: vec![0] }).unwrap();
    b.apply(ib, Edit::DeletePages { pages: vec![0] }).unwrap();
    a.take_sync_ops(ia);
    b.take_sync_ops(ib);
    a.undo(ia).unwrap();
    b.undo(ib).unwrap();
    let ins = |ops: &[SyncOp]| ops.iter().find_map(|o| if let SyncOp::Pages(craft_collab_ot::seq::SeqOp::Ins { id, .. }) = o { Some(*id) } else { None });
    let (oa, ob) = (a.take_sync_ops(ia), b.take_sync_ops(ib));
    assert_eq!((ins(&oa), ins(&ob)), (Some(100), Some(110)));
    assert_eq!(a.sync_ids_left(ia), 9);
    assert!(a.sync_max_id(ia) >= 100);
    // A second range is used once the first is gone.
    a.sync_add_ids(ia, 500, 1);
    let back = |a: &mut Session| {
        a.apply(ia, Edit::DeletePages { pages: vec![0] }).unwrap();
        a.take_sync_ops(ia);
        a.undo(ia).unwrap();
    };
    for _ in 0..9 {
        back(&mut a);
        a.take_sync_ops(ia);
    }
    back(&mut a);
    assert_eq!(ins(&a.take_sync_ops(ia)), Some(500));
    assert!(a.sync_take_gap(ia).is_none());
    // Dry: the page still gets an id (no lease gives it), and the side is told to start over from the room.
    back(&mut a);
    assert!(ins(&a.take_sync_ops(ia)).is_some_and(|id| id > 1 << 32));
    assert!(a.sync_take_gap(ia).is_some_and(|w| w.contains("leased ids")));
}

/// The room's saved copy after the first page was deleted: its pages are no longer at the places that name them.
/// The meta carries their ids, so a late joiner names them as the room does and a step for a page lands on it.
#[test]
fn a_copy_saved_after_a_page_was_deleted_names_its_pages_as_the_room_does() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let ia = a.open("p.pdf", None, Arc::new(fixture(3)), None).unwrap();
    a.sync_keys_start(ia).unwrap();
    assert!(a.sync_meta(ia).is_none(), "pages at their places need no meta");
    a.apply(ia, Edit::DeletePages { pages: vec![0] }).unwrap();
    a.take_sync_ops(ia);
    let copy = a.save_bytes(ia).unwrap();
    let meta = a.sync_meta(ia).expect("the pages are not at their places any more");
    assert!(meta.contains("\"pages\":[\"2\",\"3\"]"), "{meta}");
    let join = |meta: Option<&str>| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("p.pdf", None, copy.clone(), None).unwrap();
        s.sync_keys_start_meta(id, FIRST_LEASED_ID + 9000, meta).unwrap();
        (s, id)
    };
    let (mut late, lid) = join(Some(&meta));
    assert!(late.sync_take_gap(lid).is_none());
    // A turns the page that is now first (id 2); the joiner turns the same page.
    a.apply(ia, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let ops = a.take_sync_ops(ia);
    assert_eq!(late.sync_apply(lid, &ops).unwrap(), 1);
    let rot = |s: &Session, id: DocId| {
        let cos = &s.docs.iter().find(|d| d.id == id).unwrap().editor.as_ref().unwrap().cos;
        pdfcraft_model::pages(cos).iter().map(|p| p.dict.get(b"Rotate").and_then(|r| cos.resolve(r).as_int()).unwrap_or(0)).collect::<Vec<_>>()
    };
    assert_eq!(rot(&late, lid), rot(&a, ia));
    assert_eq!(rot(&late, lid), vec![90, 0]);
    // Without the meta the pages are named 1 and 2: the step for page 2 turns the wrong one.
    let (mut blind, bid) = join(None);
    blind.sync_apply(bid, &ops).unwrap();
    assert_ne!(rot(&blind, bid), rot(&a, ia));
    // A meta for another number of pages is reported.
    let (mut other, oid) = join(Some(r#"{"v":1,"lines":{},"pages":["1","2","3"]}"#));
    assert!(other.sync_take_gap(oid).is_some_and(|w| w.starts_with("meta-mismatch")));
}

#[test]
fn the_rooms_saved_copy_leaves_out_the_annotations_the_database_keeps() {
    use pdfcraft_annot::{NewAnnotation, Shape, Style};
    let notes = |s: &Session, id: DocId| s.get(id).unwrap().info.annotations.len();
    let open_as = |actor: &str| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        s.set_open_ownership(Ownership { actor: Some(actor.into()), annot_sync: true, ..Default::default() });
        let id = s.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
        s.sync_keys_start(id).unwrap();
        (s, id)
    };
    let (mut a, ia) = open_as("u1");
    let (mut b, ib) = open_as("u2");
    let shape = Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    a.apply(ia, Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() }))
        .unwrap();
    let mine = a.take_annot_changes(ia).expect("a's annotation goes to the database");
    let theirs: Vec<RemoteAnnot> =
        mine.upserts.iter().map(|u| RemoteAnnot { annot_id: u.annot_id.clone(), author_id: "u1".into(), xfdf: u.xfdf.clone() }).collect();
    b.annots_apply(ib, theirs, vec![]).unwrap();
    assert_eq!((notes(&a, ia), notes(&b, ib)), (1, 1));
    let reopened = |bytes: Arc<Vec<u8>>| {
        let mut s = Session::new();
        let id = s.open("p.pdf", None, bytes, None).unwrap();
        notes(&s, id)
    };
    // A plain save keeps them; the room's copy (the one it takes and the one it rewrites to) does not, on either side.
    assert_eq!(reopened(a.save_bytes(ia).unwrap()), 1);
    assert_eq!(reopened(a.sync_save_bytes(ia).unwrap()), 0, "the actor's own, already in the database");
    assert_eq!(reopened(b.sync_save_bytes(ib).unwrap()), 0, "someone else's, put in from the database");
    // Nothing of the working document changed.
    assert_eq!((notes(&a, ia), notes(&b, ib)), (1, 1));
}

#[test]
fn a_held_back_rewrite_is_refused_and_other_edits_go_through() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(fixture(2)), None).unwrap();
    s.sync_keys_start(id).unwrap();
    s.sync_hold(id, SyncHold::Rewrites("unconfirmed".into()));
    assert!(matches!(s.apply(id, Edit::Sanitize), Err(EditError::Invalid(w)) if w == "unconfirmed"));
    s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    // A rewrite made while nothing was held is refused as an undo or redo too.
    s.sync_hold(id, SyncHold::Nothing);
    s.apply(id, Edit::Sanitize).unwrap();
    assert!(s.sync_take_rewrite(id).is_some());
    s.sync_hold(id, SyncHold::Rewrites("unconfirmed".into()));
    assert!(matches!(s.undo(id), Err(EditError::Invalid(_))), "undoing the rewrite is a rewrite");
    // Everything: no edit at all, not even a rotation.
    s.sync_hold(id, SyncHold::Everything("rewriting".into()));
    assert!(matches!(s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }), Err(EditError::Invalid(w)) if w == "rewriting"));
    s.sync_hold(id, SyncHold::Nothing);
    s.undo(id).unwrap();
}

#[test]
fn a_whole_document_edit_that_takes_annotations_away_deletes_them_in_the_database() {
    use pdfcraft_annot::{NewAnnotation, Shape, Style};
    let open_as = |actor: &str| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        s.set_open_ownership(Ownership { actor: Some(actor.into()), annot_sync: true, ..Default::default() });
        let id = s.open("p.pdf", None, Arc::new(fixture(1)), None).unwrap();
        s.sync_keys_start(id).unwrap();
        (s, id)
    };
    let add = |s: &mut Session, id: DocId, x: f64| {
        let shape = Shape::Rectangle { rect: [x, 20.0, x + 30.0, 60.0] };
        s.apply(id, Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "A".into() }))
            .unwrap();
        s.take_annot_changes(id).unwrap()
    };
    // a is the same user in another tab: what a made comes to b from the database, as someone else's would.
    let (mut a, ia) = open_as("u2");
    let (mut b, ib) = open_as("u2");
    let (mut c, ic) = open_as("u3");
    let theirs = add(&mut a, ia, 20.0);
    let remote = |author: &str| theirs.upserts.iter().map(|u| RemoteAnnot { annot_id: u.annot_id.clone(), author_id: author.into(), xfdf: u.xfdf.clone() }).collect();
    b.annots_apply(ib, remote("u2"), vec![]).unwrap();
    c.annots_apply(ic, remote("u2"), vec![]).unwrap();
    // As alone: another user's comment keeps an edit of the whole document from taking it away.
    assert!(c.apply(ic, Edit::Sanitize).is_err());
    assert!(c.take_annot_changes(ic).is_none_or(|ch| ch.deletes.is_empty()));
    let mine = add(&mut b, ib, 100.0);
    let mut all: Vec<String> = theirs.upserts.iter().chain(&mine.upserts).map(|u| u.annot_id.clone()).collect();
    all.sort();
    // Sanitizing takes every annotation away, the ones that came from the database too: the database loses them all, as when b does it alone.
    b.apply(ib, Edit::Sanitize).unwrap();
    assert_eq!(b.get(ib).unwrap().info.annotations.len(), 0);
    let gone = b.take_annot_changes(ib).expect("the removals go to the database");
    let mut deleted = gone.deletes.clone();
    deleted.sort();
    assert_eq!(deleted, all);
    assert!(gone.upserts.is_empty());
}

/// Alone in a room nothing comes into the undo and redo steps: an undo or redo that hands the others nothing is this
/// side's own (an edit that changed nothing, a move not told as steps), and is not told that someone else had
/// changed it.
#[test]
fn undo_alone_in_a_room_is_never_told_that_someone_else_changed_it() {
    let moved = {
        let mut s = Session::new();
        let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
        let objects = s.get(id).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).collect();
        Edit::MoveObjects { page: 0, objects, offset: [10.0, -5.0] }
    };
    let edits = [
        ("line", Edit::EditTextLine { page: 0, line: 0, text: "ALPHA".into() }),
        ("same line", Edit::EditTextLine { page: 0, line: 0, text: "alpha one two".into() }),
        ("paragraph", Edit::EditTextBlock { page: 0, block: 0, text: LONG_PARA.into(), style: Default::default() }),
        ("added text", Edit::AddText { page: 0, text: AddedText { rect: [40.0, 40.0, 140.0, 60.0], text: "Note".into(), ..Default::default() } }),
        ("moved objects", moved),
        (
            "background",
            Edit::AddBackground {
                pages: vec![0],
                settings: Background { color: [1.0, 0.9, 0.9], opacity: 1.0, ..Background::default() },
                replace: false,
                file: None,
            },
        ),
    ];
    for (what, edit) in edits {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
        s.sync_keys_start_at(id, FIRST_LEASED_ID).unwrap();
        s.apply(id, edit).unwrap();
        let _ = s.take_sync_ops(id);
        s.undo(id).unwrap();
        assert!(!s.sync_take_empty_step(id), "{what}: undo");
        let _ = s.take_sync_ops(id);
        s.redo(id).unwrap();
        assert!(!s.sync_take_empty_step(id), "{what}: redo");
    }
}

#[test]
fn my_undo_of_a_line_someone_wrote_over_later_tells_that_nothing_was_undone() {
    // Two windows: b adds at the end of a line, a then writes the same line (the whole line, b's text with it),
    // and b's undo of it leaves a's line as it is: b is told nothing was undone, and the step is used up.
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 0, text: "alpha one twoB".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "Aalpha one twoB".into() }).unwrap();
    rig.settle();
    let want = all_texts(&rig);
    rig.peers[1].s.undo(i1).unwrap();
    assert!(rig.peers[1].s.sync_take_empty_step(i1));
    assert!(!rig.peers[1].s.sync_take_empty_step(i1), "asked once");
    let ops = rig.peers[1].s.take_sync_ops(i1);
    assert!(ops.is_empty(), "{ops:?}");
    assert_eq!(all_texts(&rig), want);
    assert!(matches!(rig.peers[1].s.undo(i1), Err(EditError::NothingToUndo)));
    // Its redo changes nothing either: told so too, and nothing goes out.
    rig.peers[1].s.redo(i1).unwrap();
    assert!(rig.peers[1].s.sync_take_empty_step(i1), "the redo");
    let ops = rig.peers[1].s.take_sync_ops(i1);
    assert!(ops.is_empty(), "{ops:?}");
    assert_eq!(all_texts(&rig), want);
    // An undo that does take something back is not told so, and still hands out its line.
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA".into() }).unwrap();
    rig.settle();
    rig.peers[1].s.undo(i1).unwrap();
    assert!(!rig.peers[1].s.sync_take_empty_step(i1));
    let ops = rig.peers[1].s.take_sync_ops(i1);
    assert!(line_steps(&ops).iter().any(|(_, t)| t == "beta six"), "{ops:?}");
    // Nor is a redo that puts it back.
    rig.peers[1].client.local_edit(ops);
    rig.settle();
    rig.peers[1].s.redo(i1).unwrap();
    assert!(!rig.peers[1].s.sync_take_empty_step(i1));
}

/// What page 1 draws as one editor sees it: its lines (text, font, place), its own pictures and its added items.
type Whole = (Vec<String>, Vec<(Vec<f64>, String)>, Vec<String>);

/// Page 1 as one editor sees it (see [`Whole`]).
fn page_whole(p: &Peer) -> Whole {
    let d = p.s.get(p.id).unwrap();
    let added = d.added().iter().filter(|a| a.page == 0).map(|a| format!("{:?}", a.content)).collect();
    (page_look(p), page_pictures(p), added)
}

/// Every edit the Select mode makes (moving text, pictures and added items, alone or together; a picture's own box,
/// turn, flip, crop, replacement and delete; an added item resized or deleted) reaches the other editor, and so does its undo:
/// both end the same, with no reset (but for the undo of a picture's delete, which opens the room's copy again).
#[test]
fn select_mode_edits_reach_the_other_editor_and_so_do_their_undos() {
    let note = || Edit::AddText { page: 0, text: AddedText { rect: [150.0, 200.0, 250.0, 220.0], text: "Note".into(), ..Default::default() } };
    let kinds = |p: &Peer, k: &[ObjectKind]| -> Vec<ObjectTarget> {
        p.s.get(p.id).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| k.contains(&t.kind)).collect()
    };
    type Make = Box<dyn Fn(&Peer) -> Edit>;
    let mv = |k: &'static [ObjectKind]| -> Make { Box::new(move |p: &Peer| Edit::MoveObjects { page: 0, objects: kinds(p, k), offset: [10.0, -5.0] }) };
    let one_line: Make = Box::new(move |p: &Peer| Edit::MoveObjects { page: 0, objects: kinds(p, &[ObjectKind::Text])[..1].to_vec(), offset: [0.0, 30.0] });
    let pic = |change: fn() -> ImageEdit| -> Make { Box::new(move |_: &Peer| Edit::EditPageImage { page: 0, index: 1, change: change() }) };
    let added_index = |p: &Peer| p.s.get(p.id).unwrap().added().iter().position(|a| a.page == 0).unwrap();
    let cases: Vec<(&str, Make)> = vec![
        ("text moved", mv(&[ObjectKind::Text])),
        ("one line moved", one_line),
        ("picture moved", mv(&[ObjectKind::Image])),
        ("added item moved", mv(&[ObjectKind::Added])),
        ("all moved", mv(&[ObjectKind::Text, ObjectKind::Image, ObjectKind::Added])),
        ("picture box", pic(|| ImageEdit::Move([100.0, 20.0, 160.0, 70.0]))),
        ("picture turned", pic(|| ImageEdit::Rotate(1))),
        ("picture flipped", pic(|| ImageEdit::Flip { horizontal: true })),
        ("picture cropped", pic(|| ImageEdit::Crop([100.0, 20.0, 120.0, 50.0]))),
        ("picture replaced", pic(|| ImageEdit::Replace { name: "q.png".into(), bytes: quadrant_png() })),
        ("picture deleted", pic(|| ImageEdit::Delete)),
        (
            "added item resized",
            Box::new(move |p: &Peer| {
                let i = added_index(p);
                let a = &p.s.get(p.id).unwrap().added()[i];
                Edit::UpdateContent { page: 0, index: i, content: a.content.with_rect([150.0, 190.0, 290.0, 230.0]) }
            }),
        ),
        ("added item deleted", Box::new(move |p: &Peer| Edit::DeleteContent { page: 0, index: added_index(p) })),
    ];
    let mut bad = Vec::new();
    for (what, make) in &cases {
        let mut rig = Rig::new(2, &picture_fixture());
        let i0 = rig.peers[0].id;
        rig.peers[0].s.apply(i0, note()).unwrap();
        rig.settle();
        let before = page_whole(&rig.peers[0]);
        let edit = make(&rig.peers[0]);
        rig.peers[0].s.apply(i0, edit).unwrap();
        rig.settle();
        let (a, b) = (page_whole(&rig.peers[0]), page_whole(&rig.peers[1]));
        if rig.broken {
            bad.push(format!("{what}: reset ({})", rig.why));
            continue;
        }
        if a == before {
            bad.push(format!("{what}: the edit changed nothing"));
        }
        if a.0 != b.0 || !same_pictures(&a.1, &b.1) || a.2 != b.2 {
            bad.push(format!("{what}: the sides differ\n  0: {a:?}\n  1: {b:?}"));
            continue;
        }
        rig.peers[0].s.undo(i0).unwrap();
        assert!(!rig.peers[0].s.sync_take_empty_step(i0), "{what}: undo");
        rig.settle();
        let (a, b) = (page_whole(&rig.peers[0]), page_whole(&rig.peers[1]));
        if *what == "picture deleted" {
            // A picture that comes back has no name the others know: the room's copy is opened again (see `sync_objs`).
            assert!(rig.broken, "{what}: the undo is told as a reset");
        } else if rig.broken {
            bad.push(format!("{what}: undo reset ({})", rig.why));
        } else if a.0 != b.0 || !same_pictures(&a.1, &b.1) || a.2 != b.2 {
            bad.push(format!("{what}: after the undo the sides differ\n  0: {a:?}\n  1: {b:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A move of text lines while someone else writes on the page: both sides end the same with every line's text kept.
/// When the other writes in another paragraph, the mover's undo, made after that came in, takes the move back (it is
/// not told that nothing was undone). A write in the moved paragraph itself meets the move as a line edit meets a
/// paragraph write: the later one wins that paragraph, and the undo takes back what is left of the move.
#[test]
fn a_move_of_text_lines_amid_someone_elses_writing_converges_and_its_undo_is_a_real_step() {
    for same_paragraph in [false, true] {
        let mut rig = Rig::new(2, &text_fixture());
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 3, text: "SEVEN eight".into() }).unwrap();
        rig.settle();
        let before = page_look(&rig.peers[0]);
        // The first paragraph's text object, or both.
        let text: Vec<ObjectTarget> =
            rig.peers[0].s.get(i0).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
        let objects = if same_paragraph { text } else { text[..1].to_vec() };
        rig.peers[0].s.apply(i0, Edit::MoveObjects { page: 0, objects, offset: [10.0, -5.0] }).unwrap();
        // At the same time the other writes a line of the second paragraph.
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA six".into() }).unwrap();
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]), "same paragraph: {same_paragraph}");
        assert_eq!(page_text(&rig.peers[0]), vec!["alpha one two", "three four five", "BETA six", "SEVEN eight"]);
        assert_ne!(page_look(&rig.peers[0])[0], before[0], "moved");
        if same_paragraph {
            // The line edit is later and wins the second paragraph: it stays where the other had it.
            let place = |l: &String| l.rsplit('|').next().unwrap().split(',').take(2).collect::<String>();
            let places = |v: &[String]| v.iter().map(place).collect::<Vec<_>>();
            assert_eq!(places(&page_look(&rig.peers[0])[2..]), places(&before[2..]));
            // The undo takes back what is left of the move (the first paragraph), and the redo puts only that back.
            let moved = page_look(&rig.peers[0]);
            rig.peers[0].s.undo(i0).unwrap();
            assert!(!rig.peers[0].s.sync_take_empty_step(i0), "the first paragraph is taken back");
            rig.settle();
            assert!(!rig.broken, "{}", rig.why);
            assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
            assert_eq!(page_look(&rig.peers[0])[..2], before[..2]);
            assert_eq!(page_look(&rig.peers[0])[2..], moved[2..]);
            rig.peers[0].s.redo(i0).unwrap();
            assert!(!rig.peers[0].s.sync_take_empty_step(i0));
            rig.settle();
            assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
            assert_eq!(page_look(&rig.peers[0]), moved);
            continue;
        }
        rig.peers[0].s.undo(i0).unwrap();
        assert!(!rig.peers[0].s.sync_take_empty_step(i0), "the move is taken back");
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
        assert_eq!(page_look(&rig.peers[0])[..2], before[..2], "the first paragraph is back where it was");
    }
}


/// A paragraph I wrote that someone then wrote a line of: my undo keeps its step (it is not dropped) and, nothing of
/// mine being left there, is told that nothing was undone, as is its redo. An older step of mine elsewhere on the
/// page still undoes.
#[test]
fn my_undo_of_a_paragraph_someone_wrote_into_later_tells_that_nothing_was_undone() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA one two".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 1, text: "beta six seven eight nine".into(), style: Default::default() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA six".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let want = all_texts(&rig);
    assert_eq!(page_text(&rig.peers[0]), vec!["ALPHA one two", "three four five", "BETA six", "seven eight"]);
    assert!(rig.peers[0].s.sync_take_notices(i0).is_empty(), "no step was dropped");
    rig.peers[0].s.undo(i0).unwrap();
    assert!(rig.peers[0].s.sync_take_empty_step(i0), "the undo");
    assert!(rig.peers[0].s.take_sync_ops(i0).is_empty());
    assert_eq!(all_texts(&rig), want);
    rig.peers[0].s.redo(i0).unwrap();
    assert!(rig.peers[0].s.sync_take_empty_step(i0), "the redo");
    assert!(rig.peers[0].s.take_sync_ops(i0).is_empty());
    assert_eq!(all_texts(&rig), want);
    // The older step: the first line comes back.
    rig.peers[0].s.undo(i0).unwrap();
    rig.peers[0].s.undo(i0).unwrap();
    assert!(!rig.peers[0].s.sync_take_empty_step(i0));
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one two", "three four five", "BETA six", "seven eight"]);
    assert_eq!(page_look(&rig.peers[1]), page_look(&rig.peers[0]));
}

/// The same, on a page where the line before the paragraph is written twice: which of the two it is would be a guess,
/// so the undo state is not written over by guessing; it is dropped (and told), as when its lines are not found. Both
/// sides still end the same.
#[test]
fn a_paragraph_between_lines_written_twice_is_not_guessed_in_my_undo_states() {
    let page = text_fixture_body(
        "BT /F1 12 Tf 20 250 Td (alpha one two) Tj 0 -14 Td (three four five) Tj ET BT /F1 12 Tf 20 150 Td (beta six) Tj 0 -14 Td (seven eight) Tj ET \
         BT /F1 12 Tf 20 80 Td (three four five) Tj ET",
    );
    let mut rig = Rig::new(2, &page);
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let _ = rig.peers[0].s.sync_take_notices(i0);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 1, text: "beta six seven eight nine".into(), style: Default::default() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 2, text: "BETA six".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one two", "three four five", "BETA six", "seven eight", "three four five"]);
    assert_eq!(rig.peers[0].s.sync_take_notices(i0), [crate::UNDO_DROPPED]);
    assert!(matches!(rig.peers[0].s.undo(i0), Err(EditError::NothingToUndo)));
}

/// A list paragraph (a, b, c, d) I take a line out of; then someone writes the next line (c). My undo state holds
/// a, b, c, d: the one line they wrote is not where b and c both were. Their line is not written over my two (which
/// would take b out of my undo without a word): my undo brings b back, or the state is dropped and that is told.
#[test]
fn my_undo_of_a_line_taken_out_of_a_list_is_not_lost_when_someone_writes_the_next_line() {
    let page = text_fixture_body(
        "BT /F1 12 Tf 20 250 Td (alpha one) Tj 0 -14 Td (beta two) Tj 0 -14 Td (gamma three) Tj 0 -14 Td (delta four) Tj ET \
         BT /F1 12 Tf 20 120 Td (other words) Tj ET",
    );
    let mut rig = Rig::new(2, &page);
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let _ = rig.peers[0].s.sync_take_notices(i0);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: "alpha one\ngamma three\ndelta four".into(), style: Default::default() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one", "gamma three", "delta four", "other words"]);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 1, text: "GAMMA three".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_text(&rig.peers[0]), vec!["alpha one", "GAMMA three", "delta four", "other words"]);
    if rig.peers[0].s.sync_take_notices(i0) == [crate::UNDO_DROPPED] {
        assert!(matches!(rig.peers[0].s.undo(i0), Err(EditError::NothingToUndo)), "the state is dropped and told");
    } else {
        rig.peers[0].s.undo(i0).unwrap();
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        assert!(page_text(&rig.peers[0]).iter().any(|t| t == "beta two"), "the line I took out comes back: {:?}", page_text(&rig.peers[0]));
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    }
}

/// Timing, not a check: what receiving a move of all the text of a large page costs (one paragraph write per
/// paragraph moved), with and without undo states of the receiver's own on that page. Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn time_receiving_a_move_of_all_the_text_of_a_page() {
    let only = std::env::var("PAGES").ok().and_then(|v| v.parse::<usize>().ok());
    let cases = [0, 299, 999, 1999, 9999].into_iter().filter(|b| only.is_none_or(|o| o == b + 1));
    for (blank, (paras, history)) in cases.flat_map(|b| [(20, 0), (20, 10), (40, 0), (40, 10), (80, 0), (80, 10)].map(|c| (b, c))) {
        let lines = paras * 2;
        let mut rig = Rig::new(2, &paragraphs_fixture_after(blank, paras));
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        let page = blank;
        for i in 0..history {
            rig.peers[1].s.apply(i1, Edit::EditTextLine { page, line: i % lines, text: format!("mine {i}") }).unwrap();
        }
        rig.settle();
        let text: Vec<ObjectTarget> =
            rig.peers[0].s.get(i0).unwrap().editable_objects(page).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
        let moved = text.len();
        rig.peers[0].s.apply(i0, Edit::MoveObjects { page, objects: text, offset: [3.0, -2.0] }).unwrap();
        let ops = rig.peers[0].s.take_sync_ops(i0);
        let (reads, walks) = (crate::sync_lines::READS.with(|c| c.get()), pdfcraft_model::page_walks());
        let t = std::time::Instant::now();
        rig.peers[1].s.sync_apply(i1, &ops).unwrap();
        let took = t.elapsed();
        let (reads, walks) = (crate::sync_lines::READS.with(|c| c.get()) - reads, pdfcraft_model::page_walks() - walks);
        let look = |p: usize| {
            let d = rig.peers[p].s.docs.iter().find(|d| d.id == rig.peers[p].id).unwrap();
            pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, page).unwrap().into_iter().map(|l| format!("{} | {:?}", l.text, l.origin_xy())).collect::<Vec<_>>()
        };
        assert_eq!(look(0), look(1));
        let notices = rig.peers[1].s.sync_take_notices(i1);
        let mut kept = 0;
        while rig.peers[1].s.undo(i1).is_ok() {
            kept += 1;
        }
        eprintln!("{} pages, {paras} paragraphs, {history} undo states: {moved} objects, {} ops, {reads} page reads, {walks} page-tree walks, received in {took:?}; notices {notices:?}, undo steps left {kept}", blank + 1, ops.len());
    }
}

/// A move of the text of the last page of a long document (more pages than the document keeps of the file's objects:
/// they are read anew after a walk of the tree) walks the page tree once for every write and undo state of it.
#[test]
fn a_move_on_the_last_page_of_a_long_document_walks_its_page_tree_once() {
    for blank in [1999, 9999] {
        let mut rig = Rig::new(2, &paragraphs_fixture_after(blank, 20));
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        let page = blank;
        for i in 0..3 {
            rig.peers[1].s.apply(i1, Edit::EditTextLine { page, line: 39 - i, text: format!("mine {i}") }).unwrap();
        }
        rig.settle();
        let text: Vec<ObjectTarget> =
            rig.peers[0].s.get(i0).unwrap().editable_objects(page).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
        rig.peers[0].s.apply(i0, Edit::MoveObjects { page, objects: text[..17].to_vec(), offset: [3.0, -2.0] }).unwrap();
        let ops = rig.peers[0].s.take_sync_ops(i0);
        assert_eq!(ops.len(), 17);
        let walks = pdfcraft_model::page_walks();
        rig.peers[1].s.sync_apply(i1, &ops).unwrap();
        assert_eq!(pdfcraft_model::page_walks() - walks, 1, "{} pages", blank + 1);
        // (Older states past the budget may be dropped and told; the nearest takes every write.)
        rig.peers[1].s.undo(i1).unwrap();
        rig.settle();
        assert!(!rig.broken, "{}", rig.why);
        // My last edit is undone on both sides; the one before stays.
        let text = |p: &Peer| {
            let d = p.s.docs.iter().find(|d| d.id == p.id).unwrap();
            pdfcraft_edit::text_lines(&d.editor.as_ref().unwrap().cos, page).unwrap().into_iter().map(|l| l.text).collect::<Vec<_>>()
        };
        let got = text(&rig.peers[0]);
        assert!(got.iter().any(|l| l == "jumps over the lazy dog 18") && got.iter().any(|l| l == "mine 1"), "{got:?}");
        assert_eq!(got, text(&rig.peers[1]));
    }
}

/// One tall page of `paras` paragraphs of two lines each, a blank line apart.
fn paragraphs_fixture(paras: usize) -> Vec<u8> {
    paragraphs_fixture_after(0, paras)
}

/// [`paragraphs_fixture`]'s page after `blank` pages without text (the page is the last).
fn paragraphs_fixture_after(blank: usize, paras: usize) -> Vec<u8> {
    let top = 40 + paras * 60;
    let body: String = (0..paras)
        .map(|p| format!("BT /F1 10 Tf 40 {} Td (paragraph {p} the quick brown fox) Tj 0 -12 Td (jumps over the lazy dog {p}) Tj ET\n", top - p * 60))
        .collect();
    let kids: String = (0..blank).map(|b| format!("{} 0 R ", 6 + b)).chain(std::iter::once("4 0 R".to_string())).collect();
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} /MediaBox [0 0 600 {}] >>", blank + 1, top + 40).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
    ];
    objs.extend((0..blank).map(|_| b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_vec()));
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
    out
}

/// A move of every paragraph of a page comes as one paragraph write each; the side that receives it reads the page
/// once for all of them, not once each, and writes its undo states within one budget for the whole change (not one
/// per write): the nearest state takes every write, older ones past the budget are dropped and that is told.
#[test]
fn a_move_of_many_paragraphs_is_received_with_one_page_read_and_one_budget() {
    let mut rig = Rig::new(3, &paragraphs_fixture(20));
    let (i0, i1, i2) = (rig.peers[0].id, rig.peers[1].id, rig.peers[2].id);
    for i in 0..30 {
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: (i * 3) % 40, text: format!("mine {i}") }).unwrap();
    }
    rig.settle();
    let _ = rig.peers[1].s.sync_take_notices(i1);
    let text: Vec<ObjectTarget> =
        rig.peers[0].s.get(i0).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
    assert_eq!(text.len(), 20);
    rig.peers[0].s.apply(i0, Edit::MoveObjects { page: 0, objects: text, offset: [3.0, -2.0] }).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    assert_eq!(ops.len(), 20, "one write a paragraph");
    // Without undo states: the page is read once after the writes (and once before if the side has changes of its
    // own), not once a write.
    let reads = crate::sync_lines::READS.with(|c| c.get());
    rig.peers[2].s.sync_apply(i2, &ops).unwrap();
    let reads = crate::sync_lines::READS.with(|c| c.get()) - reads;
    assert!((1..=2).contains(&reads), "{reads}");
    // With them: one budget for the change. A state costs 20 writes of a 40-line page here (about 20 ms of the
    // 50): the nearest and one more are written, the third is dropped with the older ones.
    let puts = crate::sync_lines::STATE_PUTS.with(|c| c.get());
    rig.peers[1].s.sync_apply(i1, &ops).unwrap();
    assert_eq!(crate::sync_lines::STATE_PUTS.with(|c| c.get()) - puts, 3);
    assert_eq!(rig.peers[1].s.sync_take_notices(i1), [crate::UNDO_DROPPED]);
    for p in 1..3 {
        assert_eq!(page_look_of(&rig.peers[0].s, i0), page_look_of(&rig.peers[p].s, rig.peers[p].id));
    }
    let mut kept = 0;
    while rig.peers[1].s.undo(i1).is_ok() {
        kept += 1;
    }
    // (The nearest at least; the second only if its lines are found there.)
    assert!((1..=2).contains(&kept), "{kept}");
}

/// [`my_undo_of_a_paragraph_someone_wrote_into_later_tells_that_nothing_was_undone`] at the top of the page: the
/// paragraph has no line before it, the state's lines from its first on are the ones written over.
#[test]
fn my_undo_of_the_first_paragraph_someone_wrote_into_later_tells_that_nothing_was_undone() {
    let mut rig = Rig::new(2, &text_fixture());
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[0].s.apply(i0, Edit::EditTextLine { page: 0, line: 3, text: "SEVEN eight".into() }).unwrap();
    rig.settle();
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 0, text: "alpha one two three four five six".into(), style: Default::default() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 0, text: "ALPHA one two".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    let want = all_texts(&rig);
    assert_eq!(want[0][0], "ALPHA one two");
    assert!(rig.peers[0].s.sync_take_notices(i0).is_empty(), "no step was dropped");
    rig.peers[0].s.undo(i0).unwrap();
    assert!(rig.peers[0].s.sync_take_empty_step(i0), "nothing of mine is left in the paragraph");
    assert_eq!(all_texts(&rig), want);
    // The older step: the last line comes back.
    rig.peers[0].s.undo(i0).unwrap();
    assert!(!rig.peers[0].s.sync_take_empty_step(i0));
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_text(&rig.peers[0]).last().unwrap(), "seven eight");
    assert_eq!(page_look(&rig.peers[1]), page_look(&rig.peers[0]));
}

/// The neighbour after my paragraph is written like a line my undo state still has inside the paragraph: paired
/// by text in order, it would be taken for that line, and the other's write would go over only part of my old
/// paragraph in the state (its other lines staying, so my undo would bring back a mix). The neighbour's text being
/// on the state's page twice, the state is not guessed at: it is dropped, and that is told.
#[test]
fn a_neighbour_written_like_a_line_of_my_old_paragraph_is_not_guessed_in_my_undo_states() {
    let page = text_fixture_body(
        "BT /F1 12 Tf 20 270 Td (alpha) Tj ET \
         BT /F1 12 Tf 20 220 Td (q one) Tj 0 -14 Td (dup line) Tj 0 -14 Td (q two) Tj ET \
         BT /F1 12 Tf 20 120 Td (dup line) Tj ET BT /F1 12 Tf 20 60 Td (zed) Tj ET",
    );
    let mut rig = Rig::new(2, &page);
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    let _ = rig.peers[0].s.sync_take_notices(i0);
    rig.peers[0].s.apply(i0, Edit::EditTextBlock { page: 0, block: 1, text: "new one\nnew two".into(), style: Default::default() }).unwrap();
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 1, text: "Q ONE".into() }).unwrap();
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    assert_eq!(rig.peers[0].s.sync_take_notices(i0), [crate::UNDO_DROPPED], "{:?}", page_text(&rig.peers[0]));
    assert!(matches!(rig.peers[0].s.undo(i0), Err(EditError::NothingToUndo)));
}

/// Two paragraphs moved (one write each, applied together on the other side) while someone else rewrites one of
/// them with more lines: everyone ends with the same page, and the undo states of both stay usable.
#[test]
fn a_move_of_paragraphs_meets_a_rewrite_of_one_of_them_with_more_lines() {
    for which in 0..3 {
        let mut rig = Rig::new(2, &paragraphs_fixture(3));
        let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
        let text: Vec<ObjectTarget> =
            rig.peers[0].s.get(i0).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
        assert_eq!(text.len(), 3);
        rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 5, text: "mine".into() }).unwrap();
        rig.settle();
        rig.peers[0].s.apply(i0, Edit::MoveObjects { page: 0, objects: text[..2].to_vec(), offset: [4.0, -3.0] }).unwrap();
        rig.peers[1]
            .s
            .apply(i1, Edit::EditTextBlock { page: 0, block: which, text: "one\ntwo\nthree\nfour".into(), style: Default::default() })
            .unwrap();
        rig.settle();
        assert!(!rig.broken, "{which}: {}", rig.why);
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]), "{which}");
        for p in 0..2 {
            let id = rig.peers[p].id;
            while rig.peers[p].s.undo(id).is_ok() {
                rig.settle();
                assert!(!rig.broken, "{which} undo {p}: {}", rig.why);
            }
        }
        rig.settle();
        assert!(!rig.broken, "{which}: {}", rig.why);
        assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]), "{which} after undo");
    }
}

/// A move whose first paragraph comes out otherwise than its rows say (here two rows drawn on one baseline, read as
/// one line): the lines the later writes of the same message were aimed at have shifted. That is a resync, as when
/// the writes come one by one; an undo state of the receiver's is not written on lines read from the shifted page
/// (they are not the lines the writes were aimed at): it is dropped. (My edit is in the last paragraph: the state
/// then reads otherwise than the page all along. One that the first write made the same as the page goes on the same.)
#[test]
fn a_move_whose_first_paragraph_comes_out_otherwise_drops_my_undo_state_and_resyncs() {
    let mine = 5;
    let mut rig = Rig::new(2, &paragraphs_fixture(3));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: mine, text: "mine".into() }).unwrap();
    rig.settle();
    let _ = rig.peers[1].s.sync_take_notices(i1);
    let text: Vec<ObjectTarget> =
        rig.peers[0].s.get(i0).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
    rig.peers[0].s.apply(i0, Edit::MoveObjects { page: 0, objects: text, offset: [3.0, -2.0] }).unwrap();
    let mut ops = rig.peers[0].s.take_sync_ops(i0);
    assert_eq!(ops.len(), 3);
    // The first paragraph's second row on the first row's baseline, further right.
    let SyncOp::Text(crate::sync_lines::TextOp::Para { runs, .. }) = &mut ops[0] else { panic!("{:?}", ops[0]) };
    let hex = |b: &str| b.bytes().map(|x| format!("{x:02x}")).collect::<String>();
    let (from, to) = (hex(" 208 Tm"), hex(" 220 Tm"));
    assert!(runs[1][0].body.contains(&from));
    runs[1][0].body = runs[1][0].body.replace(&format!("{}{}", hex(" 43"), from), &format!("{}{}", hex(" 196"), to));
    let got = rig.peers[1].s.sync_apply(i1, &ops);
    assert!(matches!(&got, Err(EditError::Invalid(m)) if m.starts_with("resync")), "{mine}: {got:?}");
    assert_eq!(rig.peers[1].s.sync_take_notices(i1), [crate::UNDO_DROPPED], "{mine}");
}


/// Two paragraphs rewritten with more lines and taken together are two paragraph writes with their runs on one page.
/// Put back after a reset (the side's own steps, see `sync_reapply`), the second goes where the first left its lines:
/// the page comes out as the person wrote it, and the steps go out again.
#[test]
fn two_paragraph_rewrites_with_more_lines_put_back_after_a_reset_come_out_as_written() {
    let mut a = Session::new().with_clock(|| 1_700_000_000);
    let mut b = Session::new().with_clock(|| 1_700_000_000);
    let ai = a.open("p.pdf", None, Arc::new(paragraphs_fixture(3)), None).unwrap();
    let bi = b.open("p.pdf", None, Arc::new(paragraphs_fixture(3)), None).unwrap();
    a.sync_keys_start_at(ai, FIRST_LEASED_ID).unwrap();
    b.sync_keys_start_at(bi, FIRST_LEASED_ID + 1000).unwrap();
    b.apply(bi, Edit::EditTextBlock { page: 0, block: 0, text: "a one\na two\na three".into(), style: Default::default() }).unwrap();
    b.apply(bi, Edit::EditTextBlock { page: 0, block: 1, text: "b one\nb two\nb three".into(), style: Default::default() }).unwrap();
    let want = look_at(&b, bi);
    let pending = b.take_sync_ops(bi);
    let paras = pending.iter().filter(|o| matches!(o, SyncOp::Text(crate::sync_lines::TextOp::Para { runs, lines, .. }) if runs.len() == lines.len() && lines.len() == 3)).count();
    assert_eq!(paras, 2, "{pending:?}");
    // The room's copy is the file as it was (B's steps never came in).
    let copy = a.save_bytes(ai).unwrap();
    b.reload(bi, copy).unwrap();
    b.sync_keys_start_meta(bi, FIRST_LEASED_ID + 1100, a.sync_meta(ai).as_deref()).unwrap();
    assert_eq!(b.sync_reapply(bi, &pending).unwrap(), pending.len());
    assert_eq!(look_at(&b, bi), want);
    let again = b.take_sync_ops(bi);
    a.sync_apply(ai, &again).unwrap();
    assert_eq!(look_at(&a, ai), want);
}


/// [`a_move_of_many_paragraphs_is_received_with_one_page_read_and_one_budget`] when my undo state is not the page
/// the writes make (my edit is in a paragraph not moved): the state is read and written once a write, on the page's
/// lines as each write before left them (read once each, from the page as it was with those writes put in again).
/// What that costs, pinned: about two page reads a write.
#[test]
fn a_move_of_paragraphs_around_my_edit_reads_my_state_once_a_write() {
    let mut rig = Rig::new(2, &paragraphs_fixture(20));
    let (i0, i1) = (rig.peers[0].id, rig.peers[1].id);
    rig.peers[1].s.apply(i1, Edit::EditTextLine { page: 0, line: 39, text: "mine".into() }).unwrap();
    rig.settle();
    let text: Vec<ObjectTarget> =
        rig.peers[0].s.get(i0).unwrap().editable_objects(0).unwrap().iter().map(|o| o.target).filter(|t| t.kind == ObjectKind::Text).collect();
    assert_eq!(text.len(), 20);
    rig.peers[0].s.apply(i0, Edit::MoveObjects { page: 0, objects: text[..19].to_vec(), offset: [3.0, -2.0] }).unwrap();
    let ops = rig.peers[0].s.take_sync_ops(i0);
    assert_eq!(ops.len(), 19);
    let reads = crate::sync_lines::READS.with(|c| c.get());
    let t = std::time::Instant::now();
    rig.peers[1].s.sync_apply(i1, &ops).unwrap();
    let took = t.elapsed();
    let reads = crate::sync_lines::READS.with(|c| c.get()) - reads;
    eprintln!("{} writes around my edit: {reads} page reads, {took:?}", ops.len());
    // The state once a write, the page as each write before left it once (not before the first), the page after.
    assert_eq!(reads, 19 + 18 + 1);
    assert!(rig.peers[1].s.sync_take_notices(i1).is_empty());
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
    // My edit is still mine to undo; the moved paragraphs stay where they were moved.
    rig.peers[1].s.undo(i1).unwrap();
    assert!(!rig.peers[1].s.sync_take_empty_step(i1));
    rig.settle();
    assert!(!rig.broken, "{}", rig.why);
    assert_eq!(page_text(&rig.peers[0]).last().unwrap(), "jumps over the lazy dog 19");
    assert_eq!(page_look(&rig.peers[0]), page_look(&rig.peers[1]));
}

/// The ops as the host carries them: JSON read into JavaScript numbers (doubles) and written out again, as the web
/// build does (`js_sys::JSON::parse` of what it posts) and the host and server do. A whole number past 2^53 keeps
/// only the double's closest value, written as JavaScript writes it.
fn through_js(ops: &[SyncOp]) -> Vec<SyncOp> {
    fn round(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Number(n) => {
                if let Some(u) = n.as_u64().filter(|u| *u > 1 << 53) {
                    // Rust writes a double as JavaScript does: the shortest digits that read back the same, then zeros.
                    *v = serde_json::Value::from(format!("{}", u as f64).parse::<u64>().unwrap());
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(round),
            serde_json::Value::Object(o) => o.values_mut().for_each(round),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(ops).unwrap();
    round(&mut v);
    serde_json::from_value(v).unwrap()
}

/// #190 resync: a paragraph written a second time names the lines the first write made (`line_id`, bit 63 set),
/// numbers past what a double holds exactly. Through the host they reached the other side rounded and found no
/// lines there ("text step Para { old: [9223372036…000, …] } finds no such line"): a resync each time.
#[test]
fn a_paragraph_written_twice_reaches_the_other_side_through_the_host() {
    let open = |k: u64| {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("p.pdf", None, Arc::new(text_fixture()), None).unwrap();
        s.sync_keys_start_at(id, FIRST_LEASED_ID + k * 1000).unwrap();
        (s, id)
    };
    let ((mut a, ai), (mut b, bi)) = (open(0), open(1));
    for k in 0..2 {
        a.apply(ai, Edit::EditTextBlock { page: 0, block: 0, text: format!("{LONG_PARA} {k}"), style: Default::default() }).unwrap();
        let ops = a.take_sync_ops(ai);
        if k == 1 {
            let ids: Vec<u64> = ops
                .iter()
                .filter_map(|o| if let SyncOp::Text(crate::sync_lines::TextOp::Para { old, .. }) = o { Some(old.clone()) } else { None })
                .flatten()
                .collect();
            assert!(ids.iter().any(|i| *i > 1 << 53), "the second write names the first one's lines: {ids:?}");
        }
        for (h, bytes) in a.take_sync_blobs(ai) {
            b.sync_blob_put(bi, &h, bytes.to_vec()).unwrap();
        }
        let applied = b.sync_apply(bi, &through_js(&ops));
        assert!(applied.is_ok() && b.sync_take_gap(bi).is_none(), "write {k}: {applied:?}");
        let text = |s: &Session, id: DocId| -> Vec<String> {
            pdfcraft_edit::text_lines(&s.get(id).unwrap().editor.as_ref().unwrap().cos, 0).unwrap().into_iter().map(|l| l.text).collect()
        };
        assert_eq!(text(&b, bi), text(&a, ai), "write {k}");
    }
}

/// #190 resync: a line id past 2^53 goes as a decimal string (a JavaScript number would round it), a smaller one as
/// a number, as before; both are read either way, so a change written by an earlier build still reads.
#[test]
fn big_line_ids_go_as_strings_and_numbers_still_read() {
    use crate::sync_lines::{TextOp, line_id};
    let big = line_id(5, 1);
    let ops = vec![
        TextOp::Line { page: 1, id: big, text: "a".into(), ctx: vec![], seed: 9, ctx_at: vec![], runs: vec![], ctx_runs: vec![] },
        TextOp::Para { page: 1, old: vec![big, 3], seed: big, lines: vec!["b".into()], at: vec![], runs: vec![] },
        TextOp::Drop { page: 1, ids: vec![4, big] },
    ];
    let v = serde_json::to_value(&ops).unwrap();
    let s = big.to_string();
    assert_eq!(v[0]["id"], serde_json::json!(s));
    assert_eq!(v[0]["seed"], serde_json::json!(9));
    assert_eq!(v[1]["old"], serde_json::json!([s, 3]));
    assert_eq!(v[1]["seed"], serde_json::json!(s));
    assert_eq!(v[2]["ids"], serde_json::json!([4, s]));
    assert_eq!(serde_json::from_value::<Vec<TextOp>>(v).unwrap(), ops, "strings read back");
    // The edge: 2^53 - 1 is the largest whole number a double holds exactly, 2^53 is not.
    let (safe, past) = ((1u64 << 53) - 1, 1u64 << 53);
    let edge = vec![TextOp::Para { page: 1, old: vec![safe, past], seed: past, lines: vec![], at: vec![], runs: vec![] }];
    let line = vec![TextOp::Line { page: 1, id: safe, text: "a".into(), ctx: vec![], seed: past, ctx_at: vec![], runs: vec![], ctx_runs: vec![] }];
    let (v, w) = (serde_json::to_value(&edge).unwrap(), serde_json::to_value(&line).unwrap());
    assert_eq!(v[0]["old"], serde_json::json!([safe, past.to_string()]));
    assert_eq!(v[0]["seed"], serde_json::json!(past.to_string()));
    assert_eq!((&w[0]["id"], &w[0]["seed"]), (&serde_json::json!(safe), &serde_json::json!(past.to_string())), "a line's seed too");
    assert_eq!(serde_json::from_value::<Vec<TextOp>>(v).unwrap(), edge);
    assert_eq!(serde_json::from_value::<Vec<TextOp>>(w).unwrap(), line);
    // An earlier build's change: every id a number.
    let earlier = serde_json::json!([
        { "k": "Line", "page": 1, "id": 7, "text": "a", "ctx": [], "seed": 9 },
        { "k": "Para", "page": 1, "old": [7, 8], "seed": 9, "lines": ["b"] },
        { "k": "Drop", "page": 1, "ids": [4] },
    ]);
    let read: Vec<TextOp> = serde_json::from_value(earlier).unwrap();
    assert!(matches!(&read[1], TextOp::Para { old, seed: 9, .. } if old == &[7, 8]), "{read:?}");
    assert!(serde_json::from_value::<TextOp>(serde_json::json!({ "k": "Drop", "page": 1, "ids": ["x"] })).is_err(), "not a number");
    assert!(serde_json::from_value::<TextOp>(serde_json::json!({ "k": "Drop", "page": 1, "ids": [-1] })).is_err());
}
