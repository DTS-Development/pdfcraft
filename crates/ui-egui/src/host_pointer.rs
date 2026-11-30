//! Telling the embedding page where the pointer is on a page and where a page was clicked (web
//! `pdfcraft:pointer-coords`, answered with `pdfcraft:pointer-moved` and `pdfcraft:page-clicked`), so it can
//! show the place and stamp there with `stamp-place`: pages count from 0 and points are on the page as shown
//! (top-left origin, upright whatever the page's `/Rotate`, the crop box's corner at 0, 0), the same as `stamp-place`.
//! Off until the host turns it on.

use crate::PdfCraftApp;
use crate::host_view::{PagePoint, ViewEvent};

/// What the host asked with `pointer-coords`, and the place last told.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PointerCoords {
    pub enabled: bool,
    /// Also write the place next to the pointer in the editor.
    pub show: bool,
    /// The document and place last told (`Some(None)`: off every page); `None` when nothing was told yet.
    pub sent: Option<Option<(pdfcraft_engine::DocId, PagePoint)>>,
}

impl PdfCraftApp {
    /// Once a frame, after the pages were drawn: tell the host where the pointer went and the click this frame.
    /// The canvas leaves them on the view each frame it draws the pages, so one taken here is never told twice, and
    /// a frame that drew no pages (a dialog's, another mode's) reads as off the page.
    pub(crate) fn host_pointer_tick(&mut self) {
        let active = self.active_ids();
        let mut taken = (None, None);
        for (i, view) in self.views.iter_mut().enumerate() {
            let here = (view.pointer_at.take(), view.page_click.take());
            if active.is_some_and(|(a, _)| a == i) {
                taken = here;
            }
        }
        if !self.pointer_coords.enabled {
            return;
        }
        let Some(report) = self.host_view.as_ref() else { return };
        let point = |(page, [x, y]): (usize, [f32; 2])| PagePoint { page, x: f64::from(x), y: f64::from(y) };
        let (at, click) = (taken.0.map(point), taken.1.map(point));
        let now = active.and_then(|(_, doc)| at.map(|p| (doc, p)));
        if self.pointer_coords.sent != Some(now) {
            self.pointer_coords.sent = Some(now);
            report(&ViewEvent::PointerMoved { at: now.map(|(_, p)| p) });
        }
        if let Some(at) = click {
            report(&ViewEvent::PageClicked { at });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use egui::{Pos2, Rect, pos2, vec2};
    use egui_kittest::Harness;

    use crate::host_view::{PagePoint, Seq, ViewCommand, ViewEvent};
    use crate::{PdfCraftApp, StampCommand};

    type Events = Rc<RefCell<Vec<ViewEvent>>>;

    /// Pages of 200 x 300 pt with a crop box inside the media box ([20 30 180 260]), turned by `rotations`.
    fn pdf_turned(rotations: &[u16]) -> Vec<u8> {
        let n = rotations.len();
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
        let mut objects = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" "))];
        objects.extend(
            rotations.iter().map(|r| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /CropBox [20 30 180 260] /Rotate {r} >>")),
        );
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
        enc.write_header().unwrap().write_image_data(&[255u8; 16]).unwrap();
        out
    }

    fn app(rotations: &[u16]) -> (Harness<'static, PdfCraftApp>, Events) {
        let events: Events = Rc::default();
        let sink = events.clone();
        let bytes = pdf_turned(rotations);
        let mut h = Harness::builder().with_size(vec2(1000.0, 700.0)).build_eframe(move |_| {
            let mut app = PdfCraftApp::new();
            app.open_bytes("a.pdf", None, bytes).unwrap();
            app.host_view = Some(Box::new(move |e| {
                if matches!(e, ViewEvent::PointerMoved { .. } | ViewEvent::PageClicked { .. }) {
                    sink.borrow_mut().push(e.clone());
                }
            }));
            app
        });
        h.run_steps(4);
        (h, events)
    }

    fn view(h: &mut Harness<'static, PdfCraftApp>, c: ViewCommand) {
        h.state().view_inbox.lock().unwrap().push(c);
        h.run_steps(3);
    }

