//! The VM tabs as the mockup's folder tabs (UI.15), painted around craft's tab strip so
//! a change of tab is plain to see: the tabs not shown stand grey and outlined on the
//! window's grey, and the tab shown is white, outlined, with the accent along its top,
//! open at its foot into the white page under it. craft draws the tabs themselves (their
//! labels, close buttons and the shown tab's white, from [`super::theme::tabs_scope`]).

use egui::{Color32, Painter, Rect, Shape, Stroke, StrokeKind, layers::ShapeIdx, vec2};

use crate::home::{PAGE, PAGE_EDGE};

/// The fill of a tab not shown (the mockup's).
pub const IDLE: Color32 = Color32::from_rgb(0xda, 0xda, 0xda);

/// The height of the accent bar along the top of the tab shown.
const BAR: f32 = 2.0;

/// A tab's own room: its rect less a point at each side, so neighbours stand apart, and
/// reaching down to `foot`, the top of the page under the strip.
fn room(rect: Rect, foot: f32) -> Rect {
    Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.top()),
        egui::pos2(rect.right() - 1.0, foot.max(rect.bottom())),
    )
}

/// Paints, into `slot` (a shape added before the strip, so under it), the grey of every
/// tab in `tabs` but `shown`, and the white of `shown` below the part craft fills, down
/// to `foot`.
pub fn backs<K: PartialEq>(
    painter: &Painter,
    slot: ShapeIdx,
    tabs: &[(K, Rect)],
    shown: &K,
    foot: f32,
) {
    let fills = tabs
        .iter()
        .map(|(key, rect)| {
            let fill = if key == shown { PAGE } else { IDLE };
            Shape::rect_filled(room(*rect, foot), 0.0, fill)
        })
        .collect();
    painter.set(slot, Shape::Vec(fills));
}

/// Paints, over the strip, every tab's outline along its top and sides down to `foot`,
/// and the accent bar over `shown`.
pub fn edges<K: PartialEq>(
    painter: &Painter,
    tabs: &[(K, Rect)],
    shown: &K,
    foot: f32,
    accent: Color32,
) {
    let stroke = Stroke::new(1.0, PAGE_EDGE);
    for (key, rect) in tabs {
        let rect = room(*rect, foot);
        // Top and sides: half a point in, so each line covers one whole pixel.
        let (left, right, top, bottom) = (
            rect.left() + 0.5,
            rect.right() - 0.5,
            rect.top() + 0.5,
            rect.bottom(),
        );
        painter.line_segment([egui::pos2(left, bottom), egui::pos2(left, top)], stroke);
        painter.line_segment([egui::pos2(left, top), egui::pos2(right, top)], stroke);
        painter.line_segment([egui::pos2(right, top), egui::pos2(right, bottom)], stroke);
        if key == shown {
            let bar = Rect::from_min_size(rect.min, vec2(rect.width(), BAR));
            painter.rect_filled(bar, 0.0, accent);
        }
    }
}

/// Opens the page's top edge under the tab `shown`, so the two read as one sheet: the
/// page is drawn with its edge inside `page`.
pub fn join(painter: &Painter, page: Rect, shown: Rect) {
    let shown = room(shown, page.top());
    let gap = Rect::from_min_max(
        egui::pos2(shown.left() + 1.0, page.top()),
        egui::pos2(shown.right() - 1.0, page.top() + 1.0),
    );
    painter.rect(gap, 0.0, PAGE, Stroke::NONE, StrokeKind::Inside);
}
