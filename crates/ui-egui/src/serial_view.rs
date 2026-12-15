//! The serial console: a VM's serial port (COM1) as a text terminal in its tab, for
//! headless guests and cloud images.
//!
//! The backend opens the port (`Backend::open_serial`). A reader thread hands what the
//! guest writes to the window in bounded chunks, and a writer thread sends the keys,
//! so a guest that stops reading never blocks the window. A click on the terminal gives
//! it the keyboard (the window's shortcuts are gated off, as for the graphical console);
//! a click elsewhere, or the window losing focus, gives it back. The wheel scrolls back.
//!
//! Only Linux hosts have it for now; elsewhere, and in the browser, the view says so.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Event, FontId, Rect, Sense, Ui, Vec2};

use crate::terminal::{self, Terminal};

/// The most the window reads from the guest in one frame, so a flood can't stall it.
#[cfg(target_os = "linux")]
const MAX_PER_FRAME: usize = 256 * 1024;
/// The terminal's text size, in points.
const FONT_SIZE: f32 = 13.0;

/// Where the link to the serial port stands.
enum Link {
    #[cfg(target_os = "linux")]
    Open(linux::Open),
    /// Closed, or never opened, and why.
    Closed(String),
}

/// One VM's serial console.
pub struct SerialView {
    bundle: String,
    terminal: Terminal,
    link: Link,
    /// The terminal has the keyboard.
    captured: bool,
    /// Where the terminal was last drawn.
    drawn: Option<Rect>,
    /// Reads each frame's input once.
    once: crate::guest_input::Once,
}

impl std::fmt::Debug for SerialView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SerialView")
            .field("bundle", &self.bundle)
            .field("terminal", &self.terminal)
            .finish_non_exhaustive()
    }
}

impl SerialView {
    /// Opens the serial port of the VM at `bundle`.
    pub fn open(
        backend: &mut dyn crate::backend::Backend,
        bundle: &str,
        ctx: &egui::Context,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let link = match backend.open_serial(bundle) {
            Ok(stream) => match linux::Open::start(stream, ctx) {
                Ok(open) => Link::Open(open),
                Err(why) => Link::Closed(why),
            },
            Err(why) => Link::Closed(why),
        };
        #[cfg(not(target_os = "linux"))]
        let link = {
            let _ = (backend, ctx);
            Link::Closed(if cfg!(target_arch = "wasm32") {
                "The serial console isn't in the browser yet: use the vmcraft desktop app on the host.".into()
            } else {
                "The serial console isn't on this system yet: it comes with vmcraft for it.".into()
            })
        };
        Self {
            bundle: bundle.to_owned(),
            terminal: Terminal::default(),
            link,
            captured: false,
            drawn: None,
            once: crate::guest_input::Once::default(),
        }
    }

    /// The VM this terminal is on.
    pub fn bundle(&self) -> &str {
        &self.bundle
    }

    /// Why the link is closed, if it is.
    pub fn closed(&self) -> Option<&str> {
        match &self.link {
            Link::Closed(why) => Some(why),
            #[cfg(target_os = "linux")]
            Link::Open(_) => None,
        }
    }

    /// The terminal has the keyboard.
    pub fn captured(&self) -> bool {
        self.captured
    }

    /// Gives the keyboard back.
    pub fn release_input(&mut self) {
        self.captured = false;
    }

    /// The screen's text, row by row.
    pub fn text(&self) -> String {
        self.terminal.text()
    }

    pub fn terminal(&self) -> &Terminal {
        &self.terminal
    }

    /// Where the terminal was last drawn, in points.
    pub fn drawn(&self) -> Option<Rect> {
        self.drawn
    }

    /// What the user can do now.
    pub fn hint(&self) -> String {
        let (rows, cols) = self.terminal.size();
        if self.captured {
            format!(
                "Typing goes to the VM; click outside the terminal to stop. In the guest, `stty rows {rows} cols {cols}` matches this size."
            )
        } else {
            "Click the terminal to type into the VM.".into()
        }
    }

    /// Reads what the guest wrote since the last frame; `true` when the link just closed
    /// (often: the VM stopped).
    pub fn poll(&mut self) -> bool {
        #[cfg(target_os = "linux")]
        if let Link::Open(open) = &mut self.link {
            let (chunks, ended) = open.take(MAX_PER_FRAME);
            for chunk in chunks {
                self.terminal.feed(&chunk);
            }
            if let Some(why) = ended {
                self.link = Link::Closed(why);
                self.captured = false;
                return true;
            }
        }
        false
    }

