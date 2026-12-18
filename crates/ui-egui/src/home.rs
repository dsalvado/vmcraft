//! The Home tab as the mockup has it (UI.10d): the product's name centred over a rule,
//! four large tiles with vmcraft's own pictures (drawn here from the mockup's), and the
//! Running now list under them. The tiles run their commands; a tile whose command
//! can't run is greyed out, with the reason as its tooltip.

use egui::{
    Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    Ui, WidgetInfo, vec2,
};

/// The page under the tabs: white, with a grey edge.
pub const PAGE: Color32 = Color32::WHITE;
pub const PAGE_EDGE: Color32 = Color32::from_rgb(0xab, 0xab, 0xab);

/// A tile's size, its fill and edge, at rest and under the pointer.
const TILE: egui::Vec2 = vec2(150.0, 138.0);
const TILE_FILL: Color32 = Color32::from_rgb(0xde, 0xde, 0xde);
const TILE_EDGE: Color32 = Color32::from_rgb(0xc9, 0xc9, 0xc9);
const TILE_HOVER_FILL: Color32 = Color32::from_rgb(0xd2, 0xdd, 0xea);
const TILE_HOVER_EDGE: Color32 = Color32::from_rgb(0x9d, 0xb6, 0xd6);
/// The gap between tiles.
pub const TILE_GAP: f32 = 20.0;
/// The pictures' ink and accent.
const INK: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3a);
const ACCENT: Color32 = Color32::from_rgb(0x2f, 0x78, 0xc8);
/// The heading's grey, and the rule under it.
const HEADING: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2e);
const RULE: Color32 = Color32::from_rgb(0xcf, 0xcf, 0xcf);
/// The widest the heading's rule and the Running now list run.
pub const COLUMN: f32 = 700.0;

/// The tiles, in order: the command each runs, its words on two lines, and its picture.
pub const TILES: &[(&str, &str, &str, Picture)] = &[
    (
        "vm.create",
        "Create a New",
        "Virtual Machine",
        Picture::NewVm,
    ),
    ("vm.open", "Open a Virtual", "Machine", Picture::Open),
    (
        "edit.network-editor",
        "Virtual Network",
        "Editor",
        Picture::Networks,
    ),
    ("host.add", "Connect to", "Another Host", Picture::Host),
];

/// A tile's picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    NewVm,
    Open,
    Networks,
    Host,
}

/// Paints the name centred over its rule, `width` wide; the version follows in the
/// accent colour.
pub fn heading(ui: &mut Ui, name: &str, version: &str, width: f32) {
    let font = FontId::proportional(32.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 58.0), Sense::hover());
    let painter = ui.painter();
    let name_size = painter
        .layout_no_wrap(format!("{name} "), font.clone(), HEADING)
        .size();
    let version_size = painter
        .layout_no_wrap(version.to_owned(), font.clone(), ACCENT)
        .size();
    let left = rect.center().x - (name_size.x + version_size.x) / 2.0;
    let baseline = rect.top() + 4.0;
    painter.text(
        Pos2::new(left, baseline),
        Align2::LEFT_TOP,
        format!("{name} "),
        font.clone(),
        HEADING,
    );
    painter.text(
        Pos2::new(left + name_size.x, baseline),
        Align2::LEFT_TOP,
        version,
        font,
        ACCENT,
    );
    let y = rect.bottom() - 0.5;
    painter.line_segment(
        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
        Stroke::new(1.0, RULE),
    );
}

/// One tile: clicked when it can run. `why` is the reason it can't, shown as its tooltip.
pub fn tile(ui: &mut Ui, lines: (&str, &str), picture: Picture, why: Option<&str>) -> Response {
    let enabled = why.is_none();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(TILE, sense);
    let name = format!("{} {}", lines.0, lines.1);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &name));
    let hovered = enabled && response.hovered();
    let (fill, edge) = if hovered {
        (TILE_HOVER_FILL, TILE_HOVER_EDGE)
    } else {
        (TILE_FILL, TILE_EDGE)
    };
    // A greyed tile is drawn at half strength, as the mockup has it.
    let fade = |color: Color32| {
        if enabled {
            color
        } else {
            color.gamma_multiply(0.5)
        }
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        2.0,
        fade(fill),
        Stroke::new(1.0, fade(edge)),
        egui::StrokeKind::Inside,
    );
    let art = Rect::from_center_size(rect.center() - vec2(0.0, 22.0), vec2(54.0, 54.0));
    paint(painter, art, picture, &fade);
    let font = FontId::proportional(13.0);
    let text = fade(Color32::from_rgb(0x1a, 0x1a, 0x1a));
    for (at, line) in [lines.0, lines.1].into_iter().enumerate() {
        let y = rect.center().y + 22.0 + 17.0 * at as f32;
        painter.text(
            Pos2::new(rect.center().x, y),
            Align2::CENTER_CENTER,
            line,
            font.clone(),
            text,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        match why {
            Some(why) => response.on_hover_text(why.to_owned()),
            None => response,
        }
    }
}