    fn turn_on(h: &mut Harness<'static, PdfCraftApp>, enabled: bool) {
        view(h, ViewCommand::PointerCoords { enabled, show: false });
    }

    fn goto(h: &mut Harness<'static, PdfCraftApp>, page: usize) {
        view(h, ViewCommand::Goto { id: "g".into(), page, rect: None, seq: Seq::default() });
        h.run_steps(3);
    }

    fn page_rect(h: &Harness<'static, PdfCraftApp>, page: usize) -> Rect {
        h.state().views[0].page_screen_rect(page).expect("the page is on screen")
    }

    /// Hover `p` and return the place the host was told last.
    fn hover(h: &mut Harness<'static, PdfCraftApp>, ev: &Events, p: Pos2) -> Option<PagePoint> {
        h.hover_at(p);
        h.run_steps(2);
        match ev.borrow().iter().rev().find(|e| matches!(e, ViewEvent::PointerMoved { .. })) {
            Some(ViewEvent::PointerMoved { at }) => *at,
            _ => panic!("nothing told: {:?}", ev.borrow()),
        }
    }

    /// Stamp at `at` with `stamp-place` and return the stamp's rectangle on screen.
    fn stamp_at(h: &mut Harness<'static, PdfCraftApp>, at: PagePoint) -> Rect {
        let before: Vec<[f32; 4]> =
            h.state().session.get(h.state().active_ids().unwrap().1).unwrap().info.annotations.iter().map(|a| a.rect).collect();
        h.state().stamp_inbox.lock().unwrap().push(StampCommand::Place {
            id: "s".into(),
            page: at.page,
            x: at.x,
            y: at.y,
            size: Some((20.0, 10.0)),
            name: "Approved".into(),
            bytes: png(),
            meta: String::new(),
        });
        h.run_steps(3);
        let state = h.state();
        let info = &state.session.get(state.active_ids().unwrap().1).unwrap().info;
        assert_eq!(info.annotations.len(), before.len() + 1, "stamped");
        let stamp = info.annotations.iter().find(|a| a.page == at.page && !before.contains(&a.rect)).expect("the new stamp");
        state.views[0].page_xform(at.page).unwrap().user_rect(info, at.page, stamp.rect)
    }

    /// The corner of a stamp's screen rectangle that is its top-left corner on the page as shown, with the view turned by `turn`.
    fn shown_top_left(r: Rect, turn: u16) -> Pos2 {
        match turn {
            90 => pos2(r.max.x, r.min.y),
            180 => r.max,
            270 => pos2(r.min.x, r.max.y),
            _ => r.min,
        }
    }

    /// The place told under the pointer is where `stamp-place` puts a stamp's top-left corner: on pages turned by
    /// `/Rotate` 0, 90, 180 and 270 with a crop box, with the view turned, and at another zoom.
    #[test]
    fn the_place_told_is_where_stamp_place_puts_the_stamp() {
        let (mut h, ev) = app(&[0, 90, 180, 270]);
        turn_on(&mut h, true);
        for turn in [0u16, 90] {
            if turn == 90 {
                h.state_mut().views[0].rotate_view(true);
                h.run_steps(3);
            }
            for page in 0..4 {
                goto(&mut h, page);
                let r = page_rect(&h, page);
                let p = r.min + vec2(r.width() * 0.3, r.height() * 0.35);
                let at = hover(&mut h, &ev, p).expect("on the page");
                assert_eq!(at.page, page);
                let shown = h.state().session.get(h.state().active_ids().unwrap().1).unwrap().info.pages[page].clone();
                assert!(at.x > 0.0 && at.y > 0.0 && at.x < f64::from(shown.width) && at.y < f64::from(shown.height), "{at:?} on {shown:?}");
                let stamp = stamp_at(&mut h, at);
                let corner = shown_top_left(stamp, turn);
                assert!(corner.distance(p) <= 1.0, "page {page} view turned {turn}: stamp corner {corner:?}, pointer {p:?}");
            }
        }
        // Zoomed in, the same place on the page reads the same points.
        goto(&mut h, 1);
        let r = page_rect(&h, 1);
        let p = r.min + vec2(r.width() * 0.5, r.height() * 0.5);
        let before = hover(&mut h, &ev, p).unwrap();
        let zoom = h.state().views[0].zoom;
        h.state_mut().views[0].set_zoom(zoom * 1.5);
        goto(&mut h, 1);
        let stamp = stamp_at(&mut h, before);
        let after = hover(&mut h, &ev, shown_top_left(stamp, 90)).unwrap();
        assert_eq!(after.page, 1);
        assert!((after.x - before.x).abs() <= 1.0 && (after.y - before.y).abs() <= 1.0, "{before:?} then {after:?}");
    }