    /// Sends `bytes` to the guest.
    fn send(&mut self, bytes: Vec<u8>) {
        #[cfg(target_os = "linux")]
        if let Link::Open(open) = &self.link {
            open.send(bytes);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = bytes;
    }

    /// Draws the terminal in the room `ui` has and passes it the keyboard.
    pub fn show(&mut self, ui: &mut Ui) {
        let font = FontId::monospace(FONT_SIZE);
        let (cell_width, row_height) = ui
            .ctx()
            .fonts_mut(|fonts| (fonts.glyph_width(&font, 'M'), fonts.row_height(&font)));
        if !(cell_width > 0.0 && row_height > 0.0) {
            return;
        }
        let room = ui.available_size();
        let fit =
            |space: f32, cell: f32| (space / cell).floor().clamp(0.0, f32::from(u16::MAX)) as u16;
        self.terminal
            .resize(fit(room.y, row_height), fit(room.x, cell_width));
        let (rows, cols) = self.terminal.size();
        let size = Vec2::new(f32::from(cols) * cell_width, f32::from(rows) * row_height);
        let (rect, clip) = egui::ScrollArea::both()
            .id_salt("serial")
            .auto_shrink(false)
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(size, Sense::click());
                (rect, ui.clip_rect())
            })
            .inner;
        self.drawn = Some(rect);
        let painter = ui.painter().with_clip_rect(clip);
        let background = ui.visuals().extreme_bg_color;
        let foreground = ui.visuals().strong_text_color();
        painter.rect_filled(rect, 0.0, background);
        let screen = self.terminal.screen();
        for row in 0..rows {
            let job = row_job(screen, row, cols, &font, foreground, background);
            let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
            let at = rect.min + Vec2::new(0.0, f32::from(row) * row_height);
            painter.galley(at, galley, foreground);
        }
        if !screen.hide_cursor() && self.terminal.scrolled() == 0 {
            let (row, col) = screen.cursor_position();
            let at = rect.min + Vec2::new(f32::from(col) * cell_width, f32::from(row) * row_height);
            let cursor = Rect::from_min_size(at, Vec2::new(cell_width, row_height));
            if self.captured {
                painter.rect_filled(cursor, 0.0, foreground.gamma_multiply(0.6));
            } else {
                painter.rect_stroke(
                    cursor,
                    0.0,
                    egui::Stroke::new(1.0, foreground),
                    egui::StrokeKind::Inside,
                );
            }
        }
        let area = rect.intersect(clip);
        // Clicked into, the terminal holds the keyboard: Tab, Escape and Alt are the
        // guest's, as on the graphical console.
        let keys = ui.interact(
            area,
            ui.scope_id().with("serial-keys"),
            egui::Sense::click(),
        );
        let focused = crate::guest_input::hold(ui, &keys, self.captured);
        let events = self.once.events(ui, focused);
        self.take_input(&events, area);
    }

    /// The keyboard, the clicks that take and give it, and the wheel.
    fn take_input(&mut self, events: &[Event], area: Rect) {
        for event in events {
            match event {
                Event::PointerButton {
                    pos, pressed: true, ..
                } => self.captured = area.contains(*pos),
                Event::WindowFocused(false) => self.captured = false,
                Event::MouseWheel { delta, .. } => {
                    let lines = (delta.y / 2.0).round();
                    if lines.is_finite() && !self.terminal.screen().alternate_screen() {
                        let now = self.terminal.scrolled() as f32 + lines;
                        self.terminal
                            .scroll_to(now.clamp(0.0, terminal::SCROLLBACK as f32) as usize);
                    }
                }
                _ if !self.captured => {}
                Event::Text(text) => {
                    self.terminal.scroll_to(0);
                    self.send(text.as_bytes().to_vec());
                }
                Event::Paste(text) => {
                    let bracketed = self.terminal.screen().bracketed_paste();
                    self.terminal.scroll_to(0);
                    self.send(terminal::paste_bytes(text, bracketed));
                }
                // The window's clipboard shortcuts, which drop their key: Ctrl+C, Ctrl+X.
                Event::Copy => self.send(vec![0x03]),
                Event::Cut => self.send(vec![0x18]),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let application = self.terminal.screen().application_cursor();
                    if let Some(bytes) = terminal::key_bytes(*key, *modifiers, application) {
                        self.terminal.scroll_to(0);
                        self.send(bytes);
                    }
                }
                _ => {}
            }
        }
    }
}

