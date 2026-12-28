//! The console view: a running VM's screen, drawn as an egui texture.
//!
//! The window keeps one [`ConsoleView`] for the VM in front while it runs. It opens the
//! VM's display through the backend (`Backend::open_display`; `Backend::open_vnc`, QEMU's
//! VNC server, where QEMU has no D-Bus display), connects the `console`
//! crate to it on a thread of its own (so a QEMU that never answers can't freeze the
//! window), and from then on uploads only the part of the screen that changed since
//! the last frame. A new surface (the guest changed mode) replaces the whole texture.
//! The view draws the screen fitted to the room it has or at one guest pixel per
//! screen pixel, and a small live copy for the summary page.
//!
//! The clipboard is shared while Share Clipboard is on: text the guest copies goes on
//! the host's clipboard (through craft's `ClipboardHandle`), and the window offers the
//! host's text to the guest each time the console takes the keyboard, the moment before
//! a paste into the guest. The guest needs spice-vdagent for either.
//!
//! Files dropped on the screen from the host's file manager are taken here
//! ([`ConsoleView::take_dropped`]); the window copies them into the guest.
//!
//! Only Linux hosts have the console yet; elsewhere, and in the browser, the view
//! says why there is no console.

use std::path::PathBuf;

use craft::behavior::DropOperation;
use craft::ui::runtime::drag::{DropMark, DropTarget, DropZone, OsFiles, zone_target};
use egui::{Color32, Pos2, Rect, Sense, TextureHandle, Ui, Vec2};
#[cfg(target_os = "linux")]
use egui::{ColorImage, TextureOptions};

/// How long a console that failed waits before trying again, in seconds.
const RETRY_AFTER: f64 = 3.0;

/// How long the room must stay the same size before the guest is asked to follow it,
/// so dragging a window's edge doesn't send a resize per frame.
#[cfg(target_os = "linux")]
const SETTLE: std::time::Duration = std::time::Duration::from_millis(400);

/// The smallest screen a guest is asked to take.
const MIN_ROOM: [u32; 2] = [640, 400];

/// The guest screen size that fits `room` points at `pixels_per_point`: whole pixels,
/// widths a multiple of 8 (as many guest drivers want), never below [`MIN_ROOM`] or
/// past what the console takes. `None` for a room that isn't a size.
pub fn room_in_pixels(room: Vec2, pixels_per_point: f32) -> Option<[u32; 2]> {
    let pixels = room * pixels_per_point;
    if !(pixels.x.is_finite() && pixels.y.is_finite()) {
        return None;
    }
    let side = |n: f32, min: u32| (n.max(0.0) as u32).clamp(min, console_max_side());
    let width = side(pixels.x, MIN_ROOM[0]) / 8 * 8;
    Some([width, side(pixels.y, MIN_ROOM[1])])
}

/// The largest side the console takes.
fn console_max_side() -> u32 {
    16_384
}

/// How the console is scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scale {
    /// As large as fits the room, keeping its shape.
    #[default]
    Fit,
    /// One guest pixel per screen pixel, scrolled when larger than the room.
    Actual,
    /// All the room, whatever the screen's shape (Stretch Freely).
    Stretch,
}

/// The size the screen is drawn at, in points: `frame` is its size in guest pixels,
/// `room` the space there is, in points.
pub fn drawn_size(frame: [u32; 2], room: Vec2, scale: Scale, pixels_per_point: f32) -> Vec2 {
    let [width, height] = frame.map(|n| n as f32);
    if width <= 0.0 || height <= 0.0 {
        return Vec2::ZERO;
    }
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let actual = Vec2::new(width / ppp, height / ppp);
    match scale {
        Scale::Actual => actual,
        Scale::Stretch if room.x > 0.0 && room.y > 0.0 && room.is_finite() => room,
        Scale::Stretch => Vec2::ZERO,
        Scale::Fit => {
            if !(room.x > 0.0 && room.y > 0.0) {
                return Vec2::ZERO;
            }
            actual * (room.x / actual.x).min(room.y / actual.y)
        }
    }
}

/// Where the console stands.
enum State {
    /// The display is open and the console connecting on its thread.
    #[cfg(target_os = "linux")]
    Connecting(std::sync::mpsc::Receiver<Result<console::Console, String>>),
    /// Showing the screen.
    #[cfg(target_os = "linux")]
    Open(console::Console),
    /// No console, and why; `at` is when (the window's clock), to try again later.
    Failed { why: String, at: f64, retry: bool },
}