    /// Off (the default), nothing is told; on, a place once for each change, `None` off the page; off again, nothing;
    /// on again, the place at once.
    #[test]
    fn the_place_is_told_only_while_on_and_only_when_it_changes() {
        let (mut h, ev) = app(&[0, 0]);
        let r = page_rect(&h, 0);
        let on_page = r.center();
        h.hover_at(on_page);
        h.run_steps(2);
        h.event(egui::Event::PointerButton { pos: on_page, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.event(egui::Event::PointerButton { pos: on_page, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run_steps(2);
        assert!(ev.borrow().is_empty(), "off by default: {:?}", ev.borrow());

        turn_on(&mut h, true);
        assert!(matches!(ev.borrow().as_slice(), [ViewEvent::PointerMoved { at: Some(PagePoint { page: 0, .. }) }]), "{:?}", ev.borrow());
        h.run_steps(4);
        assert_eq!(ev.borrow().len(), 1, "no change, nothing more");
        // Beside the page (the pasteboard), then still there: one `None`.
        let beside = pos2(r.min.x - 10.0, r.center().y);
        assert_eq!(hover(&mut h, &ev, beside), None);
        h.hover_at(beside + vec2(-3.0, 0.0));
        h.run_steps(2);
        assert_eq!(ev.borrow().len(), 2, "{:?}", ev.borrow());
        // Something over the page (here the command palette): off the page.
        assert!(hover(&mut h, &ev, on_page).is_some());
        h.state_mut().palette_open = true;
        h.run_steps(2);
        assert!(matches!(ev.borrow().last(), Some(ViewEvent::PointerMoved { at: None })), "{:?}", ev.borrow());
        h.state_mut().palette_open = false;
        assert_eq!(hover(&mut h, &ev, beside), None);
        let told = ev.borrow().len();
        // Pointer gone from the editor: off the page (already told).
        h.event(egui::Event::PointerGone);
        h.run_steps(2);
        assert_eq!(ev.borrow().len(), told);

        turn_on(&mut h, false);
        hover(&mut h, &ev, on_page);
        assert_eq!(ev.borrow().len(), told, "off: nothing");
        turn_on(&mut h, true);
        assert!(matches!(ev.borrow().last(), Some(ViewEvent::PointerMoved { at: Some(_) })), "on again: told at once {:?}", ev.borrow());
    }

    /// Many moves in one frame are told once, with the last place.
    #[test]
    fn moves_in_one_frame_are_told_once() {
        let (mut h, ev) = app(&[0]);
        turn_on(&mut h, true);
        let r = page_rect(&h, 0);
        let start = ev.borrow().len();
        // Straight into the next frame's input: the harness would give each queued event a frame of its own.
        for k in 1..=5 {
            h.input_mut().events.push(egui::Event::PointerMoved(r.min + vec2(10.0 * k as f32, 12.0 * k as f32)));
        }
        h.run_steps(1);
        let told: Vec<ViewEvent> = ev.borrow()[start..].to_vec();
        let last = r.min + vec2(50.0, 60.0);
        let want = hover(&mut h, &ev, last);
        assert_eq!(told, vec![ViewEvent::PointerMoved { at: want }]);
    }

    /// A click on a page is told after the place; a drag and the other buttons are not.
    #[test]
    fn a_click_is_told_but_not_a_drag_or_another_button() {
        let (mut h, ev) = app(&[0]);
        turn_on(&mut h, true);
        let r = page_rect(&h, 0);
        let p = r.min + vec2(40.0, 50.0);
        let at = hover(&mut h, &ev, p).unwrap();
        let press = |h: &mut Harness<'static, PdfCraftApp>, button, pressed, pos| {
            h.event(egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() });
            h.run_steps(1);
        };
        press(&mut h, egui::PointerButton::Primary, true, p);
        press(&mut h, egui::PointerButton::Primary, false, p);
        h.run_steps(2);
        assert_eq!(ev.borrow().last(), Some(&ViewEvent::PageClicked { at }));
        let clicks = |ev: &Events| ev.borrow().iter().filter(|e| matches!(e, ViewEvent::PageClicked { .. })).count();
        assert_eq!(clicks(&ev), 1);
        // A drag.
        press(&mut h, egui::PointerButton::Primary, true, p);
        for k in 1..=4 {
            h.hover_at(p + vec2(10.0 * k as f32, 8.0 * k as f32));
            h.run_steps(1);
        }
        press(&mut h, egui::PointerButton::Primary, false, p + vec2(40.0, 32.0));
        h.run_steps(2);
        // The other buttons.
        h.hover_at(p);
        h.run_steps(1);
        for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
            press(&mut h, button, true, p);
            press(&mut h, button, false, p);
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
        }
        assert_eq!(clicks(&ev), 1, "{:?}", ev.borrow());
    }

    /// The texts drawn in the last frame.
    fn texts(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
        h.output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    /// With `show` the place is written next to the pointer while it is on a page; without it, or off the page, it isn't.
    #[test]
    fn show_writes_the_place_beside_the_pointer() {
        let (mut h, ev) = app(&[0, 0]);
        let r = page_rect(&h, 0);
        let p = r.min + vec2(40.0, 50.0);
        let written = |h: &Harness<'static, PdfCraftApp>| texts(h).into_iter().filter(|t| t.contains(" · x ")).collect::<Vec<_>>();
        view(&mut h, ViewCommand::PointerCoords { enabled: true, show: false });
        let at = hover(&mut h, &ev, p).unwrap();
        assert!(written(&h).is_empty(), "{:?}", texts(&h));
        view(&mut h, ViewCommand::PointerCoords { enabled: true, show: true });
        h.hover_at(p);
        h.run_steps(2);
        assert_eq!(written(&h), vec![format!("Page 1 · x {:.1} · y {:.1} pt", at.x, at.y)]);
        hover(&mut h, &ev, pos2(r.min.x - 10.0, r.center().y));
        assert!(written(&h).is_empty(), "off the page: {:?}", written(&h));
        view(&mut h, ViewCommand::PointerCoords { enabled: false, show: true });
        h.hover_at(p);
        h.run_steps(2);
        assert!(written(&h).is_empty(), "off: {:?}", written(&h));
    }

    #[test]
    fn the_message_is_read_and_the_events_are_written() {
        let read = |v: serde_json::Value| ViewCommand::from_json("pointer-coords", &v);
        assert_eq!(read(serde_json::json!({ "enabled": true })), Ok(ViewCommand::PointerCoords { enabled: true, show: false }));
        assert_eq!(read(serde_json::json!({ "enabled": false, "show": true })), Ok(ViewCommand::PointerCoords { enabled: false, show: true }));
        assert!(read(serde_json::json!({})).is_err());
        assert!(read(serde_json::json!({ "enabled": 1 })).is_err());
        assert!(read(serde_json::json!({ "enabled": true, "show": "yes" })).is_err());
        let at = PagePoint { page: 2, x: 10.5, y: 20.25 };
        assert_eq!(ViewEvent::PointerMoved { at: Some(at) }.to_message(), ("pointer-moved", serde_json::json!({ "page": 2, "x": 10.5, "y": 20.25 })));
        assert_eq!(ViewEvent::PointerMoved { at: None }.to_message(), ("pointer-moved", serde_json::json!({ "page": null })));
        assert_eq!(ViewEvent::PageClicked { at }.to_message(), ("page-clicked", serde_json::json!({ "page": 2, "x": 10.5, "y": 20.25 })));
    }
}