/// Paints `picture` in `art`, on the mockup's 48-unit grid.
fn paint(painter: &Painter, art: Rect, picture: Picture, fade: &dyn Fn(Color32) -> Color32) {
    let unit = art.width() / 48.0;
    let at = |x: f32, y: f32| -> Pos2 { art.min + vec2(x, y) * unit };
    let ink = Stroke::new(2.0 * unit, fade(INK));
    let accent = |width: f32| Stroke::new(width * unit, fade(ACCENT));
    let rect = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(at(x, y), vec2(w, h) * unit);
    let outline = |r: Rect| painter.rect_stroke(r, 0.0, ink, egui::StrokeKind::Middle);
    let line = |points: Vec<Pos2>, stroke: Stroke| {
        painter.add(Shape::line(points, stroke));
    };
    let plus = |cx: f32, cy: f32| {
        painter.circle_filled(at(cx, cy), 8.0 * unit, fade(ACCENT));
        let white = Stroke::new(2.0 * unit, Color32::WHITE);
        painter.line_segment([at(cx, cy - 4.0), at(cx, cy + 4.0)], white);
        painter.line_segment([at(cx - 4.0, cy), at(cx + 4.0, cy)], white);
    };
    match picture {
        Picture::NewVm => {
            outline(rect(6.0, 10.0, 30.0, 22.0));
            line(vec![at(14.0, 38.0), at(28.0, 38.0)], ink);
            line(vec![at(21.0, 32.0), at(21.0, 38.0)], ink);
            plus(36.0, 32.0);
        }
        Picture::Open => {
            let folder = vec![
                at(6.0, 14.0),
                at(20.0, 14.0),
                at(23.0, 17.0),
                at(42.0, 17.0),
                at(42.0, 38.0),
                at(6.0, 38.0),
                at(6.0, 14.0),
            ];
            line(folder, ink);
            line(vec![at(24.0, 22.0), at(24.0, 33.0)], accent(2.6));
            line(
                vec![at(19.0, 28.0), at(24.0, 33.0), at(29.0, 28.0)],
                accent(2.6),
            );
        }
        Picture::Networks => {
            outline(rect(18.0, 6.0, 12.0, 9.0));
            outline(rect(6.0, 33.0, 12.0, 9.0));
            outline(rect(30.0, 33.0, 12.0, 9.0));
            line(vec![at(24.0, 15.0), at(24.0, 24.0)], accent(2.4));
            line(
                vec![
                    at(12.0, 33.0),
                    at(12.0, 24.0),
                    at(36.0, 24.0),
                    at(36.0, 33.0),
                ],
                accent(2.4),
            );
        }
        Picture::Host => {
            outline(rect(8.0, 8.0, 26.0, 12.0));
            outline(rect(8.0, 24.0, 26.0, 12.0));
            painter.circle_filled(at(13.0, 14.0), 1.5 * unit, fade(INK));
            painter.circle_filled(at(13.0, 30.0), 1.5 * unit, fade(INK));
            plus(37.0, 36.0);
        }
    }
}

/// Paints the page under the tabs over `rect`: white, with a grey edge.
pub fn page(painter: &Painter, rect: Rect) {
    painter.rect(
        rect,
        0.0,
        PAGE,
        Stroke::new(1.0, PAGE_EDGE),
        egui::StrokeKind::Inside,
    );
}

/// A dark screen `width` wide, 16 by 10, with `state` ("Powered off") in its middle: the
/// summary page's picture of a VM with no console picture to show.
pub fn dark_screen(ui: &mut Ui, width: f32, state: &str) {
    let width = width.min(ui.available_width());
    let (rect, _) = ui.allocate_exact_size(vec2(width, width * 10.0 / 16.0), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        0.0,
        Color32::from_rgb(0x1e, 0x1e, 0x1e),
        Stroke::new(1.0, Color32::from_rgb(0x7a, 0x7a, 0x7a)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        state,
        FontId::proportional(15.0),
        Color32::from_rgb(0xbd, 0xbd, 0xbd),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tiles_are_the_home_commands() {
        let ids: Vec<&str> = TILES.iter().map(|(id, ..)| *id).collect();
        assert_eq!(ids, crate::menus::HOME);
    }
}