/// What [`ConsoleView::poll`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polled {
    /// Nothing the window needs to act on.
    Quiet,
    /// The display closed (often: the VM stopped), so the VM's state is worth reading.
    Closed,
}

/// One VM's console.
pub struct ConsoleView {
    bundle: String,
    /// The QEMU console shown: the VM's first display, or another head.
    head: u32,
    /// The ids of the display's consoles, one per head, as QEMU last said.
    consoles: Vec<u32>,
    ctx: egui::Context,
    state: State,
    texture: Option<TextureHandle>,
    /// The surface the texture shows.
    #[cfg(target_os = "linux")]
    surface: u64,
    /// The screen's size in guest pixels.
    size: [u32; 2],
    /// Whether the guest shows anything.
    enabled: bool,
    /// The guest's pointer takes absolute positions.
    absolute: bool,
    /// Where the guest draws its pointer, and whether it shows it.
    pointer: Option<(i32, i32, bool)>,
    /// The guest's pointer shape, drawn over the screen.
    cursor: Option<GuestCursor>,
    #[cfg(target_os = "linux")]
    cursor_serial: u64,
    /// The keyboard and pointer, while they go to the guest.
    #[cfg(target_os = "linux")]
    capture: crate::console_input::Capture,
    /// Reads each frame's input once.
    #[cfg(target_os = "linux")]
    once: crate::guest_input::Once,
    /// The host's pointer is locked to the window and hidden (a relative pointer).
    locked: bool,
    /// Where the screen was last drawn, in points.
    drawn: Option<Rect>,
    /// Whether QEMU follows the window's size (unknown until asked).
    resizes: Option<bool>,
    /// The room last asked for, and the room seen since when (waiting to settle).
    #[cfg(target_os = "linux")]
    room_asked: Option<[u32; 2]>,
    #[cfg(target_os = "linux")]
    room_seen: Option<([u32; 2], std::time::Instant)>,
    /// The clipboard, shared with the guest while on.
    #[cfg(target_os = "linux")]
    clipboard: Clipboard,
    /// Files dropped on the screen, waiting for the window to copy them.
    dropped: Vec<PathBuf>,
}

/// The screen as a target for files dragged from the host: it takes any drop with a
/// path (files the OS gives only as bytes have nowhere to be read from again).
struct FileDrop(Rect);

impl DropTarget<OsFiles> for FileDrop {
    type Drop = Vec<PathBuf>;

    fn accept(&self, files: &OsFiles, at: Pos2, _: DropOperation) -> Option<Self::Drop> {
        if !self.0.contains(at) {
            return None;
        }
        // While a drag hovers, the OS may not name its files yet: accept, to mark.
        Some(
            files
                .files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect(),
        )
    }

    fn mark(&self, _: &Self::Drop) -> DropMark {
        DropMark::Into(self.0)
    }
}

/// What the console knows of the shared clipboard.
#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
struct Clipboard {
    /// Off: nothing goes either way.
    off: bool,
    /// The guest's last copy taken (its number on the screen).
    serial: u64,
    /// Guest text waiting to go on the host's clipboard.
    to_host: Option<String>,
    /// What the guest last copied, once on the host's clipboard: never offered back.
    from_guest: Option<String>,
    /// The host's text last offered to the guest.
    offered: Option<String>,
    /// The keyboard was captured last frame.
    was_captured: bool,
    /// The keyboard was captured since [`ConsoleView::take_capture_started`] last ran.
    capture_started: bool,
}

/// The guest's pointer shape.
struct GuestCursor {
    texture: TextureHandle,
    size: [u32; 2],
    hot: [u32; 2],
}

impl Drop for ConsoleView {
    fn drop(&mut self) {
        self.release_input();
    }
}

