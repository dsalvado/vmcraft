//! The library's tree as the mockup has it (UI.10c): "This computer" as a node that
//! opens and closes, its VMs under it, each with vmcraft's own VM icon, green with a
//! green start marker while the VM runs.

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::ui::contract::{Bind, CollectionEvent, ShowCollection as _};
use craft::ui::list::{List, ListRow};
use craft::ui::primitives::{Glyph, IconSpec};
use craft::ui::style::UiTokens;
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Ui, vec2};

use crate::look::Picked;

/// The room left under the box, above the status bar.
const FOOT: f32 = 0.0;
/// The box's least height, for a short window.
const MIN_HEIGHT: f32 = 80.0;
/// The library pane's grey: the theme's panel (`look/theme.json`).
pub const PANE: Color32 = Color32::from_rgb(0xf0, 0xf0, 0xf0);
/// The box's fill: the theme's sunken surface.
const BOX_FILL: Color32 = Color32::WHITE;
/// The box's sunken edge: darker along its top and left, lighter along its bottom and
/// right, so it looks set into the pane.
const EDGE_SHADOW: Color32 = Color32::from_rgb(0x82, 0x87, 0x90);
const EDGE_LIGHT: Color32 = Color32::from_rgb(0xd4, 0xd4, 0xd4);

/// A running VM's green.
const GREEN: Color32 = Color32::from_rgb(0x2e, 0x9e, 0x46);

/// vmcraft's VM icon: a square in front of the corner of another, with a start marker
/// while the VM runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, craft::ui::contract::MemoProps)]
pub struct VmGlyph {
    pub running: bool,
}

const VM: VmGlyph = VmGlyph { running: false };
const VM_RUNNING: VmGlyph = VmGlyph { running: true };

impl Glyph for VmGlyph {
    fn paint(&self, painter: &Painter, tokens: &UiTokens, rect: Rect, color: Color32, _: bool) {
        let side = rect.width().min(rect.height());
        // Points on a 24-unit grid, as the mockup's drawing.
        let unit = side / 24.0;
        let origin = rect.center() - vec2(12.0, 12.0) * unit;
        let at = |x: f32, y: f32| -> Pos2 { origin + vec2(x, y) * unit };
        let ink = if self.running { GREEN } else { color };
        let stroke = Stroke::new(tokens.stroke.medium, ink);
        painter.rect_stroke(
            Rect::from_min_max(at(7.0, 3.0), at(20.0, 16.0)),
            0.0,
            stroke,
            egui::StrokeKind::Middle,
        );
        painter.add(Shape::line(
            vec![at(4.0, 7.0), at(4.0, 20.0), at(17.0, 20.0)],
            stroke,
        ));
        if self.running {
            let marker = vec![at(11.0, 6.5), at(16.5, 9.5), at(11.0, 12.5)];
            painter.add(Shape::convex_polygon(marker, GREEN, Stroke::NONE));
        }
    }
}

/// Paints a white box over `frame` with a sunken edge.
fn inset(painter: &Painter, frame: Rect) {
    painter.rect_filled(frame, 0.0, BOX_FILL);
    let edge = frame.shrink(0.5);
    let shadow = Stroke::new(1.0, EDGE_SHADOW);
    let light = Stroke::new(1.0, EDGE_LIGHT);
    painter.line_segment([edge.left_bottom(), edge.left_top()], shadow);
    painter.line_segment([edge.left_top(), edge.right_top()], shadow);
    painter.line_segment([edge.right_top(), edge.right_bottom()], light);
    painter.line_segment([edge.right_bottom(), edge.left_bottom()], light);
}

/// vmcraft's VM icon, marked when the VM runs.
pub fn vm_icon(running: bool) -> IconSpec<'static> {
    if running {
        IconSpec::glyph(&VM_RUNNING)
    } else {
        IconSpec::glyph(&VM)
    }
}

/// The icon of a VM's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowIcon {
    /// vmcraft's VM icon.
    Vm { running: bool },
    /// An icon from craft's catalogue (a template's, a missing VM's).
    Named(&'static str),
}

/// One VM of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub icon: RowIcon,
    pub name: String,
    /// Shown muted at the row's end ("favorite").
    pub value: Option<String>,
}

/// The host's key; a VM's key is its place in the rows plus one.
const HOST: usize = 0;

/// The rows shown: the host, then its VMs when it is open.
struct Nodes {
    shown: usize,
    open: bool,
}

impl DisplayOrder<usize> for Nodes {
    fn len(&self) -> usize {
        self.shown
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.shown).then_some(*key)
    }

    fn depth(&self, at: usize) -> usize {
        usize::from(at != HOST)
    }

    fn has_children(&self, at: usize) -> bool {
        at == HOST
    }

    fn open(&self, at: usize) -> bool {
        at == HOST && self.open
    }
}

impl ItemSource<usize> for Nodes {}

/// The tree named "Library": `host` with `rows` under it while `open`, the row `picked`
/// picked. Opening and closing the host changes `open`.
pub fn tree(
    ui: &mut Ui,
    host: &str,
    rows: &[Row],
    picked: Option<usize>,
    open: &mut bool,
) -> Picked {
    let nodes = Nodes {
        shown: if *open { rows.len() + 1 } else { 1 },
        open: *open,
    };
    let picked_key = picked.map_or(usize::MAX, |at| at + 1);
    let mut selection = Selection::single(picked_key);
    // The box reaches almost to the pane's foot, as the mockup has it, however few the
    // rows: drawn here, with the list inside it.
    let width = ui.available_width();
    let height = (ui.available_height() - FOOT).max(MIN_HEIGHT);
    let (frame, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    inset(ui.painter(), frame);
    let inside = frame.shrink(1.0);
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(inside));
    let shown = List::<usize>::new("Library")
        .tree(true)
        .selection(Bind::bound(&mut selection))
        .show_items(&mut inner, &nodes, &mut |key, icx| {
            if *key == HOST {
                return ListRow::new(host.to_owned())
                    .state(icx.row.clone())
                    .depth(0)
                    .group(*open)
                    .icon(IconSpec::svg(IconId::new("monitor")));
            }
            let Some(row) = key.checked_sub(1).and_then(|at| rows.get(at)) else {
                return ListRow::new(String::new());
            };
            let icon = match row.icon {
                RowIcon::Vm { running: true } => IconSpec::glyph(&VM_RUNNING),
                RowIcon::Vm { running: false } => IconSpec::glyph(&VM),
                RowIcon::Named(name) => IconSpec::svg(IconId::new(name)),
            };
            let mut list_row = ListRow::new(row.name.clone())
                .state(icx.row.clone())
                .depth(1)
                .icon(icon);
            if let Some(value) = &row.value {
                list_row = list_row.trailing_named(value.clone(), value.clone());
            }
            list_row
        });
    for event in &shown.events {
        if let CollectionEvent::Open(change) = event
            && change.key == HOST
        {
            *open = change.open;
        }
    }
    let vm = |key: usize| key.checked_sub(1).filter(|&at| at < rows.len());
    Picked {
        picked: selection.lead.filter(|&key| key != picked_key).and_then(vm),
        menu: shown.menu.map(|request| request.key).and_then(vm),
        response: shown.response,
    }
}
