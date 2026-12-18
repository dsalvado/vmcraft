//! The window's top row as the mockup has it (UI.10b): vmcraft's mark, the menus and the
//! toolbar's icon buttons in one white row. vmcraft's mark and the power button's glyphs
//! (Power On in green, Suspend in orange) are drawn here for vmcraft; the other buttons
//! use craft's icons.

use craft::ui::primitives::{Glyph, IconSpec};
use craft::ui::style::UiTokens;
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, vec2};

/// Power On's green.
const GREEN: Color32 = Color32::from_rgb(0x2e, 0x9e, 0x46);
/// Suspend's orange.
const ORANGE: Color32 = Color32::from_rgb(0xe0, 0x7b, 0x1a);
/// Shut Down's red.
const RED: Color32 = Color32::from_rgb(0xb3, 0x26, 0x1e);
/// The mark's blue.
const BLUE: Color32 = Color32::from_rgb(0x2b, 0x59, 0xc3);

/// The glyphs drawn for the frame. A lit glyph is drawn in its own colour; an unlit one
/// (a disabled button's) in the colour the button gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, craft::ui::contract::MemoProps)]
pub enum FrameGlyph {
    /// vmcraft's mark: a blue square with two bars.
    Mark,
    /// Power On: a play triangle.
    PowerOn { lit: bool },
    /// Suspend: two bars.
    Suspend { lit: bool },
    /// Shut Down: a red square.
    ShutDown,
}

const MARK: FrameGlyph = FrameGlyph::Mark;
const POWER_ON_LIT: FrameGlyph = FrameGlyph::PowerOn { lit: true };
const POWER_ON: FrameGlyph = FrameGlyph::PowerOn { lit: false };
const SUSPEND_LIT: FrameGlyph = FrameGlyph::Suspend { lit: true };
const SUSPEND: FrameGlyph = FrameGlyph::Suspend { lit: false };
const SHUT_DOWN: FrameGlyph = FrameGlyph::ShutDown;

/// vmcraft's mark.
pub fn mark() -> IconSpec<'static> {
    IconSpec::glyph(&MARK)
}

/// The power button's glyph for `id` (Power On or Suspend), lit when it can run.
pub fn power(id: &str, enabled: bool) -> IconSpec<'static> {
    match (id, enabled) {
        ("vm.suspend", true) => IconSpec::glyph(&SUSPEND_LIT),
        ("vm.suspend", false) => IconSpec::glyph(&SUSPEND),
        (_, true) => IconSpec::glyph(&POWER_ON_LIT),
        (_, false) => IconSpec::glyph(&POWER_ON),
    }
}

/// The glyph of a summary page's action link for `id`: vmcraft's own for the power
/// actions, craft's icon for the rest, none when it has no icon.
pub fn action(id: &str) -> Option<IconSpec<'static>> {
    match id {
        "vm.power-on" | "vm.resume" => Some(IconSpec::glyph(&POWER_ON_LIT)),
        "vm.suspend" => Some(IconSpec::glyph(&SUSPEND_LIT)),
        "vm.shut-down" => Some(IconSpec::glyph(&SHUT_DOWN)),
        _ => {
            crate::commands::icon(id).map(|name| IconSpec::svg(craft::behavior::IconId::new(name)))
        }
    }
}

impl Glyph for FrameGlyph {
    fn paint(&self, painter: &Painter, _: &UiTokens, rect: Rect, color: Color32, _: bool) {
        let side = rect.width().min(rect.height());
        let centre = rect.center();
        // Points on a 16-unit grid centred on the icon.
        let unit = side / 16.0;
        let at = |x: f32, y: f32| -> Pos2 { centre + vec2(x, y) * unit };
        match *self {
            FrameGlyph::Mark => {
                let square = Rect::from_center_size(centre, vec2(16.0, 16.0) * unit);
                painter.rect_filled(square, 3.0 * unit, BLUE);
                let bar = |y: f32, alpha: u8| {
                    let r = Rect::from_min_max(at(-4.5, y), at(4.5, y + 3.0));
                    painter.rect_filled(r, 0.75 * unit, Color32::from_white_alpha(alpha));
                };
                bar(-4.5, 255);
                bar(1.0, 160);
            }
            FrameGlyph::PowerOn { lit } => {
                let ink = if lit { GREEN } else { color };
                let points = vec![at(-4.5, -6.5), at(6.5, 0.0), at(-4.5, 6.5)];
                painter.add(Shape::convex_polygon(points, ink, Stroke::NONE));
            }
            FrameGlyph::ShutDown => {
                let r = Rect::from_min_max(at(-5.5, -5.5), at(5.5, 5.5));
                painter.rect_filled(r, 1.0 * unit, RED);
            }
            FrameGlyph::Suspend { lit } => {
                let ink = if lit { ORANGE } else { color };
                for x in [-5.0, 1.5] {
                    let r = Rect::from_min_max(at(x, -6.0), at(x + 3.5, 6.0));
                    painter.rect_filled(r, 0.5 * unit, ink);
                }
            }
        }
    }
}