impl std::fmt::Debug for ConsoleView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleView")
            .field("bundle", &self.bundle)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl ConsoleView {
    /// Opens the console of the VM at `bundle`; `now` is the window's clock.
    pub fn open(
        backend: &mut dyn crate::backend::Backend,
        bundle: &str,
        ctx: &egui::Context,
        now: f64,
    ) -> Self {
        Self::open_head(backend, bundle, 0, ctx, now)
    }

    /// Opens the console `head` of the VM at `bundle` (0 for its first display, another
    /// of [`consoles`](Self::consoles) for the others); `now` is the window's clock.
    #[cfg(target_os = "linux")]
    pub fn open_head(
        backend: &mut dyn crate::backend::Backend,
        bundle: &str,
        head: u32,
        ctx: &egui::Context,
        now: f64,
    ) -> Self {
        // QEMU's D-Bus display, or its VNC server (the first display only) where QEMU
        // has no D-Bus display.
        let opened = backend
            .open_display(bundle)
            .map(|stream| (stream, Kind::Dbus(head)))
            .or_else(|why| {
                if head != 0 {
                    return Err(why);
                }
                backend
                    .open_vnc(bundle)
                    .map(|stream| (stream, Kind::Vnc))
                    .map_err(|_| why)
            });
        let state = match opened {
            Ok((stream, kind)) => connect(stream, kind, ctx).unwrap_or_else(|why| State::Failed {
                why,
                at: now,
                retry: true,
            }),
            Err(why) => State::Failed {
                why,
                at: now,
                retry: true,
            },
        };
        let mut view = Self::with_state(bundle, ctx, state);
        view.head = head;
        view
    }

    /// No console on this system: says why.
    #[cfg(not(target_os = "linux"))]
    pub fn open_head(
        _backend: &mut dyn crate::backend::Backend,
        bundle: &str,
        _head: u32,
        ctx: &egui::Context,
        now: f64,
    ) -> Self {
        let why = if cfg!(target_arch = "wasm32") {
            "The console isn't in the browser yet: use the vmcraft desktop app on the host."
        } else {
            "The console isn't on this system yet: it comes with vmcraft for it."
        };
        Self::with_state(
            bundle,
            ctx,
            State::Failed {
                why: why.into(),
                at: now,
                retry: false,
            },
        )
    }

    fn with_state(bundle: &str, ctx: &egui::Context, state: State) -> Self {
        Self {
            bundle: bundle.to_owned(),
            head: 0,
            consoles: Vec::new(),
            ctx: ctx.clone(),
            state,
            texture: None,
            #[cfg(target_os = "linux")]
            surface: 0,
            size: [0, 0],
            enabled: false,
            absolute: false,
            pointer: None,
            cursor: None,
            #[cfg(target_os = "linux")]
            cursor_serial: 0,
            #[cfg(target_os = "linux")]
            capture: crate::console_input::Capture::default(),
            #[cfg(target_os = "linux")]
            once: crate::guest_input::Once::default(),
            locked: false,
            drawn: None,
            resizes: None,
            #[cfg(target_os = "linux")]
            room_asked: None,
            #[cfg(target_os = "linux")]
            room_seen: None,
            #[cfg(target_os = "linux")]
            clipboard: Clipboard::default(),
            dropped: Vec::new(),
        }
    }

    /// The files dropped on the screen since this was last asked, in the order the OS
    /// listed them.
    pub fn take_dropped(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.dropped)
    }

    /// Takes files dropped on `rect`, the screen as drawn.
    fn take_drops(&mut self, ui: &Ui, rect: Rect) {
        if !rect.is_positive() {
            return;
        }
        let owner = egui::Id::unique(("console drop", &self.bundle, self.head));
        let zone = DropZone::new(ui.layer_id(), rect);
        if let Some(files) = zone_target::<OsFiles, _>(ui, owner, zone, &FileDrop(rect)) {
            self.dropped.extend(files);
        }
    }

    /// Turns clipboard sharing with the guest on or off.
    pub fn share_clipboard(&mut self, on: bool) {
        #[cfg(target_os = "linux")]
        {
            if self.clipboard.off == on {
                self.clipboard.off = !on;
                self.clipboard.to_host = None;
                self.clipboard.offered = None;
                if let State::Open(console) = &self.state {
                    console.share_clipboard(on);
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = on;
    }

    /// Why the clipboard isn't shared, when QEMU refused to share it.
    pub fn clipboard_refused(&self) -> Option<&'static str> {
        #[cfg(target_os = "linux")]
        if let State::Open(console) = &self.state
            && !self.clipboard.off
            && console.with_screen(|screen| screen.clipboard == Some(false))
        {
            return Some("This VM's display doesn't share its clipboard.");
        }
        None
    }

    /// Whether the console took the keyboard since the last call, while sharing the
    /// clipboard: the moment to [`offer_host_text`](Self::offer_host_text), since the
    /// user may be about to paste.
    pub fn take_capture_started(&mut self) -> bool {
        #[cfg(target_os = "linux")]
        {
            let started = std::mem::take(&mut self.clipboard.capture_started);
            started && !self.clipboard.off && matches!(self.state, State::Open(_))
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Offers the host's clipboard text to the guest. Text that came from the guest, or
    /// that was offered already, isn't sent again.
    pub fn offer_host_text(&mut self, text: String) {
        #[cfg(target_os = "linux")]
        {
            let State::Open(console) = &self.state else {
                return;
            };
            if self.clipboard.off
                || text.is_empty()
                || Some(&text) == self.clipboard.from_guest.as_ref()
                || Some(&text) == self.clipboard.offered.as_ref()
            {
                return;
            }
            console.offer_clipboard(text.clone());
            self.clipboard.offered = Some(text);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = text;
    }

    /// Puts what the guest copied on the host's clipboard.
    #[cfg(target_os = "linux")]
    fn deliver_guest_text(&mut self, ctx: &egui::Context) {
        use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};

        // A measuring run writes nothing: the next real one does.
        if craft::ui::runtime::measure::active(ctx) {
            return;
        }
        let Some(text) = self.clipboard.to_host.take() else {
            return;
        };
        // When there is nowhere to put it, the next copy tries again.
        if ClipboardHandle::of(ctx)
            .offer(&[ClipItem::Text(text.as_str().into())])
            .is_ok()
        {
            self.clipboard.from_guest = Some(text);
            // The host's text may be offered again after the guest's.
            self.clipboard.offered = None;
        }
    }

    /// Why the guest won't follow the window's size, once QEMU refused to pass it on.
    pub fn fit_refused(&self) -> Option<&'static str> {
        (self.resizes == Some(false)).then_some(
            "This VM's display can't change its size, so the guest keeps its own; the console scales it instead.",
        )
    }

    /// Whether Ctrl+Alt+Enter asked for full screen since the last call.
    pub fn take_full_screen(&mut self) -> bool {
        #[cfg(target_os = "linux")]
        return self.capture.take_full_screen();
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// The guest screen size last asked for, to follow the window.
    pub fn room_asked(&self) -> Option<[u32; 2]> {
        #[cfg(target_os = "linux")]
        return self.room_asked;
        #[cfg(not(target_os = "linux"))]
        None
    }

    /// Asks the guest to follow `room` (points) once it has stayed the same for a moment.
    #[cfg(target_os = "linux")]
    fn fit_guest(&mut self, room: Vec2, pixels_per_point: f32) {
        let State::Open(console) = &self.state else {
            return;
        };
        let Some(want) = room_in_pixels(room, pixels_per_point) else {
            return;
        };
        if self.resizes == Some(false) || self.room_asked == Some(want) {
            return;
        }
        match self.room_seen {
            Some((seen, since)) if seen == want => {
                if since.elapsed() >= SETTLE {
                    let mm = |points: f32| (points * 25.4 / 96.0).clamp(0.0, 65_535.0) as u16;
                    console.resize(console::Room {
                        width: want[0],
                        height: want[1],
                        width_mm: mm(room.x),
                        height_mm: mm(room.y),
                    });
                    self.room_asked = Some(want);
                } else {
                    self.ctx.request_repaint_after(SETTLE);
                }
            }
            _ => {
                self.room_seen = Some((want, std::time::Instant::now()));
                self.ctx.request_repaint_after(SETTLE);
            }
        }
    }

    /// Whether the guest's pointer takes absolute positions, as QEMU last said.
    pub fn absolute(&self) -> bool {
        self.absolute
    }

    /// Where the screen was last drawn on the console page, in points.
    pub fn drawn(&self) -> Option<Rect> {
        self.drawn
    }

    /// Whether the keyboard and pointer go to the guest.
    pub fn captured(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.capture.captured();
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// What the user can do with the keyboard and pointer now, once there is a screen.
    pub fn hint(&self) -> Option<&'static str> {
        self.size()?;
        Some(if self.captured() {
            "Press and release Ctrl+Alt to give the keyboard and pointer back."
        } else {
            "To send the keyboard and pointer to the VM, click its screen or press Ctrl+G."
        })
    }

    /// Sends the keyboard and pointer to the guest (Grab Input), until Ctrl+Alt, or
    /// for a guest taking absolute positions until the pointer leaves the screen.
    pub fn grab_input(&mut self) {
        #[cfg(target_os = "linux")]
        if matches!(self.state, State::Open(_)) && self.size().is_some() {
            self.capture.grab();
        }
        self.update_lock();
    }

    /// Gives the keyboard and pointer back, releasing whatever the guest holds down.
    pub fn release_input(&mut self) {
        #[cfg(target_os = "linux")]
        {
            let lifted = self.capture.release();
            self.send(lifted);
        }
        self.update_lock();
    }

    #[cfg(target_os = "linux")]
    fn send(&self, inputs: Vec<console::Input>) {
        if let State::Open(console) = &self.state {
            for input in inputs {
                console.send(input);
            }
        }
    }

    /// Locks and hides the host's pointer while a relative pointer is captured.
    fn update_lock(&mut self) {
        let lock = self.captured() && !self.absolute;
        if lock != self.locked {
            let grab = if lock {
                egui::CursorGrab::Locked
            } else {
                egui::CursorGrab::None
            };
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CursorVisible(!lock));
            self.locked = lock;
        }
    }

    /// Sends this frame's keyboard and pointer events to the guest, for a screen drawn
    /// at `rect`.
    #[cfg(target_os = "linux")]
    fn take_input(&mut self, ui: &Ui, rect: Rect) {
        if !matches!(self.state, State::Open(_)) {
            return;
        }
        let area = crate::console_input::Area {
            rect,
            size: self.size,
            absolute: self.absolute,
        };
        // The screen holds the keyboard while captured, so the window's navigation keys
        // (Tab, Escape, F10, Alt) reach the guest too.
        let keys = ui.interact(
            rect,
            ui.scope_id().with(("console-keys", self.head)),
            Sense::click(),
        );
        let focused = crate::guest_input::hold(ui, &keys, self.capture.captured());
        let events = self.once.events(ui, focused);
        let inputs = self.capture.handle(&events, area);
        let captured = self.capture.captured();
        if captured && !self.clipboard.was_captured {
            self.clipboard.capture_started = true;
        }
        self.clipboard.was_captured = captured;
        self.send(inputs);
        self.update_lock();
    }

    /// The VM this console shows.
    /// The QEMU console shown: 0 for the VM's first display.
    pub fn head(&self) -> u32 {
        self.head
    }

    /// The ids of the display's consoles, one per head (empty until QEMU says, and
    /// over VNC).
    pub fn consoles(&self) -> &[u32] {
        &self.consoles
    }

    pub fn bundle(&self) -> &str {
        &self.bundle
    }

    /// Why there is no console, if there isn't.
    pub fn failure(&self) -> Option<&str> {
        match &self.state {
            State::Failed { why, .. } => Some(why),
            #[cfg(target_os = "linux")]
            _ => None,
        }
    }

    /// Whether it failed long enough ago to try again.
    pub fn due_for_retry(&self, now: f64) -> bool {
        match &self.state {
            State::Failed { at, retry, .. } => *retry && now - at >= RETRY_AFTER,
            #[cfg(target_os = "linux")]
            _ => false,
        }
    }

    /// The screen as last shown, with its size, to keep once the VM stops.
    pub fn last_picture(&self) -> Option<(TextureHandle, [u32; 2])> {
        self.texture
            .clone()
            .filter(|_| self.enabled && self.size[0] > 0 && self.size[1] > 0)
            .map(|texture| (texture, self.size))
    }

    /// The screen's size in guest pixels, once there is one.
    pub fn size(&self) -> Option<[u32; 2]> {
        (self.texture.is_some() && self.enabled).then_some(self.size)
    }

    /// Takes what came from QEMU since the last frame: finishes connecting, uploads the
    /// changed part of the screen, notices a closed display.
    #[cfg(target_os = "linux")]
    pub fn poll(&mut self, ctx: &egui::Context, now: f64) -> Polled {
        use std::sync::mpsc::TryRecvError;

        if let State::Connecting(started) = &self.state {
            self.state = match started.try_recv() {
                Ok(Ok(console)) => {
                    console.share_clipboard(!self.clipboard.off);
                    self.clipboard.serial = 0;
                    State::Open(console)
                }
                Ok(Err(why)) => State::Failed {
                    why,
                    at: now,
                    retry: true,
                },
                Err(TryRecvError::Empty) => return Polled::Quiet,
                Err(TryRecvError::Disconnected) => State::Failed {
                    why: "the console stopped while connecting".into(),
                    at: now,
                    retry: true,
                },
            };
        }
        let State::Open(console) = &self.state else {
            return Polled::Quiet;
        };
        let surface = self.surface;
        let whole = self.texture.is_none();
        let cursor_serial = self.cursor_serial;
        let clipboard = &mut self.clipboard;
        // Copy under the lock, upload after it: QEMU's messages wait while it is held.
        let (picture, closed) = console.with_screen(|screen| {
            if screen.guest_clipboard_serial != clipboard.serial {
                clipboard.serial = screen.guest_clipboard_serial;
                if !clipboard.off {
                    clipboard.to_host = screen.guest_clipboard.clone();
                }
            }
            let changed = screen.take_changed();
            let size = [screen.frame.width, screen.frame.height];
            let picture = if screen.surface != surface || whole {
                (size[0] > 0 && size[1] > 0)
                    .then(|| Picture::Whole(size, color_image(size, &screen.frame.rgba)))
            } else {
                changed.and_then(|rect| {
                    region_image(&screen.frame, rect).map(|image| Picture::Part(rect, image))
                })
            };
            let pointer = screen
                .pointer
                .map(|pointer| (pointer.x, pointer.y, pointer.visible));
            let cursor = (screen.cursor_serial != cursor_serial)
                .then(|| (screen.cursor_serial, screen.cursor.clone()));
            if screen.consoles != self.consoles {
                self.consoles.clone_from(&screen.consoles);
            }
            // QEMU refuses positions until the guest drives an absolute pointer.
            self.absolute = screen.absolute.unwrap_or(false);
            self.pointer = pointer;
            self.resizes = screen.resizes;
            (
                (picture, screen.surface, size, screen.enabled, cursor),
                screen.closed.clone(),
            )
        });
        let (picture, surface, size, enabled, cursor) = picture;
        self.enabled = enabled;
        self.deliver_guest_text(ctx);
        if let Some((serial, shape)) = cursor {
            self.cursor_serial = serial;
            self.cursor = shape.map(|shape| GuestCursor {
                texture: ctx.load_texture(
                    "guest pointer",
                    color_image_alpha([shape.width, shape.height], &shape.rgba),
                    TextureOptions::LINEAR,
                ),
                size: [shape.width, shape.height],
                hot: [shape.hot_x, shape.hot_y],
            });
        }
        match picture {
            Some(Picture::Whole(size, image)) => {
                match &mut self.texture {
                    Some(texture) => texture.set(image, TextureOptions::LINEAR),
                    None => {
                        self.texture = Some(ctx.load_texture(
                            format!("console {}", self.bundle),
                            image,
                            TextureOptions::LINEAR,
                        ));
                    }
                }
                self.surface = surface;
                self.size = size;
            }
            Some(Picture::Part(rect, image)) if size == self.size => {
                if let Some(texture) = &mut self.texture {
                    let at = [rect.x, rect.y].map(|n| usize::try_from(n).unwrap_or(0));
                    texture.set_partial(at, image, TextureOptions::LINEAR);
                }
            }
            _ => {}
        }
        match closed {
            Some(why) => {
                self.release_input();
                self.state = State::Failed {
                    why,
                    at: now,
                    retry: true,
                };
                Polled::Closed
            }
            None => Polled::Quiet,
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn poll(&mut self, _ctx: &egui::Context, _now: f64) -> Polled {
        Polled::Quiet
    }

    /// Draws the screen in all the room `ui` has, and passes the keyboard and pointer
    /// to the guest.
    pub fn show(&mut self, ui: &mut Ui, scale: Scale, fit_guest: bool) {
        let Some(texture) = self.texture.clone().filter(|_| self.enabled) else {
            self.release_input();
            let text = match &self.state {
                State::Failed { why, .. } => format!("No console: {why}"),
                #[cfg(target_os = "linux")]
                State::Connecting(_) => "Connecting to the VM's screen…".into(),
                #[cfg(target_os = "linux")]
                State::Open(_) if self.texture.is_some() => {
                    "The guest turned its display off.".into()
                }
                #[cfg(target_os = "linux")]
                State::Open(_) => "Waiting for the VM's screen…".into(),
            };
            ui.centered_and_justified(|ui| ui.label(text));
            return;
        };
        let ppp = ui.ctx().pixels_per_point();
        let room = ui.available_size();
        #[cfg(target_os = "linux")]
        if fit_guest && scale == Scale::Fit {
            self.fit_guest(room, ppp);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = fit_guest;
        let size = drawn_size(self.size, room, scale, ppp);
        let (rect, clip) = match scale {
            Scale::Fit | Scale::Stretch => {
                let (area, _) = ui.allocate_exact_size(room, Sense::hover());
                (Rect::from_center_size(area.center(), size), area)
            }
            Scale::Actual => {
                egui::ScrollArea::both()
                    .id_salt("console")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        (rect, ui.clip_rect())
                    })
                    .inner
            }
        };
        self.drawn = Some(rect);
        let painter = ui.painter().with_clip_rect(clip);
        painter.image(texture.id(), rect, full_uv(), Color32::WHITE);
        #[cfg(target_os = "linux")]
        self.take_input(ui, rect.intersect(clip));
        self.take_drops(ui, rect.intersect(clip));
        self.paint_pointer(ui, &painter, rect);
    }

    /// Draws the guest's pointer shape where the guest put it, instead of the host's.
    fn paint_pointer(&self, ui: &Ui, painter: &egui::Painter, rect: Rect) {
        let (Some(cursor), Some((x, y, true))) = (&self.cursor, self.pointer) else {
            return;
        };
        let [width, _] = self.size.map(|n| n as f32);
        if width <= 0.0 {
            return;
        }
        let scale = rect.width() / width;
        let corner = Vec2::new(
            x as f32 - cursor.hot[0] as f32,
            y as f32 - cursor.hot[1] as f32,
        );
        let size = Vec2::new(cursor.size[0] as f32, cursor.size[1] as f32);
        let at = Rect::from_min_size(rect.min + corner * scale, size * scale);
        if at.is_finite() {
            painter.image(cursor.texture.id(), at, full_uv(), Color32::WHITE);
        }
        if ui.rect_contains_pointer(rect) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
    }

    /// A small live copy, `width` points wide; returns whether it was clicked.
    pub fn thumbnail(&self, ui: &mut Ui, width: f32) -> bool {
        let Some(texture) = self.texture.as_ref().filter(|_| self.enabled) else {
            return false;
        };
        let [w, h] = self.size.map(|n| n as f32);
        if w <= 0.0 {
            return false;
        }
        let size = Vec2::new(width, width * h / w);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        paint(ui, texture, rect);
        response
            .on_hover_text("Open the console")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }
}

/// What changed on the screen, copied out of it.
#[cfg(target_os = "linux")]
enum Picture {
    /// A new surface, or the first picture.
    Whole([u32; 2], ColorImage),
    /// A changed rectangle of the current one.
    Part(console::frame::Rect, ColorImage),
}

/// Which of QEMU's displays the console reads.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The D-Bus display's console with this id.
    Dbus(u32),
    Vnc,
}

/// Opens the console on a thread, so the window never waits on QEMU.
#[cfg(target_os = "linux")]
fn connect(
    stream: std::os::unix::net::UnixStream,
    kind: Kind,
    ctx: &egui::Context,
) -> Result<State, String> {
    let (sender, started) = std::sync::mpsc::channel();
    let repaint = ctx.clone();
    let wake = ctx.clone();
    std::thread::Builder::new()
        .name("console-connect".into())
        .spawn(move || {
            let changed = move || repaint.request_repaint();
            let console = match kind {
                Kind::Dbus(head) => console::Console::connect_to(stream, head, changed),
                Kind::Vnc => console::Console::connect_vnc(stream, changed),
            }
            .map_err(|e| e.to_string());
            let _ = sender.send(console);
            wake.request_repaint();
        })
        .map_err(|e| format!("the console's thread couldn't start: {e}"))?;
    Ok(State::Connecting(started))
}

/// An opaque image from RGBA bytes; a short buffer leaves the rest black.
#[cfg(target_os = "linux")]
fn color_image(size: [u32; 2], rgba: &[u8]) -> ColorImage {
    let [width, height] = size.map(|n| usize::try_from(n).unwrap_or(0));
    let count = width.saturating_mul(height);
    let mut pixels: Vec<Color32> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(count)
        .map(|[r, g, b, _]| Color32::from_rgb(*r, *g, *b))
        .collect();
    pixels.resize(count, Color32::BLACK);
    ColorImage::new([width, height], pixels)
}

/// The part `rect` of `frame` as an opaque image, straight from the frame (moving
/// pictures come here many times a second); `None` when it isn't wholly inside.
#[cfg(target_os = "linux")]
fn region_image(frame: &console::frame::Frame, rect: console::frame::Rect) -> Option<ColorImage> {
    let fits = rect.x.checked_add(rect.width)? <= frame.width
        && rect.y.checked_add(rect.height)? <= frame.height;
    if !fits || rect.width == 0 || rect.height == 0 {
        return None;
    }
    let [x, y, width, height, across] = [rect.x, rect.y, rect.width, rect.height, frame.width]
        .map(|n| usize::try_from(n).unwrap_or(0));
    let mut pixels = Vec::with_capacity(width.checked_mul(height)?);
    for row in frame.rgba.chunks_exact(across * 4).skip(y).take(height) {
        let line = row.get(x * 4..(x + width) * 4)?;
        pixels.extend(
            line.as_chunks::<4>()
                .0
                .iter()
                .map(|[r, g, b, _]| Color32::from_rgb(*r, *g, *b)),
        );
    }
    (pixels.len() == width * height).then(|| ColorImage::new([width, height], pixels))
}

fn full_uv() -> Rect {
    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
}

fn paint(ui: &Ui, texture: &TextureHandle, rect: Rect) {
    ui.painter()
        .image(texture.id(), rect, full_uv(), Color32::WHITE);
}

/// An image that keeps its alpha (the guest's pointer), from RGBA bytes.
#[cfg(target_os = "linux")]
fn color_image_alpha(size: [u32; 2], rgba: &[u8]) -> ColorImage {
    let [width, height] = size.map(|n| usize::try_from(n).unwrap_or(0));
    let count = width.saturating_mul(height);
    let mut pixels: Vec<Color32> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(count)
        .map(|[r, g, b, a]| Color32::from_rgba_unmultiplied(*r, *g, *b, *a))
        .collect();
    pixels.resize(count, Color32::TRANSPARENT);
    ColorImage::new([width, height], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_changed_part_comes_straight_from_the_frame() {
        let frame = console::frame::Frame {
            width: 3,
            height: 2,
            rgba: (0..24).collect(),
        };
        let rect = |x, y, width, height| console::frame::Rect {
            x,
            y,
            width,
            height,
        };
        let part = region_image(&frame, rect(1, 0, 2, 2)).unwrap();
        assert_eq!(part.size, [2, 2]);
        let reds: Vec<u8> = part.pixels.iter().map(|p| p.r()).collect();
        assert_eq!(reds, [4, 8, 16, 20]);
        assert!(
            region_image(&frame, rect(2, 0, 2, 1)).is_none(),
            "past the side"
        );
        assert!(region_image(&frame, rect(u32::MAX, 0, 2, 1)).is_none());
        assert!(region_image(&frame, rect(0, 0, 0, 1)).is_none());
    }

    #[test]
    fn fit_keeps_the_shape_and_fills_one_side() {
        let room = Vec2::new(800.0, 300.0);
        assert_eq!(
            drawn_size([640, 480], room, Scale::Fit, 1.0),
            Vec2::new(400.0, 300.0)
        );
        assert_eq!(
            drawn_size([1920, 1080], Vec2::new(960.0, 1000.0), Scale::Fit, 2.0),
            Vec2::new(960.0, 540.0),
            "the pixel density doesn't change a fitted size"
        );
        assert_eq!(
            drawn_size([640, 480], Vec2::ZERO, Scale::Fit, 1.0),
            Vec2::ZERO
        );
    }

    #[test]
    fn the_room_becomes_a_screen_size_guests_take() {
        assert_eq!(
            room_in_pixels(Vec2::new(1001.0, 700.5), 1.0),
            Some([1000, 700])
        );
        assert_eq!(
            room_in_pixels(Vec2::new(800.0, 450.0), 2.0),
            Some([1600, 900])
        );
        assert_eq!(
            room_in_pixels(Vec2::new(10.0, 10.0), 1.0),
            Some([640, 400]),
            "never smaller than 640 × 400"
        );
        assert_eq!(
            room_in_pixels(Vec2::new(1e9, 1e9), 1.0),
            Some([16_384, 16_384])
        );
        assert_eq!(room_in_pixels(Vec2::new(f32::NAN, 1.0), 1.0), None);
    }

    #[test]
    fn actual_size_is_one_guest_pixel_per_screen_pixel() {
        let room = Vec2::new(100.0, 100.0);
        assert_eq!(
            drawn_size([640, 480], room, Scale::Actual, 1.0),
            Vec2::new(640.0, 480.0)
        );
        assert_eq!(
            drawn_size([640, 480], room, Scale::Actual, 2.0),
            Vec2::new(320.0, 240.0)
        );
        assert_eq!(
            drawn_size([640, 480], room, Scale::Actual, f32::NAN),
            Vec2::new(640.0, 480.0),
            "a nonsense density counts as 1"
        );
        assert_eq!(drawn_size([0, 480], room, Scale::Actual, 1.0), Vec2::ZERO);
        // Stretch Freely fills the room whatever the screen's shape.
        assert_eq!(drawn_size([640, 480], room, Scale::Stretch, 2.0), room);
        assert_eq!(
            drawn_size([640, 480], Vec2::ZERO, Scale::Stretch, 1.0),
            Vec2::ZERO
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn short_pictures_are_padded_not_trusted() {
        let image = color_image([2, 1], &[255, 0, 0, 0]);
        assert_eq!(image.pixels, [Color32::from_rgb(255, 0, 0), Color32::BLACK]);
        let image = color_image([1, 1], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(image.pixels, [Color32::from_rgb(1, 2, 3)]);
    }
}