/// One row of the screen as styled text.
fn row_job(
    screen: &vt100::Screen,
    row: u16,
    cols: u16,
    font: &FontId,
    foreground: Color32,
    background: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    for col in 0..cols {
        let Some(cell) = screen.cell(row, col) else {
            continue;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let mut fg = terminal::color(cell.fgcolor(), foreground);
        let mut bg = terminal::color(cell.bgcolor(), Color32::TRANSPARENT);
        if cell.inverse() {
            let shown_bg = if bg == Color32::TRANSPARENT {
                background
            } else {
                bg
            };
            (fg, bg) = (shown_bg, fg);
        }
        if cell.dim() {
            fg = fg.gamma_multiply(0.6);
        }
        let format = TextFormat {
            font_id: font.clone(),
            color: fg,
            background: bg,
            italics: cell.italic(),
            underline: if cell.underline() {
                egui::Stroke::new(1.0, fg)
            } else {
                egui::Stroke::NONE
            },
            ..TextFormat::default()
        };
        let text = if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };
        job.append(text, 0.0, format);
    }
    job
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};

    /// Chunks read from the guest waiting for the window: at most this many.
    const QUEUED: usize = 64;
    /// One read's size.
    const CHUNK: usize = 16 * 1024;

    /// What the reader thread hands over.
    enum Read {
        Bytes(Vec<u8>),
        Ended(String),
    }

    /// An open serial port: a reader and a writer thread on it.
    pub(super) struct Open {
        incoming: Receiver<Read>,
        outgoing: Sender<Vec<u8>>,
        /// Shut down on drop, which wakes the reader.
        stream: UnixStream,
        wake: egui::Context,
    }

    impl Open {
        pub(super) fn start(stream: UnixStream, ctx: &egui::Context) -> Result<Open, String> {
            let failed = |e: std::io::Error| format!("the serial port couldn't be read: {e}");
            let mut reader = stream.try_clone().map_err(failed)?;
            let mut writer = stream.try_clone().map_err(failed)?;
            let (handed, incoming): (SyncSender<Read>, _) = mpsc::sync_channel(QUEUED);
            let (outgoing, keys) = mpsc::channel::<Vec<u8>>();
            let wake = ctx.clone();
            let woken = ctx.clone();
            std::thread::Builder::new()
                .name("serial-read".into())
                .spawn(move || {
                    let mut buffer = vec![0_u8; CHUNK];
                    let ended = loop {
                        match reader.read(&mut buffer) {
                            Ok(0) => break "The VM's serial port closed.".to_owned(),
                            Ok(n) => {
                                let chunk = buffer.get(..n).unwrap_or_default().to_vec();
                                if handed.send(Read::Bytes(chunk)).is_err() {
                                    return;
                                }
                                wake.request_repaint();
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(e) => break format!("The VM's serial port failed: {e}"),
                        }
                    };
                    let _ = handed.send(Read::Ended(ended));
                    wake.request_repaint();
                })
                .map_err(failed)?;
            std::thread::Builder::new()
                .name("serial-write".into())
                .spawn(move || {
                    for bytes in keys {
                        if writer.write_all(&bytes).is_err() {
                            return;
                        }
                    }
                })
                .map_err(failed)?;
            Ok(Open {
                incoming,
                outgoing,
                stream,
                wake: woken,
            })
        }

        /// The chunks waiting, up to about `limit` bytes, and why the link ended if it did.
        pub(super) fn take(&mut self, limit: usize) -> (Vec<Vec<u8>>, Option<String>) {
            let mut chunks = Vec::new();
            let mut taken = 0_usize;
            while taken < limit {
                match self.incoming.try_recv() {
                    Ok(Read::Bytes(chunk)) => {
                        taken = taken.saturating_add(chunk.len());
                        chunks.push(chunk);
                    }
                    Ok(Read::Ended(why)) => return (chunks, Some(why)),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        return (chunks, Some("The serial console stopped.".into()));
                    }
                }
            }
            if taken >= limit {
                // More is waiting: read it on the next frame.
                self.wake.request_repaint();
            }
            (chunks, None)
        }

        pub(super) fn send(&self, bytes: Vec<u8>) {
            let _ = self.outgoing.send(bytes);
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}
